//! Imports client packages from a private GitHub (or GitHub Enterprise) release repository.
//!
//! Only the server talks to the repository, so the access token never reaches clients: they keep
//! checking and downloading through `/ClientUpdates/*`. A synchronization reads the newest
//! published release, streams each matching installer into the release directory while hashing
//! it, and records it as a repository import.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::body::Body;
use reqwest::{StatusCode, header};
use serde::Deserialize;
use tjxy_credentials::CredentialCipher;
use tjxy_db::{
    ClientArch, ClientPlatform, ClientReleaseInput, ClientReleaseRepository,
    ClientReleaseRepositoryError, ClientReleaseRepositoryStore, ClientReleaseSyncOutcome,
    ClientVersion, LatestMarking, client_package_extension,
};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::client_releases::{ClientReleaseService, MAX_CLIENT_PACKAGE_BYTES};

/// Credential provider bound into the encrypted token's associated data.
pub(crate) const REPOSITORY_CREDENTIAL_PROVIDER: &str = "client-release-repository";
/// Repository imports kept per platform and architecture; uploads are never pruned.
const KEPT_REPOSITORY_VERSIONS: usize = 3;
const MAX_NOTES_CHARS: usize = 8_000;
const MAX_NOTES_BYTES: usize = 32 * 1024;
const MAX_METADATA_BYTES: usize = 2 * 1024 * 1024;
const MAX_TOKEN_CHARS: usize = 1024;
const API_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;

/// How the server talks to the release repository.
#[derive(Clone, Debug)]
pub struct ClientReleaseSyncOptions {
    /// Minimum time between synchronizations started by client update checks.
    pub check_interval: Duration,
    /// Accepts `http://` repositories. Only tests against a local mock repository need this.
    pub allow_insecure_http: bool,
}

impl Default for ClientReleaseSyncOptions {
    fn default() -> Self {
        Self {
            check_interval: Duration::from_secs(10 * 60),
            allow_insecure_http: false,
        }
    }
}

/// Stable error codes shown to administrators; the console localizes them. They never contain
/// the token or upstream response bodies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SyncError {
    NotConfigured,
    Disabled,
    EncryptionUnavailable,
    Credential,
    InvalidRepository,
    Unauthorized,
    NotFound,
    RateLimited,
    Upstream,
    Network,
    NoRelease,
    InvalidVersion,
    NoPackages,
    SizeMismatch,
    DigestMismatch,
    Storage,
}

impl SyncError {
    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::NotConfigured => "not_configured",
            Self::Disabled => "disabled",
            Self::EncryptionUnavailable => "encryption_unavailable",
            Self::Credential => "credential",
            Self::InvalidRepository => "invalid_repository",
            Self::Unauthorized => "unauthorized",
            Self::NotFound => "not_found",
            Self::RateLimited => "rate_limited",
            Self::Upstream => "upstream",
            Self::Network => "network",
            Self::NoRelease => "no_release",
            Self::InvalidVersion => "invalid_version",
            Self::NoPackages => "no_packages",
            Self::SizeMismatch => "size_mismatch",
            Self::DigestMismatch => "digest_mismatch",
            Self::Storage => "storage",
        }
    }
}

/// A repository URL reduced to its canonical web address and REST API base.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RepositoryLocation {
    canonical: String,
    origin: String,
    api: Url,
}

