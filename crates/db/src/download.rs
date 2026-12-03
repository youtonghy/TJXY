//! Persistence for configured download clients and the torrents TJXY submitted to them.
//!
//! Magnet links and torrent files are never stored: they can carry private tracker passkeys.
//! A task is identified by its client and v1 info-hash.

use chrono::{DateTime, Utc};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbErr, QueryResult, SqlErr,
    TransactionTrait,
    sea_query::{Alias, Expr, Order, Query},
};
use thiserror::Error;
use tjxy_credentials::{CredentialEnvelope, SealedCredential};
use uuid::Uuid;

/// Associated-data label for sealed download client passwords.
pub const DOWNLOAD_CLIENT_CREDENTIAL_PROVIDER: &str = "download-client";

const CLIENTS: &str = "download_clients";
const TASKS: &str = "download_tasks";
const NAME_MAX_CHARS: usize = 128;
const BASE_URL_MAX_CHARS: usize = 2048;
const USERNAME_MAX_CHARS: usize = 256;
const PATH_MAX_CHARS: usize = 1024;
const TASK_NAME_MAX_CHARS: usize = 512;
const LABEL_MAX_CHARS: usize = 64;
const MAX_LIST_LIMIT: u64 = 500;
const CLIENT_KINDS: [&str; 2] = ["Transmission", "QBittorrent"];

/// Editable, non-secret fields of a download client.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadClientDraft {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub username: String,
    pub client_path_prefix: Option<String>,
    pub server_path_prefix: Option<String>,
    pub enabled: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadClientRecord {
    id: Uuid,
    draft: DownloadClientDraft,
    credential_id: Uuid,
    envelope: CredentialEnvelope,
    revision: i64,
    updated_at: DateTime<Utc>,
}

impl DownloadClientRecord {
    #[must_use]
    pub const fn id(&self) -> Uuid {
        self.id
    }

    #[must_use]
    pub const fn draft(&self) -> &DownloadClientDraft {
        &self.draft
    }

    #[must_use]
    pub const fn credential_id(&self) -> Uuid {
        self.credential_id
    }

    #[must_use]
    pub const fn envelope(&self) -> &CredentialEnvelope {
        &self.envelope
    }

    #[must_use]
    pub const fn revision(&self) -> i64 {
        self.revision
    }

    #[must_use]
    pub const fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }
}

#[derive(Debug, Error)]
pub enum DownloadRepositoryError {
    #[error("download client or task input is invalid")]
    InvalidInput,
    #[error("a download client with this name already exists")]
    NameConflict,
    #[error("download client changed since it was read")]
    RevisionConflict,
    #[error("download client credential identity changed")]
    CredentialIdentityConflict,
    #[error("download task already exists for this client and torrent")]
    DuplicateTask,
    #[error("download client is used by the BT download space")]
    ClientInUse,
    #[error("stored download client credential envelope is malformed")]
    InvalidStoredEnvelope,
    #[error("download repository database operation failed: {0}")]
    Database(#[from] DbErr),
    #[error("download repository rollback failed after {original}: {rollback}")]
    RollbackFailed { original: String, rollback: DbErr },
}

pub struct DownloadClientRepository<'connection> {
    database: &'connection DatabaseConnection,
}

impl<'connection> DownloadClientRepository<'connection> {
    #[must_use]
    pub const fn new(database: &'connection DatabaseConnection) -> Self {
        Self { database }
    }

    /// Lists every configured client ordered by name.
    ///
    /// # Errors
    ///
    /// Returns malformed envelope or database errors.
    pub async fn list(&self) -> Result<Vec<DownloadClientRecord>, DownloadRepositoryError> {
        let query = client_select()
            .order_by(Alias::new("name"), Order::Asc)
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(client_from_row)
            .collect()
    }

    /// Loads one client without decrypting its credential.
    ///
    /// # Errors
    ///
    /// Returns malformed envelope or database errors.
    pub async fn get(
        &self,
        id: Uuid,
    ) -> Result<Option<DownloadClientRecord>, DownloadRepositoryError> {
        get_client_on(self.database, id).await
    }

