use chrono::{Duration, TimeZone, Utc};
use sea_orm::{
    ConnectionTrait, DatabaseConnection,
    sea_query::{Alias, Expr, Query},
};
use sea_orm_migration::MigratorTrait;
use tjxy_common::{CatalogItemId, PresentationKey, Username};
use tjxy_db::{
    AuthRepository, AuthRepositoryError, AuthUser, PlaybackTicketDraft, PlaybackTicketRepository,
    SessionDraft,
};
use tjxy_test_support::test_database;
use uuid::Uuid;

async fn database() -> DatabaseConnection {
    let database = test_database().await.unwrap();
    tjxy_db::Migrator::up(&database, None).await.unwrap();
    database
}

fn session(now: chrono::DateTime<Utc>, token_digest: [u8; 32]) -> SessionDraft {
    SessionDraft {
        id: Uuid::new_v4(),
        token_digest,
        device_id: "device-1".to_owned(),
        device_name: "Phone".to_owned(),
        client_name: "Findroid".to_owned(),
        client_version: "0.15.3".to_owned(),
        created_at: now,
        expires_at: Some(now + Duration::days(30)),
    }
}

#[tokio::test]
async fn session_commit_rechecks_snapshot_and_token_lookup_returns_principal() {
    let database = database().await;
    let repository = AuthRepository::new(&database);
    let username = Username::parse("Ａlice").unwrap();
    let now = Utc.with_ymd_and_hms(2026, 7, 17, 12, 0, 0).unwrap();
    let created = repository
        .create_user(&username, "$argon2id$test-only", true, true, now)
        .await
        .unwrap();
    let snapshot = repository
        .find_credential(&Username::parse("alice").unwrap())
        .await
        .unwrap()
        .unwrap();
    let digest = [7_u8; 32];

    let issued = repository
        .issue_session(&snapshot, session(now, digest))
        .await
        .unwrap();
    let principal = repository
        .find_principal_by_token_digest(&digest, now)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(created.id(), snapshot.user().id());
    assert_eq!(issued.user_id(), created.id());
    assert_eq!(principal.user().id(), created.id());
    assert_eq!(principal.user().name(), "Ａlice");
    assert!(principal.user().is_admin());
    assert_eq!(principal.session_id(), Some(issued.id()));
    assert_eq!(principal.device_id(), Some("device-1"));
    assert_eq!(principal.api_key_id(), None);
}

#[tokio::test]
async fn changed_auth_revision_prevents_stale_session_issue() {
    let database = database().await;
    let repository = AuthRepository::new(&database);
    let username = Username::parse("alice").unwrap();
    let now = Utc.with_ymd_and_hms(2026, 7, 17, 12, 0, 0).unwrap();
    repository
        .create_user(&username, "$argon2id$test-only", true, false, now)
        .await
        .unwrap();
    let snapshot = repository
        .find_credential(&username)
        .await
        .unwrap()
        .unwrap();
    let backend = database.get_database_backend();
    database
        .execute(
            backend.build(
                Query::update()
                    .table(Alias::new("users"))
                    .value(
                        Alias::new("auth_revision"),
                        Expr::col(Alias::new("auth_revision")).add(1_i64),
                    )
                    .and_where(Expr::col(Alias::new("id")).eq(snapshot.user().id().as_uuid())),
            ),
        )
        .await
        .unwrap();

    let error = repository
        .issue_session(&snapshot, session(now, [9_u8; 32]))
        .await
        .unwrap_err();

    assert!(matches!(error, AuthRepositoryError::CredentialChanged));
}