impl RepositoryLocation {
    /// Accepts `https://github.com/owner/repo` (optionally ending in `.git` or `/`) and the same
    /// form on a GitHub Enterprise host, whose API lives under `/api/v3`.
    pub(crate) fn parse(raw: &str, allow_insecure_http: bool) -> Option<Self> {
        let url = Url::parse(raw.trim()).ok()?;
        let scheme_allowed =
            url.scheme() == "https" || (allow_insecure_http && url.scheme() == "http");
        if !scheme_allowed
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        let host = url.host_str()?.to_ascii_lowercase();
        let segments = url
            .path_segments()?
            .filter(|segment| !segment.is_empty())
            .collect::<Vec<_>>();
        let [owner, repository] = segments.as_slice() else {
            return None;
        };
        let repository = repository.strip_suffix(".git").unwrap_or(repository);
        if !valid_name(owner) || !valid_name(repository) {
            return None;
        }
        let authority = match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.clone(),
        };
        let origin = format!("{}://{authority}", url.scheme());
        let api = if host == "github.com" || host == "www.github.com" {
            format!("https://api.github.com/repos/{owner}/{repository}")
        } else {
            format!("{origin}/api/v3/repos/{owner}/{repository}")
        };
        let origin = if host == "www.github.com" {
            "https://github.com".to_owned()
        } else {
            origin
        };
        Some(Self {
            canonical: format!("{origin}/{owner}/{repository}"),
            origin,
            api: Url::parse(&api).ok()?,
        })
    }

    pub(crate) fn canonical(&self) -> &str {
        &self.canonical
    }

    /// Scheme and authority; a token is only reused for repositories on the same origin.
    pub(crate) fn origin(&self) -> &str {
        &self.origin
    }

    fn endpoint(&self, suffix: &str) -> String {
        format!("{}{suffix}", self.api.as_str().trim_end_matches('/'))
    }
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// Validates a token typed by an administrator.
pub(crate) fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.chars().count() <= MAX_TOKEN_CHARS
        && !token
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
}

#[derive(Deserialize)]
struct ReleaseDto {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<AssetDto>,
}

#[derive(Clone, Deserialize)]
struct AssetDto {
    id: i64,
    name: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Deserialize)]
struct RepositoryDto {
    full_name: String,
    #[serde(default)]
    private: bool,
}

/// One installer chosen from a release for a platform and architecture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PackageMatch {
    pub(crate) platform: ClientPlatform,
    pub(crate) arch: ClientArch,
    pub(crate) file_name: String,
    pub(crate) extension: String,
    asset_id: i64,
    size: u64,
    sha256: Option<String>,
}

/// Classifies a release asset by its file name. Returns the target and a preference rank (lower
/// wins) for platforms that publish several installer formats.
fn classify(name: &str) -> Option<(ClientPlatform, ClientArch, String, u8)> {
    let lower = name.to_ascii_lowercase();
    let (_, extension) = lower.rsplit_once('.')?;
    let (platform, rank) = match extension {
        "exe" => (ClientPlatform::Windows, 0),
        "msi" => (ClientPlatform::Windows, 1),
        "dmg" => (ClientPlatform::Macos, 0),
        // A zip is only a macOS package when its name says so.
        "zip" if lower.contains("mac") || lower.contains("darwin") => (ClientPlatform::Macos, 1),
        "appimage" => (ClientPlatform::Linux, 0),
        "deb" => (ClientPlatform::Linux, 1),
        "rpm" => (ClientPlatform::Linux, 2),
        "apk" => (ClientPlatform::Android, 0),
        "ipa" => (ClientPlatform::Ios, 0),
        _ => return None,
    };
    let extension = client_package_extension(platform, name)?;
    let arch = if lower.contains("universal") {
        ClientArch::Universal
    } else if lower.contains("arm64") || lower.contains("aarch64") {
        ClientArch::Arm64
    } else if lower.contains("x64") || lower.contains("x86_64") || lower.contains("amd64") {
        ClientArch::X64
    } else {
        match platform {
            ClientPlatform::Windows | ClientPlatform::Linux => ClientArch::X64,
            ClientPlatform::Macos | ClientPlatform::Android | ClientPlatform::Ios => {
                ClientArch::Universal
            }
        }
    };
    Some((platform, arch, extension, rank))
}

/// Picks the preferred installer per platform and architecture.
fn select_packages(assets: &[AssetDto]) -> Vec<PackageMatch> {
    let mut chosen = BTreeMap::<(&'static str, &'static str), (u8, PackageMatch)>::new();
    for asset in assets {
        if asset.size == 0 || asset.size > MAX_CLIENT_PACKAGE_BYTES {
            continue;
        }
        let Some((platform, arch, extension, rank)) = classify(&asset.name) else {
            continue;
        };
        let candidate = PackageMatch {
            platform,
            arch,
            file_name: asset.name.clone(),
            extension,
            asset_id: asset.id,
            size: asset.size,
            sha256: asset.digest.as_deref().and_then(sha256_digest),
        };
        let key = (platform.as_str(), arch.as_str());
        match chosen.get(&key) {
            Some((best, _)) if *best <= rank => {}
            _ => {
                chosen.insert(key, (rank, candidate));
            }
        }
    }
    chosen
        .into_values()
        .map(|(_, candidate)| candidate)
        .collect()
}

