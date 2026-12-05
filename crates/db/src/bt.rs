//! Persistence for the per-user BT download space.
//!
//! A torrent is stored once per info-hash and shared by every user who submitted it; ownership
//! rows decide who can see and play it. Each owner organises the files in their own drive
//! (`drive`), which only links to the shared files. Nothing here is visible to the media library
//! catalog. Magnet links and torrent files are never stored.

use chrono::{DateTime, Utc};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbErr, QueryResult, TransactionTrait,
    sea_query::{Alias, Cond, Expr, JoinType, Order, Query, SelectStatement},
};
use thiserror::Error;
use uuid::Uuid;

use crate::download::{DownloadTaskProgress, clip, is_unique_violation, validate_label};

mod drive;
mod management;

pub use drive::{
    BtCleanupFile, BtCleanupReport, BtCleanupTorrent, BtDriveEntry, BtDriveNode, BtNodeKind,
    BtPurgeBatch,
};
pub use management::{
    BtAccessOverride, BtDefaults, BtPolicy, BtPosition, BtQuota, BtTorrentFilter, BtTorrentSummary,
    BtTrafficRecord, BtTransfer, BtUsage, BtUserSummary,
};

const SETTINGS: &str = "bt_settings";
const ACCESS: &str = "bt_access";
const TORRENTS: &str = "bt_torrents";
const OWNERS: &str = "bt_torrent_owners";
const FILES: &str = "bt_files";
const TICKETS: &str = "bt_playback_tickets";
const TRAFFIC: &str = "bt_traffic_daily";
const POSITIONS: &str = "bt_playback_positions";
const NODES: &str = "bt_drive_nodes";
const DROPS: &str = "bt_file_drops";
const SETTINGS_ROW: i32 = 1;
const PATH_MAX_CHARS: usize = 1024;
const FILE_PATH_MAX_CHARS: usize = 2048;
const NAME_MAX_CHARS: usize = 512;
const LABEL_MAX_CHARS: usize = 64;
const MAX_LIST_LIMIT: u64 = 500;
const FILE_INSERT_CHUNK: usize = 200;

#[derive(Debug, Error)]
pub enum BtRepositoryError {
    #[error("BT input is invalid")]
    InvalidInput,
    #[error("BT settings changed since they were read")]
    RevisionConflict,
    #[error("a BT torrent with this info-hash already exists")]
    DuplicateTorrent,
    #[error("a drive entry with this name already exists in the folder")]
    NameTaken,
    #[error("BT repository database operation failed: {0}")]
    Database(#[from] DbErr),
    #[error("BT repository rollback failed after {original}: {rollback}")]
    RollbackFailed { original: String, rollback: DbErr },
}

/// Which download client and folder new BT torrents use.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BtSettings {
    pub client_id: Uuid,
    /// Absolute folder on this host; each torrent is saved in `<root_path>/<info-hash>`.
    pub root_path: String,
    pub defaults: BtDefaults,
    pub policy: BtPolicy,
    pub revision: i64,
    pub updated_at: DateTime<Utc>,
}

/// Lifecycle of a shared torrent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BtTorrentState {
    Downloading,
    /// Finished; its file list is recorded and owners can play it.
    Completed,
    /// Finished, but the files could not be found on this host.
    Failed,
    /// Disappeared from the download client before finishing.
    Missing,
    /// No owner is left; it is being removed from the client together with its files.
    Removing,
}

impl BtTorrentState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Downloading => "Downloading",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Missing => "Missing",
            Self::Removing => "Removing",
        }
    }

    fn parse(value: &str) -> Result<Self, BtRepositoryError> {
        match value {
            "Downloading" => Ok(Self::Downloading),
            "Completed" => Ok(Self::Completed),
            "Failed" => Ok(Self::Failed),
            "Missing" => Ok(Self::Missing),
            "Removing" => Ok(Self::Removing),
            _ => Err(BtRepositoryError::InvalidInput),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewBtTorrent {
    pub client_id: Uuid,
    pub info_hash: String,
    pub root_path: String,
    pub name: String,
    /// Size declared by a `.torrent` file; 0 until known for magnet links.
    pub total_size: i64,
    pub download_limit: Option<i64>,
    pub upload_limit: Option<i64>,
}

// One field per column of `bt_torrents`; the flags are independent of each other.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, PartialEq)]
pub struct BtTorrentRecord {
    pub id: Uuid,
    pub client_id: Uuid,
    pub info_hash: String,
    pub root_path: String,
    pub name: String,
    pub state: BtTorrentState,
    /// Short machine-readable problem code, never free-form client output.
    pub problem: Option<String>,
    pub client_state: Option<String>,
    pub progress_basis_points: i32,
    pub download_rate: i64,
    pub total_size: i64,
    pub upload_rate: i64,
    /// Lifetime totals last reported by the download client.
    pub downloaded_bytes: i64,
    pub uploaded_bytes: i64,
    /// Paused by an administrator.
    pub paused: bool,
    /// Paused because every owner used up their monthly traffic quota.
    pub quota_paused: bool,
    /// Removed from the download client while keeping its files, so TJXY could delete files no
    /// user links to any more; it no longer seeds and TJXY deletes its folder itself.
    pub detached: bool,
    /// When the last owner left a completed torrent; it is deleted after the grace period.
    pub released_at: Option<DateTime<Utc>>,
    /// When an owner last asked to retry a failed or missing download.
    pub retried_at: Option<DateTime<Utc>>,
    /// TJXY asked the client to download in order for playback.
    pub sequential: bool,
    /// The torrent pushed an owner past their storage quota once its size became known.
    pub over_quota: bool,
    /// Per-torrent speed limits in bytes per second; `None` is unlimited.
    pub download_limit: Option<i64>,
    pub upload_limit: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BtMediaKind {
    Video,
    Audio,
    Other,
}

impl BtMediaKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Other => "Other",
        }
    }

    fn parse(value: &str) -> Result<Self, BtRepositoryError> {
        match value {
            "Video" => Ok(Self::Video),
            "Audio" => Ok(Self::Audio),
            "Other" => Ok(Self::Other),
            _ => Err(BtRepositoryError::InvalidInput),
        }
    }
}

