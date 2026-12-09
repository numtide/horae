use super::api_source::http::ApiHttp;
use super::api_source::http::test_server::{Response, Server};
use super::*;
use crate::testing::seed;
use chrono::{DateTime, Utc};
use horae_core::permissions::catalog::BuiltInProfile;

const KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

fn manager() -> HarvestIdentity {
    HarvestIdentity {
        user: "Ana Sanz".into(),
        role: Some(HarvestRole::Manager),
        company: Some("Demo Harvest".into()),
    }
}

async fn connected(pool: &PgPool) -> crate::testing::SeedIds {
    let ids = seed(pool, BuiltInProfile::Administrator).await;
    connect(pool, &ids, None).await;
    ids
}

async fn connect(pool: &PgPool, ids: &crate::testing::SeedIds, identity: Option<&HarvestIdentity>) {
    credentials::store(
        pool,
        ids.org_id,
        ids.user_id,
        KEY,
        "900001",
        "access",
        "refresh",
        None,
        None,
    )
    .await
    .unwrap();
    if let Some(identity) = identity {
        credentials::save_identity(pool, ids.org_id, identity, None)
            .await
            .unwrap();
    }
}

/// The end of the OAuth callback, with Harvest's data API at `base`.
async fn callback(
    pool: PgPool,
    ids: &crate::testing::SeedIds,
    base: url::Url,
) -> anyhow::Result<()> {
    let status = account_switch::status(&pool, ids.org_id, true).await?;
    let attempt = OAuthAttempt {
        nonce: "nonce".into(),
        user_id: ids.user_id,
        org_id: ids.org_id,
        version: account_switch::Version {
            account_generation: status.account_generation,
            connection_revision: status.connection_revision,
        },
    };
    let tokens = oauth::Tokens {
        access_token: "access".into(),
        refresh_token: "refresh".into(),
        expires_at: None,
        scope: None,
    };
    let cfg = HarvestConfig::for_tests(KEY);
    let http = ApiHttp::local(base);
    keep_connection(&pool, &cfg, &attempt, tokens, "900001".into(), http).await
}

