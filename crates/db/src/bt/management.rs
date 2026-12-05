//! Administration data for the BT space: storage and traffic quotas, speed limits, pause state,
//! transfer totals, daily traffic, user summaries, and per-user playback positions.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use sea_orm::{
    ConnectionTrait, TransactionTrait,
    sea_query::{Alias, Expr, Order, Query},
};
use uuid::Uuid;

use super::{
    ACCESS, BtNodeKind, BtRepository, BtRepositoryError, BtTorrentRecord, BtTorrentState, FILES,
    NODES, NewBtFile, OWNERS, POSITIONS, TORRENTS, TRAFFIC, finish, is_unique_violation, owned_ids,
    torrent_select, validate_files, write_files,
};

const DAY_FORMAT: &str = "%Y-%m-%d";
/// Largest accepted speed limit (1 TB/s) and quota (1 EB); anything above is a typo.
const MAX_LIMIT_BYTES: i64 = 1_000_000_000_000;
const MAX_QUOTA_BYTES: i64 = 1_000_000_000_000_000_000;
const MAX_ACTIVE: i32 = 10_000;
const LIVE_INTERVAL_SECONDS: std::ops::RangeInclusive<i32> = 1..=5;
const MAX_GRACE_DAYS: i32 = 365;
const MAX_FILTERED: usize = 500;
const SEARCH_MAX_CHARS: usize = 200;

/// Defaults applied to users without their own quota and to newly added torrents.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BtDefaults {
    /// Storage quota per user in bytes; `None` is unlimited.
    pub quota_bytes: Option<i64>,
    /// How many torrents one user may download at the same time; `None` is unlimited.
    pub max_active: Option<i32>,
    /// Speed limits for new torrents in bytes per second; `None` is unlimited.
    pub download_limit: Option<i64>,
    pub upload_limit: Option<i64>,
    /// Traffic per user and calendar month (UTC) in bytes: downloads attributed to the user
    /// plus what they streamed or downloaded from the drive; `None` is unlimited.
    pub traffic_quota_bytes: Option<i64>,
}

impl BtDefaults {
    pub(super) fn validate(&self) -> Result<(), BtRepositoryError> {
        validate_quota(self.quota_bytes, self.max_active)?;
        validate_quota(self.traffic_quota_bytes, None)?;
        validate_limit_value(self.download_limit)?;
        validate_limit_value(self.upload_limit)
    }
}

/// How the BT space runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BtPolicy {
    /// How often live progress is read from the downloader while someone watches, 1 to 5.
    pub live_interval_seconds: i32,
    /// Days a file nobody links to any more stays on disk before it is deleted; 0 deletes it
    /// at the next cleanup.
    pub cleanup_grace_days: i32,
}

impl Default for BtPolicy {
    fn default() -> Self {
        Self {
            live_interval_seconds: 2,
            cleanup_grace_days: 7,
        }
    }
}

impl BtPolicy {
    pub(super) fn validate(self) -> Result<(), BtRepositoryError> {
        if LIVE_INTERVAL_SECONDS.contains(&self.live_interval_seconds)
            && (0..=MAX_GRACE_DAYS).contains(&self.cleanup_grace_days)
        {
            Ok(())
        } else {
            Err(BtRepositoryError::InvalidInput)
        }
    }
}

/// A user's effective limits after applying their override or the defaults.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BtQuota {
    pub quota_bytes: Option<i64>,
    pub max_active: Option<i32>,
    pub traffic_quota_bytes: Option<i64>,
}

/// A granted user's own limits; `None` fields fall back to the defaults.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BtAccessOverride {
    pub quota_bytes: Option<i64>,
    pub max_active: Option<i32>,
    pub traffic_quota_bytes: Option<i64>,
}

/// What a user currently holds: the size of every file their drive links to, plus the declared
/// size of owned torrents whose file list is not known yet. A shared file counts for every user
/// who links to it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BtUsage {
    pub used_bytes: i64,
    /// Owned torrents still downloading and not paused.
    pub active: i32,
    pub torrents: i32,
}

/// Rates and lifetime totals from one client poll.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BtTransfer {
    pub download_rate: i64,
    pub upload_rate: i64,
    pub downloaded_total: i64,
    pub uploaded_total: i64,
}

