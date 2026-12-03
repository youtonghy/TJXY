//! qBittorrent Web API v2 client.

use std::time::Duration;

use async_trait::async_trait;
use reqwest::{Client, RequestBuilder, StatusCode, header};
use serde::Deserialize;
use tokio::sync::Mutex;
use url::Url;

use crate::{
    AddOutcome, DownloadClient, DownloadClientConfig, DownloadClientError, IdentifiedTorrent,
    InfoHash, TorrentSource, TorrentStatus,
    http::{Multipart, bounded_body, transport_error},
    validate_save_path,
};

/// Tag applied to every torrent TJXY submits, so administrators can see them in qBittorrent.
const TJXY_TAG: &str = "tjxy";
/// qBittorrent registers torrents asynchronously; poll briefly after adding.
const ADD_LOOKUP_ATTEMPTS: u32 = 5;
const ADD_LOOKUP_DELAY: Duration = Duration::from_millis(400);
/// States where the reported progress is not yet trustworthy as "finished".
const UNSETTLED_STATES: [&str; 9] = [
    "metaDL",
    "forcedMetaDL",
    "checkingDL",
    "checkingUP",
    "checkingResumeData",
    "moving",
    "allocating",
    "missingFiles",
    "error",
];

pub(crate) struct QBittorrentClient {
    http: Client,
    base: Url,
    config: DownloadClientConfig,
    cookie: Mutex<Option<String>>,
}

impl QBittorrentClient {
    pub(crate) fn new(http: Client, config: DownloadClientConfig) -> Self {
        Self {
            http,
            base: config.base_url().clone(),
            config,
            cookie: Mutex::new(None),
        }
    }

    fn url(&self, path: &str) -> Result<Url, DownloadClientError> {
        self.base
            .join(path)
            .map_err(|_| DownloadClientError::InvalidBaseUrl)
    }

    async fn login(&self) -> Result<(), DownloadClientError> {
        let response = self
            .http
            .post(self.url("api/v2/auth/login")?)
            .header(header::REFERER, self.base.as_str())
            .form(&[
                ("username", self.config.username()),
                ("password", self.config.password()),
            ])
            .send()
            .await
            .map_err(transport_error)?;
        if matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ) {
            return Err(DownloadClientError::AuthenticationFailed);
        }
        if !response.status().is_success() {
            return Err(DownloadClientError::InvalidResponse);
        }
        let cookie = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .filter_map(|value| value.split(';').next())
            .map(str::trim)
            .filter(|pair| pair.contains('='))
            .collect::<Vec<_>>()
            .join("; ");
        let body = bounded_body(response).await?;
        if body.trim_ascii() != b"Ok." {
            return Err(DownloadClientError::AuthenticationFailed);
        }
        // Clients configured to bypass authentication for this network may not set a cookie.
        *self.cookie.lock().await = (!cookie.is_empty()).then_some(cookie);
        Ok(())
    }

    /// Sends a request with the session cookie, logging in first and re-authenticating once
    /// when the session has expired.
    async fn send(
        &self,
        build: impl Fn() -> Result<RequestBuilder, DownloadClientError>,
    ) -> Result<(StatusCode, Vec<u8>), DownloadClientError> {
        if self.cookie.lock().await.is_none() {
            self.login().await?;
        }
        for attempt in 0..2 {
            let mut request = build()?.header(header::REFERER, self.base.as_str());
            if let Some(cookie) = self.cookie.lock().await.clone() {
                request = request.header(header::COOKIE, cookie);
            }
            let response = request.send().await.map_err(transport_error)?;
            let status = response.status();
            if status == StatusCode::FORBIDDEN && attempt == 0 {
                self.login().await?;
                continue;
            }
            if status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED {
                return Err(DownloadClientError::AuthenticationFailed);
            }
            return Ok((status, bounded_body(response).await?));
        }
        Err(DownloadClientError::AuthenticationFailed)
    }
}

#[derive(Deserialize)]
struct TorrentInfo {
    hash: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    progress: f64,
    #[serde(default)]
    dlspeed: i64,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    amount_left: i64,
    #[serde(default)]
    state: String,
    #[serde(default)]
    save_path: String,
}

impl TryFrom<TorrentInfo> for TorrentStatus {
    type Error = DownloadClientError;

