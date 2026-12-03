use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use chrono::Duration;
use http_body_util::BodyExt;
use sea_orm::{
    ConnectionTrait, DatabaseConnection,
    sea_query::{Alias, Expr, Query},
};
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
    passwords: Vec<String>,
    torrents: HashMap<String, (String, f64)>,
    removed: Vec<String>,
}

struct FakeFactory(Arc<Mutex<FakeClients>>);

struct FakeClient(Arc<Mutex<FakeClients>>);

impl DownloadClientFactory for FakeFactory {
    fn create(
        &self,
        config: DownloadClientConfig,
    ) -> Result<Arc<dyn DownloadClient>, DownloadClientError> {
        self.0
            .lock()
            .unwrap()
            .passwords
            .push(config.password().to_owned());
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
                        upload_rate: 0,
                        downloaded_total: 0,
                        uploaded_total: 0,
                        paused: false,
                    })
            })
            .collect())
    }

    async fn remove(&self, hash: InfoHash, _delete_data: bool) -> Result<(), DownloadClientError> {
        let mut state = self.0.lock().unwrap();
        state.torrents.remove(&hash.to_hex());
        state.removed.push(hash.to_hex());
        Ok(())
    }
}

fn cipher() -> Arc<CredentialCipher> {
    Arc::new(CredentialCipher::new(CredentialKey::new(1, [7_u8; 32]).unwrap(), Vec::new()).unwrap())
}

async fn admin(database: &DatabaseConnection) -> Arc<AuthService<SystemClock>> {
    let auth = Arc::new(
        AuthService::new(database.clone(), SystemClock, Some(Duration::days(30)), 2)
            .await
            .unwrap(),
    );
    auth.create_user("Admin", "correct horse", true)
        .await
        .unwrap();
    auth.create_user("Viewer", "correct horse", false)
        .await
        .unwrap();
    auth
}

fn state(
    database: &DatabaseConnection,
    auth: Arc<AuthService<SystemClock>>,
    cipher: Option<Arc<CredentialCipher>>,
    fake: Arc<Mutex<FakeClients>>,
) -> AppState {
    AppState::new(ServerIdentity::new(Uuid::new_v4(), "TJXY", "Linux"))
        .with_auth(auth)
        .with_downloads(database.clone(), cipher, Arc::new(FakeFactory(fake)))
}

