use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use tjxy_download_client::{
    AddOutcome, DownloadClientConfig, DownloadClientError, DownloadClientFactory,
    DownloadClientKind, HttpDownloadClientFactory, IdentifiedTorrent, InfoHash, TorrentSource,
};
use zeroize::Zeroizing;

const HASH: &str = "c12fe1c06bba254a9dc9f519b335aa7c1367a88a";
const MAGNET: &str = "magnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a&dn=Show";

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

fn magnet() -> IdentifiedTorrent {
    IdentifiedTorrent::identify(TorrentSource::Magnet(MAGNET.into())).unwrap()
}

fn client(
    kind: DownloadClientKind,
    base_url: &str,
    password: &str,
) -> Arc<dyn tjxy_download_client::DownloadClient> {
    HttpDownloadClientFactory
        .create(
            DownloadClientConfig::new(kind, base_url, "admin", Zeroizing::new(password.into()))
                .unwrap(),
        )
        .unwrap()
}

#[derive(Default)]
struct TransmissionState {
    torrents: Vec<Value>,
    methods: Vec<String>,
}

async fn transmission_rpc(
    State(state): State<Arc<Mutex<TransmissionState>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        != Some("Basic YWRtaW46c2VjcmV0")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if headers
        .get("X-Transmission-Session-Id")
        .and_then(|value| value.to_str().ok())
        != Some("session-1")
    {
        return (
            StatusCode::CONFLICT,
            [("X-Transmission-Session-Id", "session-1")],
        )
            .into_response();
    }
    let request: Value = serde_json::from_slice(&body).unwrap();
    let method = request["method"].as_str().unwrap().to_owned();
    let arguments = &request["arguments"];
    let mut state = state.lock().unwrap();
    state.methods.push(method.clone());
    let result = match method.as_str() {
        "session-get" => json!({ "version": "4.0.6" }),
        "torrent-add" => {
            assert_eq!(arguments["filename"], MAGNET);
            assert_eq!(arguments["download-dir"], "/downloads/tv");
            let key = if state.torrents.is_empty() {
                "torrent-added"
            } else {
                "torrent-duplicate"
            };
            state.torrents.push(json!({
                "hashString": HASH,
                "name": "Show",
                "percentDone": 1.0,
                "leftUntilDone": 0,
                "sizeWhenDone": 1024,
                "rateDownload": 0,
                "status": 6,
                "error": 0,
                "downloadDir": "/downloads/tv",
                "metadataPercentComplete": 1.0
            }));
            json!({ key: { "hashString": HASH, "id": 1, "name": "Show" } })
        }
        "torrent-get" => {
            assert_eq!(arguments["ids"], json!([HASH]));
            json!({ "torrents": state.torrents.first().cloned().into_iter().collect::<Vec<_>>() })
        }
        "torrent-remove" => {
            assert_eq!(arguments["delete-local-data"], false);
            state.torrents.clear();
            json!({})
        }
        _ => return Json(json!({ "result": "method name not recognized" })).into_response(),
    };
    Json(json!({ "result": "success", "arguments": result })).into_response()
}

