use sea_orm_migration::{
    prelude::*,
    schema::{
        big_integer, blob, boolean, integer, string_len, string_len_null, timestamp_with_time_zone,
        timestamp_with_time_zone_null, uuid,
    },
};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("client_release_repository"))
                    .col(uuid(Alias::new("id")).primary_key().take())
                    .col(string_len(Alias::new("repository_url"), 2048))
                    .col(boolean(Alias::new("enabled")))
                    .col(uuid(Alias::new("credential_id")))
                    .col(blob(Alias::new("encrypted_payload")))
                    .col(integer(Alias::new("key_version")))
                    .col(
                        big_integer(Alias::new("revision"))
                            .check(Expr::col(Alias::new("revision")).gt(0_i64))
                            .take(),
                    )
                    .col(timestamp_with_time_zone_null(Alias::new("last_checked_at")))
                    .col(string_len_null(Alias::new("last_status"), 16))
                    .col(string_len_null(Alias::new("last_error"), 512))
                    .col(string_len_null(Alias::new("last_version"), 64))
                    .col(timestamp_with_time_zone(Alias::new("updated_at")))
                    .to_owned(),
            )
            .await?;
        // SQLite applies one column change per ALTER TABLE statement.
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("client_releases"))
                    .add_column(
                        ColumnDef::new(Alias::new("source"))
                            .string_len(16)
                            .not_null()
                            .default("upload"),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("client_releases"))
                    .add_column(
                        ColumnDef::new(Alias::new("source_asset_id"))
                            .big_integer()
                            .null(),
                    )
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for column in ["source_asset_id", "source"] {
            manager
                .alter_table(
                    Table::alter()
                        .table(Alias::new("client_releases"))
                        .drop_column(Alias::new(column))
                        .to_owned(),
                )
                .await?;
        }
        manager
            .drop_table(
                Table::drop()
                    .table(Alias::new("client_release_repository"))
                    .if_exists()
                    .to_owned(),
            )
            .await
    }
}
