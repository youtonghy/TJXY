//! Per-user BT download space, separate from the media libraries.
//!
//! Each torrent is downloaded once, always in full, into `<root>/<info-hash>` and shared by every
//! user who submitted it; ownership lives only in the database. Every owner sees the files in
//! their own drive, which they organise freely without anything moving on disk. Files no user
//! links to any more, and completed torrents nobody owns any more, are deleted after a grace
//! period by the cleanup. Files are read straight from the shared folder without following
//! symbolic links, so per-user visibility never depends on the filesystem layout.
//!
//! Submodules hold the administrator panel (`admin`), the deferred cleanup (`cleanup`), the
//! drive (`drive`), live progress (`events`), storage and traffic quotas (`quota`), streaming
//! and downloads including playback while downloading (`stream`), and traffic statistics
//! (`traffic`).

use std::{
    collections::HashMap,
    fmt::Write as _,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json,
    body::Bytes,
    extract::{Path as AxumPath, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tjxy_db::{
    AuthenticatedPrincipal, BtFileRecord, BtMediaKind, BtPlaybackTicketDraft, BtPosition,
    BtRepository, BtRepositoryError, BtTorrentRecord, BtTorrentState, BtTransfer,
    DownloadClientRecord, DownloadClientRepository, DownloadTaskProgress, DownloadTaskRepository,
    NewBtFile, NewBtTorrent,
};
use tjxy_download_client::{
    AddOutcome, DownloadClient, DownloadClientError, IdentifiedTorrent, InfoHash, TorrentContent,
    TorrentSource, TorrentStatus, TransferLimits,
};
use uuid::Uuid;

use super::{
    DownloadService, DownloadServiceError, MISSING_GRACE, basis_points, client_save_path,
    json_body, no_store, problem, same_path,
};
use crate::{AppState, auth};

macro_rules! service_or_return {
    ($expression:expr) => {
        match $expression.await {
            Ok(value) => value,
            Err(response) => return no_store(response),
        }
    };
}

mod admin;
mod cleanup;
mod drive;
mod events;
mod quota;
mod stream;
mod traffic;

pub(crate) use admin::{
    admin_access, admin_delete_orphan, admin_files, admin_limits, admin_list, admin_orphans,
    admin_overview, admin_pause, admin_remove, admin_remove_owner, admin_resume,
    admin_save_settings, admin_save_user, admin_set_access, admin_settings, admin_traffic,
    admin_user, admin_users,
};
pub(crate) use cleanup::{admin_cleanup, admin_run_cleanup};
pub(crate) use drive::{
    create_folder, delete_node, delete_nodes, drive_folders, drive_nodes, issue_download_ticket,
    space, update_node,
};
pub(crate) use events::{admin_events, events, spawn_live_loop};
pub(crate) use stream::{download_get, download_head, stream_get, stream_head};
pub(crate) use traffic::user_traffic;

const TORRENT_LIST_LIMIT: u64 = 200;
/// Files beyond this many in one torrent are not listed.
const MAX_LISTED_FILES: usize = 5_000;
const MAX_FOLDER_DEPTH: usize = 16;
const TICKET_LIFETIME: chrono::Duration = chrono::Duration::hours(6);
/// How long a piece map read from the client is reused.
const CONTENT_CACHE_AGE: Duration = Duration::from_secs(2);
/// Cached piece maps older than this are dropped.
const CONTENT_CACHE_EVICT: Duration = Duration::from_secs(60);
/// Playback past this share of the duration counts as watched.
const PLAYED_PERCENT: i64 = 95;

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

/// When a piece map was read and what it held (`None` when the client had none).
type CachedContent = (Instant, Option<Arc<TorrentContent>>);

/// Short-lived BT state that is not worth persisting.
pub(crate) struct BtRuntime {
    /// Recently read piece maps by torrent id.
    content: tokio::sync::Mutex<HashMap<Uuid, CachedContent>>,
    /// UTC day the traffic table was last pruned.
    pruned_on: std::sync::Mutex<Option<NaiveDate>>,
    /// Latest live progress for open event streams.
    live: tokio::sync::watch::Sender<Arc<events::LiveSnapshot>>,
    /// When the drive backfill and file cleanup last ran.
    maintained_at: std::sync::Mutex<Option<Instant>>,
}

impl Default for BtRuntime {
    fn default() -> Self {
        Self {
            content: tokio::sync::Mutex::default(),
            pruned_on: std::sync::Mutex::default(),
            live: tokio::sync::watch::Sender::new(Arc::default()),
            maintained_at: std::sync::Mutex::default(),
        }
    }
}

pub(crate) struct AddedBtTorrent {
    torrent: BtTorrentRecord,
    duplicate: bool,
}

pub(crate) struct IssuedBtTicket {
    secret: String,
    expires_at: DateTime<Utc>,
    /// For a torrent still downloading: whether the client accepted sequential download.
    sequential: Option<bool>,
}

/// A file with how much of it is on disk.
pub(crate) struct BtFileView {
    record: BtFileRecord,
    /// Bytes downloaded, not necessarily contiguous.
    completed: i64,
    /// Bytes from the start of the file that can be played now.
    available: i64,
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
    /// instead of being sent to the client again. Both count against the user's quota.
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
        if let Some(existing) = self.bt().find_by_hash(&hash.to_hex()).await? {
            if self.bt().owned(user_id, existing.id).await?.is_none() {
                self.check_quota(
                    principal,
                    (existing.total_size > 0).then_some(existing.total_size),
                    existing.detached
                        || (existing.state == BtTorrentState::Downloading && !existing.paused),
                )
                .await?;
            }
            if existing.detached && existing.state == BtTorrentState::Completed {
                // Some of its files were deleted from disk; download them again.
                self.reattach(&existing, &torrent).await?;
            }
            if let Some(added) = self.share_existing(&hash, user_id).await? {
                return Ok(added);
            }
        }
        let declared_size = torrent
            .total_size()
            .map(|size| i64::try_from(size).unwrap_or(i64::MAX));
        self.check_quota(principal, declared_size, true).await?;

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
        let limits = TransferLimits {
            download: settings
                .defaults
                .download_limit
                .and_then(|limit| u64::try_from(limit).ok()),
            upload: settings
                .defaults
                .upload_limit
                .and_then(|limit| u64::try_from(limit).ok()),
        };
        if limits != TransferLimits::default()
            && let Err(error) = client.set_limits(hash, limits).await
        {
            tracing::warn!(error = %error, "Default BT speed limits could not be applied");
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
                    total_size: declared_size.unwrap_or(0),
                    download_limit: settings.defaults.download_limit,
                    upload_limit: settings.defaults.upload_limit,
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
        self.link_files(existing.id).await;
        Ok(Some(AddedBtTorrent {
            torrent: existing,
            duplicate: true,
        }))
    }

    /// Links a torrent's files into its owners' drives; failures are logged and retried by the
    /// periodic backfill.
    async fn link_files(&self, torrent_id: Uuid) {
        if let Err(error) = self.bt().materialize(torrent_id).await {
            tracing::warn!(torrent_id = %torrent_id, error = %error, "BT drive entries not created");
        }
    }

    /// Adds a detached torrent back to its client so files deleted from disk download again.
    async fn reattach(
        &self,
        existing: &BtTorrentRecord,
        torrent: &IdentifiedTorrent,
    ) -> Result<(), DownloadServiceError> {
        let record = DownloadClientRepository::new(&self.database)
            .get(existing.client_id)
            .await?
            .ok_or(DownloadServiceError::BtNotConfigured)?;
        if !record.draft().enabled {
            return Err(DownloadServiceError::ClientDisabled);
        }
        let folder = Path::new(&existing.root_path).join(&existing.info_hash);
        let save_path = client_save_path(record.draft(), &folder)?;
        self.session(&record)
            .await?
            .add(torrent, &save_path)
            .await?;
        self.bt().restart(existing.id).await?;
        tracing::info!(torrent_id = %existing.id, "BT torrent added back to its client");
        Ok(())
    }

    /// Removes the torrent and its drive entries from this user's space. Nothing on disk
    /// changes now: a completed torrent nobody owns any more is deleted after the grace period,
    /// an unfinished one at once.
    pub(crate) async fn bt_remove(
        &self,
        principal: &AuthenticatedPrincipal,
        torrent_id: Uuid,
    ) -> Result<(), DownloadServiceError> {
        let user_id = principal.user().id().as_uuid();
        self.release_owner(torrent_id, user_id).await
    }

    async fn release_owner(
        &self,
        torrent_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), DownloadServiceError> {
        if !self.bt().remove_owner(torrent_id, user_id).await? {
            return Err(DownloadServiceError::NotFound);
        }
        if self
            .bt()
            .get(torrent_id)
            .await?
            .is_some_and(|torrent| torrent.state != BtTorrentState::Completed)
        {
            self.reap_unowned(torrent_id).await;
        }
        Ok(())
    }

    /// Downloads a failed or missing torrent again. A failed one is still in its client and is
    /// checked again; a missing one is added back by its info-hash.
    pub(crate) async fn bt_retry(
        &self,
        principal: &AuthenticatedPrincipal,
        torrent_id: Uuid,
    ) -> Result<BtTorrentRecord, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let repository = self.bt();
        let torrent = repository
            .owned(user_id, torrent_id)
            .await?
            .ok_or(DownloadServiceError::NotFound)?;
        match torrent.state {
            BtTorrentState::Failed => {}
            BtTorrentState::Missing => {
                self.check_quota(principal, None, true).await?;
                let magnet = format!(
                    "magnet:?xt=urn:btih:{}&dn={}",
                    torrent.info_hash,
                    percent_encode(&torrent.name)
                );
                let identified = IdentifiedTorrent::identify(TorrentSource::Magnet(magnet))?;
                let record = DownloadClientRepository::new(&self.database)
                    .get(torrent.client_id)
                    .await?
                    .ok_or(DownloadServiceError::BtNotConfigured)?;
                if !record.draft().enabled {
                    return Err(DownloadServiceError::ClientDisabled);
                }
                let folder = Path::new(&torrent.root_path).join(&torrent.info_hash);
                let save_path = client_save_path(record.draft(), &folder)?;
                self.session(&record)
                    .await?
                    .add(&identified, &save_path)
                    .await?;
            }
            _ => return Err(DownloadServiceError::BtNotRetryable),
        }
        if !repository.restart(torrent.id).await? {
            return Err(DownloadServiceError::BtNotRetryable);
        }
        tracing::info!(torrent_id = %torrent.id, "BT download retried");
        repository
            .get(torrent.id)
            .await?
            .ok_or(DownloadServiceError::NotFound)
    }

    pub(crate) async fn bt_files(
        &self,
        principal: &AuthenticatedPrincipal,
        torrent_id: Uuid,
    ) -> Result<(BtTorrentRecord, Vec<BtFileView>, HashMap<Uuid, BtPosition>), DownloadServiceError>
    {
        let user_id = self.require_access(principal).await?;
        let repository = self.bt();
        let torrent = repository
            .owned(user_id, torrent_id)
            .await?
            .ok_or(DownloadServiceError::NotFound)?;
        let linked = repository.linked_file_ids(user_id, torrent.id).await?;
        let files = self
            .file_views(&torrent)
            .await?
            .into_iter()
            .filter(|view| linked.contains(&view.record.id))
            .collect();
        let positions = repository
            .positions(user_id, torrent.id)
            .await?
            .into_iter()
            .map(|position| (position.file_id, position))
            .collect();
        Ok((torrent, files, positions))
    }

    /// Files with on-disk progress. While downloading, the client's file list is recorded the
    /// first time it is known so files can be played before the torrent finishes.
    async fn file_views(
        &self,
        torrent: &BtTorrentRecord,
    ) -> Result<Vec<BtFileView>, DownloadServiceError> {
        let repository = self.bt();
        let mut files = repository.files(torrent.id).await?;
        files.retain(|file| file.purged_at.is_none());
        if torrent.state != BtTorrentState::Downloading {
            return Ok(files
                .into_iter()
                .map(|record| BtFileView {
                    completed: record.size,
                    available: record.size,
                    record,
                })
                .collect());
        }
        let content = self.torrent_content(torrent, CONTENT_CACHE_AGE).await;
        if files.is_empty()
            && let Some(content) = &content
        {
            repository
                .sync_files(torrent.id, &client_files(content))
                .await?;
            self.link_files(torrent.id).await;
            files = repository.files(torrent.id).await?;
        }
        let progress = content
            .as_deref()
            .map(|content| {
                content
                    .files
                    .iter()
                    .map(|file| {
                        (
                            file.path.as_str(),
                            (file.completed, content.readable_prefix(file)),
                        )
                    })
                    .collect::<HashMap<_, _>>()
            })
            .unwrap_or_default();
        Ok(files
            .into_iter()
            .map(|record| {
                let (completed, available) = progress
                    .get(record.relative_path.as_str())
                    .copied()
                    .unwrap_or((0, 0));
                BtFileView {
                    completed: i64::try_from(completed).unwrap_or(i64::MAX),
                    available: i64::try_from(available).unwrap_or(i64::MAX),
                    record,
                }
            })
            .collect())
    }

    /// Piece map of a downloading torrent, reused for `max_age`. Failures are logged and read
    /// as "nothing known yet" so playback simply waits.
    async fn torrent_content(
        &self,
        torrent: &BtTorrentRecord,
        max_age: Duration,
    ) -> Option<Arc<TorrentContent>> {
        {
            let cache = self.bt_runtime.content.lock().await;
            if let Some((read_at, content)) = cache.get(&torrent.id)
                && read_at.elapsed() < max_age
            {
                return content.clone();
            }
        }
        let fetched = async {
            let client = self.client_for(torrent).await?;
            Ok::<_, DownloadServiceError>(
                client
                    .content(InfoHash::from_hex(&torrent.info_hash)?)
                    .await?,
            )
        }
        .await;
        let content = match fetched {
            Ok(content) => content.map(Arc::new),
            Err(error) => {
                tracing::debug!(torrent_id = %torrent.id, error = %error, "BT piece map unavailable");
                None
            }
        };
        let mut cache = self.bt_runtime.content.lock().await;
        cache.retain(|_, (read_at, _)| read_at.elapsed() < CONTENT_CACHE_EVICT);
        cache.insert(torrent.id, (Instant::now(), content.clone()));
        content
    }

    async fn client_for(
        &self,
        torrent: &BtTorrentRecord,
    ) -> Result<Arc<dyn DownloadClient>, DownloadServiceError> {
        let record: DownloadClientRecord = DownloadClientRepository::new(&self.database)
            .get(torrent.client_id)
            .await?
            .ok_or(DownloadServiceError::NotFound)?;
        if !record.draft().enabled {
            return Err(DownloadServiceError::ClientDisabled);
        }
        self.session(&record).await
    }

    /// Asks the client to download a torrent in order so it can be played while downloading.
    /// Returns whether the client supports it, or `None` when the client could not be asked.
    async fn enable_sequential(&self, torrent: &BtTorrentRecord) -> Option<bool> {
        if torrent.sequential {
            return Some(true);
        }
        let outcome = async {
            let client = self.client_for(torrent).await?;
            Ok::<_, DownloadServiceError>(
                client
                    .set_sequential(InfoHash::from_hex(&torrent.info_hash)?, true)
                    .await?,
            )
        }
        .await;
        match outcome {
            Ok(true) => {
                if let Err(error) = self.bt().set_sequential(torrent.id, true).await {
                    tracing::warn!(torrent_id = %torrent.id, error = %error, "BT sequential flag not recorded");
                }
                Some(true)
            }
            Ok(false) => Some(false),
            Err(error) => {
                tracing::warn!(torrent_id = %torrent.id, error = %error, "BT sequential download could not be enabled");
                None
            }
        }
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
        let Some((file, torrent)) = repository.owned_file(user_id, file_id).await? else {
            return Err(DownloadServiceError::NotFound);
        };
        if file.media_kind == BtMediaKind::Other {
            return Err(DownloadServiceError::InvalidInput);
        }
        let sequential = if torrent.state == BtTorrentState::Downloading {
            self.enable_sequential(&torrent).await
        } else {
            None
        };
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
        Ok(IssuedBtTicket {
            secret,
            expires_at,
            sequential,
        })
    }

    pub(crate) async fn bt_position(
        &self,
        principal: &AuthenticatedPrincipal,
        file_id: Uuid,
    ) -> Result<Option<BtPosition>, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let repository = self.bt();
        if repository.owned_file(user_id, file_id).await?.is_none() {
            return Err(DownloadServiceError::NotFound);
        }
        Ok(repository.position(user_id, file_id).await?)
    }

    /// Saves where this user stopped. Past 95% of the duration the file counts as watched and
    /// the next playback starts from the beginning.
    pub(crate) async fn bt_save_position(
        &self,
        principal: &AuthenticatedPrincipal,
        file_id: Uuid,
        position_ticks: i64,
        duration_ticks: Option<i64>,
    ) -> Result<BtPosition, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let repository = self.bt();
        if repository.owned_file(user_id, file_id).await?.is_none() {
            return Err(DownloadServiceError::NotFound);
        }
        let (position_ticks, played) = settle_position(position_ticks, duration_ticks);
        Ok(repository
            .save_position(user_id, file_id, position_ticks, duration_ticks, played)
            .await?)
    }

    // ----- monitor -----

    /// One BT monitor pass: removes unowned torrents, tracks downloading ones, and records
    /// transfer totals of downloading and seeding torrents.
    pub(super) async fn poll_bt_once(&self) -> Result<(), DownloadServiceError> {
        let repository = self.bt();
        repository.sweep_references().await?;
        let grace_days = repository.settings().await?.map_or_else(
            || tjxy_db::BtPolicy::default().cleanup_grace_days,
            |settings| settings.policy.cleanup_grace_days,
        );
        let released_before = Utc::now() - chrono::Duration::days(i64::from(grace_days));
        for id in repository.unowned_ids(released_before).await? {
            repository.mark_removing(id).await?;
        }
        for torrent in repository.in_state(BtTorrentState::Removing).await? {
            self.remove_from_client(&torrent).await;
        }
        let mut by_client = HashMap::<Uuid, Vec<BtTorrentRecord>>::new();
        for state in [BtTorrentState::Downloading, BtTorrentState::Completed] {
            for torrent in repository.in_state(state).await? {
                by_client
                    .entry(torrent.client_id)
                    .or_default()
                    .push(torrent);
            }
        }
        let clients = DownloadClientRepository::new(&self.database);
        let (mut downloaded, mut uploaded) = (0_i64, 0_i64);
        let mut transfers = Vec::new();
        for (client_id, torrents) in by_client {
            let record = match clients.get(client_id).await? {
                Some(record) if record.draft().enabled => record,
                _ => {
                    repository
                        .flag_client_problem(client_id, problem::CLIENT_DISABLED)
                        .await?;
                    continue;
                }
            };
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
                let status = statuses.get(&torrent.info_hash);
                if let Some(status) = status {
                    match repository
                        .record_transfer(torrent.id, &transfer(status))
                        .await
                    {
                        Ok(Some((down, up))) => {
                            downloaded = downloaded.saturating_add(down);
                            uploaded = uploaded.saturating_add(up);
                            transfers.push((torrent.id, down, up));
                        }
                        Ok(None) => {}
                        Err(error) => {
                            tracing::warn!(torrent_id = %torrent.id, error = %error, "BT transfer totals not recorded");
                        }
                    }
                }
                if torrent.state == BtTorrentState::Downloading
                    && let Err(error) = self.apply_bt_status(&torrent, status).await
                {
                    tracing::warn!(torrent_id = %torrent.id, error = %error, "BT torrent update failed");
                }
            }
        }
        self.record_site_traffic(downloaded, uploaded).await;
        self.attribute_traffic(&transfers).await;
        if let Err(error) = self.enforce_traffic_quotas().await {
            tracing::warn!(error = %error, "BT traffic quotas not enforced");
        }
        self.prune_traffic_daily().await;
        self.maintain_if_due().await;
        if let Err(error) = self.publish_live(false).await {
            tracing::debug!(error = %error, "BT live progress not published");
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
            if torrent.detached {
                // The client no longer knows this torrent, so TJXY deletes the folder itself.
                return cleanup::delete_torrent_folder(torrent).await;
            }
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
            let since = torrent.retried_at.map_or(torrent.created_at, |retried| {
                retried.max(torrent.created_at)
            });
            if Utc::now() - since > MISSING_GRACE {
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
        let total_size = i64::try_from(status.total_size).unwrap_or(i64::MAX);
        repository
            .record_progress(
                torrent.id,
                &DownloadTaskProgress {
                    name: Some(status.name.clone()),
                    client_state: Some(status.client_state.clone()),
                    progress_basis_points: basis_points(status.progress),
                    download_rate: i64::try_from(status.download_rate).unwrap_or(i64::MAX),
                    total_size,
                    problem: status.errored.then(|| problem::TORRENT_ERROR.to_owned()),
                },
            )
            .await?;
        if total_size > 0 {
            if torrent.total_size == 0 {
                // A magnet link's size just became known.
                self.flag_over_quota(torrent.id).await?;
            }
            if repository.files(torrent.id).await?.is_empty()
                && let Some(content) = self.torrent_content(torrent, CONTENT_CACHE_AGE).await
            {
                repository
                    .sync_files(torrent.id, &client_files(&content))
                    .await?;
                self.link_files(torrent.id).await;
            }
        }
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
                    self.link_files(torrent.id).await;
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

fn transfer(status: &TorrentStatus) -> BtTransfer {
    let clamp = |value: u64| i64::try_from(value).unwrap_or(i64::MAX);
    BtTransfer {
        download_rate: clamp(status.download_rate),
        upload_rate: clamp(status.upload_rate),
        downloaded_total: clamp(status.downloaded_total),
        uploaded_total: clamp(status.uploaded_total),
    }
}

/// Splits a playback report into the stored position and the "watched" flag.
fn settle_position(position_ticks: i64, duration_ticks: Option<i64>) -> (i64, bool) {
    match duration_ticks {
        Some(duration)
            if duration > 0
                && i128::from(position_ticks) * 100
                    >= i128::from(duration) * i128::from(PLAYED_PERCENT) =>
        {
            (0, true)
        }
        _ => (position_ticks, false),
    }
}

/// The client's file list as BT file rows, skipping paths that could escape the folder.
fn client_files(content: &TorrentContent) -> Vec<NewBtFile> {
    let mut files = content
        .files
        .iter()
        .filter(|file| safe_relative(&file.path))
        .map(|file| NewBtFile {
            media_kind: media_kind(&file.path),
            size: i64::try_from(file.size).unwrap_or(i64::MAX),
            relative_path: file.path.clone(),
        })
        .collect::<Vec<_>>();
    files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    files.truncate(MAX_LISTED_FILES);
    files
}

fn safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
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

/// Percent-encodes everything but URL-unreserved characters; valid both in a query value and
/// in an RFC 5987 `filename*`.
fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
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
struct PositionRequest {
    position_ticks: i64,
    duration_ticks: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct StatusDto {
    enabled: bool,
    configured: bool,
}

// Mirrors the torrent's independent flags for the API.
#[allow(clippy::struct_excessive_bools)]
#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct TorrentDto {
    id: Uuid,
    name: String,
    state: &'static str,
    problem: Option<String>,
    progress: f64,
    download_rate: i64,
    upload_rate: i64,
    /// Bytes present, from the progress and the size.
    completed_bytes: i64,
    total_size: i64,
    paused: bool,
    /// Paused because every owner used up their monthly traffic.
    quota_paused: bool,
    over_quota: bool,
    /// No longer seeding because files nobody links to were deleted.
    detached: bool,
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
struct PositionDto {
    position_ticks: i64,
    duration_ticks: Option<i64>,
    played: bool,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct FileDto {
    id: Uuid,
    path: String,
    size: i64,
    media_kind: &'static str,
    /// Bytes downloaded so far.
    completed: i64,
    /// Bytes from the start of the file that can be played now.
    available: i64,
    playable: bool,
    position: Option<PositionDto>,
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
    /// Present while the torrent downloads: whether in-order download is active.
    sequential_download: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct ErrorDto {
    code: &'static str,
}

fn torrent_dto(torrent: &BtTorrentRecord) -> TorrentDto {
    let progress = f64::from(torrent.progress_basis_points) / 10_000.0;
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let completed_bytes = (torrent.total_size.max(0) as f64 * progress) as i64;
    TorrentDto {
        id: torrent.id,
        name: torrent.name.clone(),
        state: torrent.state.as_str(),
        problem: torrent.problem.clone(),
        progress,
        download_rate: torrent.download_rate,
        upload_rate: torrent.upload_rate,
        completed_bytes,
        total_size: torrent.total_size,
        paused: torrent.paused,
        quota_paused: torrent.quota_paused,
        over_quota: torrent.over_quota,
        detached: torrent.detached,
        created_at: torrent.created_at,
        completed_at: torrent.completed_at,
    }
}

fn position_dto(position: &BtPosition) -> PositionDto {
    PositionDto {
        position_ticks: position.position_ticks,
        duration_ticks: position.duration_ticks,
        played: position.played,
        updated_at: position.updated_at,
    }
}

fn file_dto(torrent: &BtTorrentRecord, view: BtFileView, position: Option<&BtPosition>) -> FileDto {
    let media = view.record.media_kind != BtMediaKind::Other;
    FileDto {
        id: view.record.id,
        playable: media
            && matches!(
                torrent.state,
                BtTorrentState::Completed | BtTorrentState::Downloading
            ),
        media_kind: view.record.media_kind.as_str(),
        size: view.record.size,
        path: view.record.relative_path,
        completed: view.completed,
        available: view.available,
        position: position.map(position_dto),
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

pub(crate) async fn retry(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_retry(&principal, id).await {
        Ok(torrent) => Json(torrent_dto(&torrent)).into_response(),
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
        Ok((torrent, files, positions)) => Json(FilesDto {
            items: files
                .into_iter()
                .map(|view| {
                    let position = positions.get(&view.record.id);
                    file_dto(&torrent, view, position)
                })
                .collect(),
            torrent: torrent_dto(&torrent),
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
            sequential_download: ticket.sequential,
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

pub(crate) async fn get_position(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(file_id): AxumPath<Uuid>,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_position(&principal, file_id).await {
        Ok(Some(position)) => Json(position_dto(&position)).into_response(),
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn save_position(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(file_id): AxumPath<Uuid>,
    body: Bytes,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    let request: PositionRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(
        match service
            .bt_save_position(
                &principal,
                file_id,
                request.position_ticks,
                request.duration_ticks,
            )
            .await
        {
            Ok(position) => Json(position_dto(&position)).into_response(),
            Err(error) => bt_error_response(&error),
        },
    )
}

pub(crate) use quota::quota;

/// Status plus a stable code the UI translates; never includes client output or paths.
fn bt_error_response(error: &DownloadServiceError) -> Response {
    let (status, code) = match error {
        DownloadServiceError::BtAccessDenied => (StatusCode::FORBIDDEN, "AccessDenied"),
        DownloadServiceError::BtNoPermission => (StatusCode::FORBIDDEN, "NoPermission"),
        DownloadServiceError::BtNotConfigured => (StatusCode::CONFLICT, "NotConfigured"),
        DownloadServiceError::BtTorrentRemoving => (StatusCode::CONFLICT, "Removing"),
        DownloadServiceError::BtInLibrary => (StatusCode::CONFLICT, "InLibrary"),
        DownloadServiceError::BtQuotaExceeded => (StatusCode::CONFLICT, "QuotaExceeded"),
        DownloadServiceError::BtTooManyActive => (StatusCode::CONFLICT, "TooManyActive"),
        DownloadServiceError::BtTrafficExceeded => (StatusCode::CONFLICT, "TrafficExceeded"),
        DownloadServiceError::BtNotRetryable => (StatusCode::CONFLICT, "NotRetryable"),
        DownloadServiceError::BtNotComplete => (StatusCode::CONFLICT, "NotComplete"),
        DownloadServiceError::BtRepository(BtRepositoryError::NameTaken) => {
            (StatusCode::CONFLICT, "NameTaken")
        }
        DownloadServiceError::BtNotOrphan => (StatusCode::CONFLICT, "NotOrphan"),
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
        DownloadServiceError::Client(DownloadClientError::Unsupported) => {
            (StatusCode::UNPROCESSABLE_ENTITY, "Unsupported")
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
        // Expected while a file downloads; the player retries.
        DownloadServiceError::BtNotYetAvailable => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorDto {
                    code: "NotYetAvailable",
                }),
            )
                .into_response();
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

    #[test]
    fn names_are_percent_encoded_for_urls_and_headers() {
        assert_eq!(percent_encode("Show S01"), "Show%20S01");
        assert_eq!(percent_encode("剧集&a+b"), "%E5%89%A7%E9%9B%86%26a%2Bb");
        assert_eq!(percent_encode("a\"b;c"), "a%22b%3Bc");
    }

    #[test]
    fn positions_past_ninety_five_percent_count_as_watched() {
        assert_eq!(settle_position(940, Some(1_000)), (940, false));
        assert_eq!(settle_position(950, Some(1_000)), (0, true));
        assert_eq!(settle_position(5, None), (5, false));
        assert_eq!(settle_position(i64::MAX, Some(i64::MAX)), (0, true));
    }

    #[test]
    fn client_paths_that_could_escape_are_dropped() {
        for path in ["Show/e01.mkv", "e01.mkv"] {
            assert!(safe_relative(path), "{path}");
        }
        for path in ["", "/etc/passwd", "../x", "a/../b", "a//b", "a\\b", "./a"] {
            assert!(!safe_relative(path), "{path}");
        }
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
