use sea_orm::DatabaseConnection;
use sea_orm_migration::MigratorTrait;
use tjxy_db::{
    ClientArch, ClientPlatform, ClientReleaseInput, ClientReleaseRepository, ClientReleaseSource,
    ClientVersion, LatestMarking, Migrator,
};
use tjxy_test_support::test_database;
use uuid::Uuid;

async fn database() -> DatabaseConnection {
    let database = test_database().await.unwrap();
    Migrator::up(&database, None).await.unwrap();
    database
}

fn import(version: &str, asset_id: i64) -> ClientReleaseInput {
    let id = Uuid::new_v4();
    ClientReleaseInput::new(
        id,
        ClientPlatform::Windows,
        ClientArch::X64,
        ClientVersion::parse(version).unwrap(),
        "TJXY-setup.exe",
        format!("{id}.exe"),
        10,
        "a".repeat(64),
    )
    .with_latest(LatestMarking::IfNewer)
    .from_repository(asset_id)
}

#[tokio::test]
async fn repository_imports_only_advance_the_latest_release_and_are_pruned() {
    let database = database().await;
    let releases = ClientReleaseRepository::new(&database);

    for (index, version) in ["1.0.0", "1.2.0", "1.1.0"].into_iter().enumerate() {
        releases
            .create(&import(version, i64::try_from(index).unwrap()))
            .await
            .unwrap();
    }
    let latest = releases
        .latest_for(ClientPlatform::Windows, ClientArch::X64)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        latest.version().as_str(),
        "1.2.0",
        "an older import never takes over"
    );
    assert_eq!(latest.source(), ClientReleaseSource::Repository);

    // Uploads are never pruned, even when they are older than every import.
    let upload_id = Uuid::new_v4();
    releases
        .create(&ClientReleaseInput::new(
            upload_id,
            ClientPlatform::Windows,
            ClientArch::X64,
            ClientVersion::parse("0.9.0").unwrap(),
            "TJXY-setup.exe",
            format!("{upload_id}.exe"),
            10,
            "b".repeat(64),
        ))
        .await
        .unwrap();
    releases.create(&import("1.3.0", 9)).await.unwrap();

    let removed = releases
        .prune_repository_imports(ClientPlatform::Windows, ClientArch::X64, 3)
        .await
        .unwrap();
    assert_eq!(
        removed
            .iter()
            .map(|record| record.version().as_str())
            .collect::<Vec<_>>(),
        ["1.0.0"]
    );
    let mut remaining = releases
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|record| (record.version().as_str().to_owned(), record.source()))
        .collect::<Vec<_>>();
    remaining.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(
        remaining,
        [
            ("0.9.0".to_owned(), ClientReleaseSource::Upload),
            ("1.1.0".to_owned(), ClientReleaseSource::Repository),
            ("1.2.0".to_owned(), ClientReleaseSource::Repository),
            ("1.3.0".to_owned(), ClientReleaseSource::Repository),
        ]
    );
    let latest = releases.list_latest().await.unwrap();
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].version().as_str(), "1.3.0");
}
