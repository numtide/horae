//! `spend_rows` prices groups of entries that price alike. It must return, to
//! the cent, what pricing every entry on its own returns (`spend_per_entry.sql`).

use horae_core::permissions::catalog::Permission;
use sqlx::PgPool;
use uuid::Uuid;

use crate::ops::projects::reads;
use crate::ops::{Caller, begin_read};
use crate::testing::pricing_fixture;

const PER_ENTRY: &str = include_str!("spend_per_entry.sql");

type Row = (Uuid, i64, Option<i64>);

/// The grouped and the per-entry spend for `viewer`, read in one transaction.
async fn grouped_and_per_entry(
    pool: &PgPool,
    org_id: Uuid,
    viewer_id: Uuid,
    project_id: Option<Uuid>,
    include_money: bool,
) -> (Vec<Row>, Vec<Row>) {
    let mut read = begin_read(pool, Caller::session(org_id, viewer_id))
        .await
        .unwrap();
    let grouped = reads::spend_rows(&mut read.tx, &read.actor, project_id, include_money)
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.project_id, row.spent_minutes, row.spent_cents))
        .collect();
    let actor = &read.actor;
    let per_entry = sqlx::query_as(PER_ENTRY)
        .bind(actor.org_id())
        .bind(actor.id())
        .bind(actor.has(Permission::ProjectReadAll))
        .bind(actor.has(Permission::ProjectReadManaged))
        .bind(actor.has(Permission::BillableRateReadAll))
        .bind(actor.has(Permission::BillableRateReadManaged))
        .bind(project_id)
        .bind(include_money)
        .fetch_all(&mut *read.tx)
        .await
        .unwrap();
    read.finish(Ok(())).await.unwrap();
    (grouped, per_entry)
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn grouped_spend_equals_pricing_each_entry(pool: PgPool) {
    let ids = pricing_fixture(&pool).await;
    for viewer_id in [ids.admin_id, ids.manager_id, ids.member_id] {
        for project_id in [None, Some(ids.legacy_project_id)] {
            for include_money in [true, false] {
                let (grouped, per_entry) =
                    grouped_and_per_entry(&pool, ids.org_id, viewer_id, project_id, include_money)
                        .await;
                assert!(!grouped.is_empty(), "{viewer_id} sees no project");
                assert_eq!(
                    grouped, per_entry,
                    "viewer {viewer_id}, project {project_id:?}, money {include_money}"
                );
            }
        }
    }
    // The administrator's amounts are not all zero, so the comparison above
    // compared prices.
    let (grouped, _) = grouped_and_per_entry(&pool, ids.org_id, ids.admin_id, None, true).await;
    assert!(grouped.iter().filter(|row| row.2 > Some(0)).count() >= 5);
}
