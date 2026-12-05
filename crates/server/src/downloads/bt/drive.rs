//! The user's cloud drive: browsing folders, creating folders, renaming, moving and deleting
//! entries, a storage breakdown, and download links. Every change only touches the database;
//! see the cleanup module for when data leaves the disk.

use std::collections::{HashMap, HashSet};

use axum::{
    Json,
    body::Bytes,
    extract::{Path as AxumPath, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest as _, Sha256};
use tjxy_db::{
    AuthenticatedPrincipal, BtDriveEntry, BtDriveNode, BtMediaKind, BtNodeKind,
    BtPlaybackTicketDraft, BtPosition, BtTorrentState,
};
use uuid::Uuid;

use super::{
    BtFileView, PositionDto, bt_error_response, json_body, new_ticket_secret, no_store,
    position_dto, user_service,
};
use crate::{
    AppState,
    downloads::{DownloadService, DownloadServiceError},
};

const DOWNLOAD_TICKET_LIFETIME: chrono::Duration = chrono::Duration::hours(1);
const MAX_BATCH: usize = 1_000;
const SPACE_TORRENTS: usize = 50;

/// What a file entry links to, with its current progress.
pub(crate) struct LinkedFile {
    file_id: Uuid,
    torrent_id: Uuid,
    torrent_name: String,
    torrent_state: BtTorrentState,
    media_kind: BtMediaKind,
    size: i64,
    completed: i64,
    available: i64,
    position: Option<BtPosition>,
}

pub(crate) struct DriveItem {
    node: BtDriveNode,
    /// Total size of the files inside a folder, or the file's size.
    size: i64,
    /// Entries directly inside a folder.
    children: usize,
    file: Option<LinkedFile>,
}

pub(crate) struct DriveListing {
    folder: Option<BtDriveNode>,
    path: Vec<BtDriveNode>,
    items: Vec<DriveItem>,
}

pub(crate) struct SpaceKind {
    kind: BtMediaKind,
    bytes: i64,
    files: usize,
}

pub(crate) struct SpaceTorrent {
    torrent_id: Uuid,
    name: String,
    state: BtTorrentState,
    bytes: i64,
    files: usize,
}

pub(crate) struct SpaceView {
    used_bytes: i64,
    quota_bytes: Option<i64>,
    exempt: bool,
    kinds: Vec<SpaceKind>,
    torrents: Vec<SpaceTorrent>,
}

impl DownloadService {
    /// One folder of the caller's drive (`None` is the top level) with sizes and progress.
    pub(crate) async fn bt_drive_list(
        &self,
        principal: &AuthenticatedPrincipal,
        parent_id: Option<Uuid>,
    ) -> Result<DriveListing, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let entries = self.bt().drive_entries(user_id).await?;
        let by_id = entries
            .iter()
            .map(|entry| (entry.node.id, entry))
            .collect::<HashMap<_, _>>();
        let folder = match parent_id {
            Some(id) => match by_id.get(&id) {
                Some(entry) if entry.node.kind == BtNodeKind::Folder => Some(entry.node.clone()),
                _ => return Err(DownloadServiceError::NotFound),
            },
            None => None,
        };
        let mut path = Vec::new();
        let mut cursor = folder.as_ref().and_then(|folder| folder.parent_id);
        while let Some(id) = cursor {
            let Some(entry) = by_id.get(&id) else { break };
            if path.len() > entries.len() {
                break;
            }
            path.push(entry.node.clone());
            cursor = entry.node.parent_id;
        }
        path.reverse();
        let totals = folder_totals(&entries);
        let children = entries
            .iter()
            .filter(|entry| entry.node.parent_id == parent_id)
            .collect::<Vec<_>>();
        let progress = self.progress_for(&children).await?;
        let mut positions = HashMap::new();
        for torrent_id in children
            .iter()
            .filter_map(|entry| entry.file.as_ref().map(|(_, torrent)| torrent.id))
            .collect::<HashSet<_>>()
        {
            for position in self.bt().positions(user_id, torrent_id).await? {
                positions.insert(position.file_id, position);
            }
        }
        let mut items = children
            .into_iter()
            .map(|entry| {
                let (size, count) = totals.get(&entry.node.id).copied().unwrap_or_default();
                let file = entry.file.as_ref().map(|(file, torrent)| {
                    let (completed, available) = progress
                        .get(&file.id)
                        .copied()
                        .unwrap_or((file.size, file.size));
                    LinkedFile {
                        file_id: file.id,
                        torrent_id: torrent.id,
                        torrent_name: torrent.name.clone(),
                        torrent_state: torrent.state,
                        media_kind: file.media_kind,
                        size: file.size,
                        completed,
                        available,
                        position: positions.get(&file.id).copied(),
                    }
                });
                DriveItem {
                    size: file.as_ref().map_or(size, |file| file.size),
                    children: count,
                    node: entry.node.clone(),
                    file,
                }
            })
            .collect::<Vec<_>>();
        items.sort_by(|left, right| {
            (left.node.kind != BtNodeKind::Folder)
                .cmp(&(right.node.kind != BtNodeKind::Folder))
                .then_with(|| natural_key(&left.node.name).cmp(&natural_key(&right.node.name)))
        });
        Ok(DriveListing {
            folder,
            path,
            items,
        })
    }

    /// Download progress of files in torrents that are still downloading, by file id.
    async fn progress_for(
        &self,
        entries: &[&BtDriveEntry],
    ) -> Result<HashMap<Uuid, (i64, i64)>, DownloadServiceError> {
        let mut torrents = HashMap::new();
        for entry in entries {
            if let Some((_, torrent)) = &entry.file
                && torrent.state == BtTorrentState::Downloading
            {
                torrents.insert(torrent.id, torrent.clone());
            }
        }
        let mut progress = HashMap::new();
        for torrent in torrents.values() {
            for BtFileView {
                record,
                completed,
                available,
            } in self.file_views(torrent).await?
            {
                progress.insert(record.id, (completed, available));
            }
        }
        Ok(progress)
    }

    /// Every folder of the caller's drive, for choosing where to move entries.
    pub(crate) async fn bt_drive_folders(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> Result<Vec<BtDriveNode>, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        Ok(self
            .bt()
            .drive_entries(user_id)
            .await?
            .into_iter()
            .filter(|entry| entry.node.kind == BtNodeKind::Folder)
            .map(|entry| entry.node)
            .collect())
    }

    pub(crate) async fn bt_create_folder(
        &self,
        principal: &AuthenticatedPrincipal,
        parent_id: Option<Uuid>,
        name: &str,
    ) -> Result<BtDriveNode, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        Ok(self.bt().create_folder(user_id, parent_id, name).await?)
    }

    pub(crate) async fn bt_update_node(
        &self,
        principal: &AuthenticatedPrincipal,
        node_id: Uuid,
        name: Option<&str>,
        destination: Destination,
    ) -> Result<BtDriveNode, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let parent_id = match destination {
            Destination::Unchanged => None,
            Destination::TopLevel => Some(None),
            Destination::Folder(id) => Some(Some(id)),
        };
        if name.is_none() && parent_id.is_none() {
            return Err(DownloadServiceError::InvalidInput);
        }
        Ok(self
            .bt()
            .update_node(user_id, node_id, name, parent_id)
            .await?)
    }

    pub(crate) async fn bt_delete_nodes(
        &self,
        principal: &AuthenticatedPrincipal,
        node_ids: &[Uuid],
    ) -> Result<usize, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        if node_ids.len() > MAX_BATCH {
            return Err(DownloadServiceError::InvalidInput);
        }
        let deleted = self.bt().delete_nodes(user_id, node_ids).await?;
        tracing::info!(user_id = %user_id, entries = deleted, "BT drive entries deleted");
        Ok(deleted)
    }

    /// What uses the caller's storage: by kind of file and by torrent, largest first.
    pub(crate) async fn bt_space(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> Result<SpaceView, DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let repository = self.bt();
        let entries = repository.drive_entries(user_id).await?;
        let mut kinds = HashMap::<&'static str, SpaceKind>::new();
        let mut torrents = HashMap::<Uuid, SpaceTorrent>::new();
        for (file, torrent) in entries.iter().filter_map(|entry| entry.file.as_ref()) {
            let kind = kinds.entry(file.media_kind.as_str()).or_insert(SpaceKind {
                kind: file.media_kind,
                bytes: 0,
                files: 0,
            });
            kind.bytes = kind.bytes.saturating_add(file.size.max(0));
            kind.files += 1;
            let entry = torrents.entry(torrent.id).or_insert_with(|| SpaceTorrent {
                torrent_id: torrent.id,
                name: torrent.name.clone(),
                state: torrent.state,
                bytes: 0,
                files: 0,
            });
            entry.bytes = entry.bytes.saturating_add(file.size.max(0));
            entry.files += 1;
        }
        // Torrents whose file list is not known yet count with their declared size.
        for torrent in repository.list_for_user(user_id, 500).await? {
            if torrent.state != BtTorrentState::Removing
                && !torrents.contains_key(&torrent.id)
                && repository.files(torrent.id).await?.is_empty()
            {
                torrents.insert(
                    torrent.id,
                    SpaceTorrent {
                        torrent_id: torrent.id,
                        name: torrent.name.clone(),
                        state: torrent.state,
                        bytes: torrent.total_size.max(0),
                        files: 0,
                    },
                );
            }
        }
        let mut kinds = kinds.into_values().collect::<Vec<_>>();
        kinds.sort_by_key(|kind| std::cmp::Reverse(kind.bytes));
        let mut torrents = torrents.into_values().collect::<Vec<_>>();
        torrents.sort_by_key(|torrent| std::cmp::Reverse(torrent.bytes));
        torrents.truncate(SPACE_TORRENTS);
        let exempt = principal.user().is_admin();
        Ok(SpaceView {
            used_bytes: repository.usage_for(user_id).await?.used_bytes,
            quota_bytes: if exempt {
                None
            } else {
                repository.quota_for(user_id).await?.quota_bytes
            },
            exempt,
            kinds,
            torrents,
        })
    }

    /// A short-lived link that downloads one completely downloaded file.
    pub(crate) async fn bt_issue_download_ticket(
        &self,
        principal: &AuthenticatedPrincipal,
        file_id: Uuid,
    ) -> Result<(String, DateTime<Utc>), DownloadServiceError> {
        let user_id = self.require_access(principal).await?;
        let auth_session_id = principal
            .session_id()
            .ok_or(DownloadServiceError::BtAccessDenied)?;
        let repository = self.bt();
        let Some((_, torrent)) = repository.owned_file(user_id, file_id).await? else {
            return Err(DownloadServiceError::NotFound);
        };
        if torrent.state != BtTorrentState::Completed {
            return Err(DownloadServiceError::BtNotComplete);
        }
        let secret = new_ticket_secret();
        let now = Utc::now();
        let expires_at = now + DOWNLOAD_TICKET_LIFETIME;
        repository
            .issue_ticket(&BtPlaybackTicketDraft {
                id: Uuid::new_v4(),
                auth_session_id,
                user_id,
                file_id,
                token_digest: Sha256::digest(secret.as_bytes()).into(),
                expires_at,
                created_at: now,
            })
            .await?;
        Ok((secret, expires_at))
    }
}

