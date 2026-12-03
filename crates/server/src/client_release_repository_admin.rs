//! Administrator settings for the release repository that client packages are synchronized from.
//! The access token is write-only: responses only say whether one is stored.

use axum::{
    Json,
    body::Bytes,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tjxy_db::{
    ClientReleaseRepositoryConfig, ClientReleaseRepositoryStore, ClientReleaseRepositoryStoreError,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    AppState, auth,
    client_release_sync::{
        REPOSITORY_CREDENTIAL_PROVIDER, RepositoryLocation, SyncError, stored_token, valid_token,
    },
    client_releases::{ClientReleaseService, clean_query, no_store},
};

const BODY_LIMIT_BYTES: usize = 16 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct PutRepositoryRequest {
    repository_url: String,
    enabled: bool,
    token: Option<Zeroizing<String>>,
    revision: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct TestRepositoryRequest {
    repository_url: Option<String>,
    token: Option<Zeroizing<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct DeleteRepositoryRequest {
    revision: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
#[allow(clippy::struct_excessive_bools)] // Each field reports one independent fact to the console.
struct RepositoryDto {
    encryption_available: bool,
    configured: bool,
    repository_url: Option<String>,
    enabled: bool,
    revision: Option<i64>,
    last_checked_at: Option<DateTime<Utc>>,
    last_status: Option<String>,
    last_error: Option<String>,
    last_version: Option<String>,
    syncing: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct ProbeDto {
    ok: bool,
    error: Option<&'static str>,
    full_name: Option<String>,
    private: Option<bool>,
    latest_version: Option<String>,
    packages: Vec<ProbePackageDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct ProbePackageDto {
    platform: &'static str,
    arch: &'static str,
    file_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct ErrorDto {
    error: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SyncStartedDto {
    started: bool,
}

fn repository_dto(
    service: &ClientReleaseService,
    config: Option<&ClientReleaseRepositoryConfig>,
) -> RepositoryDto {
    RepositoryDto {
        encryption_available: service.cipher().is_some(),
        configured: config.is_some(),
        repository_url: config.map(|config| config.repository_url().to_owned()),
        enabled: config.is_some_and(ClientReleaseRepositoryConfig::enabled),
        revision: config.map(ClientReleaseRepositoryConfig::revision),
        last_checked_at: config.and_then(ClientReleaseRepositoryConfig::last_checked_at),
        last_status: config.and_then(|config| config.last_status().map(str::to_owned)),
        last_error: config.and_then(|config| config.last_error().map(str::to_owned)),
        last_version: config.and_then(|config| config.last_version().map(str::to_owned)),
        syncing: service.sync().is_running(),
    }
}

fn sync_error(status: StatusCode, error: SyncError) -> Response {
    no_store(
        (
            status,
            Json(ErrorDto {
                error: error.code(),
            }),
        )
            .into_response(),
    )
}

fn store_error(error: &ClientReleaseRepositoryStoreError) -> Response {
    match error {
        ClientReleaseRepositoryStoreError::InvalidInput => {
            no_store(StatusCode::BAD_REQUEST.into_response())
        }
        ClientReleaseRepositoryStoreError::RevisionConflict => {
            no_store(StatusCode::CONFLICT.into_response())
        }
        _ => {
            tracing::error!(error = %error, "client release repository settings operation failed");
            no_store(StatusCode::SERVICE_UNAVAILABLE.into_response())
        }
    }
}

/// Authenticates an administrator for a request without query parameters.
async fn admin_service(
    state: &AppState,
    headers: &HeaderMap,
    raw: Option<&str>,
) -> Result<std::sync::Arc<ClientReleaseService>, Response> {
    auth::authenticated_administrator(state, headers, raw)
        .await
        .map_err(no_store)?;
    if !clean_query(raw).is_some_and(|query| query.is_empty()) {
        return Err(no_store(StatusCode::BAD_REQUEST.into_response()));
    }
    state
        .client_releases
        .clone()
        .ok_or_else(|| no_store(StatusCode::SERVICE_UNAVAILABLE.into_response()))
}

pub(crate) async fn get(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    let service = match admin_service(&state, &headers, raw.as_deref()).await {
        Ok(service) => service,
        Err(response) => return response,
    };
    match ClientReleaseRepositoryStore::new(service.database())
        .get()
        .await
    {
        Ok(config) => no_store(Json(repository_dto(&service, config.as_ref())).into_response()),
        Err(error) => store_error(&error),
    }
}

pub(crate) async fn put(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> Response {
    let service = match admin_service(&state, &headers, raw.as_deref()).await {
        Ok(service) => service,
        Err(response) => return response,
    };
    if body.len() > BODY_LIMIT_BYTES {
        return no_store(StatusCode::PAYLOAD_TOO_LARGE.into_response());
    }
    let Ok(request) = serde_json::from_slice::<PutRepositoryRequest>(&body) else {
        return no_store(StatusCode::BAD_REQUEST.into_response());
    };
    let Some(cipher) = service.cipher() else {
        return sync_error(
            StatusCode::SERVICE_UNAVAILABLE,
            SyncError::EncryptionUnavailable,
        );
    };
    let allow_http = service.sync().allows_insecure_http();
    let Some(location) = RepositoryLocation::parse(&request.repository_url, allow_http) else {
        return sync_error(StatusCode::BAD_REQUEST, SyncError::InvalidRepository);
    };
    let token = request
        .token
        .as_ref()
        .map(|token| token.trim())
        .filter(|token| !token.is_empty());
    if token.is_some_and(|token| !valid_token(token)) {
        return sync_error(StatusCode::BAD_REQUEST, SyncError::Credential);
    }
    let store = ClientReleaseRepositoryStore::new(service.database());
    let current = match store.get().await {
        Ok(current) => current,
        Err(error) => return store_error(&error),
    };
    // A stored token is only reused on the same origin, so editing the URL cannot send it to
    // another server.
    let same_origin = current.as_ref().is_some_and(|current| {
        RepositoryLocation::parse(current.repository_url(), allow_http)
            .is_some_and(|stored| stored.origin() == location.origin())
    });
    if token.is_none() && !same_origin {
        return sync_error(StatusCode::BAD_REQUEST, SyncError::Credential);
    }
    let sealed = match token {
        Some(token) => match cipher.seal_bound(
            Uuid::new_v4(),
            REPOSITORY_CREDENTIAL_PROVIDER,
            token.as_bytes(),
        ) {
            Ok(sealed) => Some(sealed),
            Err(error) => {
                tracing::error!(error = %error, "client release repository token could not be sealed");
                return no_store(StatusCode::SERVICE_UNAVAILABLE.into_response());
            }
        },
        None => None,
    };
    match store
        .save(
            request.revision,
            location.canonical(),
            request.enabled,
            sealed.as_ref(),
        )
        .await
    {
        Ok(config) => {
            if config.enabled() {
                service.sync().trigger(&service, true);
            }
            no_store(Json(repository_dto(&service, Some(&config))).into_response())
        }
        Err(error) => store_error(&error),
    }
}

pub(crate) async fn delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> Response {
    let service = match admin_service(&state, &headers, raw.as_deref()).await {
        Ok(service) => service,
        Err(response) => return response,
    };
    let Ok(request) = serde_json::from_slice::<DeleteRepositoryRequest>(&body) else {
        return no_store(StatusCode::BAD_REQUEST.into_response());
    };
    match ClientReleaseRepositoryStore::new(service.database())
        .delete(request.revision)
        .await
    {
        Ok(()) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(error) => store_error(&error),
    }
}

/// Tests the submitted settings, falling back to the stored URL and token for omitted fields.
pub(crate) async fn test(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> Response {
    let service = match admin_service(&state, &headers, raw.as_deref()).await {
        Ok(service) => service,
        Err(response) => return response,
    };
    if body.len() > BODY_LIMIT_BYTES {
        return no_store(StatusCode::PAYLOAD_TOO_LARGE.into_response());
    }
    let Ok(request) = serde_json::from_slice::<TestRepositoryRequest>(&body) else {
        return no_store(StatusCode::BAD_REQUEST.into_response());
    };
    let allow_http = service.sync().allows_insecure_http();
    let current = match ClientReleaseRepositoryStore::new(service.database())
        .get()
        .await
    {
        Ok(current) => current,
        Err(error) => return store_error(&error),
    };
    let url = request.repository_url.as_deref().or_else(|| {
        current
            .as_ref()
            .map(ClientReleaseRepositoryConfig::repository_url)
    });
    let Some(location) = url.and_then(|url| RepositoryLocation::parse(url, allow_http)) else {
        return sync_error(StatusCode::BAD_REQUEST, SyncError::InvalidRepository);
    };
    let typed = request
        .token
        .as_ref()
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty());
    let token = match typed {
        Some(token) if valid_token(&token) => Zeroizing::new(token),
        Some(_) => return sync_error(StatusCode::BAD_REQUEST, SyncError::Credential),
        None => {
            let Some(current) = current.as_ref().filter(|current| {
                RepositoryLocation::parse(current.repository_url(), allow_http)
                    .is_some_and(|stored| stored.origin() == location.origin())
            }) else {
                return sync_error(StatusCode::BAD_REQUEST, SyncError::Credential);
            };
            match stored_token(service.cipher(), current) {
                Ok(token) => token,
                Err(error) => return sync_error(StatusCode::SERVICE_UNAVAILABLE, error),
            }
        }
    };
    match service.sync().probe(&location, &token).await {
        Ok(report) => no_store(
            Json(ProbeDto {
                ok: true,
                error: None,
                full_name: Some(report.full_name),
                private: Some(report.private),
                latest_version: report.latest_version,
                packages: report
                    .packages
                    .into_iter()
                    .map(|package| ProbePackageDto {
                        platform: package.platform.as_str(),
                        arch: package.arch.as_str(),
                        file_name: package.file_name,
                    })
                    .collect(),
            })
            .into_response(),
        ),
        // An unreachable or rejecting repository is a test result, not a failed request.
        Err(error) => no_store(
            Json(ProbeDto {
                ok: false,
                error: Some(error.code()),
                full_name: None,
                private: None,
                latest_version: None,
                packages: Vec::new(),
            })
            .into_response(),
        ),
    }
}

/// Starts a synchronization in the background; the console polls the settings for its result.
pub(crate) async fn sync(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    let service = match admin_service(&state, &headers, raw.as_deref()).await {
        Ok(service) => service,
        Err(response) => return response,
    };
    match ClientReleaseRepositoryStore::new(service.database())
        .get()
        .await
    {
        Ok(Some(config)) if config.enabled() => {
            let started = service.sync().trigger(&service, true);
            no_store((StatusCode::ACCEPTED, Json(SyncStartedDto { started })).into_response())
        }
        Ok(Some(_)) => sync_error(StatusCode::CONFLICT, SyncError::Disabled),
        Ok(None) => sync_error(StatusCode::CONFLICT, SyncError::NotConfigured),
        Err(error) => store_error(&error),
    }
}
