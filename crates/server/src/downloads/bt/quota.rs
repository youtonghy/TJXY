//! Storage, concurrency and monthly traffic quotas. A shared file counts its full size for
//! every user who links to it; administrators are exempt.
//!
//! Traffic is counted per calendar month (UTC): downloads attributed to the user plus what they
//! streamed or downloaded from the drive. A user past their traffic quota cannot start new
//! downloads, and a torrent whose owners are all past theirs is paused until the month ends or
//! the quota is raised. Files already downloaded stay playable.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{RawQuery, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use chrono::NaiveDate;
use serde::Serialize;
use tjxy_db::{AuthenticatedPrincipal, BtQuota, BtRepository, BtTorrentState, BtUsage};
use tjxy_download_client::InfoHash;
use uuid::Uuid;

use super::{
    bt_error_response, no_store,
    traffic::{month_start, next_month, today},
    user_service,
};
use crate::{
    AppState,
    downloads::{DownloadService, DownloadServiceError},
};

pub(crate) struct QuotaView {
    quota: BtQuota,
    usage: BtUsage,
    traffic_used: i64,
    exempt: bool,
}

/// Why a new torrent does not fit, if it does not.
fn violation(
    quota: BtQuota,
    usage: BtUsage,
    added_bytes: Option<i64>,
    adds_active: bool,
) -> Option<DownloadServiceError> {
    if adds_active
        && quota
            .max_active
            .is_some_and(|max_active| usage.active >= max_active)
    {
        return Some(DownloadServiceError::BtTooManyActive);
    }
    let limit = quota.quota_bytes?;
    let exceeded = match added_bytes {
        Some(size) => usage.used_bytes.saturating_add(size.max(0)) > limit,
        // A magnet link's size is unknown until the client fetched its metadata.
        None => usage.used_bytes >= limit,
    };
    exceeded.then_some(DownloadServiceError::BtQuotaExceeded)
}

const fn traffic_exhausted(limit: Option<i64>, used: i64) -> bool {
    match limit {
        Some(limit) => used >= limit,
        None => false,
    }
}

/// Monthly traffic limits looked up once per user while the monitor runs.
pub(super) struct TrafficLimits<'a> {
    repository: BtRepository<'a>,
    used: HashMap<Uuid, i64>,
    limits: HashMap<Uuid, Option<i64>>,
}

impl<'a> TrafficLimits<'a> {
    pub(super) async fn load(repository: BtRepository<'a>) -> Result<Self, DownloadServiceError> {
        let used = repository.quota_traffic_since(month_start(today())).await?;
        Ok(Self {
            repository,
            used,
            limits: HashMap::new(),
        })
    }

    pub(super) fn add_used(&mut self, user_id: Uuid, bytes: i64) {
        let used = self.used.entry(user_id).or_default();
        *used = used.saturating_add(bytes);
    }

    /// Whether the user used up this month's traffic; administrators never do.
    pub(super) async fn exhausted(&mut self, user_id: Uuid) -> Result<bool, DownloadServiceError> {
        let limit = if let Some(limit) = self.limits.get(&user_id) {
            *limit
        } else {
            let limit = if self.repository.is_admin(user_id).await? {
                None
            } else {
                self.repository
                    .quota_for(user_id)
                    .await?
                    .traffic_quota_bytes
            };
            self.limits.insert(user_id, limit);
            limit
        };
        Ok(traffic_exhausted(
            limit,
            self.used.get(&user_id).copied().unwrap_or(0),
        ))
    }
}

impl DownloadService {
    pub(crate) async fn bt_quota(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> Result<QuotaView, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let repository = self.bt();
        Ok(QuotaView {
            quota: repository.quota_for(user_id).await?,
            usage: repository.usage_for(user_id).await?,
            traffic_used: repository
                .quota_traffic_since(month_start(today()))
                .await?
                .get(&user_id)
                .copied()
                .unwrap_or(0),
            exempt: principal.user().is_admin(),
        })
    }

    /// Rejects a submission that would push the user past their storage or concurrency quota,
    /// or that would start a download after they used up this month's traffic.
    pub(super) async fn check_quota(
        &self,
        principal: &AuthenticatedPrincipal,
        added_bytes: Option<i64>,
        adds_active: bool,
    ) -> Result<(), DownloadServiceError> {
        if principal.user().is_admin() {
            return Ok(());
        }
        let user_id = principal.user().id().as_uuid();
        let repository = self.bt();
        let quota = repository.quota_for(user_id).await?;
        if quota == BtQuota::default() {
            return Ok(());
        }
        if adds_active && quota.traffic_quota_bytes.is_some() {
            let used = repository
                .quota_traffic_since(month_start(today()))
                .await?
                .get(&user_id)
                .copied()
                .unwrap_or(0);
            if traffic_exhausted(quota.traffic_quota_bytes, used) {
                return Err(DownloadServiceError::BtTrafficExceeded);
            }
        }
        let usage = repository.usage_for(user_id).await?;
        violation(quota, usage, added_bytes, adds_active).map_or(Ok(()), Err)
    }

