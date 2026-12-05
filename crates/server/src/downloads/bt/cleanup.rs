//! Deferred cleanup of the BT folder.
//!
//! Users only change database rows; downloaded data stays untouched until nobody needs it. A
//! completed torrent nobody owns any more is removed from the downloader with its data once the
//! grace period has passed since its last owner left. A file of a still owned, completed torrent
//! that no user links to any more is deleted after the grace period: the torrent is first
//! removed from the downloader with its data kept (so the downloader never sees files vanish
//! under it), then TJXY deletes the file without following symbolic links. Such a torrent no
//! longer seeds, and its folder is deleted by TJXY when it is finally removed.

use std::{
    io,
    path::Path,
    time::{Duration as StdDuration, Instant},
};

use axum::{
    Json,
    extract::{RawQuery, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use tjxy_db::{BtCleanupReport, BtPolicy, BtPurgeBatch, BtTorrentRecord};
use tjxy_download_client::InfoHash;
use uuid::Uuid;

use super::{admin::admin_service, bt_error_response, no_store, safe_relative};
use crate::{
    AppState,
    downloads::{DownloadService, DownloadServiceError},
};

/// How often the monitor links missing drive entries and deletes files past their grace period.
const MAINTENANCE_EVERY: StdDuration = StdDuration::from_secs(60 * 60);

pub(crate) struct CleanupOutcome {
    removed_torrents: usize,
    purged_files: usize,
}

impl DownloadService {
    async fn grace_days(&self) -> Result<i32, DownloadServiceError> {
        Ok(self.bt().settings().await?.map_or_else(
            || BtPolicy::default().cleanup_grace_days,
            |settings| settings.policy.cleanup_grace_days,
        ))
    }

    /// Runs the maintenance at most once per [`MAINTENANCE_EVERY`]; the first monitor pass
    /// after start-up always runs it.
    pub(super) async fn maintain_if_due(&self) {
        {
            let mut maintained_at = self
                .bt_runtime
                .maintained_at
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if maintained_at.is_some_and(|at| at.elapsed() < MAINTENANCE_EVERY) {
                return;
            }
            *maintained_at = Some(Instant::now());
        }
        if let Err(error) = self.bt_maintain(false).await {
            tracing::warn!(error = %error, "BT maintenance failed");
        }
    }

    /// Links missing drive entries, then deletes what is past its grace period, or everything
    /// pending when `now`.
    pub(crate) async fn bt_maintain(
        &self,
        now: bool,
    ) -> Result<CleanupOutcome, DownloadServiceError> {
        let repository = self.bt();
        let linked = repository.backfill_drives().await?;
        if linked > 0 {
            tracing::info!(torrents = linked, "BT drive entries linked");
        }
        repository.sweep_references().await?;
        let grace = if now { 0 } else { self.grace_days().await? };
        let cutoff = Utc::now() - Duration::days(i64::from(grace));
        let mut removed_torrents = 0;
        if now {
            for id in repository.unowned_ids(cutoff).await? {
                if repository.mark_removing(id).await?
                    && let Some(torrent) = repository.get(id).await?
                {
                    self.remove_from_client(&torrent).await;
                    removed_torrents += 1;
                }
            }
        }
        let mut purged_files = 0;
        for batch in repository.purge_batches(cutoff).await? {
            purged_files += self.purge(batch).await;
        }
        Ok(CleanupOutcome {
            removed_torrents,
            purged_files,
        })
    }

    /// Deletes the unlinked files of one completed torrent; returns how many were deleted.
    async fn purge(&self, batch: BtPurgeBatch) -> usize {
        let BtPurgeBatch { torrent, files } = batch;
        let repository = self.bt();
        if !torrent.detached {
            let detached = async {
                self.client_for(&torrent)
                    .await?
                    .remove(InfoHash::from_hex(&torrent.info_hash)?, false)
                    .await?;
                repository.set_detached(torrent.id).await?;
                Ok::<_, DownloadServiceError>(())
            }
            .await;
            if let Err(error) = detached {
                tracing::warn!(torrent_id = %torrent.id, error = %error, "BT torrent not detached for cleanup");
                return 0;
            }
        }
        let folder = Path::new(&torrent.root_path).join(&torrent.info_hash);
        let mut purged = 0;
        for file in files {
            match repository.claim_purge(file.id).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    tracing::warn!(file_id = %file.id, error = %error, "BT file cleanup not recorded");
                    continue;
                }
            }
            let folder = folder.clone();
            let relative = file.relative_path.clone();
            let deleted =
                tokio::task::spawn_blocking(move || remove_file_beneath(&folder, &relative)).await;
            match deleted {
                Ok(Ok(())) => purged += 1,
                Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => purged += 1,
                Ok(Err(error)) => {
                    tracing::warn!(file_id = %file.id, error = %error, "BT file could not be deleted");
                }
                Err(error) => {
                    tracing::warn!(file_id = %file.id, error = %error, "BT file deletion did not finish");
                }
            }
        }
        tracing::info!(torrent_id = %torrent.id, files = purged, "BT files nobody links to deleted");
        purged
    }

    pub(super) async fn bt_pending_cleanup_bytes(&self) -> Result<i64, DownloadServiceError> {
        let report = self.bt().cleanup_report().await?;
        Ok(report
            .torrents
            .iter()
            .map(|torrent| torrent.size.max(0))
            .chain(report.files.iter().map(|file| file.size.max(0)))
            .fold(0_i64, i64::saturating_add))
    }

    pub(crate) async fn bt_cleanup_report(
        &self,
    ) -> Result<(BtCleanupReport, i32), DownloadServiceError> {
        let repository = self.bt();
        repository.sweep_references().await?;
        Ok((repository.cleanup_report().await?, self.grace_days().await?))
    }
}

