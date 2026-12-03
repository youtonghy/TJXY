//! Per-user BT download space, separate from the media libraries.
//!
//! Each torrent is downloaded once into `<root>/<info-hash>` and shared by every user who
//! submitted it; ownership lives only in the database. When the last owner removes a torrent it
//! is removed from the download client together with its data. Files are read straight from the
//! shared folder without following symbolic links, so per-user visibility never depends on the
//! filesystem layout.

use std::{
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Path as AxumPath, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tjxy_db::{
    AuthenticatedPrincipal, BtFileRecord, BtMediaKind, BtOwnerRecord, BtPlaybackTicketDraft,
    BtRepository, BtRepositoryError, BtSettings, BtTorrentRecord, BtTorrentState,
    DownloadClientRepository, DownloadTaskProgress, DownloadTaskRepository, LibraryRepository,
    NewBtFile, NewBtTorrent,
};
use tjxy_download_client::{
    AddOutcome, DownloadClientError, IdentifiedTorrent, InfoHash, TorrentSource, TorrentStatus,
};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use super::{
    DownloadService, DownloadServiceError, MISSING_GRACE, basis_points, client_save_path,
    json_body, no_store, problem, same_path,
};
use crate::{AppState, auth, stream};

const TORRENT_LIST_LIMIT: u64 = 200;
const ADMIN_LIST_LIMIT: u64 = 500;
/// Files beyond this many in one torrent are not listed.
const MAX_LISTED_FILES: usize = 5_000;
const MAX_FOLDER_DEPTH: usize = 16;
const TICKET_LIFETIME: chrono::Duration = chrono::Duration::hours(6);
const MAX_ROOT_PATH_CHARS: usize = 1024;

const VIDEO_EXTENSIONS: &[(&str, &str)] = &[
    ("mp4", "video/mp4"),
    ("m4v", "video/mp4"),
    ("mkv", "video/x-matroska"),
    ("webm", "video/webm"),
    ("mov", "video/quicktime"),
    ("avi", "video/x-msvideo"),
    ("ts", "video/mp2t"),
    ("m2ts", "video/mp2t"),
    ("wmv", "video/x-ms-wmv"),
    ("flv", "video/x-flv"),
];
const AUDIO_EXTENSIONS: &[(&str, &str)] = &[
    ("mp3", "audio/mpeg"),
    ("flac", "audio/flac"),
    ("m4a", "audio/mp4"),
    ("aac", "audio/aac"),
    ("ogg", "audio/ogg"),
    ("opus", "audio/ogg"),
    ("wav", "audio/wav"),
];

pub(crate) struct AddedBtTorrent {
    torrent: BtTorrentRecord,
    duplicate: bool,
}

pub(crate) struct IssuedBtTicket {
    secret: String,
    expires_at: DateTime<Utc>,
}

struct OpenedBtFile {
    file: tokio::fs::File,
    size: u64,
    etag: String,
    content_type: &'static str,
}

impl DownloadService {
    fn bt(&self) -> BtRepository<'_> {
        BtRepository::new(&self.database)
    }

    /// Whether this user may use the BT space: administrators always, others when granted.
    pub(crate) async fn bt_has_access(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> Result<bool, DownloadServiceError> {
        if principal.user().is_admin() {
            return Ok(true);
        }
        Ok(self
            .bt()
            .has_access(principal.user().id().as_uuid())
            .await?)
    }

    /// Whether new torrents can be submitted at all.
    pub(crate) async fn bt_configured(&self) -> Result<bool, DownloadServiceError> {
        Ok(self.encryption_available() && self.bt().settings().await?.is_some())
    }

    async fn require_access(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> Result<Uuid, DownloadServiceError> {
        if self.bt_has_access(principal).await? {
            Ok(principal.user().id().as_uuid())
        } else {
            Err(DownloadServiceError::BtAccessDenied)
        }
    }

    pub(crate) async fn bt_list(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> Result<Vec<BtTorrentRecord>, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        Ok(self.bt().list_for_user(user_id, TORRENT_LIST_LIMIT).await?)
    }

    /// Adds a torrent to this user's space. A torrent another user already submitted is shared
    /// instead of being sent to the client again.
    pub(crate) async fn bt_add(
        &self,
        principal: &AuthenticatedPrincipal,
        source: TorrentSource,
    ) -> Result<AddedBtTorrent, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let settings = self
            .bt()
            .settings()
            .await?
            .ok_or(DownloadServiceError::BtNotConfigured)?;
        let torrent = IdentifiedTorrent::identify(source)?;
        let hash = torrent.info_hash();
        if let Some(added) = self.share_existing(&hash, user_id).await? {
            return Ok(added);
        }

        let client_record = DownloadClientRepository::new(&self.database)
            .get(settings.client_id)
            .await?
            .ok_or(DownloadServiceError::BtNotConfigured)?;
        if !client_record.draft().enabled {
            return Err(DownloadServiceError::ClientDisabled);
        }
        if DownloadTaskRepository::new(&self.database)
            .find_by_hash(settings.client_id, &hash.to_hex())
            .await?
            .is_some()
        {
            return Err(DownloadServiceError::BtInLibrary);
        }
        let folder = Path::new(&settings.root_path).join(hash.to_hex());
        let save_path = client_save_path(client_record.draft(), &folder)?;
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
        match self
            .bt()
            .insert_with_owner(
                &NewBtTorrent {
                    client_id: settings.client_id,
                    info_hash: hash.to_hex(),
                    root_path: settings.root_path.clone(),
                    name,
                },
                user_id,
            )
            .await
        {
            Ok(torrent) => Ok(AddedBtTorrent {
                torrent,
                duplicate: false,
            }),
            // Another user submitted the same torrent concurrently.
            Err(BtRepositoryError::DuplicateTorrent) => self
                .share_existing(&hash, user_id)
                .await?
                .ok_or(DownloadServiceError::BtTorrentRemoving),
            Err(error) => Err(error.into()),
        }
    }

    async fn share_existing(
        &self,
        hash: &InfoHash,
        user_id: Uuid,
    ) -> Result<Option<AddedBtTorrent>, DownloadServiceError> {
        let repository = self.bt();
        let Some(existing) = repository.find_by_hash(&hash.to_hex()).await? else {
            return Ok(None);
        };
        if repository.add_owner(existing.id, user_id).await?.is_none() {
            return Err(DownloadServiceError::BtTorrentRemoving);
        }
        Ok(Some(AddedBtTorrent {
            torrent: existing,
            duplicate: true,
        }))
    }

    /// Removes the torrent from this user's space; the last owner's removal deletes the data.
    pub(crate) async fn bt_remove(
        &self,
        principal: &AuthenticatedPrincipal,
        torrent_id: Uuid,
    ) -> Result<(), DownloadServiceError> {
        let user_id = principal.user().id().as_uuid();
        if !self.bt().remove_owner(torrent_id, user_id).await? {
            return Err(DownloadServiceError::NotFound);
        }
        self.reap_unowned(torrent_id).await;
        Ok(())
    }

    pub(crate) async fn bt_files(
        &self,
        principal: &AuthenticatedPrincipal,
        torrent_id: Uuid,
    ) -> Result<(BtTorrentRecord, Vec<BtFileRecord>), DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let repository = self.bt();
        let torrent = repository
            .owned(user_id, torrent_id)
            .await?
            .ok_or(DownloadServiceError::NotFound)?;
        let files = repository.files(torrent.id).await?;
        Ok((torrent, files))
    }

    pub(crate) async fn bt_issue_ticket(
        &self,
        principal: &AuthenticatedPrincipal,
        file_id: Uuid,
    ) -> Result<IssuedBtTicket, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let auth_session_id = principal
            .session_id()
            .ok_or(DownloadServiceError::BtAccessDenied)?;
        let repository = self.bt();
        let Some((file, _)) = repository.owned_file(user_id, file_id).await? else {
            return Err(DownloadServiceError::NotFound);
        };
        if file.media_kind == BtMediaKind::Other {
            return Err(DownloadServiceError::InvalidInput);
        }
        let secret = new_ticket_secret();
        let now = Utc::now();
        let expires_at = now + TICKET_LIFETIME;
        repository
            .issue_ticket(&BtPlaybackTicketDraft {
                id: Uuid::new_v4(),
                auth_session_id,
                user_id,
                file_id,
                token_digest: Sha256::digest(secret.as_bytes()).into(),
                expires_at,
                created_at: now,
            })
            .await?;
        Ok(IssuedBtTicket { secret, expires_at })
    }

    async fn bt_open(
        &self,
        user_id: Uuid,
        file_id: Uuid,
    ) -> Result<Option<OpenedBtFile>, DownloadServiceError> {
        let Some((file, torrent)) = self.bt().owned_file(user_id, file_id).await? else {
            return Ok(None);
        };
        let folder = Path::new(&torrent.root_path).join(&torrent.info_hash);
        let relative = PathBuf::from(&file.relative_path);
        let opened = tokio::task::spawn_blocking(move || {
            let file = tjxy_storage_filesystem::open_file_beneath(&folder, &relative)?;
            let metadata = file.metadata()?;
            Ok::<_, std::io::Error>((file, metadata))
        })
        .await
        .map_err(|_| DownloadServiceError::BtFileUnavailable)?;
        let Ok((handle, metadata)) = opened else {
            return Err(DownloadServiceError::BtFileUnavailable);
        };
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_secs());
        Ok(Some(OpenedBtFile {
            file: tokio::fs::File::from_std(handle),
            size: metadata.len(),
            etag: format!("\"{}-{}-{modified}\"", file.id.simple(), metadata.len()),
            content_type: content_type(&file.relative_path),
        }))
    }

    // ----- administrator -----

    pub(crate) async fn bt_settings(&self) -> Result<Option<BtSettings>, DownloadServiceError> {
        Ok(self.bt().settings().await?)
    }

    pub(crate) async fn bt_save_settings(
        &self,
        client_id: Uuid,
        root_path: &str,
        revision: Option<i64>,
    ) -> Result<BtSettings, DownloadServiceError> {
        let client = DownloadClientRepository::new(&self.database)
            .get(client_id)
            .await?
            .ok_or(DownloadServiceError::NotFound)?;
        let root = self.validated_root(root_path).await?;
        // The downloader's path mapping must cover the folder, or every submission would fail.
        client_save_path(
            client.draft(),
            &Path::new(&root).join("0000000000000000000000000000000000000000"),
        )
        .map_err(|_| DownloadServiceError::BtRootOutsideMapping)?;
        Ok(self.bt().save_settings(client_id, &root, revision).await?)
    }

    /// The BT folder must be an existing absolute directory that neither contains nor sits
    /// inside a library folder, so BT content can never be scanned into a library.
    async fn validated_root(&self, root_path: &str) -> Result<String, DownloadServiceError> {
        let trimmed = root_path.trim();
        if trimmed.is_empty()
            || trimmed.chars().count() > MAX_ROOT_PATH_CHARS
            || trimmed.chars().any(char::is_control)
            || !Path::new(trimmed).is_absolute()
        {
            return Err(DownloadServiceError::BtInvalidRoot);
        }
        let canonical = tokio::fs::canonicalize(trimmed)
            .await
            .map_err(|_| DownloadServiceError::BtInvalidRoot)?;
        if !tokio::fs::metadata(&canonical)
            .await
            .is_ok_and(|metadata| metadata.is_dir())
        {
            return Err(DownloadServiceError::BtInvalidRoot);
        }
        let roots = LibraryRepository::new(&self.database)
            .active_filesystem_roots()
            .await
            .map_err(|_| DownloadServiceError::BtInvalidRoot)?;
        for library_root in roots {
            let library_path = tokio::fs::canonicalize(library_root.root_path())
                .await
                .unwrap_or_else(|_| PathBuf::from(library_root.root_path()));
            if canonical.starts_with(&library_path) || library_path.starts_with(&canonical) {
                return Err(DownloadServiceError::BtRootOverlapsLibrary);
            }
        }
        canonical
            .to_str()
            .map(str::to_owned)
            .ok_or(DownloadServiceError::BtInvalidRoot)
    }

    pub(crate) async fn bt_admin_list(
        &self,
    ) -> Result<(Vec<BtTorrentRecord>, Vec<BtOwnerRecord>), DownloadServiceError> {
        let repository = self.bt();
        Ok((
            repository.list_all(ADMIN_LIST_LIMIT).await?,
            repository.owners().await?,
        ))
    }

    pub(crate) async fn bt_admin_remove(
        &self,
        torrent_id: Uuid,
    ) -> Result<(), DownloadServiceError> {
        let repository = self.bt();
        if repository.get(torrent_id).await?.is_none() {
            return Err(DownloadServiceError::NotFound);
        }
        repository.remove_all_owners(torrent_id).await?;
        self.reap_unowned(torrent_id).await;
        Ok(())
    }

    pub(crate) async fn bt_user_access(&self, user_id: Uuid) -> Result<bool, DownloadServiceError> {
        Ok(self.bt().has_access(user_id).await?)
    }

    pub(crate) async fn bt_set_user_access(
        &self,
        user_id: Uuid,
        enabled: bool,
    ) -> Result<(), DownloadServiceError> {
        Ok(self.bt().set_access(user_id, enabled).await?)
    }

    // ----- monitor -----

    /// One BT monitor pass: removes unowned torrents, then tracks downloading ones.
    pub(super) async fn poll_bt_once(&self) -> Result<(), DownloadServiceError> {
        let repository = self.bt();
        for id in repository.unowned_ids().await? {
            repository.mark_removing(id).await?;
        }
        for torrent in repository.in_state(BtTorrentState::Removing).await? {
            self.remove_from_client(&torrent).await;
        }
        let mut by_client = std::collections::HashMap::<Uuid, Vec<BtTorrentRecord>>::new();
        for torrent in repository.in_state(BtTorrentState::Downloading).await? {
            by_client
                .entry(torrent.client_id)
                .or_default()
                .push(torrent);
        }
        let clients = DownloadClientRepository::new(&self.database);
        for (client_id, torrents) in by_client {
            let Some(record) = clients.get(client_id).await? else {
                repository
                    .flag_client_problem(client_id, problem::CLIENT_DISABLED)
                    .await?;
                continue;
            };
            if !record.draft().enabled {
                repository
                    .flag_client_problem(client_id, problem::CLIENT_DISABLED)
                    .await?;
                continue;
            }
            let hashes = torrents
                .iter()
                .filter_map(|torrent| InfoHash::from_hex(&torrent.info_hash).ok())
                .collect::<Vec<_>>();
            let statuses = match self.statuses_for(&record, &hashes).await {
                Ok(statuses) => statuses,
                Err(code) => {
                    repository.flag_client_problem(client_id, code).await?;
                    continue;
                }
            };
            for torrent in torrents {
                if let Err(error) = self
                    .apply_bt_status(&torrent, statuses.get(&torrent.info_hash))
                    .await
                {
                    tracing::warn!(torrent_id = %torrent.id, error = %error, "BT torrent update failed");
                }
            }
        }
        Ok(())
    }

    /// Best effort right after an owner leaves; the monitor retries anything left over.
    async fn reap_unowned(&self, torrent_id: Uuid) {
        let repository = self.bt();
        match repository.mark_removing(torrent_id).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                tracing::warn!(torrent_id = %torrent_id, error = %error, "BT removal could not start");
                return;
            }
        }
        match repository.get(torrent_id).await {
            Ok(Some(torrent)) => self.remove_from_client(&torrent).await,
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(torrent_id = %torrent_id, error = %error, "BT removal lookup failed");
            }
        }
    }

    async fn remove_from_client(&self, torrent: &BtTorrentRecord) {
        let repository = self.bt();
        let outcome = async {
            let record = DownloadClientRepository::new(&self.database)
                .get(torrent.client_id)
                .await?
                .ok_or(DownloadServiceError::NotFound)?;
            let hash = InfoHash::from_hex(&torrent.info_hash)?;
            self.session(&record).await?.remove(hash, true).await?;
            Ok::<_, DownloadServiceError>(())
        }
        .await;
        match outcome {
            Ok(()) => {
                if let Err(error) = repository.delete_removed(torrent.id).await {
                    tracing::warn!(torrent_id = %torrent.id, error = %error, "BT torrent row removal failed");
                }
            }
            Err(error) => {
                let code = match &error {
                    DownloadServiceError::Client(DownloadClientError::AuthenticationFailed) => {
                        problem::AUTHENTICATION_FAILED
                    }
                    DownloadServiceError::Client(DownloadClientError::Unreachable) => {
                        problem::UNREACHABLE
                    }
                    DownloadServiceError::NotFound => problem::CLIENT_DISABLED,
                    _ => problem::INVALID_RESPONSE,
                };
                self.sessions.lock().await.remove(&torrent.client_id);
                tracing::warn!(torrent_id = %torrent.id, error = %error, "BT torrent removal from client failed");
                if let Err(error) = repository.flag_removal_problem(torrent.id, code).await {
                    tracing::warn!(torrent_id = %torrent.id, error = %error, "BT removal problem not recorded");
                }
            }
        }
    }

    async fn apply_bt_status(
        &self,
        torrent: &BtTorrentRecord,
        status: Option<&TorrentStatus>,
    ) -> Result<(), DownloadServiceError> {
        let repository = self.bt();
        let Some(status) = status else {
            if Utc::now() - torrent.created_at > MISSING_GRACE {
                repository
                    .mark_terminal(
                        torrent.id,
                        BtTorrentState::Missing,
                        problem::REMOVED_FROM_CLIENT,
                    )
                    .await?;
            }
            return Ok(());
        };
        if status.complete {
            return self.complete_bt(torrent).await;
        }
        repository
            .record_progress(
                torrent.id,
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

    async fn complete_bt(&self, torrent: &BtTorrentRecord) -> Result<(), DownloadServiceError> {
        let folder = Path::new(&torrent.root_path).join(&torrent.info_hash);
        let listed = tokio::task::spawn_blocking(move || list_files(&folder))
            .await
            .map_err(|_| DownloadServiceError::BtFileUnavailable)?;
        let repository = self.bt();
        match listed {
            Some(files) => {
                let total = files.iter().map(|file| file.size).sum();
                if repository.mark_completed(torrent.id, total, &files).await? {
                    tracing::info!(torrent_id = %torrent.id, files = files.len(), "BT download completed");
                }
            }
            None => {
                repository
                    .mark_terminal(
                        torrent.id,
                        BtTorrentState::Failed,
                        problem::PATH_UNAVAILABLE,
                    )
                    .await?;
            }
        }
        Ok(())
    }
}

/// Lists regular files below a completed torrent folder, skipping symbolic links and anything
/// that is not valid UTF-8. Returns `None` when the folder itself is missing or not a directory.
fn list_files(folder: &Path) -> Option<Vec<NewBtFile>> {
    let metadata = std::fs::symlink_metadata(folder).ok()?;
    if !metadata.is_dir() {
        return None;
    }
    let mut files = Vec::new();
    let mut pending = vec![(folder.to_path_buf(), String::new(), 0_usize)];
    while let Some((directory, prefix, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        let mut entries = entries.filter_map(Result::ok).collect::<Vec<_>>();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries.into_iter().rev() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if file_type.is_dir() {
                if depth < MAX_FOLDER_DEPTH {
                    pending.push((entry.path(), relative, depth + 1));
                }
            } else if file_type.is_file()
                && let Ok(metadata) = entry.metadata()
            {
                files.push(NewBtFile {
                    media_kind: media_kind(&relative),
                    size: i64::try_from(metadata.len()).unwrap_or(i64::MAX),
                    relative_path: relative,
                });
            }
        }
    }
    files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    files.truncate(MAX_LISTED_FILES);
    Some(files)
}

fn extension(path: &str) -> Option<String> {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
}

fn media_kind(path: &str) -> BtMediaKind {
    let Some(extension) = extension(path) else {
        return BtMediaKind::Other;
    };
    if VIDEO_EXTENSIONS
        .iter()
        .any(|(known, _)| *known == extension)
    {
        BtMediaKind::Video
    } else if AUDIO_EXTENSIONS
        .iter()
        .any(|(known, _)| *known == extension)
    {
        BtMediaKind::Audio
    } else {
        BtMediaKind::Other
    }
}

fn content_type(path: &str) -> &'static str {
    let extension = extension(path).unwrap_or_default();
    VIDEO_EXTENSIONS
        .iter()
        .chain(AUDIO_EXTENSIONS)
        .find(|(known, _)| *known == extension)
        .map_or("application/octet-stream", |(_, mime)| mime)
}

