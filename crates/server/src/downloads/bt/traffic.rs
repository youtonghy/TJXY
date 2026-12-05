//! Daily traffic statistics. Site-wide download and upload come from the client's lifetime
//! totals; each poll's increase of one torrent is also split between its owners that still have
//! traffic left (or all owners when none has). Streaming and drive downloads are measured per
//! user as bytes actually sent.

use std::{
    collections::{BTreeMap, HashMap},
    io,
    pin::Pin,
    task::{Context, Poll},
};

use axum::{
    Json,
    body::Bytes,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{Datelike as _, Duration, NaiveDate, Utc};
use futures_util::Stream;
use sea_orm::DatabaseConnection;
use serde::Serialize;
use tjxy_db::{AuthenticatedPrincipal, BtRepository};
use uuid::Uuid;

use super::{bt_error_response, no_store, quota::TrafficLimits, user_service};
use crate::{
    AppState, auth,
    downloads::{DownloadService, DownloadServiceError},
};

/// Traffic rows are kept this many days.
const RETENTION_DAYS: i64 = 400;
pub(super) const MAX_REPORT_DAYS: u32 = 400;
pub(super) const DEFAULT_REPORT_DAYS: u32 = 30;

pub(super) fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// First day of the month `day` is in.
pub(super) fn month_start(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap_or(day)
}

/// First day of the month after the one `day` is in.
pub(super) fn next_month(day: NaiveDate) -> NaiveDate {
    let (year, month) = if day.month() == 12 {
        (day.year() + 1, 1)
    } else {
        (day.year(), day.month() + 1)
    };
    NaiveDate::from_ymd_opt(year, month, 1).unwrap_or(day)
}

/// Splits `bytes` into `parts` shares that add up to `bytes`.
fn shares(bytes: i64, parts: usize) -> Vec<i64> {
    let parts_i64 = i64::try_from(parts.max(1)).unwrap_or(i64::MAX);
    let base = bytes / parts_i64;
    let mut remainder = bytes % parts_i64;
    (0..parts.max(1))
        .map(|_| {
            if remainder > 0 {
                remainder -= 1;
                base + 1
            } else {
                base
            }
        })
        .collect()
}

/// One day of site-wide traffic.
pub(crate) struct DailyTraffic {
    pub(super) day: NaiveDate,
    pub(super) downloaded_bytes: i64,
    pub(super) uploaded_bytes: i64,
    pub(super) stream_bytes: i64,
}

/// One user's traffic over the report period.
pub(crate) struct UserTraffic {
    pub(super) user_id: Uuid,
    pub(super) username: Option<String>,
    pub(super) stream_bytes: i64,
    pub(super) downloaded_bytes: i64,
    pub(super) uploaded_bytes: i64,
}

/// One user's own traffic report.
pub(crate) struct OwnTraffic {
    days: Vec<DailyTraffic>,
    month_used: i64,
    quota_bytes: Option<i64>,
    exempt: bool,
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

    /// Splits each torrent's download and upload increase between its owners and adds it to
    /// their traffic for today. Failures are logged; they only affect statistics and quotas.
    pub(super) async fn attribute_traffic(&self, transfers: &[(Uuid, i64, i64)]) {
        if transfers.iter().all(|(_, down, up)| *down == 0 && *up == 0) {
            return;
        }
        let result = async {
            let repository = self.bt();
            let mut owners = HashMap::<Uuid, Vec<Uuid>>::new();
            for owner in repository.owners().await? {
                owners
                    .entry(owner.torrent_id)
                    .or_default()
                    .push(owner.user_id);
            }
            let mut limits = TrafficLimits::load(self.bt()).await?;
            let mut per_user = HashMap::<Uuid, (i64, i64)>::new();
            for (torrent_id, down, up) in transfers {
                let Some(torrent_owners) = owners.get(torrent_id) else {
                    continue;
                };
                let mut sharing = Vec::new();
                for owner in torrent_owners {
                    if !limits.exhausted(*owner).await? {
                        sharing.push(*owner);
                    }
                }
                if sharing.is_empty() {
                    sharing.clone_from(torrent_owners);
                }
                for ((owner, down), up) in sharing
                    .iter()
                    .zip(shares(*down, sharing.len()))
                    .zip(shares(*up, sharing.len()))
                {
                    let entry = per_user.entry(*owner).or_default();
                    entry.0 = entry.0.saturating_add(down);
                    entry.1 = entry.1.saturating_add(up);
                    limits.add_used(*owner, down);
                }
            }
            let day = today();
            for (user_id, (down, up)) in per_user {
                repository
                    .add_traffic(day, Some(user_id), 0, down, up)
                    .await?;
            }
            Ok::<_, DownloadServiceError>(())
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(error = %error, "BT traffic not attributed to users");
        }
    }

    /// The caller's own daily traffic and this month's use of their quota.
    pub(crate) async fn bt_own_traffic(
        &self,
        principal: &AuthenticatedPrincipal,
        days: u32,
    ) -> Result<OwnTraffic, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let days = days.clamp(1, MAX_REPORT_DAYS);
        let today = today();
        let since = (today - Duration::days(i64::from(days) - 1)).min(month_start(today));
        let repository = self.bt();
        let rows = repository.user_traffic_since(user_id, since).await?;
        let report_since = today - Duration::days(i64::from(days) - 1);
        let mut by_day = empty_days(report_since, today);
        let mut month_used = 0_i64;
        for row in rows {
            if row.day >= month_start(today) {
                month_used = month_used
                    .saturating_add(row.downloaded_bytes)
                    .saturating_add(row.stream_bytes);
            }
            if let Some(entry) = by_day.get_mut(&row.day) {
                entry.downloaded_bytes =
                    entry.downloaded_bytes.saturating_add(row.downloaded_bytes);
                entry.uploaded_bytes = entry.uploaded_bytes.saturating_add(row.uploaded_bytes);
                entry.stream_bytes = entry.stream_bytes.saturating_add(row.stream_bytes);
            }
        }
        Ok(OwnTraffic {
            days: by_day.into_values().collect(),
            month_used,
            quota_bytes: repository.quota_for(user_id).await?.traffic_quota_bytes,
            exempt: principal.user().is_admin(),
        })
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
        let mut by_day = empty_days(since, today);
        let mut per_user = HashMap::<Uuid, (i64, i64, i64)>::new();
        for row in rows {
            if let Some(entry) = by_day.get_mut(&row.day) {
                // Download and upload per user are shares of the site-wide row.
                if row.user_id.is_none() {
                    entry.downloaded_bytes =
                        entry.downloaded_bytes.saturating_add(row.downloaded_bytes);
                    entry.uploaded_bytes = entry.uploaded_bytes.saturating_add(row.uploaded_bytes);
                }
                entry.stream_bytes = entry.stream_bytes.saturating_add(row.stream_bytes);
            }
            if let Some(user_id) = row.user_id {
                let total = per_user.entry(user_id).or_default();
                total.0 = total.0.saturating_add(row.stream_bytes);
                total.1 = total.1.saturating_add(row.downloaded_bytes);
                total.2 = total.2.saturating_add(row.uploaded_bytes);
            }
        }
        let names = repository.usernames().await?;
        let mut users = per_user
            .into_iter()
            .filter(|(_, (stream, down, up))| *stream > 0 || *down > 0 || *up > 0)
            .map(
                |(user_id, (stream_bytes, downloaded_bytes, uploaded_bytes))| UserTraffic {
                    user_id,
                    username: names.get(&user_id).cloned(),
                    stream_bytes,
                    downloaded_bytes,
                    uploaded_bytes,
                },
            )
            .collect::<Vec<_>>();
        users.sort_by_key(|user| {
            std::cmp::Reverse(user.stream_bytes.saturating_add(user.downloaded_bytes))
        });
        Ok(TrafficReport {
            days: by_day.into_values().collect(),
            users,
        })
    }
}