/// Deletes the folder of a detached torrent; a folder that is already gone is fine.
pub(super) async fn delete_torrent_folder(
    torrent: &BtTorrentRecord,
) -> Result<(), DownloadServiceError> {
    let folder = Path::new(&torrent.root_path).join(&torrent.info_hash);
    tokio::task::spawn_blocking(move || match std::fs::symlink_metadata(&folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(DownloadServiceError::BtFileUnavailable),
        // `remove_dir_all` deletes symbolic links themselves and never follows them.
        Ok(metadata) if metadata.is_dir() => {
            std::fs::remove_dir_all(&folder).map_err(|error| match error.kind() {
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                    DownloadServiceError::BtNoPermission
                }
                _ => DownloadServiceError::BtFileUnavailable,
            })
        }
        Ok(_) => Ok(()),
    })
    .await
    .map_err(|_| DownloadServiceError::BtFileUnavailable)?
}

/// Deletes the regular file `relative` below `folder`, refusing symbolic links anywhere on the
/// way, then removes folders it left empty up to `folder`.
fn remove_file_beneath(folder: &Path, relative: &str) -> io::Result<()> {
    if !safe_relative(relative) || !std::fs::symlink_metadata(folder)?.is_dir() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let parts = relative.split('/').collect::<Vec<_>>();
    let mut current = folder.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        let metadata = std::fs::symlink_metadata(&current)?;
        let last = index + 1 == parts.len();
        if metadata.file_type().is_symlink()
            || (last && !metadata.is_file())
            || (!last && !metadata.is_dir())
        {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
    }
    std::fs::remove_file(&current)?;
    let mut parent = current.parent();
    while let Some(directory) = parent {
        if directory == folder || std::fs::remove_dir(directory).is_err() {
            break;
        }
        parent = directory.parent();
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct CleanupTorrentDto {
    torrent_id: Uuid,
    name: String,
    info_hash: String,
    size: i64,
    released_at: DateTime<Utc>,
    due_at: DateTime<Utc>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct CleanupFileDto {
    file_id: Uuid,
    torrent_id: Uuid,
    torrent_name: String,
    path: String,
    size: i64,
    unreferenced_at: DateTime<Utc>,
    due_at: DateTime<Utc>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct CleanupDto {
    grace_days: i32,
    total_bytes: i64,
    torrents: Vec<CleanupTorrentDto>,
    files: Vec<CleanupFileDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct CleanupRunDto {
    removed_torrents: usize,
    purged_files: usize,
}

/// `GET /Admin/Bt/Cleanup`: what will be deleted and when.
pub(crate) async fn admin_cleanup(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, _) = service_or_return!(admin_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_cleanup_report().await {
        Ok((report, grace_days)) => {
            let grace = Duration::days(i64::from(grace_days));
            let torrents = report
                .torrents
                .into_iter()
                .map(|torrent| CleanupTorrentDto {
                    due_at: torrent.released_at + grace,
                    torrent_id: torrent.torrent_id,
                    name: torrent.name,
                    info_hash: torrent.info_hash,
                    size: torrent.size,
                    released_at: torrent.released_at,
                })
                .collect::<Vec<_>>();
            let files = report
                .files
                .into_iter()
                .map(|file| CleanupFileDto {
                    due_at: file.unreferenced_at + grace,
                    file_id: file.file_id,
                    torrent_id: file.torrent_id,
                    torrent_name: file.torrent_name,
                    path: file.relative_path,
                    size: file.size,
                    unreferenced_at: file.unreferenced_at,
                })
                .collect::<Vec<_>>();
            let total_bytes = torrents
                .iter()
                .map(|torrent| torrent.size.max(0))
                .chain(files.iter().map(|file| file.size.max(0)))
                .fold(0_i64, i64::saturating_add);
            Json(CleanupDto {
                grace_days,
                total_bytes,
                torrents,
                files,
            })
            .into_response()
        }
        Err(error) => bt_error_response(&error),
    })
}

/// `POST /Admin/Bt/Cleanup/Run`: deletes everything pending now, ignoring the grace period.
pub(crate) async fn admin_run_cleanup(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, principal) =
        service_or_return!(admin_service(&state, &headers, query.as_deref()));
    let result = service.bt_maintain(true).await;
    tracing::info!(
        actor = principal.user().name(),
        succeeded = result.is_ok(),
        "BT cleanup run by an administrator"
    );
    no_store(match result {
        Ok(outcome) => Json(CleanupRunDto {
            removed_torrents: outcome.removed_torrents,
            purged_files: outcome.purged_files,
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn file_removal_stays_below_the_folder_and_prunes_empty_folders() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("hash");
        std::fs::create_dir_all(folder.join("Show/Season 1")).unwrap();
        std::fs::write(folder.join("Show/Season 1/e01.mkv"), b"a").unwrap();
        std::fs::write(folder.join("Show/info.nfo"), b"b").unwrap();
        let outside = temp.path().join("outside.mkv");
        std::fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("link.mkv")).unwrap();
        std::os::unix::fs::symlink(temp.path(), folder.join("up")).unwrap();

        remove_file_beneath(&folder, "Show/Season 1/e01.mkv").unwrap();
        assert!(!folder.join("Show/Season 1").exists());
        assert!(folder.join("Show/info.nfo").exists());
        for relative in ["link.mkv", "up/outside.mkv", "../outside.mkv", "Show"] {
            assert!(
                remove_file_beneath(&folder, relative).is_err(),
                "{relative}"
            );
        }
        assert!(outside.exists());
        assert_eq!(
            remove_file_beneath(&folder, "missing.mkv")
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }
}
