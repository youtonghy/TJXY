//! Administrator integration with torrent download clients.
//!
//! TJXY tells a client where to save a torrent (a folder inside a filesystem library root),
//! watches its progress, and queues a scan of that library root once the download completes.
//! The download client writes the files; TJXY never moves or deletes them.

use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::{
    Json,
    body::Bytes,
    extract::{Path as AxumPath, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tjxy_common::{LibraryId, StorageRootId};
use tjxy_credentials::{CredentialCipher, CredentialCipherError};
use tjxy_db::{
    DOWNLOAD_CLIENT_CREDENTIAL_PROVIDER, DownloadClientDraft, DownloadClientRecord,
    DownloadClientRepository, DownloadRepositoryError, DownloadTaskProgress, DownloadTaskRecord,
    DownloadTaskRepository, DownloadTaskState, FullScanRepository, FullScanRepositoryError,
    LibraryFolderRepository, NewDownloadTask,
};
use tjxy_download_client::{
    AddOutcome, DownloadClient, DownloadClientConfig, DownloadClientError, DownloadClientFactory,
    DownloadClientKind, IdentifiedTorrent, InfoHash, MAX_SAVE_PATH_CHARS, TorrentSource,
    TorrentStatus, normalize_base_url, same_origin,
};
use tokio::sync::Mutex;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{AppState, auth};

pub(crate) mod bt;

/// How often the monitor polls clients for tracked torrents.
pub(crate) const MONITOR_INTERVAL: Duration = Duration::from_secs(5);
/// A torrent missing from its client this long after submission is considered removed.
const MISSING_GRACE: chrono::Duration = chrono::Duration::minutes(2);
/// Same priority as an administrator's manual scan.
const SCAN_PRIORITY: i32 = 20;
const TASK_LIST_LIMIT: u64 = 200;
const MAX_RELATIVE_PATH_CHARS: usize = 1024;

/// Problem codes stored on tasks. The admin UI translates them; they never carry client output.
mod problem {
    pub(super) const UNREACHABLE: &str = "Unreachable";
    pub(super) const AUTHENTICATION_FAILED: &str = "AuthenticationFailed";
    pub(super) const INVALID_RESPONSE: &str = "InvalidResponse";
    pub(super) const CLIENT_DISABLED: &str = "ClientDisabled";
    pub(super) const TORRENT_ERROR: &str = "TorrentError";
    pub(super) const REMOVED_FROM_CLIENT: &str = "RemovedFromClient";
    pub(super) const PATH_UNAVAILABLE: &str = "PathUnavailable";
    pub(super) const LIBRARY_UNAVAILABLE: &str = "LibraryUnavailable";
}

#[derive(Debug, Error)]
pub(crate) enum DownloadServiceError {
    #[error("credential keyring is not configured")]
    CipherUnavailable,
    #[error("download request is invalid")]
    InvalidInput,
    #[error("download client or task was not found")]
    NotFound,
    #[error("download client is disabled")]
    ClientDisabled,
    #[error("a new password is required when the client address changes")]
    CredentialRequiredForOriginChange,
    #[error("the client already has this torrent in another folder")]
    AlreadyInOtherFolder,
    #[error("download target is not a filesystem library folder")]
    InvalidTarget,
    #[error(transparent)]
    Client(#[from] DownloadClientError),
    #[error(transparent)]
    Repository(#[from] DownloadRepositoryError),
    #[error("credential could not be sealed or opened")]
    Credential(#[from] CredentialCipherError),
    #[error("library lookup failed: {0}")]
    Library(#[from] sea_orm::DbErr),
    #[error("the BT download space is not configured")]
    BtNotConfigured,
    #[error("the user may not use the BT download space")]
    BtAccessDenied,
    #[error("the torrent is being removed")]
    BtTorrentRemoving,
    #[error("the torrent is already downloaded into a media library")]
    BtInLibrary,
    #[error("the BT folder is not an existing absolute directory")]
    BtInvalidRoot,
    #[error("the BT folder overlaps a media library folder")]
    BtRootOverlapsLibrary,
    #[error("the BT folder is outside the downloader's path mapping")]
    BtRootOutsideMapping,
    #[error("the BT file could not be opened")]
    BtFileUnavailable,
    #[error("the torrent would exceed the user's storage quota")]
    BtQuotaExceeded,
    #[error("the user is already downloading as many torrents as allowed")]
    BtTooManyActive,
    #[error("the user used up their monthly BT traffic")]
    BtTrafficExceeded,
    #[error("only failed or missing torrents can be retried")]
    BtNotRetryable,
    #[error("the file is not completely downloaded yet")]
    BtNotComplete,
    #[error("the requested part of the file is not downloaded yet")]
    BtNotYetAvailable,
    #[error("TJXY may not delete inside the BT folder")]
    BtNoPermission,
    #[error("the folder belongs to a tracked torrent")]
    BtNotOrphan,
    #[error(transparent)]
    BtRepository(#[from] tjxy_db::BtRepositoryError),
}

/// Fields an administrator submits for a client.
pub(crate) struct ClientInput {
    name: String,
    kind: String,
    base_url: String,
    username: String,
    password: Option<Zeroizing<String>>,
    client_path_prefix: Option<String>,
    server_path_prefix: Option<String>,
    enabled: bool,
}

pub(crate) struct AddTaskInput {
    client_id: Uuid,
    library_id: Uuid,
    storage_root_id: Uuid,
    relative_path: String,
    source: TorrentSource,
}

pub(crate) struct AddedTask {
    task: DownloadTaskRecord,
    duplicate: bool,
}

pub(crate) struct DownloadService {
    database: DatabaseConnection,
    cipher: Option<Arc<CredentialCipher>>,
    factory: Arc<dyn DownloadClientFactory>,
    sessions: Mutex<SessionCache>,
    bt_runtime: bt::BtRuntime,
}

/// Logged-in clients keyed by client id, valid for the stored revision only.
type SessionCache = HashMap<Uuid, (i64, Arc<dyn DownloadClient>)>;

#[derive(Serialize, Deserialize)]
struct StoredCredential {
    password: String,
}

impl DownloadService {
    pub(crate) fn new(
        database: DatabaseConnection,
        cipher: Option<Arc<CredentialCipher>>,
        factory: Arc<dyn DownloadClientFactory>,
    ) -> Self {
        Self {
            database,
            cipher,
            factory,
            sessions: Mutex::new(HashMap::new()),
            bt_runtime: bt::BtRuntime::default(),
        }
    }

    pub(crate) const fn encryption_available(&self) -> bool {
        self.cipher.is_some()
    }

    fn cipher(&self) -> Result<&CredentialCipher, DownloadServiceError> {
        self.cipher
            .as_deref()
            .ok_or(DownloadServiceError::CipherUnavailable)
    }

    pub(crate) async fn list_clients(
        &self,
    ) -> Result<Vec<DownloadClientRecord>, DownloadServiceError> {
        Ok(DownloadClientRepository::new(&self.database).list().await?)
    }

    pub(crate) async fn create_client(
        &self,
        input: ClientInput,
    ) -> Result<DownloadClientRecord, DownloadServiceError> {
        let cipher = self.cipher()?;
        let draft = validated_draft(&input)?;
        let password = input.password.unwrap_or_default();
        let sealed = seal(cipher, Uuid::new_v4(), &password)?;
        Ok(DownloadClientRepository::new(&self.database)
            .create(Uuid::new_v4(), &draft, &sealed)
            .await?)
    }

    pub(crate) async fn update_client(
        &self,
        id: Uuid,
        input: ClientInput,
        revision: i64,
    ) -> Result<DownloadClientRecord, DownloadServiceError> {
        let cipher = self.cipher()?;
        let repository = DownloadClientRepository::new(&self.database);
        let current = repository
            .get(id)
            .await?
            .ok_or(DownloadServiceError::NotFound)?;
        let draft = validated_draft(&input)?;
        let password = if let Some(password) = input.password {
            password
        } else {
            let stored = self.open_password(&current)?;
            if !stored.is_empty() && !same_client_origin(&current, &draft.base_url)? {
                return Err(DownloadServiceError::CredentialRequiredForOriginChange);
            }
            stored
        };
        let sealed = seal(cipher, current.credential_id(), &password)?;
        let updated = repository.update(id, &draft, &sealed, revision).await?;
        self.sessions.lock().await.remove(&id);
        Ok(updated)
    }

    pub(crate) async fn delete_client(
        &self,
        id: Uuid,
        revision: i64,
    ) -> Result<(), DownloadServiceError> {
        let deleted = DownloadClientRepository::new(&self.database)
            .delete(id, revision)
            .await?;
        self.sessions.lock().await.remove(&id);
        if deleted {
            Ok(())
        } else {
            Err(DownloadServiceError::NotFound)
        }
    }

    /// Tests unsaved settings. Without a new password, the stored one is reused only for the
    /// same client address so a saved secret cannot be sent to a different host.
    pub(crate) async fn test_client(
        &self,
        id: Option<Uuid>,
        input: ClientInput,
    ) -> Result<(), DownloadServiceError> {
        let draft = validated_draft(&input)?;
        let password = match (input.password, id) {
            (Some(password), _) => password,
            (None, None) => Zeroizing::new(String::new()),
            (None, Some(id)) => {
                let current = DownloadClientRepository::new(&self.database)
                    .get(id)
                    .await?
                    .ok_or(DownloadServiceError::NotFound)?;
                let stored = self.open_password(&current)?;
                if !stored.is_empty() && !same_client_origin(&current, &draft.base_url)? {
                    return Err(DownloadServiceError::CredentialRequiredForOriginChange);
                }
                stored
            }
        };
        let kind =
            DownloadClientKind::parse(&draft.kind).ok_or(DownloadServiceError::InvalidInput)?;
        let config = DownloadClientConfig::new(kind, &draft.base_url, &draft.username, password)?;
        self.factory.create(config)?.test().await?;
        Ok(())
    }

    pub(crate) async fn list_tasks(&self) -> Result<Vec<DownloadTaskRecord>, DownloadServiceError> {
        Ok(DownloadTaskRepository::new(&self.database)
            .list(TASK_LIST_LIMIT)
            .await?)
    }

    pub(crate) async fn add_task(
        &self,
        input: AddTaskInput,
    ) -> Result<AddedTask, DownloadServiceError> {
        let client_record = DownloadClientRepository::new(&self.database)
            .get(input.client_id)
            .await?
            .ok_or(DownloadServiceError::NotFound)?;
        if !client_record.draft().enabled {
            return Err(DownloadServiceError::ClientDisabled);
        }
        let torrent = IdentifiedTorrent::identify(input.source)?;
        let hash = torrent.info_hash();
        let tasks = DownloadTaskRepository::new(&self.database);
        if let Some(task) = tasks.find_by_hash(input.client_id, &hash.to_hex()).await? {
            return Ok(AddedTask {
                task,
                duplicate: true,
            });
        }

        let relative_path = normalize_relative_path(&input.relative_path)?;
        let server_path = self
            .target_path(input.library_id, input.storage_root_id, &relative_path)
            .await?
            .ok_or(DownloadServiceError::InvalidTarget)?;
        let save_path = client_save_path(client_record.draft(), &server_path)?;

        let client = self.session(&client_record).await?;
        if client.add(&torrent, &save_path).await? == AddOutcome::AlreadyPresent {
            let existing = client.statuses(&[hash]).await?;
            if existing
                .first()
                .is_some_and(|status| !same_path(&status.save_path, &save_path))
            {
                return Err(DownloadServiceError::AlreadyInOtherFolder);
            }
        }
        let name = torrent.name().map_or_else(|| hash.to_hex(), str::to_owned);
        let task = tasks
            .insert(&NewDownloadTask {
                client_id: input.client_id,
                library_id: input.library_id,
                storage_root_id: input.storage_root_id,
                relative_path,
                info_hash: hash.to_hex(),
                name,
            })
            .await;
        match task {
            Ok(task) => Ok(AddedTask {
                task,
                duplicate: false,
            }),
            // A concurrent submission of the same torrent won the insert.
            Err(DownloadRepositoryError::DuplicateTask) => Ok(AddedTask {
                task: tasks
                    .find_by_hash(input.client_id, &hash.to_hex())
                    .await?
                    .ok_or(DownloadServiceError::NotFound)?,
                duplicate: true,
            }),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) async fn delete_task(
        &self,
        id: Uuid,
        remove_from_client: bool,
    ) -> Result<(), DownloadServiceError> {
        let tasks = DownloadTaskRepository::new(&self.database);
        let task = tasks.get(id).await?.ok_or(DownloadServiceError::NotFound)?;
        if remove_from_client {
            let record = DownloadClientRepository::new(&self.database)
                .get(task.client_id)
                .await?
                .ok_or(DownloadServiceError::NotFound)?;
            let hash = InfoHash::from_hex(&task.info_hash)?;
            self.session(&record).await?.remove(hash, false).await?;
        }
        if tasks.delete(id).await? {
            Ok(())
        } else {
            Err(DownloadServiceError::NotFound)
        }
    }

    /// Polls every client with tracked torrents once, recording progress and queueing a
    /// library scan for each completed download.
    pub(crate) async fn poll_once(&self) -> Result<(), DownloadServiceError> {
        let tasks = DownloadTaskRepository::new(&self.database);
        let mut by_client = HashMap::<Uuid, Vec<DownloadTaskRecord>>::new();
        for task in tasks.downloading().await? {
            by_client.entry(task.client_id).or_default().push(task);
        }
        let clients = DownloadClientRepository::new(&self.database);
        for (client_id, client_tasks) in by_client {
            let Some(record) = clients.get(client_id).await? else {
                continue;
            };
            if !record.draft().enabled {
                tasks
                    .flag_client_problem(client_id, problem::CLIENT_DISABLED)
                    .await?;
                continue;
            }
            let statuses = match self.client_statuses(&record, &client_tasks).await {
                Ok(statuses) => statuses,
                Err(code) => {
                    tasks.flag_client_problem(client_id, code).await?;
                    continue;
                }
            };
            for task in client_tasks {
                let status = statuses.get(&task.info_hash);
                if let Err(error) = self.apply_status(&task, status).await {
                    tracing::warn!(task_id = %task.id, error = %error, "Download task update failed");
                }
            }
        }
        self.poll_bt_once().await
    }

    async fn client_statuses(
        &self,
        record: &DownloadClientRecord,
        tasks: &[DownloadTaskRecord],
    ) -> Result<HashMap<String, TorrentStatus>, &'static str> {
        let hashes = tasks
            .iter()
            .filter_map(|task| InfoHash::from_hex(&task.info_hash).ok())
            .collect::<Vec<_>>();
        self.statuses_for(record, &hashes).await
    }

    /// Reads torrent statuses keyed by hex hash, mapping failures to a problem code.
    async fn statuses_for(
        &self,
        record: &DownloadClientRecord,
        hashes: &[InfoHash],
    ) -> Result<HashMap<String, TorrentStatus>, &'static str> {
        let client = self.session(record).await.map_err(|error| {
            tracing::warn!(client_id = %record.id(), error = %error, "Download client session failed");
            problem::INVALID_RESPONSE
        })?;
        match client.statuses(hashes).await {
            Ok(statuses) => Ok(statuses
                .into_iter()
                .map(|status| (status.info_hash.to_hex(), status))
                .collect()),
            Err(error) => {
                // Drop the cached session so the next poll logs in again.
                self.sessions.lock().await.remove(&record.id());
                Err(match error {
                    DownloadClientError::AuthenticationFailed => problem::AUTHENTICATION_FAILED,
                    DownloadClientError::Unreachable => problem::UNREACHABLE,
                    _ => problem::INVALID_RESPONSE,
                })
            }
        }
    }

    async fn apply_status(
        &self,
        task: &DownloadTaskRecord,
        status: Option<&TorrentStatus>,
    ) -> Result<(), DownloadServiceError> {
        let tasks = DownloadTaskRepository::new(&self.database);
        let Some(status) = status else {
            if Utc::now() - task.created_at > MISSING_GRACE {
                tasks
                    .mark_terminal(
                        task.id,
                        DownloadTaskState::Missing,
                        problem::REMOVED_FROM_CLIENT,
                    )
                    .await?;
            }
            return Ok(());
        };
        if status.complete {
            return self.complete(task).await;
        }
        tasks
            .record_progress(
                task.id,
                &DownloadTaskProgress {
                    name: Some(status.name.clone()),
                    client_state: Some(status.client_state.clone()),
                    progress_basis_points: basis_points(status.progress),
                    download_rate: i64::try_from(status.download_rate).unwrap_or(i64::MAX),
                    total_size: i64::try_from(status.total_size).unwrap_or(i64::MAX),
                    problem: status.errored.then(|| problem::TORRENT_ERROR.to_owned()),
                },
            )
            .await?;
        Ok(())
    }

    async fn complete(&self, task: &DownloadTaskRecord) -> Result<(), DownloadServiceError> {
        let tasks = DownloadTaskRepository::new(&self.database);
        let target = match self
            .target_path(task.library_id, task.storage_root_id, &task.relative_path)
            .await
        {
            Ok(target) => target,
            // The folder was retargeted to a non-filesystem provider after submission.
            Err(DownloadServiceError::InvalidTarget) => None,
            Err(error) => return Err(error),
        };
        let Some(path) = target else {
            tasks
                .mark_terminal(
                    task.id,
                    DownloadTaskState::Failed,
                    problem::LIBRARY_UNAVAILABLE,
                )
                .await?;
            return Ok(());
        };
        if !tokio::fs::metadata(&path)
            .await
            .is_ok_and(|metadata| metadata.is_dir())
        {
            tasks
                .mark_terminal(
                    task.id,
                    DownloadTaskState::Failed,
                    problem::PATH_UNAVAILABLE,
                )
                .await?;
            return Ok(());
        }
        match FullScanRepository::new(&self.database)
            .enqueue_root_scan(
                LibraryId::from_uuid(task.library_id),
                StorageRootId::from_uuid(task.storage_root_id),
                SCAN_PRIORITY,
            )
            .await
        {
            Ok(submission) => {
                if tasks
                    .mark_completed(task.id, submission.job().id().as_uuid())
                    .await?
                {
                    tracing::info!(task_id = %task.id, "Download completed; library scan queued");
                }
            }
            Err(
                FullScanRepositoryError::UnavailableLibraryRoot
                | FullScanRepositoryError::StaleLibrary,
            ) => {
                tasks
                    .mark_terminal(
                        task.id,
                        DownloadTaskState::Failed,
                        problem::LIBRARY_UNAVAILABLE,
                    )
                    .await?;
            }
            // Transient: the task stays Downloading and the next poll retries.
            Err(error) => {
                tracing::warn!(
                    task_id = %task.id,
                    error = %error,
                    "Could not queue scan for completed download"
                );
            }
        }
        Ok(())
    }

    /// Resolves a filesystem library root plus relative folder to an absolute path on this host.
    async fn target_path(
        &self,
        library_id: Uuid,
        storage_root_id: Uuid,
        relative_path: &str,
    ) -> Result<Option<PathBuf>, DownloadServiceError> {
        let Some(binding) = LibraryFolderRepository::new(&self.database)
            .binding(library_id, storage_root_id)
            .await?
        else {
            return Ok(None);
        };
        if binding.provider.as_deref() != Some("filesystem") {
            return Err(DownloadServiceError::InvalidTarget);
        }
        let Some(root) = binding.root_path else {
            return Ok(None);
        };
        let mut path = PathBuf::from(root);
        for component in relative_path.split('/').filter(|part| !part.is_empty()) {
            path.push(component);
        }
        Ok(Some(path))
    }

    async fn session(
        &self,
        record: &DownloadClientRecord,
    ) -> Result<Arc<dyn DownloadClient>, DownloadServiceError> {
        let mut sessions = self.sessions.lock().await;
        if let Some((revision, client)) = sessions.get(&record.id())
            && *revision == record.revision()
        {
            return Ok(Arc::clone(client));
        }
        let kind = DownloadClientKind::parse(&record.draft().kind)
            .ok_or(DownloadServiceError::InvalidInput)?;
        let config = DownloadClientConfig::new(
            kind,
            &record.draft().base_url,
            &record.draft().username,
            self.open_password(record)?,
        )?;
        let client = self.factory.create(config)?;
        sessions.insert(record.id(), (record.revision(), Arc::clone(&client)));
        Ok(client)
    }

    fn open_password(
        &self,
        record: &DownloadClientRecord,
    ) -> Result<Zeroizing<String>, DownloadServiceError> {
        let plaintext = self.cipher()?.open(
            record.credential_id(),
            DOWNLOAD_CLIENT_CREDENTIAL_PROVIDER,
            record.envelope(),
        )?;
        let stored: StoredCredential =
            serde_json::from_slice(&plaintext).map_err(|_| DownloadServiceError::InvalidInput)?;
        Ok(Zeroizing::new(stored.password))
    }
}

fn seal(
    cipher: &CredentialCipher,
    credential_id: Uuid,
    password: &str,
) -> Result<tjxy_credentials::SealedCredential, DownloadServiceError> {
    let payload = Zeroizing::new(
        serde_json::to_vec(&StoredCredential {
            password: password.to_owned(),
        })
        .map_err(|_| DownloadServiceError::InvalidInput)?,
    );
    Ok(cipher.seal_bound(credential_id, DOWNLOAD_CLIENT_CREDENTIAL_PROVIDER, &payload)?)
}

fn same_client_origin(
    current: &DownloadClientRecord,
    next_base_url: &str,
) -> Result<bool, DownloadServiceError> {
    Ok(same_origin(
        &normalize_base_url(&current.draft().base_url)?,
        &normalize_base_url(next_base_url)?,
    ))
}

fn validated_draft(input: &ClientInput) -> Result<DownloadClientDraft, DownloadServiceError> {
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
        return Err(DownloadServiceError::InvalidInput);
    }
    let kind = DownloadClientKind::parse(&input.kind).ok_or(DownloadServiceError::InvalidInput)?;
    let base_url = normalize_base_url(&input.base_url)?;
    let username = input.username.trim();
    let client_path_prefix = optional_prefix(input.client_path_prefix.as_deref())?;
    let server_path_prefix = optional_prefix(input.server_path_prefix.as_deref())?;
    match (&client_path_prefix, &server_path_prefix) {
        (Some(_), Some(server)) if Path::new(server).is_absolute() => {}
        (None, None) => {}
        _ => return Err(DownloadServiceError::InvalidInput),
    }
    // Also validates username and password bounds once more at the protocol boundary.
    DownloadClientConfig::new(
        kind,
        base_url.as_str(),
        username,
        input
            .password
            .clone()
            .unwrap_or_else(|| Zeroizing::new(String::new())),
    )?;
    Ok(DownloadClientDraft {
        name: name.to_owned(),
        kind: kind.as_str().to_owned(),
        base_url: base_url.as_str().to_owned(),
        username: username.to_owned(),
        client_path_prefix,
        server_path_prefix,
        enabled: input.enabled,
    })
}

fn optional_prefix(value: Option<&str>) -> Result<Option<String>, DownloadServiceError> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if value.chars().count() > MAX_RELATIVE_PATH_CHARS || value.chars().any(char::is_control) {
        return Err(DownloadServiceError::InvalidInput);
    }
    Ok(Some(value.to_owned()))
}

/// Normalizes an administrator-entered sub-folder to `a/b` form, refusing anything that could
/// escape the library root.
fn normalize_relative_path(value: &str) -> Result<String, DownloadServiceError> {
    let value = value.trim();
    if value.chars().count() > MAX_RELATIVE_PATH_CHARS || value.chars().any(char::is_control) {
        return Err(DownloadServiceError::InvalidInput);
    }
    let mut parts = Vec::new();
    for part in value.split(['/', '\\']).filter(|part| !part.is_empty()) {
        let mut components = Path::new(part).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(_)), None) => parts.push(part),
            _ => return Err(DownloadServiceError::InvalidInput),
        }
    }
    Ok(parts.join("/"))
}

/// Translates a path on this host into the download client's path namespace.
fn client_save_path(
    draft: &DownloadClientDraft,
    server_path: &Path,
) -> Result<String, DownloadServiceError> {
    let path = match (&draft.client_path_prefix, &draft.server_path_prefix) {
        (Some(client_prefix), Some(server_prefix)) => {
            let remainder = server_path
                .strip_prefix(server_prefix)
                .map_err(|_| DownloadServiceError::InvalidTarget)?;
            let separator = if client_prefix.contains('\\') && !client_prefix.contains('/') {
                '\\'
            } else {
                '/'
            };
            let mut path = client_prefix.trim_end_matches(['/', '\\']).to_owned();
            for component in remainder.components() {
                let Component::Normal(part) = component else {
                    return Err(DownloadServiceError::InvalidTarget);
                };
                path.push(separator);
                path.push_str(part.to_str().ok_or(DownloadServiceError::InvalidTarget)?);
            }
            if path.is_empty() {
                separator.to_string()
            } else {
                path
            }
        }
        _ => server_path
            .to_str()
            .ok_or(DownloadServiceError::InvalidTarget)?
            .to_owned(),
    };
    if path.chars().count() > MAX_SAVE_PATH_CHARS {
        return Err(DownloadServiceError::InvalidTarget);
    }
    Ok(path)
}

fn same_path(left: &str, right: &str) -> bool {
    left.trim_end_matches(['/', '\\']) == right.trim_end_matches(['/', '\\'])
}

fn basis_points(progress: f64) -> i32 {
    // Bounded to 0..=10_000 before the cast.
    #[allow(clippy::cast_possible_truncation)]
    let value = (progress.clamp(0.0, 1.0) * 10_000.0).round() as i32;
    value
}

pub(crate) fn spawn_download_monitor(service: Arc<DownloadService>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(MONITOR_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if let Err(error) = service.poll_once().await {
                tracing::warn!(error = %error, "Download monitor poll failed");
            }
        }
    });
}