/// One file found in a completed torrent folder, relative to `<root_path>/<info-hash>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewBtFile {
    pub relative_path: String,
    pub size: i64,
    pub media_kind: BtMediaKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BtFileRecord {
    pub id: Uuid,
    pub torrent_id: Uuid,
    pub ordinal: i32,
    pub relative_path: String,
    pub size: i64,
    pub media_kind: BtMediaKind,
    /// When the last drive entry linking to this file was deleted.
    pub unreferenced_at: Option<DateTime<Utc>>,
    /// When the file was deleted from disk because nobody linked to it any more.
    pub purged_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BtOwnerRecord {
    pub torrent_id: Uuid,
    pub user_id: Uuid,
    pub username: String,
}

pub struct BtPlaybackTicketDraft {
    pub id: Uuid,
    pub auth_session_id: Uuid,
    pub user_id: Uuid,
    pub file_id: Uuid,
    pub token_digest: [u8; 32],
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

pub struct BtRepository<'connection> {
    database: &'connection DatabaseConnection,
}

impl<'connection> BtRepository<'connection> {
    #[must_use]
    pub const fn new(database: &'connection DatabaseConnection) -> Self {
        Self { database }
    }

    /// Loads the BT space settings, if an administrator configured them.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn settings(&self) -> Result<Option<BtSettings>, BtRepositoryError> {
        let query = Query::select()
            .columns(
                [
                    "client_id",
                    "root_path",
                    "revision",
                    "updated_at",
                    "default_quota_bytes",
                    "default_max_active",
                    "default_download_limit",
                    "default_upload_limit",
                    "default_traffic_quota_bytes",
                    "live_interval_seconds",
                    "cleanup_grace_days",
                ]
                .map(Alias::new),
            )
            .from(Alias::new(SETTINGS))
            .and_where(Expr::col(Alias::new("id")).eq(SETTINGS_ROW))
            .to_owned();
        self.database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
            .map(|row| {
                Ok(BtSettings {
                    client_id: row.try_get("", "client_id")?,
                    root_path: row.try_get("", "root_path")?,
                    defaults: BtDefaults {
                        quota_bytes: row.try_get("", "default_quota_bytes")?,
                        max_active: row.try_get("", "default_max_active")?,
                        download_limit: row.try_get("", "default_download_limit")?,
                        upload_limit: row.try_get("", "default_upload_limit")?,
                        traffic_quota_bytes: row.try_get("", "default_traffic_quota_bytes")?,
                    },
                    policy: BtPolicy {
                        live_interval_seconds: row.try_get("", "live_interval_seconds")?,
                        cleanup_grace_days: row.try_get("", "cleanup_grace_days")?,
                    },
                    revision: row.try_get("", "revision")?,
                    updated_at: row.try_get("", "updated_at")?,
                })
            })
            .transpose()
    }

    /// Creates (`expected_revision` is `None`) or updates the settings, guarded by revision.
    ///
    /// # Errors
    ///
    /// Returns validation, revision, or database errors.
    pub async fn save_settings(
        &self,
        client_id: Uuid,
        root_path: &str,
        defaults: &BtDefaults,
        policy: BtPolicy,
        expected_revision: Option<i64>,
    ) -> Result<BtSettings, BtRepositoryError> {
        validate_text(root_path, PATH_MAX_CHARS)?;
        defaults.validate()?;
        policy.validate()?;
        let backend = self.database.get_database_backend();
        let now = Utc::now();
        let result = if let Some(revision) = expected_revision {
            let update = Query::update()
                .table(Alias::new(SETTINGS))
                .value(Alias::new("client_id"), client_id)
                .value(Alias::new("root_path"), root_path)
                .value(Alias::new("default_quota_bytes"), defaults.quota_bytes)
                .value(Alias::new("default_max_active"), defaults.max_active)
                .value(
                    Alias::new("default_download_limit"),
                    defaults.download_limit,
                )
                .value(Alias::new("default_upload_limit"), defaults.upload_limit)
                .value(
                    Alias::new("default_traffic_quota_bytes"),
                    defaults.traffic_quota_bytes,
                )
                .value(
                    Alias::new("live_interval_seconds"),
                    policy.live_interval_seconds,
                )
                .value(Alias::new("cleanup_grace_days"), policy.cleanup_grace_days)
                .value(Alias::new("revision"), revision + 1)
                .value(Alias::new("updated_at"), now)
                .and_where(Expr::col(Alias::new("id")).eq(SETTINGS_ROW))
                .and_where(Expr::col(Alias::new("revision")).eq(revision))
                .to_owned();
            self.database.execute(backend.build(&update)).await
        } else {
            let insert = Query::insert()
                .into_table(Alias::new(SETTINGS))
                .columns(
                    [
                        "id",
                        "client_id",
                        "root_path",
                        "revision",
                        "updated_at",
                        "default_quota_bytes",
                        "default_max_active",
                        "default_download_limit",
                        "default_upload_limit",
                        "default_traffic_quota_bytes",
                        "live_interval_seconds",
                        "cleanup_grace_days",
                    ]
                    .map(Alias::new),
                )
                .values_panic([
                    SETTINGS_ROW.into(),
                    client_id.into(),
                    root_path.into(),
                    1_i64.into(),
                    now.into(),
                    defaults.quota_bytes.into(),
                    defaults.max_active.into(),
                    defaults.download_limit.into(),
                    defaults.upload_limit.into(),
                    defaults.traffic_quota_bytes.into(),
                    policy.live_interval_seconds.into(),
                    policy.cleanup_grace_days.into(),
                ])
                .to_owned();
            self.database.execute(backend.build(&insert)).await
        };
        if is_unique_violation(result.as_ref().err()) || result?.rows_affected() != 1 {
            return Err(BtRepositoryError::RevisionConflict);
        }
        self.settings()
            .await?
            .ok_or(BtRepositoryError::RevisionConflict)
    }

    /// Whether an administrator granted this user the BT space.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn has_access(&self, user_id: Uuid) -> Result<bool, BtRepositoryError> {
        let query = Query::select()
            .expr(Expr::col(Alias::new("user_id")))
            .from(Alias::new(ACCESS))
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .limit(1)
            .to_owned();
        Ok(self
            .database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
            .is_some())
    }

    /// Grants or revokes the BT space for one user. Revoking keeps their torrents.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn set_access(&self, user_id: Uuid, enabled: bool) -> Result<(), BtRepositoryError> {
        let backend = self.database.get_database_backend();
        if enabled {
            let insert = Query::insert()
                .into_table(Alias::new(ACCESS))
                .columns(["user_id", "granted_at"].map(Alias::new))
                .values_panic([user_id.into(), Utc::now().into()])
                .to_owned();
            let result = self.database.execute(backend.build(&insert)).await;
            if !is_unique_violation(result.as_ref().err()) {
                result?;
            }
        } else {
            let delete = Query::delete()
                .from_table(Alias::new(ACCESS))
                .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
                .to_owned();
            self.database.execute(backend.build(&delete)).await?;
        }
        Ok(())
    }

    /// Finds the shared torrent for an info-hash.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn find_by_hash(
        &self,
        info_hash: &str,
    ) -> Result<Option<BtTorrentRecord>, BtRepositoryError> {
        self.one(torrent_select().and_where(Expr::col(Alias::new("info_hash")).eq(info_hash)))
            .await
    }

    /// Loads one torrent regardless of ownership.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn get(&self, id: Uuid) -> Result<Option<BtTorrentRecord>, BtRepositoryError> {
        self.one(torrent_select().and_where(Expr::col(Alias::new("id")).eq(id)))
            .await
    }

    /// Records a torrent the client just accepted, owned by its first user.
    ///
    /// # Errors
    ///
    /// Returns [`BtRepositoryError::DuplicateTorrent`] when the hash is already tracked.
    pub async fn insert_with_owner(
        &self,
        torrent: &NewBtTorrent,
        user_id: Uuid,
    ) -> Result<BtTorrentRecord, BtRepositoryError> {
        validate_hash(&torrent.info_hash)?;
        validate_text(&torrent.root_path, PATH_MAX_CHARS)?;
        validate_label(&torrent.name, NAME_MAX_CHARS)
            .map_err(|_| BtRepositoryError::InvalidInput)?;
        management::validate_limit_value(torrent.download_limit)?;
        management::validate_limit_value(torrent.upload_limit)?;
        let id = Uuid::new_v4();
        let now = Utc::now();
        let transaction = self.database.begin().await?;
        let result = async {
            let backend = transaction.get_database_backend();
            let insert = Query::insert()
                .into_table(Alias::new(TORRENTS))
                .columns(
                    [
                        "id",
                        "client_id",
                        "info_hash",
                        "root_path",
                        "name",
                        "state",
                        "progress_basis_points",
                        "download_rate",
                        "total_size",
                        "download_limit",
                        "upload_limit",
                        "created_at",
                        "updated_at",
                    ]
                    .map(Alias::new),
                )
                .values_panic([
                    id.into(),
                    torrent.client_id.into(),
                    torrent.info_hash.clone().into(),
                    torrent.root_path.clone().into(),
                    torrent.name.clone().into(),
                    BtTorrentState::Downloading.as_str().into(),
                    0_i32.into(),
                    0_i64.into(),
                    torrent.total_size.max(0).into(),
                    torrent.download_limit.into(),
                    torrent.upload_limit.into(),
                    now.into(),
                    now.into(),
                ])
                .to_owned();
            let inserted = transaction.execute(backend.build(&insert)).await;
            if is_unique_violation(inserted.as_ref().err()) {
                return Err(BtRepositoryError::DuplicateTorrent);
            }
            inserted?;
            transaction
                .execute(backend.build(&owner_insert(id, user_id, now)))
                .await?;
            Ok(())
        }
        .await;
        finish(transaction, result).await?;
        self.get(id)
            .await?
            .ok_or(BtRepositoryError::DuplicateTorrent)
    }

    /// Adds a user as owner of an existing torrent that is not being removed.
    ///
    /// Returns `Some(true)` when added, `Some(false)` when the user already owned it, and `None`
    /// when the torrent is gone or being removed.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn add_owner(
        &self,
        torrent_id: Uuid,
        user_id: Uuid,
    ) -> Result<Option<bool>, BtRepositoryError> {
        let transaction = self.database.begin().await?;
        let result = async {
            let backend = transaction.get_database_backend();
            // Locks the torrent row so a concurrent removal sees this owner (see `mark_removing`).
            let touch = Query::update()
                .table(Alias::new(TORRENTS))
                .value(Alias::new("updated_at"), Utc::now())
                .value(Alias::new("released_at"), Option::<DateTime<Utc>>::None)
                .and_where(Expr::col(Alias::new("id")).eq(torrent_id))
                .and_where(Expr::col(Alias::new("state")).ne(BtTorrentState::Removing.as_str()))
                .to_owned();
            if transaction
                .execute(backend.build(&touch))
                .await?
                .rows_affected()
                != 1
            {
                return Ok(None);
            }
            let inserted = transaction
                .execute(backend.build(&owner_insert(torrent_id, user_id, Utc::now())))
                .await;
            if is_unique_violation(inserted.as_ref().err()) {
                return Ok(Some(false));
            }
            inserted?;
            Ok(Some(true))
        }
        .await;
        finish(transaction, result).await
    }

    /// Removes one user's ownership together with their drive entries for the torrent. Returns
    /// `false` when they did not own it. Nothing on disk changes here; files nobody links to any
    /// more are deleted later by the cleanup.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn remove_owner(
        &self,
        torrent_id: Uuid,
        user_id: Uuid,
    ) -> Result<bool, BtRepositoryError> {
        let transaction = self.database.begin().await?;
        let result = async {
            let backend = transaction.get_database_backend();
            let delete = Query::delete()
                .from_table(Alias::new(OWNERS))
                .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
                .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
                .to_owned();
            if transaction
                .execute(backend.build(&delete))
                .await?
                .rows_affected()
                != 1
            {
                return Ok(false);
            }
            drive::unlink_torrent(&transaction, torrent_id, Some(user_id)).await?;
            Ok(true)
        }
        .await;
        let removed = finish(transaction, result).await?;
        if removed {
            self.delete_tickets_for_torrent_user(torrent_id, Some(user_id))
                .await?;
            self.sweep_references().await?;
        }
        Ok(removed)
    }

    /// Removes every owner of a torrent and their drive entries (administrator removal).
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn remove_all_owners(&self, torrent_id: Uuid) -> Result<(), BtRepositoryError> {
        let transaction = self.database.begin().await?;
        let result = async {
            let delete = Query::delete()
                .from_table(Alias::new(OWNERS))
                .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
                .to_owned();
            transaction
                .execute(transaction.get_database_backend().build(&delete))
                .await?;
            drive::unlink_torrent(&transaction, torrent_id, None).await
        }
        .await;
        finish(transaction, result).await?;
        self.delete_tickets_for_torrent_user(torrent_id, None)
            .await?;
        self.sweep_references().await
    }

    /// Loads a torrent only if this user owns it.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn owned(
        &self,
        user_id: Uuid,
        torrent_id: Uuid,
    ) -> Result<Option<BtTorrentRecord>, BtRepositoryError> {
        self.one(
            torrent_select()
                .and_where(Expr::col(Alias::new("id")).eq(torrent_id))
                .and_where(Expr::col(Alias::new("id")).in_subquery(owned_ids(user_id))),
        )
        .await
    }

    /// Lists one user's torrents, newest first.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn list_for_user(
        &self,
        user_id: Uuid,
        limit: u64,
    ) -> Result<Vec<BtTorrentRecord>, BtRepositoryError> {
        validate_limit(limit)?;
        self.all(
            torrent_select()
                .and_where(Expr::col(Alias::new("id")).in_subquery(owned_ids(user_id)))
                .order_by(Alias::new("created_at"), Order::Desc)
                .order_by(Alias::new("id"), Order::Desc)
                .limit(limit),
        )
        .await
    }

    /// Lists every torrent, newest first.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn list_all(&self, limit: u64) -> Result<Vec<BtTorrentRecord>, BtRepositoryError> {
        validate_limit(limit)?;
        self.all(
            torrent_select()
                .order_by(Alias::new("created_at"), Order::Desc)
                .order_by(Alias::new("id"), Order::Desc)
                .limit(limit),
        )
        .await
    }

    /// Lists every ownership with the owner's current username.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn owners(&self) -> Result<Vec<BtOwnerRecord>, BtRepositoryError> {
        let owner = Alias::new("owner");
        let user = Alias::new("owner_user");
        let query = Query::select()
            .expr_as(
                Expr::col((owner.clone(), Alias::new("torrent_id"))),
                Alias::new("torrent_id"),
            )
            .expr_as(
                Expr::col((owner.clone(), Alias::new("user_id"))),
                Alias::new("user_id"),
            )
            .expr_as(
                Expr::col((user.clone(), Alias::new("username"))),
                Alias::new("username"),
            )
            .from_as(Alias::new(OWNERS), owner.clone())
            .join_as(
                JoinType::InnerJoin,
                Alias::new("users"),
                user.clone(),
                Expr::col((user.clone(), Alias::new("id")))
                    .equals((owner.clone(), Alias::new("user_id"))),
            )
            .order_by((owner, Alias::new("created_at")), Order::Asc)
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(|row| {
                Ok(BtOwnerRecord {
                    torrent_id: row.try_get("", "torrent_id")?,
                    user_id: row.try_get("", "user_id")?,
                    username: row.try_get("", "username")?,
                })
            })
            .collect()
    }

    /// Torrents in one state, oldest first.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn in_state(
        &self,
        state: BtTorrentState,
    ) -> Result<Vec<BtTorrentRecord>, BtRepositoryError> {
        self.all(
            torrent_select()
                .and_where(Expr::col(Alias::new("state")).eq(state.as_str()))
                .order_by(Alias::new("created_at"), Order::Asc),
        )
        .await
    }

    /// Ids of torrents nobody owns any more and that are not yet being removed. A completed
    /// torrent is kept until it was released at or before `released_before`, so an owner who
    /// changes their mind gets it back without downloading it again.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn unowned_ids(
        &self,
        released_before: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, BtRepositoryError> {
        let query = Query::select()
            .expr(Expr::col(Alias::new("id")))
            .from(Alias::new(TORRENTS))
            .and_where(Expr::col(Alias::new("state")).ne(BtTorrentState::Removing.as_str()))
            .cond_where(
                Cond::any()
                    .add(Expr::col(Alias::new("state")).ne(BtTorrentState::Completed.as_str()))
                    .add(Expr::col(Alias::new("released_at")).lte(released_before)),
            )
            .and_where(
                Expr::col(Alias::new("id")).not_in_subquery(
                    Query::select()
                        .expr(Expr::col(Alias::new("torrent_id")))
                        .from(Alias::new(OWNERS))
                        .to_owned(),
                ),
            )
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(|row| Ok(row.try_get("", "id")?))
            .collect()
    }

    /// Moves an unowned torrent to `Removing`. Returns `false` if someone owns it again.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn mark_removing(&self, torrent_id: Uuid) -> Result<bool, BtRepositoryError> {
        let transaction = self.database.begin().await?;
        let result = async {
            let backend = transaction.get_database_backend();
            // Same row lock as `add_owner`, taken before counting owners.
            let touch = Query::update()
                .table(Alias::new(TORRENTS))
                .value(Alias::new("updated_at"), Utc::now())
                .and_where(Expr::col(Alias::new("id")).eq(torrent_id))
                .and_where(Expr::col(Alias::new("state")).ne(BtTorrentState::Removing.as_str()))
                .to_owned();
            if transaction
                .execute(backend.build(&touch))
                .await?
                .rows_affected()
                != 1
            {
                return Ok(false);
            }
            let owner = Query::select()
                .expr(Expr::col(Alias::new("user_id")))
                .from(Alias::new(OWNERS))
                .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
                .limit(1)
                .to_owned();
            if transaction
                .query_one(backend.build(&owner))
                .await?
                .is_some()
            {
                return Ok(false);
            }
            let update = Query::update()
                .table(Alias::new(TORRENTS))
                .value(Alias::new("state"), BtTorrentState::Removing.as_str())
                .value(Alias::new("download_rate"), 0_i64)
                .value(Alias::new("upload_rate"), 0_i64)
                .and_where(Expr::col(Alias::new("id")).eq(torrent_id))
                .to_owned();
            transaction.execute(backend.build(&update)).await?;
            Ok(true)
        }
        .await;
        finish(transaction, result).await
    }

    /// Stores the latest progress of a torrent that is still downloading.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn record_progress(
        &self,
        id: Uuid,
        progress: &DownloadTaskProgress,
    ) -> Result<bool, BtRepositoryError> {
        if !(0..=10_000).contains(&progress.progress_basis_points) {
            return Err(BtRepositoryError::InvalidInput);
        }
        let mut update = Query::update();
        update
            .table(Alias::new(TORRENTS))
            .value(
                Alias::new("progress_basis_points"),
                progress.progress_basis_points,
            )
            .value(Alias::new("download_rate"), progress.download_rate.max(0))
            .value(Alias::new("total_size"), progress.total_size.max(0))
            .value(
                Alias::new("client_state"),
                progress
                    .client_state
                    .as_deref()
                    .map(|state| clip(state, LABEL_MAX_CHARS)),
            )
            .value(
                Alias::new("problem"),
                progress
                    .problem
                    .as_deref()
                    .map(|problem| clip(problem, LABEL_MAX_CHARS)),
            )
            .value(Alias::new("updated_at"), Utc::now());
        if let Some(name) = progress
            .name
            .as_deref()
            .map(|name| clip(name, NAME_MAX_CHARS))
            && !name.is_empty()
        {
            update.value(Alias::new("name"), name);
        }
        self.update_downloading(id, update).await
    }

    /// Flags every downloading torrent of one client with a problem.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn flag_client_problem(
        &self,
        client_id: Uuid,
        problem: &str,
    ) -> Result<u64, BtRepositoryError> {
        validate_label(problem, LABEL_MAX_CHARS).map_err(|_| BtRepositoryError::InvalidInput)?;
        let update = Query::update()
            .table(Alias::new(TORRENTS))
            .value(Alias::new("problem"), problem)
            .value(Alias::new("download_rate"), 0_i64)
            .value(Alias::new("updated_at"), Utc::now())
            .and_where(Expr::col(Alias::new("client_id")).eq(client_id))
            .and_where(Expr::col(Alias::new("state")).eq(BtTorrentState::Downloading.as_str()))
            .to_owned();
        Ok(self
            .database
            .execute(self.database.get_database_backend().build(&update))
            .await?
            .rows_affected())
    }

    /// Moves a downloading torrent to `Completed` and records its files atomically.
    ///
    /// Returns `false` if it already left the downloading state.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn mark_completed(
        &self,
        id: Uuid,
        total_size: i64,
        files: &[NewBtFile],
    ) -> Result<bool, BtRepositoryError> {
        validate_files(files)?;
        let transaction = self.database.begin().await?;
        let result = async {
            let backend = transaction.get_database_backend();
            let now = Utc::now();
            let update = Query::update()
                .table(Alias::new(TORRENTS))
                .value(Alias::new("state"), BtTorrentState::Completed.as_str())
                .value(Alias::new("progress_basis_points"), 10_000_i32)
                .value(Alias::new("download_rate"), 0_i64)
                .value(Alias::new("total_size"), total_size.max(0))
                .value(Alias::new("problem"), Option::<String>::None)
                .value(Alias::new("completed_at"), now)
                .value(Alias::new("updated_at"), now)
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .and_where(Expr::col(Alias::new("state")).eq(BtTorrentState::Downloading.as_str()))
                .to_owned();
            if transaction
                .execute(backend.build(&update))
                .await?
                .rows_affected()
                != 1
            {
                return Ok(false);
            }
            write_files(&transaction, id, files, true).await?;
            Ok(true)
        }
        .await;
        finish(transaction, result).await
    }

    /// Moves a downloading torrent to `Failed` or `Missing`.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn mark_terminal(
        &self,
        id: Uuid,
        state: BtTorrentState,
        problem: &str,
    ) -> Result<bool, BtRepositoryError> {
        if !matches!(state, BtTorrentState::Failed | BtTorrentState::Missing) {
            return Err(BtRepositoryError::InvalidInput);
        }
        validate_label(problem, LABEL_MAX_CHARS).map_err(|_| BtRepositoryError::InvalidInput)?;
        let now = Utc::now();
        let mut update = Query::update();
        update
            .table(Alias::new(TORRENTS))
            .value(Alias::new("state"), state.as_str())
            .value(Alias::new("problem"), problem)
            .value(Alias::new("download_rate"), 0_i64)
            .value(Alias::new("completed_at"), now)
            .value(Alias::new("updated_at"), now);
        self.update_downloading(id, update).await
    }

    /// Records why a `Removing` torrent could not be removed from its client yet.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn flag_removal_problem(
        &self,
        id: Uuid,
        problem: &str,
    ) -> Result<(), BtRepositoryError> {
        validate_label(problem, LABEL_MAX_CHARS).map_err(|_| BtRepositoryError::InvalidInput)?;
        let update = Query::update()
            .table(Alias::new(TORRENTS))
            .value(Alias::new("problem"), problem)
            .value(Alias::new("updated_at"), Utc::now())
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .and_where(Expr::col(Alias::new("state")).eq(BtTorrentState::Removing.as_str()))
            .to_owned();
        self.database
            .execute(self.database.get_database_backend().build(&update))
            .await?;
        Ok(())
    }

    /// Deletes a torrent that is being removed, with its files and tickets.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn delete_removed(&self, id: Uuid) -> Result<bool, BtRepositoryError> {
        let transaction = self.database.begin().await?;
        let result = async {
            let backend = transaction.get_database_backend();
            let tickets = Query::delete()
                .from_table(Alias::new(TICKETS))
                .and_where(Expr::col(Alias::new("file_id")).in_subquery(file_ids(id)))
                .to_owned();
            transaction.execute(backend.build(&tickets)).await?;
            let positions = Query::delete()
                .from_table(Alias::new(POSITIONS))
                .and_where(Expr::col(Alias::new("file_id")).in_subquery(file_ids(id)))
                .to_owned();
            transaction.execute(backend.build(&positions)).await?;
            let drops = Query::delete()
                .from_table(Alias::new(DROPS))
                .and_where(Expr::col(Alias::new("file_id")).in_subquery(file_ids(id)))
                .to_owned();
            transaction.execute(backend.build(&drops)).await?;
            let nodes = Query::delete()
                .from_table(Alias::new(NODES))
                .and_where(Expr::col(Alias::new("kind")).eq(BtNodeKind::File.as_str()))
                .and_where(Expr::col(Alias::new("torrent_id")).eq(id))
                .to_owned();
            transaction.execute(backend.build(&nodes)).await?;
            // Explicit rather than relying on SQLite foreign-key enforcement being enabled.
            for (table, column) in [(FILES, "torrent_id"), (OWNERS, "torrent_id")] {
                let delete = Query::delete()
                    .from_table(Alias::new(table))
                    .and_where(Expr::col(Alias::new(column)).eq(id))
                    .to_owned();
                transaction.execute(backend.build(&delete)).await?;
            }
            let torrent = Query::delete()
                .from_table(Alias::new(TORRENTS))
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .and_where(Expr::col(Alias::new("state")).eq(BtTorrentState::Removing.as_str()))
                .to_owned();
            Ok(transaction
                .execute(backend.build(&torrent))
                .await?
                .rows_affected()
                == 1)
        }
        .await;
        finish(transaction, result).await
    }

    /// Lists the files of one torrent in ordinal order.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn files(&self, torrent_id: Uuid) -> Result<Vec<BtFileRecord>, BtRepositoryError> {
        let query = file_select()
            .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
            .order_by(Alias::new("ordinal"), Order::Asc)
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(file_from_row)
            .collect()
    }

    /// Loads a file and its torrent, only if this user owns that torrent, still links to the
    /// file in their drive, the file was not deleted from disk, and the torrent is completed or
    /// still downloading (files of a downloading torrent may be partially present).
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn owned_file(
        &self,
        user_id: Uuid,
        file_id: Uuid,
    ) -> Result<Option<(BtFileRecord, BtTorrentRecord)>, BtRepositoryError> {
        let query = file_select()
            .and_where(Expr::col(Alias::new("id")).eq(file_id))
            .and_where(Expr::col(Alias::new("purged_at")).is_null())
            .and_where(
                Expr::col(Alias::new("id")).in_subquery(
                    Query::select()
                        .expr(Expr::col(Alias::new("file_id")))
                        .from(Alias::new(NODES))
                        .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
                        .and_where(Expr::col(Alias::new("file_id")).eq(file_id))
                        .to_owned(),
                ),
            )
            .limit(1)
            .to_owned();
        let Some(file) = self
            .database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
            .as_ref()
            .map(file_from_row)
            .transpose()?
        else {
            return Ok(None);
        };
        Ok(self
            .owned(user_id, file.torrent_id)
            .await?
            .filter(|torrent| {
                matches!(
                    torrent.state,
                    BtTorrentState::Completed | BtTorrentState::Downloading
                )
            })
            .map(|torrent| (file, torrent)))
    }

    /// Stores a playback ticket and prunes this user's expired ones.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn issue_ticket(
        &self,
        draft: &BtPlaybackTicketDraft,
    ) -> Result<(), BtRepositoryError> {
        let backend = self.database.get_database_backend();
        let prune = Query::delete()
            .from_table(Alias::new(TICKETS))
            .and_where(Expr::col(Alias::new("user_id")).eq(draft.user_id))
            .and_where(Expr::col(Alias::new("expires_at")).lte(draft.created_at))
            .to_owned();
        self.database.execute(backend.build(&prune)).await?;
        let insert = Query::insert()
            .into_table(Alias::new(TICKETS))
            .columns(
                [
                    "id",
                    "auth_session_id",
                    "user_id",
                    "file_id",
                    "token_digest",
                    "expires_at",
                    "created_at",
                ]
                .map(Alias::new),
            )
            .values_panic([
                draft.id.into(),
                draft.auth_session_id.into(),
                draft.user_id.into(),
                draft.file_id.into(),
                draft.token_digest.to_vec().into(),
                draft.expires_at.into(),
                draft.created_at.into(),
            ])
            .to_owned();
        self.database.execute(backend.build(&insert)).await?;
        Ok(())
    }

    /// Returns the user a ticket was issued to when it is still valid for this file: unexpired,
    /// its login session still active, and the user enabled.
    ///
    /// Ownership is checked separately by the caller with [`Self::owned_file`].
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn authorize_ticket(
        &self,
        token_digest: &[u8; 32],
        now: DateTime<Utc>,
        file_id: Uuid,
    ) -> Result<Option<Uuid>, BtRepositoryError> {
        let ticket = Alias::new("ticket");
        let session = Alias::new("session");
        let user = Alias::new("ticket_user");
        let query = Query::select()
            .expr_as(
                Expr::col((ticket.clone(), Alias::new("user_id"))),
                Alias::new("user_id"),
            )
            .from_as(Alias::new(TICKETS), ticket.clone())
            .join_as(
                JoinType::InnerJoin,
                Alias::new("auth_sessions"),
                session.clone(),
                Expr::col((session.clone(), Alias::new("id")))
                    .equals((ticket.clone(), Alias::new("auth_session_id"))),
            )
            .join_as(
                JoinType::InnerJoin,
                Alias::new("users"),
                user.clone(),
                Expr::col((user.clone(), Alias::new("id")))
                    .equals((ticket.clone(), Alias::new("user_id"))),
            )
            .and_where(
                Expr::col((ticket.clone(), Alias::new("token_digest"))).eq(token_digest.to_vec()),
            )
            .and_where(Expr::col((ticket.clone(), Alias::new("file_id"))).eq(file_id))
            .and_where(Expr::col((ticket.clone(), Alias::new("expires_at"))).gt(now))
            .and_where(
                Expr::col((session.clone(), Alias::new("user_id")))
                    .equals((ticket, Alias::new("user_id"))),
            )
            .and_where(Expr::col((session.clone(), Alias::new("revoked_at"))).is_null())
            .cond_where(
                Cond::any()
                    .add(Expr::col((session.clone(), Alias::new("expires_at"))).is_null())
                    .add(Expr::col((session.clone(), Alias::new("expires_at"))).gt(now)),
            )
            .and_where(
                Expr::col((session, Alias::new("auth_revision")))
                    .equals((user.clone(), Alias::new("auth_revision"))),
            )
            .and_where(Expr::col((user, Alias::new("disabled_at"))).is_null())
            .limit(1)
            .to_owned();
        self.database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
            .map(|row| Ok(row.try_get("", "user_id")?))
            .transpose()
    }

    /// Deletes playback tickets and positions of a torrent's files for one user or everyone.
    async fn delete_tickets_for_torrent_user(
        &self,
        torrent_id: Uuid,
        user_id: Option<Uuid>,
    ) -> Result<(), BtRepositoryError> {
        for table in [TICKETS, POSITIONS] {
            let mut delete = Query::delete();
            delete
                .from_table(Alias::new(table))
                .and_where(Expr::col(Alias::new("file_id")).in_subquery(file_ids(torrent_id)));
            if let Some(user_id) = user_id {
                delete.and_where(Expr::col(Alias::new("user_id")).eq(user_id));
            }
            self.database
                .execute(self.database.get_database_backend().build(&delete))
                .await?;
        }
        Ok(())
    }

    async fn update_downloading(
        &self,
        id: Uuid,
        mut update: sea_orm::sea_query::UpdateStatement,
    ) -> Result<bool, BtRepositoryError> {
        update
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .and_where(Expr::col(Alias::new("state")).eq(BtTorrentState::Downloading.as_str()));
        Ok(self
            .database
            .execute(self.database.get_database_backend().build(&update))
            .await?
            .rows_affected()
            == 1)
    }

    async fn one(
        &self,
        query: &mut SelectStatement,
    ) -> Result<Option<BtTorrentRecord>, BtRepositoryError> {
        let query = query.limit(1).to_owned();
        self.database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
            .as_ref()
            .map(torrent_from_row)
            .transpose()
    }

    async fn all(
        &self,
        query: &mut SelectStatement,
    ) -> Result<Vec<BtTorrentRecord>, BtRepositoryError> {
        let query = query.to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(torrent_from_row)
            .collect()
    }
}