    /// Creates a client at revision 1.
    ///
    /// # Errors
    ///
    /// Returns validation, duplicate-name, or database errors.
    pub async fn create(
        &self,
        id: Uuid,
        draft: &DownloadClientDraft,
        sealed: &SealedCredential,
    ) -> Result<DownloadClientRecord, DownloadRepositoryError> {
        validate_draft(draft)?;
        validate_sealed(sealed)?;
        let now = Utc::now();
        let insert = Query::insert()
            .into_table(Alias::new(CLIENTS))
            .columns(
                [
                    "id",
                    "name",
                    "kind",
                    "base_url",
                    "username",
                    "client_path_prefix",
                    "server_path_prefix",
                    "enabled",
                    "credential_id",
                    "encrypted_payload",
                    "key_version",
                    "revision",
                    "created_at",
                    "updated_at",
                ]
                .map(Alias::new),
            )
            .values_panic([
                id.into(),
                draft.name.clone().into(),
                draft.kind.clone().into(),
                draft.base_url.clone().into(),
                draft.username.clone().into(),
                draft.client_path_prefix.clone().into(),
                draft.server_path_prefix.clone().into(),
                draft.enabled.into(),
                sealed.credential_id().into(),
                sealed.envelope().payload().to_vec().into(),
                sealed.envelope().key_version().into(),
                1_i64.into(),
                now.into(),
                now.into(),
            ])
            .to_owned();
        let result = self
            .database
            .execute(self.database.get_database_backend().build(&insert))
            .await;
        if is_unique_violation(result.as_ref().err()) {
            return Err(DownloadRepositoryError::NameConflict);
        }
        result?;
        get_client_on(self.database, id)
            .await?
            .ok_or(DownloadRepositoryError::RevisionConflict)
    }

    /// Updates one client guarded by its current revision.
    ///
    /// # Errors
    ///
    /// Returns validation, revision, credential identity, duplicate-name, or database errors.
    pub async fn update(
        &self,
        id: Uuid,
        draft: &DownloadClientDraft,
        sealed: &SealedCredential,
        expected_revision: i64,
    ) -> Result<DownloadClientRecord, DownloadRepositoryError> {
        validate_draft(draft)?;
        validate_sealed(sealed)?;
        if expected_revision <= 0 {
            return Err(DownloadRepositoryError::InvalidInput);
        }
        let transaction = self.database.begin().await?;
        let result = async {
            let current = get_client_on(&transaction, id)
                .await?
                .ok_or(DownloadRepositoryError::RevisionConflict)?;
            if current.revision != expected_revision {
                return Err(DownloadRepositoryError::RevisionConflict);
            }
            if current.credential_id != sealed.credential_id() {
                return Err(DownloadRepositoryError::CredentialIdentityConflict);
            }
            let update = Query::update()
                .table(Alias::new(CLIENTS))
                .value(Alias::new("name"), draft.name.clone())
                .value(Alias::new("kind"), draft.kind.clone())
                .value(Alias::new("base_url"), draft.base_url.clone())
                .value(Alias::new("username"), draft.username.clone())
                .value(
                    Alias::new("client_path_prefix"),
                    draft.client_path_prefix.clone(),
                )
                .value(
                    Alias::new("server_path_prefix"),
                    draft.server_path_prefix.clone(),
                )
                .value(Alias::new("enabled"), draft.enabled)
                .value(
                    Alias::new("encrypted_payload"),
                    sealed.envelope().payload().to_vec(),
                )
                .value(Alias::new("key_version"), sealed.envelope().key_version())
                .value(Alias::new("revision"), expected_revision + 1)
                .value(Alias::new("updated_at"), Utc::now())
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .and_where(Expr::col(Alias::new("revision")).eq(expected_revision))
                .to_owned();
            let result = transaction
                .execute(transaction.get_database_backend().build(&update))
                .await;
            if is_unique_violation(result.as_ref().err()) {
                return Err(DownloadRepositoryError::NameConflict);
            }
            if result?.rows_affected() != 1 {
                return Err(DownloadRepositoryError::RevisionConflict);
            }
            get_client_on(&transaction, id)
                .await?
                .ok_or(DownloadRepositoryError::RevisionConflict)
        }
        .await;
        finish(transaction, result).await
    }

