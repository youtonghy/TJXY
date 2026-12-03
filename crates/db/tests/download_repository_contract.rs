use sea_orm::DatabaseConnection;
use sea_orm_migration::MigratorTrait;
use tjxy_credentials::{CredentialCipher, CredentialKey, SealedCredential};
use tjxy_db::{
    DOWNLOAD_CLIENT_CREDENTIAL_PROVIDER, DownloadClientDraft, DownloadClientRepository,
    DownloadRepositoryError, DownloadTaskProgress, DownloadTaskRepository, DownloadTaskState,
    Migrator, NewDownloadTask,
};
use tjxy_test_support::test_database;
use uuid::Uuid;

const HASH: &str = "c12fe1c06bba254a9dc9f519b335aa7c1367a88a";

async fn database() -> DatabaseConnection {
    let database = test_database().await.unwrap();
    Migrator::up(&database, None).await.unwrap();
    database
}

fn sealed(credential_id: Uuid) -> SealedCredential {
    CredentialCipher::new(CredentialKey::new(1, [9_u8; 32]).unwrap(), Vec::new())
        .unwrap()
        .seal_bound(
            credential_id,
            DOWNLOAD_CLIENT_CREDENTIAL_PROVIDER,
            br#"{"password":"secret"}"#,
        )
        .unwrap()
}

fn draft(name: &str) -> DownloadClientDraft {
    DownloadClientDraft {
        name: name.to_owned(),
        kind: "QBittorrent".to_owned(),
        base_url: "http://nas.local:8080/".to_owned(),
        username: "admin".to_owned(),
        client_path_prefix: Some("/downloads".to_owned()),
        server_path_prefix: Some("/mnt/media".to_owned()),
        enabled: true,
    }
}

fn new_task(client_id: Uuid) -> NewDownloadTask {
    NewDownloadTask {
        client_id,
        library_id: Uuid::new_v4(),
        storage_root_id: Uuid::new_v4(),
        relative_path: "Shows".to_owned(),
        info_hash: HASH.to_owned(),
        name: "Some Show".to_owned(),
    }
}

#[tokio::test]
async fn clients_enforce_unique_names_revisions_and_credential_identity() {
    let database = database().await;
    let clients = DownloadClientRepository::new(&database);
    let credential_id = Uuid::new_v4();
    let created = clients
        .create(Uuid::new_v4(), &draft("NAS"), &sealed(credential_id))
        .await
        .unwrap();
    assert_eq!(created.revision(), 1);
    assert_eq!(created.draft(), &draft("NAS"));

    assert!(matches!(
        clients
            .create(Uuid::new_v4(), &draft("NAS"), &sealed(Uuid::new_v4()))
            .await,
        Err(DownloadRepositoryError::NameConflict)
    ));

    let mut renamed = draft("Seedbox");
    renamed.enabled = false;
    let updated = clients
        .update(created.id(), &renamed, &sealed(credential_id), 1)
        .await
        .unwrap();
    assert_eq!(updated.revision(), 2);
    assert!(!updated.draft().enabled);

    assert!(matches!(
        clients
            .update(created.id(), &renamed, &sealed(credential_id), 1)
            .await,
        Err(DownloadRepositoryError::RevisionConflict)
    ));
    assert!(matches!(
        clients
            .update(created.id(), &renamed, &sealed(Uuid::new_v4()), 2)
            .await,
        Err(DownloadRepositoryError::CredentialIdentityConflict)
    ));

    let mut half_mapping = draft("Broken");
    half_mapping.server_path_prefix = None;
    assert!(matches!(
        clients
            .create(Uuid::new_v4(), &half_mapping, &sealed(Uuid::new_v4()))
            .await,
        Err(DownloadRepositoryError::InvalidInput)
    ));

    assert_eq!(clients.list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn task_lifecycle_is_single_shot_and_follows_client_deletion() {
    let database = database().await;
    let clients = DownloadClientRepository::new(&database);
    let tasks = DownloadTaskRepository::new(&database);
    let client = clients
        .create(Uuid::new_v4(), &draft("NAS"), &sealed(Uuid::new_v4()))
        .await
        .unwrap();

    let task = tasks.insert(&new_task(client.id())).await.unwrap();
    assert_eq!(task.state, DownloadTaskState::Downloading);
    assert!(matches!(
        tasks.insert(&new_task(client.id())).await,
        Err(DownloadRepositoryError::DuplicateTask)
    ));
    assert_eq!(
        tasks
            .find_by_hash(client.id(), HASH)
            .await
            .unwrap()
            .map(|found| found.id),
        Some(task.id)
    );

    assert!(
        tasks
            .record_progress(
                task.id,
                &DownloadTaskProgress {
                    name: Some("Some Show S01".into()),
                    client_state: Some("downloading".into()),
                    progress_basis_points: 4_200,
                    download_rate: 1_000,
                    total_size: 10_000,
                    problem: None,
                },
            )
            .await
            .unwrap()
    );
    assert_eq!(
        tasks
            .flag_client_problem(client.id(), "Unreachable")
            .await
            .unwrap(),
        1
    );
    let flagged = tasks.get(task.id).await.unwrap().unwrap();
    assert_eq!(flagged.progress_basis_points, 4_200);
    assert_eq!(flagged.problem.as_deref(), Some("Unreachable"));
    assert_eq!(flagged.name, "Some Show S01");

    let scan_job = Uuid::new_v4();
    assert!(tasks.mark_completed(task.id, scan_job).await.unwrap());
    assert!(!tasks.mark_completed(task.id, Uuid::new_v4()).await.unwrap());
    assert!(
        !tasks
            .mark_terminal(task.id, DownloadTaskState::Missing, "RemovedFromClient")
            .await
            .unwrap()
    );
    let completed = tasks.get(task.id).await.unwrap().unwrap();
    assert_eq!(completed.state, DownloadTaskState::Completed);
    assert_eq!(completed.scan_job_id, Some(scan_job));
    assert_eq!(completed.problem, None);
    assert!(tasks.downloading().await.unwrap().is_empty());

    assert!(clients.delete(client.id(), 1).await.unwrap());
    assert!(tasks.get(task.id).await.unwrap().is_none());
    assert!(!clients.delete(client.id(), 1).await.unwrap());
}

#[tokio::test]
async fn task_rejects_unnormalized_hashes() {
    let database = database().await;
    let client = DownloadClientRepository::new(&database)
        .create(Uuid::new_v4(), &draft("NAS"), &sealed(Uuid::new_v4()))
        .await
        .unwrap();
    let mut task = new_task(client.id());
    task.info_hash = HASH.to_uppercase();
    assert!(matches!(
        DownloadTaskRepository::new(&database).insert(&task).await,
        Err(DownloadRepositoryError::InvalidInput)
    ));
}