/// One day of traffic. `user_id` is `None` for the site-wide download and upload totals.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BtTrafficRecord {
    pub day: NaiveDate,
    pub user_id: Option<Uuid>,
    pub stream_bytes: i64,
    pub downloaded_bytes: i64,
    pub uploaded_bytes: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BtPosition {
    pub file_id: Uuid,
    /// Playback position in 100-nanosecond ticks, like the rest of the Emby-compatible API.
    pub position_ticks: i64,
    pub duration_ticks: Option<i64>,
    pub played: bool,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BtUserSummary {
    pub user_id: Uuid,
    pub username: String,
    pub is_admin: bool,
    pub disabled: bool,
    /// Explicitly granted (administrators have access regardless).
    pub granted: bool,
    pub quota_override: Option<i64>,
    pub max_active_override: Option<i32>,
    pub traffic_quota_override: Option<i64>,
    pub usage: BtUsage,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BtTorrentFilter {
    pub state: Option<BtTorrentState>,
    pub user_id: Option<Uuid>,
    /// Case-insensitive name or info-hash fragment.
    pub search: Option<String>,
}

/// Size and speed of one torrent, for site-wide totals.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BtTorrentSummary {
    pub state: BtTorrentState,
    pub total_size: i64,
    pub download_rate: i64,
    pub upload_rate: i64,
}

impl BtRepository<'_> {
    /// Records an administrator pause or resume. Returns `false` for an unknown or removing
    /// torrent.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn set_paused(&self, id: Uuid, paused: bool) -> Result<bool, BtRepositoryError> {
        self.update_live(id, "paused", paused.into()).await
    }

    /// Records a pause or resume because of the owners' traffic quota.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn set_quota_paused(
        &self,
        id: Uuid,
        paused: bool,
    ) -> Result<bool, BtRepositoryError> {
        self.update_live(id, "quota_paused", paused.into()).await
    }

    /// Records that a completed torrent was removed from its client with its files kept.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn set_detached(&self, id: Uuid) -> Result<bool, BtRepositoryError> {
        self.update_live(id, "detached", true.into()).await
    }

    /// Puts a failed or missing torrent, or a detached completed one, back to downloading.
    /// Returns `false` when it is in another state.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn restart(&self, id: Uuid) -> Result<bool, BtRepositoryError> {
        let now = Utc::now();
        let update = Query::update()
            .table(Alias::new(TORRENTS))
            .value(Alias::new("state"), BtTorrentState::Downloading.as_str())
            .value(Alias::new("problem"), Option::<String>::None)
            .value(Alias::new("completed_at"), Option::<DateTime<Utc>>::None)
            .value(Alias::new("detached"), false)
            .value(Alias::new("retried_at"), now)
            .value(Alias::new("updated_at"), now)
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .cond_where(
                sea_orm::sea_query::Cond::any()
                    .add(Expr::col(Alias::new("state")).is_in([
                        BtTorrentState::Failed.as_str(),
                        BtTorrentState::Missing.as_str(),
                    ]))
                    .add(
                        sea_orm::sea_query::Cond::all()
                            .add(
                                Expr::col(Alias::new("state"))
                                    .eq(BtTorrentState::Completed.as_str()),
                            )
                            .add(Expr::col(Alias::new("detached")).eq(true)),
                    ),
            )
            .to_owned();
        let restarted = self
            .database
            .execute(self.database.get_database_backend().build(&update))
            .await?
            .rows_affected()
            == 1;
        if restarted {
            // Files deleted from disk come back with the new download.
            let files = Query::update()
                .table(Alias::new(FILES))
                .value(Alias::new("purged_at"), Option::<DateTime<Utc>>::None)
                .and_where(Expr::col(Alias::new("torrent_id")).eq(id))
                .to_owned();
            self.database
                .execute(self.database.get_database_backend().build(&files))
                .await?;
        }
        Ok(restarted)
    }

    /// Records TJXY switching sequential download on or off.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn set_sequential(&self, id: Uuid, enabled: bool) -> Result<bool, BtRepositoryError> {
        self.update_live(id, "sequential", enabled.into()).await
    }

    /// Flags or clears "pushed an owner past their quota".
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn set_over_quota(&self, id: Uuid, over: bool) -> Result<bool, BtRepositoryError> {
        self.update_live(id, "over_quota", over.into()).await
    }

    /// Stores per-torrent speed limits in bytes per second (`None` is unlimited).
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn set_limits(
        &self,
        id: Uuid,
        download_limit: Option<i64>,
        upload_limit: Option<i64>,
    ) -> Result<bool, BtRepositoryError> {
        validate_limit_value(download_limit)?;
        validate_limit_value(upload_limit)?;
        let update = Query::update()
            .table(Alias::new(TORRENTS))
            .value(Alias::new("download_limit"), download_limit)
            .value(Alias::new("upload_limit"), upload_limit)
            .value(Alias::new("updated_at"), Utc::now())
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .and_where(Expr::col(Alias::new("state")).ne(BtTorrentState::Removing.as_str()))
            .to_owned();
        Ok(self
            .database
            .execute(self.database.get_database_backend().build(&update))
            .await?
            .rows_affected()
            == 1)
    }

    /// Records the client's file list of a torrent that is still downloading, so its files can
    /// be played before it finishes. Known files keep their ids; nothing is deleted.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn sync_files(
        &self,
        torrent_id: Uuid,
        files: &[NewBtFile],
    ) -> Result<(), BtRepositoryError> {
        validate_files(files)?;
        let transaction = self.database.begin().await?;
        let result = async {
            let downloading = Query::select()
                .expr(Expr::col(Alias::new("id")))
                .from(Alias::new(TORRENTS))
                .and_where(Expr::col(Alias::new("id")).eq(torrent_id))
                .and_where(Expr::col(Alias::new("state")).eq(BtTorrentState::Downloading.as_str()))
                .to_owned();
            if transaction
                .query_one(transaction.get_database_backend().build(&downloading))
                .await?
                .is_some()
            {
                write_files(&transaction, torrent_id, files, false).await?;
            }
            Ok(())
        }
        .await;
        finish(transaction, result).await
    }

    /// Stores rates and lifetime totals of a downloading or completed torrent and returns how
    /// many bytes were downloaded and uploaded since the previous poll. A client that restarted
    /// its counters reports the new totals as the increase.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn record_transfer(
        &self,
        id: Uuid,
        transfer: &BtTransfer,
    ) -> Result<Option<(i64, i64)>, BtRepositoryError> {
        let transaction = self.database.begin().await?;
        let result = async {
            let backend = transaction.get_database_backend();
            let live = [
                BtTorrentState::Downloading.as_str(),
                BtTorrentState::Completed.as_str(),
            ];
            let query = Query::select()
                .columns(["downloaded_bytes", "uploaded_bytes"].map(Alias::new))
                .from(Alias::new(TORRENTS))
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .and_where(Expr::col(Alias::new("state")).is_in(live))
                .to_owned();
            let Some(row) = transaction.query_one(backend.build(&query)).await? else {
                return Ok(None);
            };
            let downloaded: i64 = row.try_get("", "downloaded_bytes")?;
            let uploaded: i64 = row.try_get("", "uploaded_bytes")?;
            let delta = |previous: i64, current: i64| {
                if current >= previous {
                    current - previous
                } else {
                    current
                }
            };
            let update = Query::update()
                .table(Alias::new(TORRENTS))
                .value(Alias::new("download_rate"), transfer.download_rate.max(0))
                .value(Alias::new("upload_rate"), transfer.upload_rate.max(0))
                .value(
                    Alias::new("downloaded_bytes"),
                    transfer.downloaded_total.max(0),
                )
                .value(Alias::new("uploaded_bytes"), transfer.uploaded_total.max(0))
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .to_owned();
            transaction.execute(backend.build(&update)).await?;
            Ok(Some((
                delta(downloaded, transfer.downloaded_total.max(0)),
                delta(uploaded, transfer.uploaded_total.max(0)),
            )))
        }
        .await;
        finish(transaction, result).await
    }

    /// Adds bytes to one day's traffic row. `user_id` `None` is the site-wide row.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn add_traffic(
        &self,
        day: NaiveDate,
        user_id: Option<Uuid>,
        stream_bytes: i64,
        downloaded_bytes: i64,
        uploaded_bytes: i64,
    ) -> Result<(), BtRepositoryError> {
        if stream_bytes < 0 || downloaded_bytes < 0 || uploaded_bytes < 0 {
            return Err(BtRepositoryError::InvalidInput);
        }
        if stream_bytes == 0 && downloaded_bytes == 0 && uploaded_bytes == 0 {
            return Ok(());
        }
        let day = day.format(DAY_FORMAT).to_string();
        let user_id = user_id.unwrap_or_else(Uuid::nil);
        let backend = self.database.get_database_backend();
        let column = |name: &str| Expr::col(Alias::new(name));
        let update = Query::update()
            .table(Alias::new(TRAFFIC))
            .value(
                Alias::new("stream_bytes"),
                column("stream_bytes").add(stream_bytes),
            )
            .value(
                Alias::new("downloaded_bytes"),
                column("downloaded_bytes").add(downloaded_bytes),
            )
            .value(
                Alias::new("uploaded_bytes"),
                column("uploaded_bytes").add(uploaded_bytes),
            )
            .and_where(column("day").eq(day.clone()))
            .and_where(column("user_id").eq(user_id))
            .to_owned();
        // Update first; insert the row on the first bytes of the day. A concurrent insert of
        // the same row loses the race and retries the update.
        for _ in 0..2 {
            if self
                .database
                .execute(backend.build(&update))
                .await?
                .rows_affected()
                > 0
            {
                return Ok(());
            }
            let insert = Query::insert()
                .into_table(Alias::new(TRAFFIC))
                .columns(
                    [
                        "day",
                        "user_id",
                        "stream_bytes",
                        "downloaded_bytes",
                        "uploaded_bytes",
                    ]
                    .map(Alias::new),
                )
                .values_panic([
                    day.clone().into(),
                    user_id.into(),
                    stream_bytes.into(),
                    downloaded_bytes.into(),
                    uploaded_bytes.into(),
                ])
                .to_owned();
            let inserted = self.database.execute(backend.build(&insert)).await;
            if !is_unique_violation(inserted.as_ref().err()) {
                inserted?;
                return Ok(());
            }
        }
        Ok(())
    }

    /// Traffic rows from `since` (inclusive), oldest first.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn traffic_since(
        &self,
        since: NaiveDate,
    ) -> Result<Vec<BtTrafficRecord>, BtRepositoryError> {
        let query = Query::select()
            .columns(
                [
                    "day",
                    "user_id",
                    "stream_bytes",
                    "downloaded_bytes",
                    "uploaded_bytes",
                ]
                .map(Alias::new),
            )
            .from(Alias::new(TRAFFIC))
            .and_where(Expr::col(Alias::new("day")).gte(since.format(DAY_FORMAT).to_string()))
            .order_by(Alias::new("day"), Order::Asc)
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(|row| {
                let day: String = row.try_get("", "day")?;
                let user_id: Uuid = row.try_get("", "user_id")?;
                Ok(BtTrafficRecord {
                    day: NaiveDate::parse_from_str(&day, DAY_FORMAT)
                        .map_err(|_| BtRepositoryError::InvalidInput)?,
                    user_id: (!user_id.is_nil()).then_some(user_id),
                    stream_bytes: row.try_get("", "stream_bytes")?,
                    downloaded_bytes: row.try_get("", "downloaded_bytes")?,
                    uploaded_bytes: row.try_get("", "uploaded_bytes")?,
                })
            })
            .collect()
    }

    /// One user's traffic rows from `since` (inclusive), oldest first.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn user_traffic_since(
        &self,
        user_id: Uuid,
        since: NaiveDate,
    ) -> Result<Vec<BtTrafficRecord>, BtRepositoryError> {
        Ok(self
            .traffic_since(since)
            .await?
            .into_iter()
            .filter(|row| row.user_id == Some(user_id))
            .collect())
    }

    /// Traffic that counts against each user's quota from `since` (inclusive): downloads
    /// attributed to them plus what they streamed or downloaded from the drive.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn quota_traffic_since(
        &self,
        since: NaiveDate,
    ) -> Result<HashMap<Uuid, i64>, BtRepositoryError> {
        let mut used = HashMap::<Uuid, i64>::new();
        for row in self.traffic_since(since).await? {
            if let Some(user_id) = row.user_id {
                let total = used.entry(user_id).or_default();
                *total = total
                    .saturating_add(row.downloaded_bytes)
                    .saturating_add(row.stream_bytes);
            }
        }
        Ok(used)
    }

    /// Deletes traffic rows older than `before`.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn prune_traffic(&self, before: NaiveDate) -> Result<u64, BtRepositoryError> {
        let delete = Query::delete()
            .from_table(Alias::new(TRAFFIC))
            .and_where(Expr::col(Alias::new("day")).lt(before.format(DAY_FORMAT).to_string()))
            .to_owned();
        Ok(self
            .database
            .execute(self.database.get_database_backend().build(&delete))
            .await?
            .rows_affected())
    }

    /// The user's effective quota: their own override, else the configured defaults.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn quota_for(&self, user_id: Uuid) -> Result<BtQuota, BtRepositoryError> {
        let defaults = self
            .settings()
            .await?
            .map(|settings| settings.defaults)
            .unwrap_or_default();
        let own = self.access_override(user_id).await?.unwrap_or_default();
        Ok(BtQuota {
            quota_bytes: own.quota_bytes.or(defaults.quota_bytes),
            max_active: own.max_active.or(defaults.max_active),
            traffic_quota_bytes: own.traffic_quota_bytes.or(defaults.traffic_quota_bytes),
        })
    }

    /// What one user currently holds.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn usage_for(&self, user_id: Uuid) -> Result<BtUsage, BtRepositoryError> {
        Ok(self
            .usage_by_user(Some(user_id))
            .await?
            .remove(&user_id)
            .unwrap_or_default())
    }

    /// Sets or clears (with `None`) a user's own quota. Returns `false` when the user has not
    /// been granted the BT space.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn set_user_quota(
        &self,
        user_id: Uuid,
        quota: BtAccessOverride,
    ) -> Result<bool, BtRepositoryError> {
        validate_quota(quota.quota_bytes, quota.max_active)?;
        validate_quota(quota.traffic_quota_bytes, None)?;
        let update = Query::update()
            .table(Alias::new(ACCESS))
            .value(Alias::new("quota_bytes"), quota.quota_bytes)
            .value(Alias::new("max_active"), quota.max_active)
            .value(Alias::new("traffic_quota_bytes"), quota.traffic_quota_bytes)
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .to_owned();
        let backend = self.database.get_database_backend();
        if self
            .database
            .execute(backend.build(&update))
            .await?
            .rows_affected()
            == 1
        {
            return Ok(true);
        }
        // MySQL reports zero affected rows when the values did not change.
        self.has_access(user_id).await
    }

    /// Every user who can use the BT space or still owns torrents in it.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn user_summaries(&self) -> Result<Vec<BtUserSummary>, BtRepositoryError> {
        let backend = self.database.get_database_backend();
        let access = Query::select()
            .columns(
                [
                    "user_id",
                    "quota_bytes",
                    "max_active",
                    "traffic_quota_bytes",
                ]
                .map(Alias::new),
            )
            .from(Alias::new(ACCESS))
            .to_owned();
        let mut granted = HashMap::new();
        for row in self.database.query_all(backend.build(&access)).await? {
            let user_id: Uuid = row.try_get("", "user_id")?;
            granted.insert(user_id, access_from_row(&row)?);
        }
        let mut usage = self.usage_by_user(None).await?;
        let users = Query::select()
            .columns(["id", "username", "is_admin", "disabled_at"].map(Alias::new))
            .from(Alias::new("users"))
            .order_by(Alias::new("username"), Order::Asc)
            .to_owned();
        let mut summaries = Vec::new();
        for row in self.database.query_all(backend.build(&users)).await? {
            let user_id: Uuid = row.try_get("", "id")?;
            let is_admin: bool = row.try_get("", "is_admin")?;
            let access = granted.get(&user_id).copied();
            let user_usage = usage.remove(&user_id).unwrap_or_default();
            if !is_admin && access.is_none() && user_usage.torrents == 0 {
                continue;
            }
            summaries.push(BtUserSummary {
                user_id,
                username: row.try_get("", "username")?,
                is_admin,
                disabled: row
                    .try_get::<Option<DateTime<Utc>>>("", "disabled_at")?
                    .is_some(),
                granted: access.is_some(),
                quota_override: access.and_then(|access| access.quota_bytes),
                max_active_override: access.and_then(|access| access.max_active),
                traffic_quota_override: access.and_then(|access| access.traffic_quota_bytes),
                usage: user_usage,
            });
        }
        Ok(summaries)
    }

    /// Lists torrents matching an administrator's filter, newest first, at most 500.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn list_filtered(
        &self,
        filter: &BtTorrentFilter,
    ) -> Result<Vec<BtTorrentRecord>, BtRepositoryError> {
        let search = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|search| !search.is_empty())
            .map(str::to_lowercase);
        if search
            .as_deref()
            .is_some_and(|search| search.chars().count() > SEARCH_MAX_CHARS)
        {
            return Err(BtRepositoryError::InvalidInput);
        }
        let mut query = torrent_select();
        if let Some(state) = filter.state {
            query.and_where(Expr::col(Alias::new("state")).eq(state.as_str()));
        }
        if let Some(user_id) = filter.user_id {
            query.and_where(Expr::col(Alias::new("id")).in_subquery(owned_ids(user_id)));
        }
        query
            .order_by(Alias::new("created_at"), Order::Desc)
            .order_by(Alias::new("id"), Order::Desc);
        // Searching in Rust keeps matching case-insensitive on every database.
        let mut torrents = self.all(&mut query).await?;
        if let Some(search) = search {
            torrents.retain(|torrent| {
                torrent.name.to_lowercase().contains(&search) || torrent.info_hash.contains(&search)
            });
        }
        torrents.truncate(MAX_FILTERED);
        Ok(torrents)
    }

    /// Size and speed of every torrent, for site-wide totals.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn torrent_summaries(&self) -> Result<Vec<BtTorrentSummary>, BtRepositoryError> {
        let query = Query::select()
            .columns(["state", "total_size", "download_rate", "upload_rate"].map(Alias::new))
            .from(Alias::new(TORRENTS))
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(|row| {
                Ok(BtTorrentSummary {
                    state: BtTorrentState::parse(&row.try_get::<String>("", "state")?)?,
                    total_size: row.try_get("", "total_size")?,
                    download_rate: row.try_get("", "download_rate")?,
                    upload_rate: row.try_get("", "upload_rate")?,
                })
            })
            .collect()
    }

    /// Info-hashes of every tracked torrent, in any state.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn known_hashes(&self) -> Result<HashSet<String>, BtRepositoryError> {
        let query = Query::select()
            .expr(Expr::col(Alias::new("info_hash")))
            .from(Alias::new(TORRENTS))
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(|row| Ok(row.try_get("", "info_hash")?))
            .collect()
    }

    /// Users who own a torrent.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn owner_ids(&self, torrent_id: Uuid) -> Result<Vec<Uuid>, BtRepositoryError> {
        let query = Query::select()
            .expr(Expr::col(Alias::new("user_id")))
            .from(Alias::new(OWNERS))
            .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(|row| Ok(row.try_get("", "user_id")?))
            .collect()
    }

    /// A granted user's own limits; `None` when the user has not been granted the BT space.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn access_override(
        &self,
        user_id: Uuid,
    ) -> Result<Option<BtAccessOverride>, BtRepositoryError> {
        let query = Query::select()
            .columns(["quota_bytes", "max_active", "traffic_quota_bytes"].map(Alias::new))
            .from(Alias::new(ACCESS))
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .to_owned();
        self.database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
            .as_ref()
            .map(access_from_row)
            .transpose()
    }

    /// Usernames of every account, for labelling statistics.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn usernames(&self) -> Result<HashMap<Uuid, String>, BtRepositoryError> {
        let query = Query::select()
            .columns(["id", "username"].map(Alias::new))
            .from(Alias::new("users"))
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(|row| Ok((row.try_get("", "id")?, row.try_get("", "username")?)))
            .collect()
    }

    /// Whether a user is an administrator (exempt from quotas). Unknown users are not.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn is_admin(&self, user_id: Uuid) -> Result<bool, BtRepositoryError> {
        let query = Query::select()
            .expr(Expr::col(Alias::new("is_admin")))
            .from(Alias::new("users"))
            .and_where(Expr::col(Alias::new("id")).eq(user_id))
            .to_owned();
        match self
            .database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
        {
            Some(row) => Ok(row.try_get("", "is_admin")?),
            None => Ok(false),
        }
    }

    /// This user's saved positions for the files of one torrent.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn positions(
        &self,
        user_id: Uuid,
        torrent_id: Uuid,
    ) -> Result<Vec<BtPosition>, BtRepositoryError> {
        let query = position_select()
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .and_where(Expr::col(Alias::new("file_id")).in_subquery(super::file_ids(torrent_id)))
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(position_from_row)
            .collect()
    }

    /// This user's saved position for one file.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn position(
        &self,
        user_id: Uuid,
        file_id: Uuid,
    ) -> Result<Option<BtPosition>, BtRepositoryError> {
        let query = position_select()
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .and_where(Expr::col(Alias::new("file_id")).eq(file_id))
            .limit(1)
            .to_owned();
        self.database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
            .as_ref()
            .map(position_from_row)
            .transpose()
    }

    /// Saves this user's position for one file. The caller checks ownership.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn save_position(
        &self,
        user_id: Uuid,
        file_id: Uuid,
        position_ticks: i64,
        duration_ticks: Option<i64>,
        played: bool,
    ) -> Result<BtPosition, BtRepositoryError> {
        if position_ticks < 0 || duration_ticks.is_some_and(|duration| duration <= 0) {
            return Err(BtRepositoryError::InvalidInput);
        }
        let now = Utc::now();
        let backend = self.database.get_database_backend();
        let update = Query::update()
            .table(Alias::new(POSITIONS))
            .value(Alias::new("position_ticks"), position_ticks)
            .value(Alias::new("duration_ticks"), duration_ticks)
            .value(Alias::new("played"), played)
            .value(Alias::new("updated_at"), now)
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .and_where(Expr::col(Alias::new("file_id")).eq(file_id))
            .to_owned();
        if self
            .database
            .execute(backend.build(&update))
            .await?
            .rows_affected()
            == 0
        {
            let insert = Query::insert()
                .into_table(Alias::new(POSITIONS))
                .columns(
                    [
                        "user_id",
                        "file_id",
                        "position_ticks",
                        "duration_ticks",
                        "played",
                        "updated_at",
                    ]
                    .map(Alias::new),
                )
                .values_panic([
                    user_id.into(),
                    file_id.into(),
                    position_ticks.into(),
                    duration_ticks.into(),
                    played.into(),
                    now.into(),
                ])
                .to_owned();
            let inserted = self.database.execute(backend.build(&insert)).await;
            // A concurrent save created the row first; the update above already covers it.
            if is_unique_violation(inserted.as_ref().err()) {
                self.database.execute(backend.build(&update)).await?;
            } else {
                inserted?;
            }
        }
        Ok(BtPosition {
            file_id,
            position_ticks,
            duration_ticks,
            played,
            updated_at: now,
        })
    }

    async fn update_live(
        &self,
        id: Uuid,
        column: &str,
        value: sea_orm::Value,
    ) -> Result<bool, BtRepositoryError> {
        let update = Query::update()
            .table(Alias::new(TORRENTS))
            .value(Alias::new(column), value)
            .value(Alias::new("updated_at"), Utc::now())
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .and_where(Expr::col(Alias::new("state")).ne(BtTorrentState::Removing.as_str()))
            .to_owned();
        Ok(self
            .database
            .execute(self.database.get_database_backend().build(&update))
            .await?
            .rows_affected()
            == 1)
    }

    /// Usage per owner, for one user or everyone. Torrents being removed no longer count.
    async fn usage_by_user(
        &self,
        user_id: Option<Uuid>,
    ) -> Result<HashMap<Uuid, BtUsage>, BtRepositoryError> {
        let backend = self.database.get_database_backend();
        let owner = Alias::new("owner");
        let torrent = Alias::new("torrent");
        let mut query = Query::select();
        query
            .expr_as(
                Expr::col((owner.clone(), Alias::new("user_id"))),
                Alias::new("user_id"),
            )
            .expr_as(
                Expr::col((torrent.clone(), Alias::new("id"))),
                Alias::new("torrent_id"),
            )
            .expr_as(
                Expr::col((torrent.clone(), Alias::new("state"))),
                Alias::new("state"),
            )
            .expr_as(
                Expr::col((torrent.clone(), Alias::new("paused"))),
                Alias::new("paused"),
            )
            .expr_as(
                Expr::col((torrent.clone(), Alias::new("quota_paused"))),
                Alias::new("quota_paused"),
            )
            .expr_as(
                Expr::col((torrent.clone(), Alias::new("total_size"))),
                Alias::new("total_size"),
            )
            .from_as(Alias::new(OWNERS), owner.clone())
            .join_as(
                sea_orm::sea_query::JoinType::InnerJoin,
                Alias::new(TORRENTS),
                torrent.clone(),
                Expr::col((torrent.clone(), Alias::new("id")))
                    .equals((owner.clone(), Alias::new("torrent_id"))),
            )
            .and_where(
                Expr::col((torrent, Alias::new("state"))).ne(BtTorrentState::Removing.as_str()),
            );
        if let Some(user_id) = user_id {
            query.and_where(Expr::col((owner, Alias::new("user_id"))).eq(user_id));
        }
        let with_files = self.torrents_with_files().await?;
        let linked = self.linked_bytes(user_id).await?;
        let mut usage = HashMap::<Uuid, BtUsage>::new();
        for row in self.database.query_all(backend.build(&query)).await? {
            let owner_id: Uuid = row.try_get("", "user_id")?;
            let torrent_id: Uuid = row.try_get("", "torrent_id")?;
            let entry = usage.entry(owner_id).or_default();
            let state = BtTorrentState::parse(&row.try_get::<String>("", "state")?)?;
            entry.torrents += 1;
            let bytes = if with_files.contains(&torrent_id) {
                linked.get(&(owner_id, torrent_id)).copied().unwrap_or(0)
            } else {
                row.try_get::<i64>("", "total_size")?.max(0)
            };
            entry.used_bytes = entry.used_bytes.saturating_add(bytes);
            if state == BtTorrentState::Downloading
                && !row.try_get::<bool>("", "paused")?
                && !row.try_get::<bool>("", "quota_paused")?
            {
                entry.active += 1;
            }
        }
        Ok(usage)
    }

    /// Torrents whose file list is known.
    async fn torrents_with_files(&self) -> Result<HashSet<Uuid>, BtRepositoryError> {
        let query = Query::select()
            .distinct()
            .expr(Expr::col(Alias::new("torrent_id")))
            .from(Alias::new(FILES))
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(|row| Ok(row.try_get("", "torrent_id")?))
            .collect()
    }

    /// Bytes of the files each user links to, by `(user, torrent)`. Deleted files no longer
    /// count.
    async fn linked_bytes(
        &self,
        user_id: Option<Uuid>,
    ) -> Result<HashMap<(Uuid, Uuid), i64>, BtRepositoryError> {
        let node = Alias::new("node");
        let file = Alias::new("file");
        let mut query = Query::select();
        query
            .expr_as(
                Expr::col((node.clone(), Alias::new("user_id"))),
                Alias::new("user_id"),
            )
            .expr_as(
                Expr::col((file.clone(), Alias::new("torrent_id"))),
                Alias::new("torrent_id"),
            )
            .expr_as(
                Expr::col((file.clone(), Alias::new("size"))),
                Alias::new("size"),
            )
            .from_as(Alias::new(NODES), node.clone())
            .join_as(
                sea_orm::sea_query::JoinType::InnerJoin,
                Alias::new(FILES),
                file.clone(),
                Expr::col((file.clone(), Alias::new("id")))
                    .equals((node.clone(), Alias::new("file_id"))),
            )
            .and_where(Expr::col((node.clone(), Alias::new("kind"))).eq(BtNodeKind::File.as_str()))
            .and_where(Expr::col((file, Alias::new("purged_at"))).is_null());
        if let Some(user_id) = user_id {
            query.and_where(Expr::col((node, Alias::new("user_id"))).eq(user_id));
        }
        let mut linked = HashMap::<(Uuid, Uuid), i64>::new();
        for row in self
            .database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
        {
            let key = (row.try_get("", "user_id")?, row.try_get("", "torrent_id")?);
            let total = linked.entry(key).or_default();
            *total = total.saturating_add(row.try_get::<i64>("", "size")?.max(0));
        }
        Ok(linked)
    }
}

