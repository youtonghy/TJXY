//! Protocol contracts for torrent control: pause, limits, file progress, sequential download.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tjxy_download_client::{
    DownloadClient, DownloadClientConfig, DownloadClientFactory, DownloadClientKind,
    HttpDownloadClientFactory, InfoHash, TransferLimits,
};
use zeroize::Zeroizing;

const HASH: &str = "c12fe1c06bba254a9dc9f519b335aa7c1367a88a";

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

fn client(kind: DownloadClientKind, base_url: &str) -> Arc<dyn DownloadClient> {
    HttpDownloadClientFactory
        .create(
            DownloadClientConfig::new(kind, base_url, "admin", Zeroizing::new("secret".into()))
                .unwrap(),
        )
        .unwrap()
}

fn hash() -> InfoHash {
    InfoHash::from_hex(HASH).unwrap()
}

#[derive(Default)]
struct TransmissionState {
    calls: Vec<(String, Value)>,
    /// `None` models a daemon older than 4.1 that ignores `sequentialDownload`.
    sequential: Option<bool>,
}

async fn transmission_rpc(
    State(state): State<Arc<Mutex<TransmissionState>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if headers.get("X-Transmission-Session-Id").is_none() {
        return (StatusCode::CONFLICT, [("X-Transmission-Session-Id", "s")]).into_response();
    }
    let request: Value = serde_json::from_slice(&body).unwrap();
    let method = request["method"].as_str().unwrap().to_owned();
    let arguments = request["arguments"].clone();
    let mut state = state.lock().unwrap();
    state.calls.push((method.clone(), arguments.clone()));
    let result = match method.as_str() {
        "torrent-stop" | "torrent-start" => json!({}),
        "torrent-set" => {
            if let Some(enabled) = arguments.get("sequentialDownload").and_then(Value::as_bool)
                && state.sequential.is_some()
            {
                state.sequential = Some(enabled);
            }
            json!({})
        }
        "torrent-get" => {
            let fields = arguments["fields"].as_array().unwrap();
            let mut torrent = json!({ "hashString": HASH });
            if fields.contains(&json!("pieces")) {
                // Two files of 150 and 250 bytes, piece size 100: pieces 0, 1, 3 are done.
                torrent["pieceSize"] = json!(100);
                torrent["pieceCount"] = json!(4);
                torrent["pieces"] = json!(STANDARD.encode([0b1101_0000]));
                torrent["files"] = json!([
                    { "name": "Show/a.mkv", "length": 150, "bytesCompleted": 150 },
                    { "name": "Show/b.mkv", "length": 250, "bytesCompleted": 150 },
                ]);
            }
            if let Some(sequential) = state.sequential {
                torrent["sequentialDownload"] = json!(sequential);
            }
            json!({ "torrents": [torrent] })
        }
        _ => return Json(json!({ "result": "method name not recognized" })).into_response(),
    };
    Json(json!({ "result": "success", "arguments": result })).into_response()
}

fn transmission(state: &Arc<Mutex<TransmissionState>>) -> Router {
    Router::new()
        .route("/transmission/rpc", post(transmission_rpc))
        .with_state(Arc::clone(state))
}

#[tokio::test]
async fn transmission_pause_limits_and_content() {
    let state = Arc::new(Mutex::new(TransmissionState::default()));
    let client = client(
        DownloadClientKind::Transmission,
        &serve(transmission(&state)).await,
    );

    client.set_paused(hash(), true).await.unwrap();
    client.set_paused(hash(), false).await.unwrap();
    client
        .set_limits(
            hash(),
            TransferLimits {
                download: Some(2_500),
                upload: None,
            },
        )
        .await
        .unwrap();
    {
        let state = state.lock().unwrap();
        let methods = state
            .calls
            .iter()
            .map(|(method, _)| method.as_str())
            .collect::<Vec<_>>();
        assert_eq!(methods, ["torrent-stop", "torrent-start", "torrent-set"]);
        let limits = &state.calls[2].1;
        assert_eq!(limits["downloadLimited"], true);
        assert_eq!(limits["downloadLimit"], 3);
        assert_eq!(limits["uploadLimited"], false);
    }

    let content = client.content(hash()).await.unwrap().unwrap();
    assert_eq!(content.piece_size, 100);
    assert_eq!(content.pieces, [true, true, false, true]);
    assert_eq!(content.files[1].path, "Show/b.mkv");
    assert_eq!(content.files[1].offset, Some(150));
    assert_eq!(content.files[1].first_piece, 1);
    assert_eq!(content.readable_prefix(&content.files[0]), 150);
    // b.mkv starts at byte 150; piece 2 (bytes 200..300) is missing.
    assert_eq!(content.readable_prefix(&content.files[1]), 50);
}

#[tokio::test]
async fn transmission_sequential_download_reports_support() {
    let old = Arc::new(Mutex::new(TransmissionState::default()));
    let client_old = client(
        DownloadClientKind::Transmission,
        &serve(transmission(&old)).await,
    );
    assert!(!client_old.set_sequential(hash(), true).await.unwrap());

    let new = Arc::new(Mutex::new(TransmissionState {
        sequential: Some(false),
        ..TransmissionState::default()
    }));
    let client_new = client(
        DownloadClientKind::Transmission,
        &serve(transmission(&new)).await,
    );
    assert!(client_new.set_sequential(hash(), true).await.unwrap());
    assert_eq!(new.lock().unwrap().sequential, Some(true));
}

