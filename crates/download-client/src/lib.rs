//! Remote control of `BitTorrent` download clients (Transmission and qBittorrent).
//!
//! TJXY only instructs a client where to save a torrent and observes its progress. Files are
//! written by the download client; nothing in this crate touches the media filesystem.

mod http;
mod qbittorrent;
mod torrent;
mod transmission;

use std::{fmt, sync::Arc};

use async_trait::async_trait;
use thiserror::Error;
use url::Url;
use zeroize::Zeroizing;

pub use torrent::{
    IdentifiedTorrent, InfoHash, MAX_MAGNET_URI_BYTES, MAX_TORRENT_FILE_BYTES, TorrentSource,
};

const MAX_BASE_URL_CHARS: usize = 2048;
const MAX_USERNAME_CHARS: usize = 256;
const MAX_PASSWORD_BYTES: usize = 1024;
/// Longest save path accepted by [`DownloadClient::add`].
pub const MAX_SAVE_PATH_CHARS: usize = 1024;

/// Supported download client protocols.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DownloadClientKind {
    Transmission,
    QBittorrent,
}

impl DownloadClientKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Transmission => "Transmission",
            Self::QBittorrent => "QBittorrent",
        }
    }

    /// Parses the persisted and API spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Transmission" => Some(Self::Transmission),
            "QBittorrent" => Some(Self::QBittorrent),
            _ => None,
        }
    }
}

/// Connection settings for one download client.
#[derive(Clone)]
pub struct DownloadClientConfig {
    kind: DownloadClientKind,
    base_url: Url,
    username: String,
    password: Zeroizing<String>,
}

impl DownloadClientConfig {
    /// Validates connection settings.
    ///
    /// # Errors
    ///
    /// Returns [`DownloadClientError::InvalidBaseUrl`] for an unusable URL and
    /// [`DownloadClientError::InvalidCredential`] for over-long or control-character credentials.
    pub fn new(
        kind: DownloadClientKind,
        base_url: &str,
        username: &str,
        password: Zeroizing<String>,
    ) -> Result<Self, DownloadClientError> {
        let base_url = normalize_base_url(base_url)?;
        validate_credentials(username, &password)?;
        Ok(Self {
            kind,
            base_url,
            username: username.to_owned(),
            password,
        })
    }

    #[must_use]
    pub const fn kind(&self) -> DownloadClientKind {
        self.kind
    }

    #[must_use]
    pub const fn base_url(&self) -> &Url {
        &self.base_url
    }

    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }

    /// Password for client implementations; never log it.
    #[must_use]
    pub fn password(&self) -> &str {
        self.password.as_str()
    }
}

impl fmt::Debug for DownloadClientConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DownloadClientConfig")
            .field("kind", &self.kind)
            .field("base_url", &self.base_url.as_str())
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// Normalizes a client base URL to an absolute `http(s)` URL ending in `/`.
///
/// Download clients normally run on the administrator's own network, so plain `http` and
/// private hosts are accepted (only administrators can configure them). Credentials, queries,
/// and fragments are rejected so a secret can never travel in a URL.
///
/// # Errors
///
/// Returns [`DownloadClientError::InvalidBaseUrl`] for anything else.
pub fn normalize_base_url(value: &str) -> Result<Url, DownloadClientError> {
    let value = value.trim();
    if value.is_empty()
        || value.chars().count() > MAX_BASE_URL_CHARS
        || value.chars().any(char::is_control)
    {
        return Err(DownloadClientError::InvalidBaseUrl);
    }
    let mut url = Url::parse(value).map_err(|_| DownloadClientError::InvalidBaseUrl)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(DownloadClientError::InvalidBaseUrl);
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

/// Returns true when two base URLs share scheme, host, and port.
#[must_use]
pub fn same_origin(left: &Url, right: &Url) -> bool {
    left.origin() == right.origin()
}

fn validate_credentials(username: &str, password: &str) -> Result<(), DownloadClientError> {
    if username.chars().count() > MAX_USERNAME_CHARS
        || username.chars().any(char::is_control)
        || password.len() > MAX_PASSWORD_BYTES
        || password.chars().any(char::is_control)
    {
        return Err(DownloadClientError::InvalidCredential);
    }
    Ok(())
}

/// Result of handing a torrent to a client.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddOutcome {
    /// The client accepted a new torrent.
    Added,
    /// The client already had this torrent; nothing was changed.
    AlreadyPresent,
}

