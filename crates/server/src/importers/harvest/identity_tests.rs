use super::api_source::http::ApiHttp;
use super::api_source::http::test_server::{Response, Server};
use super::*;
use crate::testing::seed;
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
    let status = account_switch::status(pool, ids.org_id, true)
        .await
        .unwrap();
    let version = account_switch::Version {
        account_generation: status.account_generation,
        connection_revision: status.connection_revision,
    };
    credentials::store_for_attempt(
        pool,
        ids.org_id,
        ids.user_id,
        KEY,
        "900001",
        "access",
        "refresh",
        None,
        None,
        identity,
        version,
    )
    .await
    .unwrap();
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