    /// Deletes one client and its task history, guarded by revision.
    ///
    /// Returns `false` when the client does not exist.
    ///
    /// # Errors
    ///
    /// Returns revision conflict or database errors.
    pub async fn delete(
        &self,
        id: Uuid,
        expected_revision: i64,
    ) -> Result<bool, DownloadRepositoryError> {
        let transaction = self.database.begin().await?;
        let result = async {
            let Some(current) = get_client_on(&transaction, id).await? else {
                return Ok(false);
            };
            if current.revision != expected_revision {
                return Err(DownloadRepositoryError::RevisionConflict);
            }
            if crate::bt::client_in_use_on(&transaction, id).await? {
                return Err(DownloadRepositoryError::ClientInUse);
            }
            let backend = transaction.get_database_backend();
            // Explicit rather than relying on SQLite foreign-key enforcement being enabled.
            let tasks = Query::delete()
                .from_table(Alias::new(TASKS))
                .and_where(Expr::col(Alias::new("client_id")).eq(id))
                .to_owned();
            transaction.execute(backend.build(&tasks)).await?;
            let client = Query::delete()
                .from_table(Alias::new(CLIENTS))
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .and_where(Expr::col(Alias::new("revision")).eq(expected_revision))
                .to_owned();
            if transaction
                .execute(backend.build(&client))
                .await?
                .rows_affected()
                == 1
            {
                Ok(true)
            } else {
                Err(DownloadRepositoryError::RevisionConflict)
            }
        }
        .await;
        finish(transaction, result).await
    }
}

/// Lifecycle of a submitted torrent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadTaskState {
    /// Still downloading, or waiting for the client to report it.
    Downloading,
    /// Download finished and a library scan was queued.
    Completed,
    /// Download finished but the result could not be imported.
    Failed,
    /// The torrent disappeared from the client before finishing.
    Missing,
}

impl DownloadTaskState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Downloading => "Downloading",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Missing => "Missing",
        }
    }

    fn parse(value: &str) -> Result<Self, DownloadRepositoryError> {
        match value {
            "Downloading" => Ok(Self::Downloading),
            "Completed" => Ok(Self::Completed),
            "Failed" => Ok(Self::Failed),
            "Missing" => Ok(Self::Missing),
            _ => Err(DownloadRepositoryError::InvalidInput),
        }
    }
}

/// A torrent about to be recorded after the client accepted it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewDownloadTask {
    pub client_id: Uuid,
    pub library_id: Uuid,
    pub storage_root_id: Uuid,
    pub relative_path: String,
    pub info_hash: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DownloadTaskRecord {
    pub id: Uuid,
    pub client_id: Uuid,
    pub library_id: Uuid,
    pub storage_root_id: Uuid,
    pub relative_path: String,
    pub info_hash: String,
    pub name: String,
    pub state: DownloadTaskState,
    /// Short machine-readable problem code, never free-form client output.
    pub problem: Option<String>,
    pub client_state: Option<String>,
    pub progress_basis_points: i32,
    pub download_rate: i64,
    pub total_size: i64,
    pub scan_job_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// Latest observation for a task that is still downloading.
#[derive(Clone, Debug, PartialEq)]
pub struct DownloadTaskProgress {
    pub name: Option<String>,
    pub client_state: Option<String>,
    pub progress_basis_points: i32,
    pub download_rate: i64,
    pub total_size: i64,
    pub problem: Option<String>,
}

pub struct DownloadTaskRepository<'connection> {
    database: &'connection DatabaseConnection,
}

impl<'connection> DownloadTaskRepository<'connection> {
    #[must_use]
    pub const fn new(database: &'connection DatabaseConnection) -> Self {
        Self { database }
    }

