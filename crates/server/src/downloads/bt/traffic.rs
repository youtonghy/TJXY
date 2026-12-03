//! Daily traffic statistics: site-wide download and upload from the client's lifetime totals,
//! and per-user streaming measured as bytes actually sent.

use std::{
    collections::{BTreeMap, HashMap},
    io,
    pin::Pin,
    task::{Context, Poll},
};

use axum::body::Bytes;
use chrono::{Duration, NaiveDate, Utc};
use futures_util::Stream;
use sea_orm::DatabaseConnection;
use tjxy_db::BtRepository;
use uuid::Uuid;

use crate::downloads::{DownloadService, DownloadServiceError};

/// Traffic rows are kept this many days.
const RETENTION_DAYS: i64 = 400;
pub(super) const MAX_REPORT_DAYS: u32 = 400;

pub(super) fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// One day of site-wide traffic.
pub(crate) struct DailyTraffic {
    pub(super) day: NaiveDate,
    pub(super) downloaded_bytes: i64,
    pub(super) uploaded_bytes: i64,
    pub(super) stream_bytes: i64,
}

/// Streaming per user over the report period.
pub(crate) struct UserTraffic {
    pub(super) user_id: Uuid,
    pub(super) username: Option<String>,
    pub(super) stream_bytes: i64,
}

pub(crate) struct TrafficReport {
    pub(super) days: Vec<DailyTraffic>,
    pub(super) users: Vec<UserTraffic>,
}

impl DownloadService {
    /// Adds one poll's download and upload increase to today's site-wide row.
    pub(super) async fn record_site_traffic(&self, downloaded: i64, uploaded: i64) {
        if let Err(error) = self
            .bt()
            .add_traffic(today(), None, 0, downloaded, uploaded)
            .await
        {
            tracing::warn!(error = %error, "BT traffic not recorded");
        }
    }

    /// Drops traffic rows past the retention period, at most once per day.
    pub(super) async fn prune_traffic_daily(&self) {
        let today = today();
        {
            let mut pruned_on = self
                .bt_runtime
                .pruned_on
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *pruned_on == Some(today) {
                return;
            }
            *pruned_on = Some(today);
        }
        if let Err(error) = self
            .bt()
            .prune_traffic(today - Duration::days(RETENTION_DAYS))
            .await
        {
            tracing::warn!(error = %error, "BT traffic pruning failed");
        }
    }

    /// Daily totals for the last `days` days (today included, missing days as zero) and each
    /// user's streaming over that period, largest first.
    pub(crate) async fn bt_traffic(
        &self,
        days: u32,
    ) -> Result<TrafficReport, DownloadServiceError> {
        let days = days.clamp(1, MAX_REPORT_DAYS);
        let today = today();
        let since = today - Duration::days(i64::from(days) - 1);
        let repository = self.bt();
        let rows = repository.traffic_since(since).await?;
        let mut by_day = BTreeMap::new();
        let mut day = since;
        while day <= today {
            by_day.insert(
                day,
                DailyTraffic {
                    day,
                    downloaded_bytes: 0,
                    uploaded_bytes: 0,
                    stream_bytes: 0,
                },
            );
            day += Duration::days(1);
        }
        let mut per_user = HashMap::<Uuid, i64>::new();
        for row in rows {
            if let Some(entry) = by_day.get_mut(&row.day) {
                entry.downloaded_bytes =
                    entry.downloaded_bytes.saturating_add(row.downloaded_bytes);
                entry.uploaded_bytes = entry.uploaded_bytes.saturating_add(row.uploaded_bytes);
                entry.stream_bytes = entry.stream_bytes.saturating_add(row.stream_bytes);
            }
            if let Some(user_id) = row.user_id {
                let total = per_user.entry(user_id).or_default();
                *total = total.saturating_add(row.stream_bytes);
            }
        }
        let names = repository.usernames().await?;
        let mut users = per_user
            .into_iter()
            .filter(|(_, bytes)| *bytes > 0)
            .map(|(user_id, stream_bytes)| UserTraffic {
                user_id,
                username: names.get(&user_id).cloned(),
                stream_bytes,
            })
            .collect::<Vec<_>>();
        users.sort_by(|left, right| right.stream_bytes.cmp(&left.stream_bytes));
        Ok(TrafficReport {
            days: by_day.into_values().collect(),
            users,
        })
    }
}

/// Response body that counts the bytes it hands to the connection and adds them to the
/// viewer's streaming traffic when the response finishes or the client disconnects.
pub(super) struct CountingStream<S> {
    inner: S,
    sent: u64,
    database: DatabaseConnection,
    user_id: Uuid,
}

impl<S> CountingStream<S> {
    pub(super) const fn new(inner: S, database: DatabaseConnection, user_id: Uuid) -> Self {
        Self {
            inner,
            sent: 0,
            database,
            user_id,
        }
    }
}

impl<S> Stream for CountingStream<S>
where
    S: Stream<Item = io::Result<Bytes>> + Unpin,
{
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let polled = Pin::new(&mut self.inner).poll_next(context);
        if let Poll::Ready(Some(Ok(chunk))) = &polled {
            self.sent = self.sent.saturating_add(chunk.len() as u64);
        }
        polled
    }
}

impl<S> Drop for CountingStream<S> {
    fn drop(&mut self) {
        if self.sent == 0 {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let database = self.database.clone();
        let user_id = self.user_id;
        let sent = i64::try_from(self.sent).unwrap_or(i64::MAX);
        handle.spawn(async move {
            if let Err(error) = BtRepository::new(&database)
                .add_traffic(today(), Some(user_id), sent, 0, 0)
                .await
            {
                tracing::warn!(error = %error, "BT streaming traffic not recorded");
            }
        });
    }
}