/// Point-in-time progress for one torrent as reported by its client.
#[derive(Clone, Debug, PartialEq)]
pub struct TorrentStatus {
    pub info_hash: InfoHash,
    pub name: String,
    /// Fraction of wanted data present, in `0.0..=1.0`.
    pub progress: f64,
    pub download_rate: u64,
    pub total_size: u64,
    /// Directory the client saves into, in the client's own path namespace.
    pub save_path: String,
    /// True once all wanted data is present and verified, independent of seeding state.
    pub complete: bool,
    /// True when the client reports a local error such as missing files or a full disk.
    pub errored: bool,
    /// Client-specific state label, for display only.
    pub client_state: String,
    pub upload_rate: u64,
    /// Bytes downloaded over the torrent's lifetime in this client.
    pub downloaded_total: u64,
    /// Bytes uploaded over the torrent's lifetime in this client.
    pub uploaded_total: u64,
    /// True when the torrent is stopped (paused) in the client.
    pub paused: bool,
}

/// Per-torrent speed limits in bytes per second; `None` means unlimited.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TransferLimits {
    pub download: Option<u64>,
    pub upload: Option<u64>,
}

/// Download progress of one file inside a torrent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TorrentFileProgress {
    /// Path relative to the torrent's save folder, `/`-separated.
    pub path: String,
    pub size: u64,
    /// Bytes of this file already downloaded (not necessarily contiguous).
    pub completed: u64,
    /// Byte offset of the file in the torrent's piece space, when the client reports all files.
    pub offset: Option<u64>,
    /// First piece overlapping this file.
    pub first_piece: u64,
}

/// File list and piece completion of a torrent whose metadata is known.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TorrentContent {
    pub piece_size: u64,
    /// Whether each piece is downloaded and verified.
    pub pieces: Vec<bool>,
    pub files: Vec<TorrentFileProgress>,
}

impl TorrentContent {
    /// Bytes from the start of `file` that are certainly downloaded and contiguous.
    ///
    /// When the exact file offset is unknown only whole pieces after the first one are counted,
    /// so the result never claims bytes that are not on disk yet.
    #[must_use]
    pub fn readable_prefix(&self, file: &TorrentFileProgress) -> u64 {
        if file.completed >= file.size {
            return file.size;
        }
        if self.piece_size == 0 {
            return 0;
        }
        let first = file.first_piece;
        let start = usize::try_from(first).unwrap_or(usize::MAX);
        let missing = self
            .pieces
            .iter()
            .enumerate()
            .skip(start)
            .find(|(_, done)| !**done)
            .map(|(index, _)| u64::try_from(index).unwrap_or(u64::MAX));
        let Some(missing) = missing else {
            return file.size;
        };
        let readable = match file.offset {
            Some(offset) => missing
                .saturating_mul(self.piece_size)
                .saturating_sub(offset),
            None => missing
                .saturating_sub(first)
                .saturating_sub(1)
                .saturating_mul(self.piece_size),
        };
        readable.min(file.size)
    }
}

/// Operations TJXY needs from a download client.
#[async_trait]
pub trait DownloadClient: Send + Sync {
    /// Verifies that the client is reachable and the credentials are accepted.
    async fn test(&self) -> Result<(), DownloadClientError>;

    /// Adds a torrent that saves into `save_path` (a path in the client's namespace).
    async fn add(
        &self,
        torrent: &IdentifiedTorrent,
        save_path: &str,
    ) -> Result<AddOutcome, DownloadClientError>;

    /// Reads the status of the requested torrents. Unknown hashes are omitted.
    async fn statuses(
        &self,
        hashes: &[InfoHash],
    ) -> Result<Vec<TorrentStatus>, DownloadClientError>;

    /// Removes a torrent from the client, deleting its downloaded data only when `delete_data`
    /// is set. Removing an unknown torrent succeeds.
    async fn remove(&self, hash: InfoHash, delete_data: bool) -> Result<(), DownloadClientError>;

    /// Stops (`paused`) or starts a torrent.
    async fn set_paused(&self, _hash: InfoHash, _paused: bool) -> Result<(), DownloadClientError> {
        Err(DownloadClientError::Unsupported)
    }

    /// Sets this torrent's own speed limits, leaving the client's global limits alone.
    async fn set_limits(
        &self,
        _hash: InfoHash,
        _limits: TransferLimits,
    ) -> Result<(), DownloadClientError> {
        Err(DownloadClientError::Unsupported)
    }

    /// Reads file progress and piece completion. Returns `None` for an unknown torrent or one
    /// whose metadata is still being fetched.
    async fn content(
        &self,
        _hash: InfoHash,
    ) -> Result<Option<TorrentContent>, DownloadClientError> {
        Err(DownloadClientError::Unsupported)
    }

    /// Turns sequential (in-order) downloading on or off. Returns `false` when this client
    /// version cannot download sequentially.
    async fn set_sequential(
        &self,
        _hash: InfoHash,
        _enabled: bool,
    ) -> Result<bool, DownloadClientError> {
        Ok(false)
    }
}

