//! Harvest records that share a natural key (a client's or task's name, a
//! project's code, or a project's name within its client) are different
//! records: each Harvest id gets its own Horae record, on the first import and
//! on every one after it.

use super::*;

/// Two of each kind with the same natural key, and an entry on each.
fn twins() -> HarvestData {
    HarvestData {
        clients: serde_json::from_value(json!([
            {"id":101,"name":"Client","currency":"USD"},
            {"id":102,"name":"Client","currency":"USD"}
        ]))
        .unwrap(),
        projects: serde_json::from_value(json!([
            {"id":201,"name":"Boot","code":"PO 1","client":{"id":101}},
            {"id":202,"name":"Manager","code":"PO 1","client":{"id":101}},
            {"id":203,"name":"Support","client":{"id":101}},
            {"id":204,"name":"Support","client":{"id":101}}
        ]))
        .unwrap(),
        tasks: serde_json::from_value(json!([
            {"id":301,"name":"Task"},
            {"id":302,"name":"Task"}
        ]))
        .unwrap(),
        users: serde_json::from_value(json!([{"id":4,"email":"known@example.com"}])).unwrap(),
        time_entries: serde_json::from_value(json!([
            {"id":401,"spent_date":"2026-01-01","hours":1,"client":{"id":101},
             "project":{"id":201},"task":{"id":301},"user":{"id":4},"updated_at":day(3)},
            {"id":402,"spent_date":"2026-01-01","hours":2,"client":{"id":101},
             "project":{"id":202},"task":{"id":302},"user":{"id":4},"updated_at":day(3)},
            {"id":403,"spent_date":"2026-01-01","hours":3,"client":{"id":101},
             "project":{"id":204},"task":{"id":301},"user":{"id":4},"updated_at":day(3)}
        ]))
        .unwrap(),
        ..HarvestData::default()
    }
}

async fn record(pool: &PgPool, org: Uuid, entity: EntityType, harvest_id: i64) -> Uuid {
    provenance::lookup(pool, org, entity, harvest_id)
        .await
        .unwrap()
        .unwrap_or_else(|| panic!("{entity:?} {harvest_id} was not imported"))
}

/// Each Harvest id has its own record, and each entry is on its own project
/// and task.
async fn assert_apart(pool: &PgPool, org: Uuid) {
    for (entity, ids) in [
        (EntityType::Client, &[101, 102][..]),
        (EntityType::Project, &[201, 202, 203, 204][..]),
        (EntityType::Task, &[301, 302][..]),
    ] {
        let mut records = Vec::new();
        for &id in ids {
            records.push(record(pool, org, entity, id).await);
        }
        records.sort();
        records.dedup();
        assert_eq!(
            records.len(),
            ids.len(),
            "{entity:?} {ids:?} share a record"
        );
    }
    for (entry, project, task) in [(401, 201, 301), (402, 202, 302), (403, 204, 301)] {
        let stored = sqlx::query!(
            "SELECT project_id, task_id FROM time_entries WHERE id = $1",
            record(pool, org, EntityType::TimeEntry, entry).await,
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(
            (stored.project_id, stored.task_id),
            (
                record(pool, org, EntityType::Project, project).await,
                record(pool, org, EntityType::Task, task).await,
            ),
            "entry {entry}"
        );
    }
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn records_sharing_a_natural_key_import_apart_and_stay_apart(pool: PgPool) {
    let org = setup(&pool).await;

    let first = apply_api_data(&pool, org, "USD", ImportMode::Commit, &twins(), day(4))
        .await
        .unwrap();
    assert!(first.row_errors.is_empty(), "{:?}", first.row_errors);
    assert_eq!(first.summary.projects.created, 4);
    assert_apart(&pool, org).await;

    let again = apply_api_data(&pool, org, "USD", ImportMode::Commit, &twins(), day(5))
        .await
        .unwrap();
    assert!(again.row_errors.is_empty(), "{:?}", again.row_errors);
    assert_eq!(again.summary.projects.created, 0);
    assert_apart(&pool, org).await;
}

/// A record Horae already had, with no Harvest id, is still adopted by the
/// first Harvest record with its natural key; the second gets its own.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_native_record_is_adopted_by_one_harvest_record_only(pool: PgPool) {
    let org = setup(&pool).await;
    let native = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO tasks (id, org_id, name) VALUES ($1, $2, 'Task')",
        native,
        org
    )
    .execute(&pool)
    .await
    .unwrap();

    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &twins(), day(4))
        .await
        .unwrap();
    assert!(report.row_errors.is_empty(), "{:?}", report.row_errors);
    assert_eq!(record(&pool, org, EntityType::Task, 301).await, native);
    assert_apart(&pool, org).await;
}
