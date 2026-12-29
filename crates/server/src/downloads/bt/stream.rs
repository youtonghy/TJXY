//! Range streaming of BT files, including files that are still downloading.
//!
//! A downloading file is served only up to the end of the contiguous downloaded run that starts
//! at the requested offset, as reported by the client's piece map. When the requested offset is
//! not downloaded yet the request waits briefly, then asks the player to retry. The download
//! endpoint serves completed files only, as attachments named like the user's drive entry. Every
//! response body counts the bytes it actually sends as the viewer's streaming traffic.

use std::{
    io::SeekFrom,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::{Path as AxumPath, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use sha2::{Digest as _, Sha256};
use tjxy_db::{BtFileRecord, BtRepository, BtTorrentRecord, BtTorrentState};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use super::{
    CONTENT_CACHE_AGE, bt_error_response, content_type, percent_encode, traffic::CountingStream,
};
use crate::{
    AppState, auth,
    downloads::{DownloadService, DownloadServiceError},
    stream,
};

/// How long a request for a part that is not downloaded yet waits before giving up.
const WAIT_LIMIT: Duration = Duration::from_secs(10);
const WAIT_STEP: Duration = Duration::from_secs(1);
const RETRY_AFTER_SECONDS: &str = "5";
/// Upper bound on each BT streaming read buffer, matching regular local media chunks.
const MAX_STREAM_CHUNK_BYTES: usize = 64 * 1024;
/// Names download clients give files that are still incomplete.
const PARTIAL_SUFFIXES: [&str; 2] = [".part", ".!qB"];

struct OpenedBtFile {
    file: tokio::fs::File,
    /// Full size of the file once downloaded.
    size: u64,
    /// Bytes from the start that can be read now.
    available: u64,
    etag: String,
    content_type: &'static str,
    /// The torrent is still downloading.
    partial: bool,
}

impl DownloadService {
    async fn bt_open(
        &self,
        file: &BtFileRecord,
        torrent: &BtTorrentRecord,
    ) -> Result<OpenedBtFile, DownloadServiceError> {
        let partial = torrent.state == BtTorrentState::Downloading;
        let folder = Path::new(&torrent.root_path).join(&torrent.info_hash);
        let mut candidates = vec![PathBuf::from(&file.relative_path)];
        if partial {
            candidates.extend(
                PARTIAL_SUFFIXES
                    .iter()
                    .map(|suffix| PathBuf::from(format!("{}{suffix}", file.relative_path))),
            );
        }
        let opened = tokio::task::spawn_blocking(move || {
            let mut last_error = std::io::Error::from(std::io::ErrorKind::NotFound);
            for candidate in candidates {
                match tjxy_storage_filesystem::open_file_beneath(&folder, &candidate) {
                    Ok(handle) => {
                        let metadata = handle.metadata()?;
                        return Ok((handle, metadata));
                    }
                    Err(error) => last_error = error,
                }
            }
            Err(last_error)
        })
        .await
        .map_err(|_| DownloadServiceError::BtFileUnavailable)?;
        let Ok((handle, metadata)) = opened else {
            return Err(DownloadServiceError::BtFileUnavailable);
        };
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_secs());
        let (size, available) = if partial {
            let size = u64::try_from(file.size).unwrap_or(0);
            let available = self
                .available_bytes(torrent, file, CONTENT_CACHE_AGE)
                .await
                .min(metadata.len());
            (size, available)
        } else {
            (metadata.len(), metadata.len())
        };
        Ok(OpenedBtFile {
            file: tokio::fs::File::from_std(handle),
            size,
            available,
            etag: format!("\"{}-{size}-{modified}\"", file.id.simple()),
            content_type: content_type(&file.relative_path),
            partial,
        })
    }

    /// Contiguous downloaded bytes from the start of a file of a downloading torrent.
    async fn available_bytes(
        &self,
        torrent: &BtTorrentRecord,
        file: &BtFileRecord,
        max_age: Duration,
    ) -> u64 {
        self.torrent_content(torrent, max_age)
            .await
            .and_then(|content| {
                content
                    .files
                    .iter()
                    .find(|candidate| candidate.path == file.relative_path)
                    .map(|candidate| content.readable_prefix(candidate))
            })
            .unwrap_or(0)
    }
}

pub(crate) async fn stream_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(file_id): AxumPath<Uuid>,
) -> Response {
    serve(state, headers, query, file_id, Mode::Get, false).await
}

