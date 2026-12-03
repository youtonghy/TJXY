//! BT space management: quotas, per-torrent speed limits and pause state, transfer totals,
//! daily traffic statistics, and per-user playback positions.

use sea_orm_migration::{
    prelude::*,
    schema::{
        big_integer, big_integer_null, boolean, integer_null, string_len, timestamp_with_time_zone,
        uuid,
    },
};

#[derive(DeriveMigrationName)]
pub struct Migration;

/// Columns added to existing tables; `SQLite` accepts one column per `ALTER TABLE`.
fn added_columns() -> Vec<(&'static str, ColumnDef)> {
    vec![
        (
            "bt_settings",
            big_integer_null(Alias::new("default_quota_bytes")).take(),
        ),
        (
            "bt_settings",
            integer_null(Alias::new("default_max_active")).take(),
        ),
        (
            "bt_settings",
            big_integer_null(Alias::new("default_download_limit")).take(),
        ),
        (
            "bt_settings",
            big_integer_null(Alias::new("default_upload_limit")).take(),
        ),
        (
            "bt_access",
            big_integer_null(Alias::new("quota_bytes")).take(),
        ),
        ("bt_access", integer_null(Alias::new("max_active")).take()),
        (
            "bt_torrents",
            big_integer(Alias::new("upload_rate")).default(0_i64).take(),
        ),
        (
            "bt_torrents",
            big_integer(Alias::new("downloaded_bytes"))
                .default(0_i64)
                .take(),
        ),
        (
            "bt_torrents",
            big_integer(Alias::new("uploaded_bytes"))
                .default(0_i64)
                .take(),
        ),
        (
            "bt_torrents",
            boolean(Alias::new("paused")).default(false).take(),
        ),
        (
            "bt_torrents",
            boolean(Alias::new("sequential")).default(false).take(),
        ),
        (
            "bt_torrents",
            boolean(Alias::new("over_quota")).default(false).take(),
        ),
        (
            "bt_torrents",
            big_integer_null(Alias::new("download_limit")).take(),
        ),
        (
            "bt_torrents",
            big_integer_null(Alias::new("upload_limit")).take(),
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
                    .table(Alias::new("bt_traffic_daily"))
                    // `YYYY-MM-DD` in UTC, portable across the supported databases.
                    .col(string_len(Alias::new("day"), 10))
                    // The nil UUID holds the site-wide download and upload totals.
                    .col(uuid(Alias::new("user_id")))
                    .col(
                        big_integer(Alias::new("stream_bytes"))
                            .default(0_i64)
                            .take(),
                    )
                    .col(
                        big_integer(Alias::new("downloaded_bytes"))
                            .default(0_i64)
                            .take(),
                    )
                    .col(
                        big_integer(Alias::new("uploaded_bytes"))
                            .default(0_i64)
                            .take(),
                    )
                    .primary_key(
                        Index::create()
                            .col(Alias::new("day"))
                            .col(Alias::new("user_id")),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("bt_playback_positions"))
                    .col(uuid(Alias::new("user_id")))
                    .col(uuid(Alias::new("file_id")))
                    .col(big_integer(Alias::new("position_ticks")))
                    .col(big_integer_null(Alias::new("duration_ticks")))
                    .col(boolean(Alias::new("played")))
                    .col(timestamp_with_time_zone(Alias::new("updated_at")))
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
                    .name("ix_bt_playback_positions_file")
                    .table(Alias::new("bt_playback_positions"))
                    .col(Alias::new("file_id"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in ["bt_playback_positions", "bt_traffic_daily"] {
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
