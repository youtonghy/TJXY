//! Per-user BT download space: shared torrents, per-user ownership, completed file lists and
//! short-lived playback tickets. Content here never enters the media library catalog.

use sea_orm_migration::{
    prelude::*,
    schema::{
        big_integer, blob, integer, string_len, string_len_null, timestamp_with_time_zone,
        timestamp_with_time_zone_null, uuid,
    },
};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        create_settings_and_access(manager).await?;
        create_torrents_and_owners(manager).await?;
        create_files_and_tickets(manager).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in [
            "bt_playback_tickets",
            "bt_files",
            "bt_torrent_owners",
            "bt_torrents",
            "bt_access",
            "bt_settings",
        ] {
            manager
                .drop_table(
                    Table::drop()
                        .table(Alias::new(table))
                        .if_exists()
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }
}

async fn create_settings_and_access(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Alias::new("bt_settings"))
                .col(integer(Alias::new("id")).primary_key().take())
                .col(uuid(Alias::new("client_id")))
                .col(string_len(Alias::new("root_path"), 1024))
                .col(
                    big_integer(Alias::new("revision"))
                        .check(Expr::col(Alias::new("revision")).gt(0_i64))
                        .take(),
                )
                .col(timestamp_with_time_zone(Alias::new("updated_at")))
                .to_owned(),
        )
        .await?;
    manager
        .create_table(
            Table::create()
                .table(Alias::new("bt_access"))
                .col(uuid(Alias::new("user_id")).primary_key().take())
                .col(timestamp_with_time_zone(Alias::new("granted_at")))
                .to_owned(),
        )
        .await
}

async fn create_torrents_and_owners(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Alias::new("bt_torrents"))
                .col(uuid(Alias::new("id")).primary_key().take())
                .col(uuid(Alias::new("client_id")))
                .col(string_len(Alias::new("info_hash"), 40))
                .col(string_len(Alias::new("root_path"), 1024))
                .col(string_len(Alias::new("name"), 512))
                .col(string_len(Alias::new("state"), 32))
                .col(string_len_null(Alias::new("problem"), 64))
                .col(string_len_null(Alias::new("client_state"), 64))
                .col(integer(Alias::new("progress_basis_points")))
                .col(big_integer(Alias::new("download_rate")))
                .col(big_integer(Alias::new("total_size")))
                .col(timestamp_with_time_zone(Alias::new("created_at")))
                .col(timestamp_with_time_zone(Alias::new("updated_at")))
                .col(timestamp_with_time_zone_null(Alias::new("completed_at")))
                .to_owned(),
        )
        .await?;
    manager
        .create_index(
            Index::create()
                .name("uq_bt_torrents_info_hash")
                .table(Alias::new("bt_torrents"))
                .col(Alias::new("info_hash"))
                .unique()
                .to_owned(),
        )
        .await?;
    manager
        .create_index(
            Index::create()
                .name("ix_bt_torrents_state")
                .table(Alias::new("bt_torrents"))
                .col(Alias::new("state"))
                .to_owned(),
        )
        .await?;
    manager
        .create_table(
            Table::create()
                .table(Alias::new("bt_torrent_owners"))
                .col(uuid(Alias::new("torrent_id")))
                .col(uuid(Alias::new("user_id")))
                .col(timestamp_with_time_zone(Alias::new("created_at")))
                .primary_key(
                    Index::create()
                        .col(Alias::new("torrent_id"))
                        .col(Alias::new("user_id")),
                )
                .foreign_key(
                    ForeignKey::create()
                        .name("fk_bt_torrent_owners_torrent")
                        .from(Alias::new("bt_torrent_owners"), Alias::new("torrent_id"))
                        .to(Alias::new("bt_torrents"), Alias::new("id"))
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .to_owned(),
        )
        .await?;
    manager
        .create_index(
            Index::create()
                .name("ix_bt_torrent_owners_user")
                .table(Alias::new("bt_torrent_owners"))
                .col(Alias::new("user_id"))
                .to_owned(),
        )
        .await
}

async fn create_files_and_tickets(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Alias::new("bt_files"))
                .col(uuid(Alias::new("id")).primary_key().take())
                .col(uuid(Alias::new("torrent_id")))
                .col(integer(Alias::new("ordinal")))
                .col(string_len(Alias::new("relative_path"), 2048))
                .col(big_integer(Alias::new("size")))
                .col(string_len(Alias::new("media_kind"), 16))
                .foreign_key(
                    ForeignKey::create()
                        .name("fk_bt_files_torrent")
                        .from(Alias::new("bt_files"), Alias::new("torrent_id"))
                        .to(Alias::new("bt_torrents"), Alias::new("id"))
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .to_owned(),
        )
        .await?;
    manager
        .create_index(
            Index::create()
                .name("ix_bt_files_torrent")
                .table(Alias::new("bt_files"))
                .col(Alias::new("torrent_id"))
                .to_owned(),
        )
        .await?;
    manager
        .create_table(
            Table::create()
                .table(Alias::new("bt_playback_tickets"))
                .col(uuid(Alias::new("id")).primary_key().take())
                .col(uuid(Alias::new("auth_session_id")))
                .col(uuid(Alias::new("user_id")))
                .col(uuid(Alias::new("file_id")))
                .col(blob(Alias::new("token_digest")))
                .col(timestamp_with_time_zone(Alias::new("expires_at")))
                .col(timestamp_with_time_zone(Alias::new("created_at")))
                .to_owned(),
        )
        .await?;
    manager
        .create_index(
            Index::create()
                .name("ix_bt_playback_tickets_file")
                .table(Alias::new("bt_playback_tickets"))
                .col(Alias::new("file_id"))
                .to_owned(),
        )
        .await?;
    manager
        .create_index(
            Index::create()
                .name("ix_bt_playback_tickets_expires")
                .table(Alias::new("bt_playback_tickets"))
                .col(Alias::new("expires_at"))
                .to_owned(),
        )
        .await
}