    fn try_from(value: TorrentInfo) -> Result<Self, Self::Error> {
        let unsettled = UNSETTLED_STATES.contains(&value.state.as_str());
        Ok(Self {
            info_hash: InfoHash::from_hex(&value.hash)
                .map_err(|_| DownloadClientError::InvalidResponse)?,
            name: value.name,
            progress: value.progress.clamp(0.0, 1.0),
            download_rate: u64::try_from(value.dlspeed).unwrap_or(0),
            total_size: u64::try_from(value.size).unwrap_or(0),
            save_path: value.save_path,
            complete: value.amount_left == 0
                && value.size > 0
                && value.progress >= 1.0
                && !unsettled,
            errored: matches!(value.state.as_str(), "error" | "missingFiles"),
            client_state: value.state,
        })
    }
}

#[async_trait]
impl DownloadClient for QBittorrentClient {
    async fn test(&self) -> Result<(), DownloadClientError> {
        self.login().await?;
        let url = self.url("api/v2/app/version")?;
        let (status, body) = self.send(|| Ok(self.http.get(url.clone()))).await?;
        if status.is_success() && !body.trim_ascii().is_empty() {
            Ok(())
        } else {
            Err(DownloadClientError::InvalidResponse)
        }
    }

    async fn add(
        &self,
        torrent: &IdentifiedTorrent,
        save_path: &str,
    ) -> Result<AddOutcome, DownloadClientError> {
        validate_save_path(save_path)?;
        let hash = torrent.info_hash();
        let existed = !self.statuses(&[hash]).await?.is_empty();
        if existed {
            return Ok(AddOutcome::AlreadyPresent);
        }
        let url = self.url("api/v2/torrents/add")?;
        let (status, body) = self
            .send(|| {
                let mut form = Multipart::new();
                match torrent.source() {
                    TorrentSource::Magnet(magnet) => form.text("urls", magnet.trim()),
                    TorrentSource::File(bytes) => form.file(
                        "torrents",
                        "upload.torrent",
                        "application/x-bittorrent",
                        bytes,
                    ),
                }
                form.text("savepath", save_path);
                // Automatic torrent management would override the requested save path.
                form.text("autoTMM", "false");
                form.text("tags", TJXY_TAG);
                let (content_type, body) = form.finish();
                Ok(self
                    .http
                    .post(url.clone())
                    .header(header::CONTENT_TYPE, content_type)
                    .body(body))
            })
            .await?;
        if status == StatusCode::UNSUPPORTED_MEDIA_TYPE || status == StatusCode::CONFLICT {
            return Err(DownloadClientError::Rejected);
        }
        if !status.is_success() || body.trim_ascii() == b"Fails." {
            return Err(DownloadClientError::Rejected);
        }
        for _ in 0..ADD_LOOKUP_ATTEMPTS {
            if !self.statuses(&[hash]).await?.is_empty() {
                return Ok(AddOutcome::Added);
            }
            tokio::time::sleep(ADD_LOOKUP_DELAY).await;
        }
        // Accepted but not yet listed (for example while a magnet is being resolved); the
        // monitor keeps looking for it.
        Ok(AddOutcome::Added)
    }

    async fn statuses(
        &self,
        hashes: &[InfoHash],
    ) -> Result<Vec<TorrentStatus>, DownloadClientError> {
        if hashes.is_empty() {
            return Ok(Vec::new());
        }
        let mut url = self.url("api/v2/torrents/info")?;
        url.query_pairs_mut().append_pair(
            "hashes",
            &hashes
                .iter()
                .map(InfoHash::to_hex)
                .collect::<Vec<_>>()
                .join("|"),
        );
        let (status, body) = self.send(|| Ok(self.http.get(url.clone()))).await?;
        if !status.is_success() {
            return Err(DownloadClientError::InvalidResponse);
        }
        let torrents: Vec<TorrentInfo> =
            serde_json::from_slice(&body).map_err(|_| DownloadClientError::InvalidResponse)?;
        torrents.into_iter().map(TorrentStatus::try_from).collect()
    }

    async fn remove(&self, hash: InfoHash, delete_data: bool) -> Result<(), DownloadClientError> {
        let url = self.url("api/v2/torrents/delete")?;
        let hash = hash.to_hex();
        let delete_files = if delete_data { "true" } else { "false" };
        let (status, _) = self
            .send(|| {
                Ok(self
                    .http
                    .post(url.clone())
                    .form(&[("hashes", hash.as_str()), ("deleteFiles", delete_files)]))
            })
            .await?;
        if status.is_success() {
            Ok(())
        } else {
            Err(DownloadClientError::InvalidResponse)
        }
    }
}
