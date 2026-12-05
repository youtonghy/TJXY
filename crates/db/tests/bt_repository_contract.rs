use chrono::{NaiveDate, Utc};
use sea_orm::DatabaseConnection;
use sea_orm_migration::MigratorTrait;
use tjxy_db::{
    BtAccessOverride, BtDefaults, BtMediaKind, BtNodeKind, BtPolicy, BtRepository,
    BtRepositoryError, BtTorrentFilter, BtTorrentState, BtTransfer, DownloadTaskProgress, Migrator,
    NewBtFile, NewBtTorrent,
};
use tjxy_test_support::test_database;
use uuid::Uuid;

const HASH: &str = "c12fe1c06bba254a9dc9f519b335aa7c1367a88a";

async fn database() -> DatabaseConnection {
    let database = test_database().await.unwrap();
    Migrator::up(&database, None).await.unwrap();
    database
}

fn new_torrent(client_id: Uuid) -> NewBtTorrent {
    NewBtTorrent {
        client_id,
        info_hash: HASH.to_owned(),
        root_path: "/srv/bt".to_owned(),
        name: "Some Show".to_owned(),
        total_size: 0,
        download_limit: None,
        upload_limit: None,
    }
}

fn video(path: &str, size: i64) -> NewBtFile {
    NewBtFile {
        relative_path: path.to_owned(),
        size,
        media_kind: BtMediaKind::Video,
    }
}

