//! BT cloud drive: per-user folders that link to downloaded files, deferred cleanup of files no
//! user links to any more, monthly traffic quotas, and live-update and cleanup settings.
//!
//! Users organise their drive only in the database: a drive file node points at one row of
//! `bt_files` and never moves or renames anything on disk.

use sea_orm_migration::{
    prelude::*,
    schema::{
        big_integer_null, boolean, integer, string_len, string_len_null, timestamp_with_time_zone,
        timestamp_with_time_zone_null, uuid, uuid_null,
    },
};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// Columns added to existing tables; `SQLite` accepts one column per `ALTER TABLE`.
fn added_columns() -> Vec<(&'static str, ColumnDef)> {
    vec![
        (
            "bt_settings",
            big_integer_null(Alias::new("default_traffic_quota_bytes")).take(),
        ),
        (
            "bt_settings",
            integer(Alias::new("live_interval_seconds"))
                .default(2)
                .take(),
        ),
        (
            "bt_settings",
            integer(Alias::new("cleanup_grace_days")).default(7).take(),
        ),
        (
            "bt_access",
            big_integer_null(Alias::new("traffic_quota_bytes")).take(),
        ),
        (
            "bt_torrents",
            boolean(Alias::new("quota_paused")).default(false).take(),
        ),
        (
            "bt_torrents",
            boolean(Alias::new("detached")).default(false).take(),
        ),
        (
            "bt_torrents",
            timestamp_with_time_zone_null(Alias::new("released_at")).take(),
        ),
        (
            "bt_torrents",
            timestamp_with_time_zone_null(Alias::new("retried_at")).take(),
        ),
        (
            "bt_files",
            timestamp_with_time_zone_null(Alias::new("unreferenced_at")).take(),
        ),
        (
            "bt_files",
            timestamp_with_time_zone_null(Alias::new("purged_at")).take(),
        ),
    ]
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for (table, mut column) in added_columns() {
            manager
                .alter_table(
                    Table::alter()
                        .table(Alias::new(table))
                        .add_column(&mut column)
                        .to_owned(),
                )
                .await?;
        }
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("bt_drive_nodes"))
                    .col(uuid(Alias::new("id")).primary_key().take())
                    .col(uuid(Alias::new("user_id")))
                    // `NULL` is the top level of the user's drive.
                    .col(uuid_null(Alias::new("parent_id")))
                    .col(string_len(Alias::new("name"), 255))
                    // `Folder` or `File`.
                    .col(string_len(Alias::new("kind"), 16))
                    // Set for files: the downloaded file this entry links to.
                    .col(uuid_null(Alias::new("file_id")))
                    // The torrent a file belongs to, or that created a folder.
                    .col(uuid_null(Alias::new("torrent_id")))
                    // For folders created from a torrent: their path inside it, so later files
                    // land in the same folder even after the user renamed or moved it.
                    .col(string_len_null(Alias::new("origin"), 2048))
                    .col(timestamp_with_time_zone(Alias::new("created_at")))
                    .col(timestamp_with_time_zone(Alias::new("updated_at")))
                    .to_owned(),
            )
            .await?;
        for (name, columns, unique) in [
            (
                "ix_bt_drive_nodes_parent",
                &["user_id", "parent_id"][..],
                false,
            ),
            ("uq_bt_drive_nodes_file", &["user_id", "file_id"][..], true),
            ("ix_bt_drive_nodes_file", &["file_id"][..], false),
            ("ix_bt_drive_nodes_torrent", &["torrent_id"][..], false),
        ] {
            let mut index = Index::create();
            index.name(name).table(Alias::new("bt_drive_nodes"));
            for column in columns {
                index.col(Alias::new(*column));
            }
            if unique {
                index.unique();
            }
            manager.create_index(index.clone()).await?;
        }
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("bt_file_drops"))
                    .col(uuid(Alias::new("user_id")))
                    .col(uuid(Alias::new("file_id")))
                    .col(timestamp_with_time_zone(Alias::new("dropped_at")))
                    .primary_key(
                        Index::create()
                            .col(Alias::new("user_id"))
                            .col(Alias::new("file_id")),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("ix_bt_file_drops_file")
                    .table(Alias::new("bt_file_drops"))
                    .col(Alias::new("file_id"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in ["bt_file_drops", "bt_drive_nodes"] {
            manager
                .drop_table(
                    Table::drop()
                        .table(Alias::new(table))
                        .if_exists()
                        .to_owned(),
                )
                .await?;
        }
        for (table, column) in added_columns().into_iter().rev() {
            manager
                .alter_table(
                    Table::alter()
                        .table(Alias::new(table))
                        .drop_column(Alias::new(column.get_column_name()))
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }
}