// ---------------------------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct ClientRequest {
    name: String,
    kind: String,
    base_url: String,
    #[serde(default)]
    username: String,
    password: Option<Zeroizing<String>>,
    client_path_prefix: Option<String>,
    server_path_prefix: Option<String>,
    enabled: bool,
    revision: Option<i64>,
}

impl ClientRequest {
    fn into_input(self) -> (ClientInput, Option<i64>) {
        (
            ClientInput {
                name: self.name,
                kind: self.kind,
                base_url: self.base_url,
                username: self.username,
                password: self.password,
                client_path_prefix: self.client_path_prefix,
                server_path_prefix: self.server_path_prefix,
                enabled: self.enabled,
            },
            self.revision,
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct TestClientRequest {
    id: Option<Uuid>,
    kind: String,
    base_url: String,
    #[serde(default)]
    username: String,
    password: Option<Zeroizing<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct DeleteClientRequest {
    revision: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct AddTaskRequest {
    client_id: Uuid,
    library_id: Uuid,
    storage_root_id: Uuid,
    #[serde(default)]
    relative_path: String,
    magnet_uri: Option<String>,
    /// Base64-encoded `.torrent` file.
    torrent_file: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct DeleteTaskRequest {
    #[serde(default)]
    remove_from_client: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct ClientListDto {
    items: Vec<ClientDto>,
    encryption_available: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct ClientDto {
    id: Uuid,
    name: String,
    kind: String,
    base_url: String,
    username: String,
    client_path_prefix: Option<String>,
    server_path_prefix: Option<String>,
    enabled: bool,
    revision: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct TaskListDto {
    items: Vec<TaskDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct TaskDto {
    id: Uuid,
    client_id: Uuid,
    library_id: Uuid,
    storage_root_id: Uuid,
    relative_path: String,
    info_hash: String,
    name: String,
    state: &'static str,
    problem: Option<String>,
    client_state: Option<String>,
    progress: f64,
    download_rate: i64,
    total_size: i64,
    scan_job_id: Option<Uuid>,
    created_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct AddTaskDto {
    task: TaskDto,
    duplicate: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct TestResultDto {
    status: &'static str,
}

fn client_dto(record: &DownloadClientRecord) -> ClientDto {
    let draft = record.draft();
    ClientDto {
        id: record.id(),
        name: draft.name.clone(),
        kind: draft.kind.clone(),
        base_url: draft.base_url.clone(),
        username: draft.username.clone(),
        client_path_prefix: draft.client_path_prefix.clone(),
        server_path_prefix: draft.server_path_prefix.clone(),
        enabled: draft.enabled,
        revision: record.revision(),
    }
}

fn task_dto(task: DownloadTaskRecord) -> TaskDto {
    TaskDto {
        id: task.id,
        client_id: task.client_id,
        library_id: task.library_id,
        storage_root_id: task.storage_root_id,
        relative_path: task.relative_path,
        info_hash: task.info_hash,
        name: task.name,
        state: task.state.as_str(),
        problem: task.problem,
        client_state: task.client_state,
        progress: f64::from(task.progress_basis_points) / 10_000.0,
        download_rate: task.download_rate,
        total_size: task.total_size,
        scan_job_id: task.scan_job_id,
        created_at: task.created_at,
        completed_at: task.completed_at,
    }
}

async fn admin_service(
    state: &AppState,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Arc<DownloadService>, Response> {
    auth::authenticated_administrator(state, headers, query).await?;
    state
        .downloads
        .clone()
        .ok_or_else(|| StatusCode::SERVICE_UNAVAILABLE.into_response())
}

pub(crate) async fn list_clients(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let service = match admin_service(&state, &headers, query.as_deref()).await {
        Ok(service) => service,
        Err(response) => return no_store(response),
    };
    no_store(match service.list_clients().await {
        Ok(clients) => Json(ClientListDto {
            items: clients.iter().map(client_dto).collect(),
            encryption_available: service.encryption_available(),
        })
        .into_response(),
        Err(error) => error_response(&error),
    })
}

pub(crate) async fn create_client(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let service = match admin_service(&state, &headers, query.as_deref()).await {
        Ok(service) => service,
        Err(response) => return no_store(response),
    };
    let request: ClientRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    let (input, revision) = request.into_input();
    if revision.is_some() {
        return no_store(StatusCode::BAD_REQUEST.into_response());
    }
    no_store(match service.create_client(input).await {
        Ok(record) => (StatusCode::CREATED, Json(client_dto(&record))).into_response(),
        Err(error) => error_response(&error),
    })
}

pub(crate) async fn update_client(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
    body: Bytes,
) -> Response {
    let service = match admin_service(&state, &headers, query.as_deref()).await {
        Ok(service) => service,
        Err(response) => return no_store(response),
    };
    let request: ClientRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    let (input, revision) = request.into_input();
    let Some(revision) = revision else {
        return no_store(StatusCode::BAD_REQUEST.into_response());
    };
    no_store(match service.update_client(id, input, revision).await {
        Ok(record) => Json(client_dto(&record)).into_response(),
        Err(error) => error_response(&error),
    })
}

pub(crate) async fn delete_client(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
    body: Bytes,
) -> Response {
    let service = match admin_service(&state, &headers, query.as_deref()).await {
        Ok(service) => service,
        Err(response) => return no_store(response),
    };
    let request: DeleteClientRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(match service.delete_client(id, request.revision).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => error_response(&error),
    })
}

pub(crate) async fn test_client(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let service = match admin_service(&state, &headers, query.as_deref()).await {
        Ok(service) => service,
        Err(response) => return no_store(response),
    };
    let request: TestClientRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    let input = ClientInput {
        name: "test".to_owned(),
        kind: request.kind,
        base_url: request.base_url,
        username: request.username,
        password: request.password,
        client_path_prefix: None,
        server_path_prefix: None,
        enabled: true,
    };
    no_store(match service.test_client(request.id, input).await {
        Ok(()) => Json(TestResultDto { status: "Success" }).into_response(),
        Err(error) => error_response(&error),
    })
}

pub(crate) async fn list_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let service = match admin_service(&state, &headers, query.as_deref()).await {
        Ok(service) => service,
        Err(response) => return no_store(response),
    };
    no_store(match service.list_tasks().await {
        Ok(tasks) => Json(TaskListDto {
            items: tasks.into_iter().map(task_dto).collect(),
        })
        .into_response(),
        Err(error) => error_response(&error),
    })
}

pub(crate) async fn add_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let service = match admin_service(&state, &headers, query.as_deref()).await {
        Ok(service) => service,
        Err(response) => return no_store(response),
    };
    let request: AddTaskRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    let source = match (request.magnet_uri, request.torrent_file) {
        (Some(magnet), None) => TorrentSource::Magnet(magnet),
        (None, Some(encoded)) => match STANDARD.decode(encoded.trim()) {
            Ok(bytes) => TorrentSource::File(bytes),
            Err(_) => return no_store(StatusCode::BAD_REQUEST.into_response()),
        },
        _ => return no_store(StatusCode::BAD_REQUEST.into_response()),
    };
    let input = AddTaskInput {
        client_id: request.client_id,
        library_id: request.library_id,
        storage_root_id: request.storage_root_id,
        relative_path: request.relative_path,
        source,
    };
    no_store(match service.add_task(input).await {
        Ok(added) => (
            if added.duplicate {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            },
            Json(AddTaskDto {
                task: task_dto(added.task),
                duplicate: added.duplicate,
            }),
        )
            .into_response(),
        Err(error) => error_response(&error),
    })
}

pub(crate) async fn delete_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
    body: Bytes,
) -> Response {
    let service = match admin_service(&state, &headers, query.as_deref()).await {
        Ok(service) => service,
        Err(response) => return no_store(response),
    };
    let request: DeleteTaskRequest = if body.is_empty() {
        DeleteTaskRequest {
            remove_from_client: false,
        }
    } else {
        match json_body(&headers, &body) {
            Ok(request) => request,
            Err(status) => return no_store(status.into_response()),
        }
    };
    no_store(
        match service.delete_task(id, request.remove_from_client).await {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(error) => error_response(&error),
        },
    )
}

fn json_body<T: serde::de::DeserializeOwned>(
    headers: &HeaderMap,
    body: &[u8],
) -> Result<T, StatusCode> {
    if !auth::is_json_content_type(headers) {
        return Err(StatusCode::BAD_REQUEST);
    }
    serde_json::from_slice(body).map_err(|_| StatusCode::BAD_REQUEST)
}

fn error_response(error: &DownloadServiceError) -> Response {
    let status = match error {
        DownloadServiceError::InvalidInput
        | DownloadServiceError::InvalidTarget
        | DownloadServiceError::CredentialRequiredForOriginChange
        | DownloadServiceError::Client(
            DownloadClientError::InvalidBaseUrl
            | DownloadClientError::InvalidCredential
            | DownloadClientError::InvalidTorrent
            | DownloadClientError::InvalidSavePath,
        )
        | DownloadServiceError::Repository(DownloadRepositoryError::InvalidInput)
        | DownloadServiceError::BtInvalidRoot
        | DownloadServiceError::BtRootOverlapsLibrary
        | DownloadServiceError::BtRootOutsideMapping
        | DownloadServiceError::BtRepository(tjxy_db::BtRepositoryError::InvalidInput) => {
            StatusCode::BAD_REQUEST
        }
        DownloadServiceError::NotFound => StatusCode::NOT_FOUND,
        DownloadServiceError::BtAccessDenied | DownloadServiceError::BtNoPermission => {
            StatusCode::FORBIDDEN
        }
        DownloadServiceError::BtNotConfigured
        | DownloadServiceError::BtQuotaExceeded
        | DownloadServiceError::BtTooManyActive
        | DownloadServiceError::BtTrafficExceeded
        | DownloadServiceError::BtNotRetryable
        | DownloadServiceError::BtNotComplete
        | DownloadServiceError::BtNotOrphan
        | DownloadServiceError::BtTorrentRemoving
        | DownloadServiceError::BtInLibrary
        | DownloadServiceError::BtRepository(
            tjxy_db::BtRepositoryError::RevisionConflict
            | tjxy_db::BtRepositoryError::DuplicateTorrent
            | tjxy_db::BtRepositoryError::NameTaken,
        )
        | DownloadServiceError::ClientDisabled
        | DownloadServiceError::AlreadyInOtherFolder
        | DownloadServiceError::Repository(
            DownloadRepositoryError::NameConflict
            | DownloadRepositoryError::RevisionConflict
            | DownloadRepositoryError::CredentialIdentityConflict
            | DownloadRepositoryError::DuplicateTask
            | DownloadRepositoryError::ClientInUse,
        ) => StatusCode::CONFLICT,
        DownloadServiceError::Client(
            DownloadClientError::AuthenticationFailed | DownloadClientError::Rejected,
        ) => StatusCode::UNPROCESSABLE_ENTITY,
        DownloadServiceError::Client(
            DownloadClientError::Unreachable
            | DownloadClientError::InvalidResponse
            | DownloadClientError::Unsupported,
        ) => StatusCode::BAD_GATEWAY,
        DownloadServiceError::CipherUnavailable
        | DownloadServiceError::Client(DownloadClientError::Setup)
        | DownloadServiceError::Credential(_)
        | DownloadServiceError::Library(_)
        | DownloadServiceError::BtFileUnavailable
        | DownloadServiceError::BtNotYetAvailable
        | DownloadServiceError::BtRepository(_)
        | DownloadServiceError::Repository(_) => StatusCode::SERVICE_UNAVAILABLE,
    };
    if status == StatusCode::SERVICE_UNAVAILABLE {
        tracing::error!(error = %error, "Download administration failed");
    }
    status.into_response()
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(client: Option<&str>, server: Option<&str>) -> DownloadClientDraft {
        DownloadClientDraft {
            name: "NAS".into(),
            kind: "Transmission".into(),
            base_url: "http://nas.local:9091/".into(),
            username: String::new(),
            client_path_prefix: client.map(str::to_owned),
            server_path_prefix: server.map(str::to_owned),
            enabled: true,
        }
    }

    #[test]
    fn relative_paths_cannot_escape_the_library_root() {
        assert_eq!(
            normalize_relative_path(" Shows/ Season 1 ").unwrap(),
            "Shows/ Season 1"
        );
        assert_eq!(normalize_relative_path("a\\b//c/").unwrap(), "a/b/c");
        assert_eq!(normalize_relative_path("").unwrap(), "");
        for invalid in ["../x", "a/../../b", "./a", "a/.", "a\u{0}b"] {
            assert!(normalize_relative_path(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn save_path_is_mapped_into_the_client_namespace() {
        let server = Path::new("/mnt/media/Movies/New");
        assert_eq!(
            client_save_path(&draft(None, None), server).unwrap(),
            "/mnt/media/Movies/New"
        );
        assert_eq!(
            client_save_path(&draft(Some("/downloads/"), Some("/mnt/media")), server).unwrap(),
            "/downloads/Movies/New"
        );
        assert_eq!(
            client_save_path(&draft(Some("D:\\Media"), Some("/mnt/media")), server).unwrap(),
            "D:\\Media\\Movies\\New"
        );
        assert!(matches!(
            client_save_path(&draft(Some("/downloads"), Some("/srv/other")), server),
            Err(DownloadServiceError::InvalidTarget)
        ));
    }

    #[test]
    fn progress_is_stored_as_bounded_basis_points() {
        assert_eq!(basis_points(0.42), 4_200);
        assert_eq!(basis_points(1.5), 10_000);
        assert_eq!(basis_points(-1.0), 0);
        assert_eq!(basis_points(f64::NAN), 0);
    }
}