    /// Records a newly submitted torrent.
    ///
    /// # Errors
    ///
    /// Returns [`DownloadRepositoryError::DuplicateTask`] when the client already has a task
    /// for this hash, or validation and database errors.
    pub async fn insert(
        &self,
        task: &NewDownloadTask,
    ) -> Result<DownloadTaskRecord, DownloadRepositoryError> {
        validate_path(&task.relative_path, true)?;
        validate_label(&task.name, TASK_NAME_MAX_CHARS)?;
        if task.info_hash.len() != 40
            || !task
                .info_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(DownloadRepositoryError::InvalidInput);
        }
        let id = Uuid::new_v4();
        let now = Utc::now();
        let insert = Query::insert()
            .into_table(Alias::new(TASKS))
            .columns(
                [
                    "id",
                    "client_id",
                    "library_id",
                    "storage_root_id",
                    "relative_path",
                    "info_hash",
                    "name",
                    "state",
                    "progress_basis_points",
                    "download_rate",
                    "total_size",
                    "created_at",
                    "updated_at",
                ]
                .map(Alias::new),
            )
            .values_panic([
                id.into(),
                task.client_id.into(),
                task.library_id.into(),
                task.storage_root_id.into(),
                task.relative_path.clone().into(),
                task.info_hash.clone().into(),
                task.name.clone().into(),
                DownloadTaskState::Downloading.as_str().into(),
                0_i32.into(),
                0_i64.into(),
                0_i64.into(),
                now.into(),
                now.into(),
            ])
            .to_owned();
        let result = self
            .database
            .execute(self.database.get_database_backend().build(&insert))
            .await;
        if is_unique_violation(result.as_ref().err()) {
            return Err(DownloadRepositoryError::DuplicateTask);
        }
        result?;
        self.get(id)
            .await?
            .ok_or(DownloadRepositoryError::DuplicateTask)
    }

    /// Loads one task.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn get(
        &self,
        id: Uuid,
    ) -> Result<Option<DownloadTaskRecord>, DownloadRepositoryError> {
        let query = task_select()
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .limit(1)
            .to_owned();
        self.database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
            .as_ref()
            .map(task_from_row)
            .transpose()
    }

    /// Finds the task for one client and info-hash.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn find_by_hash(
        &self,
        client_id: Uuid,
        info_hash: &str,
    ) -> Result<Option<DownloadTaskRecord>, DownloadRepositoryError> {
        let query = task_select()
            .and_where(Expr::col(Alias::new("client_id")).eq(client_id))
            .and_where(Expr::col(Alias::new("info_hash")).eq(info_hash))
            .limit(1)
            .to_owned();
        self.database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
            .as_ref()
            .map(task_from_row)
            .transpose()
    }

    /// Lists the newest tasks first.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn list(
        &self,
        limit: u64,
    ) -> Result<Vec<DownloadTaskRecord>, DownloadRepositoryError> {
        if limit == 0 || limit > MAX_LIST_LIMIT {
            return Err(DownloadRepositoryError::InvalidInput);
        }
        let query = task_select()
            .order_by(Alias::new("created_at"), Order::Desc)
            .order_by(Alias::new("id"), Order::Desc)
            .limit(limit)
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(task_from_row)
            .collect()
    }

    /// Lists tasks still being tracked.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn downloading(&self) -> Result<Vec<DownloadTaskRecord>, DownloadRepositoryError> {
        let query = task_select()
            .and_where(Expr::col(Alias::new("state")).eq(DownloadTaskState::Downloading.as_str()))
            .order_by(Alias::new("created_at"), Order::Asc)
            .to_owned();
        self.database
            .query_all(self.database.get_database_backend().build(&query))
            .await?
            .iter()
            .map(task_from_row)
            .collect()
    }

    /// Stores the latest progress of a task that is still downloading.
    ///
    /// Returns `false` when the task has already left the downloading state.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn record_progress(
        &self,
        id: Uuid,
        progress: &DownloadTaskProgress,
    ) -> Result<bool, DownloadRepositoryError> {
        if !(0..=10_000).contains(&progress.progress_basis_points) {
            return Err(DownloadRepositoryError::InvalidInput);
        }
        let mut update = Query::update();
        update
            .table(Alias::new(TASKS))
            .value(
                Alias::new("progress_basis_points"),
                progress.progress_basis_points,
            )
            .value(Alias::new("download_rate"), progress.download_rate.max(0))
            .value(Alias::new("total_size"), progress.total_size.max(0))
            .value(
                Alias::new("client_state"),
                progress
                    .client_state
                    .as_deref()
                    .map(|state| clip(state, LABEL_MAX_CHARS)),
            )
            .value(
                Alias::new("problem"),
                progress
                    .problem
                    .as_deref()
                    .map(|problem| clip(problem, LABEL_MAX_CHARS)),
            )
            .value(Alias::new("updated_at"), Utc::now());
        if let Some(name) = progress
            .name
            .as_deref()
            .map(|name| clip(name, TASK_NAME_MAX_CHARS))
            && !name.is_empty()
        {
            update.value(Alias::new("name"), name);
        }
        self.update_downloading(id, update).await
    }

    /// Flags every downloading task of one client with a problem, keeping its last progress.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn flag_client_problem(
        &self,
        client_id: Uuid,
        problem: &str,
    ) -> Result<u64, DownloadRepositoryError> {
        validate_label(problem, LABEL_MAX_CHARS)?;
        let update = Query::update()
            .table(Alias::new(TASKS))
            .value(Alias::new("problem"), problem)
            .value(Alias::new("download_rate"), 0_i64)
            .value(Alias::new("updated_at"), Utc::now())
            .and_where(Expr::col(Alias::new("client_id")).eq(client_id))
            .and_where(Expr::col(Alias::new("state")).eq(DownloadTaskState::Downloading.as_str()))
            .to_owned();
        Ok(self
            .database
            .execute(self.database.get_database_backend().build(&update))
            .await?
            .rows_affected())
    }

    /// Moves a downloading task to `Completed` with the queued scan job.
    ///
    /// Returns `false` if another worker already moved it, so callers never double-complete.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn mark_completed(
        &self,
        id: Uuid,
        scan_job_id: Uuid,
    ) -> Result<bool, DownloadRepositoryError> {
        let now = Utc::now();
        let mut update = Query::update();
        update
            .table(Alias::new(TASKS))
            .value(Alias::new("state"), DownloadTaskState::Completed.as_str())
            .value(Alias::new("scan_job_id"), scan_job_id)
            .value(Alias::new("progress_basis_points"), 10_000_i32)
            .value(Alias::new("download_rate"), 0_i64)
            .value(Alias::new("problem"), Option::<String>::None)
            .value(Alias::new("completed_at"), now)
            .value(Alias::new("updated_at"), now);
        self.update_downloading(id, update).await
    }

    /// Moves a downloading task to a terminal `Failed` or `Missing` state.
    ///
    /// # Errors
    ///
    /// Returns validation or database errors.
    pub async fn mark_terminal(
        &self,
        id: Uuid,
        state: DownloadTaskState,
        problem: &str,
    ) -> Result<bool, DownloadRepositoryError> {
        if !matches!(
            state,
            DownloadTaskState::Failed | DownloadTaskState::Missing
        ) {
            return Err(DownloadRepositoryError::InvalidInput);
        }
        validate_label(problem, LABEL_MAX_CHARS)?;
        let now = Utc::now();
        let mut update = Query::update();
        update
            .table(Alias::new(TASKS))
            .value(Alias::new("state"), state.as_str())
            .value(Alias::new("problem"), problem)
            .value(Alias::new("download_rate"), 0_i64)
            .value(Alias::new("completed_at"), now)
            .value(Alias::new("updated_at"), now);
        self.update_downloading(id, update).await
    }

    /// Deletes a task record.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub async fn delete(&self, id: Uuid) -> Result<bool, DownloadRepositoryError> {
        let delete = Query::delete()
            .from_table(Alias::new(TASKS))
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        Ok(self
            .database
            .execute(self.database.get_database_backend().build(&delete))
            .await?
            .rows_affected()
            == 1)
    }

    async fn update_downloading(
        &self,
        id: Uuid,
        mut update: sea_orm::sea_query::UpdateStatement,
    ) -> Result<bool, DownloadRepositoryError> {
        update
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .and_where(Expr::col(Alias::new("state")).eq(DownloadTaskState::Downloading.as_str()));
        Ok(self
            .database
            .execute(self.database.get_database_backend().build(&update))
            .await?
            .rows_affected()
            == 1)
    }
}

