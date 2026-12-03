use sea_orm::DatabaseConnection;
use sea_orm_migration::MigratorTrait;
use tjxy_db::{
    BtMediaKind, BtRepository, BtRepositoryError, BtTorrentState, DownloadTaskProgress, Migrator,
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
    }
}

#[tokio::test]
async fn settings_are_revision_guarded_and_access_is_idempotent() {
    let database = database().await;
    let bt = BtRepository::new(&database);
    assert!(bt.settings().await.unwrap().is_none());
    let client_id = Uuid::new_v4();
    let created = bt.save_settings(client_id, "/srv/bt", None).await.unwrap();
    assert_eq!(created.revision, 1);
    assert!(matches!(
        bt.save_settings(client_id, "/srv/other", None).await,
        Err(BtRepositoryError::RevisionConflict)
    ));
    let updated = bt
        .save_settings(client_id, "/srv/other", Some(1))
        .await
        .unwrap();
    assert_eq!(
        (updated.revision, updated.root_path.as_str()),
        (2, "/srv/other")
    );
    assert!(matches!(
        bt.save_settings(client_id, "/srv/bt", Some(1)).await,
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
    assert!(bt.unowned_ids().await.unwrap().is_empty());
    assert!(bt.remove_owner(torrent.id, second).await.unwrap());
    assert_eq!(bt.unowned_ids().await.unwrap(), vec![torrent.id]);
    assert!(bt.mark_removing(torrent.id).await.unwrap());
    assert!(!bt.mark_removing(torrent.id).await.unwrap());
    assert!(bt.unowned_ids().await.unwrap().is_empty());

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
