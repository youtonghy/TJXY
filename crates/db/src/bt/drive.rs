//! Per-user cloud drive over the shared BT files.
//!
//! Every owner of a torrent gets drive entries for its files, laid out like the torrent's own
//! folders. Users create folders, rename, move and delete entries freely; all of that only
//! changes rows here. A file entry is a link to one row of `bt_files`, so the downloaded data is
//! never moved, renamed or deleted by a drive operation. Deleting a file entry records a drop so
//! the file is not linked again; once no user links to a file any more it is marked
//! unreferenced, and the cleanup deletes it from disk after the grace period.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use sea_orm::{
    ConnectionTrait, QueryResult, TransactionTrait,
    sea_query::{Alias, Expr, JoinType, Order, Query},
};
use uuid::Uuid;

use super::{
    BtFileRecord, BtRepository, BtRepositoryError, BtTorrentRecord, BtTorrentState, DROPS, FILES,
    NODES, OWNERS, POSITIONS, TICKETS, TORRENTS, clip, file_from_row, file_select, finish,
    is_unique_violation, torrent_select,
};

const NAME_MAX_CHARS: usize = 255;
const NODE_CHUNK: usize = 200;
/// Attempts at finding a free "name (n)" before giving up.
const MAX_NAME_SUFFIX: usize = 10_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BtNodeKind {
    Folder,
    File,
}