pub(crate) async fn stream_head(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(file_id): AxumPath<Uuid>,
) -> Response {
    serve(state, headers, query, file_id, Mode::Head, false).await
}

pub(crate) async fn download_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(file_id): AxumPath<Uuid>,
) -> Response {
    serve(state, headers, query, file_id, Mode::Get, true).await
}

pub(crate) async fn download_head(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(file_id): AxumPath<Uuid>,
) -> Response {
    serve(state, headers, query, file_id, Mode::Head, true).await
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Get,
    Head,
}

async fn serve(
    state: AppState,
    headers: HeaderMap,
    raw_query: Option<String>,
    file_id: Uuid,
    mode: Mode,
    attachment: bool,
) -> Response {
    let head_only = mode == Mode::Head;
    let Some(service) = state.downloads.clone() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(mut query) = auth::request_query(raw_query.as_deref()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let user_id = if let Some(ticket) = query.remove("PlaybackTicket") {
        let digest: [u8; 32] = Sha256::digest(ticket.as_bytes()).into();
        match BtRepository::new(&service.database)
            .authorize_ticket(&digest, Utc::now(), file_id)
            .await
        {
            Ok(Some(user_id)) => user_id,
            Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
            Err(error) => return bt_error_response(&error.into()),
        }
    } else {
        let principal =
            match auth::authenticated_principal(&state, &headers, raw_query.as_deref()).await {
                Ok(principal) => principal,
                Err(response) => return response,
            };
        match service.require_access(&principal).await {
            Ok(user_id) => user_id,
            Err(error) => return bt_error_response(&error),
        }
    };
    let (file, torrent) = match service.bt().owned_file(user_id, file_id).await {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return bt_error_response(&error.into()),
    };
    if attachment && torrent.state != BtTorrentState::Completed {
        return bt_error_response(&DownloadServiceError::BtNotComplete);
    }
    let opened = match service.bt_open(&file, &torrent).await {
        Ok(opened) => opened,
        Err(error) => return bt_error_response(&error),
    };
    if opened.partial && !head_only {
        // Playback started outside the ticket flow still gets in-order downloading.
        service.enable_sequential(&torrent).await;
    }
    let request = RangeRequest {
        headers: &headers,
        head_only,
        user_id,
    };
    let mut response = respond(&service, opened, &torrent, &file, &request).await;
    if attachment && response.status().is_success() {
        let name = service
            .bt()
            .link_name(user_id, file_id)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| {
                file.relative_path
                    .rsplit('/')
                    .next()
                    .unwrap_or("download")
                    .to_owned()
            });
        if let Ok(value) = HeaderValue::from_str(&content_disposition(&name)) {
            response
                .headers_mut()
                .insert(header::CONTENT_DISPOSITION, value);
        }
    }
    response
}

