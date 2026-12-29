use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use chrono::Duration;
use http_body_util::BodyExt;
use sea_orm::DatabaseConnection;
use sea_orm_migration::MigratorTrait;
use serde_json::{Value, json};
use tempfile::TempDir;
use tjxy_application::{AuthService, SystemClock};
use tjxy_credentials::{CredentialCipher, CredentialKey};
use tjxy_db::{FilesystemRootDraft, LibraryPolicyUpdate, LibraryRepository};
use tjxy_download_client::{
    AddOutcome, DownloadClient, DownloadClientConfig, DownloadClientError, DownloadClientFactory,
    IdentifiedTorrent, InfoHash, TorrentContent, TorrentStatus, TransferLimits,
};
use tjxy_server::{AppState, ServerIdentity, build_router};
use tjxy_test_support::test_database;
use tower::ServiceExt;
use uuid::Uuid;

const HASH: &str = "c12fe1c06bba254a9dc9f519b335aa7c1367a88a";
const MAGNET: &str = "magnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a&dn=Some%20Show";

#[derive(Default)]
struct FakeClients {
    adds: usize,
    torrents: HashMap<String, (String, f64)>,
    removed: Vec<(String, bool)>,
    paused: HashMap<String, bool>,
    limits: HashMap<String, TransferLimits>,
    sequential: Vec<String>,
    /// Lifetime (downloaded, uploaded) totals reported per torrent.
    totals: HashMap<String, (u64, u64)>,
    content: HashMap<String, TorrentContent>,
}

struct FakeFactory(Arc<Mutex<FakeClients>>);

struct FakeClient(Arc<Mutex<FakeClients>>);

impl DownloadClientFactory for FakeFactory {
    fn create(
        &self,
        _config: DownloadClientConfig,
    ) -> Result<Arc<dyn DownloadClient>, DownloadClientError> {
        Ok(Arc::new(FakeClient(Arc::clone(&self.0))))
    }
}

#[async_trait]
impl DownloadClient for FakeClient {
    async fn test(&self) -> Result<(), DownloadClientError> {
        Ok(())
    }

    async fn add(
        &self,
        torrent: &IdentifiedTorrent,
        save_path: &str,
    ) -> Result<AddOutcome, DownloadClientError> {
        let mut state = self.0.lock().unwrap();
        state.adds += 1;
        let hash = torrent.info_hash().to_hex();
        if state.torrents.contains_key(&hash) {
            return Ok(AddOutcome::AlreadyPresent);
        }
        state.torrents.insert(hash, (save_path.to_owned(), 0.25));
        Ok(AddOutcome::Added)
    }

    async fn statuses(
        &self,
        hashes: &[InfoHash],
    ) -> Result<Vec<TorrentStatus>, DownloadClientError> {
        let state = self.0.lock().unwrap();
        Ok(hashes
            .iter()
            .filter_map(|hash| {
                state
                    .torrents
                    .get(&hash.to_hex())
                    .map(|(save_path, progress)| TorrentStatus {
                        info_hash: *hash,
                        name: "Some Show S01".into(),
                        progress: *progress,
                        download_rate: 4096,
                        total_size: 8192,
                        save_path: save_path.clone(),
                        complete: *progress >= 1.0,
                        errored: false,
                        client_state: "downloading".into(),
                        upload_rate: 512,
                        downloaded_total: state.totals.get(&hash.to_hex()).map_or(0, |t| t.0),
                        uploaded_total: state.totals.get(&hash.to_hex()).map_or(0, |t| t.1),
                        paused: state.paused.get(&hash.to_hex()).copied().unwrap_or(false),
                    })
            })
            .collect())
    }

    async fn remove(&self, hash: InfoHash, delete_data: bool) -> Result<(), DownloadClientError> {
        let mut state = self.0.lock().unwrap();
        state.torrents.remove(&hash.to_hex());
        state.removed.push((hash.to_hex(), delete_data));
        Ok(())
    }

    async fn set_paused(&self, hash: InfoHash, paused: bool) -> Result<(), DownloadClientError> {
        self.0.lock().unwrap().paused.insert(hash.to_hex(), paused);
        Ok(())
    }

    async fn set_limits(
        &self,
        hash: InfoHash,
        limits: TransferLimits,
    ) -> Result<(), DownloadClientError> {
        self.0.lock().unwrap().limits.insert(hash.to_hex(), limits);
        Ok(())
    }

    async fn content(&self, hash: InfoHash) -> Result<Option<TorrentContent>, DownloadClientError> {
        Ok(self.0.lock().unwrap().content.get(&hash.to_hex()).cloned())
    }

    async fn set_sequential(
        &self,
        hash: InfoHash,
        _enabled: bool,
    ) -> Result<bool, DownloadClientError> {
        self.0.lock().unwrap().sequential.push(hash.to_hex());
        Ok(true)
    }
}

fn cipher() -> Arc<CredentialCipher> {
    Arc::new(CredentialCipher::new(CredentialKey::new(1, [7_u8; 32]).unwrap(), Vec::new()).unwrap())
}

async fn database() -> DatabaseConnection {
    let database = test_database().await.unwrap();
    tjxy_db::Migrator::up(&database, None).await.unwrap();
    database
}

async fn setup(
    database: &DatabaseConnection,
    fake: Arc<Mutex<FakeClients>>,
    cipher: Option<Arc<CredentialCipher>>,
) -> AppState {
    let auth = Arc::new(
        AuthService::new(database.clone(), SystemClock, Some(Duration::days(30)), 2)
            .await
            .unwrap(),
    );
    for (name, admin) in [("Admin", true), ("Viewer", false), ("Stranger", false)] {
        auth.create_user(name, "correct horse", admin)
            .await
            .unwrap();
    }
    AppState::new(ServerIdentity::new(Uuid::new_v4(), "TJXY", "Linux"))
        .with_auth(auth)
        .with_downloads(database.clone(), cipher, Arc::new(FakeFactory(fake)))
}

async fn login(router: &axum::Router, username: &str) -> String {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/Users/AuthenticateByName")
                .header(
                    header::AUTHORIZATION,
                    r#"MediaBrowser Client="Browser", Device="QA", DeviceId="qa-1", Version="1""#,
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"Username": username, "Pw": "correct horse"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&body).unwrap();
    value["AccessToken"].as_str().unwrap().to_owned()
}

async fn send(
    router: &axum::Router,
    method: Method,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    if !token.is_empty() {
        builder = builder.header(
            header::AUTHORIZATION,
            format!(r#"MediaBrowser Token="{token}""#),
        );
    }
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value, text)
}

async fn user_id(router: &axum::Router, token: &str) -> String {
    let (status, me, _) = send(router, Method::GET, "/Users/Me", token, None).await;
    assert_eq!(status, StatusCode::OK);
    me["Id"].as_str().unwrap().to_owned()
}

