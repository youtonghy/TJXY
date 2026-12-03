use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    body::Body,
    extract::{Path as UrlPath, State},
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use http_body_util::BodyExt;
use sea_orm_migration::MigratorTrait;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tjxy_application::{AuthService, SystemClock};
use tjxy_credentials::{CredentialCipher, CredentialKey};
use tjxy_db::Migrator;
use tjxy_server::{AppState, ClientReleaseSyncOptions, ServerIdentity, build_router};
use tjxy_test_support::test_database;
use tower::ServiceExt;
use uuid::Uuid;

const TOKEN: &str = "github_pat_test_token";
const INSTALLER: &[u8] = b"windows installer bytes";

#[derive(Default)]
struct MockRepository {
    release: Value,
    blobs: Vec<(i64, Vec<u8>)>,
    blob_saw_authorization: bool,
}

type Shared = Arc<Mutex<MockRepository>>;

#[tokio::test]
#[allow(clippy::too_many_lines)] // Keeps configure, sync, distribute, and failure handling together.
async fn repository_releases_are_imported_and_distributed_without_exposing_the_token() {
    let mock: Shared = Arc::default();
    let blob_origin = serve(blob_router(Arc::clone(&mock))).await;
    let api_origin = serve(api_router(Arc::clone(&mock), blob_origin.clone())).await;
    let digest = format!("sha256:{:x}", Sha256::digest(INSTALLER));
    publish(
        &mock,
        "v1.2.0",
        &[
            (
                11,
                "TJXY-1.2.0-setup-x64.exe",
                INSTALLER,
                Some(digest.as_str()),
            ),
            (12, "TJXY-1.2.0-setup-x64.msi", b"msi", None),
            (13, "TJXY-1.2.0-setup-x64.exe.blockmap", b"map", None),
        ],
    );

    let directory = tempfile::tempdir().unwrap();
    let (state, router) = release_router(directory.path()).await;
    let admin = login(router.clone(), "Admin").await;
    let reader = login(router.clone(), "Reader").await;
    let repository_url = format!("{api_origin}/acme/TJXY_app.git");

    let forbidden = send(
        &router,
        Method::PUT,
        "/Admin/ClientReleases/Repository",
        &reader,
        Some(json!({"RepositoryUrl": repository_url, "Enabled": true, "Token": TOKEN})),
    )
    .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let missing_token = send(
        &router,
        Method::PUT,
        "/Admin/ClientReleases/Repository",
        &admin,
        Some(json!({"RepositoryUrl": repository_url, "Enabled": true})),
    )
    .await;
    assert_eq!(missing_token.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json_body(missing_token).await["Error"], "credential");

    let probe = send(
        &router,
        Method::POST,
        "/Admin/ClientReleases/Repository/Test",
        &admin,
        Some(json!({"RepositoryUrl": repository_url, "Token": TOKEN})),
    )
    .await;
    assert_eq!(probe.status(), StatusCode::OK);
    let probe = json_body(probe).await;
    assert_eq!(probe["Ok"], true);
    assert_eq!(probe["FullName"], "acme/TJXY_app");
    assert_eq!(probe["LatestVersion"], "1.2.0");
    assert_eq!(
        probe["Packages"],
        json!([{"Platform": "windows", "Arch": "x64", "FileName": "TJXY-1.2.0-setup-x64.exe"}])
    );
    let rejected = send(
        &router,
        Method::POST,
        "/Admin/ClientReleases/Repository/Test",
        &admin,
        Some(json!({"RepositoryUrl": repository_url, "Token": "wrong"})),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::OK);
    let rejected = json_body(rejected).await;
    assert_eq!(rejected["Ok"], false);
    assert_eq!(rejected["Error"], "unauthorized");

    let saved = send(
        &router,
        Method::PUT,
        "/Admin/ClientReleases/Repository",
        &admin,
        Some(json!({"RepositoryUrl": repository_url, "Enabled": true, "Token": TOKEN})),
    )
    .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let saved_text = String::from_utf8(body_bytes(saved).await).unwrap();
    assert!(
        !saved_text.contains(TOKEN),
        "the token must never be returned"
    );
    let saved: Value = serde_json::from_str(&saved_text).unwrap();
    assert_eq!(
        saved["RepositoryUrl"],
        format!("{api_origin}/acme/TJXY_app")
    );
    assert_eq!(saved["Revision"], 1);

    // Saving starts a background pass; this waits for it and then finds nothing new.
    state.sync_client_releases_once().await.unwrap();
    assert_eq!(state.sync_client_releases_once().await, Ok(0));
    assert!(
        !mock.lock().unwrap().blob_saw_authorization,
        "the token must not follow the redirect to the storage host"
    );

    let list =
        json_body(send(&router, Method::GET, "/Admin/ClientReleases", &admin, None).await).await;
    let items = list["Items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "one package per platform and architecture");
    assert_eq!(items[0]["Version"], "1.2.0");
    assert_eq!(items[0]["Source"], "repository");
    assert_eq!(items[0]["IsLatest"], true);
    assert_eq!(items[0]["FileName"], "TJXY-1.2.0-setup-x64.exe");
    assert_eq!(items[0]["Notes"], "Release v1.2.0");

    let check = json_body(
        send(
            &router,
            Method::GET,
            "/ClientUpdates/Latest?Platform=windows&Arch=x64&CurrentVersion=1.0.0",
            &reader,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(check["UpdateAvailable"], true);
    let release_id = check["Latest"]["Id"].as_str().unwrap().to_owned();

    let available = json_body(
        send(
            &router,
            Method::GET,
            "/ClientUpdates/Available",
            &reader,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(available["Items"][0]["Id"], release_id.as_str());

    let link = json_body(
        send(
            &router,
            Method::POST,
            &format!("/ClientUpdates/{release_id}/DownloadLink"),
            &reader,
            None,
        )
        .await,
    )
    .await;
    let url = link["Url"].as_str().unwrap();
    assert_eq!(link["ExpiresInSeconds"], 300);
    let download = anonymous(&router, url).await;
    assert_eq!(download.status(), StatusCode::OK);
    assert_eq!(body_bytes(download).await, INSTALLER);
    let forged = anonymous(
        &router,
        &format!("/ClientUpdates/{release_id}/Download?Ticket=forged"),
    )
    .await;
    assert_eq!(forged.status(), StatusCode::UNAUTHORIZED);
    let other_release = url.replace(&release_id, &Uuid::new_v4().to_string());
    assert_eq!(
        anonymous(&router, &other_release).await.status(),
        StatusCode::UNAUTHORIZED,
        "a ticket only opens the release it was issued for"
    );

    // A corrupted asset is rejected and leaves no file behind.
    publish(
        &mock,
        "v1.3.0",
        &[(
            21,
            "TJXY-1.3.0-setup-x64.exe",
            b"tampered",
            Some(digest.as_str()),
        )],
    );
    assert_eq!(
        state.sync_client_releases_once().await,
        Err("digest_mismatch".to_owned())
    );
    let status = json_body(
        send(
            &router,
            Method::GET,
            "/Admin/ClientReleases/Repository",
            &admin,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(status["LastStatus"], "failed");
    assert_eq!(status["LastError"], "digest_mismatch");
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);

    // An administrator's newer upload stays latest when an older repository release arrives.
    let upload = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/Admin/ClientReleases?Platform=windows&Arch=x64&FileName=TJXY-setup.exe&Version=2.0.0&Latest=true")
                .header(header::AUTHORIZATION, token_header(&admin))
                .body(Body::from("manual"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upload.status(), StatusCode::CREATED);
    let good = format!("sha256:{:x}", Sha256::digest(b"fixed"));
    publish(
        &mock,
        "v1.3.0",
        &[(
            22,
            "TJXY-1.3.0-setup-x64.exe",
            b"fixed",
            Some(good.as_str()),
        )],
    );
    assert_eq!(state.sync_client_releases_once().await, Ok(1));
    let list =
        json_body(send(&router, Method::GET, "/Admin/ClientReleases", &admin, None).await).await;
    let latest = list["Items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["IsLatest"] == true)
        .map(|item| item["Version"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(latest, ["2.0.0"]);

    // Moving to another host requires a new token, so the stored one cannot be redirected.
    let moved = send(
        &router,
        Method::PUT,
        "/Admin/ClientReleases/Repository",
        &admin,
        Some(json!({"RepositoryUrl": format!("{blob_origin}/acme/app"), "Enabled": true, "Revision": 1})),
    )
    .await;
    assert_eq!(moved.status(), StatusCode::BAD_REQUEST);
    let outdated_revision = send(
        &router,
        Method::PUT,
        "/Admin/ClientReleases/Repository",
        &admin,
        Some(json!({"RepositoryUrl": repository_url, "Enabled": false, "Revision": 7})),
    )
    .await;
    assert_eq!(outdated_revision.status(), StatusCode::CONFLICT);
    let disabled = send(
        &router,
        Method::PUT,
        "/Admin/ClientReleases/Repository",
        &admin,
        Some(json!({"RepositoryUrl": repository_url, "Enabled": false, "Revision": 1})),
    )
    .await;
    assert_eq!(json_body(disabled).await["Enabled"], false);
    let sync = send(
        &router,
        Method::POST,
        "/Admin/ClientReleases/Repository/Sync",
        &admin,
        None,
    )
    .await;
    assert_eq!(sync.status(), StatusCode::CONFLICT);
    let deleted = send(
        &router,
        Method::DELETE,
        "/Admin/ClientReleases/Repository",
        &admin,
        Some(json!({"Revision": 2})),
    )
    .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let status = json_body(
        send(
            &router,
            Method::GET,
            "/Admin/ClientReleases/Repository",
            &admin,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(status["Configured"], false);
    assert_eq!(status["EncryptionAvailable"], true);
}

fn publish(mock: &Shared, tag: &str, assets: &[(i64, &str, &[u8], Option<&str>)]) {
    let mut state = mock.lock().unwrap();
    state.release = json!({
        "tag_name": tag,
        "draft": false,
        "prerelease": false,
        "body": format!("Release {tag}"),
        "assets": assets.iter().map(|(id, name, bytes, digest)| json!({
            "id": id,
            "name": name,
            "size": bytes.len(),
            "digest": digest,
        })).collect::<Vec<_>>(),
    });
    state.blobs = assets
        .iter()
        .map(|(id, _, bytes, _)| (*id, bytes.to_vec()))
        .collect();
}

fn authorized(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .is_some_and(|value| value == format!("Bearer {TOKEN}").as_str())
}

fn api_router(mock: Shared, blob_origin: String) -> Router {
    Router::new()
        .route(
            "/api/v3/repos/acme/TJXY_app",
            get(|headers: HeaderMap| async move {
                if !authorized(&headers) {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                Json(json!({"full_name": "acme/TJXY_app", "private": true})).into_response()
            }),
        )
        .route(
            "/api/v3/repos/acme/TJXY_app/releases/latest",
            get(
                |State((mock, _)): State<(Shared, String)>, headers: HeaderMap| async move {
                    if !authorized(&headers) {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    Json(mock.lock().unwrap().release.clone()).into_response()
                },
            ),
        )
        .route(
            "/api/v3/repos/acme/TJXY_app/releases/assets/{id}",
            get(
                |State((_, blob_origin)): State<(Shared, String)>,
                 UrlPath(id): UrlPath<i64>,
                 headers: HeaderMap| async move {
                    if !authorized(&headers)
                        || headers
                            .get(header::ACCEPT)
                            .is_none_or(|value| value != "application/octet-stream")
                    {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    Redirect::to(&format!("{blob_origin}/blob/{id}")).into_response()
                },
            ),
        )
        .with_state((mock, blob_origin))
}

fn blob_router(mock: Shared) -> Router {
    Router::new()
        .route(
            "/blob/{id}",
            get(
                |State(mock): State<Shared>, UrlPath(id): UrlPath<i64>, headers: HeaderMap| async move {
                    let mut state = mock.lock().unwrap();
                    if headers.contains_key(header::AUTHORIZATION) {
                        state.blob_saw_authorization = true;
                    }
                    state
                        .blobs
                        .iter()
                        .find(|(blob, _)| *blob == id)
                        .map_or_else(
                            || StatusCode::NOT_FOUND.into_response(),
                            |(_, bytes)| bytes.clone().into_response(),
                        )
                },
            ),
        )
        .with_state(mock)
}

/// Serves `router` on an ephemeral loopback port and returns its origin.
async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

async fn release_router(directory: &Path) -> (AppState, Router) {
    let database = test_database().await.unwrap();
    Migrator::up(&database, None).await.unwrap();
    let auth = Arc::new(
        AuthService::new(
            database.clone(),
            SystemClock,
            Some(chrono::Duration::days(30)),
            2,
        )
        .await
        .unwrap(),
    );
    auth.create_user("Admin", "correct horse", true)
        .await
        .unwrap();
    auth.create_user("Reader", "correct horse", false)
        .await
        .unwrap();
    let cipher = Arc::new(
        CredentialCipher::new(CredentialKey::new(1, [9_u8; 32]).unwrap(), Vec::new()).unwrap(),
    );
    let state = AppState::new(ServerIdentity::new(Uuid::new_v4(), "TJXY", "Linux"))
        .with_auth(auth)
        .with_client_releases_config(
            database,
            directory.to_path_buf(),
            Some(cipher),
            ClientReleaseSyncOptions {
                check_interval: Duration::from_secs(3600),
                allow_insecure_http: true,
            },
        );
    (state.clone(), build_router(state))
}

async fn anonymous(router: &Router, uri: &str) -> Response {
    router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> Response {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, token_header(token));
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    router.clone().oneshot(request).await.unwrap()
}

async fn login(router: Router, username: &str) -> String {
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/Users/AuthenticateByName")
                .header(
                    header::AUTHORIZATION,
                    r#"MediaBrowser Client="Browser", Device="QA", DeviceId="repo-qa", Version="1""#,
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"Username": username, "Pw": "correct horse"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    json_body(response).await["AccessToken"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn token_header(token: &str) -> String {
    format!(r#"MediaBrowser Token="{token}""#)
}

async fn body_bytes(response: Response) -> Vec<u8> {
    response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec()
}

async fn json_body(response: Response) -> Value {
    serde_json::from_slice(&body_bytes(response).await).unwrap()
}
