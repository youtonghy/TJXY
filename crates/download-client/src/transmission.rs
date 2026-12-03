//! Transmission RPC client.
//!
//! Uses the long-standing `{"method", "arguments"}` protocol, which Transmission 2.x through 4.x
//! all accept, so one implementation covers every deployed daemon version.

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{Client, StatusCode, header::HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use url::Url;

use crate::{
    AddOutcome, DownloadClient, DownloadClientConfig, DownloadClientError, IdentifiedTorrent,
    InfoHash, TorrentContent, TorrentFileProgress, TorrentSource, TorrentStatus, TransferLimits,
    http::{bounded_body, transport_error},
    validate_save_path,
};

const SESSION_HEADER: &str = "X-Transmission-Session-Id";
const STATUS_FIELDS: [&str; 13] = [
    "hashString",
    "name",
    "percentDone",
    "leftUntilDone",
    "sizeWhenDone",
    "rateDownload",
    "status",
    "error",
    "downloadDir",
    "metadataPercentComplete",
    "rateUpload",
    "downloadedEver",
    "uploadedEver",
];
const CONTENT_FIELDS: [&str; 5] = ["hashString", "files", "pieceSize", "pieceCount", "pieces"];
/// Transmission speed limits are expressed in kB/s with 1000-byte kilobytes.
const SPEED_UNIT: u64 = 1000;
/// Transmission `tr_torrent_activity` value for a stopped torrent.
const STOPPED: i64 = 0;
/// Transmission `tr_stat.error` value for local errors (missing files, disk full).
const LOCAL_ERROR: i64 = 3;

pub(crate) struct TransmissionClient {
    http: Client,
    endpoint: Url,
    config: DownloadClientConfig,
    session_id: Mutex<Option<HeaderValue>>,
}

impl TransmissionClient {
    pub(crate) fn new(http: Client, config: DownloadClientConfig) -> Self {
        Self {
            http,
            endpoint: rpc_endpoint(config.base_url()),
            config,
            session_id: Mutex::new(None),
        }
    }

    async fn rpc(&self, method: &str, arguments: Value) -> Result<Value, DownloadClientError> {
        let body = json!({ "method": method, "arguments": arguments });
        // One retry covers the CSRF handshake: the first 409 carries the session id to use.
        for _ in 0..2 {
            let mut request = self.http.post(self.endpoint.clone()).json(&body);
            if let Some(session_id) = self.session_id.lock().await.clone() {
                request = request.header(SESSION_HEADER, session_id);
            }
            if !self.config.username().is_empty() || !self.config.password().is_empty() {
                request = request.basic_auth(self.config.username(), Some(self.config.password()));
            }
            let response = request.send().await.map_err(transport_error)?;
            match response.status() {
                StatusCode::CONFLICT => {
                    let session_id = response
                        .headers()
                        .get(SESSION_HEADER)
                        .cloned()
                        .ok_or(DownloadClientError::InvalidResponse)?;
                    *self.session_id.lock().await = Some(session_id);
                }
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    return Err(DownloadClientError::AuthenticationFailed);
                }
                status if status.is_success() => {
                    let envelope: RpcResponse =
                        serde_json::from_slice(&bounded_body(response).await?)
                            .map_err(|_| DownloadClientError::InvalidResponse)?;
                    return if envelope.result == "success" {
                        Ok(envelope.arguments.unwrap_or(Value::Null))
                    } else {
                        Err(DownloadClientError::Rejected)
                    };
                }
                _ => return Err(DownloadClientError::InvalidResponse),
            }
        }
        Err(DownloadClientError::InvalidResponse)
    }
}

/// Accepts either the web UI origin (`http://host:9091/`) or the full RPC URL.
fn rpc_endpoint(base: &Url) -> Url {
    if base.path().trim_end_matches('/').ends_with("/rpc") {
        let mut endpoint = base.clone();
        let path = base.path().trim_end_matches('/').to_owned();
        endpoint.set_path(&path);
        endpoint
    } else {
        base.join("transmission/rpc")
            .unwrap_or_else(|_| base.clone())
    }
}