/// `attachment` with an ASCII fallback name and the exact name in RFC 5987 form.
fn content_disposition(name: &str) -> String {
    let fallback = name
        .chars()
        .map(|character| {
            if character.is_ascii_graphic() && character != '"' && character != '\\'
                || character == ' '
            {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    format!(
        "attachment; filename=\"{fallback}\"; filename*=UTF-8''{}",
        percent_encode(name)
    )
}

struct RangeRequest<'a> {
    headers: &'a HeaderMap,
    head_only: bool,
    user_id: Uuid,
}

async fn respond(
    service: &DownloadService,
    opened: OpenedBtFile,
    torrent: &BtTorrentRecord,
    file_record: &BtFileRecord,
    request: &RangeRequest<'_>,
) -> Response {
    let OpenedBtFile {
        mut file,
        size,
        mut available,
        etag,
        content_type,
        partial,
    } = opened;
    let headers = request.headers;
    let use_range = headers
        .get(header::IF_RANGE)
        .is_none_or(|value| value.as_bytes() == etag.as_bytes());
    if size == 0 {
        if use_range && headers.contains_key(header::RANGE) {
            return stream::unsatisfied(0);
        }
        return stream::build_response(StatusCode::OK, 0, &etag, content_type, None, Body::empty());
    }
    let selected = if use_range {
        match stream::requested_range(headers, size) {
            Ok(range) => range,
            Err(()) => return stream::unsatisfied(size),
        }
    } else {
        None
    };
    if partial && request.head_only {
        // Tells the player the final size; the bytes arrive with ranged GETs.
        return stream::build_response(
            StatusCode::OK,
            size,
            &etag,
            content_type,
            None,
            Body::empty(),
        );
    }
    let (start, mut end_exclusive, mut status) = selected
        .map_or((0, size, StatusCode::OK), |(start, end)| {
            (start, end, StatusCode::PARTIAL_CONTENT)
        });
    if partial {
        if start >= available {
            let deadline = Instant::now() + WAIT_LIMIT;
            while start >= available && Instant::now() < deadline {
                tokio::time::sleep(WAIT_STEP).await;
                let on_disk = file.metadata().await.map_or(0, |metadata| metadata.len());
                available = service
                    .available_bytes(torrent, file_record, Duration::ZERO)
                    .await
                    .min(on_disk);
            }
            if start >= available {
                return not_yet_available();
            }
        }
        end_exclusive = end_exclusive.min(available);
        // Only part of the file exists, so even a plain GET gets a ranged answer.
        status = StatusCode::PARTIAL_CONTENT;
    }
    let length = end_exclusive - start;
    let content_range = (status == StatusCode::PARTIAL_CONTENT)
        .then(|| format!("bytes {start}-{}/{size}", end_exclusive - 1));
    if request.head_only {
        return stream::build_response(
            status,
            length,
            &etag,
            content_type,
            content_range.as_deref(),
            Body::empty(),
        );
    }
    if file.seek(SeekFrom::Start(start)).await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let body = CountingStream::new(
        ReaderStream::with_capacity(file.take(length), stream_chunk_capacity(length)),
        service.database.clone(),
        request.user_id,
    );
    stream::build_response(
        status,
        length,
        &etag,
        content_type,
        content_range.as_deref(),
        Body::from_stream(body),
    )
}

fn stream_chunk_capacity(length: u64) -> usize {
    usize::try_from(length)
        .unwrap_or(MAX_STREAM_CHUNK_BYTES)
        .clamp(1, MAX_STREAM_CHUNK_BYTES)
}

fn not_yet_available() -> Response {
    let mut response = bt_error_response(&DownloadServiceError::BtNotYetAvailable);
    response.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from_static(RETRY_AFTER_SECONDS),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_carry_a_safe_and_an_exact_file_name() {
        assert_eq!(
            content_disposition("Show \"1\".mkv"),
            "attachment; filename=\"Show _1_.mkv\"; filename*=UTF-8''Show%20%221%22.mkv"
        );
        assert_eq!(
            content_disposition("剧集.mkv"),
            "attachment; filename=\"__.mkv\"; filename*=UTF-8''%E5%89%A7%E9%9B%86.mkv"
        );
    }

    #[test]
    fn stream_chunk_capacity_scales_with_length_and_caps_at_sixty_four_kib() {
        assert_eq!(stream_chunk_capacity(0), 1);
        assert_eq!(stream_chunk_capacity(1), 1);
        assert_eq!(stream_chunk_capacity(512), 512);
        assert_eq!(stream_chunk_capacity(4_096), 4_096);
        assert_eq!(stream_chunk_capacity(65_536), MAX_STREAM_CHUNK_BYTES);
        assert_eq!(stream_chunk_capacity(1_048_576), MAX_STREAM_CHUNK_BYTES);
        assert_eq!(stream_chunk_capacity(u64::MAX), MAX_STREAM_CHUNK_BYTES);
    }
}