fn client_select() -> sea_orm::sea_query::SelectStatement {
    Query::select()
        .columns(
            [
                "id",
                "name",
                "kind",
                "base_url",
                "username",
                "client_path_prefix",
                "server_path_prefix",
                "enabled",
                "credential_id",
                "encrypted_payload",
                "key_version",
                "revision",
                "updated_at",
            ]
            .map(Alias::new),
        )
        .from(Alias::new(CLIENTS))
        .to_owned()
}

fn task_select() -> sea_orm::sea_query::SelectStatement {
    Query::select()
        .columns(
            [
                "id",
                "client_id",
                "library_id",
                "storage_root_id",
                "relative_path",
                "info_hash",
                "name",
                "state",
                "problem",
                "client_state",
                "progress_basis_points",
                "download_rate",
                "total_size",
                "scan_job_id",
                "created_at",
                "updated_at",
                "completed_at",
            ]
            .map(Alias::new),
        )
        .from(Alias::new(TASKS))
        .to_owned()
}

async fn get_client_on<Connection: ConnectionTrait>(
    connection: &Connection,
    id: Uuid,
) -> Result<Option<DownloadClientRecord>, DownloadRepositoryError> {
    let query = client_select()
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .limit(1)
        .to_owned();
    connection
        .query_one(connection.get_database_backend().build(&query))
        .await?
        .as_ref()
        .map(client_from_row)
        .transpose()
}