#[derive(Deserialize)]
struct RpcResponse {
    result: String,
    arguments: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TorrentFields {
    hash_string: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    percent_done: f64,
    #[serde(default)]
    left_until_done: i64,
    #[serde(default)]
    size_when_done: i64,
    #[serde(default)]
    rate_download: i64,
    #[serde(default)]
    status: i64,
    #[serde(default)]
    error: i64,
    #[serde(default)]
    download_dir: String,
    #[serde(default = "complete_metadata")]
    metadata_percent_complete: f64,
    #[serde(default)]
    rate_upload: i64,
    #[serde(default)]
    downloaded_ever: i64,
    #[serde(default)]
    uploaded_ever: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContentFields {
    #[serde(default)]
    files: Vec<FileFields>,
    #[serde(default)]
    piece_size: u64,
    #[serde(default)]
    piece_count: u64,
    #[serde(default)]
    pieces: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileFields {
    name: String,
    #[serde(default)]
    length: u64,
    #[serde(default)]
    bytes_completed: u64,
}

const fn complete_metadata() -> f64 {
    1.0
}

fn status_label(status: i64) -> &'static str {
    match status {
        0 => "Stopped",
        1 => "CheckWait",
        2 => "Checking",
        3 => "DownloadWait",
        4 => "Downloading",
        5 => "SeedWait",
        6 => "Seeding",
        _ => "Unknown",
    }
}

impl TryFrom<TorrentFields> for TorrentStatus {
    type Error = DownloadClientError;

    fn try_from(value: TorrentFields) -> Result<Self, Self::Error> {
        let checking = matches!(value.status, 1 | 2);
        Ok(Self {
            info_hash: InfoHash::from_hex(&value.hash_string)
                .map_err(|_| DownloadClientError::InvalidResponse)?,
            name: value.name,
            progress: value.percent_done.clamp(0.0, 1.0),
            download_rate: u64::try_from(value.rate_download).unwrap_or(0),
            total_size: u64::try_from(value.size_when_done).unwrap_or(0),
            save_path: value.download_dir,
            complete: value.left_until_done == 0
                && value.size_when_done > 0
                && value.metadata_percent_complete >= 1.0
                && !checking,
            errored: value.error == LOCAL_ERROR,
            client_state: status_label(value.status).to_owned(),
            upload_rate: u64::try_from(value.rate_upload).unwrap_or(0),
            downloaded_total: u64::try_from(value.downloaded_ever).unwrap_or(0),
            uploaded_total: u64::try_from(value.uploaded_ever).unwrap_or(0),
            paused: value.status == STOPPED,
        })
    }
}

#[async_trait]
impl DownloadClient for TransmissionClient {
    async fn test(&self) -> Result<(), DownloadClientError> {
        let arguments = self
            .rpc("session-get", json!({ "fields": ["version"] }))
            .await?;
        if arguments.get("version").is_some_and(Value::is_string) {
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
        let mut arguments = json!({ "download-dir": save_path, "paused": false });
        match torrent.source() {
            TorrentSource::Magnet(uri) => arguments["filename"] = Value::String(uri.trim().into()),
            TorrentSource::File(bytes) => {
                arguments["metainfo"] = Value::String(STANDARD.encode(bytes));
            }
        }
        let result = self.rpc("torrent-add", arguments).await?;
        let (outcome, added) = if let Some(added) = result.get("torrent-added") {
            (AddOutcome::Added, added)
        } else if let Some(duplicate) = result.get("torrent-duplicate") {
            (AddOutcome::AlreadyPresent, duplicate)
        } else {
            return Err(DownloadClientError::InvalidResponse);
        };
        let hash = added
            .get("hashString")
            .and_then(Value::as_str)
            .ok_or(DownloadClientError::InvalidResponse)
            .and_then(|hash| {
                InfoHash::from_hex(hash).map_err(|_| DownloadClientError::InvalidResponse)
            })?;
        if hash != torrent.info_hash() {
            return Err(DownloadClientError::InvalidResponse);
        }
        Ok(outcome)
    }

    async fn statuses(
        &self,
        hashes: &[InfoHash],
    ) -> Result<Vec<TorrentStatus>, DownloadClientError> {
        if hashes.is_empty() {
            return Ok(Vec::new());
        }
        let ids = hashes.iter().map(InfoHash::to_hex).collect::<Vec<_>>();
        let result = self
            .rpc(
                "torrent-get",
                json!({ "ids": ids, "fields": STATUS_FIELDS }),
            )
            .await?;
        let torrents: Vec<TorrentFields> = serde_json::from_value(
            result
                .get("torrents")
                .cloned()
                .ok_or(DownloadClientError::InvalidResponse)?,
        )
        .map_err(|_| DownloadClientError::InvalidResponse)?;
        torrents.into_iter().map(TorrentStatus::try_from).collect()
    }

    async fn remove(&self, hash: InfoHash, delete_data: bool) -> Result<(), DownloadClientError> {
        self.rpc(
            "torrent-remove",
            json!({ "ids": [hash.to_hex()], "delete-local-data": delete_data }),
        )
        .await
        .map(|_| ())
    }

    async fn set_paused(&self, hash: InfoHash, paused: bool) -> Result<(), DownloadClientError> {
        let method = if paused {
            "torrent-stop"
        } else {
            "torrent-start"
        };
        self.rpc(method, json!({ "ids": [hash.to_hex()] }))
            .await
            .map(|_| ())
    }

    async fn set_limits(
        &self,
        hash: InfoHash,
        limits: TransferLimits,
    ) -> Result<(), DownloadClientError> {
        self.rpc(
            "torrent-set",
            json!({
                "ids": [hash.to_hex()],
                "downloadLimited": limits.download.is_some(),
                "downloadLimit": limits.download.map_or(0, kilobytes),
                "uploadLimited": limits.upload.is_some(),
                "uploadLimit": limits.upload.map_or(0, kilobytes),
            }),
        )
        .await
        .map(|_| ())
    }

    async fn content(&self, hash: InfoHash) -> Result<Option<TorrentContent>, DownloadClientError> {
        let result = self
            .rpc(
                "torrent-get",
                json!({ "ids": [hash.to_hex()], "fields": CONTENT_FIELDS }),
            )
            .await?;
        let mut torrents: Vec<ContentFields> = serde_json::from_value(
            result
                .get("torrents")
                .cloned()
                .ok_or(DownloadClientError::InvalidResponse)?,
        )
        .map_err(|_| DownloadClientError::InvalidResponse)?;
        let Some(torrent) = torrents.pop() else {
            return Ok(None);
        };
        if torrent.piece_size == 0 || torrent.files.is_empty() {
            return Ok(None);
        }
        let pieces = decode_bitfield(&torrent.pieces, torrent.piece_count)?;
        let mut offset = 0_u64;
        let files = torrent
            .files
            .into_iter()
            .map(|file| {
                let progress = TorrentFileProgress {
                    first_piece: offset / torrent.piece_size,
                    offset: Some(offset),
                    completed: file.bytes_completed.min(file.length),
                    size: file.length,
                    path: file.name,
                };
                offset = offset.saturating_add(file.length);
                progress
            })
            .collect();
        Ok(Some(TorrentContent {
            piece_size: torrent.piece_size,
            pieces,
            files,
        }))
    }

    async fn set_sequential(
        &self,
        hash: InfoHash,
        enabled: bool,
    ) -> Result<bool, DownloadClientError> {
        let ids = [hash.to_hex()];
        self.rpc(
            "torrent-set",
            json!({ "ids": ids, "sequentialDownload": enabled }),
        )
        .await?;
        // Daemons before 4.1 silently ignore the field; reading it back shows whether it stuck.
        let result = self
            .rpc(
                "torrent-get",
                json!({ "ids": ids, "fields": ["hashString", "sequentialDownload"] }),
            )
            .await?;
        Ok(result
            .get("torrents")
            .and_then(Value::as_array)
            .and_then(|torrents| torrents.first())
            .and_then(|torrent| torrent.get("sequentialDownload"))
            .and_then(Value::as_bool)
            == Some(enabled))
    }
}

/// Rounds a byte rate up to whole kilobytes so a small limit never becomes "zero".
fn kilobytes(bytes_per_second: u64) -> u64 {
    bytes_per_second.div_ceil(SPEED_UNIT).max(1)
}

/// Decodes Transmission's base64 piece bitfield (most significant bit first).
fn decode_bitfield(encoded: &str, piece_count: u64) -> Result<Vec<bool>, DownloadClientError> {
    let bytes = STANDARD
        .decode(encoded.trim())
        .map_err(|_| DownloadClientError::InvalidResponse)?;
    let count = usize::try_from(piece_count).map_err(|_| DownloadClientError::InvalidResponse)?;
    if bytes.len() * 8 < count {
        return Err(DownloadClientError::InvalidResponse);
    }
    Ok((0..count)
        .map(|index| bytes[index / 8] & (0x80 >> (index % 8)) != 0)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitfield_is_most_significant_bit_first() {
        assert_eq!(
            decode_bitfield(&STANDARD.encode([0b1010_0000]), 4).unwrap(),
            [true, false, true, false]
        );
        assert!(decode_bitfield(&STANDARD.encode([0xff]), 9).is_err());
        assert_eq!(kilobytes(1), 1);
        assert_eq!(kilobytes(2_500), 3);
    }

    #[test]
    fn rpc_endpoint_accepts_origin_or_full_rpc_url() {
        let origin = Url::parse("http://nas.local:9091/").unwrap();
        assert_eq!(
            rpc_endpoint(&origin).as_str(),
            "http://nas.local:9091/transmission/rpc"
        );
        let full = Url::parse("http://nas.local:9091/custom/rpc/").unwrap();
        assert_eq!(
            rpc_endpoint(&full).as_str(),
            "http://nas.local:9091/custom/rpc"
        );
    }
}