/// Size and entry count of every folder, counting files at any depth for the size.
fn folder_totals(entries: &[BtDriveEntry]) -> HashMap<Uuid, (i64, usize)> {
    let parents = entries
        .iter()
        .map(|entry| (entry.node.id, entry.node.parent_id))
        .collect::<HashMap<_, _>>();
    let mut totals = HashMap::<Uuid, (i64, usize)>::new();
    for entry in entries {
        if let Some(parent) = entry.node.parent_id {
            totals.entry(parent).or_default().1 += 1;
        }
        let Some((file, _)) = &entry.file else {
            continue;
        };
        let mut cursor = entry.node.parent_id;
        let mut steps = 0;
        while let Some(id) = cursor {
            let total = totals.entry(id).or_default();
            total.0 = total.0.saturating_add(file.size.max(0));
            cursor = parents.get(&id).copied().flatten();
            steps += 1;
            if steps > entries.len() {
                break;
            }
        }
    }
    totals
}

/// Sort key that orders "e2" before "e10".
fn natural_key(name: &str) -> Vec<(String, u64)> {
    let mut key = Vec::new();
    let mut text = String::new();
    let mut digits = String::new();
    for character in name.chars() {
        if character.is_ascii_digit() {
            digits.push(character);
        } else {
            if !digits.is_empty() {
                key.push((
                    std::mem::take(&mut text),
                    digits.parse().unwrap_or(u64::MAX),
                ));
                digits.clear();
            }
            text.extend(character.to_lowercase());
        }
    }
    key.push((text, digits.parse().unwrap_or(0)));
    key
}

