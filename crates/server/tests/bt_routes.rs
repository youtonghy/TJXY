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
    IdentifiedTorrent, InfoHash, TorrentStatus,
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

    // The last owner leaves: the client removes the torrent with its data.
    let (status, _, _) = send(
        &router,
        Method::DELETE,
        &format!("/Bt/Torrents/{torrent_id}"),
        &admin,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(fake.lock().unwrap().removed, vec![(HASH.to_owned(), true)]);
    let (_, all, _) = send(&router, Method::GET, "/Admin/Bt/Torrents", &admin, None).await;
    assert!(all["Items"].as_array().unwrap().is_empty());
    assert!(
        Path::new(&outside).exists(),
        "TJXY itself never deletes files"
    );
}