fn new_ticket_secret() -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).expect("OS randomness unavailable");
    let mut secret = String::with_capacity(64);
    for byte in bytes {
        secret.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
        secret.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
    }
    secret
}

// ---------------------------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct AddBtRequest {
    magnet_uri: Option<String>,
    /// Base64-encoded `.torrent` file.
    torrent_file: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct SettingsRequest {
    client_id: Uuid,
    root_path: String,
    revision: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct AccessRequest {
    enabled: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct StatusDto {
    enabled: bool,
    configured: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct TorrentDto {
    id: Uuid,
    name: String,
    state: &'static str,
    problem: Option<String>,
    progress: f64,
    download_rate: i64,
    total_size: i64,
    created_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct TorrentListDto {
    items: Vec<TorrentDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct AddedDto {
    torrent: TorrentDto,
    duplicate: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct FileDto {
    id: Uuid,
    path: String,
    size: i64,
    media_kind: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct FilesDto {
    torrent: TorrentDto,
    items: Vec<FileDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct TicketDto {
    stream_url: String,
    expires_at: DateTime<Utc>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SettingsDto {
    client_id: Uuid,
    root_path: String,
    revision: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SettingsEnvelopeDto {
    settings: Option<SettingsDto>,
    encryption_available: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct OwnerDto {
    user_id: Uuid,
    username: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct AdminTorrentDto {
    #[serde(flatten)]
    torrent: TorrentDto,
    info_hash: String,
    client_id: Uuid,
    owners: Vec<OwnerDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct AdminTorrentListDto {
    items: Vec<AdminTorrentDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct AccessDto {
    enabled: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct ErrorDto {
    code: &'static str,
}

fn torrent_dto(torrent: &BtTorrentRecord) -> TorrentDto {
    TorrentDto {
        id: torrent.id,
        name: torrent.name.clone(),
        state: torrent.state.as_str(),
        problem: torrent.problem.clone(),
        progress: f64::from(torrent.progress_basis_points) / 10_000.0,
        download_rate: torrent.download_rate,
        total_size: torrent.total_size,
        created_at: torrent.created_at,
        completed_at: torrent.completed_at,
    }
}

fn settings_dto(settings: BtSettings) -> SettingsDto {
    SettingsDto {
        client_id: settings.client_id,
        root_path: settings.root_path,
        revision: settings.revision,
    }
}

async fn user_service(
    state: &AppState,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<(Arc<DownloadService>, AuthenticatedPrincipal), Response> {
    let principal = auth::authenticated_principal(state, headers, query).await?;
    let service = state
        .downloads
        .clone()
        .ok_or_else(|| StatusCode::SERVICE_UNAVAILABLE.into_response())?;
    Ok((service, principal))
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

macro_rules! service_or_return {
    ($expression:expr) => {
        match $expression.await {
            Ok(value) => value,
            Err(response) => return no_store(response),
        }
    };
}

pub(crate) async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    let result = async {
        Ok::<_, DownloadServiceError>(StatusDto {
            enabled: service.bt_has_access(&principal).await?,
            configured: service.bt_configured().await?,
        })
    }
    .await;
    no_store(match result {
        Ok(status) => Json(status).into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_list(&principal).await {
        Ok(torrents) => Json(TorrentListDto {
            items: torrents.iter().map(torrent_dto).collect(),
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn add(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    let request: AddBtRequest = match json_body(&headers, &body) {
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
    no_store(match service.bt_add(&principal, source).await {
        Ok(added) => (
            if added.duplicate {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            },
            Json(AddedDto {
                torrent: torrent_dto(&added.torrent),
                duplicate: added.duplicate,
            }),
        )
            .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn remove(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_remove(&principal, id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn files(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_files(&principal, id).await {
        Ok((torrent, files)) => Json(FilesDto {
            torrent: torrent_dto(&torrent),
            items: files
                .into_iter()
                .map(|file| FileDto {
                    id: file.id,
                    path: file.relative_path,
                    size: file.size,
                    media_kind: file.media_kind.as_str(),
                })
                .collect(),
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn issue_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(file_id): AxumPath<Uuid>,
) -> Response {
    // Header authentication only: the ticket replaces the token in media URLs.
    let (service, principal) = service_or_return!(user_service(&state, &headers, None));
    let mut response = match service.bt_issue_ticket(&principal, file_id).await {
        Ok(ticket) => Json(TicketDto {
            stream_url: format!(
                "/Bt/Files/{file_id}/stream?PlaybackTicket={}",
                ticket.secret
            ),
            expires_at: ticket.expires_at,
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    };
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    no_store(response)
}

pub(crate) async fn stream_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(file_id): AxumPath<Uuid>,
) -> Response {
    serve(state, headers, query, file_id, false).await
}

pub(crate) async fn stream_head(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(file_id): AxumPath<Uuid>,
) -> Response {
    serve(state, headers, query, file_id, true).await
}

async fn serve(
    state: AppState,
    headers: HeaderMap,
    raw_query: Option<String>,
    file_id: Uuid,
    head_only: bool,
) -> Response {
    let Some(service) = state.downloads.clone() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(mut query) = auth::request_query(raw_query.as_deref()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let user_id = if let Some(ticket) = query.remove("PlaybackTicket") {
        let digest: [u8; 32] = Sha256::digest(ticket.as_bytes()).into();
        match BtRepository::new(&service.database)
            .authorize_ticket(&digest, Utc::now(), file_id)
            .await
        {
            Ok(Some(user_id)) => user_id,
            Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
            Err(error) => return bt_error_response(&error.into()),
        }
    } else {
        let principal =
            match auth::authenticated_principal(&state, &headers, raw_query.as_deref()).await {
                Ok(principal) => principal,
                Err(response) => return response,
            };
        match service.require_access(&principal).await {
            Ok(user_id) => user_id,
            Err(error) => return bt_error_response(&error),
        }
    };
    let opened = match service.bt_open(user_id, file_id).await {
        Ok(Some(opened)) => opened,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return bt_error_response(&error),
    };
    respond_with_range(opened, &headers, head_only).await
}

async fn respond_with_range(
    opened: OpenedBtFile,
    headers: &HeaderMap,
    head_only: bool,
) -> Response {
    let OpenedBtFile {
        mut file,
        size,
        etag,
        content_type,
    } = opened;
    let use_range = headers
        .get(header::IF_RANGE)
        .is_none_or(|value| value.as_bytes() == etag.as_bytes());
    if size == 0 {
        if use_range && headers.contains_key(header::RANGE) {
            return stream::unsatisfied(0);
        }
        return stream::build_response(StatusCode::OK, 0, &etag, content_type, None, Body::empty());
    }
    let selected = if use_range {
        match stream::requested_range(headers, size) {
            Ok(range) => range,
            Err(()) => return stream::unsatisfied(size),
        }
    } else {
        None
    };
    let (start, end_exclusive, status) = selected
        .map_or((0, size, StatusCode::OK), |(start, end)| {
            (start, end, StatusCode::PARTIAL_CONTENT)
        });
    let length = end_exclusive - start;
    let content_range = (status == StatusCode::PARTIAL_CONTENT)
        .then(|| format!("bytes {start}-{}/{size}", end_exclusive - 1));
    if head_only {
        return stream::build_response(
            status,
            length,
            &etag,
            content_type,
            content_range.as_deref(),
            Body::empty(),
        );
    }
    if file.seek(SeekFrom::Start(start)).await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    stream::build_response(
        status,
        length,
        &etag,
        content_type,
        content_range.as_deref(),
        Body::from_stream(ReaderStream::new(file.take(length))),
    )
}

pub(crate) async fn admin_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let service = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_settings().await {
        Ok(settings) => Json(SettingsEnvelopeDto {
            settings: settings.map(settings_dto),
            encryption_available: service.encryption_available(),
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_save_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let service = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    let request: SettingsRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(
        match service
            .bt_save_settings(request.client_id, &request.root_path, request.revision)
            .await
        {
            Ok(settings) => Json(settings_dto(settings)).into_response(),
            Err(error) => bt_error_response(&error),
        },
    )
}

pub(crate) async fn admin_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let service = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_admin_list().await {
        Ok((torrents, owners)) => Json(AdminTorrentListDto {
            items: torrents
                .iter()
                .map(|torrent| AdminTorrentDto {
                    torrent: torrent_dto(torrent),
                    info_hash: torrent.info_hash.clone(),
                    client_id: torrent.client_id,
                    owners: owners
                        .iter()
                        .filter(|owner| owner.torrent_id == torrent.id)
                        .map(|owner| OwnerDto {
                            user_id: owner.user_id,
                            username: owner.username.clone(),
                        })
                        .collect(),
                })
                .collect(),
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_remove(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
) -> Response {
    let service = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_admin_remove(id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_access(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(user_id): AxumPath<Uuid>,
) -> Response {
    let service = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_user_access(user_id).await {
        Ok(enabled) => Json(AccessDto { enabled }).into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_set_access(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(user_id): AxumPath<Uuid>,
    body: Bytes,
) -> Response {
    let service = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    let request: AccessRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(
        match service.bt_set_user_access(user_id, request.enabled).await {
            Ok(()) => Json(AccessDto {
                enabled: request.enabled,
            })
            .into_response(),
            Err(error) => bt_error_response(&error),
        },
    )
}

/// Status plus a stable code the UI translates; never includes client output or paths.
fn bt_error_response(error: &DownloadServiceError) -> Response {
    let (status, code) = match error {
        DownloadServiceError::BtAccessDenied => (StatusCode::FORBIDDEN, "AccessDenied"),
        DownloadServiceError::BtNotConfigured => (StatusCode::CONFLICT, "NotConfigured"),
        DownloadServiceError::BtTorrentRemoving => (StatusCode::CONFLICT, "Removing"),
        DownloadServiceError::BtInLibrary => (StatusCode::CONFLICT, "InLibrary"),
        DownloadServiceError::AlreadyInOtherFolder => (StatusCode::CONFLICT, "InOtherFolder"),
        DownloadServiceError::ClientDisabled => (StatusCode::CONFLICT, "ClientDisabled"),
        DownloadServiceError::BtInvalidRoot => (StatusCode::BAD_REQUEST, "InvalidRoot"),
        DownloadServiceError::BtRootOverlapsLibrary => {
            (StatusCode::BAD_REQUEST, "RootOverlapsLibrary")
        }
        DownloadServiceError::BtRootOutsideMapping => {
            (StatusCode::BAD_REQUEST, "RootOutsideMapping")
        }
        DownloadServiceError::BtRepository(BtRepositoryError::RevisionConflict) => {
            (StatusCode::CONFLICT, "RevisionConflict")
        }
        DownloadServiceError::Client(DownloadClientError::InvalidTorrent) => {
            (StatusCode::BAD_REQUEST, "InvalidTorrent")
        }
        DownloadServiceError::Client(DownloadClientError::Rejected) => {
            (StatusCode::UNPROCESSABLE_ENTITY, "Rejected")
        }
        DownloadServiceError::Client(DownloadClientError::AuthenticationFailed) => {
            (StatusCode::BAD_GATEWAY, "AuthenticationFailed")
        }
        DownloadServiceError::Client(
            DownloadClientError::Unreachable | DownloadClientError::InvalidResponse,
        ) => (StatusCode::BAD_GATEWAY, "Unreachable"),
        DownloadServiceError::BtFileUnavailable => {
            (StatusCode::SERVICE_UNAVAILABLE, "FileUnavailable")
        }
        DownloadServiceError::NotFound => (StatusCode::NOT_FOUND, "NotFound"),
        DownloadServiceError::InvalidInput
        | DownloadServiceError::InvalidTarget
        | DownloadServiceError::BtRepository(BtRepositoryError::InvalidInput) => {
            (StatusCode::BAD_REQUEST, "InvalidInput")
        }
        _ => (StatusCode::SERVICE_UNAVAILABLE, "Unavailable"),
    };
    if status == StatusCode::SERVICE_UNAVAILABLE {
        tracing::error!(error = %error, "BT download space request failed");
    }
    (status, Json(ErrorDto { code })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_kinds_follow_extensions() {
        assert_eq!(media_kind("Show/S01E01.MKV"), BtMediaKind::Video);
        assert_eq!(media_kind("album/01.flac"), BtMediaKind::Audio);
        assert_eq!(media_kind("readme.nfo"), BtMediaKind::Other);
        assert_eq!(media_kind("noextension"), BtMediaKind::Other);
        assert_eq!(content_type("a.mp4"), "video/mp4");
        assert_eq!(content_type("a.bin"), "application/octet-stream");
    }

    #[cfg(unix)]
    #[test]
    fn listing_skips_symlinks_and_reports_relative_paths() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("hash");
        std::fs::create_dir_all(folder.join("Season 1")).unwrap();
        std::fs::write(folder.join("Season 1/e01.mkv"), b"abc").unwrap();
        std::fs::write(folder.join("info.nfo"), b"x").unwrap();
        let outside = temp.path().join("secret.mp4");
        std::fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("link.mp4")).unwrap();
        std::os::unix::fs::symlink(temp.path(), folder.join("up")).unwrap();

        let files = list_files(&folder).unwrap();
        let paths = files
            .iter()
            .map(|file| file.relative_path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(paths, ["Season 1/e01.mkv", "info.nfo"]);
        assert_eq!(files[0].size, 3);
        assert_eq!(files[0].media_kind, BtMediaKind::Video);
        assert!(list_files(&temp.path().join("missing")).is_none());
        std::os::unix::fs::symlink(&folder, temp.path().join("alias")).unwrap();
        assert!(list_files(&temp.path().join("alias")).is_none());
    }
}