impl BtNodeKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "Folder",
            Self::File => "File",
        }
    }

    fn parse(value: &str) -> Result<Self, BtRepositoryError> {
        match value {
            "Folder" => Ok(Self::Folder),
            "File" => Ok(Self::File),
            _ => Err(BtRepositoryError::InvalidInput),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BtDriveNode {
    pub id: Uuid,
    pub user_id: Uuid,
    /// `None` is the top level of the drive.
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub kind: BtNodeKind,
    /// The downloaded file a file entry links to.
    pub file_id: Option<Uuid>,
    /// The torrent a file belongs to, or that created a folder.
    pub torrent_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A drive entry with what it links to.
#[derive(Clone, Debug, PartialEq)]
pub struct BtDriveEntry {
    pub node: BtDriveNode,
    /// For file entries: the linked file and its torrent.
    pub file: Option<(BtFileRecord, BtTorrentRecord)>,
}

/// A completed torrent nobody owns any more, waiting for the grace period to end.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BtCleanupTorrent {
    pub torrent_id: Uuid,
    pub name: String,
    pub info_hash: String,
    pub size: i64,
    pub released_at: DateTime<Utc>,
}

/// A file of an owned torrent that no user links to any more.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BtCleanupFile {
    pub file_id: Uuid,
    pub torrent_id: Uuid,
    pub torrent_name: String,
    pub relative_path: String,
    pub size: i64,
    pub unreferenced_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BtCleanupReport {
    pub torrents: Vec<BtCleanupTorrent>,
    pub files: Vec<BtCleanupFile>,
}

/// Files of one completed, still owned torrent that are due to be deleted from disk.
#[derive(Clone, Debug, PartialEq)]
pub struct BtPurgeBatch {
    pub torrent: BtTorrentRecord,
    pub files: Vec<BtFileRecord>,
}

impl BtRepository<'_> {
    /// Every entry of one user's drive with the file and torrent each file entry links to.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn drive_entries(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<BtDriveEntry>, BtRepositoryError> {
        let nodes = load_nodes(self.database, user_id).await?;
        let file_ids = nodes
            .iter()
            .filter_map(|node| node.file_id)
            .collect::<Vec<_>>();
        let mut files = HashMap::new();
        let mut torrent_ids = HashSet::new();
        for chunk in file_ids.chunks(NODE_CHUNK) {
            let query = file_select()
                .and_where(Expr::col(Alias::new("id")).is_in(chunk.iter().copied()))
                .to_owned();
            for row in self
                .database
                .query_all(self.database.get_database_backend().build(&query))
                .await?
            {
                let file = file_from_row(&row)?;
                torrent_ids.insert(file.torrent_id);
                files.insert(file.id, file);
            }
        }
        let mut torrents = HashMap::new();
        let torrent_ids = torrent_ids.into_iter().collect::<Vec<_>>();
        for chunk in torrent_ids.chunks(NODE_CHUNK) {
            let mut query = torrent_select()
                .and_where(Expr::col(Alias::new("id")).is_in(chunk.iter().copied()))
                .to_owned();
            for torrent in self.all(&mut query).await? {
                torrents.insert(torrent.id, torrent);
            }
        }
        Ok(nodes
            .into_iter()
            .map(|node| {
                let file = node.file_id.and_then(|file_id| {
                    let file = files.get(&file_id)?;
                    let torrent = torrents.get(&file.torrent_id)?;
                    Some((file.clone(), torrent.clone()))
                });
                BtDriveEntry { node, file }
            })
            .collect())
    }

    /// Ids of the files of one torrent this user links to.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn linked_file_ids(
        &self,
        user_id: Uuid,
        torrent_id: Uuid,
    ) -> Result<HashSet<Uuid>, BtRepositoryError> {
        let query = Query::select()
            .expr(Expr::col(Alias::new("file_id")))
            .from(Alias::new(NODES))
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
            .and_where(Expr::col(Alias::new("file_id")).is_not_null())
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(|row| Ok(row.try_get("", "file_id")?))
            .collect()
    }

    /// The name this user gave their link to a file.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn link_name(
        &self,
        user_id: Uuid,
        file_id: Uuid,
    ) -> Result<Option<String>, BtRepositoryError> {
        let query = Query::select()
            .expr(Expr::col(Alias::new("name")))
            .from(Alias::new(NODES))
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .and_where(Expr::col(Alias::new("file_id")).eq(file_id))
            .limit(1)
            .to_owned();
        self.database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
            .map(|row| Ok(row.try_get("", "name")?))
            .transpose()
    }

    /// Creates a folder in one user's drive.
    ///
    /// # Errors
    ///
    /// Returns [`BtRepositoryError::NameTaken`] when the folder already holds an entry with this
    /// name, `InvalidInput` for a bad name or parent, or database errors.
    pub async fn create_folder(
        &self,
        user_id: Uuid,
        parent_id: Option<Uuid>,
        name: &str,
    ) -> Result<BtDriveNode, BtRepositoryError> {
        let name = validate_name(name)?;
        let nodes = load_nodes(self.database, user_id).await?;
        if let Some(parent_id) = parent_id
            && !nodes
                .iter()
                .any(|node| node.id == parent_id && node.kind == BtNodeKind::Folder)
        {
            return Err(BtRepositoryError::InvalidInput);
        }
        if sibling_names(&nodes, parent_id, None).contains(&name) {
            return Err(BtRepositoryError::NameTaken);
        }
        let now = Utc::now();
        let node = BtDriveNode {
            id: Uuid::new_v4(),
            user_id,
            parent_id,
            name,
            kind: BtNodeKind::Folder,
            file_id: None,
            torrent_id: None,
            created_at: now,
            updated_at: now,
        };
        insert_nodes(self.database, &[(node.clone(), None)]).await?;
        Ok(node)
    }

    /// Renames an entry and/or moves it into another folder (`Some(None)` is the top level).
    ///
    /// # Errors
    ///
    /// Returns `InvalidInput` for an unknown entry, a bad name, a target that is not one of the
    /// user's folders, or a folder moved into itself; [`BtRepositoryError::NameTaken`] when the
    /// target folder already holds an entry with the name; or database errors.
    pub async fn update_node(
        &self,
        user_id: Uuid,
        node_id: Uuid,
        name: Option<&str>,
        parent_id: Option<Option<Uuid>>,
    ) -> Result<BtDriveNode, BtRepositoryError> {
        let nodes = load_nodes(self.database, user_id).await?;
        let current = nodes
            .iter()
            .find(|node| node.id == node_id)
            .cloned()
            .ok_or(BtRepositoryError::InvalidInput)?;
        let name = match name {
            Some(name) => validate_name(name)?,
            None => current.name.clone(),
        };
        let parent_id = parent_id.unwrap_or(current.parent_id);
        if let Some(target) = parent_id {
            if !nodes
                .iter()
                .any(|node| node.id == target && node.kind == BtNodeKind::Folder)
            {
                return Err(BtRepositoryError::InvalidInput);
            }
            let parents = nodes
                .iter()
                .map(|node| (node.id, node.parent_id))
                .collect::<HashMap<_, _>>();
            let mut cursor = Some(target);
            let mut steps = 0;
            while let Some(id) = cursor {
                if id == node_id || steps > nodes.len() {
                    return Err(BtRepositoryError::InvalidInput);
                }
                cursor = parents.get(&id).copied().flatten();
                steps += 1;
            }
        }
        if sibling_names(&nodes, parent_id, Some(node_id)).contains(&name) {
            return Err(BtRepositoryError::NameTaken);
        }
        let now = Utc::now();
        let update = Query::update()
            .table(Alias::new(NODES))
            .value(Alias::new("name"), name.clone())
            .value(Alias::new("parent_id"), parent_id)
            .value(Alias::new("updated_at"), now)
            .and_where(Expr::col(Alias::new("id")).eq(node_id))
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .to_owned();
        self.database
            .execute(self.database.get_database_backend().build(&update))
            .await?;
        Ok(BtDriveNode {
            name,
            parent_id,
            updated_at: now,
            ..current
        })
    }

    /// Deletes entries and everything inside deleted folders from one user's drive. Deleted
    /// file entries are remembered so the files are not linked again. Returns how many entries
    /// were deleted.
    ///
    /// # Errors
    ///
    /// Returns `InvalidInput` when an id is not one of the user's entries, or database errors.
    pub async fn delete_nodes(
        &self,
        user_id: Uuid,
        node_ids: &[Uuid],
    ) -> Result<usize, BtRepositoryError> {
        let transaction = self.database.begin().await?;
        let result = async {
            let nodes = load_nodes(&transaction, user_id).await?;
            let known = nodes.iter().map(|node| node.id).collect::<HashSet<_>>();
            if node_ids.is_empty() || node_ids.iter().any(|id| !known.contains(id)) {
                return Err(BtRepositoryError::InvalidInput);
            }
            let doomed = with_descendants(&nodes, node_ids);
            let files = nodes
                .iter()
                .filter(|node| doomed.contains(&node.id))
                .filter_map(|node| node.file_id)
                .collect::<Vec<_>>();
            let now = Utc::now();
            let backend = transaction.get_database_backend();
            for file_id in &files {
                let insert = Query::insert()
                    .into_table(Alias::new(DROPS))
                    .columns(["user_id", "file_id", "dropped_at"].map(Alias::new))
                    .values_panic([user_id.into(), (*file_id).into(), now.into()])
                    .to_owned();
                let inserted = transaction.execute(backend.build(&insert)).await;
                if !is_unique_violation(inserted.as_ref().err()) {
                    inserted?;
                }
            }
            for chunk in files.chunks(NODE_CHUNK) {
                for table in [TICKETS, POSITIONS] {
                    let delete = Query::delete()
                        .from_table(Alias::new(table))
                        .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
                        .and_where(Expr::col(Alias::new("file_id")).is_in(chunk.iter().copied()))
                        .to_owned();
                    transaction.execute(backend.build(&delete)).await?;
                }
            }
            let doomed = doomed.into_iter().collect::<Vec<_>>();
            delete_node_ids(&transaction, &doomed).await?;
            Ok(doomed.len())
        }
        .await;
        let deleted = finish(transaction, result).await?;
        self.sweep_references().await?;
        Ok(deleted)
    }

    /// Links every file of a torrent into the drive of each owner who neither links to it yet
    /// nor deleted it, recreating the torrent's folders. Safe to repeat; a concurrent run is
    /// retried once.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn materialize(&self, torrent_id: Uuid) -> Result<(), BtRepositoryError> {
        for attempt in 0..2 {
            let transaction = self.database.begin().await?;
            let result = materialize_on(&transaction, torrent_id).await;
            match finish(transaction, result).await {
                Ok(()) => break,
                Err(BtRepositoryError::Database(error))
                    if attempt == 0 && is_unique_violation(Some(&error)) => {}
                Err(error) => return Err(error),
            }
        }
        self.sweep_references().await
    }

    /// Links the files of torrents whose owners have no drive entries for them yet, for example
    /// torrents that existed before the drive did. Returns how many torrents were linked.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn backfill_drives(&self) -> Result<usize, BtRepositoryError> {
        let backend = self.database.get_database_backend();
        let mut linked = HashSet::new();
        let nodes = Query::select()
            .distinct()
            .columns(["user_id", "torrent_id"].map(Alias::new))
            .from(Alias::new(NODES))
            .and_where(Expr::col(Alias::new("torrent_id")).is_not_null())
            .to_owned();
        for row in self.database.query_all(backend.build(&nodes)).await? {
            linked.insert((
                row.try_get::<Uuid>("", "user_id")?,
                row.try_get::<Uuid>("", "torrent_id")?,
            ));
        }
        let drop = Alias::new("drop_row");
        let file = Alias::new("file");
        let drops = Query::select()
            .distinct()
            .expr_as(
                Expr::col((drop.clone(), Alias::new("user_id"))),
                Alias::new("user_id"),
            )
            .expr_as(
                Expr::col((file.clone(), Alias::new("torrent_id"))),
                Alias::new("torrent_id"),
            )
            .from_as(Alias::new(DROPS), drop.clone())
            .join_as(
                JoinType::InnerJoin,
                Alias::new(FILES),
                file.clone(),
                Expr::col((file, Alias::new("id"))).equals((drop, Alias::new("file_id"))),
            )
            .to_owned();
        for row in self.database.query_all(backend.build(&drops)).await? {
            linked.insert((
                row.try_get::<Uuid>("", "user_id")?,
                row.try_get::<Uuid>("", "torrent_id")?,
            ));
        }
        let with_files = Query::select()
            .distinct()
            .expr(Expr::col(Alias::new("torrent_id")))
            .from(Alias::new(FILES))
            .and_where(Expr::col(Alias::new("purged_at")).is_null())
            .to_owned();
        let with_files = self
            .database
            .query_all(backend.build(&with_files))
            .await?
            .iter()
            .map(|row| row.try_get::<Uuid>("", "torrent_id"))
            .collect::<Result<HashSet<_>, _>>()?;
        let owners = Query::select()
            .columns(["torrent_id", "user_id"].map(Alias::new))
            .from(Alias::new(OWNERS))
            .to_owned();
        let mut pending = HashSet::new();
        for row in self.database.query_all(backend.build(&owners)).await? {
            let torrent_id: Uuid = row.try_get("", "torrent_id")?;
            let user_id: Uuid = row.try_get("", "user_id")?;
            if with_files.contains(&torrent_id) && !linked.contains(&(user_id, torrent_id)) {
                pending.insert(torrent_id);
            }
        }
        for torrent_id in &pending {
            self.materialize(*torrent_id).await?;
        }
        Ok(pending.len())
    }

    /// Marks files nobody links to any more and completed torrents nobody owns any more with
    /// the time this was first noticed, and clears the mark when that changed back.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn sweep_references(&self) -> Result<(), BtRepositoryError> {
        let backend = self.database.get_database_backend();
        let now = Utc::now();
        let linked_files = || {
            Query::select()
                .expr(Expr::col(Alias::new("file_id")))
                .from(Alias::new(NODES))
                .and_where(Expr::col(Alias::new("file_id")).is_not_null())
                .to_owned()
        };
        let owned_torrents = || {
            Query::select()
                .expr(Expr::col(Alias::new("torrent_id")))
                .from(Alias::new(OWNERS))
                .to_owned()
        };
        let statements = [
            Query::update()
                .table(Alias::new(FILES))
                .value(Alias::new("unreferenced_at"), now)
                .and_where(Expr::col(Alias::new("unreferenced_at")).is_null())
                .and_where(Expr::col(Alias::new("purged_at")).is_null())
                .and_where(Expr::col(Alias::new("id")).not_in_subquery(linked_files()))
                .to_owned(),
            Query::update()
                .table(Alias::new(FILES))
                .value(Alias::new("unreferenced_at"), Option::<DateTime<Utc>>::None)
                .and_where(Expr::col(Alias::new("unreferenced_at")).is_not_null())
                .and_where(Expr::col(Alias::new("id")).in_subquery(linked_files()))
                .to_owned(),
            Query::update()
                .table(Alias::new(TORRENTS))
                .value(Alias::new("released_at"), now)
                .and_where(Expr::col(Alias::new("released_at")).is_null())
                .and_where(Expr::col(Alias::new("state")).ne(BtTorrentState::Removing.as_str()))
                .and_where(Expr::col(Alias::new("id")).not_in_subquery(owned_torrents()))
                .to_owned(),
            Query::update()
                .table(Alias::new(TORRENTS))
                .value(Alias::new("released_at"), Option::<DateTime<Utc>>::None)
                .and_where(Expr::col(Alias::new("released_at")).is_not_null())
                .and_where(Expr::col(Alias::new("id")).in_subquery(owned_torrents()))
                .to_owned(),
        ];
        for statement in statements {
            self.database.execute(backend.build(&statement)).await?;
        }
        Ok(())
    }

    /// What the cleanup will delete: completed torrents nobody owns and files of owned torrents
    /// nobody links to, oldest first.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn cleanup_report(&self) -> Result<BtCleanupReport, BtRepositoryError> {
        let mut released = torrent_select()
            .and_where(Expr::col(Alias::new("released_at")).is_not_null())
            .and_where(Expr::col(Alias::new("state")).ne(BtTorrentState::Removing.as_str()))
            .order_by(Alias::new("released_at"), Order::Asc)
            .to_owned();
        let torrents = self
            .all(&mut released)
            .await?
            .into_iter()
            .filter_map(|torrent| {
                Some(BtCleanupTorrent {
                    released_at: torrent.released_at?,
                    torrent_id: torrent.id,
                    name: torrent.name,
                    info_hash: torrent.info_hash,
                    size: torrent.total_size,
                })
            })
            .collect::<Vec<_>>();
        let released_ids = torrents
            .iter()
            .map(|torrent| torrent.torrent_id)
            .collect::<HashSet<_>>();
        let files = self.unreferenced_files(None).await?;
        let mut names = HashMap::new();
        let mut report = Vec::new();
        for file in files {
            if released_ids.contains(&file.torrent_id) {
                continue;
            }
            let Some(unreferenced_at) = file.unreferenced_at else {
                continue;
            };
            if let std::collections::hash_map::Entry::Vacant(entry) = names.entry(file.torrent_id) {
                entry.insert(self.get(file.torrent_id).await?.map(|torrent| torrent.name));
            }
            let Some(Some(torrent_name)) = names.get(&file.torrent_id) else {
                continue;
            };
            report.push(BtCleanupFile {
                file_id: file.id,
                torrent_id: file.torrent_id,
                torrent_name: torrent_name.clone(),
                relative_path: file.relative_path,
                size: file.size,
                unreferenced_at,
            });
        }
        Ok(BtCleanupReport {
            torrents,
            files: report,
        })
    }

    /// Unlinked files of completed, still owned torrents that became unreferenced at or before
    /// `cutoff`, grouped by torrent.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn purge_batches(
        &self,
        cutoff: DateTime<Utc>,
    ) -> Result<Vec<BtPurgeBatch>, BtRepositoryError> {
        let mut by_torrent = HashMap::<Uuid, Vec<BtFileRecord>>::new();
        for file in self.unreferenced_files(Some(cutoff)).await? {
            by_torrent.entry(file.torrent_id).or_default().push(file);
        }
        let mut batches = Vec::new();
        for (torrent_id, files) in by_torrent {
            let Some(torrent) = self.get(torrent_id).await? else {
                continue;
            };
            if torrent.state == BtTorrentState::Completed && torrent.released_at.is_none() {
                batches.push(BtPurgeBatch { torrent, files });
            }
        }
        batches.sort_by_key(|batch| batch.torrent.created_at);
        Ok(batches)
    }

    /// Marks one file deleted from disk, unless someone links to it again. Returns `false`
    /// when the file must be kept.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn claim_purge(&self, file_id: Uuid) -> Result<bool, BtRepositoryError> {
        let backend = self.database.get_database_backend();
        let update = Query::update()
            .table(Alias::new(FILES))
            .value(Alias::new("purged_at"), Utc::now())
            .and_where(Expr::col(Alias::new("id")).eq(file_id))
            .and_where(Expr::col(Alias::new("purged_at")).is_null())
            .and_where(
                Expr::col(Alias::new("id")).not_in_subquery(
                    Query::select()
                        .expr(Expr::col(Alias::new("file_id")))
                        .from(Alias::new(NODES))
                        .and_where(Expr::col(Alias::new("file_id")).eq(file_id))
                        .to_owned(),
                ),
            )
            .to_owned();
        if self
            .database
            .execute(backend.build(&update))
            .await?
            .rows_affected()
            != 1
        {
            return Ok(false);
        }
        for table in [TICKETS, POSITIONS, DROPS] {
            let delete = Query::delete()
                .from_table(Alias::new(table))
                .and_where(Expr::col(Alias::new("file_id")).eq(file_id))
                .to_owned();
            self.database.execute(backend.build(&delete)).await?;
        }
        Ok(true)
    }

    async fn unreferenced_files(
        &self,
        cutoff: Option<DateTime<Utc>>,
    ) -> Result<Vec<BtFileRecord>, BtRepositoryError> {
        let mut query = file_select()
            .and_where(Expr::col(Alias::new("purged_at")).is_null())
            .and_where(Expr::col(Alias::new("unreferenced_at")).is_not_null())
            .order_by(Alias::new("unreferenced_at"), Order::Asc)
            .to_owned();
        if let Some(cutoff) = cutoff {
            query.and_where(Expr::col(Alias::new("unreferenced_at")).lte(cutoff));
        }
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(file_from_row)
            .collect()
    }
}

