//! The operations against a fake upstream: they do what it answers, and
//! with none registered they run as before the mirror.

use std::sync::Mutex;

use horae_core::permissions::catalog::BuiltInProfile;
use sqlx::PgPool;

use super::*;
use crate::models::client::ClientProfile;
use crate::ops::{Caller, begin, clients};
use crate::testing::{SeedIds, seed};

struct Fake {
    answer: Gate,
    asked: Mutex<Vec<(Entity, Option<Uuid>)>>,
}

impl Fake {
    fn new(answer: Gate) -> Arc<Self> {
        Arc::new(Self {
            answer,
            asked: Mutex::new(Vec::new()),
        })
    }
}

impl Upstream for Fake {
    fn gate<'a>(
        &'a self,
        _tx: &'a mut Tx,
        _actor: &'a Actor,
        entity: Entity,
        record: Option<Uuid>,
    ) -> GateFuture<'a> {
        self.asked.lock().unwrap().push((entity, record));
        Box::pin(async move { Ok(self.answer) })
    }
}

const REFUSAL: Refusal = Refusal {
    code: "elsewhere_read_only",
    message: "Owned elsewhere.",
};

async fn create_client(pool: &PgPool, ids: &SeedIds) -> Result<(), OpError> {
    let mut write = begin(pool, Caller::session(ids.org_id, ids.user_id))
        .await
        .unwrap();
    let profile = ClientProfile {
        name: "Fresh".into(),
        currency: "EUR".into(),
        address: None,
        tax_id: None,
    };
    clients::create(&mut write.tx, &write.actor, &profile, "")
        .await
        .map(|_| ())
}

async fn archive_client(pool: &PgPool, ids: &SeedIds) -> Result<(), OpError> {
    let mut write = begin(pool, Caller::session(ids.org_id, ids.user_id))
        .await
        .unwrap();
    clients::set_active(&mut write.tx, &write.actor, ids.client_id, false)
        .await
        .map(|_| ())
}

/// A fresh registry stands for a test binary in which no test has run yet.
#[test]
fn a_test_build_answers_without_any_test_registering_first() {
    let fresh = OnceLock::new();
    assert!(resolve(&fresh).is_some());
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_allowing_upstream_lets_the_operation_run(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    let fake = Fake::new(Gate::Allow);
    let result = scoped(Some(fake.clone()), create_client(&pool, &ids)).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(*fake.asked.lock().unwrap(), [(Entity::Client, None)]);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_read_only_answer_refuses_with_the_upstreams_code(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    let fake = Fake::new(Gate::ReadOnly(REFUSAL));
    let result = scoped(Some(fake.clone()), archive_client(&pool, &ids)).await;
    let error = result.unwrap_err();
    assert_eq!(error.to_string(), REFUSAL.message);
    assert_eq!(
        error.detail().and_then(|detail| detail.reason),
        Some(REFUSAL.code)
    );
    assert_eq!(
        *fake.asked.lock().unwrap(),
        [(Entity::Client, Some(ids.client_id))]
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn with_no_upstream_every_gate_allows(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    // The Harvest mirror is on, but nothing answers for it.
    sqlx::query!(
        "INSERT INTO harvest_mirrors (id, org_id, state, authority_id, enabled_at)
         VALUES ($1, $2, 'on', $3, now())",
        Uuid::now_v7(),
        ids.org_id,
        ids.user_id,
    )
    .execute(&pool)
    .await
    .unwrap();
    let result = scoped(None, create_client(&pool, &ids)).await;
    assert!(result.is_ok(), "{result:?}");
    let mut read = begin(&pool, Caller::session(ids.org_id, ids.user_id))
        .await
        .unwrap();
    let refuses = scoped(None, refuses_new(&mut read.tx, &read.actor)).await;
    assert!(!refuses.unwrap());
}