#[tokio::test]
async fn transmission_handshake_add_status_and_remove() {
    let state = Arc::new(Mutex::new(TransmissionState::default()));
    let base = serve(
        Router::new()
            .route("/transmission/rpc", post(transmission_rpc))
            .with_state(Arc::clone(&state)),
    )
    .await;
    let client = client(DownloadClientKind::Transmission, &base, "secret");

    client.test().await.unwrap();
    assert_eq!(
        client.add(&magnet(), "/downloads/tv").await.unwrap(),
        AddOutcome::Added
    );
    assert_eq!(
        client.add(&magnet(), "/downloads/tv").await.unwrap(),
        AddOutcome::AlreadyPresent
    );
    let statuses = client
        .statuses(&[InfoHash::from_hex(HASH).unwrap()])
        .await
        .unwrap();
    assert_eq!(statuses.len(), 1);
    assert!(statuses[0].complete);
    assert_eq!(statuses[0].save_path, "/downloads/tv");
    client
        .remove(InfoHash::from_hex(HASH).unwrap(), false)
        .await
        .unwrap();
    assert!(
        client
            .statuses(&[InfoHash::from_hex(HASH).unwrap()])
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn transmission_wrong_password_is_an_authentication_failure() {
    let state = Arc::new(Mutex::new(TransmissionState::default()));
    let base = serve(
        Router::new()
            .route("/transmission/rpc", post(transmission_rpc))
            .with_state(state),
    )
    .await;
    let error = client(DownloadClientKind::Transmission, &base, "wrong")
        .test()
        .await
        .unwrap_err();
    assert!(matches!(error, DownloadClientError::AuthenticationFailed));
}

#[derive(Default)]
struct QbState {
    torrents: Vec<Value>,
    logins: usize,
    deleted_with_files: Option<String>,
}

fn qb_authorized(headers: &HeaderMap) -> bool {
    headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        == Some("SID=abc")
}

async fn qb_login(State(state): State<Arc<Mutex<QbState>>>, body: String) -> Response {
    state.lock().unwrap().logins += 1;
    if body == "username=admin&password=secret" {
        ([(header::SET_COOKIE, "SID=abc; HttpOnly; path=/")], "Ok.").into_response()
    } else {
        "Fails.".into_response()
    }
}

async fn qb_version(headers: HeaderMap) -> Response {
    if !qb_authorized(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    "v5.0.2".into_response()
}

async fn qb_info(
    State(state): State<Arc<Mutex<QbState>>>,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if !qb_authorized(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    assert_eq!(query.get("hashes").map(String::as_str), Some(HASH));
    Json(state.lock().unwrap().torrents.clone()).into_response()
}

async fn qb_add(
    State(state): State<Arc<Mutex<QbState>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !qb_authorized(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("name=\"urls\"\r\n\r\nmagnet:?xt=urn:btih:"));
    assert!(text.contains("name=\"savepath\"\r\n\r\n/downloads/movies\r\n"));
    assert!(text.contains("name=\"autoTMM\"\r\n\r\nfalse\r\n"));
    state.lock().unwrap().torrents.push(json!({
        "hash": HASH,
        "name": "Show",
        "progress": 0.5,
        "dlspeed": 2048,
        "size": 4096,
        "amount_left": 2048,
        "state": "downloading",
        "save_path": "/downloads/movies"
    }));
    "Ok.".into_response()
}

async fn qb_delete(
    State(state): State<Arc<Mutex<QbState>>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !qb_authorized(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut state = state.lock().unwrap();
    state.deleted_with_files = Some(body);
    state.torrents.clear();
    StatusCode::OK.into_response()
}

fn qb_router(state: Arc<Mutex<QbState>>) -> Router {
    Router::new()
        .route("/api/v2/auth/login", post(qb_login))
        .route("/api/v2/app/version", get(qb_version))
        .route("/api/v2/torrents/info", get(qb_info))
        .route("/api/v2/torrents/add", post(qb_add))
        .route("/api/v2/torrents/delete", post(qb_delete))
        .with_state(state)
}

#[tokio::test]
async fn qbittorrent_login_add_status_and_remove_keep_files() {
    let state = Arc::new(Mutex::new(QbState::default()));
    let base = serve(qb_router(Arc::clone(&state))).await;
    let client = client(DownloadClientKind::QBittorrent, &base, "secret");

    client.test().await.unwrap();
    assert_eq!(
        client.add(&magnet(), "/downloads/movies").await.unwrap(),
        AddOutcome::Added
    );
    assert_eq!(
        client.add(&magnet(), "/downloads/movies").await.unwrap(),
        AddOutcome::AlreadyPresent
    );
    let statuses = client
        .statuses(&[InfoHash::from_hex(HASH).unwrap()])
        .await
        .unwrap();
    assert_eq!(statuses.len(), 1);
    assert!(!statuses[0].complete);
    assert!((statuses[0].progress - 0.5).abs() < f64::EPSILON);
    assert_eq!(statuses[0].download_rate, 2048);

    client
        .remove(InfoHash::from_hex(HASH).unwrap(), true)
        .await
        .unwrap();
    let state = state.lock().unwrap();
    assert_eq!(
        state.deleted_with_files.as_deref(),
        Some(format!("hashes={HASH}&deleteFiles=true").as_str())
    );
}

#[tokio::test]
async fn qbittorrent_rejected_login_is_an_authentication_failure() {
    let state = Arc::new(Mutex::new(QbState::default()));
    let base = serve(qb_router(state)).await;
    let error = client(DownloadClientKind::QBittorrent, &base, "wrong")
        .test()
        .await
        .unwrap_err();
    assert!(matches!(error, DownloadClientError::AuthenticationFailed));
}

#[tokio::test]
async fn unreachable_client_is_reported_without_details() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let error = client(
        DownloadClientKind::QBittorrent,
        &format!("http://{address}"),
        "secret",
    )
    .test()
    .await
    .unwrap_err();
    assert!(matches!(error, DownloadClientError::Unreachable));
}