fn empty_days(since: NaiveDate, until: NaiveDate) -> BTreeMap<NaiveDate, DailyTraffic> {
    let mut by_day = BTreeMap::new();
    let mut day = since;
    while day <= until {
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
    by_day
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct DailyTrafficDto {
    day: NaiveDate,
    downloaded_bytes: i64,
    uploaded_bytes: i64,
    stream_bytes: i64,
}

pub(super) fn daily_dto(day: &DailyTraffic) -> DailyTrafficDto {
    DailyTrafficDto {
        day: day.day,
        downloaded_bytes: day.downloaded_bytes,
        uploaded_bytes: day.uploaded_bytes,
        stream_bytes: day.stream_bytes,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct OwnTrafficDto {
    days: Vec<DailyTrafficDto>,
    /// Traffic counted against the quota this month.
    month_used_bytes: i64,
    quota_bytes: Option<i64>,
    month_starts_on: NaiveDate,
    resets_on: NaiveDate,
    exempt: bool,
}

/// `GET /Bt/Traffic?Days=`: the caller's own traffic.
pub(crate) async fn user_traffic(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    let days = match report_days(query.as_deref()) {
        Ok(days) => days,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(match service.bt_own_traffic(&principal, days).await {
        Ok(report) => {
            let today = today();
            Json(OwnTrafficDto {
                days: report.days.iter().map(daily_dto).collect(),
                month_used_bytes: report.month_used,
                quota_bytes: report.quota_bytes,
                month_starts_on: month_start(today),
                resets_on: next_month(today),
                exempt: report.exempt,
            })
            .into_response()
        }
        Err(error) => bt_error_response(&error),
    })
}

/// Parses `?Days=` (1 to 400, 30 when missing).
pub(super) fn report_days(query: Option<&str>) -> Result<u32, StatusCode> {
    let mut parameters = auth::request_query(query).map_err(|()| StatusCode::BAD_REQUEST)?;
    match parameters.remove("Days").as_deref() {
        None | Some("") => Ok(DEFAULT_REPORT_DAYS),
        Some(value) => value
            .parse::<u32>()
            .ok()
            .filter(|days| (1..=MAX_REPORT_DAYS).contains(days))
            .ok_or(StatusCode::BAD_REQUEST),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_start_and_roll_over() {
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        assert_eq!(month_start(day(2026, 12, 5)), day(2026, 12, 1));
        assert_eq!(next_month(day(2026, 12, 31)), day(2027, 1, 1));
        assert_eq!(next_month(day(2026, 1, 31)), day(2026, 2, 1));
    }

    #[test]
    fn shares_add_up() {
        assert_eq!(shares(10, 3), [4, 3, 3]);
        assert_eq!(shares(0, 2), [0, 0]);
        assert_eq!(shares(5, 0), [5]);
        assert_eq!(shares(7, 1), [7]);
    }
}