fn access_from_row(row: &sea_orm::QueryResult) -> Result<BtAccessOverride, BtRepositoryError> {
    Ok(BtAccessOverride {
        quota_bytes: row.try_get("", "quota_bytes")?,
        max_active: row.try_get("", "max_active")?,
        traffic_quota_bytes: row.try_get("", "traffic_quota_bytes")?,
    })
}

pub(super) fn validate_limit_value(limit: Option<i64>) -> Result<(), BtRepositoryError> {
    if limit.is_some_and(|limit| !(1..=MAX_LIMIT_BYTES).contains(&limit)) {
        Err(BtRepositoryError::InvalidInput)
    } else {
        Ok(())
    }
}

fn validate_quota(
    quota_bytes: Option<i64>,
    max_active: Option<i32>,
) -> Result<(), BtRepositoryError> {
    if quota_bytes.is_some_and(|quota| !(0..=MAX_QUOTA_BYTES).contains(&quota))
        || max_active.is_some_and(|active| !(0..=MAX_ACTIVE).contains(&active))
    {
        Err(BtRepositoryError::InvalidInput)
    } else {
        Ok(())
    }
}

fn position_select() -> sea_orm::sea_query::SelectStatement {
    Query::select()
        .columns(
            [
                "file_id",
                "position_ticks",
                "duration_ticks",
                "played",
                "updated_at",
            ]
            .map(Alias::new),
        )
        .from(Alias::new(POSITIONS))
        .to_owned()
}