#[tokio::test]
async fn settings_are_revision_guarded_and_access_is_idempotent() {
    let database = database().await;
    let bt = BtRepository::new(&database);
    assert!(bt.settings().await.unwrap().is_none());
    let client_id = Uuid::new_v4();
    let created = bt
        .save_settings(
            client_id,
            "/srv/bt",
            &BtDefaults::default(),
            BtPolicy::default(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(created.revision, 1);
    assert!(matches!(
        bt.save_settings(
            client_id,
            "/srv/other",
            &BtDefaults::default(),
            BtPolicy::default(),
            None
        )
        .await,
        Err(BtRepositoryError::RevisionConflict)
    ));
    let updated = bt
        .save_settings(
            client_id,
            "/srv/other",
            &BtDefaults::default(),
            BtPolicy::default(),
            Some(1),
        )
        .await
        .unwrap();
    assert_eq!(
        (updated.revision, updated.root_path.as_str()),
        (2, "/srv/other")
    );
    assert!(matches!(
        bt.save_settings(
            client_id,
            "/srv/bt",
            &BtDefaults::default(),
            BtPolicy::default(),
            Some(1)
        )
        .await,
        Err(BtRepositoryError::RevisionConflict)
    ));

    let user = Uuid::new_v4();
    assert!(!bt.has_access(user).await.unwrap());
    bt.set_access(user, true).await.unwrap();
    bt.set_access(user, true).await.unwrap();
    assert!(bt.has_access(user).await.unwrap());
    bt.set_access(user, false).await.unwrap();
    assert!(!bt.has_access(user).await.unwrap());
}

#[tokio::test]
async fn one_torrent_per_hash_is_shared_between_owners() {
    let database = database().await;
    let bt = BtRepository::new(&database);
    let client_id = Uuid::new_v4();
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    let torrent = bt
        .insert_with_owner(&new_torrent(client_id), first)
        .await
        .unwrap();
    assert!(matches!(
        bt.insert_with_owner(&new_torrent(client_id), second).await,
        Err(BtRepositoryError::DuplicateTorrent)
    ));
    assert_eq!(bt.add_owner(torrent.id, second).await.unwrap(), Some(true));
    assert_eq!(bt.add_owner(torrent.id, second).await.unwrap(), Some(false));
    assert_eq!(bt.list_for_user(second, 10).await.unwrap().len(), 1);
    assert!(
        bt.owned(Uuid::new_v4(), torrent.id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        bt.owners().await.unwrap().len(),
        0,
        "owners join existing users only"
    );

    // An owned torrent cannot start removal; the last owner leaving allows it.
    assert!(!bt.mark_removing(torrent.id).await.unwrap());
    assert!(bt.remove_owner(torrent.id, first).await.unwrap());
    assert!(!bt.remove_owner(torrent.id, first).await.unwrap());
    assert!(bt.unowned_ids(Utc::now()).await.unwrap().is_empty());
    assert!(bt.remove_owner(torrent.id, second).await.unwrap());
    assert_eq!(bt.unowned_ids(Utc::now()).await.unwrap(), vec![torrent.id]);
    assert!(bt.mark_removing(torrent.id).await.unwrap());
    assert!(!bt.mark_removing(torrent.id).await.unwrap());
    assert!(bt.unowned_ids(Utc::now()).await.unwrap().is_empty());

    // Nobody can join a torrent that is being removed.
    assert_eq!(bt.add_owner(torrent.id, first).await.unwrap(), None);
    assert_eq!(
        bt.in_state(BtTorrentState::Removing).await.unwrap()[0].id,
        torrent.id
    );
    assert!(bt.delete_removed(torrent.id).await.unwrap());
    assert!(bt.find_by_hash(HASH).await.unwrap().is_none());
}

#[tokio::test]
async fn completion_records_files_once_and_gates_owned_file_access() {
    let database = database().await;
    let bt = BtRepository::new(&database);
    let owner = Uuid::new_v4();
    let torrent = bt
        .insert_with_owner(&new_torrent(Uuid::new_v4()), owner)
        .await
        .unwrap();
    assert!(
        bt.record_progress(
            torrent.id,
            &DownloadTaskProgress {
                name: Some("Some Show S01".into()),
                client_state: Some("downloading".into()),
                progress_basis_points: 5_000,
                download_rate: 10,
                total_size: 100,
                problem: None,
            },
        )
        .await
        .unwrap()
    );
    let files = [
        NewBtFile {
            relative_path: "Some Show/e01.mkv".into(),
            size: 60,
            media_kind: BtMediaKind::Video,
        },
        NewBtFile {
            relative_path: "Some Show/info.nfo".into(),
            size: 40,
            media_kind: BtMediaKind::Other,
        },
    ];
    assert!(bt.mark_completed(torrent.id, 100, &files).await.unwrap());
    assert!(!bt.mark_completed(torrent.id, 100, &files).await.unwrap());
    assert!(
        !bt.mark_terminal(torrent.id, BtTorrentState::Failed, "PathUnavailable")
            .await
            .unwrap()
    );
    let stored = bt.files(torrent.id).await.unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].relative_path, "Some Show/e01.mkv");
    assert_eq!(stored[1].ordinal, 1);
    let completed = bt.get(torrent.id).await.unwrap().unwrap();
    assert_eq!(completed.state, BtTorrentState::Completed);
    assert_eq!(completed.name, "Some Show S01");

    // Files are reachable through the owner's drive links only.
    assert!(bt.owned_file(owner, stored[0].id).await.unwrap().is_none());
    bt.materialize(torrent.id).await.unwrap();
    assert!(bt.owned_file(owner, stored[0].id).await.unwrap().is_some());
    assert!(
        bt.owned_file(Uuid::new_v4(), stored[0].id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(bt.remove_owner(torrent.id, owner).await.unwrap());
    assert!(bt.owned_file(owner, stored[0].id).await.unwrap().is_none());
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Walks every quota source and the usage they feed.
async fn quota_uses_override_then_defaults_and_counts_shared_torrents_fully() {
    let database = database().await;
    let bt = BtRepository::new(&database);
    let client_id = Uuid::new_v4();
    let defaults = BtDefaults {
        quota_bytes: Some(1_000),
        max_active: Some(2),
        download_limit: Some(500),
        upload_limit: None,
        traffic_quota_bytes: Some(10_000),
    };
    bt.save_settings(client_id, "/srv/bt", &defaults, BtPolicy::default(), None)
        .await
        .unwrap();
    assert!(matches!(
        bt.save_settings(
            client_id,
            "/srv/bt",
            &BtDefaults {
                quota_bytes: Some(-1),
                ..defaults
            },
            BtPolicy::default(),
            Some(1)
        )
        .await,
        Err(BtRepositoryError::InvalidInput)
    ));
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    bt.set_access(first, true).await.unwrap();
    assert_eq!(bt.quota_for(first).await.unwrap().quota_bytes, Some(1_000));
    assert!(
        bt.set_user_quota(
            first,
            BtAccessOverride {
                quota_bytes: Some(5_000),
                ..BtAccessOverride::default()
            }
        )
        .await
        .unwrap()
    );
    let quota = bt.quota_for(first).await.unwrap();
    assert_eq!(
        (quota.quota_bytes, quota.max_active),
        (Some(5_000), Some(2))
    );
    assert!(
        !bt.set_user_quota(
            second,
            BtAccessOverride {
                quota_bytes: Some(1),
                ..BtAccessOverride::default()
            }
        )
        .await
        .unwrap()
    );

    let torrent = bt
        .insert_with_owner(
            &NewBtTorrent {
                total_size: 600,
                ..new_torrent(client_id)
            },
            first,
        )
        .await
        .unwrap();
    bt.add_owner(torrent.id, second).await.unwrap();
    for user in [first, second] {
        let usage = bt.usage_for(user).await.unwrap();
        assert_eq!(
            (usage.used_bytes, usage.active, usage.torrents),
            (600, 1, 1)
        );
    }
    assert!(bt.set_paused(torrent.id, true).await.unwrap());
    assert_eq!(bt.usage_for(first).await.unwrap().active, 0);
    assert!(bt.set_limits(torrent.id, Some(100), None).await.unwrap());
    assert!(matches!(
        bt.set_limits(torrent.id, Some(0), None).await,
        Err(BtRepositoryError::InvalidInput)
    ));
    let stored = bt.get(torrent.id).await.unwrap().unwrap();
    assert!(stored.paused);
    assert_eq!(stored.download_limit, Some(100));

    let filtered = bt
        .list_filtered(&BtTorrentFilter {
            state: Some(BtTorrentState::Downloading),
            user_id: Some(second),
            search: Some("SOME".into()),
        })
        .await
        .unwrap();
    assert_eq!(filtered.len(), 1);
    assert!(
        bt.list_filtered(&BtTorrentFilter {
            search: Some("missing".into()),
            ..BtTorrentFilter::default()
        })
        .await
        .unwrap()
        .is_empty()
    );
    assert!(bt.known_hashes().await.unwrap().contains(HASH));

    // A torrent being removed no longer counts against anyone.
    bt.remove_all_owners(torrent.id).await.unwrap();
    assert!(bt.mark_removing(torrent.id).await.unwrap());
    assert_eq!(bt.usage_for(first).await.unwrap().used_bytes, 0);
}

#[tokio::test]
async fn transfer_deltas_and_daily_traffic_accumulate() {
    let database = database().await;
    let bt = BtRepository::new(&database);
    let torrent = bt
        .insert_with_owner(&new_torrent(Uuid::new_v4()), Uuid::new_v4())
        .await
        .unwrap();
    let transfer = |downloaded, uploaded| BtTransfer {
        download_rate: 5,
        upload_rate: 7,
        downloaded_total: downloaded,
        uploaded_total: uploaded,
    };
    assert_eq!(
        bt.record_transfer(torrent.id, &transfer(100, 10))
            .await
            .unwrap(),
        Some((100, 10))
    );
    assert_eq!(
        bt.record_transfer(torrent.id, &transfer(250, 10))
            .await
            .unwrap(),
        Some((150, 0))
    );
    // A client that restarted its counters reports its new totals as the increase.
    assert_eq!(
        bt.record_transfer(torrent.id, &transfer(30, 4))
            .await
            .unwrap(),
        Some((30, 4))
    );
    let stored = bt.get(torrent.id).await.unwrap().unwrap();
    assert_eq!((stored.upload_rate, stored.uploaded_bytes), (7, 4));

    let today = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let yesterday = today.pred_opt().unwrap();
    let viewer = Uuid::new_v4();
    bt.add_traffic(yesterday, None, 0, 10, 1).await.unwrap();
    bt.add_traffic(today, None, 0, 20, 2).await.unwrap();
    bt.add_traffic(today, None, 0, 5, 0).await.unwrap();
    bt.add_traffic(today, Some(viewer), 300, 0, 0)
        .await
        .unwrap();
    bt.add_traffic(today, Some(viewer), 0, 0, 0).await.unwrap();
    assert!(bt.add_traffic(today, None, -1, 0, 0).await.is_err());
    let rows = bt.traffic_since(today).await.unwrap();
    assert_eq!(rows.len(), 2);
    let site = rows.iter().find(|row| row.user_id.is_none()).unwrap();
    assert_eq!((site.downloaded_bytes, site.uploaded_bytes), (25, 2));
    let user = rows.iter().find(|row| row.user_id == Some(viewer)).unwrap();
    assert_eq!(user.stream_bytes, 300);
    assert_eq!(bt.traffic_since(yesterday).await.unwrap().len(), 3);
    assert_eq!(bt.prune_traffic(today).await.unwrap(), 1);
}

#[tokio::test]
async fn files_keep_ids_from_download_to_completion_and_positions_follow_them() {
    let database = database().await;
    let bt = BtRepository::new(&database);
    let owner = Uuid::new_v4();
    let torrent = bt
        .insert_with_owner(&new_torrent(Uuid::new_v4()), owner)
        .await
        .unwrap();
    bt.sync_files(
        torrent.id,
        &[video("Show/e01.mkv", 60), video("Show/e02.mkv", 40)],
    )
    .await
    .unwrap();
    let during = bt.files(torrent.id).await.unwrap();
    assert_eq!(during.len(), 2);
    // Files of a downloading torrent are reachable for streaming once linked.
    bt.materialize(torrent.id).await.unwrap();
    assert!(bt.owned_file(owner, during[0].id).await.unwrap().is_some());

    let position = bt
        .save_position(owner, during[0].id, 1_000, Some(10_000), false)
        .await
        .unwrap();
    bt.save_position(owner, during[0].id, 2_000, Some(10_000), false)
        .await
        .unwrap();
    assert!(
        bt.save_position(owner, during[0].id, -1, None, false)
            .await
            .is_err()
    );
    assert_eq!(position.position_ticks, 1_000);
    assert_eq!(
        bt.position(owner, during[0].id)
            .await
            .unwrap()
            .unwrap()
            .position_ticks,
        2_000
    );

    // On completion e02 disappeared (renamed by the client) and a subtitle appeared.
    assert!(
        bt.mark_completed(
            torrent.id,
            70,
            &[
                video("Show/e01.mkv", 60),
                NewBtFile {
                    relative_path: "Show/e01.srt".into(),
                    size: 10,
                    media_kind: BtMediaKind::Other,
                }
            ],
        )
        .await
        .unwrap()
    );
    let after = bt.files(torrent.id).await.unwrap();
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].id, during[0].id, "known files keep their id");
    assert!(after.iter().all(|file| file.id != during[1].id));
    let positions = bt.positions(owner, torrent.id).await.unwrap();
    assert_eq!(positions.len(), 1);
    assert_eq!(positions[0].position_ticks, 2_000);

    // Losing ownership clears that user's positions.
    assert!(bt.remove_owner(torrent.id, owner).await.unwrap());
    assert!(bt.position(owner, during[0].id).await.unwrap().is_none());
}

#[tokio::test]
async fn management_migration_rolls_back_to_the_bt_space_schema() {
    use sea_orm_migration::SchemaManager;
    let database = database().await;
    // Roll back the management migration and everything added after it.
    let steps = Migrator::migrations()
        .iter()
        .rev()
        .position(|migration| migration.name() == "m20261204_000091_bt_management")
        .unwrap()
        + 1;
    Migrator::down(&database, Some(u32::try_from(steps).unwrap()))
        .await
        .unwrap();
    let schema = SchemaManager::new(&database);
    assert!(schema.has_table("bt_torrents").await.unwrap());
    assert!(
        !schema
            .has_column("bt_torrents", "over_quota")
            .await
            .unwrap()
    );
    assert!(!schema.has_table("bt_traffic_daily").await.unwrap());
    Migrator::up(&database, None).await.unwrap();
    assert!(
        schema
            .has_column("bt_torrents", "over_quota")
            .await
            .unwrap()
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Follows one file from linking to being purged.
async fn drive_edits_touch_links_only_and_files_purge_once_nobody_links_them() {
    let database = database().await;
    let bt = BtRepository::new(&database);
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    let torrent = bt
        .insert_with_owner(&new_torrent(Uuid::new_v4()), first)
        .await
        .unwrap();
    bt.add_owner(torrent.id, second).await.unwrap();
    let files = [video("Show/e01.mkv", 60), video("Show/e02.mkv", 40)];
    assert!(bt.mark_completed(torrent.id, 100, &files).await.unwrap());
    bt.materialize(torrent.id).await.unwrap();
    bt.materialize(torrent.id).await.unwrap();
    let stored = bt.files(torrent.id).await.unwrap();

    let entries = bt.drive_entries(first).await.unwrap();
    assert_eq!(entries.len(), 3, "one folder and two links, created once");
    let folder = entries
        .iter()
        .find(|entry| entry.node.kind == BtNodeKind::Folder)
        .unwrap()
        .node
        .clone();
    assert_eq!(folder.name, "Show");
    let link = |file_id: Uuid| {
        entries
            .iter()
            .find(|entry| entry.node.file_id == Some(file_id))
            .unwrap()
            .node
            .clone()
    };
    let e01 = link(stored[0].id);
    assert_eq!(e01.parent_id, Some(folder.id));

    // Rename and move only change this user's rows.
    let moved = bt
        .update_node(first, e01.id, Some("Pilot.mkv"), Some(None))
        .await
        .unwrap();
    assert_eq!((moved.name.as_str(), moved.parent_id), ("Pilot.mkv", None));
    assert_eq!(
        bt.link_name(first, stored[0].id).await.unwrap().as_deref(),
        Some("Pilot.mkv")
    );
    assert_eq!(
        bt.files(torrent.id).await.unwrap()[0].relative_path,
        "Show/e01.mkv"
    );
    let other = bt.drive_entries(second).await.unwrap();
    assert!(other.iter().all(|entry| entry.node.name != "Pilot.mkv"));

    // Clashing names, moves into a folder's own subtree and foreign ids are refused.
    let inner = bt
        .create_folder(first, Some(folder.id), "Extras")
        .await
        .unwrap();
    assert!(matches!(
        bt.create_folder(first, Some(folder.id), "Extras").await,
        Err(BtRepositoryError::NameTaken)
    ));
    assert!(matches!(
        bt.update_node(first, folder.id, None, Some(Some(inner.id)))
            .await,
        Err(BtRepositoryError::InvalidInput)
    ));
    assert!(matches!(
        bt.update_node(second, e01.id, Some("x"), None).await,
        Err(BtRepositoryError::InvalidInput)
    ));
    assert!(matches!(
        bt.update_node(first, e01.id, Some("a/b"), None).await,
        Err(BtRepositoryError::InvalidInput)
    ));

    // The first user deletes the folder: their e02 link goes, the file stays for the second.
    assert_eq!(bt.delete_nodes(first, &[folder.id]).await.unwrap(), 3);
    bt.sweep_references().await.unwrap();
    assert!(bt.owned_file(first, stored[1].id).await.unwrap().is_none());
    assert!(bt.owned_file(second, stored[1].id).await.unwrap().is_some());
    assert!(bt.owned_file(first, stored[0].id).await.unwrap().is_some());
    let later = Utc::now() + chrono::Duration::seconds(1);
    assert!(bt.purge_batches(later).await.unwrap().is_empty());
    // A dropped link is not recreated when the files are linked again.
    bt.materialize(torrent.id).await.unwrap();
    assert!(bt.owned_file(first, stored[1].id).await.unwrap().is_none());

    // Once the second user drops it too, the file waits for the cleanup.
    let e02 = bt
        .drive_entries(second)
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.node.file_id == Some(stored[1].id))
        .unwrap();
    assert_eq!(bt.delete_nodes(second, &[e02.node.id]).await.unwrap(), 1);
    bt.sweep_references().await.unwrap();
    let report = bt.cleanup_report().await.unwrap();
    assert_eq!(report.files.len(), 1);
    assert_eq!(report.files[0].file_id, stored[1].id);
    let earlier = Utc::now() - chrono::Duration::days(1);
    assert!(bt.purge_batches(earlier).await.unwrap().is_empty());
    let batches = bt
        .purge_batches(later + chrono::Duration::seconds(1))
        .await
        .unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].files[0].id, stored[1].id);
    assert!(!bt.claim_purge(stored[0].id).await.unwrap(), "still linked");
    assert!(bt.claim_purge(stored[1].id).await.unwrap());
    assert!(!bt.claim_purge(stored[1].id).await.unwrap());
    assert!(bt.cleanup_report().await.unwrap().files.is_empty());
}

#[tokio::test]
async fn drive_migration_rolls_back_and_backfills_existing_owners() {
    use sea_orm_migration::SchemaManager;
    let database = database().await;
    let bt = BtRepository::new(&database);
    let owner = Uuid::new_v4();
    let torrent = bt
        .insert_with_owner(&new_torrent(Uuid::new_v4()), owner)
        .await
        .unwrap();
    bt.mark_completed(torrent.id, 60, &[video("Show/e01.mkv", 60)])
        .await
        .unwrap();
    // Torrents from before the drive get their links on the first backfill only.
    assert!(bt.drive_entries(owner).await.unwrap().is_empty());
    assert_eq!(bt.backfill_drives().await.unwrap(), 1);
    assert_eq!(bt.backfill_drives().await.unwrap(), 0);
    assert_eq!(bt.drive_entries(owner).await.unwrap().len(), 2);

    Migrator::down(&database, Some(1)).await.unwrap();
    let schema = SchemaManager::new(&database);
    assert!(!schema.has_table("bt_drive_nodes").await.unwrap());
    assert!(!schema.has_table("bt_file_drops").await.unwrap());
    assert!(
        !schema
            .has_column("bt_torrents", "quota_paused")
            .await
            .unwrap()
    );
    assert!(!schema.has_column("bt_files", "purged_at").await.unwrap());
    Migrator::up(&database, None).await.unwrap();
    assert!(schema.has_table("bt_drive_nodes").await.unwrap());
    assert!(
        schema
            .has_column("bt_settings", "cleanup_grace_days")
            .await
            .unwrap()
    );
}