/// Removes the drive entries one user (or every user) has for a torrent: file entries and the
/// record of deleted ones go, folders the torrent created go when empty and otherwise become
/// ordinary folders.
pub(super) async fn unlink_torrent<Connection: ConnectionTrait>(
    connection: &Connection,
    torrent_id: Uuid,
    user_id: Option<Uuid>,
) -> Result<(), BtRepositoryError> {
    let backend = connection.get_database_backend();
    let users = if let Some(user_id) = user_id {
        vec![user_id]
    } else {
        let query = Query::select()
            .distinct()
            .expr(Expr::col(Alias::new("user_id")))
            .from(Alias::new(NODES))
            .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
            .to_owned();
        connection
            .query_all(backend.build(&query))
            .await?
            .iter()
            .map(|row| row.try_get::<Uuid>("", "user_id"))
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut drops = Query::delete();
    drops
        .from_table(Alias::new(DROPS))
        .and_where(Expr::col(Alias::new("file_id")).in_subquery(super::file_ids(torrent_id)));
    if let Some(user_id) = user_id {
        drops.and_where(Expr::col(Alias::new("user_id")).eq(user_id));
    }
    connection.execute(backend.build(&drops)).await?;
    for user_id in users {
        let mut nodes = load_nodes(connection, user_id).await?;
        let files = nodes
            .iter()
            .filter(|node| node.kind == BtNodeKind::File && node.torrent_id == Some(torrent_id))
            .map(|node| node.id)
            .collect::<HashSet<_>>();
        nodes.retain(|node| !files.contains(&node.id));
        let mut removed = files.into_iter().collect::<Vec<_>>();
        // Empty folders the torrent created go, innermost first.
        loop {
            let parents = nodes
                .iter()
                .filter_map(|node| node.parent_id)
                .collect::<HashSet<_>>();
            let empty = nodes
                .iter()
                .filter(|node| {
                    node.kind == BtNodeKind::Folder
                        && node.torrent_id == Some(torrent_id)
                        && !parents.contains(&node.id)
                })
                .map(|node| node.id)
                .collect::<HashSet<_>>();
            if empty.is_empty() {
                break;
            }
            nodes.retain(|node| !empty.contains(&node.id));
            removed.extend(empty);
        }
        delete_node_ids(connection, &removed).await?;
        // Folders still holding the user's other entries stay as ordinary folders.
        let keep = Query::update()
            .table(Alias::new(NODES))
            .value(Alias::new("torrent_id"), Option::<Uuid>::None)
            .value(Alias::new("origin"), Option::<String>::None)
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
            .and_where(Expr::col(Alias::new("kind")).eq(BtNodeKind::Folder.as_str()))
            .to_owned();
        connection.execute(backend.build(&keep)).await?;
    }
    Ok(())
}

async fn materialize_on<Connection: ConnectionTrait>(
    connection: &Connection,
    torrent_id: Uuid,
) -> Result<(), BtRepositoryError> {
    let backend = connection.get_database_backend();
    let files = connection
        .query_all(
            backend.build(
                &file_select()
                    .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
                    .and_where(Expr::col(Alias::new("purged_at")).is_null())
                    .order_by(Alias::new("relative_path"), Order::Asc)
                    .to_owned(),
            ),
        )
        .await?
        .iter()
        .map(file_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    if files.is_empty() {
        return Ok(());
    }
    let owners = Query::select()
        .expr(Expr::col(Alias::new("user_id")))
        .from(Alias::new(OWNERS))
        .and_where(Expr::col(Alias::new("torrent_id")).eq(torrent_id))
        .to_owned();
    let owners = connection
        .query_all(backend.build(&owners))
        .await?
        .iter()
        .map(|row| row.try_get::<Uuid>("", "user_id"))
        .collect::<Result<Vec<_>, _>>()?;
    let now = Utc::now();
    for user_id in owners {
        let (nodes, origins) = load_nodes_with_origins(connection, user_id).await?;
        let drops = Query::select()
            .expr(Expr::col(Alias::new("file_id")))
            .from(Alias::new(DROPS))
            .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
            .and_where(Expr::col(Alias::new("file_id")).in_subquery(super::file_ids(torrent_id)))
            .to_owned();
        let mut skipped = connection
            .query_all(backend.build(&drops))
            .await?
            .iter()
            .map(|row| row.try_get::<Uuid>("", "file_id"))
            .collect::<Result<HashSet<_>, _>>()?;
        skipped.extend(nodes.iter().filter_map(|node| node.file_id));
        if files.iter().all(|file| skipped.contains(&file.id)) {
            continue;
        }
        let mut layout = Layout::new(&nodes, &origins, torrent_id);
        let mut inserts = Vec::new();
        for file in files.iter().filter(|file| !skipped.contains(&file.id)) {
            let segments = file.relative_path.split('/').collect::<Vec<_>>();
            let Some((file_name, folders)) = segments.split_last() else {
                continue;
            };
            let mut parent = None;
            let mut origin = String::new();
            for folder in folders {
                if !origin.is_empty() {
                    origin.push('/');
                }
                origin.push_str(folder);
                parent = Some(layout.folder(
                    user_id,
                    torrent_id,
                    parent,
                    folder,
                    &origin,
                    now,
                    &mut inserts,
                ));
            }
            inserts.push((
                BtDriveNode {
                    id: Uuid::new_v4(),
                    user_id,
                    parent_id: parent,
                    name: layout.claim(parent, file_name),
                    kind: BtNodeKind::File,
                    file_id: Some(file.id),
                    torrent_id: Some(torrent_id),
                    created_at: now,
                    updated_at: now,
                },
                None,
            ));
        }
        insert_nodes(connection, &inserts).await?;
    }
    Ok(())
}

/// Names in use per folder and the folders a torrent already created, while linking files.
struct Layout {
    taken: HashMap<Option<Uuid>, HashSet<String>>,
    folders: HashMap<String, Uuid>,
}

impl Layout {
    fn new(nodes: &[BtDriveNode], origins: &HashMap<Uuid, String>, torrent_id: Uuid) -> Self {
        let mut taken = HashMap::<Option<Uuid>, HashSet<String>>::new();
        let mut folders = HashMap::new();
        for node in nodes {
            taken
                .entry(node.parent_id)
                .or_default()
                .insert(node.name.clone());
            if node.kind == BtNodeKind::Folder
                && node.torrent_id == Some(torrent_id)
                && let Some(origin) = origins.get(&node.id)
            {
                folders.insert(origin.clone(), node.id);
            }
        }
        Self { taken, folders }
    }

    /// A free name in `parent` based on `wanted`, reserved for the caller.
    fn claim(&mut self, parent: Option<Uuid>, wanted: &str) -> String {
        let wanted = clip(&sanitize(wanted), NAME_MAX_CHARS);
        let taken = self.taken.entry(parent).or_default();
        let name = free_name(taken, &wanted);
        taken.insert(name.clone());
        name
    }

    /// The folder for `origin` (a folder path inside the torrent), created under `parent` and
    /// queued in `inserts` when this user's drive does not have it yet.
    #[allow(clippy::too_many_arguments)] // Every field of the new folder row.
    fn folder(
        &mut self,
        user_id: Uuid,
        torrent_id: Uuid,
        parent: Option<Uuid>,
        name: &str,
        origin: &str,
        now: DateTime<Utc>,
        inserts: &mut Vec<(BtDriveNode, Option<String>)>,
    ) -> Uuid {
        if let Some(id) = self.folders.get(origin) {
            return *id;
        }
        let node = BtDriveNode {
            id: Uuid::new_v4(),
            user_id,
            parent_id: parent,
            name: self.claim(parent, name),
            kind: BtNodeKind::Folder,
            file_id: None,
            torrent_id: Some(torrent_id),
            created_at: now,
            updated_at: now,
        };
        let id = node.id;
        self.folders.insert(origin.to_owned(), id);
        inserts.push((node, Some(origin.to_owned())));
        id
    }
}

fn free_name(taken: &HashSet<String>, wanted: &str) -> String {
    if !taken.contains(wanted) {
        return wanted.to_owned();
    }
    let (stem, extension) = match wanted.rfind('.') {
        Some(dot) if dot > 0 => (&wanted[..dot], &wanted[dot..]),
        _ => (wanted, ""),
    };
    for number in 2..MAX_NAME_SUFFIX {
        let candidate = format!("{stem} ({number}){extension}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    format!("{stem} ({}){extension}", Uuid::new_v4().simple())
}

/// Replaces characters a drive name may not contain.
fn sanitize(name: &str) -> String {
    let cleaned = name
        .chars()
        .map(|character| {
            if character == '/' || character == '\\' || character.is_control() {
                '_'
            } else {
                character
            }
        })
        .collect::<String>();
    match cleaned.trim() {
        "" | "." | ".." => "_".to_owned(),
        trimmed => trimmed.to_owned(),
    }
}

fn validate_name(name: &str) -> Result<String, BtRepositoryError> {
    let name = name.trim();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.chars().count() > NAME_MAX_CHARS
        || name
            .chars()
            .any(|character| character == '/' || character == '\\' || character.is_control())
    {
        return Err(BtRepositoryError::InvalidInput);
    }
    Ok(name.to_owned())
}

fn sibling_names(
    nodes: &[BtDriveNode],
    parent_id: Option<Uuid>,
    except: Option<Uuid>,
) -> HashSet<String> {
    nodes
        .iter()
        .filter(|node| node.parent_id == parent_id && Some(node.id) != except)
        .map(|node| node.name.clone())
        .collect()
}

/// The given entries and everything below them.
fn with_descendants(nodes: &[BtDriveNode], roots: &[Uuid]) -> HashSet<Uuid> {
    let mut children = HashMap::<Uuid, Vec<Uuid>>::new();
    for node in nodes {
        if let Some(parent) = node.parent_id {
            children.entry(parent).or_default().push(node.id);
        }
    }
    let mut found = HashSet::new();
    let mut pending = roots.to_vec();
    while let Some(id) = pending.pop() {
        if found.insert(id)
            && let Some(below) = children.get(&id)
        {
            pending.extend(below);
        }
    }
    found
}

async fn load_nodes<Connection: ConnectionTrait>(
    connection: &Connection,
    user_id: Uuid,
) -> Result<Vec<BtDriveNode>, BtRepositoryError> {
    Ok(load_nodes_with_origins(connection, user_id).await?.0)
}

/// One user's entries plus, for folders a torrent created, their path inside that torrent.
async fn load_nodes_with_origins<Connection: ConnectionTrait>(
    connection: &Connection,
    user_id: Uuid,
) -> Result<(Vec<BtDriveNode>, HashMap<Uuid, String>), BtRepositoryError> {
    let query = Query::select()
        .columns(
            [
                "id",
                "user_id",
                "parent_id",
                "name",
                "kind",
                "file_id",
                "torrent_id",
                "origin",
                "created_at",
                "updated_at",
            ]
            .map(Alias::new),
        )
        .from(Alias::new(NODES))
        .and_where(Expr::col(Alias::new("user_id")).eq(user_id))
        .order_by(Alias::new("name"), Order::Asc)
        .to_owned();
    let rows = connection
        .query_all(connection.get_database_backend().build(&query))
        .await?;
    let mut origins = HashMap::new();
    let nodes = rows
        .iter()
        .map(|row| {
            let node = node_from_row(row)?;
            if let Some(origin) = row.try_get::<Option<String>>("", "origin")? {
                origins.insert(node.id, origin);
            }
            Ok(node)
        })
        .collect::<Result<Vec<_>, BtRepositoryError>>()?;
    Ok((nodes, origins))
}

fn node_from_row(row: &QueryResult) -> Result<BtDriveNode, BtRepositoryError> {
    Ok(BtDriveNode {
        id: row.try_get("", "id")?,
        user_id: row.try_get("", "user_id")?,
        parent_id: row.try_get("", "parent_id")?,
        name: row.try_get("", "name")?,
        kind: BtNodeKind::parse(&row.try_get::<String>("", "kind")?)?,
        file_id: row.try_get("", "file_id")?,
        torrent_id: row.try_get("", "torrent_id")?,
        created_at: row.try_get("", "created_at")?,
        updated_at: row.try_get("", "updated_at")?,
    })
}

async fn insert_nodes<Connection: ConnectionTrait>(
    connection: &Connection,
    nodes: &[(BtDriveNode, Option<String>)],
) -> Result<(), BtRepositoryError> {
    for chunk in nodes.chunks(NODE_CHUNK) {
        let mut insert = Query::insert();
        insert.into_table(Alias::new(NODES)).columns(
            [
                "id",
                "user_id",
                "parent_id",
                "name",
                "kind",
                "file_id",
                "torrent_id",
                "origin",
                "created_at",
                "updated_at",
            ]
            .map(Alias::new),
        );
        for (node, origin) in chunk {
            insert.values_panic([
                node.id.into(),
                node.user_id.into(),
                node.parent_id.into(),
                node.name.clone().into(),
                node.kind.as_str().into(),
                node.file_id.into(),
                node.torrent_id.into(),
                origin.clone().into(),
                node.created_at.into(),
                node.updated_at.into(),
            ]);
        }
        connection
            .execute(connection.get_database_backend().build(&insert))
            .await?;
    }
    Ok(())
}

async fn delete_node_ids<Connection: ConnectionTrait>(
    connection: &Connection,
    ids: &[Uuid],
) -> Result<(), BtRepositoryError> {
    for chunk in ids.chunks(NODE_CHUNK) {
        let delete = Query::delete()
            .from_table(Alias::new(NODES))
            .and_where(Expr::col(Alias::new("id")).is_in(chunk.iter().copied()))
            .to_owned();
        connection
            .execute(connection.get_database_backend().build(&delete))
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_get_a_free_suffix_before_the_extension() {
        let taken = ["Show", "e01.mkv", "e01 (2).mkv"]
            .map(str::to_owned)
            .into_iter()
            .collect::<HashSet<_>>();
        assert_eq!(free_name(&taken, "Other"), "Other");
        assert_eq!(free_name(&taken, "Show"), "Show (2)");
        assert_eq!(free_name(&taken, "e01.mkv"), "e01 (3).mkv");
        assert_eq!(
            free_name(&HashSet::from([".hidden".to_owned()]), ".hidden"),
            ".hidden (2)"
        );
    }

    #[test]
    fn user_names_are_validated_and_torrent_names_sanitized() {
        assert_eq!(validate_name("  Movies ").unwrap(), "Movies");
        for name in ["", " ", ".", "..", "a/b", "a\\b", "tab\there"] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
        assert!(validate_name(&"x".repeat(NAME_MAX_CHARS + 1)).is_err());
        assert_eq!(sanitize("a\\b"), "a_b");
        assert_eq!(sanitize(".."), "_");
    }

    #[test]
    fn deleting_a_folder_takes_everything_below_it() {
        let now = Utc::now();
        let node = |id: u128, parent: Option<u128>| BtDriveNode {
            id: Uuid::from_u128(id),
            user_id: Uuid::nil(),
            parent_id: parent.map(Uuid::from_u128),
            name: id.to_string(),
            kind: BtNodeKind::Folder,
            file_id: None,
            torrent_id: None,
            created_at: now,
            updated_at: now,
        };
        let nodes = [
            node(1, None),
            node(2, Some(1)),
            node(3, Some(2)),
            node(4, None),
        ];
        let found = with_descendants(&nodes, &[Uuid::from_u128(1)]);
        assert_eq!(found.len(), 3);
        assert!(!found.contains(&Uuid::from_u128(4)));
    }
}