/// Deletes every BT row owned by a user; used when the account is deleted.
pub(crate) async fn delete_for_user_on<Connection: ConnectionTrait>(
    connection: &Connection,
    user_id: Uuid,
) -> Result<(), DbErr> {
    for table in [TICKETS, POSITIONS, TRAFFIC, NODES, DROPS, OWNERS, ACCESS] {
        let delete = Query::delete()
            .from_table(Alias::new(table))
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .to_owned();
        connection
            .execute(connection.get_database_backend().build(&delete))
            .await?;
    }
    Ok(())
}

/// Whether a download client is referenced by the BT space and so must not be deleted.
pub(crate) async fn client_in_use_on<Connection: ConnectionTrait>(
    connection: &Connection,
    client_id: Uuid,
) -> Result<bool, DbErr> {
    for table in [SETTINGS, TORRENTS] {
        let query = Query::select()
            .expr(Expr::col(Alias::new("client_id")))
            .from(Alias::new(table))
            .and_where(Expr::col(Alias::new("client_id")).eq(client_id))
            .limit(1)
            .to_owned();
        if connection
            .query_one(connection.get_database_backend().build(&query))
            .await?
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate_files(files: &[NewBtFile]) -> Result<(), BtRepositoryError> {
    for file in files {
        validate_text(&file.relative_path, FILE_PATH_MAX_CHARS)?;
        if file.size < 0 {
            return Err(BtRepositoryError::InvalidInput);
        }
    }
    if i32::try_from(files.len()).is_err() {
        return Err(BtRepositoryError::InvalidInput);
    }
    Ok(())
}

/// Records a torrent's file list, keeping the id of every file whose path is already known so
/// playback positions survive the switch from the client's listing to the on-disk listing.
/// With `delete_missing`, files no longer listed are removed with their tickets and positions.
async fn write_files<Connection: ConnectionTrait>(
    connection: &Connection,
    torrent_id: Uuid,
    files: &[NewBtFile],
    delete_missing: bool,
) -> Result<(), BtRepositoryError> {
    let backend = connection.get_database_backend();
    let query = file_select()
        .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
        .to_owned();
    let existing = connection
        .query_all(backend.build(&query))
        .await?
        .iter()
        .map(file_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    let known = existing
        .iter()
        .map(|file| (file.relative_path.as_str(), file))
        .collect::<std::collections::HashMap<_, _>>();
    let mut inserts = Vec::new();
    for (ordinal, file) in files.iter().enumerate() {
        let ordinal = i32::try_from(ordinal).map_err(|_| BtRepositoryError::InvalidInput)?;
        match known.get(file.relative_path.as_str()) {
            Some(current)
                if current.ordinal == ordinal
                    && current.size == file.size
                    && current.media_kind == file.media_kind => {}
            Some(current) => {
                let update = Query::update()
                    .table(Alias::new(FILES))
                    .value(Alias::new("ordinal"), ordinal)
                    .value(Alias::new("size"), file.size)
                    .value(Alias::new("media_kind"), file.media_kind.as_str())
                    .and_where(Expr::col(Alias::new("id")).eq(current.id))
                    .to_owned();
                connection.execute(backend.build(&update)).await?;
            }
            None => inserts.push((ordinal, file)),
        }
    }
    for chunk in inserts.chunks(FILE_INSERT_CHUNK) {
        let mut insert = Query::insert();
        insert.into_table(Alias::new(FILES)).columns(
            [
                "id",
                "torrent_id",
                "ordinal",
                "relative_path",
                "size",
                "media_kind",
            ]
            .map(Alias::new),
        );
        for (ordinal, file) in chunk {
            insert.values_panic([
                Uuid::new_v4().into(),
                torrent_id.into(),
                (*ordinal).into(),
                file.relative_path.clone().into(),
                file.size.into(),
                file.media_kind.as_str().into(),
            ]);
        }
        connection.execute(backend.build(&insert)).await?;
    }
    if delete_missing {
        let listed = files
            .iter()
            .map(|file| file.relative_path.as_str())
            .collect::<std::collections::HashSet<_>>();
        let stale = existing
            .iter()
            .filter(|file| !listed.contains(file.relative_path.as_str()))
            .map(|file| file.id)
            .collect::<Vec<_>>();
        for chunk in stale.chunks(FILE_INSERT_CHUNK) {
            for (table, column) in [
                (TICKETS, "file_id"),
                (POSITIONS, "file_id"),
                (NODES, "file_id"),
                (DROPS, "file_id"),
                (FILES, "id"),
            ] {
                let delete = Query::delete()
                    .from_table(Alias::new(table))
                    .and_where(Expr::col(Alias::new(column)).is_in(chunk.iter().copied()))
                    .to_owned();
                connection.execute(backend.build(&delete)).await?;
            }
        }
    }
    Ok(())
}

fn owner_insert(
    torrent_id: Uuid,
    user_id: Uuid,
    now: DateTime<Utc>,
) -> sea_orm::sea_query::InsertStatement {
    Query::insert()
        .into_table(Alias::new(OWNERS))
        .columns(["torrent_id", "user_id", "created_at"].map(Alias::new))
        .values_panic([torrent_id.into(), user_id.into(), now.into()])
        .to_owned()
}

fn owned_ids(user_id: Uuid) -> SelectStatement {
    Query::select()
        .expr(Expr::col(Alias::new("torrent_id")))
        .from(Alias::new(OWNERS))
        .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
        .to_owned()
}

fn file_ids(torrent_id: Uuid) -> SelectStatement {
    Query::select()
        .expr(Expr::col(Alias::new("id")))
        .from(Alias::new(FILES))
        .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
        .to_owned()
}

fn torrent_select() -> SelectStatement {
    Query::select()
        .columns(
            [
                "id",
                "client_id",
                "info_hash",
                "root_path",
                "name",
                "state",
                "problem",
                "client_state",
                "progress_basis_points",
                "download_rate",
                "total_size",
                "upload_rate",
                "downloaded_bytes",
                "uploaded_bytes",
                "paused",
                "sequential",
                "over_quota",
                "download_limit",
                "upload_limit",
                "created_at",
                "updated_at",
                "completed_at",
                "quota_paused",
                "detached",
                "released_at",
                "retried_at",
            ]
            .map(Alias::new),
        )
        .from(Alias::new(TORRENTS))
        .to_owned()
}

fn file_select() -> SelectStatement {
    Query::select()
        .columns(
            [
                "id",
                "torrent_id",
                "ordinal",
                "relative_path",
                "size",
                "media_kind",
                "unreferenced_at",
                "purged_at",
            ]
            .map(Alias::new),
        )
        .from(Alias::new(FILES))
        .to_owned()
}

fn torrent_from_row(row: &QueryResult) -> Result<BtTorrentRecord, BtRepositoryError> {
    Ok(BtTorrentRecord {
        id: row.try_get("", "id")?,
        client_id: row.try_get("", "client_id")?,
        info_hash: row.try_get("", "info_hash")?,
        root_path: row.try_get("", "root_path")?,
        name: row.try_get("", "name")?,
        state: BtTorrentState::parse(&row.try_get::<String>("", "state")?)?,
        problem: row.try_get("", "problem")?,
        client_state: row.try_get("", "client_state")?,
        progress_basis_points: row.try_get("", "progress_basis_points")?,
        download_rate: row.try_get("", "download_rate")?,
        total_size: row.try_get("", "total_size")?,
        upload_rate: row.try_get("", "upload_rate")?,
        downloaded_bytes: row.try_get("", "downloaded_bytes")?,
        uploaded_bytes: row.try_get("", "uploaded_bytes")?,
        paused: row.try_get("", "paused")?,
        quota_paused: row.try_get("", "quota_paused")?,
        detached: row.try_get("", "detached")?,
        released_at: row.try_get("", "released_at")?,
        retried_at: row.try_get("", "retried_at")?,
        sequential: row.try_get("", "sequential")?,
        over_quota: row.try_get("", "over_quota")?,
        download_limit: row.try_get("", "download_limit")?,
        upload_limit: row.try_get("", "upload_limit")?,
        created_at: row.try_get("", "created_at")?,
        updated_at: row.try_get("", "updated_at")?,
        completed_at: row.try_get("", "completed_at")?,
    })
}

fn file_from_row(row: &QueryResult) -> Result<BtFileRecord, BtRepositoryError> {
    Ok(BtFileRecord {
        id: row.try_get("", "id")?,
        torrent_id: row.try_get("", "torrent_id")?,
        ordinal: row.try_get("", "ordinal")?,
        relative_path: row.try_get("", "relative_path")?,
        size: row.try_get("", "size")?,
        media_kind: BtMediaKind::parse(&row.try_get::<String>("", "media_kind")?)?,
        unreferenced_at: row.try_get("", "unreferenced_at")?,
        purged_at: row.try_get("", "purged_at")?,
    })
}

fn validate_hash(value: &str) -> Result<(), BtRepositoryError> {
    if value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(BtRepositoryError::InvalidInput)
    }
}

fn validate_text(value: &str, max_chars: usize) -> Result<(), BtRepositoryError> {
    if value.is_empty() || value.chars().count() > max_chars || value.chars().any(char::is_control)
    {
        return Err(BtRepositoryError::InvalidInput);
    }
    Ok(())
}

const fn validate_limit(limit: u64) -> Result<(), BtRepositoryError> {
    if limit == 0 || limit > MAX_LIST_LIMIT {
        Err(BtRepositoryError::InvalidInput)
    } else {
        Ok(())
    }
}

async fn finish<T>(
    transaction: sea_orm::DatabaseTransaction,
    result: Result<T, BtRepositoryError>,
) -> Result<T, BtRepositoryError> {
    match result {
        Ok(value) => {
            transaction.commit().await?;
            Ok(value)
        }
        Err(original) => match transaction.rollback().await {
            Ok(()) => Err(original),
            Err(rollback) => Err(BtRepositoryError::RollbackFailed {
                original: original.to_string(),
                rollback,
            }),
        },
    }
}