fn sha256_digest(value: &str) -> Option<String> {
    let hex = value.strip_prefix("sha256:")?.to_ascii_lowercase();
    (hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(hex)
}

fn truncate_notes(notes: &str) -> String {
    let mut result = String::new();
    for character in notes.chars().take(MAX_NOTES_CHARS) {
        if result.len() + character.len_utf8() > MAX_NOTES_BYTES {
            break;
        }
        result.push(character);
    }
    result
}

/// What a connection test found, shown to administrators before saving.
pub(crate) struct ProbeReport {
    pub(crate) full_name: String,
    pub(crate) private: bool,
    pub(crate) latest_version: Option<String>,
    pub(crate) packages: Vec<PackageMatch>,
}

/// Summary of one synchronization pass.
#[derive(Debug, Default)]
pub(crate) struct SyncReport {
    pub(crate) version: Option<String>,
    pub(crate) imported: usize,
}

pub(crate) struct RepositorySync {
    client: reqwest::Client,
    options: ClientReleaseSyncOptions,
    last_started: Mutex<Option<Instant>>,
    running: Arc<tokio::sync::Mutex<()>>,
}

impl RepositorySync {
    pub(crate) fn new(options: ClientReleaseSyncOptions) -> Self {
        let allow_http = options.allow_insecure_http;
        // Redirects carry asset downloads to the storage host. reqwest drops the Authorization
        // header whenever a redirect leaves the original host, so the token stays with GitHub.
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            let secure = attempt.url().scheme() == "https"
                || (allow_http && attempt.url().scheme() == "http");
            if attempt.previous().len() >= MAX_REDIRECTS || !secure {
                attempt.stop()
            } else {
                attempt.follow()
            }
        });
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .redirect(policy)
            .user_agent(concat!("TJXY-server/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|error| {
                tracing::error!(error = %error, "client release HTTP client fell back to defaults");
                reqwest::Client::new()
            });
        Self {
            client,
            options,
            last_started: Mutex::new(None),
            running: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub(crate) const fn allows_insecure_http(&self) -> bool {
        self.options.allow_insecure_http
    }

    pub(crate) fn is_running(&self) -> bool {
        self.running.try_lock().is_err()
    }

    /// Starts a background synchronization unless one is running or, without `force`, one
    /// started within the check interval. Returns whether a pass was started.
    pub(crate) fn trigger(&self, service: &Arc<ClientReleaseService>, force: bool) -> bool {
        {
            let mut last = self
                .last_started
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !force && last.is_some_and(|started| started.elapsed() < self.options.check_interval)
            {
                return false;
            }
            let Ok(guard) = Arc::clone(&self.running).try_lock_owned() else {
                return false;
            };
            *last = Some(Instant::now());
            let service = Arc::clone(service);
            tokio::spawn(async move {
                let _guard = guard;
                let _ = service.sync().run_and_record(&service).await;
            });
        }
        true
    }

    /// Runs one synchronization in the caller's task, waiting for any running pass first.
    pub(crate) async fn run_now(
        &self,
        service: &ClientReleaseService,
    ) -> Result<SyncReport, SyncError> {
        let _guard = self.running.lock().await;
        *self
            .last_started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
        self.run_and_record(service).await
    }

    async fn run_and_record(
        &self,
        service: &ClientReleaseService,
    ) -> Result<SyncReport, SyncError> {
        let store = ClientReleaseRepositoryStore::new(service.database());
        let config = match store.get().await {
            Ok(Some(config)) => config,
            Ok(None) => return Err(SyncError::NotConfigured),
            Err(error) => {
                tracing::error!(error = %error, "client release repository settings could not be read");
                return Err(SyncError::Storage);
            }
        };
        if !config.enabled() {
            return Err(SyncError::Disabled);
        }
        let result = self.synchronize(service, &config).await;
        let outcome = match &result {
            Ok(report) => {
                if report.imported > 0 {
                    tracing::info!(
                        version = report.version.as_deref().unwrap_or_default(),
                        imported = report.imported,
                        "client releases imported from the repository"
                    );
                }
                ClientReleaseSyncOutcome::Succeeded {
                    version: report.version.clone(),
                }
            }
            Err(error) => {
                tracing::warn!(
                    error = error.code(),
                    "client release repository sync failed"
                );
                ClientReleaseSyncOutcome::Failed {
                    error: error.code().to_owned(),
                }
            }
        };
        if let Err(error) = store
            .record_outcome(config.repository_url(), &outcome)
            .await
        {
            tracing::error!(error = %error, "client release sync outcome could not be recorded");
        }
        result
    }

    async fn synchronize(
        &self,
        service: &ClientReleaseService,
        config: &tjxy_db::ClientReleaseRepositoryConfig,
    ) -> Result<SyncReport, SyncError> {
        let location =
            RepositoryLocation::parse(config.repository_url(), self.options.allow_insecure_http)
                .ok_or(SyncError::InvalidRepository)?;
        let token = open_token(service.cipher(), config)?;
        let release = self.latest_release(&location, &token).await?;
        let version = ClientVersion::parse(&release.tag_name).ok_or(SyncError::InvalidVersion)?;
        let packages = select_packages(&release.assets);
        if packages.is_empty() {
            return Err(SyncError::NoPackages);
        }
        let repository = ClientReleaseRepository::new(service.database());
        let existing = repository
            .list()
            .await
            .map_err(|error| storage_error(&error))?;
        let notes = truncate_notes(release.body.as_deref().unwrap_or_default());
        let mut report = SyncReport {
            version: Some(version.as_str().to_owned()),
            imported: 0,
        };
        for package in packages {
            let present = existing.iter().any(|record| {
                record.platform() == package.platform
                    && record.arch() == package.arch
                    && record.version() == &version
            });
            if present {
                continue;
            }
            if self
                .import(service, &location, &token, &package, &version, &notes)
                .await?
            {
                report.imported += 1;
            }
            prune(service, package.platform, package.arch).await;
        }
        Ok(report)
    }

    /// Downloads and records one package. Returns `false` when another writer recorded the same
    /// version first.
    async fn import(
        &self,
        service: &ClientReleaseService,
        location: &RepositoryLocation,
        token: &str,
        package: &PackageMatch,
        version: &ClientVersion,
        notes: &str,
    ) -> Result<bool, SyncError> {
        let response = self
            .client
            .get(location.endpoint(&format!("/releases/assets/{}", package.asset_id)))
            .bearer_auth(token)
            .header(header::ACCEPT, "application/octet-stream")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await
            .map_err(|_| SyncError::Network)?;
        check_status(response.status())?;
        if response
            .content_length()
            .is_some_and(|length| length != package.size)
        {
            return Err(SyncError::SizeMismatch);
        }
        let id = Uuid::new_v4();
        let stored_name = format!("{id}.{}", package.extension);
        let path = service.directory().join(&stored_name);
        let body = Body::from_stream(response.bytes_stream());
        let (size, sha256) =
            crate::client_releases::receive_package(service.directory(), &path, body)
                .await
                .map_err(|status| {
                    if status == axum::http::StatusCode::INTERNAL_SERVER_ERROR {
                        SyncError::Storage
                    } else {
                        SyncError::Network
                    }
                })?;
        let verified = if size == package.size {
            match &package.sha256 {
                Some(expected) if *expected != sha256 => Err(SyncError::DigestMismatch),
                _ => Ok(()),
            }
        } else {
            Err(SyncError::SizeMismatch)
        };
        if let Err(error) = verified {
            crate::client_releases::remove_package(&path).await;
            return Err(error);
        }
        let input = ClientReleaseInput::new(
            id,
            package.platform,
            package.arch,
            version.clone(),
            package.file_name.clone(),
            stored_name,
            size,
            sha256,
        )
        .with_notes(notes)
        .with_latest(LatestMarking::IfNewer)
        .from_repository(package.asset_id);
        match ClientReleaseRepository::new(service.database())
            .create(&input)
            .await
        {
            Ok(_) => Ok(true),
            Err(ClientReleaseRepositoryError::VersionConflict) => {
                crate::client_releases::remove_package(&path).await;
                Ok(false)
            }
            Err(error) => {
                crate::client_releases::remove_package(&path).await;
                Err(storage_error(&error))
            }
        }
    }

    async fn latest_release(
        &self,
        location: &RepositoryLocation,
        token: &str,
    ) -> Result<ReleaseDto, SyncError> {
        let release: ReleaseDto = self
            .get_json(location, "/releases/latest", token)
            .await
            .map_err(|error| match error {
                SyncError::NotFound => SyncError::NoRelease,
                other => other,
            })?;
        // `releases/latest` already excludes both, but never import them if a server disagrees.
        if release.draft || release.prerelease {
            return Err(SyncError::NoRelease);
        }
        Ok(release)
    }

    /// Checks that the repository is reachable with `token` and lists what a sync would import.
    pub(crate) async fn probe(
        &self,
        location: &RepositoryLocation,
        token: &str,
    ) -> Result<ProbeReport, SyncError> {
        let repository: RepositoryDto = self.get_json(location, "", token).await?;
        let (latest_version, packages) = match self.latest_release(location, token).await {
            Ok(release) => (
                Some(
                    ClientVersion::parse(&release.tag_name)
                        .map_or(release.tag_name.clone(), |version| {
                            version.as_str().to_owned()
                        }),
                ),
                select_packages(&release.assets),
            ),
            Err(SyncError::NoRelease) => (None, Vec::new()),
            Err(error) => return Err(error),
        };
        Ok(ProbeReport {
            full_name: repository.full_name,
            private: repository.private,
            latest_version,
            packages,
        })
    }

    async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        location: &RepositoryLocation,
        suffix: &str,
        token: &str,
    ) -> Result<T, SyncError> {
        let mut response = self
            .client
            .get(location.endpoint(suffix))
            .bearer_auth(token)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .timeout(API_TIMEOUT)
            .send()
            .await
            .map_err(|_| SyncError::Network)?;
        check_status(response.status())?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| SyncError::Network)? {
            if body.len() + chunk.len() > MAX_METADATA_BYTES {
                return Err(SyncError::Upstream);
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| SyncError::Upstream)
    }
}