#[derive(Default)]
struct QbState {
    /// qBittorrent 4.x has no `stop`/`start` endpoints.
    legacy: bool,
    posts: Vec<(String, String)>,
    seq_dl: bool,
    first_last: bool,
}

type Shared = Arc<Mutex<QbState>>;

async fn qb_login() -> Response {
    ([(header::SET_COOKIE, "SID=abc; path=/")], "Ok.").into_response()
}

fn qb_record(state: &Shared, path: &str, body: String) -> Response {
    let mut state = state.lock().unwrap();
    if state.legacy && matches!(path, "stop" | "start") {
        return StatusCode::NOT_FOUND.into_response();
    }
    assert!(body.starts_with(&format!("hashes={HASH}")), "{body}");
    match path {
        "toggleSequentialDownload" => state.seq_dl = !state.seq_dl,
        "toggleFirstLastPiecePrio" => state.first_last = !state.first_last,
        _ => {}
    }
    state.posts.push((path.to_owned(), body));
    StatusCode::OK.into_response()
}

fn qb_router(state: &Shared) -> Router {
    let mut router = Router::new().route("/api/v2/auth/login", post(qb_login));
    for path in [
        "stop",
        "start",
        "pause",
        "resume",
        "setDownloadLimit",
        "setUploadLimit",
        "toggleSequentialDownload",
        "toggleFirstLastPiecePrio",
    ] {
        router = router.route(
            &format!("/api/v2/torrents/{path}"),
            post(
                move |State(state): State<Shared>, body: String| async move {
                    qb_record(&state, path, body)
                },
            ),
        );
    }
    router
        .route(
            "/api/v2/torrents/info",
            get(|State(state): State<Shared>| async move {
                let state = state.lock().unwrap();
                Json(json!([{
                    "hash": HASH,
                    "state": "downloading",
                    "seq_dl": state.seq_dl,
                    "f_l_piece_prio": state.first_last,
                }]))
            }),
        )
        .route(
            "/api/v2/torrents/properties",
            get(|Query(query): Query<HashMap<String, String>>| async move {
                assert_eq!(query.get("hash").map(String::as_str), Some(HASH));
                Json(json!({ "piece_size": 100 }))
            }),
        )
        .route(
            "/api/v2/torrents/files",
            get(|| async {
                Json(json!([
                    { "index": 0, "name": "Show/a.mkv", "size": 150, "progress": 1.0, "piece_range": [0, 1] },
                    { "index": 1, "name": "Show/b.mkv", "size": 250, "progress": 0.6, "piece_range": [1, 3] },
                ]))
            }),
        )
        .route(
            "/api/v2/torrents/pieceStates",
            get(|| async { Json(json!([2, 2, 1, 2])) }),
        )
        .with_state(Arc::clone(state))
}

#[tokio::test]
async fn qbittorrent_v5_and_v4_pause_endpoints() {
    for legacy in [false, true] {
        let state = Arc::new(Mutex::new(QbState {
            legacy,
            ..QbState::default()
        }));
        let client = client(
            DownloadClientKind::QBittorrent,
            &serve(qb_router(&state)).await,
        );
        client.set_paused(hash(), true).await.unwrap();
        client.set_paused(hash(), false).await.unwrap();
        let posts = state
            .lock()
            .unwrap()
            .posts
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        if legacy {
            assert_eq!(posts, ["pause", "resume"]);
        } else {
            assert_eq!(posts, ["stop", "start"]);
        }
    }
}

#[tokio::test]
async fn qbittorrent_limits_content_and_sequential() {
    let state = Arc::new(Mutex::new(QbState::default()));
    let client = client(
        DownloadClientKind::QBittorrent,
        &serve(qb_router(&state)).await,
    );
    client
        .set_limits(
            hash(),
            TransferLimits {
                download: Some(1_048_576),
                upload: None,
            },
        )
        .await
        .unwrap();
    {
        let state = state.lock().unwrap();
        assert_eq!(
            state.posts[0],
            (
                "setDownloadLimit".to_owned(),
                format!("hashes={HASH}&limit=1048576")
            )
        );
        assert_eq!(
            state.posts[1],
            (
                "setUploadLimit".to_owned(),
                format!("hashes={HASH}&limit=0")
            )
        );
    }

    let content = client.content(hash()).await.unwrap().unwrap();
    assert_eq!(content.pieces, [true, true, false, true]);
    assert_eq!(content.files[1].first_piece, 1);
    assert_eq!(content.files[1].offset, None);
    assert_eq!(content.files[1].completed, 150);
    assert_eq!(content.readable_prefix(&content.files[0]), 150);
    // Offset unknown: only whole pieces after piece 1 count, and piece 2 is missing.
    assert_eq!(content.readable_prefix(&content.files[1]), 0);

    assert!(client.set_sequential(hash(), true).await.unwrap());
    assert!(client.set_sequential(hash(), true).await.unwrap());
    let state = state.lock().unwrap();
    assert!(state.seq_dl && state.first_last);
    // The second call saw both already on and did not toggle them back off.
    assert_eq!(
        state
            .posts
            .iter()
            .filter(|(path, _)| path.starts_with("toggle"))
            .count(),
        2
    );
}
