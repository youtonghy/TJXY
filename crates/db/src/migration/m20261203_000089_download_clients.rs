use sea_orm_migration::{
    prelude::*,
    schema::{
        big_integer, blob, boolean, integer, string_len, string_len_null, timestamp_with_time_zone,
        timestamp_with_time_zone_null, uuid, uuid_null,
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
                    .table(Alias::new("download_clients"))
                    .col(uuid(Alias::new("id")).primary_key().take())
                    .col(string_len(Alias::new("name"), 128))
                    .col(string_len(Alias::new("kind"), 32))
                    .col(string_len(Alias::new("base_url"), 2048))
                    .col(string_len(Alias::new("username"), 256))
                    .col(string_len_null(Alias::new("client_path_prefix"), 1024))
                    .col(string_len_null(Alias::new("server_path_prefix"), 1024))
                    .col(boolean(Alias::new("enabled")))
                    .col(uuid(Alias::new("credential_id")))
                    .col(blob(Alias::new("encrypted_payload")))
                    .col(integer(Alias::new("key_version")))
                    .col(
                        big_integer(Alias::new("revision"))
                            .check(Expr::col(Alias::new("revision")).gt(0_i64))
                            .take(),
                    )
                    .col(timestamp_with_time_zone(Alias::new("created_at")))
                    .col(timestamp_with_time_zone(Alias::new("updated_at")))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("uq_download_clients_name")
                    .table(Alias::new("download_clients"))
                    .col(Alias::new("name"))
                    .unique()
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("download_tasks"))
                    .col(uuid(Alias::new("id")).primary_key().take())
                    .col(uuid(Alias::new("client_id")))
                    .col(uuid(Alias::new("library_id")))
                    .col(uuid(Alias::new("storage_root_id")))
                    .col(string_len(Alias::new("relative_path"), 1024))
                    .col(string_len(Alias::new("info_hash"), 40))
                    .col(string_len(Alias::new("name"), 512))
                    .col(string_len(Alias::new("state"), 32))
                    .col(string_len_null(Alias::new("problem"), 64))
                    .col(string_len_null(Alias::new("client_state"), 64))
                    .col(integer(Alias::new("progress_basis_points")))
                    .col(big_integer(Alias::new("download_rate")))
                    .col(big_integer(Alias::new("total_size")))
                    .col(uuid_null(Alias::new("scan_job_id")))
                    .col(timestamp_with_time_zone(Alias::new("created_at")))
                    .col(timestamp_with_time_zone(Alias::new("updated_at")))
                    .col(timestamp_with_time_zone_null(Alias::new("completed_at")))
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_download_tasks_client")
                            .from(Alias::new("download_tasks"), Alias::new("client_id"))
                            .to(Alias::new("download_clients"), Alias::new("id"))
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("uq_download_tasks_client_hash")
                    .table(Alias::new("download_tasks"))
                    .col(Alias::new("client_id"))
                    .col(Alias::new("info_hash"))
                    .unique()
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("ix_download_tasks_state")
                    .table(Alias::new("download_tasks"))
                    .col(Alias::new("state"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(
                Table::drop()
                    .table(Alias::new("download_tasks"))
                    .if_exists()
                    .to_owned(),
            )
            .await?;
        manager
            .drop_table(
                Table::drop()
                    .table(Alias::new("download_clients"))
                    .if_exists()
                    .to_owned(),
            )
            .await
    }
}