fn position_from_row(row: &sea_orm::QueryResult) -> Result<BtPosition, BtRepositoryError> {
    Ok(BtPosition {
        file_id: row.try_get("", "file_id")?,
        position_ticks: row.try_get("", "position_ticks")?,
        duration_ticks: row.try_get("", "duration_ticks")?,
        played: row.try_get("", "played")?,
        updated_at: row.try_get("", "updated_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_and_quotas_reject_nonsense() {
        assert!(validate_limit_value(None).is_ok());
        assert!(validate_limit_value(Some(1)).is_ok());
        assert!(validate_limit_value(Some(0)).is_err());
        assert!(validate_quota(Some(0), Some(0)).is_ok());
        assert!(validate_quota(Some(-1), None).is_err());
        assert!(validate_quota(None, Some(MAX_ACTIVE + 1)).is_err());
        assert!(BtPolicy::default().validate().is_ok());
        for policy in [
            BtPolicy {
                live_interval_seconds: 0,
                cleanup_grace_days: 7,
            },
            BtPolicy {
                live_interval_seconds: 6,
                cleanup_grace_days: 7,
            },
            BtPolicy {
                live_interval_seconds: 1,
                cleanup_grace_days: -1,
            },
        ] {
            assert!(policy.validate().is_err(), "{policy:?}");
        }
    }
}
