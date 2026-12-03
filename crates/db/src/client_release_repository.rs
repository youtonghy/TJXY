//! The single release repository that client packages are synchronized from. The access token is
//! stored only as an encrypted credential envelope.

use chrono::{DateTime, Utc};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbErr, QueryResult,
    sea_query::{Alias, Expr, Query},
};
use thiserror::Error;
use tjxy_credentials::{CredentialEnvelope, SealedCredential};
use uuid::Uuid;

const TABLE: &str = "client_release_repository";
const MAX_URL_CHARS: usize = 2048;
const MAX_ERROR_CHARS: usize = 512;
const MAX_VERSION_CHARS: usize = 64;
const COLUMNS: [&str; 12] = [
    "repository_url",
    "enabled",
    "credential_id",
    "encrypted_payload",
    "key_version",
    "revision",
    "last_checked_at",
    "last_status",
    "last_error",
    "last_version",
    "updated_at",
    "id",
];

/// The row is a singleton, so its key is fixed.
const SINGLETON_ID: Uuid = Uuid::nil();

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientReleaseRepositoryConfig {
    repository_url: String,
    enabled: bool,
    credential_id: Uuid,
    envelope: CredentialEnvelope,
    revision: i64,
    last_checked_at: Option<DateTime<Utc>>,
    last_status: Option<String>,
    last_error: Option<String>,
    last_version: Option<String>,
}

impl ClientReleaseRepositoryConfig {
    #[must_use]
    pub fn repository_url(&self) -> &str {
        &self.repository_url
    }

    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.enabled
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
    pub const fn last_checked_at(&self) -> Option<DateTime<Utc>> {
        self.last_checked_at
    }

    /// `succeeded` or `failed` once a synchronization has finished.
    #[must_use]
    pub fn last_status(&self) -> Option<&str> {
        self.last_status.as_deref()
    }

    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Version of the repository release seen by the last successful synchronization.
    #[must_use]
    pub fn last_version(&self) -> Option<&str> {
        self.last_version.as_deref()
    }
}

/// Result of one synchronization pass, recorded for administrators.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientReleaseSyncOutcome {
    Succeeded { version: Option<String> },
    Failed { error: String },
}

pub struct ClientReleaseRepositoryStore<'connection> {
    database: &'connection DatabaseConnection,
}

impl<'connection> ClientReleaseRepositoryStore<'connection> {
    #[must_use]
    pub const fn new(database: &'connection DatabaseConnection) -> Self {
        Self { database }
    }

    /// Loads the configured repository, if any.
    ///
    /// # Errors
    ///
    /// Returns a stored-value error for a malformed row or a database error when the query fails.
    pub async fn get(
        &self,
    ) -> Result<Option<ClientReleaseRepositoryConfig>, ClientReleaseRepositoryStoreError> {
        let query = Query::select()
            .columns(COLUMNS.map(Alias::new))
            .from(Alias::new(TABLE))
            .and_where(Expr::col(Alias::new("id")).eq(SINGLETON_ID))
            .to_owned();
        self.database
            .query_one(self.database.get_database_backend().build(&query))
            .await?
            .as_ref()
            .map(config_from_row)
            .transpose()
    }

    /// Creates or replaces the repository settings. `credential` replaces the stored token and is
    /// required when nothing is configured yet; `None` keeps the existing token.
    ///
    /// # Errors
    ///
    /// Returns a revision conflict when `expected_revision` does not match the stored settings
    /// (`None` expects none), an input error for invalid values, or a database error.
    pub async fn save(
        &self,
        expected_revision: Option<i64>,
        repository_url: &str,
        enabled: bool,
        credential: Option<&SealedCredential>,
    ) -> Result<ClientReleaseRepositoryConfig, ClientReleaseRepositoryStoreError> {
        if repository_url.is_empty() || repository_url.chars().count() > MAX_URL_CHARS {
            return Err(ClientReleaseRepositoryStoreError::InvalidInput);
        }
        let current = self.get().await?;
        let now = Utc::now();
        let backend = self.database.get_database_backend();
        let statement = match (current, expected_revision) {
            (None, None) => {
                let credential =
                    credential.ok_or(ClientReleaseRepositoryStoreError::InvalidInput)?;
                let insert = Query::insert()
                    .into_table(Alias::new(TABLE))
                    .columns(COLUMNS.map(Alias::new))
                    .values_panic([
                        repository_url.into(),
                        enabled.into(),
                        credential.credential_id().into(),
                        credential.envelope().payload().to_vec().into(),
                        credential.envelope().key_version().into(),
                        1_i64.into(),
                        Option::<DateTime<Utc>>::None.into(),
                        Option::<String>::None.into(),
                        Option::<String>::None.into(),
                        Option::<String>::None.into(),
                        now.into(),
                        SINGLETON_ID.into(),
                    ])
                    .to_owned();
                backend.build(&insert)
            }
            (Some(current), Some(expected)) if current.revision == expected => {
                let mut update = Query::update();
                update
                    .table(Alias::new(TABLE))
                    .value(Alias::new("repository_url"), repository_url)
                    .value(Alias::new("enabled"), enabled)
                    .value(Alias::new("revision"), expected + 1)
                    .value(Alias::new("updated_at"), now)
                    .and_where(Expr::col(Alias::new("id")).eq(SINGLETON_ID))
                    .and_where(Expr::col(Alias::new("revision")).eq(expected));
                if let Some(credential) = credential {
                    update
                        .value(Alias::new("credential_id"), credential.credential_id())
                        .value(
                            Alias::new("encrypted_payload"),
                            credential.envelope().payload().to_vec(),
                        )
                        .value(
                            Alias::new("key_version"),
                            credential.envelope().key_version(),
                        );
                }
                if current.repository_url != repository_url {
                    // History of another repository does not describe this one.
                    update
                        .value(Alias::new("last_checked_at"), Option::<DateTime<Utc>>::None)
                        .value(Alias::new("last_status"), Option::<String>::None)
                        .value(Alias::new("last_error"), Option::<String>::None)
                        .value(Alias::new("last_version"), Option::<String>::None);
                }
                backend.build(&update)
            }
            _ => return Err(ClientReleaseRepositoryStoreError::RevisionConflict),
        };
        let result = self.database.execute(statement).await;
        if result
            .as_ref()
            .err()
            .and_then(DbErr::sql_err)
            .is_some_and(|error| matches!(error, sea_orm::SqlErr::UniqueConstraintViolation(_)))
        {
            return Err(ClientReleaseRepositoryStoreError::RevisionConflict);
        }
        if result?.rows_affected() == 0 {
            return Err(ClientReleaseRepositoryStoreError::RevisionConflict);
        }
        self.get()
            .await?
            .ok_or(ClientReleaseRepositoryStoreError::RevisionConflict)
    }