async fn create_client(router: &axum::Router, admin: &str) -> Value {
    let (status, client, text) = send(
        router,
        Method::POST,
        "/Admin/Downloads/Clients",
        admin,
        Some(json!({
            "Name": "NAS", "Kind": "Transmission", "BaseUrl": "http://nas.local:9091",
            "Enabled": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    client
}

#[tokio::test]
async fn bt_space_requires_access_and_configuration() {
    let database = database().await;
    let router = build_router(setup(&database, Arc::default(), Some(cipher())).await);
    let (status, _, _) = send(&router, Method::GET, "/Bt/Status", "", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let viewer = login(&router, "Viewer").await;
    let (status, body, _) = send(&router, Method::GET, "/Bt/Status", &viewer, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["Enabled"], false);
    let (status, body, _) = send(&router, Method::GET, "/Bt/Torrents", &viewer, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["Code"], "AccessDenied");
    for uri in ["/Admin/Bt/Settings", "/Admin/Bt/Torrents"] {
        let (status, _, _) = send(&router, Method::GET, uri, &viewer, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }

    let admin = login(&router, "Admin").await;
    let (_, body, _) = send(&router, Method::GET, "/Bt/Status", &admin, None).await;
    assert_eq!(body["Enabled"], true);
    assert_eq!(body["Configured"], false);
    let (status, body, _) = send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &admin,
        Some(json!({ "MagnetUri": MAGNET })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["Code"], "NotConfigured");
}

#[tokio::test]
async fn bt_folder_must_exist_and_stay_outside_library_folders() {
    let database = database().await;
    let media = TempDir::new().unwrap();
    std::fs::create_dir(media.path().join("bt")).unwrap();
    let policy = LibraryPolicyUpdate::new(
        "Lazy",
        "title_layer",
        "basic",
        "on_browse",
        "on_playback",
        true,
    )
    .unwrap();
    LibraryRepository::new(&database)
        .create_with_filesystem_root(
            "Movies",
            "movies",
            &policy,
            &FilesystemRootDraft::new(
                media.path().to_str().unwrap(),
                "root-object/root-object",
                "Media",
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let router = build_router(setup(&database, Arc::default(), Some(cipher())).await);
    let admin = login(&router, "Admin").await;
    let client = create_client(&router, &admin).await;

    for (root, code) in [
        (media.path().join("bt"), "RootOverlapsLibrary"),
        (media.path().join("missing"), "InvalidRoot"),
    ] {
        let (status, body, _) = send(
            &router,
            Method::PUT,
            "/Admin/Bt/Settings",
            &admin,
            Some(json!({ "ClientId": client["Id"], "RootPath": root.to_str().unwrap() })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["Code"], code);
    }
    let (status, body, _) = send(
        &router,
        Method::PUT,
        "/Admin/Bt/Settings",
        &admin,
        Some(json!({ "ClientId": client["Id"], "RootPath": "relative/path" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["Code"], "InvalidRoot");

    let outside = TempDir::new().unwrap();
    let (status, mapped, text) = send(
        &router,
        Method::POST,
        "/Admin/Downloads/Clients",
        &admin,
        Some(json!({
            "Name": "Docker", "Kind": "QBittorrent", "BaseUrl": "http://nas.local:8080",
            "ClientPathPrefix": "/downloads", "ServerPathPrefix": "/srv/not-the-bt-folder",
            "Enabled": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let (status, body, _) = send(
        &router,
        Method::PUT,
        "/Admin/Bt/Settings",
        &admin,
        Some(json!({ "ClientId": mapped["Id"], "RootPath": outside.path().to_str().unwrap() })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["Code"], "RootOutsideMapping");
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One end-to-end flow from setup to the last owner leaving.
async fn shared_torrent_is_stored_once_and_playable_only_by_its_owners() {
    let database = database().await;
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let app_state = setup(&database, Arc::clone(&fake), Some(cipher())).await;
    let router = build_router(app_state.clone());
    let admin = login(&router, "Admin").await;
    let viewer = login(&router, "Viewer").await;
    let stranger = login(&router, "Stranger").await;

    let bt = TempDir::new().unwrap();
    let root = std::fs::canonicalize(bt.path()).unwrap();
    let client = create_client(&router, &admin).await;
    let (status, settings, text) = send(
        &router,
        Method::PUT,
        "/Admin/Bt/Settings",
        &admin,
        Some(json!({ "ClientId": client["Id"], "RootPath": bt.path().to_str().unwrap() })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(settings["RootPath"], root.to_str().unwrap());
    let (status, _, _) = send(
        &router,
        Method::DELETE,
        &format!(
            "/Admin/Downloads/Clients/{}",
            client["Id"].as_str().unwrap()
        ),
        &admin,
        Some(json!({ "Revision": client["Revision"] })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a client used by BT cannot be deleted"
    );

    for user in [&viewer, &stranger] {
        let id = user_id(&router, user).await;
        let (status, _, _) = send(
            &router,
            Method::PUT,
            &format!("/Admin/Bt/Access/{id}"),
            &admin,
            Some(json!({ "Enabled": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    let (status, added, text) = send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &viewer,
        Some(json!({ "MagnetUri": MAGNET })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    assert_eq!(added["Duplicate"], false);
    assert!(!text.contains("magnet:") && !text.contains(root.to_str().unwrap()));
    let torrent_id = added["Torrent"]["Id"].as_str().unwrap().to_owned();
    assert_eq!(
        fake.lock().unwrap().torrents[HASH].0,
        root.join(HASH).to_str().unwrap(),
        "each torrent is saved in its own info-hash folder"
    );

    let (status, again, _) = send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &admin,
        Some(json!({ "MagnetUri": MAGNET })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["Duplicate"], true);
    assert_eq!(again["Torrent"]["Id"], torrent_id.as_str());
    assert_eq!(
        fake.lock().unwrap().adds,
        1,
        "a shared torrent is sent once"
    );

    let (_, list, _) = send(&router, Method::GET, "/Bt/Torrents", &stranger, None).await;
    assert!(list["Items"].as_array().unwrap().is_empty());
    let files_uri = format!("/Bt/Torrents/{torrent_id}/Files");
    let (status, _, _) = send(&router, Method::GET, &files_uri, &stranger, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    app_state.poll_downloads_once().await.unwrap();
    let (_, list, _) = send(&router, Method::GET, "/Bt/Torrents", &viewer, None).await;
    assert_eq!(list["Items"][0]["State"], "Downloading");
    assert_eq!(list["Items"][0]["Progress"], 0.25);

    let folder = root.join(HASH).join("Some Show");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("e01.mp4"), b"0123456789").unwrap();
    std::fs::write(folder.join("readme.nfo"), b"notes").unwrap();
    let outside = root.join("outside.mp4");
    std::fs::write(&outside, b"secret").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, folder.join("link.mp4")).unwrap();
    fake.lock().unwrap().torrents.get_mut(HASH).unwrap().1 = 1.0;
    app_state.poll_downloads_once().await.unwrap();

    let (status, files, text) = send(&router, Method::GET, &files_uri, &viewer, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(files["Torrent"]["State"], "Completed");
    let items = files["Items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "symbolic links are not listed: {items:?}");
    assert_eq!(items[0]["Path"], "Some Show/e01.mp4");
    assert_eq!(items[0]["MediaKind"], "Video");
    assert_eq!(items[1]["MediaKind"], "Other");
    let video_id = items[0]["Id"].as_str().unwrap().to_owned();
    let other_id = items[1]["Id"].as_str().unwrap().to_owned();

    let (status, _, _) = send(
        &router,
        Method::POST,
        &format!("/Bt/Files/{other_id}/PlaybackTicket"),
        &viewer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, ticket, _) = send(
        &router,
        Method::POST,
        &format!("/Bt/Files/{video_id}/PlaybackTicket"),
        &viewer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let stream_url = ticket["StreamUrl"].as_str().unwrap().to_owned();

    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(&stream_url)
                .header(header::RANGE, "bytes=2-5")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        response.headers()[header::CONTENT_RANGE].to_str().unwrap(),
        "bytes 2-5/10"
    );
    assert_eq!(
        response.headers()[header::CONTENT_TYPE].to_str().unwrap(),
        "video/mp4"
    );
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body.as_ref(), b"2345");

    let direct_stream = format!("/Bt/Files/{video_id}/stream");
    let (status, _, _) = send(
        &router,
        Method::GET,
        &format!("{direct_stream}?PlaybackTicket=wrong"),
        "",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = send(&router, Method::GET, &direct_stream, &stranger, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, text) = send(&router, Method::GET, &direct_stream, &admin, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text, "0123456789");

    // The first owner leaves: the data stays for the remaining owner.
    let (status, _, _) = send(
        &router,
        Method::DELETE,
        &format!("/Bt/Torrents/{torrent_id}"),
        &viewer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(fake.lock().unwrap().removed.is_empty());
    let (status, _, _) = send(&router, Method::GET, &files_uri, &viewer, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(&router, Method::GET, &stream_url, "", None).await;
    assert!(
        !status.is_success(),
        "a former owner's ticket stops working"
    );

    let (_, all, _) = send(&router, Method::GET, "/Admin/Bt/Torrents", &admin, None).await;
    assert_eq!(all["Items"][0]["Owners"][0]["Username"], "Admin");
    assert_eq!(all["Items"][0]["Owners"].as_array().unwrap().len(), 1);

    // The last owner leaves: a completed torrent waits for the grace period.
    let remove_uri = format!("/Bt/Torrents/{torrent_id}");
    let (status, _, _) = send(&router, Method::DELETE, &remove_uri, &admin, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    app_state.poll_downloads_once().await.unwrap();
    assert!(fake.lock().unwrap().removed.is_empty());
    let (status, pending, text) =
        send(&router, Method::GET, "/Admin/Bt/Cleanup", &admin, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(pending["GraceDays"], 7);
    assert_eq!(pending["Torrents"][0]["TorrentId"], torrent_id.as_str());
    assert_eq!(pending["TotalBytes"], 15);

    // Coming back within the grace period needs no new download.
    let (status, again, _) = send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &viewer,
        Some(json!({ "MagnetUri": MAGNET })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["Duplicate"], true);
    assert_eq!(fake.lock().unwrap().adds, 1);
    let (_, files, _) = send(&router, Method::GET, &files_uri, &viewer, None).await;
    assert_eq!(files["Items"].as_array().unwrap().len(), 2);
    let (_, pending, _) = send(&router, Method::GET, "/Admin/Bt/Cleanup", &admin, None).await;
    assert!(pending["Torrents"].as_array().unwrap().is_empty());

    // Released again and cleaned up at once: the client removes it with its data.
    let (status, _, _) = send(&router, Method::DELETE, &remove_uri, &viewer, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, run, text) =
        send(&router, Method::POST, "/Admin/Bt/Cleanup/Run", &admin, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(run["RemovedTorrents"], 1);
    assert_eq!(fake.lock().unwrap().removed, vec![(HASH.to_owned(), true)]);
    let (_, all, _) = send(&router, Method::GET, "/Admin/Bt/Torrents", &admin, None).await;
    assert!(all["Items"].as_array().unwrap().is_empty());
    assert!(
        Path::new(&outside).exists(),
        "TJXY itself never deletes files"
    );
}

/// Configures the BT space in a fresh folder; returns the folder and its canonical path.
async fn configure(
    router: &axum::Router,
    admin: &str,
    defaults: Value,
) -> (TempDir, std::path::PathBuf) {
    let bt = TempDir::new().unwrap();
    let root = std::fs::canonicalize(bt.path()).unwrap();
    let client = create_client(router, admin).await;
    let mut body = json!({ "ClientId": client["Id"], "RootPath": bt.path().to_str().unwrap() });
    for (key, value) in defaults.as_object().unwrap() {
        body[key] = value.clone();
    }
    let (status, _, text) =
        send(router, Method::PUT, "/Admin/Bt/Settings", admin, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    (bt, root)
}

async fn grant(router: &axum::Router, admin: &str, user: &str, extra: Value) -> String {
    let id = user_id(router, user).await;
    let mut body = json!({ "Enabled": true });
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    let (status, _, text) = send(
        router,
        Method::PUT,
        &format!("/Admin/Bt/Users/{id}"),
        admin,
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    id
}

/// A single-file `.torrent` of `size` bytes, base64-encoded for the API.
fn torrent_file(name: &str, size: u64) -> String {
    use base64::Engine as _;
    let info = format!(
        "d6:lengthi{size}e4:name{}:{name}12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaae",
        name.len()
    );
    let file = format!("d8:announce14:http://tracker4:info{info}e");
    base64::engine::general_purpose::STANDARD.encode(file)
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Walks every administrator panel action once.
async fn admin_panel_controls_tasks_users_traffic_and_orphans() {
    let database = database().await;
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let app_state = setup(&database, Arc::clone(&fake), Some(cipher())).await;
    let router = build_router(app_state.clone());
    let admin = login(&router, "Admin").await;
    let viewer = login(&router, "Viewer").await;
    let (_bt, root) = configure(&router, &admin, json!({})).await;
    let viewer_id = grant(&router, &admin, &viewer, json!({})).await;

    for uri in [
        "/Admin/Bt/Overview",
        "/Admin/Bt/Users",
        "/Admin/Bt/Traffic",
        "/Admin/Bt/Orphans",
    ] {
        let (status, _, _) = send(&router, Method::GET, uri, &viewer, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }

    let (status, added, text) = send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &viewer,
        Some(json!({ "MagnetUri": MAGNET })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let torrent_id = added["Torrent"]["Id"].as_str().unwrap().to_owned();
    let (status, _, _) = send(
        &router,
        Method::POST,
        &format!("/Admin/Bt/Torrents/{torrent_id}/Pause"),
        &viewer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Pause, resume, and limits reach the client and are recorded.
    let (status, paused, _) = send(
        &router,
        Method::POST,
        &format!("/Admin/Bt/Torrents/{torrent_id}/Pause"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paused["Paused"], true);
    assert!(fake.lock().unwrap().paused[HASH]);
    let (_, list, _) = send(&router, Method::GET, "/Bt/Torrents", &viewer, None).await;
    assert_eq!(list["Items"][0]["Paused"], true);
    let (_, resumed, _) = send(
        &router,
        Method::POST,
        &format!("/Admin/Bt/Torrents/{torrent_id}/Resume"),
        &admin,
        None,
    )
    .await;
    assert_eq!(resumed["Paused"], false);
    let limits_uri = format!("/Admin/Bt/Torrents/{torrent_id}/Limits");
    let (status, limited, _) = send(
        &router,
        Method::PUT,
        &limits_uri,
        &admin,
        Some(json!({ "DownloadLimit": 1000, "UploadLimit": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(limited["DownloadLimit"], 1000);
    assert_eq!(
        fake.lock().unwrap().limits[HASH],
        TransferLimits {
            download: Some(1000),
            upload: None
        }
    );
    let (status, _, _) = send(
        &router,
        Method::PUT,
        &limits_uri,
        &admin,
        Some(json!({ "DownloadLimit": 0, "UploadLimit": null })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Task filters.
    for (query, expected) in [
        ("State=Downloading", 1),
        ("State=Completed", 0),
        ("Search=SOME", 1),
        ("Search=nothing", 0),
        (&*format!("UserId={viewer_id}"), 1),
    ] {
        let (status, list, _) = send(
            &router,
            Method::GET,
            &format!("/Admin/Bt/Torrents?{query}"),
            &admin,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{query}");
        assert_eq!(list["Items"].as_array().unwrap().len(), expected, "{query}");
    }
    let (status, _, _) = send(
        &router,
        Method::GET,
        "/Admin/Bt/Torrents?State=Nope",
        &admin,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The monitor records the client's lifetime totals as daily increases.
    fake.lock()
        .unwrap()
        .totals
        .insert(HASH.to_owned(), (1_000, 300));
    app_state.poll_downloads_once().await.unwrap();
    fake.lock()
        .unwrap()
        .totals
        .insert(HASH.to_owned(), (1_500, 300));
    app_state.poll_downloads_once().await.unwrap();
    let (status, traffic, text) = send(
        &router,
        Method::GET,
        "/Admin/Bt/Traffic?Days=7",
        &admin,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let days = traffic["Days"].as_array().unwrap();
    assert_eq!(days.len(), 7);
    assert_eq!(days[6]["DownloadedBytes"], 1_500);
    assert_eq!(days[6]["UploadedBytes"], 300);
    let (_, overview, text) = send(&router, Method::GET, "/Admin/Bt/Overview", &admin, None).await;
    assert_eq!(overview["StateCounts"]["Downloading"], 1, "{text}");
    assert_eq!(overview["UploadRate"], 512);
    #[cfg(unix)]
    assert!(overview["Disk"]["TotalBytes"].as_u64().unwrap() > 0);
    let (_, all, _) = send(&router, Method::GET, "/Admin/Bt/Torrents", &admin, None).await;
    assert_eq!(all["Items"][0]["DownloadedBytes"], 1_500);

    // Users: administrators and granted users are listed with their usage.
    let (_, users, _) = send(&router, Method::GET, "/Admin/Bt/Users", &admin, None).await;
    let names = users["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|user| user["Username"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, ["Admin", "Viewer"]);
    let viewer_row = &users["Items"][1];
    assert_eq!(viewer_row["Torrents"], 1);
    assert_eq!(viewer_row["UsedBytes"], 8192);
    assert_eq!(users["Items"][0]["EffectiveQuotaBytes"], Value::Null);

    // Orphaned folders: only untracked info-hash directories are listed and deletable.
    let orphan = "0123456789abcdef0123456789abcdef01234567";
    std::fs::create_dir_all(root.join(orphan).join("sub")).unwrap();
    std::fs::write(root.join(orphan).join("sub/a.bin"), [0_u8; 7]).unwrap();
    std::fs::create_dir_all(root.join("not-a-hash")).unwrap();
    std::fs::create_dir_all(root.join(HASH)).unwrap();
    let elsewhere = TempDir::new().unwrap();
    std::fs::write(elsewhere.path().join("keep.bin"), b"keep").unwrap();
    let linked = "fedcba9876543210fedcba9876543210fedcba98";
    #[cfg(unix)]
    std::os::unix::fs::symlink(elsewhere.path(), root.join(linked)).unwrap();
    let (status, orphans, text) =
        send(&router, Method::GET, "/Admin/Bt/Orphans", &admin, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(orphans["Writable"], true);
    let items = orphans["Items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["InfoHash"], orphan);
    assert_eq!(items[0]["Size"], 7);
    for (hash, expected) in [
        ("not-a-hash", StatusCode::BAD_REQUEST),
        (HASH, StatusCode::CONFLICT),
        #[cfg(unix)]
        (linked, StatusCode::NOT_FOUND),
    ] {
        let (status, _, _) = send(
            &router,
            Method::DELETE,
            &format!("/Admin/Bt/Orphans/{hash}"),
            &admin,
            None,
        )
        .await;
        assert_eq!(status, expected, "{hash}");
    }
    assert!(elsewhere.path().join("keep.bin").exists());
    let (status, _, _) = send(
        &router,
        Method::DELETE,
        &format!("/Admin/Bt/Orphans/{orphan}"),
        &viewer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = send(
        &router,
        Method::DELETE,
        &format!("/Admin/Bt/Orphans/{orphan}"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!root.join(orphan).exists());
    assert!(root.join(HASH).exists(), "tracked folders are untouched");

    // Removing the only owner removes the torrent from the client.
    let (status, _, _) = send(
        &router,
        Method::DELETE,
        &format!("/Admin/Bt/Torrents/{torrent_id}/Owners/{viewer_id}"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(fake.lock().unwrap().removed, vec![(HASH.to_owned(), true)]);
}

#[tokio::test]
async fn quotas_limit_users_but_not_administrators() {
    let database = database().await;
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let router = build_router(setup(&database, Arc::clone(&fake), Some(cipher())).await);
    let admin = login(&router, "Admin").await;
    let viewer = login(&router, "Viewer").await;
    let (_bt, _root) = configure(
        &router,
        &admin,
        json!({ "DefaultQuotaBytes": 100, "DefaultMaxActive": 1, "DefaultDownloadLimit": 2048 }),
    )
    .await;
    let viewer_id = grant(&router, &admin, &viewer, json!({})).await;
    let add = |token: String, name: &'static str, size: u64| {
        let router = router.clone();
        async move {
            send(
                &router,
                Method::POST,
                "/Bt/Torrents",
                &token,
                Some(json!({ "TorrentFile": torrent_file(name, size) })),
            )
            .await
        }
    };

    let (status, body, _) = add(viewer.clone(), "big.mkv", 150).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["Code"], "QuotaExceeded");
    let (status, _, text) = add(viewer.clone(), "small.mkv", 50).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    assert_eq!(
        fake.lock().unwrap().limits.values().next().copied(),
        Some(TransferLimits {
            download: Some(2048),
            upload: None
        }),
        "default limits apply to new torrents"
    );
    let (status, body, _) = add(viewer.clone(), "other.mkv", 10).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["Code"], "TooManyActive");

    // A per-user override replaces the defaults.
    grant(
        &router,
        &admin,
        &viewer,
        json!({ "QuotaBytes": 1000, "MaxActive": 5 }),
    )
    .await;
    let (status, _, _) = add(viewer.clone(), "other.mkv", 10).await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, quota, _) = send(&router, Method::GET, "/Bt/Quota", &viewer, None).await;
    assert_eq!(quota["UsedBytes"], 60);
    assert_eq!(quota["QuotaBytes"], 1000);
    assert_eq!(quota["Active"], 2);
    assert_eq!(quota["Exempt"], false);
    let (_, detail, _) = send(
        &router,
        Method::GET,
        &format!("/Admin/Bt/Users/{viewer_id}"),
        &admin,
        None,
    )
    .await;
    assert_eq!(detail["QuotaOverride"], 1000);

    // Administrators are exempt.
    let (status, _, _) = add(admin.clone(), "huge.mkv", 10_000).await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, quota, _) = send(&router, Method::GET, "/Bt/Quota", &admin, None).await;
    assert_eq!(quota["Exempt"], true);
}

async fn stream(
    router: &axum::Router,
    uri: &str,
    range: &str,
) -> (StatusCode, HeaderMapSnapshot, Vec<u8>) {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header(header::RANGE, range)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let headers = response
        .headers()
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap_or("").to_owned()))
        .collect();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, body.to_vec())
}

type HeaderMapSnapshot = HashMap<String, String>;

#[tokio::test]
#[allow(clippy::too_many_lines)] // Follows one file from first bytes to completion.
async fn downloading_files_stream_their_downloaded_prefix_and_remember_positions() {
    use tjxy_download_client::TorrentFileProgress;

    let database = database().await;
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let app_state = setup(&database, Arc::clone(&fake), Some(cipher())).await;
    let router = build_router(app_state.clone());
    let admin = login(&router, "Admin").await;
    let viewer = login(&router, "Viewer").await;
    let (_bt, root) = configure(&router, &admin, json!({})).await;
    grant(&router, &admin, &viewer, json!({})).await;
    let (_, added, _) = send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &viewer,
        Some(json!({ "MagnetUri": MAGNET })),
    )
    .await;
    let torrent_id = added["Torrent"]["Id"].as_str().unwrap().to_owned();

    // 12-byte file in 4-byte pieces; the first two pieces are downloaded. Transmission keeps
    // the incomplete file under a `.part` name.
    let folder = root.join(HASH).join("Show");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("e01.mkv.part"), b"abcdefgh\0\0\0\0").unwrap();
    let content = |pieces: [bool; 3], completed: u64| TorrentContent {
        piece_size: 4,
        pieces: pieces.to_vec(),
        files: vec![TorrentFileProgress {
            path: "Show/e01.mkv".into(),
            size: 12,
            completed,
            offset: Some(0),
            first_piece: 0,
        }],
    };
    fake.lock()
        .unwrap()
        .content
        .insert(HASH.to_owned(), content([true, true, false], 8));
    app_state.poll_downloads_once().await.unwrap();

    let files_uri = format!("/Bt/Torrents/{torrent_id}/Files");
    let (status, files, text) = send(&router, Method::GET, &files_uri, &viewer, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let file = &files["Items"][0];
    assert_eq!(file["Path"], "Show/e01.mkv");
    assert_eq!(file["Available"], 8);
    assert_eq!(file["Playable"], true);
    let file_id = file["Id"].as_str().unwrap().to_owned();

    let (status, ticket, _) = send(
        &router,
        Method::POST,
        &format!("/Bt/Files/{file_id}/PlaybackTicket"),
        &viewer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ticket["SequentialDownload"], true);
    assert_eq!(fake.lock().unwrap().sequential, vec![HASH.to_owned()]);
    let stream_url = ticket["StreamUrl"].as_str().unwrap().to_owned();

    let (status, headers, body) = stream(&router, &stream_url, "bytes=0-").await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers["content-range"], "bytes 0-7/12");
    assert_eq!(body, b"abcdefgh");

    // A request past the downloaded part waits for it.
    let waiting = {
        let fake = Arc::clone(&fake);
        let folder = folder.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
            std::fs::write(folder.join("e01.mkv.part"), b"abcdefghijkl").unwrap();
            fake.lock()
                .unwrap()
                .content
                .insert(HASH.to_owned(), content([true, true, true], 12));
        })
    };
    let (status, headers, body) = stream(&router, &stream_url, "bytes=10-").await;
    waiting.await.unwrap();
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers["content-range"], "bytes 10-11/12");
    assert_eq!(body, b"kl");

    // Streaming traffic is counted for the viewer.
    let mut streamed = Value::Null;
    for _ in 0..50 {
        let (_, traffic, _) = send(&router, Method::GET, "/Admin/Bt/Traffic", &admin, None).await;
        streamed = traffic["Users"][0]["StreamBytes"].clone();
        if streamed == 10 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(streamed, 10);

    // Positions are per user and file; 95% counts as watched.
    let position_uri = format!("/Bt/Files/{file_id}/Position");
    let (status, _, _) = send(&router, Method::GET, &position_uri, &viewer, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, saved, text) = send(
        &router,
        Method::PUT,
        &position_uri,
        &viewer,
        Some(json!({ "PositionTicks": 100, "DurationTicks": 1000 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(saved["Played"], false);
    let (status, _, _) = send(&router, Method::GET, &position_uri, &admin, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "positions follow ownership");
    let (_, files, _) = send(&router, Method::GET, &files_uri, &viewer, None).await;
    assert_eq!(files["Items"][0]["Position"]["PositionTicks"], 100);

    // On completion the file keeps its id, so the saved position survives.
    std::fs::rename(folder.join("e01.mkv.part"), folder.join("e01.mkv")).unwrap();
    fake.lock().unwrap().torrents.get_mut(HASH).unwrap().1 = 1.0;
    app_state.poll_downloads_once().await.unwrap();
    let (_, files, _) = send(&router, Method::GET, &files_uri, &viewer, None).await;
    assert_eq!(files["Torrent"]["State"], "Completed");
    assert_eq!(files["Items"][0]["Id"], file_id.as_str());
    assert_eq!(files["Items"][0]["Position"]["PositionTicks"], 100);
    let (_, watched, _) = send(
        &router,
        Method::PUT,
        &position_uri,
        &viewer,
        Some(json!({ "PositionTicks": 960, "DurationTicks": 1000 })),
    )
    .await;
    assert_eq!(watched["Played"], true);
    assert_eq!(watched["PositionTicks"], 0);
}

#[tokio::test]
async fn unavailable_part_of_a_downloading_file_asks_the_player_to_retry() {
    use tjxy_download_client::TorrentFileProgress;

    let database = database().await;
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let app_state = setup(&database, Arc::clone(&fake), Some(cipher())).await;
    let router = build_router(app_state.clone());
    let admin = login(&router, "Admin").await;
    let (_bt, root) = configure(&router, &admin, json!({})).await;
    let (_, added, _) = send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &admin,
        Some(json!({ "MagnetUri": MAGNET })),
    )
    .await;
    let torrent_id = added["Torrent"]["Id"].as_str().unwrap().to_owned();
    std::fs::create_dir_all(root.join(HASH)).unwrap();
    std::fs::write(root.join(HASH).join("a.mp4"), [0_u8; 8]).unwrap();
    fake.lock().unwrap().content.insert(
        HASH.to_owned(),
        TorrentContent {
            piece_size: 4,
            pieces: vec![true, false],
            files: vec![TorrentFileProgress {
                path: "a.mp4".into(),
                size: 8,
                completed: 4,
                offset: Some(0),
                first_piece: 0,
            }],
        },
    );
    app_state.poll_downloads_once().await.unwrap();
    let (_, files, _) = send(
        &router,
        Method::GET,
        &format!("/Bt/Torrents/{torrent_id}/Files"),
        &admin,
        None,
    )
    .await;
    let file_id = files["Items"][0]["Id"].as_str().unwrap().to_owned();
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/Bt/Files/{file_id}/stream"))
                .header(
                    header::AUTHORIZATION,
                    format!(r#"MediaBrowser Token="{admin}""#),
                )
                .header(header::RANGE, "bytes=4-")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "5");
}

/// Lists one drive folder (`None` is the top level) as `(name, item)` pairs.
async fn drive(router: &axum::Router, token: &str, parent: Option<&str>) -> Vec<(String, Value)> {
    let uri = parent.map_or_else(
        || "/Bt/Drive/Nodes".to_owned(),
        |parent| format!("/Bt/Drive/Nodes?ParentId={parent}"),
    );
    let (status, body, text) = send(router, Method::GET, &uri, token, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    body["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| (item["Name"].as_str().unwrap().to_owned(), item.clone()))
        .collect()
}

fn named<'a>(items: &'a [(String, Value)], name: &str) -> &'a Value {
    &items
        .iter()
        .find(|(item, _)| item == name)
        .unwrap_or_else(|| panic!("{name} missing from {items:?}"))
        .1
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Follows one shared torrent through drive edits and cleanup.
async fn drive_edits_only_links_and_cleanup_waits_for_every_user() {
    let database = database().await;
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let app_state = setup(&database, Arc::clone(&fake), Some(cipher())).await;
    let router = build_router(app_state.clone());
    let admin = login(&router, "Admin").await;
    let viewer = login(&router, "Viewer").await;
    let stranger = login(&router, "Stranger").await;
    let (_bt, root) = configure(&router, &admin, json!({})).await;
    for user in [&viewer, &stranger] {
        grant(&router, &admin, user, json!({})).await;
        let (status, _, text) = send(
            &router,
            Method::POST,
            "/Bt/Torrents",
            user,
            Some(json!({ "MagnetUri": MAGNET })),
        )
        .await;
        assert!(status.is_success(), "{text}");
    }
    let folder = root.join(HASH).join("Some Show");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("e01.mp4"), b"0123456789").unwrap();
    std::fs::write(folder.join("readme.nfo"), b"notes").unwrap();
    fake.lock().unwrap().torrents.get_mut(HASH).unwrap().1 = 1.0;
    app_state.poll_downloads_once().await.unwrap();

    // Each owner sees the torrent's own folder layout.
    let top = drive(&router, &viewer, None).await;
    let show = named(&top, "Some Show")["Id"].as_str().unwrap().to_owned();
    let inside = drive(&router, &viewer, Some(&show)).await;
    let episode = named(&inside, "e01.mp4").clone();
    let readme = named(&inside, "readme.nfo").clone();
    assert_eq!(episode["File"]["Playable"], true);
    assert_eq!(readme["File"]["Downloadable"], true);

    // Folders, renames and moves change the drive only.
    let (status, movies, text) = send(
        &router,
        Method::POST,
        "/Bt/Drive/Folders",
        &viewer,
        Some(json!({ "Name": "Movies" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let movies = movies["Id"].as_str().unwrap().to_owned();
    let (status, body, _) = send(
        &router,
        Method::POST,
        "/Bt/Drive/Folders",
        &viewer,
        Some(json!({ "Name": "Movies" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["Code"], "NameTaken");
    let episode_uri = format!("/Bt/Drive/Nodes/{}", episode["Id"].as_str().unwrap());
    let (status, _, text) = send(
        &router,
        Method::PATCH,
        &episode_uri,
        &viewer,
        Some(json!({ "Name": "Pilot.mp4", "ParentId": movies })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, _, _) = send(
        &router,
        Method::PATCH,
        &format!("/Bt/Drive/Nodes/{movies}"),
        &viewer,
        Some(json!({ "ParentId": movies })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a folder cannot hold itself"
    );
    let (status, _, _) = send(
        &router,
        Method::PATCH,
        &episode_uri,
        &stranger,
        Some(json!({ "Name": "Mine.mp4" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "other users' entries are unknown"
    );
    assert!(folder.join("e01.mp4").exists());
    assert!(!root.join(HASH).join("Pilot.mp4").exists());
    let stranger_top = drive(&router, &stranger, None).await;
    assert!(stranger_top.iter().all(|(name, _)| name != "Movies"));

    // Direct downloads use the user's own name and support ranges.
    let file_id = episode["File"]["FileId"].as_str().unwrap();
    let (status, ticket, text) = send(
        &router,
        Method::POST,
        &format!("/Bt/Files/{file_id}/DownloadTicket"),
        &viewer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, headers, body) = stream(
        &router,
        ticket["DownloadUrl"].as_str().unwrap(),
        "bytes=2-5",
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"2345");
    assert!(
        headers["content-disposition"].contains("attachment")
            && headers["content-disposition"].contains("Pilot.mp4"),
        "{headers:?}"
    );

    // The viewer deletes the readme; the stranger still links to it, so nothing is purged.
    let (status, _, _) = send(
        &router,
        Method::DELETE,
        &format!("/Bt/Drive/Nodes/{}", readme["Id"].as_str().unwrap()),
        &viewer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let readme_id = readme["File"]["FileId"].as_str().unwrap();
    let (status, _, _) = send(
        &router,
        Method::POST,
        &format!("/Bt/Files/{readme_id}/DownloadTicket"),
        &viewer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, run, text) =
        send(&router, Method::POST, "/Admin/Bt/Cleanup/Run", &admin, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(run["PurgedFiles"], 0);
    assert!(folder.join("readme.nfo").exists());
    assert!(fake.lock().unwrap().removed.is_empty());

    // Once the stranger drops it too, it waits for the grace period, then only it is deleted.
    let stranger_show = named(&stranger_top, "Some Show")["Id"]
        .as_str()
        .unwrap()
        .to_owned();
    let stranger_inside = drive(&router, &stranger, Some(&stranger_show)).await;
    let (status, deleted, _) = send(
        &router,
        Method::POST,
        "/Bt/Drive/Delete",
        &stranger,
        Some(json!({ "Ids": [named(&stranger_inside, "readme.nfo")["Id"]] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["Deleted"], 1);
    app_state.poll_downloads_once().await.unwrap();
    assert!(
        folder.join("readme.nfo").exists(),
        "kept during the grace period"
    );
    let (_, pending, _) = send(&router, Method::GET, "/Admin/Bt/Cleanup", &admin, None).await;
    assert_eq!(pending["Files"][0]["FileId"], readme_id);
    assert_eq!(pending["TotalBytes"], 5);
    let (_, run, _) = send(&router, Method::POST, "/Admin/Bt/Cleanup/Run", &admin, None).await;
    assert_eq!(run["PurgedFiles"], 1);
    assert!(!folder.join("readme.nfo").exists());
    assert!(folder.join("e01.mp4").exists());
    assert_eq!(
        fake.lock().unwrap().removed,
        vec![(HASH.to_owned(), false)],
        "the client lets go of the torrent but keeps its data"
    );
    let (status, _, body) =
        stream(&router, ticket["DownloadUrl"].as_str().unwrap(), "bytes=0-").await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"0123456789", "kept files stay downloadable");
}

#[tokio::test]
async fn cleanup_grace_is_configurable_and_removes_whole_torrents() {
    let database = database().await;
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let app_state = setup(&database, Arc::clone(&fake), Some(cipher())).await;
    let router = build_router(app_state.clone());
    let admin = login(&router, "Admin").await;
    let viewer = login(&router, "Viewer").await;
    let (_bt, root) = configure(&router, &admin, json!({ "CleanupGraceDays": 0 })).await;
    let (_, settings, _) = send(&router, Method::GET, "/Admin/Bt/Settings", &admin, None).await;
    let settings = &settings["Settings"];
    assert_eq!(settings["CleanupGraceDays"], 0);
    assert_eq!(settings["LiveIntervalSeconds"], 2);
    grant(&router, &admin, &viewer, json!({})).await;
    let (_, added, _) = send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &viewer,
        Some(json!({ "MagnetUri": MAGNET })),
    )
    .await;
    let torrent_id = added["Torrent"]["Id"].as_str().unwrap().to_owned();
    let folder = root.join(HASH).join("Some Show");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("e01.mp4"), b"0123456789").unwrap();
    fake.lock().unwrap().torrents.get_mut(HASH).unwrap().1 = 1.0;
    app_state.poll_downloads_once().await.unwrap();

    // Deleting every file from the drive keeps the task; removing the task releases it.
    let top = drive(&router, &viewer, None).await;
    let (status, _, _) = send(
        &router,
        Method::DELETE,
        &format!(
            "/Bt/Drive/Nodes/{}",
            named(&top, "Some Show")["Id"].as_str().unwrap()
        ),
        &viewer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(drive(&router, &viewer, None).await.is_empty());
    let (status, _, _) = send(
        &router,
        Method::DELETE,
        &format!("/Bt/Torrents/{torrent_id}"),
        &viewer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // With no grace period the next poll removes it with its data.
    app_state.poll_downloads_once().await.unwrap();
    assert_eq!(fake.lock().unwrap().removed, vec![(HASH.to_owned(), true)]);
    let (_, all, _) = send(&router, Method::GET, "/Admin/Bt/Torrents", &admin, None).await;
    assert!(all["Items"].as_array().unwrap().is_empty());

    for (body, field) in [
        (json!({ "CleanupGraceDays": 400 }), "CleanupGraceDays"),
        (json!({ "LiveIntervalSeconds": 9 }), "LiveIntervalSeconds"),
    ] {
        let mut request = json!({
            "ClientId": settings["ClientId"], "RootPath": settings["RootPath"],
            "Revision": settings["Revision"]
        });
        request[field] = body[field].clone();
        let (status, _, _) = send(
            &router,
            Method::PUT,
            "/Admin/Bt/Settings",
            &admin,
            Some(request),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}");
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Runs out of traffic, gets more and checks every side effect.
async fn traffic_quota_pauses_downloads_without_overriding_administrators() {
    let database = database().await;
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let app_state = setup(&database, Arc::clone(&fake), Some(cipher())).await;
    let router = build_router(app_state.clone());
    let admin = login(&router, "Admin").await;
    let viewer = login(&router, "Viewer").await;
    let (_bt, _root) = configure(&router, &admin, json!({ "DefaultTrafficQuotaBytes": 100 })).await;
    let viewer_id = grant(&router, &admin, &viewer, json!({})).await;
    let (_, added, _) = send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &viewer,
        Some(json!({ "MagnetUri": MAGNET })),
    )
    .await;
    let torrent_id = added["Torrent"]["Id"].as_str().unwrap().to_owned();
    let retry_uri = format!("/Bt/Torrents/{torrent_id}/Retry");
    let (status, body, _) = send(&router, Method::POST, &retry_uri, &viewer, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["Code"], "NotRetryable",
        "only failed tasks are retried"
    );

    // The client reports 150 downloaded bytes: all of them count for the only owner.
    fake.lock()
        .unwrap()
        .totals
        .insert(HASH.to_owned(), (150, 30));
    app_state.poll_downloads_once().await.unwrap();
    let (_, quota, _) = send(&router, Method::GET, "/Bt/Quota", &viewer, None).await;
    assert_eq!(quota["TrafficUsedBytes"], 150);
    assert_eq!(quota["TrafficQuotaBytes"], 100);
    let (status, traffic, text) =
        send(&router, Method::GET, "/Bt/Traffic?Days=7", &viewer, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(traffic["MonthUsedBytes"], 150);
    assert_eq!(traffic["Exempt"], false);
    assert_eq!(fake.lock().unwrap().paused.get(HASH), Some(&true));
    let (_, list, _) = send(&router, Method::GET, "/Bt/Torrents", &viewer, None).await;
    assert_eq!(list["Items"][0]["QuotaPaused"], true);
    assert_eq!(list["Items"][0]["Paused"], false);
    let (status, body, _) = send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &viewer,
        Some(json!({ "TorrentFile": torrent_file("next.mkv", 10) })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["Code"], "TrafficExceeded");

    // An administrator pause outlives a raised quota.
    let (status, _, text) = send(
        &router,
        Method::POST,
        &format!("/Admin/Bt/Torrents/{torrent_id}/Pause"),
        &admin,
        None,
    )
    .await;
    assert!(status.is_success(), "{text}");
    grant(
        &router,
        &admin,
        &viewer,
        json!({ "TrafficQuotaBytes": 1000 }),
    )
    .await;
    app_state.poll_downloads_once().await.unwrap();
    assert_eq!(fake.lock().unwrap().paused.get(HASH), Some(&true));
    let (_, list, _) = send(&router, Method::GET, "/Bt/Torrents", &viewer, None).await;
    assert_eq!(list["Items"][0]["QuotaPaused"], false);
    assert_eq!(list["Items"][0]["Paused"], true);
    let (_, users, _) = send(&router, Method::GET, "/Admin/Bt/Users", &admin, None).await;
    let row = users["Items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["UserId"] == viewer_id.as_str())
        .unwrap();
    assert_eq!(row["TrafficUsedBytes"], 150);
    assert_eq!(row["TrafficQuotaOverride"], 1000);
}

/// Reads the first server-sent event of an event stream.
async fn first_event(router: &axum::Router, uri: &str, token: &str) -> (StatusCode, Value) {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header(
                    header::AUTHORIZATION,
                    format!(r#"MediaBrowser Token="{token}""#),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    if status != StatusCode::OK {
        return (status, Value::Null);
    }
    let mut body = response.into_body();
    let mut text = String::new();
    while !text.contains("\n\n") {
        let frame = body.frame().await.unwrap().unwrap();
        if let Ok(data) = frame.into_data() {
            text.push_str(std::str::from_utf8(&data).unwrap());
        }
    }
    assert!(text.starts_with("event: snapshot\n"), "{text}");
    let data = text
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .unwrap();
    (status, serde_json::from_str(data).unwrap())
}

#[tokio::test]
async fn live_events_only_show_the_callers_torrents() {
    let database = database().await;
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let app_state = setup(&database, Arc::clone(&fake), Some(cipher())).await;
    let router = build_router(app_state.clone());
    let admin = login(&router, "Admin").await;
    let viewer = login(&router, "Viewer").await;
    let stranger = login(&router, "Stranger").await;
    let (_bt, _root) = configure(&router, &admin, json!({})).await;
    grant(&router, &admin, &viewer, json!({})).await;
    grant(&router, &admin, &stranger, json!({})).await;
    send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &viewer,
        Some(json!({ "MagnetUri": MAGNET })),
    )
    .await;
    app_state.poll_downloads_once().await.unwrap();

    let (status, live) = first_event(&router, "/Bt/Events", &viewer).await;
    assert_eq!(status, StatusCode::OK);
    let torrent = &live["Torrents"][0];
    assert_eq!(torrent["State"], "Downloading");
    assert_eq!(torrent["Progress"], 0.25);
    assert!(
        torrent.get("Owners").is_none(),
        "owners are for administrators"
    );
    let (_, live) = first_event(&router, "/Bt/Events", &stranger).await;
    assert!(live["Torrents"].as_array().unwrap().is_empty());
    let (_, live) = first_event(&router, "/Admin/Bt/Events", &admin).await;
    assert_eq!(live["Torrents"][0]["Owners"], 1);
    let (status, _) = first_event(&router, "/Admin/Bt/Events", &viewer).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = first_event(&router, "/Bt/Events", "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Exercises full, large-range, small-range, and cancelled BT streams.
async fn completed_bt_streams_preserve_large_small_ranges_and_cancelled_traffic() {
    let database = database().await;
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let app_state = setup(&database, Arc::clone(&fake), Some(cipher())).await;
    let router = build_router(app_state.clone());
    let admin = login(&router, "Admin").await;
    let viewer = login(&router, "Viewer").await;
    let (_bt, root) = configure(&router, &admin, json!({})).await;
    grant(&router, &admin, &viewer, json!({})).await;
    let (_, added, _) = send(
        &router,
        Method::POST,
        "/Bt/Torrents",
        &viewer,
        Some(json!({ "MagnetUri": MAGNET })),
    )
    .await;
    let torrent_id = added["Torrent"]["Id"].as_str().unwrap().to_owned();

    let payload = (0..192 * 1024_usize)
        .map(|index| u8::try_from(index % 251).unwrap())
        .collect::<Vec<_>>();
    let folder = root.join(HASH).join("Show");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("movie.mkv"), &payload).unwrap();
    fake.lock().unwrap().torrents.get_mut(HASH).unwrap().1 = 1.0;
    app_state.poll_downloads_once().await.unwrap();

    let (_, files, _) = send(
        &router,
        Method::GET,
        &format!("/Bt/Torrents/{torrent_id}/Files"),
        &viewer,
        None,
    )
    .await;
    let file_id = files["Items"][0]["Id"].as_str().unwrap().to_owned();
    let (_, ticket, _) = send(
        &router,
        Method::POST,
        &format!("/Bt/Files/{file_id}/PlaybackTicket"),
        &viewer,
        None,
    )
    .await;
    let stream_url = ticket["StreamUrl"].as_str().unwrap().to_owned();

    // Large range spanning multiple 64 KiB chunks.
    let (status, headers, body) = stream(&router, &stream_url, "bytes=1000-150000").await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers["content-range"], "bytes 1000-150000/196608");
    assert_eq!(body, payload[1_000..=150_000]);

    // Small range below 4 KiB preserves exact bounds.
    let (status, headers, body) = stream(&router, &stream_url, "bytes=0-15").await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers["content-range"], "bytes 0-15/196608");
    assert_eq!(body, payload[..16]);

    // Early cancellation drops the stream after the first chunk and counts only sent bytes.
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(&stream_url)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_LENGTH], "196608");
    let mut response_body = response.into_body();
    let first_chunk = response_body
        .frame()
        .await
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    assert!(first_chunk.len() > 4 * 1024 && first_chunk.len() <= 64 * 1024);
    assert_eq!(first_chunk.as_ref(), &payload[..first_chunk.len()]);
    let cancelled_bytes = first_chunk.len();
    drop(response_body);

    let expected_total = i64::try_from(149_001 + 16 + cancelled_bytes).unwrap();
    let mut streamed = Value::Null;
    for _ in 0..50 {
        let (_, traffic, _) = send(&router, Method::GET, "/Admin/Bt/Traffic", &admin, None).await;
        streamed = traffic["Users"][0]["StreamBytes"].clone();
        if streamed == expected_total {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(streamed, expected_total);
}