    /// Marks a torrent whose size just became known when it pushed any owner past their quota.
    /// The torrent keeps downloading; administrators decide what to do with it.
    pub(super) async fn flag_over_quota(
        &self,
        torrent_id: Uuid,
    ) -> Result<(), DownloadServiceError> {
        let repository = self.bt();
        for user_id in repository.owner_ids(torrent_id).await? {
            if repository.is_admin(user_id).await? {
                continue;
            }
            let quota = repository.quota_for(user_id).await?;
            let usage = repository.usage_for(user_id).await?;
            if quota
                .quota_bytes
                .is_some_and(|limit| usage.used_bytes > limit)
            {
                repository.set_over_quota(torrent_id, true).await?;
                tracing::info!(torrent_id = %torrent_id, user_id = %user_id, "BT torrent exceeds an owner's quota");
                return Ok(());
            }
        }
        Ok(())
    }

    /// Pauses downloads whose owners all used up this month's traffic and resumes them once
    /// any owner has traffic left. A torrent an administrator paused stays paused.
    pub(super) async fn enforce_traffic_quotas(&self) -> Result<(), DownloadServiceError> {
        let repository = self.bt();
        let downloading = repository.in_state(BtTorrentState::Downloading).await?;
        if downloading.is_empty() {
            return Ok(());
        }
        let mut owners = HashMap::<Uuid, Vec<Uuid>>::new();
        for owner in repository.owners().await? {
            owners
                .entry(owner.torrent_id)
                .or_default()
                .push(owner.user_id);
        }
        let mut limits = TrafficLimits::load(self.bt()).await?;
        for torrent in downloading {
            let torrent_owners = owners.get(&torrent.id).map_or(&[][..], Vec::as_slice);
            let mut exhausted = !torrent_owners.is_empty();
            for owner in torrent_owners {
                if !limits.exhausted(*owner).await? {
                    exhausted = false;
                    break;
                }
            }
            if exhausted == torrent.quota_paused {
                continue;
            }
            if !torrent.paused {
                let outcome = async {
                    self.client_for(&torrent)
                        .await?
                        .set_paused(InfoHash::from_hex(&torrent.info_hash)?, exhausted)
                        .await?;
                    Ok::<_, DownloadServiceError>(())
                }
                .await;
                if let Err(error) = outcome {
                    tracing::warn!(torrent_id = %torrent.id, error = %error, "BT traffic pause not applied");
                    continue;
                }
            }
            repository.set_quota_paused(torrent.id, exhausted).await?;
            tracing::info!(torrent_id = %torrent.id, paused = exhausted, "BT traffic quota pause changed");
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct QuotaDto {
    quota_bytes: Option<i64>,
    max_active: Option<i32>,
    used_bytes: i64,
    active: i32,
    torrents: i32,
    traffic_quota_bytes: Option<i64>,
    /// Traffic counted against the quota this month.
    traffic_used_bytes: i64,
    /// First day of next month, when the traffic count starts again.
    traffic_resets_on: NaiveDate,
    /// Administrators are not limited.
    exempt: bool,
}

pub(crate) async fn quota(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_quota(&principal).await {
        Ok(view) => Json(QuotaDto {
            quota_bytes: view.quota.quota_bytes,
            max_active: view.quota.max_active,
            used_bytes: view.usage.used_bytes,
            active: view.usage.active,
            torrents: view.usage.torrents,
            traffic_quota_bytes: view.quota.traffic_quota_bytes,
            traffic_used_bytes: view.traffic_used,
            traffic_resets_on: next_month(today()),
            exempt: view.exempt,
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(used_bytes: i64, active: i32) -> BtUsage {
        BtUsage {
            used_bytes,
            active,
            torrents: 1,
        }
    }

    #[test]
    fn quota_checks_known_and_unknown_sizes() {
        let quota = BtQuota {
            quota_bytes: Some(100),
            max_active: Some(2),
            traffic_quota_bytes: None,
        };
        assert!(violation(quota, usage(40, 0), Some(60), true).is_none());
        assert!(matches!(
            violation(quota, usage(40, 0), Some(61), true),
            Some(DownloadServiceError::BtQuotaExceeded)
        ));
        // Unknown size: allowed while there is room left, refused once the quota is used up.
        assert!(violation(quota, usage(99, 0), None, true).is_none());
        assert!(violation(quota, usage(100, 0), None, true).is_some());
        assert!(matches!(
            violation(quota, usage(0, 2), Some(1), true),
            Some(DownloadServiceError::BtTooManyActive)
        ));
        // Joining a finished shared torrent does not start a new download.
        assert!(violation(quota, usage(0, 2), Some(1), false).is_none());
        assert!(violation(BtQuota::default(), usage(i64::MAX, 99), Some(1), true).is_none());
    }

    #[test]
    fn traffic_runs_out_at_the_limit() {
        assert!(!traffic_exhausted(None, i64::MAX));
        assert!(!traffic_exhausted(Some(100), 99));
        assert!(traffic_exhausted(Some(100), 100));
        assert!(traffic_exhausted(Some(0), 0));
    }
}
