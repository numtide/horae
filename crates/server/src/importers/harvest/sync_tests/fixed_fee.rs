//! A Harvest fixed-fee project becomes a Horae fixed-fee project with its
//! fee, and its time counts as Harvest's reports count it without fixed fees:
//! its hours, no amount.

use super::*;
use crate::ops::{Caller, begin_read};

/// Project 20 bills a fee of 2,000.00, project 21 by the hour; both at a
/// project rate of 100 and with an hour of billable time.
fn fee_data() -> HarvestData {
    let entry = |id: i64, project: i64| {
        json!({"id":id,"spent_date":"2026-01-01","hours":1,"billable":true,"billable_rate":100,
               "project":{"id":project},"task":{"id":3},"user":{"id":4},"updated_at":day(3)})
    };
    HarvestData {
        clients: serde_json::from_value(json!([{"id":1,"name":"Client","currency":"EUR"}]))
            .unwrap(),
        projects: serde_json::from_value(json!([
            {"id":20,"name":"Fixed","client":{"id":1},"bill_by":"Project","hourly_rate":100,
             "is_fixed_fee":true,"fee":2000},
            {"id":21,"name":"Hourly","client":{"id":1},"bill_by":"Project","hourly_rate":100}
        ]))
        .unwrap(),
        tasks: serde_json::from_value(json!([{"id":3,"name":"Task","default_hourly_rate":100}]))
            .unwrap(),
        users: serde_json::from_value(json!([{"id":4,"email":"known@example.com"}])).unwrap(),
        time_entries: serde_json::from_value(json!([entry(40, 20), entry(41, 21)])).unwrap(),
        ..HarvestData::default()
    }
}

/// The project's type, fee mode and fee.
async fn fee(pool: &PgPool, org: Uuid, harvest_id: i64) -> (String, Option<String>, Option<i64>) {
    let project = provenance::lookup(pool, org, EntityType::Project, harvest_id)
        .await
        .unwrap()
        .unwrap();
    let row = sqlx::query!(
        r#"SELECT p.project_type::text AS "project_type!", ps.fee_mode, ps.fee_amount_cents
             FROM projects p JOIN project_settings ps ON ps.project_id = p.id WHERE p.id = $1"#,
        project,
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (row.project_type, row.fee_mode, row.fee_amount_cents)
}

fn fixed(cents: i64) -> (String, Option<String>, Option<i64>) {
    ("fixed_fee".into(), Some("single".into()), Some(cents))
}

async fn import(pool: &PgPool, org: Uuid, data: &HarvestData) -> ImportReport {
    apply_api_data(pool, org, "EUR", ImportMode::Commit, data, day(4))
        .await
        .unwrap()
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_fixed_fee_project_imports_with_its_fee(pool: PgPool) {
    let org = setup(&pool).await;
    let report = import(&pool, org, &fee_data()).await;
    assert!(report.row_errors.is_empty(), "{:?}", report.row_errors);
    assert_eq!(fee(&pool, org, 20).await, fixed(200_000));
    assert_eq!(fee(&pool, org, 21).await.0, "time_and_materials");

    // The report by project: both hours billable, only the hourly one priced.
    let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    let mut read = begin_read(&pool, Caller::session(org, org)).await.unwrap();
    let report = crate::ops::reports::time(
        &mut read.tx,
        &read.actor,
        (date, date),
        "project",
        Default::default(),
    )
    .await;
    let report = read.finish(report).await.unwrap();
    let mut rows: Vec<_> = report
        .iter()
        .map(|row| (row.label.clone(), row.billable_minutes, row.billable_cents))
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        [
            ("Fixed".to_owned(), 60, Some(0)),
            ("Hourly".to_owned(), 60, Some(10_000)),
        ]
    );

    // Uninvoiced: the hourly time only; the fixed-fee time is billed by
    // the fee.
    let mut read = begin_read(&pool, Caller::session(org, org)).await.unwrap();
    let clients = crate::ops::invoices::uninvoiced::list(&mut read.tx, &read.actor).await;
    let clients = read.finish(clients).await.unwrap();
    assert_eq!(clients.len(), 1);
    assert_eq!(clients[0].unbilled_minutes, 60);
    let time: Vec<_> = clients[0].time.iter().map(|t| t.cents).collect();
    assert_eq!(time, [10_000]);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_reimport_follows_harvest_fee_and_mode(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = fee_data();
    import(&pool, org, &data).await;

    data.projects[0].fee = Some("2500".parse().unwrap());
    data.projects[1].is_fixed_fee = true;
    data.projects[1].fee = Some("300".parse().unwrap());
    let report = import(&pool, org, &data).await;
    assert!(report.row_errors.is_empty(), "{:?}", report.row_errors);
    assert_eq!(fee(&pool, org, 20).await, fixed(250_000));
    assert_eq!(fee(&pool, org, 21).await, fixed(30_000));

    data.projects[0].is_fixed_fee = false;
    import(&pool, org, &data).await;
    assert_eq!(fee(&pool, org, 20).await.0, "time_and_materials");
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_fee_horae_cannot_keep_leaves_the_project_hourly(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = fee_data();
    data.projects[0].fee = Some("2000.005".parse().unwrap());
    let report = import(&pool, org, &data).await;
    assert_eq!(report.row_errors.len(), 1, "{:?}", report.row_errors);
    assert_eq!(report.row_errors[0].source_location, "project 20 fee");
    assert_eq!(
        fee(&pool, org, 20).await,
        ("time_and_materials".into(), None, None)
    );
    assert!(report.reconciles());
}