async fn is_connected(pool: &PgPool, org_id: Uuid) -> bool {
    account_switch::status(pool, org_id, true)
        .await
        .unwrap()
        .connected
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn the_callback_connects_and_keeps_who_did(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    let me = Response::json(serde_json::json!({
        "id": 1, "first_name": "Ana", "last_name": "Sanz", "access_roles": ["manager"],
    }));
    let server = Server::start_with_me(me, |url| panic!("read {url}"));
    callback(pool.clone(), &ids, server.base.clone())
        .await
        .unwrap();
    let found = stored(&pool, ids.org_id).await.unwrap();
    assert_eq!(found.user, "Ana Sanz");
    assert_eq!(found.role, Some(HarvestRole::Manager));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn the_callback_connects_when_harvest_will_not_say_who_did(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    let failed = Response {
        status: 500,
        headers: vec![],
        body: vec![],
    };
    let server = Server::start_with_me(failed, |url| panic!("read {url}"));
    callback(pool.clone(), &ids, server.base.clone())
        .await
        .unwrap();
    assert!(is_connected(&pool, ids.org_id).await);
    assert_eq!(stored(&pool, ids.org_id).await, None);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn giving_up_on_a_slow_callback_keeps_the_connection(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    // Takes connections and never answers them.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v2/", silent.local_addr().unwrap());
    let request = callback(pool.clone(), &ids, base.parse().unwrap());
    let gave_up = tokio::time::timeout(std::time::Duration::from_secs(2), request).await;
    assert!(gave_up.is_err(), "the read was not slow");
    assert!(is_connected(&pool, ids.org_id).await);
    // Nothing is locked meanwhile.
    release_import(lock_import(&pool, ids.org_id).await.unwrap())
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_late_answer_is_not_kept_for_a_newer_connection(pool: PgPool) {
    let ids = connected(&pool).await;
    let first = connected_at(&pool, ids.org_id).await;
    connect(&pool, &ids, None).await;
    let second = connected_at(&pool, ids.org_id).await;
    for (connection, expected) in [(first, None), (second, Some(manager()))] {
        credentials::save_identity(&pool, ids.org_id, &manager(), Some(connection))
            .await
            .unwrap();
        assert_eq!(stored(&pool, ids.org_id).await, expected);
    }
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_answer_that_waits_for_a_reconnection_is_not_kept_for_it(pool: PgPool) {
    let ids = connected(&pool).await;
    let org_id = ids.org_id;
    let first = connected_at(&pool, org_id).await;
    // A reconnection that has not committed yet.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query!(
        "UPDATE harvest_credentials SET connected_at = now() WHERE org_id = $1",
        org_id
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE harvest_connection_generations SET connection_revision = connection_revision + 1
          WHERE org_id = $1",
        org_id
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let late = tokio::spawn({
        let pool = pool.clone();
        async move { credentials::save_identity(&pool, org_id, &manager(), Some(first)).await }
    });
    let waiting = async {
        while !sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                              WHERE datname = current_database()
                                AND cardinality(pg_blocking_pids(pid)) > 0) AS "waits!""#
        )
        .fetch_one(&pool)
        .await
        .unwrap()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
        .await
        .expect("the late answer did not wait");
    tx.commit().await.unwrap();
    late.await.unwrap().unwrap();
    assert_eq!(stored(&pool, org_id).await, None);
}

async fn connected_at(pool: &PgPool, org_id: Uuid) -> DateTime<Utc> {
    sqlx::query_scalar!(
        r#"SELECT connected_at AS "connected_at!: DateTime<Utc>"
             FROM harvest_credentials WHERE org_id = $1"#,
        org_id
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_refused_run_stops_asking_to_reconnect_once_harvest_accepts(pool: PgPool) {
    let ids = connected(&pool).await;
    let org_id = ids.org_id;
    let payload = crate::jobs::JobPayload::HarvestApi {
        mode: ImportMode::DryRun,
        sync: SyncScope::Full,
    };
    let policy = crate::config::JobPolicy::default();
    let id = crate::jobs::enqueue(&pool, org_id, &payload, "refused", policy)
        .await
        .unwrap();
    let fail = async |kind: &str| {
        sqlx::query!(
            "UPDATE horae_jobs SET status = 'failed', error_kind = $2, finished_at = now()
              WHERE id = $1",
            id,
            kind,
        )
        .execute(&pool)
        .await
        .unwrap();
    };
    let over = async || {
        let job = crate::jobs::status(&pool, org_id, id)
            .await
            .unwrap()
            .unwrap();
        let listed = crate::jobs::list(&pool, org_id, 1, None).await.unwrap();
        assert_eq!(listed[0].refusal_over, job.refusal_over);
        job.refusal_over
    };
    let administrator = HarvestIdentity {
        role: Some(HarvestRole::Administrator),
        ..manager()
    };
    // A manager Harvest accepts still lacks the rights an administrator has.
    for (kind, accepted, expected) in [
        ("reconnect_required", manager(), true),
        ("users_forbidden", manager(), false),
        ("forbidden", administrator.clone(), true),
        ("unavailable", administrator, false),
    ] {
        fail(kind).await;
        assert!(!over().await, "{kind}");
        credentials::save_identity(&pool, org_id, &accepted, None)
            .await
            .unwrap();
        assert_eq!(over().await, expected, "{kind}");
    }
    // Anyone who reconnects may have them.
    fail("users_forbidden").await;
    assert!(!over().await);
    connect(&pool, &ids, None).await;
    assert!(over().await);
}

async fn stored(pool: &PgPool, org_id: Uuid) -> Option<HarvestIdentity> {
    account_switch::status(pool, org_id, true)
        .await
        .unwrap()
        .identity
}

async fn check(
    pool: &PgPool,
    org_id: Uuid,
    server: &Server,
) -> Result<ConnectionCheck, ApiImportError> {
    let http = ApiHttp::local(server.base.clone());
    check_connection_with(pool, org_id, &HarvestConfig::for_tests(KEY), http).await
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn connecting_keeps_who_connected_and_reconnecting_replaces_it(pool: PgPool) {
    let ids = connected(&pool).await;
    assert_eq!(stored(&pool, ids.org_id).await, None);
    connect(&pool, &ids, Some(&manager())).await;
    assert_eq!(stored(&pool, ids.org_id).await, Some(manager()));
    // Someone else may have connected: what was known of the last one is wrong.
    connect(&pool, &ids, None).await;
    assert_eq!(stored(&pool, ids.org_id).await, None);
    connect(&pool, &ids, Some(&manager())).await;
    credentials::disconnect(&pool, ids.org_id, ids.user_id)
        .await
        .unwrap();
    assert_eq!(stored(&pool, ids.org_id).await, None);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn checking_the_connection_keeps_who_it_acts_as(pool: PgPool) {
    let ids = connected(&pool).await;
    let other = connected(&pool).await;
    let me = Response::json(serde_json::json!({
        "id": 1, "first_name": "Ana", "last_name": "Sanz",
        "access_roles": ["manager", "invoices_manager"],
    }));
    let server = Server::start_with_me(me, |url| panic!("read {url}"));
    let before = account_switch::status(&pool, ids.org_id, true)
        .await
        .unwrap();
    let checked = check(&pool, ids.org_id, &server).await.unwrap();
    assert_eq!(checked, ConnectionCheck::Accepted);
    let after = account_switch::status(&pool, ids.org_id, true)
        .await
        .unwrap();
    // The fixture's company has no name.
    let found = HarvestIdentity {
        company: None,
        ..manager()
    };
    assert_eq!(after.identity, Some(found));
    // A check is not a new connection: it stales no work under way.
    assert_eq!(after.connection_revision, before.connection_revision);
    assert_eq!(stored(&pool, other.org_id).await, None);
    // The import session is free again.
    check(&pool, ids.org_id, &server).await.unwrap();
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_refused_check_says_so_and_keeps_what_was_known(pool: PgPool) {
    let ids = connected(&pool).await;
    connect(&pool, &ids, Some(&manager())).await;
    let refused = Response {
        status: 401,
        headers: vec![],
        body: vec![],
    };
    let server = Server::start_with_me(refused, |url| panic!("read {url}"));
    let checked = check(&pool, ids.org_id, &server).await.unwrap();
    assert_eq!(checked, ConnectionCheck::Refused);
    assert_eq!(stored(&pool, ids.org_id).await, Some(manager()));
    let marked = sqlx::query_scalar!(
        r#"SELECT refused_at IS NOT NULL AS "marked!" FROM harvest_credentials WHERE org_id = $1"#,
        ids.org_id,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(marked);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_check_waits_for_no_import_and_needs_a_connection(pool: PgPool) {
    let ids = connected(&pool).await;
    let server = Server::start(|url| panic!("read {url}"));
    let import = lock_import(&pool, ids.org_id).await.unwrap();
    let busy = check(&pool, ids.org_id, &server).await;
    assert!(matches!(busy, Err(ApiImportError::Busy)), "{busy:?}");
    release_import(import).await.unwrap();
    credentials::disconnect(&pool, ids.org_id, ids.user_id)
        .await
        .unwrap();
    let missing = check(&pool, ids.org_id, &server).await;
    assert!(
        matches!(missing, Err(ApiImportError::NotConnected)),
        "{missing:?}"
    );
}
