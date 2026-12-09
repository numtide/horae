//! Time logged in Harvest after the import, or while a run reads Harvest, is
//! not compared: the entry is in flight and every total it is in is stale,
//! whichever report the total belongs to.

use super::*;

/// Two hours today by person 4 on project 6, logged after the import.
fn late_entry(id: i64) -> Value {
    let after = json!((Utc::now() + Duration::seconds(5)).to_rfc3339());
    let mut late = entry(id, today(), "2", 6, "100");
    late["created_at"] = after.clone();
    late["updated_at"] = after;
    late
}

/// Every total [`late_entry`] is in: the entity, and the group in its key.
const TOTALS: [(&str, &str, i64); 6] = [
    ("report_client", "client", 1),
    ("report_project", "project", 6),
    ("report_task", "task", 3),
    ("report_person", "person", 4),
    ("person_week", "person", 4),
    ("uninvoiced", "client", 1),
];

fn classes<'a>(
    findings: &'a [ParityFinding],
    entity: &str,
    key: &str,
    id: i64,
) -> Vec<(&'a str, Option<&'a str>)> {
    findings
        .iter()
        .filter(|f| f.entity == entity && f.aggregate_key.as_ref().is_some_and(|k| k[key] == id))
        .map(class)
        .collect()
}

fn assert_stale(findings: &[ParityFinding], entity: &str, key: &str, id: i64) {
    let classes = classes(findings, entity, key, id);
    assert!(!classes.is_empty(), "no {entity} finding of {key} {id}");
    assert!(
        classes.iter().all(|c| *c == ("known", Some("stale"))),
        "{entity} of {key} {id}: {classes:?}"
    );
}

async fn set_minutes(harness: &Harness, harvest_id: i64, minutes: i32) {
    let id = harness.horae_entry(harvest_id).await;
    sqlx::query("UPDATE time_entries SET minutes = $2 WHERE id = $1")
        .bind(id)
        .bind(minutes)
        .execute(&harness.pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_entry_created_after_the_import_makes_every_total_it_is_in_stale(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    harness.world().entries.push(late_entry(50));
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded", "{:?}", summary.error);
    let late = find(&findings, "time_entry", |f| f.harvest_id == Some(50));
    assert_eq!(class(late), ("known", Some("in_flight")));
    for (entity, key, id) in TOTALS {
        assert_stale(&findings, entity, key, id);
    }
    assert_eq!((summary.unexplained, summary.pending), (0, 0));
}

/// The entries are listed once, before the reports, and reading the reports
/// of every month takes long: an entry logged meanwhile is in the reports
/// read after it and not in that listing.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_entry_created_while_the_reports_are_read_makes_its_totals_stale(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    harness.world().during_run.push(late_entry(50));
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded", "{:?}", summary.error);
    let late = find(&findings, "time_entry", |f| f.harvest_id == Some(50));
    assert_eq!(class(late), ("known", Some("in_flight")));
    for (entity, key, id) in TOTALS {
        assert_stale(&findings, entity, key, id);
    }
    assert_eq!((summary.unexplained, summary.pending), (0, 0));
}

/// An entry moved to another project while the reports are read: the totals
/// of where it was listed and of where it is now are both stale.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_entry_moved_while_the_reports_are_read_makes_both_places_stale(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let mut moved = late_entry(12);
    moved["hours"] = num("0.5");
    moved["rounded_hours"] = num("0.5");
    moved["project"] = json!({"id": 8});
    moved["created_at"] = json!(OLD);
    harness.world().during_run.push(moved);
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded", "{:?}", summary.error);
    let entry = find(&findings, "time_entry", |f| f.harvest_id == Some(12));
    assert_eq!(class(entry), ("known", Some("in_flight")));
    assert_stale(&findings, "report_project", "project", 6);
    assert_stale(&findings, "report_project", "project", 8);
    assert_eq!((summary.unexplained, summary.pending), (0, 0));
}

/// Another person's totals hold none of the late entry: their difference
/// stands, and so does the one of a project the entry is not on.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_difference_without_an_entry_in_flight_stays_a_difference(pool: PgPool) {
    let mut world = World::new();
    world.users.push(json!({
        "id": 5, "email": "other@example.com", "first_name": "Other",
        "last_name": "User", "is_active": true, "timezone": null, "updated_at": OLD,
    }));
    let mut theirs = entry(20, today(), "1", 8, "100");
    theirs["user"] = json!({"id": 5});
    world.entries.push(theirs);
    let harness = Harness::import(pool, world).await;
    set_minutes(&harness, 20, 30).await;
    harness.world().during_run.push(late_entry(50));
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded", "{:?}", summary.error);
    for (entity, key, id) in [
        ("report_person", "person", 5),
        ("person_week", "person", 5),
        ("report_project", "project", 8),
    ] {
        assert_eq!(
            classes(&findings, entity, key, id),
            [("different", None)],
            "{entity}"
        );
    }
    assert_stale(&findings, "report_person", "person", 4);
    assert_stale(&findings, "person_week", "person", 4);
    assert!(summary.pending > 0);
}