fn check_status(status: StatusCode) -> Result<(), SyncError> {
    match status {
        status if status.is_success() => Ok(()),
        StatusCode::UNAUTHORIZED => Err(SyncError::Unauthorized),
        // GitHub answers 403 both for missing permissions and for exhausted rate limits.
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => Err(SyncError::RateLimited),
        StatusCode::NOT_FOUND => Err(SyncError::NotFound),
        _ => Err(SyncError::Upstream),
    }
}

fn open_token(
    cipher: Option<&CredentialCipher>,
    config: &tjxy_db::ClientReleaseRepositoryConfig,
) -> Result<Zeroizing<String>, SyncError> {
    let cipher = cipher.ok_or(SyncError::EncryptionUnavailable)?;
    let plaintext = cipher
        .open(
            config.credential_id(),
            REPOSITORY_CREDENTIAL_PROVIDER,
            config.envelope(),
        )
        .map_err(|_| SyncError::Credential)?;
    String::from_utf8(plaintext.to_vec())
        .map(Zeroizing::new)
        .map_err(|_| SyncError::Credential)
}

/// Opens the stored token for a connection test of the saved settings.
pub(crate) fn stored_token(
    cipher: Option<&CredentialCipher>,
    config: &tjxy_db::ClientReleaseRepositoryConfig,
) -> Result<Zeroizing<String>, SyncError> {
    open_token(cipher, config)
}