async fn login(router: axum::Router, username: &str) -> String {
    let response = router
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
    json_body(response).await["AccessToken"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn send(
    router: &axum::Router,
    method: Method,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value, String) {
    let builder = Request::builder().method(method).uri(uri).header(
        header::AUTHORIZATION,
        format!(r#"MediaBrowser Token="{token}""#),
    );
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

async fn json_body(response: axum::response::Response) -> Value {
    let body = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}

async fn database() -> DatabaseConnection {
    let database = test_database().await.unwrap();
    tjxy_db::Migrator::up(&database, None).await.unwrap();
    database
}

#[tokio::test]
async fn download_routes_require_an_administrator() {
    let database = database().await;
    let auth = admin(&database).await;
    let router = build_router(state(&database, auth, Some(cipher()), Arc::default()));
    let (status, _, _) = send(&router, Method::GET, "/Admin/Downloads/Clients", "", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let viewer = login(router.clone(), "Viewer").await;
    for (method, uri) in [
        (Method::GET, "/Admin/Downloads/Clients"),
        (Method::GET, "/Admin/Downloads/Tasks"),
        (Method::POST, "/Admin/Downloads/Clients/Test"),
    ] {
        let (status, _, _) = send(&router, method, uri, &viewer, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
}

#[tokio::test]
async fn credentials_cannot_be_stored_without_a_keyring() {
    let database = database().await;
    let auth = admin(&database).await;
    let router = build_router(state(&database, auth, None, Arc::default()));
    let token = login(router.clone(), "Admin").await;

    let (status, body, _) = send(
        &router,
        Method::GET,
        "/Admin/Downloads/Clients",
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["EncryptionAvailable"], false);

    let (status, _, _) = send(
        &router,
        Method::POST,
        "/Admin/Downloads/Clients",
        &token,
        Some(json!({
            "Name": "NAS", "Kind": "Transmission", "BaseUrl": "http://nas.local:9091",
            "Password": "secret", "Enabled": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One end-to-end flow from client setup to queued scan.
async fn submitted_torrent_is_tracked_and_queues_a_library_scan_when_complete() {
    let database = database().await;
    let auth = admin(&database).await;
    let media = TempDir::new().unwrap();
    std::fs::create_dir(media.path().join("Shows")).unwrap();
    let policy = LibraryPolicyUpdate::new(
        "Lazy",
        "title_layer",
        "basic",
        "on_browse",
        "on_playback",
        true,
    )
    .unwrap();
    let root_path = media.path().to_str().unwrap().to_owned();
    let library = LibraryRepository::new(&database)
        .create_with_filesystem_root(
            "TV",
            "tvshows",
            &policy,
            &FilesystemRootDraft::new(root_path.clone(), "root-object/root-object", "Media")
                .unwrap(),
        )
        .await
        .unwrap();
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let app_state = state(&database, auth, Some(cipher()), Arc::clone(&fake));
    let router = build_router(app_state.clone());
    let token = login(router.clone(), "Admin").await;

    let (status, client, text) = send(
        &router,
        Method::POST,
        "/Admin/Downloads/Clients",
        &token,
        Some(json!({
            "Name": "NAS", "Kind": "QBittorrent", "BaseUrl": "http://nas.local:8080",
            "Username": "admin", "Password": "top-secret",
            "ClientPathPrefix": "/downloads", "ServerPathPrefix": root_path,
            "Enabled": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    assert!(!text.contains("top-secret"));
    assert_eq!(client["BaseUrl"], "http://nas.local:8080/");
    let client_id = client["Id"].as_str().unwrap().to_owned();

    let (_, list, text) = send(
        &router,
        Method::GET,
        "/Admin/Downloads/Clients",
        &token,
        None,
    )
    .await;
    assert!(!text.contains("top-secret"));
    assert_eq!(list["Items"].as_array().unwrap().len(), 1);

    // Testing with the stored password is allowed for the same address only.
    let (status, _, _) = send(
        &router,
        Method::POST,
        "/Admin/Downloads/Clients/Test",
        &token,
        Some(json!({ "Id": client_id, "Kind": "QBittorrent", "BaseUrl": "http://nas.local:8080/", "Username": "admin" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fake.lock().unwrap().passwords.last().unwrap(), "top-secret");
    let (status, _, _) = send(
        &router,
        Method::POST,
        "/Admin/Downloads/Clients/Test",
        &token,
        Some(json!({ "Id": client_id, "Kind": "QBittorrent", "BaseUrl": "http://evil.example:8080/", "Username": "admin" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let add = json!({
        "ClientId": client_id,
        "LibraryId": library.library_id().as_uuid(),
        "StorageRootId": library.root_id().as_uuid(),
        "RelativePath": "Shows",
        "MagnetUri": MAGNET,
    });
    let (status, _, _) = send(
        &router,
        Method::POST,
        "/Admin/Downloads/Tasks",
        &token,
        Some(json!({
            "ClientId": client_id,
            "LibraryId": library.library_id().as_uuid(),
            "StorageRootId": library.root_id().as_uuid(),
            "RelativePath": "../escape",
            "MagnetUri": MAGNET,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, added, text) = send(
        &router,
        Method::POST,
        "/Admin/Downloads/Tasks",
        &token,
        Some(add.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    assert_eq!(added["Duplicate"], false);
    assert_eq!(added["Task"]["InfoHash"], HASH);
    assert_eq!(added["Task"]["Name"], "Some Show");
    assert_eq!(added["Task"]["State"], "Downloading");
    assert!(!text.contains("magnet:"));
    assert_eq!(
        fake.lock().unwrap().torrents[HASH].0,
        "/downloads/Shows",
        "save path must be mapped into the client namespace"
    );
    let task_id = added["Task"]["Id"].as_str().unwrap().to_owned();

    let (status, again, _) = send(
        &router,
        Method::POST,
        "/Admin/Downloads/Tasks",
        &token,
        Some(add),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["Duplicate"], true);
    assert_eq!(again["Task"]["Id"], task_id.as_str());

    app_state.poll_downloads_once().await.unwrap();
    let (_, tasks, _) = send(&router, Method::GET, "/Admin/Downloads/Tasks", &token, None).await;
    let task = &tasks["Items"][0];
    assert_eq!(task["State"], "Downloading");
    assert_eq!(task["Progress"], 0.25);
    assert_eq!(task["DownloadRate"], 4096);
    assert_eq!(task["Name"], "Some Show S01");

    fake.lock().unwrap().torrents.get_mut(HASH).unwrap().1 = 1.0;
    app_state.poll_downloads_once().await.unwrap();
    app_state.poll_downloads_once().await.unwrap();
    let (_, tasks, _) = send(&router, Method::GET, "/Admin/Downloads/Tasks", &token, None).await;
    let task = &tasks["Items"][0];
    assert_eq!(task["State"], "Completed");
    assert_eq!(task["Progress"], 1.0);
    let scan_job_id: Uuid = task["ScanJobId"].as_str().unwrap().parse().unwrap();
    let query = Query::select()
        .column(Alias::new("task_kind"))
        .from(Alias::new("work_jobs"))
        .and_where(Expr::col(Alias::new("id")).eq(scan_job_id))
        .to_owned();
    let row = database
        .query_one(database.get_database_backend().build(&query))
        .await
        .unwrap();
    let kind: Option<String> = row.and_then(|row| row.try_get("", "task_kind").ok());
    assert_eq!(kind.as_deref(), Some("FullLibraryRootScan"));

    let (status, _, _) = send(
        &router,
        Method::DELETE,
        &format!("/Admin/Downloads/Tasks/{task_id}"),
        &token,
        Some(json!({ "RemoveFromClient": true })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(fake.lock().unwrap().removed, vec![HASH.to_owned()]);
    let (_, tasks, _) = send(&router, Method::GET, "/Admin/Downloads/Tasks", &token, None).await;
    assert!(tasks["Items"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn completed_download_outside_the_visible_filesystem_fails_instead_of_scanning() {
    let database = database().await;
    let auth = admin(&database).await;
    let media = TempDir::new().unwrap();
    let policy = LibraryPolicyUpdate::new(
        "Lazy",
        "title_layer",
        "basic",
        "on_browse",
        "on_playback",
        true,
    )
    .unwrap();
    let library = LibraryRepository::new(&database)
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
    let fake = Arc::new(Mutex::new(FakeClients::default()));
    let app_state = state(&database, auth, Some(cipher()), Arc::clone(&fake));
    let router = build_router(app_state.clone());
    let token = login(router.clone(), "Admin").await;
    let (_, client, _) = send(
        &router,
        Method::POST,
        "/Admin/Downloads/Clients",
        &token,
        Some(json!({
            "Name": "NAS", "Kind": "Transmission", "BaseUrl": "http://nas.local:9091",
            "Enabled": true
        })),
    )
    .await;
    let (status, _, text) = send(
        &router,
        Method::POST,
        "/Admin/Downloads/Tasks",
        &token,
        Some(json!({
            "ClientId": client["Id"],
            "LibraryId": library.library_id().as_uuid(),
            "StorageRootId": library.root_id().as_uuid(),
            "RelativePath": "Not Created Yet",
            "MagnetUri": MAGNET,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    fake.lock().unwrap().torrents.get_mut(HASH).unwrap().1 = 1.0;
    app_state.poll_downloads_once().await.unwrap();
    let (_, tasks, _) = send(&router, Method::GET, "/Admin/Downloads/Tasks", &token, None).await;
    assert_eq!(tasks["Items"][0]["State"], "Failed");
    assert_eq!(tasks["Items"][0]["Problem"], "PathUnavailable");
}