/// Builds clients; replaced by fakes in tests.
pub trait DownloadClientFactory: Send + Sync {
    /// Builds a client for one configuration.
    ///
    /// # Errors
    ///
    /// Returns an error when the HTTP client cannot be constructed.
    fn create(
        &self,
        config: DownloadClientConfig,
    ) -> Result<Arc<dyn DownloadClient>, DownloadClientError>;
}

/// Production factory speaking HTTP to real clients.
#[derive(Clone, Copy, Debug, Default)]
pub struct HttpDownloadClientFactory;

impl DownloadClientFactory for HttpDownloadClientFactory {
    fn create(
        &self,
        config: DownloadClientConfig,
    ) -> Result<Arc<dyn DownloadClient>, DownloadClientError> {
        let http = http::build_client()?;
        Ok(match config.kind {
            DownloadClientKind::Transmission => {
                Arc::new(transmission::TransmissionClient::new(http, config))
            }
            DownloadClientKind::QBittorrent => {
                Arc::new(qbittorrent::QBittorrentClient::new(http, config))
            }
        })
    }
}

/// Failures are deliberately coarse: messages never include URLs, bodies, or credentials.
#[derive(Debug, Error)]
pub enum DownloadClientError {
    #[error("download client URL is invalid")]
    InvalidBaseUrl,
    #[error("download client credential is invalid")]
    InvalidCredential,
    #[error("torrent is invalid or unsupported")]
    InvalidTorrent,
    #[error("save path is invalid")]
    InvalidSavePath,
    #[error("download client is unreachable")]
    Unreachable,
    #[error("download client rejected the credentials")]
    AuthenticationFailed,
    #[error("download client rejected the torrent")]
    Rejected,
    #[error("download client returned an invalid response")]
    InvalidResponse,
    #[error("download client HTTP setup failed")]
    Setup,
    #[error("download client does not support this operation")]
    Unsupported,
}

fn validate_save_path(save_path: &str) -> Result<(), DownloadClientError> {
    if save_path.trim().is_empty()
        || save_path.chars().count() > MAX_SAVE_PATH_CHARS
        || save_path.chars().any(char::is_control)
    {
        return Err(DownloadClientError::InvalidSavePath);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_allows_private_http_and_rejects_secrets_in_the_url() {
        assert_eq!(
            normalize_base_url("http://192.168.1.10:8080")
                .unwrap()
                .as_str(),
            "http://192.168.1.10:8080/"
        );
        assert_eq!(
            normalize_base_url("http://nas.local:9091/transmission/rpc")
                .unwrap()
                .as_str(),
            "http://nas.local:9091/transmission/rpc/"
        );
        for invalid in [
            "",
            "ftp://nas.local",
            "http://user:pass@nas.local",
            "http://nas.local/?token=1",
            "http://nas.local/#x",
            "nas.local:8080",
        ] {
            assert!(normalize_base_url(invalid).is_err(), "{invalid}");
        }
    }

    fn content(pieces: &[bool], files: Vec<TorrentFileProgress>) -> TorrentContent {
        TorrentContent {
            piece_size: 100,
            pieces: pieces.to_vec(),
            files,
        }
    }

    fn file(
        size: u64,
        completed: u64,
        offset: Option<u64>,
        first_piece: u64,
    ) -> TorrentFileProgress {
        TorrentFileProgress {
            path: "a.mkv".into(),
            size,
            completed,
            offset,
            first_piece,
        }
    }

    #[test]
    fn readable_prefix_stops_at_first_missing_piece() {
        // File occupies bytes 150..550: pieces 1..=5. Pieces 1, 2, 3 are done, 4 is not.
        let pieces = [false, true, true, true, false, true];
        let exact = file(400, 300, Some(150), 1);
        assert_eq!(content(&pieces, vec![]).readable_prefix(&exact), 250);
        // Without an exact offset only pieces after the first are trusted: (4 - 1 - 1) * 100.
        let unknown = file(400, 300, None, 1);
        assert_eq!(content(&pieces, vec![]).readable_prefix(&unknown), 200);
        // A missing first piece means nothing is readable.
        let pieces = [true, false, true];
        assert_eq!(
            content(&pieces, vec![]).readable_prefix(&file(200, 100, Some(100), 1)),
            0
        );
        // All pieces present, or the file itself complete, means the whole file.
        assert_eq!(
            content(&[true, true], vec![]).readable_prefix(&file(150, 0, Some(20), 0)),
            150
        );
        assert_eq!(
            content(&[false], vec![]).readable_prefix(&file(80, 80, None, 0)),
            80
        );
    }

    #[test]
    fn config_debug_redacts_password() {
        let config = DownloadClientConfig::new(
            DownloadClientKind::QBittorrent,
            "http://nas.local:8080",
            "admin",
            Zeroizing::new("hunter2".into()),
        )
        .unwrap();
        assert!(!format!("{config:?}").contains("hunter2"));
    }
}