#[tokio::test]
async fn expired_session_is_not_authenticated() {
    let database = database().await;
    let repository = AuthRepository::new(&database);
    let username = Username::parse("alice").unwrap();
    let now = Utc.with_ymd_and_hms(2026, 7, 17, 12, 0, 0).unwrap();
    repository
        .create_user(&username, "$argon2id$test-only", true, false, now)
        .await
        .unwrap();
    let snapshot = repository
        .find_credential(&username)
        .await
        .unwrap()
        .unwrap();
    let digest = [11_u8; 32];
    let mut draft = session(now, digest);
    draft.expires_at = Some(now + Duration::seconds(1));
    repository.issue_session(&snapshot, draft).await.unwrap();

    assert!(
        repository
            .find_principal_by_token_digest(&digest, now + Duration::seconds(1))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn enabled_user_ids_are_bounded_and_exclude_disabled_accounts() {
    let database = database().await;
    let repository = AuthRepository::new(&database);
    let now = Utc.with_ymd_and_hms(2026, 7, 17, 12, 0, 0).unwrap();
    let disabled = repository
        .create_user(
            &Username::parse("alpha-disabled").unwrap(),
            "$argon2id$test-only",
            true,
            false,
            now,
        )
        .await
        .unwrap();
    let first_enabled = repository
        .create_user(
            &Username::parse("bravo-enabled").unwrap(),
            "$argon2id$test-only",
            true,
            false,
            now,
        )
        .await
        .unwrap();
    repository
        .create_user(
            &Username::parse("charlie-enabled").unwrap(),
            "$argon2id$test-only",
            true,
            false,
            now,
        )
        .await
        .unwrap();
    repository
        .update_policy(disabled.id(), false, true, now + Duration::seconds(1))
        .await
        .unwrap();

    assert_eq!(
        repository.enabled_user_ids(1).await.unwrap(),
        vec![first_enabled.id()]
    );
}

#[tokio::test]
async fn initial_administrator_creation_is_serialized() {
    let database = database().await;
    let now = Utc.with_ymd_and_hms(2026, 7, 17, 12, 0, 0).unwrap();
    let first = Username::parse("first-admin").unwrap();
    let second = Username::parse("second-admin").unwrap();
    let first_repository = AuthRepository::new(&database);
    let second_repository = AuthRepository::new(&database);

    let (first_result, second_result) = tokio::join!(
        first_repository.create_initial_admin(&first, "$argon2id$first", now),
        second_repository.create_initial_admin(&second, "$argon2id$second", now),
    );
    let created = [first_result.unwrap(), second_result.unwrap()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();

    assert_eq!(created.len(), 1);
    assert!(
        AuthRepository::new(&database)
            .has_enabled_admin()
            .await
            .unwrap()
    );
}

async fn two_users() -> (
    DatabaseConnection,
    AuthUser,
    AuthUser,
    chrono::DateTime<Utc>,
) {
    let database = database().await;
    let repository = AuthRepository::new(&database);
    let now = Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap();
    let alice = repository
        .create_user(
            &Username::parse("Alice").unwrap(),
            "$argon2id$alice",
            true,
            true,
            now,
        )
        .await
        .unwrap();
    let bob = repository
        .create_user(
            &Username::parse("Bob").unwrap(),
            "$argon2id$bob",
            true,
            false,
            now,
        )
        .await
        .unwrap();
    (database, alice, bob, now)
}

#[tokio::test]
async fn administrator_credential_mutations_revoke_existing_sessions() {
    let (database, _alice, bob, now) = two_users().await;
    let repository = AuthRepository::new(&database);
    let bob_credential = repository
        .find_credential(&Username::parse("Bob").unwrap())
        .await
        .unwrap()
        .unwrap();
    repository
        .issue_session(&bob_credential, session(now, [17_u8; 32]))
        .await
        .unwrap();

    let users = repository.list_users().await.unwrap();
    assert_eq!(
        users.iter().map(AuthUser::name).collect::<Vec<_>>(),
        ["Alice", "Bob"]
    );
    assert_eq!(repository.get_user(bob.id()).await.unwrap().unwrap(), bob);

    let renamed = repository
        .rename_user(
            bob.id(),
            &Username::parse("Robert").unwrap(),
            now + Duration::seconds(1),
        )
        .await
        .unwrap();
    assert_eq!(renamed.name(), "Robert");
    assert!(renamed.auth_revision() > bob.auth_revision());
    assert!(
        repository
            .find_principal_by_token_digest(&[17_u8; 32], now)
            .await
            .unwrap()
            .is_none()
    );
    let renamed_credential = repository
        .find_credential(&Username::parse("Robert").unwrap())
        .await
        .unwrap()
        .unwrap();
    repository
        .issue_session(
            &renamed_credential,
            session(now + Duration::seconds(1), [18_u8; 32]),
        )
        .await
        .unwrap();
    repository
        .update_password(
            bob.id(),
            "$argon2id$robert-new",
            true,
            now + Duration::seconds(2),
        )
        .await
        .unwrap();
    assert!(
        repository
            .find_principal_by_token_digest(&[18_u8; 32], now + Duration::seconds(2))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn administrator_policy_mutations_preserve_an_enabled_admin() {
    let (database, alice, bob, now) = two_users().await;
    let repository = AuthRepository::new(&database);
    for result in [
        repository
            .update_policy(alice.id(), false, false, now + Duration::seconds(3))
            .await
            .map(|_| ()),
        repository
            .update_policy(alice.id(), true, true, now + Duration::seconds(3))
            .await
            .map(|_| ()),
        repository.delete_user(alice.id()).await,
    ] {
        assert!(matches!(result, Err(AuthRepositoryError::LastEnabledAdmin)));
    }

    repository
        .update_policy(bob.id(), true, false, now + Duration::seconds(4))
        .await
        .unwrap();
    repository
        .update_policy(alice.id(), false, false, now + Duration::seconds(5))
        .await
        .unwrap();
    repository.delete_user(alice.id()).await.unwrap();
    assert!(repository.get_user(alice.id()).await.unwrap().is_none());
}

async fn insert_playback_history(
    database: &DatabaseConnection,
    auth_session_id: Uuid,
    user_id: tjxy_common::UserId,
    at: chrono::DateTime<Utc>,
) -> Uuid {
    let backend = database.get_database_backend();
    let item_id = CatalogItemId::new();
    let playback_id = Uuid::new_v4();
    database
        .execute(
            backend.build(
                Query::insert()
                    .into_table(Alias::new("catalog_items"))
                    .columns([
                        Alias::new("id"),
                        Alias::new("item_type"),
                        Alias::new("name"),
                        Alias::new("sort_name"),
                        Alias::new("sort_key"),
                        Alias::new("classification_state"),
                        Alias::new("metadata_state"),
                        Alias::new("structure_state"),
                        Alias::new("source_state"),
                        Alias::new("structure_expansion_revision"),
                        Alias::new("source_index_revision"),
                        Alias::new("is_present"),
                    ])
                    .values_panic([
                        item_id.as_uuid().into(),
                        "Movie".into(),
                        "History Movie".into(),
                        "history movie".into(),
                        b"history movie".to_vec().into(),
                        "Matched".into(),
                        "Ready".into(),
                        "NotApplicable".into(),
                        "Indexed".into(),
                        0_i64.into(),
                        0_i64.into(),
                        true.into(),
                    ]),
            ),
        )
        .await
        .unwrap();
    database
        .execute(
            backend.build(
                Query::insert()
                    .into_table(Alias::new("playback_sessions"))
                    .columns([
                        Alias::new("id"),
                        Alias::new("auth_session_id"),
                        Alias::new("play_session_id"),
                        Alias::new("user_id"),
                        Alias::new("catalog_item_id"),
                        Alias::new("presentation_key"),
                        Alias::new("last_position_ticks"),
                        Alias::new("started_at"),
                        Alias::new("last_event_at"),
                    ])
                    .values_panic([
                        playback_id.into(),
                        auth_session_id.into(),
                        Uuid::new_v4().into(),
                        user_id.as_uuid().into(),
                        item_id.as_uuid().into(),
                        PresentationKey::new().as_uuid().into(),
                        1_000_i64.into(),
                        at.into(),
                        at.into(),
                    ]),
            ),
        )
        .await
        .unwrap();
    playback_id
}

async fn count_rows(database: &DatabaseConnection, table: &str, column: &str, id: Uuid) -> i64 {
    let backend = database.get_database_backend();
    database
        .query_one(
            backend.build(
                Query::select()
                    .expr_as(Expr::col(Alias::new("id")).count(), Alias::new("count"))
                    .from(Alias::new(table))
                    .and_where(Expr::col(Alias::new(column)).eq(id)),
            ),
        )
        .await
        .unwrap()
        .unwrap()
        .try_get("", "count")
        .unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Exercises mixed session, ticket, and playback-history retention in one fixture.
async fn prune_old_sessions_skips_history_and_retained_tickets_and_progresses_across_batches() {
    let database = database().await;
    let repository = AuthRepository::new(&database);
    let tickets = PlaybackTicketRepository::new(&database);
    let cutoff = Utc.with_ymd_and_hms(2026, 7, 17, 12, 0, 0).unwrap();
    let username = Username::parse("alice").unwrap();
    let user = repository
        .create_user(
            &username,
            "$argon2id$test-only",
            true,
            true,
            cutoff - Duration::days(30),
        )
        .await
        .unwrap();
    let snapshot = repository
        .find_credential(&username)
        .await
        .unwrap()
        .unwrap();

    let create_session = async |days: i64, expires: Option<i64>, marker| {
        let mut draft = session(cutoff - Duration::days(days), [marker; 32]);
        draft.expires_at = expires.map(|n| cutoff - Duration::days(n));
        repository
            .issue_session(&snapshot, draft)
            .await
            .unwrap()
            .id()
    };
    let issue_ticket = async |session_id, created: chrono::DateTime<Utc>, marker| {
        let ticket_id = Uuid::new_v4();
        tickets
            .issue(PlaybackTicketDraft {
                id: ticket_id,
                auth_session_id: session_id,
                user_id: user.id(),
                item_id: CatalogItemId::new(),
                media_source_id: PresentationKey::new(),
                play_session_id: Uuid::new_v4(),
                token_digest: [marker; 32],
                expires_at: created + Duration::hours(3),
                created_at: created,
            })
            .await
            .unwrap();
        ticket_id
    };
    let history = create_session(20, Some(10), 1).await;
    let playback_id =
        insert_playback_history(&database, history, user.id(), cutoff - Duration::days(19)).await;
    let historical_ticket = issue_ticket(history, cutoff - Duration::days(19), 30).await;
    let retained = create_session(19, None, 2).await;
    let retained_ticket_id = issue_ticket(retained, cutoff - Duration::hours(1), 29).await;
    repository
        .revoke_session(user.id(), retained, cutoff, "logout")
        .await
        .unwrap();

    let expired = create_session(18, Some(8), 3).await;
    for marker in [31_u8, 32_u8] {
        issue_ticket(expired, cutoff - Duration::days(18), marker).await;
    }
    let revoked = create_session(17, None, 4).await;
    repository
        .revoke_session(user.id(), revoked, cutoff - Duration::days(10), "logout")
        .await
        .unwrap();
    let active = create_session(25, None, 5).await;
    let recent = create_session(-1, Some(-2), 6).await;
    assert_eq!(repository.prune_old_sessions(cutoff, 0).await.unwrap(), 0);
    assert_eq!(
        count_rows(&database, "playback_tickets", "id", historical_ticket).await,
        1
    );
    // Old tickets are reclaimed even when the parent session holds playback history.
    assert_eq!(repository.prune_old_sessions(cutoff, 1).await.unwrap(), 1);
    assert_eq!(
        count_rows(&database, "playback_tickets", "id", historical_ticket).await,
        0
    );
    assert_eq!(
        count_rows(&database, "auth_sessions", "id", expired).await,
        0
    );
    assert_eq!(
        count_rows(&database, "playback_tickets", "auth_session_id", expired).await,
        0
    );
    assert_eq!(repository.prune_old_sessions(cutoff, 10).await.unwrap(), 1);
    assert_eq!(repository.prune_old_sessions(cutoff, 10).await.unwrap(), 0);
    assert_eq!(
        count_rows(&database, "auth_sessions", "id", revoked).await,
        0
    );
    for kept in [history, retained, active, recent] {
        assert_eq!(count_rows(&database, "auth_sessions", "id", kept).await, 1);
    }
    assert_eq!(
        count_rows(&database, "playback_sessions", "id", playback_id).await,
        1
    );
    assert_eq!(
        count_rows(&database, "playback_tickets", "id", retained_ticket_id).await,
        1
    );
}
