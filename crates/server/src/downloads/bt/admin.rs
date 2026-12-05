//! Administrator panel for the BT space: settings and defaults, overview, download tasks,
//! files and orphaned folders, users and quotas, and traffic. The deferred cleanup has its own
//! module.

use std::{
    collections::HashMap,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    Json,
    body::Bytes,
    extract::{Path as AxumPath, RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tjxy_db::{
    AuthenticatedPrincipal, BtAccessOverride, BtDefaults, BtOwnerRecord, BtPolicy, BtSettings,
    BtTorrentFilter, BtTorrentRecord, BtTorrentState, BtUsage, BtUserSummary,
    DownloadClientRepository, LibraryRepository,
};
use tjxy_download_client::{InfoHash, TransferLimits};
use uuid::Uuid;

use super::{
    BtFileView, TorrentDto, bt_error_response, client_save_path, file_dto, json_body, no_store,
    torrent_dto,
    traffic::{
        DEFAULT_REPORT_DAYS, DailyTrafficDto, TrafficReport, daily_dto, month_start, report_days,
        today,
    },
};
use crate::{
    AppState,
    audit::Event,
    auth,
    downloads::{DownloadService, DownloadServiceError},
    login_guard::ClientAddr,
};

const MAX_ROOT_PATH_CHARS: usize = 1024;
/// Largest per-torrent speed limit accepted (1 TB/s).
const MAX_LIMIT_BYTES: i64 = 1_000_000_000_000;
/// Entries examined when sizing one orphaned folder; larger folders report a lower bound.
const MAX_ORPHAN_ENTRIES: usize = 100_000;
const MAX_ORPHANS: usize = 1_000;
const OVERVIEW_DAYS: u32 = DEFAULT_REPORT_DAYS;

pub(crate) struct BtOrphan {
    hash: String,
    size: u64,
    /// The size is a lower bound because the folder holds too many entries to count.
    truncated: bool,
    modified: Option<DateTime<Utc>>,
}

pub(crate) struct BtOrphanReport {
    root: Option<String>,
    writable: bool,
    items: Vec<BtOrphan>,
}

pub(crate) struct BtOverview {
    counts: HashMap<&'static str, i64>,
    total_size: i64,
    download_rate: i64,
    upload_rate: i64,
    disk: Option<(u64, u64)>,
    traffic: TrafficReport,
    /// Bytes the cleanup will delete once their grace period ends.
    pending_cleanup_bytes: i64,
}

#[derive(Clone, Copy)]
pub(crate) struct BtUserDetail {
    user_id: Uuid,
    granted: bool,
    limits: BtAccessOverride,
    usage: BtUsage,
    traffic_used: i64,
}

/// Per-user figures for the user list.
pub(crate) struct BtUserList {
    users: Vec<BtUserSummary>,
    defaults: BtDefaults,
    streamed: HashMap<Uuid, i64>,
    month_traffic: HashMap<Uuid, i64>,
}

impl DownloadService {
    pub(crate) async fn bt_settings(&self) -> Result<Option<BtSettings>, DownloadServiceError> {
        Ok(self.bt().settings().await?)
    }

    pub(crate) async fn bt_save_settings(
        &self,
        client_id: Uuid,
        root_path: &str,
        defaults: &BtDefaults,
        policy: BtPolicy,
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
        Ok(self
            .bt()
            .save_settings(client_id, &root, defaults, policy, revision)
            .await?)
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
        filter: &BtTorrentFilter,
    ) -> Result<(Vec<BtTorrentRecord>, Vec<BtOwnerRecord>), DownloadServiceError> {
        let repository = self.bt();
        Ok((
            repository.list_filtered(filter).await?,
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

    /// Removes one user's ownership, like the user removing it themselves.
    pub(crate) async fn bt_admin_remove_owner(
        &self,
        torrent_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), DownloadServiceError> {
        self.release_owner(torrent_id, user_id).await
    }

    async fn live_torrent(
        &self,
        torrent_id: Uuid,
    ) -> Result<BtTorrentRecord, DownloadServiceError> {
        let torrent = self
            .bt()
            .get(torrent_id)
            .await?
            .ok_or(DownloadServiceError::NotFound)?;
        if torrent.state == BtTorrentState::Removing {
            return Err(DownloadServiceError::BtTorrentRemoving);
        }
        Ok(torrent)
    }

    pub(crate) async fn bt_admin_set_paused(
        &self,
        torrent_id: Uuid,
        paused: bool,
    ) -> Result<BtTorrentRecord, DownloadServiceError> {
        let torrent = self.live_torrent(torrent_id).await?;
        self.client_for(&torrent)
            .await?
            .set_paused(InfoHash::from_hex(&torrent.info_hash)?, paused)
            .await?;
        self.bt().set_paused(torrent.id, paused).await?;
        if !paused && torrent.quota_paused {
            // The administrator overrides the traffic pause; the monitor pauses the torrent
            // again if its owners still have no traffic left.
            self.bt().set_quota_paused(torrent.id, false).await?;
        }
        self.live_torrent(torrent_id).await
    }

    pub(crate) async fn bt_admin_set_limits(
        &self,
        torrent_id: Uuid,
        download_limit: Option<i64>,
        upload_limit: Option<i64>,
    ) -> Result<BtTorrentRecord, DownloadServiceError> {
        let valid =
            |limit: Option<i64>| limit.is_none_or(|limit| (1..=MAX_LIMIT_BYTES).contains(&limit));
        if !valid(download_limit) || !valid(upload_limit) {
            return Err(DownloadServiceError::InvalidInput);
        }
        let torrent = self.live_torrent(torrent_id).await?;
        self.client_for(&torrent)
            .await?
            .set_limits(
                InfoHash::from_hex(&torrent.info_hash)?,
                TransferLimits {
                    download: download_limit.and_then(|limit| u64::try_from(limit).ok()),
                    upload: upload_limit.and_then(|limit| u64::try_from(limit).ok()),
                },
            )
            .await?;
        self.bt()
            .set_limits(torrent.id, download_limit, upload_limit)
            .await?;
        self.live_torrent(torrent_id).await
    }

    pub(crate) async fn bt_admin_files(
        &self,
        torrent_id: Uuid,
    ) -> Result<(BtTorrentRecord, Vec<BtFileView>), DownloadServiceError> {
        let torrent = self
            .bt()
            .get(torrent_id)
            .await?
            .ok_or(DownloadServiceError::NotFound)?;
        let files = self.file_views(&torrent).await?;
        Ok((torrent, files))
    }

    /// Folders in the BT folder named like an info-hash that no torrent record claims, left
    /// behind for example by a removal done directly in the download client.
    pub(crate) async fn bt_orphans(&self) -> Result<BtOrphanReport, DownloadServiceError> {
        let Some(settings) = self.bt().settings().await? else {
            return Ok(BtOrphanReport {
                root: None,
                writable: false,
                items: Vec::new(),
            });
        };
        let known = self.bt().known_hashes().await?;
        let root = PathBuf::from(&settings.root_path);
        let (writable, items) = tokio::task::spawn_blocking(move || {
            let writable = writable(&root);
            let mut items = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&root) {
                for entry in entries.filter_map(Result::ok) {
                    let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                        continue;
                    };
                    if !is_hash_name(&name) || known.contains(&name) {
                        continue;
                    }
                    let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
                        continue;
                    };
                    if !metadata.is_dir() {
                        continue;
                    }
                    let (size, truncated) = folder_size(&entry.path());
                    items.push(BtOrphan {
                        hash: name,
                        size,
                        truncated,
                        modified: metadata.modified().ok().map(DateTime::<Utc>::from),
                    });
                    if items.len() >= MAX_ORPHANS {
                        break;
                    }
                }
            }
            items.sort_by(|left, right| left.hash.cmp(&right.hash));
            (writable, items)
        })
        .await
        .map_err(|_| DownloadServiceError::BtFileUnavailable)?;
        Ok(BtOrphanReport {
            root: Some(settings.root_path),
            writable,
            items,
        })
    }

    /// Deletes one orphaned folder. Only a real directory directly inside the BT folder whose
    /// name is an info-hash with no torrent record can be deleted; symbolic links inside it are
    /// removed without following them.
    pub(crate) async fn bt_delete_orphan(&self, hash: &str) -> Result<(), DownloadServiceError> {
        if !is_hash_name(hash) {
            return Err(DownloadServiceError::InvalidInput);
        }
        let settings = self
            .bt()
            .settings()
            .await?
            .ok_or(DownloadServiceError::BtNotConfigured)?;
        if self.bt().known_hashes().await?.contains(hash) {
            return Err(DownloadServiceError::BtNotOrphan);
        }
        let target = Path::new(&settings.root_path).join(hash);
        tokio::task::spawn_blocking(move || {
            let metadata =
                std::fs::symlink_metadata(&target).map_err(|_| DownloadServiceError::NotFound)?;
            if !metadata.is_dir() {
                return Err(DownloadServiceError::NotFound);
            }
            // `remove_dir_all` deletes symbolic links themselves and never follows them.
            std::fs::remove_dir_all(&target).map_err(|error| match error.kind() {
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
                    DownloadServiceError::BtNoPermission
                }
                std::io::ErrorKind::NotFound => DownloadServiceError::NotFound,
                _ => DownloadServiceError::BtFileUnavailable,
            })
        })
        .await
        .map_err(|_| DownloadServiceError::BtFileUnavailable)?
    }

    pub(crate) async fn bt_overview(&self) -> Result<BtOverview, DownloadServiceError> {
        let summaries = self.bt().torrent_summaries().await?;
        let mut counts = HashMap::new();
        let (mut total_size, mut download_rate, mut upload_rate) = (0_i64, 0_i64, 0_i64);
        for summary in &summaries {
            *counts.entry(summary.state.as_str()).or_insert(0) += 1;
            if summary.state != BtTorrentState::Removing {
                total_size = total_size.saturating_add(summary.total_size.max(0));
            }
            download_rate = download_rate.saturating_add(summary.download_rate.max(0));
            upload_rate = upload_rate.saturating_add(summary.upload_rate.max(0));
        }
        let disk = match self.bt().settings().await? {
            Some(settings) => {
                let root = PathBuf::from(settings.root_path);
                tokio::task::spawn_blocking(move || disk_space(&root))
                    .await
                    .ok()
                    .flatten()
            }
            None => None,
        };
        Ok(BtOverview {
            counts,
            total_size,
            download_rate,
            upload_rate,
            disk,
            traffic: self.bt_traffic(OVERVIEW_DAYS).await?,
            pending_cleanup_bytes: self.bt_pending_cleanup_bytes().await?,
        })
    }

    pub(crate) async fn bt_users(&self) -> Result<BtUserList, DownloadServiceError> {
        let repository = self.bt();
        let defaults = repository
            .settings()
            .await?
            .map(|settings| settings.defaults)
            .unwrap_or_default();
        let streamed = self
            .bt_traffic(OVERVIEW_DAYS)
            .await?
            .users
            .into_iter()
            .map(|user| (user.user_id, user.stream_bytes))
            .collect();
        Ok(BtUserList {
            users: repository.user_summaries().await?,
            defaults,
            streamed,
            month_traffic: repository.quota_traffic_since(month_start(today())).await?,
        })
    }

    pub(crate) async fn bt_user(
        &self,
        user_id: Uuid,
    ) -> Result<BtUserDetail, DownloadServiceError> {
        let repository = self.bt();
        let access = repository.access_override(user_id).await?;
        Ok(BtUserDetail {
            user_id,
            granted: access.is_some(),
            limits: access.unwrap_or_default(),
            usage: repository.usage_for(user_id).await?,
            traffic_used: repository
                .quota_traffic_since(month_start(today()))
                .await?
                .get(&user_id)
                .copied()
                .unwrap_or(0),
        })
    }

    /// Grants or revokes the BT space and, when granted, sets the user's own quota (`None`
    /// falls back to the defaults). Revoking keeps the user's torrents.
    pub(crate) async fn bt_save_user(
        &self,
        user_id: Uuid,
        enabled: bool,
        limits: BtAccessOverride,
    ) -> Result<BtUserDetail, DownloadServiceError> {
        let repository = self.bt();
        if enabled {
            repository.set_access(user_id, true).await?;
            repository.set_user_quota(user_id, limits).await?;
        } else {
            repository.set_access(user_id, false).await?;
        }
        self.bt_user(user_id).await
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
}

fn is_hash_name(name: &str) -> bool {
    name.len() == 40
        && name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Total size of regular files below a folder, never following symbolic links.
fn folder_size(folder: &Path) -> (u64, bool) {
    let mut total = 0_u64;
    let mut seen = 0_usize;
    let mut pending = vec![folder.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            seen += 1;
            if seen > MAX_ORPHAN_ENTRIES {
                return (total, true);
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                pending.push(entry.path());
            } else if file_type.is_file()
                && let Ok(metadata) = entry.metadata()
            {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    (total, false)
}

#[cfg(unix)]
fn writable(path: &Path) -> bool {
    rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok()
}

#[cfg(not(unix))]
fn writable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| !metadata.permissions().readonly())
}

/// `(available, total)` bytes of the filesystem holding `path`.
#[cfg(unix)]
fn disk_space(path: &Path) -> Option<(u64, u64)> {
    let stats = rustix::fs::statvfs(path).ok()?;
    let block = stats.f_frsize;
    Some((
        stats.f_bavail.saturating_mul(block),
        stats.f_blocks.saturating_mul(block),
    ))
}

#[cfg(not(unix))]
fn disk_space(_path: &Path) -> Option<(u64, u64)> {
    None
}

// ---------------------------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct SettingsRequest {
    client_id: Uuid,
    root_path: String,
    revision: Option<i64>,
    #[serde(default)]
    default_quota_bytes: Option<i64>,
    #[serde(default)]
    default_max_active: Option<i32>,
    #[serde(default)]
    default_download_limit: Option<i64>,
    #[serde(default)]
    default_upload_limit: Option<i64>,
    #[serde(default)]
    default_traffic_quota_bytes: Option<i64>,
    #[serde(default)]
    live_interval_seconds: Option<i32>,
    #[serde(default)]
    cleanup_grace_days: Option<i32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct AccessRequest {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct UserRequest {
    enabled: bool,
    #[serde(default)]
    quota_bytes: Option<i64>,
    #[serde(default)]
    max_active: Option<i32>,
    #[serde(default)]
    traffic_quota_bytes: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct LimitsRequest {
    download_limit: Option<i64>,
    upload_limit: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SettingsDto {
    client_id: Uuid,
    root_path: String,
    revision: i64,
    default_quota_bytes: Option<i64>,
    default_max_active: Option<i32>,
    default_download_limit: Option<i64>,
    default_upload_limit: Option<i64>,
    default_traffic_quota_bytes: Option<i64>,
    live_interval_seconds: i32,
    cleanup_grace_days: i32,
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
    client_state: Option<String>,
    downloaded_bytes: i64,
    uploaded_bytes: i64,
    /// Uploaded divided by the torrent size; `None` until the size is known.
    ratio: Option<f64>,
    download_limit: Option<i64>,
    upload_limit: Option<i64>,
    sequential: bool,
    owners: Vec<OwnerDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct AdminTorrentListDto {
    items: Vec<AdminTorrentDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct AdminFilesDto {
    torrent: AdminTorrentDto,
    items: Vec<super::FileDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct AccessDto {
    enabled: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct OrphanDto {
    info_hash: String,
    size: u64,
    size_truncated: bool,
    modified_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct OrphanListDto {
    root_path: Option<String>,
    writable: bool,
    items: Vec<OrphanDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct UserTrafficDto {
    user_id: Uuid,
    username: Option<String>,
    stream_bytes: i64,
    downloaded_bytes: i64,
    uploaded_bytes: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct TrafficDto {
    days: Vec<DailyTrafficDto>,
    users: Vec<UserTrafficDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct DiskDto {
    available_bytes: u64,
    total_bytes: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct OverviewDto {
    state_counts: HashMap<&'static str, i64>,
    total_size: i64,
    download_rate: i64,
    upload_rate: i64,
    disk: Option<DiskDto>,
    traffic: TrafficDto,
    pending_cleanup_bytes: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct UserSummaryDto {
    user_id: Uuid,
    username: String,
    is_admin: bool,
    disabled: bool,
    enabled: bool,
    quota_override: Option<i64>,
    max_active_override: Option<i32>,
    /// Quota in force: administrators are unlimited.
    effective_quota_bytes: Option<i64>,
    effective_max_active: Option<i32>,
    traffic_quota_override: Option<i64>,
    effective_traffic_quota_bytes: Option<i64>,
    /// Traffic counted against the quota this month.
    traffic_used_bytes: i64,
    used_bytes: i64,
    active: i32,
    torrents: i32,
    stream_bytes_30_days: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct UserListDto {
    items: Vec<UserSummaryDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct UserDetailDto {
    user_id: Uuid,
    enabled: bool,
    quota_override: Option<i64>,
    max_active_override: Option<i32>,
    traffic_quota_override: Option<i64>,
    used_bytes: i64,
    active: i32,
    torrents: i32,
    traffic_used_bytes: i64,
}

fn settings_dto(settings: BtSettings) -> SettingsDto {
    SettingsDto {
        client_id: settings.client_id,
        root_path: settings.root_path,
        revision: settings.revision,
        default_quota_bytes: settings.defaults.quota_bytes,
        default_max_active: settings.defaults.max_active,
        default_download_limit: settings.defaults.download_limit,
        default_upload_limit: settings.defaults.upload_limit,
        default_traffic_quota_bytes: settings.defaults.traffic_quota_bytes,
        live_interval_seconds: settings.policy.live_interval_seconds,
        cleanup_grace_days: settings.policy.cleanup_grace_days,
    }
}

fn admin_torrent_dto(torrent: &BtTorrentRecord, owners: &[BtOwnerRecord]) -> AdminTorrentDto {
    #[allow(clippy::cast_precision_loss)]
    let ratio = (torrent.total_size > 0)
        .then(|| torrent.uploaded_bytes.max(0) as f64 / torrent.total_size as f64);
    AdminTorrentDto {
        torrent: torrent_dto(torrent),
        info_hash: torrent.info_hash.clone(),
        client_id: torrent.client_id,
        client_state: torrent.client_state.clone(),
        downloaded_bytes: torrent.downloaded_bytes,
        uploaded_bytes: torrent.uploaded_bytes,
        ratio,
        download_limit: torrent.download_limit,
        upload_limit: torrent.upload_limit,
        sequential: torrent.sequential,
        owners: owners
            .iter()
            .filter(|owner| owner.torrent_id == torrent.id)
            .map(|owner| OwnerDto {
                user_id: owner.user_id,
                username: owner.username.clone(),
            })
            .collect(),
    }
}

fn traffic_dto(report: TrafficReport) -> TrafficDto {
    TrafficDto {
        days: report.days.iter().map(daily_dto).collect(),
        users: report
            .users
            .into_iter()
            .map(|user| UserTrafficDto {
                user_id: user.user_id,
                username: user.username,
                stream_bytes: user.stream_bytes,
                downloaded_bytes: user.downloaded_bytes,
                uploaded_bytes: user.uploaded_bytes,
            })
            .collect(),
    }
}

fn user_detail_dto(detail: BtUserDetail) -> UserDetailDto {
    UserDetailDto {
        user_id: detail.user_id,
        enabled: detail.granted,
        quota_override: detail.limits.quota_bytes,
        max_active_override: detail.limits.max_active,
        traffic_quota_override: detail.limits.traffic_quota_bytes,
        used_bytes: detail.usage.used_bytes,
        active: detail.usage.active,
        torrents: detail.usage.torrents,
        traffic_used_bytes: detail.traffic_used,
    }
}

pub(super) async fn admin_service(
    state: &AppState,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<(Arc<DownloadService>, AuthenticatedPrincipal), Response> {
    let principal = auth::authenticated_administrator(state, headers, query).await?;
    let service = state
        .downloads
        .clone()
        .ok_or_else(|| StatusCode::SERVICE_UNAVAILABLE.into_response())?;
    Ok((service, principal))
}

/// Parses `?State=&UserId=&Search=` for the task list; unknown keys are ignored.
fn torrent_filter(query: Option<&str>) -> Result<BtTorrentFilter, StatusCode> {
    let mut parameters = auth::request_query(query).map_err(|()| StatusCode::BAD_REQUEST)?;
    let state = match parameters.remove("State").as_deref() {
        None | Some("") => None,
        Some(value) => Some(parse_state(value).ok_or(StatusCode::BAD_REQUEST)?),
    };
    let user_id = match parameters.remove("UserId").as_deref() {
        None | Some("") => None,
        Some(value) => Some(Uuid::parse_str(value).map_err(|_| StatusCode::BAD_REQUEST)?),
    };
    Ok(BtTorrentFilter {
        state,
        user_id,
        search: parameters.remove("Search"),
    })
}

fn parse_state(value: &str) -> Option<BtTorrentState> {
    [
        BtTorrentState::Downloading,
        BtTorrentState::Completed,
        BtTorrentState::Failed,
        BtTorrentState::Missing,
        BtTorrentState::Removing,
    ]
    .into_iter()
    .find(|state| state.as_str() == value)
}

pub(crate) async fn admin_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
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
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    let request: SettingsRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    let defaults = BtDefaults {
        quota_bytes: request.default_quota_bytes,
        max_active: request.default_max_active,
        download_limit: request.default_download_limit,
        upload_limit: request.default_upload_limit,
        traffic_quota_bytes: request.default_traffic_quota_bytes,
    };
    let policy = BtPolicy {
        live_interval_seconds: request
            .live_interval_seconds
            .unwrap_or(BtPolicy::default().live_interval_seconds),
        cleanup_grace_days: request
            .cleanup_grace_days
            .unwrap_or(BtPolicy::default().cleanup_grace_days),
    };
    no_store(
        match service
            .bt_save_settings(
                request.client_id,
                &request.root_path,
                &defaults,
                policy,
                request.revision,
            )
            .await
        {
            Ok(settings) => Json(settings_dto(settings)).into_response(),
            Err(error) => bt_error_response(&error),
        },
    )
}

pub(crate) async fn admin_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_overview().await {
        Ok(overview) => Json(OverviewDto {
            state_counts: overview.counts,
            total_size: overview.total_size,
            download_rate: overview.download_rate,
            upload_rate: overview.upload_rate,
            disk: overview.disk.map(|(available_bytes, total_bytes)| DiskDto {
                available_bytes,
                total_bytes,
            }),
            traffic: traffic_dto(overview.traffic),
            pending_cleanup_bytes: overview.pending_cleanup_bytes,
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    let filter = match torrent_filter(query.as_deref()) {
        Ok(filter) => filter,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(match service.bt_admin_list(&filter).await {
        Ok((torrents, owners)) => Json(AdminTorrentListDto {
            items: torrents
                .iter()
                .map(|torrent| admin_torrent_dto(torrent, &owners))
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
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_admin_remove(id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_remove_owner(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath((id, user_id)): AxumPath<(Uuid, Uuid)>,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_admin_remove_owner(id, user_id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => bt_error_response(&error),
    })
}

async fn pause_or_resume(
    state: &AppState,
    headers: &HeaderMap,
    query: Option<&str>,
    id: Uuid,
    paused: bool,
) -> Response {
    let (service, _) = service_or_return!(admin_service(state, headers, query));
    no_store(match service.bt_admin_set_paused(id, paused).await {
        Ok(torrent) => Json(admin_torrent_dto(&torrent, &[])).into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_pause(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
) -> Response {
    pause_or_resume(&state, &headers, query.as_deref(), id, true).await
}

pub(crate) async fn admin_resume(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
) -> Response {
    pause_or_resume(&state, &headers, query.as_deref(), id, false).await
}

pub(crate) async fn admin_limits(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
    body: Bytes,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    let request: LimitsRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(
        match service
            .bt_admin_set_limits(id, request.download_limit, request.upload_limit)
            .await
        {
            Ok(torrent) => Json(admin_torrent_dto(&torrent, &[])).into_response(),
            Err(error) => bt_error_response(&error),
        },
    )
}

pub(crate) async fn admin_files(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_admin_files(id).await {
        Ok((torrent, files)) => Json(AdminFilesDto {
            items: files
                .into_iter()
                .map(|view| file_dto(&torrent, view, None))
                .collect(),
            torrent: admin_torrent_dto(&torrent, &[]),
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_orphans(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_orphans().await {
        Ok(report) => Json(OrphanListDto {
            root_path: report.root,
            writable: report.writable,
            items: report
                .items
                .into_iter()
                .map(|orphan| OrphanDto {
                    info_hash: orphan.hash,
                    size: orphan.size,
                    size_truncated: orphan.truncated,
                    modified_at: orphan.modified,
                })
                .collect(),
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_delete_orphan(
    State(state): State<AppState>,
    ClientAddr(ip): ClientAddr,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(hash): AxumPath<String>,
) -> Response {
    let (service, principal) =
        service_or_return!(admin_service(&state, &headers, query.as_deref()));
    let result = service.bt_delete_orphan(&hash).await;
    audit_orphan_delete(ip, principal.user().name(), &hash, result.as_ref().err());
    no_store(match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => bt_error_response(&error),
    })
}

fn audit_orphan_delete(ip: IpAddr, actor: &str, hash: &str, error: Option<&DownloadServiceError>) {
    // Only a validated hash is logged, never an arbitrary path segment.
    let target = is_hash_name(hash).then_some(hash);
    let mut event = Event::new(
        "bt_orphan_deleted",
        if error.is_none() {
            "success"
        } else {
            "failure"
        },
        ip,
    )
    .actor(actor);
    if let Some(target) = target {
        event = event.target(target);
    }
    if let Some(error) = error {
        event = event.reason(match error {
            DownloadServiceError::BtNoPermission => "no_permission",
            DownloadServiceError::BtNotOrphan => "tracked",
            DownloadServiceError::NotFound => "not_found",
            _ => "failed",
        });
    }
    event.emit();
}

pub(crate) async fn admin_users(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_users().await {
        Ok(BtUserList {
            users,
            defaults,
            streamed,
            month_traffic,
        }) => Json(UserListDto {
            items: users
                .into_iter()
                .map(|user| {
                    let exempt = user.is_admin;
                    UserSummaryDto {
                        effective_quota_bytes: (!exempt)
                            .then(|| user.quota_override.or(defaults.quota_bytes))
                            .flatten(),
                        effective_max_active: (!exempt)
                            .then(|| user.max_active_override.or(defaults.max_active))
                            .flatten(),
                        effective_traffic_quota_bytes: (!exempt)
                            .then(|| user.traffic_quota_override.or(defaults.traffic_quota_bytes))
                            .flatten(),
                        traffic_quota_override: user.traffic_quota_override,
                        traffic_used_bytes: month_traffic.get(&user.user_id).copied().unwrap_or(0),
                        stream_bytes_30_days: streamed.get(&user.user_id).copied().unwrap_or(0),
                        user_id: user.user_id,
                        username: user.username,
                        is_admin: user.is_admin,
                        disabled: user.disabled,
                        enabled: user.is_admin || user.granted,
                        quota_override: user.quota_override,
                        max_active_override: user.max_active_override,
                        used_bytes: user.usage.used_bytes,
                        active: user.usage.active,
                        torrents: user.usage.torrents,
                    }
                })
                .collect(),
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(user_id): AxumPath<Uuid>,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_user(user_id).await {
        Ok(detail) => Json(user_detail_dto(detail)).into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_save_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(user_id): AxumPath<Uuid>,
    body: Bytes,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    let request: UserRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(
        match service
            .bt_save_user(
                user_id,
                request.enabled,
                BtAccessOverride {
                    quota_bytes: request.quota_bytes,
                    max_active: request.max_active,
                    traffic_quota_bytes: request.traffic_quota_bytes,
                },
            )
            .await
        {
            Ok(detail) => Json(user_detail_dto(detail)).into_response(),
            Err(error) => bt_error_response(&error),
        },
    )
}

pub(crate) async fn admin_traffic(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    let days = match report_days(query.as_deref()) {
        Ok(days) => days,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(match service.bt_traffic(days).await {
        Ok(report) => Json(traffic_dto(report)).into_response(),
        Err(error) => bt_error_response(&error),
    })
}

pub(crate) async fn admin_access(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(user_id): AxumPath<Uuid>,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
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
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lowercase_info_hash_names_are_orphan_candidates() {
        assert!(is_hash_name("c12fe1c06bba254a9dc9f519b335aa7c1367a88a"));
        for name in [
            "C12FE1C06BBA254A9DC9F519B335AA7C1367A88A",
            "c12fe1c06bba254a9dc9f519b335aa7c1367a88",
            "../../../../../../../../../../etc/passwd",
            "c12fe1c06bba254a9dc9f519b335aa7c1367a88g",
        ] {
            assert!(!is_hash_name(name), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn folder_size_does_not_follow_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("orphan");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("sub/a.bin"), [0_u8; 10]).unwrap();
        let outside = temp.path().join("big.bin");
        std::fs::write(&outside, [0_u8; 1000]).unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("link.bin")).unwrap();
        std::os::unix::fs::symlink(temp.path(), folder.join("up")).unwrap();
        assert_eq!(folder_size(&folder), (10, false));
        assert!(disk_space(temp.path()).is_some_and(|(free, total)| free <= total));
    }

    #[test]
    fn task_filters_parse_known_states_only() {
        let filter = torrent_filter(Some("State=Completed&Search=show")).unwrap();
        assert_eq!(filter.state, Some(BtTorrentState::Completed));
        assert_eq!(filter.search.as_deref(), Some("show"));
        assert!(torrent_filter(Some("State=Nope")).is_err());
        assert!(torrent_filter(Some("UserId=x")).is_err());
        assert_eq!(report_days(None), Ok(OVERVIEW_DAYS));
        assert!(report_days(Some("Days=0")).is_err());
        assert!(report_days(Some("Days=401")).is_err());
    }
}
