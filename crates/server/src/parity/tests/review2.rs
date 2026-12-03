//! Second review round of #495: fresh planted differences against the new
//! rules. Each test asserts what the contract asks; a failure is a false
//! clean or a confirmation the rules lose.

use super::*;
use chrono::Datelike;

fn after() -> Value {
    json!((Utc::now() + Duration::seconds(5)).to_rfc3339())
}

fn aggregate<'a>(
    findings: &'a [ParityFinding],
    entity: &str,
    pairs: &[(&str, Value)],
) -> Option<&'a ParityFinding> {
    findings.iter().find(|f| {
        f.entity == entity
            && f.aggregate_key.as_ref().is_some_and(|k| {
                pairs
                    .iter()
                    .all(|(name, value)| k.get(*name) == Some(value))
            })
    })
}

fn month_of(day: NaiveDate) -> String {
    day.format("%Y-%m").to_string()
}

/// R1: sixty 0.33 h entries (20 meetings a week typed as 0.33) give a
/// conversion bias of 12 minutes and 19.80 USD. A 10-minute billable entry
/// created in Horae on that project is counted (records: created_in_horae)
/// and its totals must still differ; the triangle bound calls them
/// rounding.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn r1_conversion_slack_does_not_hide_an_entry_created_in_horae(pool: PgPool) {
    let older = today() - Duration::days(70);
    let first = older.with_day(1).unwrap();
    let mut world = World::new();
    for i in 0..60 {
        world.entries.push(entry(
            1000 + i,
            first + Duration::days(i / 3),
            "0.33",
            2,
            "100",
        ));
    }
    let harness = Harness::import(pool, world).await;
    let source = harness.horae_entry(14).await;
    sqlx::query(
        r#"INSERT INTO time_entries
           SELECT (jsonb_populate_record(NULL::time_entries, to_jsonb(te) || jsonb_build_object(
                    'id', $2::uuid, 'minutes', 10, 'rounded_minutes', NULL, 'harvest_id', NULL,
                    'notes', 'created in Horae'))).*
             FROM time_entries te WHERE te.id = $1"#,
    )
    .bind(source)
    .bind(Uuid::now_v7())
    .execute(&harness.pool)
    .await
    .unwrap();
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let report = aggregate(
        &findings,
        "report_project",
        &[("project", json!(2)), ("month", json!(month_of(older)))],
    );
    let uninvoiced = aggregate(&findings, "uninvoiced", &[("client", json!(1))]);
    let shown = |f: Option<&ParityFinding>| {
        f.map(|f| {
            (
                f.class.clone(),
                f.rule.clone(),
                f.fields.clone(),
                f.bound.clone(),
            )
        })
    };
    eprintln!("R1 report_project: {:#?}", shown(report));
    eprintln!("R1 uninvoiced: {:#?}", shown(uninvoiced));
    assert_eq!(report.map(class), Some(("different", None)), "report");
    assert!(
        findings
            .iter()
            .filter(|f| f.entity == "uninvoiced"
                && f.aggregate_key.as_ref().is_some_and(|k| k["client"] == 1))
            .all(|f| f.class == "different"),
        "uninvoiced"
    );
}

/// R2: a difference seen on night 1, hidden as stale on night 2 by a timer
/// someone ran on the project, and seen again on night 3, was in two
/// compared runs: it is confirmed on night 3.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn r2_a_stale_night_does_not_reset_confirmation(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    harness.world().off_by_a_cent = Some(8);
    let key = [("project", json!(8)), ("month", json!(month_of(today())))];
    let (_, night1) = harness.run(ParityMonths::Nightly).await;
    {
        let mut world = harness.world();
        let mut timer = entry(200, today(), "0.1", 8, "100");
        timer["is_running"] = json!(true);
        timer["created_at"] = after();
        timer["updated_at"] = after();
        world.entries.push(timer);
    }
    let (_, night2) = harness.run(ParityMonths::Nightly).await;
    harness.world().entries.retain(|e| e["id"] != 200);
    let (summary3, night3) = harness.run(ParityMonths::Nightly).await;
    let states: Vec<_> = [&night1, &night2, &night3]
        .iter()
        .map(|n| {
            aggregate(n, "report_project", &key)
                .map(|f| (class(f).0.to_owned(), f.rule.clone(), f.confirmed))
        })
        .collect();
    eprintln!(
        "R2 nights: {states:?}; night 3 unexplained {}",
        summary3.unexplained
    );
    let third = aggregate(&night3, "report_project", &key).expect("night 3 finding");
    assert_eq!(class(third), ("different", None));
    assert!(third.confirmed, "{states:?}");
}

/// R3: Harvest's project report is a cent off on both nights; on night 2
/// a Horae entry of the same project is also edited. The cent difference
/// was there on both nights, but the finding's field set changed.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn r3_a_persisting_difference_stays_confirmed_when_another_field_joins(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    harness.world().off_by_a_cent = Some(8);
    let key = [("project", json!(8)), ("month", json!(month_of(today())))];
    let (_, night1) = harness.run(ParityMonths::Nightly).await;
    let id = harness.horae_entry(17).await;
    sqlx::query("UPDATE time_entries SET minutes = 45 WHERE id = $1")
        .bind(id)
        .execute(&harness.pool)
        .await
        .unwrap();
    let (summary2, night2) = harness.run(ParityMonths::Nightly).await;
    let states: Vec<_> = [&night1, &night2]
        .iter()
        .map(|n| {
            aggregate(n, "report_project", &key).map(|f| {
                (
                    class(f).0.to_owned(),
                    f.fields.iter().map(|x| x.field.clone()).collect::<Vec<_>>(),
                    f.confirmed,
                )
            })
        })
        .collect();
    eprintln!(
        "R3 nights: {states:?}; night 2 unexplained {}",
        summary2.unexplained
    );
    let second = aggregate(&night2, "report_project", &key).expect("night 2 finding");
    assert!(second.confirmed, "{states:?}");
}

/// R4: the by-person subtraction. Horae holds the by-person entry 13 on
/// project 8 instead of 7: the client's amount must not be unsupported.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn r4_a_by_person_entry_moved_in_horae_is_not_unsupported(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let entry = harness.horae_entry(13).await;
    let project: Uuid = sqlx::query_scalar(
        "SELECT horae_id FROM harvest_import_map
          WHERE org_id = $1 AND harvest_entity_type = 'project' AND harvest_import_id = 8",
    )
    .bind(harness.org)
    .fetch_one(&harness.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE time_entries SET project_id = $2 WHERE id = $1")
        .bind(entry)
        .bind(project)
        .execute(&harness.pool)
        .await
        .unwrap();
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let client = aggregate(
        &findings,
        "report_client",
        &[("client", json!(1)), ("month", json!(month_of(today())))],
    );
    eprintln!(
        "R4 client: {:#?}",
        client.map(|f| (f.class.clone(), f.rule.clone(), f.fields.clone()))
    );
    let unsupported: Vec<_> = findings
        .iter()
        .filter(|f| f.rule.as_deref() == Some("unsupported") && f.entity != "billing_mode")
        .collect();
    assert!(unsupported.is_empty(), "{unsupported:#?}");
    assert_eq!(client.map(class), Some(("different", None)));
}
