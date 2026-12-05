//! Live progress of the BT space as server-sent events.
//!
//! While at least one browser listens, a background loop reads the downloader every
//! `live_interval_seconds` and publishes an in-memory snapshot; nothing is written to the
//! database at that rate. The monitor keeps persisting progress every few seconds and also
//! publishes after each pass so state changes appear at once. Users receive only the torrents
//! they own; administrators receive every torrent.

use std::{collections::HashMap, convert::Infallible, sync::Arc, time::Duration};

use axum::{
    extract::{RawQuery, State},
    http::{HeaderMap, HeaderValue, header},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use tjxy_common::UserId;
use tjxy_db::{BtTorrentRecord, BtTorrentState, DownloadClientRepository};
use tjxy_download_client::{InfoHash, TorrentStatus};
use uuid::Uuid;

use super::{bt_error_response, no_store};
use crate::{
    AppState, auth,
    downloads::{DownloadService, DownloadServiceError},
};

/// Torrents included in one snapshot.
const SNAPSHOT_LIMIT: u64 = 500;
const KEEP_ALIVE: Duration = Duration::from_secs(15);
/// How often an open stream re-checks the credential it was opened with.
const REVALIDATE_EVERY: Duration = Duration::from_secs(30);
/// How often the loop looks for listeners while nobody listens.
const IDLE_CHECK: Duration = Duration::from_secs(1);

/// One torrent as last read.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LiveTorrent {
    pub(super) id: Uuid,
    pub(super) owners: Vec<Uuid>,
    pub(super) name: String,
    pub(super) state: BtTorrentState,
    pub(super) progress: f64,
    pub(super) download_rate: i64,
    pub(super) upload_rate: i64,
    pub(super) total_size: i64,
    pub(super) paused: bool,
    pub(super) quota_paused: bool,
    pub(super) problem: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LiveSnapshot {
    pub(super) torrents: Vec<LiveTorrent>,
    pub(super) at: Option<DateTime<Utc>>,
}

impl DownloadService {
    pub(super) fn live_listeners(&self) -> usize {
        self.bt_runtime.live.receiver_count()
    }

    /// Reads every torrent and, when `read_client`, the downloader's current rates and
    /// progress for those still downloading, then publishes the result to listeners.
    pub(crate) async fn publish_live(&self, read_client: bool) -> Result<(), DownloadServiceError> {
        if self.live_listeners() == 0 {
            return Ok(());
        }
        let snapshot = self.live_snapshot(read_client).await?;
        self.bt_runtime.live.send_if_modified(|current| {
            let changed = current.torrents != snapshot.torrents;
            if changed {
                *current = Arc::new(snapshot);
            }
            changed
        });
        Ok(())
    }

    async fn live_snapshot(&self, read_client: bool) -> Result<LiveSnapshot, DownloadServiceError> {
        let repository = self.bt();
        let torrents = repository.list_all(SNAPSHOT_LIMIT).await?;
        let mut owners = HashMap::<Uuid, Vec<Uuid>>::new();
        for owner in repository.owners().await? {
            owners
                .entry(owner.torrent_id)
                .or_default()
                .push(owner.user_id);
        }
        let statuses = if read_client {
            self.live_statuses(&torrents).await
        } else {
            HashMap::new()
        };
        Ok(LiveSnapshot {
            torrents: torrents
                .iter()
                .filter(|torrent| torrent.state != BtTorrentState::Removing)
                .map(|torrent| {
                    live_torrent(
                        torrent,
                        owners.remove(&torrent.id).unwrap_or_default(),
                        statuses.get(&torrent.info_hash),
                    )
                })
                .collect(),
            at: Some(Utc::now()),
        })
    }

    /// Current client statuses of downloading torrents; clients that fail are skipped.
    async fn live_statuses(&self, torrents: &[BtTorrentRecord]) -> HashMap<String, TorrentStatus> {
        let mut by_client = HashMap::<Uuid, Vec<InfoHash>>::new();
        for torrent in torrents
            .iter()
            .filter(|torrent| torrent.state == BtTorrentState::Downloading)
        {
            if let Ok(hash) = InfoHash::from_hex(&torrent.info_hash) {
                by_client.entry(torrent.client_id).or_default().push(hash);
            }
        }
        let clients = DownloadClientRepository::new(&self.database);
        let mut statuses = HashMap::new();
        for (client_id, hashes) in by_client {
            let Ok(Some(record)) = clients.get(client_id).await else {
                continue;
            };
            if !record.draft().enabled {
                continue;
            }
            if let Ok(found) = self.statuses_for(&record, &hashes).await {
                statuses.extend(found);
            }
        }
        statuses
    }

    /// Seconds between live reads, from the settings.
    async fn live_interval(&self) -> Duration {
        let seconds = self
            .bt()
            .settings()
            .await
            .ok()
            .flatten()
            .map_or(2, |settings| settings.policy.live_interval_seconds);
        Duration::from_secs(u64::try_from(seconds.clamp(1, 5)).unwrap_or(2))
    }
}

fn live_torrent(
    torrent: &BtTorrentRecord,
    owners: Vec<Uuid>,
    status: Option<&TorrentStatus>,
) -> LiveTorrent {
    let clamp = |value: u64| i64::try_from(value).unwrap_or(i64::MAX);
    let mut live = LiveTorrent {
        id: torrent.id,
        owners,
        name: torrent.name.clone(),
        state: torrent.state,
        progress: f64::from(torrent.progress_basis_points) / 10_000.0,
        download_rate: torrent.download_rate,
        upload_rate: torrent.upload_rate,
        total_size: torrent.total_size,
        paused: torrent.paused,
        quota_paused: torrent.quota_paused,
        problem: torrent.problem.clone(),
    };
    if let Some(status) = status {
        live.progress = status.progress.clamp(0.0, 1.0);
        live.download_rate = clamp(status.download_rate);
        live.upload_rate = clamp(status.upload_rate);
        if status.total_size > 0 {
            live.total_size = clamp(status.total_size);
        }
    }
    live
}

/// Reads the downloader for listeners until the server stops.
pub(crate) fn spawn_live_loop(service: Arc<DownloadService>) {
    tokio::spawn(async move {
        loop {
            if service.live_listeners() == 0 {
                tokio::time::sleep(IDLE_CHECK).await;
                continue;
            }
            if let Err(error) = service.publish_live(true).await {
                tracing::debug!(error = %error, "BT live progress unavailable");
            }
            tokio::time::sleep(service.live_interval().await).await;
        }
    });
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct LiveTorrentDto {
    id: Uuid,
    name: String,
    state: &'static str,
    progress: f64,
    download_rate: i64,
    upload_rate: i64,
    /// Bytes present, from the progress and the size.
    completed_bytes: i64,
    total_size: i64,
    paused: bool,
    quota_paused: bool,
    problem: Option<String>,
    /// Only in the administrator stream.
    #[serde(skip_serializing_if = "Option::is_none")]
    owners: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct LiveDto {
    torrents: Vec<LiveTorrentDto>,
    download_rate: i64,
    upload_rate: i64,
    at: Option<DateTime<Utc>>,
}

/// The snapshot as one listener may see it: their own torrents, or all for `None`.
fn live_payload(snapshot: &LiveSnapshot, viewer: Option<Uuid>) -> String {
    let torrents = snapshot
        .torrents
        .iter()
        .filter(|torrent| viewer.is_none_or(|viewer| torrent.owners.contains(&viewer)))
        .map(|torrent| {
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let completed_bytes = (torrent.total_size.max(0) as f64 * torrent.progress) as i64;
            LiveTorrentDto {
                id: torrent.id,
                name: torrent.name.clone(),
                state: torrent.state.as_str(),
                progress: torrent.progress,
                download_rate: torrent.download_rate,
                upload_rate: torrent.upload_rate,
                completed_bytes,
                total_size: torrent.total_size,
                paused: torrent.paused,
                quota_paused: torrent.quota_paused,
                problem: torrent.problem.clone(),
                owners: viewer.is_none().then_some(torrent.owners.len()),
            }
        })
        .collect::<Vec<_>>();
    let download_rate = torrents
        .iter()
        .map(|torrent| torrent.download_rate.max(0))
        .fold(0_i64, i64::saturating_add);
    let upload_rate = torrents
        .iter()
        .map(|torrent| torrent.upload_rate.max(0))
        .fold(0_i64, i64::saturating_add);
    serde_json::to_string(&LiveDto {
        torrents,
        download_rate,
        upload_rate,
        at: snapshot.at,
    })
    .unwrap_or_else(|_| "{}".to_owned())
}

/// Who opened a stream, re-checked while it lives so a logout, revoked access or disabled
/// account ends it.
struct Listener {
    state: AppState,
    headers: HeaderMap,
    user_id: UserId,
    admin_stream: bool,
}

impl Listener {
    async fn still_valid(&self, service: &DownloadService) -> bool {
        let principal = if self.admin_stream {
            auth::authenticated_administrator(&self.state, &self.headers, None).await
        } else {
            auth::authenticated_principal(&self.state, &self.headers, None).await
        };
        match principal {
            Ok(principal) if principal.user().id() == self.user_id => {
                self.admin_stream || service.bt_has_access(&principal).await.unwrap_or(false)
            }
            _ => false,
        }
    }
}

fn event_stream(
    service: Arc<DownloadService>,
    listener: Listener,
    viewer: Option<Uuid>,
) -> Response {
    let mut receiver = service.bt_runtime.live.subscribe();
    let stream = async_stream::stream! {
        // A fresh first frame, read from the database, so the page never waits for the loop.
        match service.live_snapshot(false).await {
            Ok(snapshot) => {
                yield Ok::<_, Infallible>(Event::default().event("snapshot").data(live_payload(&snapshot, viewer)));
            }
            Err(error) => {
                tracing::warn!(error = %error, "BT live snapshot unavailable");
            }
        }
        receiver.mark_unchanged();
        let mut revalidation = tokio::time::interval_at(
            tokio::time::Instant::now() + REVALIDATE_EVERY,
            REVALIDATE_EVERY,
        );
        loop {
            tokio::select! {
                _ = revalidation.tick() => {
                    if !listener.still_valid(&service).await {
                        break;
                    }
                }
                changed = receiver.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let payload = live_payload(&receiver.borrow_and_update(), viewer);
                    yield Ok(Event::default().event("snapshot").data(payload));
                }
            }
        }
    };
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(KEEP_ALIVE).text("keep-alive"))
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // Proxies such as nginx must not buffer the stream.
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

/// `GET /Bt/Events`: live progress of the caller's own torrents. Header authentication only.
pub(crate) async fn events(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(_query): RawQuery,
) -> Response {
    let principal = match auth::authenticated_principal(&state, &headers, None).await {
        Ok(principal) => principal,
        Err(response) => return no_store(response),
    };
    let Some(service) = state.downloads.clone() else {
        return no_store(axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    let user_id = match service.require_access(&principal).await {
        Ok(user_id) => user_id,
        Err(error) => return no_store(bt_error_response(&error)),
    };
    let listener = Listener {
        state,
        headers,
        user_id: principal.user().id(),
        admin_stream: false,
    };
    event_stream(service, listener, Some(user_id))
}

/// `GET /Admin/Bt/Events`: live progress of every torrent. Header authentication only.
pub(crate) async fn admin_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(_query): RawQuery,
) -> Response {
    let principal = match auth::authenticated_administrator(&state, &headers, None).await {
        Ok(principal) => principal,
        Err(response) => return no_store(response),
    };
    let Some(service) = state.downloads.clone() else {
        return no_store(axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    let listener = Listener {
        state,
        headers,
        user_id: principal.user().id(),
        admin_stream: true,
    };
    event_stream(service, listener, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn torrent(owners: &[u128], rate: i64) -> LiveTorrent {
        LiveTorrent {
            id: Uuid::new_v4(),
            owners: owners.iter().copied().map(Uuid::from_u128).collect(),
            name: "Show".into(),
            state: BtTorrentState::Downloading,
            progress: 0.5,
            download_rate: rate,
            upload_rate: 1,
            total_size: 1000,
            paused: false,
            quota_paused: false,
            problem: None,
        }
    }

    #[test]
    fn listeners_see_only_their_own_torrents_and_totals() {
        let snapshot = LiveSnapshot {
            torrents: vec![torrent(&[1], 10), torrent(&[1, 2], 20), torrent(&[2], 40)],
            at: None,
        };
        let mine: serde_json::Value =
            serde_json::from_str(&live_payload(&snapshot, Some(Uuid::from_u128(1)))).unwrap();
        assert_eq!(mine["Torrents"].as_array().unwrap().len(), 2);
        assert_eq!(mine["DownloadRate"], 30);
        assert_eq!(mine["Torrents"][0]["CompletedBytes"], 500);
        assert!(mine["Torrents"][0].get("Owners").is_none());
        let all: serde_json::Value = serde_json::from_str(&live_payload(&snapshot, None)).unwrap();
        assert_eq!(all["Torrents"].as_array().unwrap().len(), 3);
        assert_eq!(all["Torrents"][1]["Owners"], 2);
    }
}