// ---------------------------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------------------------

/// Where an update puts a drive entry.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Destination {
    /// The field was left out: the entry stays in its folder.
    #[default]
    Unchanged,
    /// An explicit `null`.
    TopLevel,
    Folder(Uuid),
}

/// Distinguishes a missing `ParentId` (the default) from an explicit `null`.
fn destination<'de, D>(deserializer: D) -> Result<Destination, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<Uuid>::deserialize(deserializer)
        .map(|parent| parent.map_or(Destination::TopLevel, Destination::Folder))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct FolderRequest {
    #[serde(default)]
    parent_id: Option<Uuid>,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct UpdateRequest {
    #[serde(default)]
    name: Option<String>,
    /// `null` moves the entry to the top level; leaving it out keeps the folder.
    #[serde(default, deserialize_with = "destination")]
    parent_id: Destination,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct DeleteRequest {
    ids: Vec<Uuid>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct FolderRefDto {
    id: Uuid,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct FolderDto {
    id: Uuid,
    parent_id: Option<Uuid>,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct NodeDto {
    id: Uuid,
    parent_id: Option<Uuid>,
    name: String,
    kind: &'static str,
    size: i64,
    child_count: usize,
    updated_at: DateTime<Utc>,
    file: Option<LinkedFileDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct LinkedFileDto {
    file_id: Uuid,
    torrent_id: Uuid,
    torrent_name: String,
    torrent_state: &'static str,
    media_kind: &'static str,
    /// Bytes downloaded so far.
    completed: i64,
    /// Bytes from the start of the file that can be played now.
    available: i64,
    playable: bool,
    /// The whole file is on disk and can be downloaded.
    downloadable: bool,
    position: Option<PositionDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct ListingDto {
    folder: Option<FolderRefDto>,
    path: Vec<FolderRefDto>,
    items: Vec<NodeDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct FolderListDto {
    items: Vec<FolderDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct DeletedDto {
    deleted: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SpaceKindDto {
    media_kind: &'static str,
    bytes: i64,
    files: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SpaceTorrentDto {
    torrent_id: Uuid,
    name: String,
    state: &'static str,
    bytes: i64,
    files: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SpaceDto {
    used_bytes: i64,
    quota_bytes: Option<i64>,
    exempt: bool,
    kinds: Vec<SpaceKindDto>,
    torrents: Vec<SpaceTorrentDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct DownloadTicketDto {
    download_url: String,
    expires_at: DateTime<Utc>,
}

fn node_dto(item: DriveItem) -> NodeDto {
    NodeDto {
        id: item.node.id,
        parent_id: item.node.parent_id,
        kind: item.node.kind.as_str(),
        name: item.node.name,
        size: item.size,
        child_count: item.children,
        updated_at: item.node.updated_at,
        file: item.file.map(|file| {
            let live = matches!(
                file.torrent_state,
                BtTorrentState::Completed | BtTorrentState::Downloading
            );
            LinkedFileDto {
                file_id: file.file_id,
                torrent_id: file.torrent_id,
                torrent_name: file.torrent_name,
                torrent_state: file.torrent_state.as_str(),
                media_kind: file.media_kind.as_str(),
                completed: file.completed,
                available: file.available,
                playable: live && file.media_kind != BtMediaKind::Other,
                downloadable: file.torrent_state == BtTorrentState::Completed,
                position: file.position.as_ref().map(position_dto),
            }
        }),
    }
}

fn plain_node_dto(node: BtDriveNode) -> NodeDto {
    node_dto(DriveItem {
        node,
        size: 0,
        children: 0,
        file: None,
    })
}

fn parent_query(query: Option<&str>) -> Result<Option<Uuid>, StatusCode> {
    let mut parameters = crate::auth::request_query(query).map_err(|()| StatusCode::BAD_REQUEST)?;
    match parameters.remove("ParentId").as_deref() {
        None | Some("") => Ok(None),
        Some(value) => Uuid::parse_str(value)
            .map(Some)
            .map_err(|_| StatusCode::BAD_REQUEST),
    }
}

/// `GET /Bt/Drive/Nodes?ParentId=`
pub(crate) async fn drive_nodes(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    let parent_id = match parent_query(query.as_deref()) {
        Ok(parent_id) => parent_id,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(match service.bt_drive_list(&principal, parent_id).await {
        Ok(listing) => Json(ListingDto {
            folder: listing.folder.map(|folder| FolderRefDto {
                id: folder.id,
                name: folder.name,
            }),
            path: listing
                .path
                .into_iter()
                .map(|folder| FolderRefDto {
                    id: folder.id,
                    name: folder.name,
                })
                .collect(),
            items: listing.items.into_iter().map(node_dto).collect(),
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

/// `GET /Bt/Drive/Folders`
pub(crate) async fn drive_folders(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_drive_folders(&principal).await {
        Ok(folders) => Json(FolderListDto {
            items: folders
                .into_iter()
                .map(|folder| FolderDto {
                    id: folder.id,
                    parent_id: folder.parent_id,
                    name: folder.name,
                })
                .collect(),
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

/// `POST /Bt/Drive/Folders`
pub(crate) async fn create_folder(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    let request: FolderRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(
        match service
            .bt_create_folder(&principal, request.parent_id, &request.name)
            .await
        {
            Ok(node) => (StatusCode::CREATED, Json(plain_node_dto(node))).into_response(),
            Err(error) => bt_error_response(&error),
        },
    )
}

/// `PATCH /Bt/Drive/Nodes/{id}`: rename and/or move.
pub(crate) async fn update_node(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
    body: Bytes,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    let request: UpdateRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(
        match service
            .bt_update_node(&principal, id, request.name.as_deref(), request.parent_id)
            .await
        {
            Ok(node) => Json(plain_node_dto(node)).into_response(),
            Err(error) => bt_error_response(&error),
        },
    )
}

/// `DELETE /Bt/Drive/Nodes/{id}`
pub(crate) async fn delete_node(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    AxumPath(id): AxumPath<Uuid>,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_delete_nodes(&principal, &[id]).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => bt_error_response(&error),
    })
}

/// `POST /Bt/Drive/Delete`: deletes several entries at once.
pub(crate) async fn delete_nodes(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    let request: DeleteRequest = match json_body(&headers, &body) {
        Ok(request) => request,
        Err(status) => return no_store(status.into_response()),
    };
    no_store(
        match service.bt_delete_nodes(&principal, &request.ids).await {
            Ok(deleted) => Json(DeletedDto { deleted }).into_response(),
            Err(error) => bt_error_response(&error),
        },
    )
}

/// `GET /Bt/Space`
pub(crate) async fn space(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, query.as_deref()));
    no_store(match service.bt_space(&principal).await {
        Ok(view) => Json(SpaceDto {
            used_bytes: view.used_bytes,
            quota_bytes: view.quota_bytes,
            exempt: view.exempt,
            kinds: view
                .kinds
                .into_iter()
                .map(|kind| SpaceKindDto {
                    media_kind: kind.kind.as_str(),
                    bytes: kind.bytes,
                    files: kind.files,
                })
                .collect(),
            torrents: view
                .torrents
                .into_iter()
                .map(|torrent| SpaceTorrentDto {
                    torrent_id: torrent.torrent_id,
                    name: torrent.name,
                    state: torrent.state.as_str(),
                    bytes: torrent.bytes,
                    files: torrent.files,
                })
                .collect(),
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    })
}

/// `POST /Bt/Files/{id}/DownloadTicket`. Header authentication only: the ticket replaces the
/// token in the download link.
pub(crate) async fn issue_download_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(file_id): AxumPath<Uuid>,
) -> Response {
    let (service, principal) = service_or_return!(user_service(&state, &headers, None));
    let mut response = match service.bt_issue_download_ticket(&principal, file_id).await {
        Ok((secret, expires_at)) => Json(DownloadTicketDto {
            download_url: format!("/Bt/Files/{file_id}/Download?PlaybackTicket={secret}"),
            expires_at,
        })
        .into_response(),
        Err(error) => bt_error_response(&error),
    };
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    no_store(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_sort_naturally() {
        let mut names = ["e10.mkv", "E2.mkv", "e1.mkv", "a"];
        names.sort_by_key(|name| natural_key(name));
        assert_eq!(names, ["a", "e1.mkv", "E2.mkv", "e10.mkv"]);
    }

    #[test]
    fn a_missing_parent_differs_from_null() {
        let keep: UpdateRequest = serde_json::from_str(r#"{"Name":"x"}"#).unwrap();
        assert_eq!(keep.parent_id, Destination::Unchanged);
        let top: UpdateRequest = serde_json::from_str(r#"{"ParentId":null}"#).unwrap();
        assert_eq!(top.parent_id, Destination::TopLevel);
        let id = Uuid::new_v4();
        let into: UpdateRequest =
            serde_json::from_str(&format!(r#"{{"ParentId":"{id}"}}"#)).unwrap();
        assert_eq!(into.parent_id, Destination::Folder(id));
    }
}