    /// Removes the repository settings, keeping releases already imported.
    ///
    /// # Errors
    ///
    /// Returns a revision conflict when the settings changed or do not exist, or a database error.
    pub async fn delete(
        &self,
        expected_revision: i64,
    ) -> Result<(), ClientReleaseRepositoryStoreError> {
        let statement = Query::delete()
            .from_table(Alias::new(TABLE))
            .and_where(Expr::col(Alias::new("id")).eq(SINGLETON_ID))
            .and_where(Expr::col(Alias::new("revision")).eq(expected_revision))
            .to_owned();
        let result = self
            .database
            .execute(self.database.get_database_backend().build(&statement))
            .await?;
        if result.rows_affected() == 0 {
            return Err(ClientReleaseRepositoryStoreError::RevisionConflict);
        }
        Ok(())
    }

    /// Records how the latest synchronization of `repository_url` ended. Settings changed to
    /// another repository in the meantime are left untouched.
    ///
    /// # Errors
    ///
    /// Returns a database error when the update fails.
    pub async fn record_outcome(
        &self,
        repository_url: &str,
        outcome: &ClientReleaseSyncOutcome,
    ) -> Result<(), ClientReleaseRepositoryStoreError> {
        let mut update = Query::update();
        update
            .table(Alias::new(TABLE))
            .value(Alias::new("last_checked_at"), Utc::now())
            .and_where(Expr::col(Alias::new("id")).eq(SINGLETON_ID))
            .and_where(Expr::col(Alias::new("repository_url")).eq(repository_url));
        match outcome {
            ClientReleaseSyncOutcome::Succeeded { version } => {
                update
                    .value(Alias::new("last_status"), "succeeded")
                    .value(Alias::new("last_error"), Option::<String>::None);
                if let Some(version) = version {
                    update.value(
                        Alias::new("last_version"),
                        truncate(version, MAX_VERSION_CHARS),
                    );
                }
            }
            ClientReleaseSyncOutcome::Failed { error } => {
                update
                    .value(Alias::new("last_status"), "failed")
                    .value(Alias::new("last_error"), truncate(error, MAX_ERROR_CHARS));
            }
        }
        self.database
            .execute(self.database.get_database_backend().build(&update))
            .await?;
        Ok(())
    }
}

fn truncate(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

fn config_from_row(
    row: &QueryResult,
) -> Result<ClientReleaseRepositoryConfig, ClientReleaseRepositoryStoreError> {
    let envelope = CredentialEnvelope::from_parts(
        row.try_get("", "key_version")?,
        row.try_get("", "encrypted_payload")?,
    )
    .map_err(|_| ClientReleaseRepositoryStoreError::InvalidStoredValue)?;
    Ok(ClientReleaseRepositoryConfig {
        repository_url: row.try_get("", "repository_url")?,
        enabled: row.try_get("", "enabled")?,
        credential_id: row.try_get("", "credential_id")?,
        envelope,
        revision: row.try_get("", "revision")?,
        last_checked_at: row.try_get("", "last_checked_at")?,
        last_status: row.try_get("", "last_status")?,
        last_error: row.try_get("", "last_error")?,
        last_version: row.try_get("", "last_version")?,
    })
}

#[derive(Debug, Error)]
pub enum ClientReleaseRepositoryStoreError {
    #[error("client release repository input is invalid")]
    InvalidInput,
    #[error("client release repository settings changed")]
    RevisionConflict,
    #[error("stored client release repository value is invalid")]
    InvalidStoredValue,
    #[error("client release repository database operation failed: {0}")]
    Database(#[from] DbErr),
}