async fn prune(service: &ClientReleaseService, platform: ClientPlatform, arch: ClientArch) {
    match ClientReleaseRepository::new(service.database())
        .prune_repository_imports(platform, arch, KEPT_REPOSITORY_VERSIONS)
        .await
    {
        Ok(removed) => {
            for record in removed {
                crate::client_releases::remove_package(
                    &service.directory().join(record.stored_name()),
                )
                .await;
            }
        }
        Err(error) => {
            tracing::warn!(error = %error, "old repository client releases could not be pruned");
        }
    }
}

fn storage_error(error: &ClientReleaseRepositoryError) -> SyncError {
    tracing::error!(error = %error, "client release import could not be recorded");
    SyncError::Storage
}

/// Periodically synchronizes so new releases arrive even when no client is checking.
pub(crate) fn spawn_scheduler(service: Arc<ClientReleaseService>, period: Duration) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let mut interval = tokio::time::interval(period);
        loop {
            interval.tick().await;
            service.sync().trigger(&service, false);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(id: i64, name: &str) -> AssetDto {
        AssetDto {
            id,
            name: name.to_owned(),
            size: 10,
            digest: None,
        }
    }

    #[test]
    fn repository_urls_map_to_their_api() {
        let github =
            RepositoryLocation::parse("https://github.com/acme/TJXY_app.git/", false).unwrap();
        assert_eq!(github.canonical(), "https://github.com/acme/TJXY_app");
        assert_eq!(
            github.endpoint("/releases/latest"),
            "https://api.github.com/repos/acme/TJXY_app/releases/latest"
        );
        let enterprise =
            RepositoryLocation::parse("https://git.example.com:8443/team/app", false).unwrap();
        assert_eq!(
            enterprise.endpoint(""),
            "https://git.example.com:8443/api/v3/repos/team/app"
        );
        assert_eq!(enterprise.origin(), "https://git.example.com:8443");
        for invalid in [
            "http://github.com/acme/app",
            "https://github.com/acme",
            "https://github.com/acme/app/releases",
            "https://user:pass@github.com/acme/app",
            "https://github.com/acme/app?x=1",
            "https://github.com/acme/..",
            "ftp://github.com/acme/app",
        ] {
            assert!(
                RepositoryLocation::parse(invalid, false).is_none(),
                "{invalid}"
            );
        }
        assert!(RepositoryLocation::parse("http://127.0.0.1:9/acme/app", true).is_some());
    }

    #[test]
    fn release_assets_map_to_preferred_packages() {
        let assets = [
            asset(1, "TJXY-1.2.0-setup-x64.msi"),
            asset(2, "TJXY-1.2.0-setup-x64.exe"),
            asset(3, "TJXY-1.2.0-setup-x64.exe.blockmap"),
            asset(4, "TJXY-1.2.0-arm64.dmg"),
            asset(5, "TJXY-1.2.0.AppImage"),
            asset(6, "tjxy-desktop_1.2.0_amd64.deb"),
            asset(7, "TJXY-1.2.0.apk"),
            asset(8, "source.zip"),
            asset(9, "TJXY 1.2.0 (beta).exe"),
            asset(10, "TJXY-1.2.0.ipa"),
        ];
        let selected = select_packages(&assets)
            .into_iter()
            .map(|package| {
                (
                    package.platform.as_str(),
                    package.arch.as_str(),
                    package.asset_id,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            selected,
            [
                ("android", "universal", 7),
                ("ios", "universal", 10),
                ("linux", "x64", 5),
                ("macos", "arm64", 4),
                ("windows", "x64", 2),
            ]
        );
    }

    #[test]
    fn digests_and_notes_are_normalized() {
        assert_eq!(
            sha256_digest(&format!("sha256:{}", "A".repeat(64))),
            Some("a".repeat(64))
        );
        assert_eq!(sha256_digest("sha1:abc"), None);
        assert_eq!(truncate_notes(&"字".repeat(20_000)).chars().count(), 8_000);
        assert!(valid_token("github_pat_123"));
        assert!(!valid_token("has space"));
        assert!(!valid_token(""));
    }
}
