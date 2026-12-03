//! Storage and concurrency quotas. A shared torrent counts its full size for every owner;
//! administrators are exempt.

use axum::{
    Json,
    extract::{RawQuery, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use tjxy_db::{AuthenticatedPrincipal, BtQuota, BtUsage};
use uuid::Uuid;

use super::{bt_error_response, no_store, user_service};
use crate::{
    AppState,
    downloads::{DownloadService, DownloadServiceError},
};

pub(crate) struct QuotaView {
    quota: BtQuota,
    usage: BtUsage,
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
            exempt: principal.user().is_admin(),
        })
    }

    /// Rejects a submission that would push the user past their storage or concurrency quota.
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
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct QuotaDto {
    quota_bytes: Option<i64>,
    max_active: Option<i32>,
    used_bytes: i64,
    active: i32,
    torrents: i32,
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
}
