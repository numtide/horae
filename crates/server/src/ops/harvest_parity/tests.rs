use chrono::NaiveTime;
use horae_core::permissions::catalog::BuiltInProfile;
use sqlx::PgPool;

use super::*;
use crate::ops::{self, Caller};
use crate::testing;

async fn tx(pool: &PgPool, org_id: Uuid, user_id: Uuid) -> ops::WriteTx {
    ops::begin(pool, Caller::session(org_id, user_id))
        .await
        .unwrap()
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn only_administrators_reach_parity(pool: PgPool) {
    let admin = testing::seed(&pool, BuiltInProfile::Administrator).await;
    let member = testing::add_person(&pool, &admin, BuiltInProfile::Member).await;
    let ops::WriteTx { mut tx, actor } = tx(&pool, member.org_id, member.user_id).await;
    assert!(matches!(
        overview(&mut tx, &actor).await,
        Err(OpError::Forbidden(_))
    ));
    assert!(matches!(
        run(&mut tx, &actor, ParityMonths::Nightly).await,
        Err(OpError::Forbidden(_))
    ));
    let at = NaiveTime::from_hms_opt(2, 30, 0).unwrap();
    assert!(matches!(
        set_schedule(&mut tx, &actor, true, at).await,
        Err(OpError::Forbidden(_))
    ));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_run_needs_a_connection_and_a_full_import(pool: PgPool) {
    let admin = testing::seed(&pool, BuiltInProfile::Administrator).await;
    let ops::WriteTx { mut tx, actor } = tx(&pool, admin.org_id, admin.user_id).await;
    let overview = overview(&mut tx, &actor).await.unwrap();
    assert!(!overview.ready);
    assert!(overview.schedule.is_none());
    assert!(matches!(
        run(&mut tx, &actor, ParityMonths::Nightly).await,
        Err(OpError::Conflict(message)) if message == NOT_READY
    ));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn the_nightly_schedule_is_off_until_turned_on(pool: PgPool) {
    let admin = testing::seed(&pool, BuiltInProfile::Administrator).await;
    let ops::WriteTx { mut tx, actor } = tx(&pool, admin.org_id, admin.user_id).await;
    let at = NaiveTime::from_hms_opt(2, 30, 0).unwrap();
    let on = set_schedule(&mut tx, &actor, true, at).await.unwrap().value;
    assert!(on.enabled);
    assert_eq!(on.local_time, "02:30");
    let stored = sqlx::query!(
        "SELECT kind, cadence, zone_source, concurrency_key, payload FROM horae_job_schedules
          WHERE org_id = $1 AND name = 'harvest_parity_check'",
        admin.org_id
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        (
            stored.kind.as_str(),
            stored.cadence.as_str(),
            stored.zone_source.as_str()
        ),
        (parity::KIND, "daily", "organization")
    );
    assert_eq!(
        stored.concurrency_key.as_deref(),
        Some(parity::concurrency_key(admin.org_id).as_str())
    );
    assert_eq!(
        stored.payload["payload"]["authority_id"],
        serde_json::json!(admin.user_id)
    );
    let off = set_schedule(&mut tx, &actor, false, at)
        .await
        .unwrap()
        .value;
    assert!(!off.enabled);
}