fn client_from_row(row: &QueryResult) -> Result<DownloadClientRecord, DownloadRepositoryError> {
    let envelope = CredentialEnvelope::from_parts(
        row.try_get("", "key_version")?,
        row.try_get("", "encrypted_payload")?,
    )
    .map_err(|_| DownloadRepositoryError::InvalidStoredEnvelope)?;
    Ok(DownloadClientRecord {
        id: row.try_get("", "id")?,
        draft: DownloadClientDraft {
            name: row.try_get("", "name")?,
            kind: row.try_get("", "kind")?,
            base_url: row.try_get("", "base_url")?,
            username: row.try_get("", "username")?,
            client_path_prefix: row.try_get("", "client_path_prefix")?,
            server_path_prefix: row.try_get("", "server_path_prefix")?,
            enabled: row.try_get("", "enabled")?,
        },
        credential_id: row.try_get("", "credential_id")?,
        envelope,
        revision: row.try_get("", "revision")?,
        updated_at: row.try_get("", "updated_at")?,
    })
}

fn task_from_row(row: &QueryResult) -> Result<DownloadTaskRecord, DownloadRepositoryError> {
    Ok(DownloadTaskRecord {
        id: row.try_get("", "id")?,
        client_id: row.try_get("", "client_id")?,
        library_id: row.try_get("", "library_id")?,
        storage_root_id: row.try_get("", "storage_root_id")?,
        relative_path: row.try_get("", "relative_path")?,
        info_hash: row.try_get("", "info_hash")?,
        name: row.try_get("", "name")?,
        state: DownloadTaskState::parse(&row.try_get::<String>("", "state")?)?,
        problem: row.try_get("", "problem")?,
        client_state: row.try_get("", "client_state")?,
        progress_basis_points: row.try_get("", "progress_basis_points")?,
        download_rate: row.try_get("", "download_rate")?,
        total_size: row.try_get("", "total_size")?,
        scan_job_id: row.try_get("", "scan_job_id")?,
        created_at: row.try_get("", "created_at")?,
        updated_at: row.try_get("", "updated_at")?,
        completed_at: row.try_get("", "completed_at")?,
    })
}

fn validate_draft(draft: &DownloadClientDraft) -> Result<(), DownloadRepositoryError> {
    validate_label(&draft.name, NAME_MAX_CHARS)?;
    if !CLIENT_KINDS.contains(&draft.kind.as_str())
        || draft.base_url.is_empty()
        || draft.base_url.chars().count() > BASE_URL_MAX_CHARS
        || draft.username.chars().count() > USERNAME_MAX_CHARS
        || draft.username.chars().any(char::is_control)
        || draft.client_path_prefix.is_some() != draft.server_path_prefix.is_some()
    {
        return Err(DownloadRepositoryError::InvalidInput);
    }
    for prefix in [&draft.client_path_prefix, &draft.server_path_prefix]
        .into_iter()
        .flatten()
    {
        validate_path(prefix, false)?;
    }
    Ok(())
}

fn validate_sealed(sealed: &SealedCredential) -> Result<(), DownloadRepositoryError> {
    if sealed.provider() == DOWNLOAD_CLIENT_CREDENTIAL_PROVIDER {
        Ok(())
    } else {
        Err(DownloadRepositoryError::InvalidInput)
    }
}

pub(crate) fn validate_label(value: &str, max_chars: usize) -> Result<(), DownloadRepositoryError> {
    if value.trim().is_empty()
        || value.trim() != value
        || value.chars().count() > max_chars
        || value.chars().any(char::is_control)
    {
        return Err(DownloadRepositoryError::InvalidInput);
    }
    Ok(())
}

fn validate_path(value: &str, allow_empty: bool) -> Result<(), DownloadRepositoryError> {
    if (!allow_empty && value.is_empty())
        || value.chars().count() > PATH_MAX_CHARS
        || value.chars().any(char::is_control)
    {
        return Err(DownloadRepositoryError::InvalidInput);
    }
    Ok(())
}

pub(crate) fn clip(value: &str, max_chars: usize) -> String {
    value
        .chars()
        .filter(|character| !character.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

pub(crate) fn is_unique_violation(error: Option<&DbErr>) -> bool {
    error
        .and_then(DbErr::sql_err)
        .is_some_and(|error| matches!(error, SqlErr::UniqueConstraintViolation(_)))
}

async fn finish<T>(
    transaction: DatabaseTransaction,
    result: Result<T, DownloadRepositoryError>,
) -> Result<T, DownloadRepositoryError> {
    match result {
        Ok(value) => {
            transaction.commit().await?;
            Ok(value)
        }
        Err(original) => match transaction.rollback().await {
            Ok(()) => Err(original),
            Err(rollback) => Err(DownloadRepositoryError::RollbackFailed {
                original: original.to_string(),
                rollback,
            }),
        },
    }
}
