//! Review of #495: planted differences that must not come out clean. Each
//! test asserts the behaviour the contract asks for; a failure is a false
//! clean.

use super::*;

fn after() -> Value {
    json!((Utc::now() + Duration::seconds(5)).to_rfc3339())
}

async fn set_minutes(pool: &PgPool, id: Uuid, minutes: i32) {
    sqlx::query("UPDATE time_entries SET minutes = $2 WHERE id = $1")
        .bind(id)
        .bind(minutes)
        .execute(pool)
        .await
        .unwrap();
}

fn report<'a>(
    findings: &'a [ParityFinding],
    entity: &str,
    key: &str,
    id: i64,
) -> Option<&'a ParityFinding> {
    findings.iter().find(|f| {
        f.entity == entity
            && f.aggregate_key
                .as_ref()
                .is_some_and(|k| k[key] == id && k.get("currency").is_some_and(|c| c == "USD"))
    })
}

/// A person edited in Harvest after the import (any profile change) makes
/// every day they worked stale, for every aggregate of every client: an
/// unrelated report error in the same month is hidden.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn p1_a_person_update_does_not_hide_an_unrelated_report_error(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    {
        let mut world = harness.world();
        world.off_by_a_cent = Some(8);
        world.users[0]["updated_at"] = after();
    }
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let found = report(&findings, "report_project", "project", 8).expect("project 8 finding");
    assert_eq!(class(found), ("different", None), "{found:#?}");
}

/// An entry of another project edited after the import makes the whole
/// month stale for project 8 too.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn p1b_an_unrelated_entry_edit_does_not_hide_a_report_error(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    {
        let mut world = harness.world();
        world.off_by_a_cent = Some(8);
        let other = world.entries.iter_mut().find(|e| e["id"] == 12).unwrap();
        other["updated_at"] = after();
    }
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let found = report(&findings, "report_project", "project", 8).expect("project 8 finding");
    assert_eq!(class(found), ("different", None), "{found:#?}");
}

/// Any record changed after the snapshot, of any client, makes every
/// uninvoiced finding stale.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn p2_another_clients_change_does_not_hide_an_uninvoiced_difference(pool: PgPool) {
    let mut world = World::new();
    world.clients.push(json!({
        "id": 5, "name": "Other", "currency": "USD", "is_active": true,
        "address": null, "updated_at": OLD,
    }));
    let mut other = project(9, "Other", "Tasks");
    other["client"] = json!({"id": 5});
    world.projects.push(other);
    world.task_assignments.push(assignment(34, 9, "100"));
    let mut old = entry(19, today() - Duration::days(400), "1", 9, "100");
    old["client"] = json!({"id": 5});
    world.entries.push(old);
    let harness = Harness::import(pool, world).await;
    let changed = harness.horae_entry(11).await;
    set_minutes(&harness.pool, changed, 75).await;
    {
        let mut world = harness.world();
        let other = world.projects.iter_mut().find(|p| p["id"] == 9).unwrap();
        other["updated_at"] = after();
    }
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let found = findings
        .iter()
        .find(|f| {
            f.entity == "uninvoiced"
                && f.aggregate_key.as_ref().is_some_and(|k| k["client"] == 1)
                && f.fields.iter().any(|x| x.field == "uninvoiced_minutes")
        })
        .expect("uninvoiced minutes finding for client 1");
    assert_eq!(class(found), ("different", None), "{found:#?}");
}

/// One entry on a project billed by person makes every person, client and
/// task aggregate that includes it "unsupported" when only the amount
/// differs, whatever project the difference comes from.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn p3_a_by_person_project_does_not_hide_a_rate_error_elsewhere(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let second = harness.horae_entry(12).await;
    sqlx::query(
        "UPDATE project_tasks SET rate_cents = 12000
          WHERE project_id = (SELECT project_id FROM time_entries WHERE id = $1)",
    )
    .bind(second)
    .execute(&harness.pool)
    .await
    .unwrap();
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let mut hidden = Vec::new();
    for (entity, key, id) in [
        ("report_person", "person", 4),
        ("report_client", "client", 1),
        ("report_task", "task", 3),
    ] {
        let found = report(&findings, entity, key, id)
            .filter(|f| {
                f.aggregate_key.as_ref().unwrap()["month"] == today().format("%Y-%m").to_string()
            })
            .unwrap_or_else(|| panic!("{entity} finding"));
        if class(found) != ("different", None) {
            hidden.push((entity, class(found)));
        }
    }
    assert!(hidden.is_empty(), "hidden: {hidden:?}");
}

/// The nightly rotation compares an older month every few nights, and a
/// finding is confirmed only when the previous run had it: an older month's
/// report difference is never confirmed.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn p4_an_older_month_difference_is_eventually_confirmed(pool: PgPool) {
    let mut world = World::new();
    let old_day = today() - Duration::days(3 * 365);
    world.entries.push(entry(18, old_day, "1", 2, "100"));
    let harness = Harness::import(pool, world).await;
    let old = harness.horae_entry(18).await;
    set_minutes(&harness.pool, old, 30).await;
    let month = old_day.format("%Y-%m").to_string();
    let mut seen = Vec::new();
    for night in 0..4 {
        let (summary, findings) = harness.run(ParityMonths::Nightly).await;
        // Make the runs a night apart, as the scheduler would.
        sqlx::query(
            "UPDATE harvest_parity_runs SET started_at = started_at - make_interval(days => $2)
              WHERE id = $1",
        )
        .bind(summary.id)
        .bind(10 - night)
        .execute(&harness.pool)
        .await
        .unwrap();
        let found = findings.iter().find(|f| {
            f.entity == "report_project"
                && f.aggregate_key
                    .as_ref()
                    .is_some_and(|k| k["project"] == 2 && k["month"] == month)
        });
        seen.push(found.map(|f| f.confirmed));
    }
    assert!(
        seen.contains(&Some(true)),
        "older month per night: {seen:?}"
    );
}

/// A difference whose value moves every night (a growing total, an edited
/// entry) gets a new fingerprint each run and is never unexplained.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn p5_a_moving_difference_is_unexplained_on_the_second_night(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let changed = harness.horae_entry(11).await;
    set_minutes(&harness.pool, changed, 75).await;
    let (first, _) = harness.run(ParityMonths::Nightly).await;
    set_minutes(&harness.pool, changed, 74).await;
    let (second, _) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(first.unexplained, 0);
    assert!(second.unexplained >= 1, "pending {}", second.pending);
}

/// Report hours: each entry is whole quarter hours, so there is nothing to
/// round, but the bound allows half a minute per entry: 30 minutes over 60
/// entries go missing as "rounding".
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn p6_missing_half_hour_is_not_rounding(pool: PgPool) {
    let mut world = World::new();
    let day = today();
    for id in 100..160 {
        let mut quarter = entry(id, day, "0.25", 8, "100");
        quarter["billable"] = json!(false);
        world.entries.push(quarter);
    }
    let harness = Harness::import(pool, world).await;
    for id in [100, 101] {
        let horae = harness.horae_entry(id).await;
        sqlx::query("DELETE FROM time_entries WHERE id = $1")
            .bind(horae)
            .execute(&harness.pool)
            .await
            .unwrap();
    }
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let found = report(&findings, "report_project", "project", 8)
        .filter(|f| f.aggregate_key.as_ref().unwrap()["month"] == day.format("%Y-%m").to_string())
        .expect("project 8 finding");
    assert_eq!(class(found), ("different", None), "{found:#?}");
}
