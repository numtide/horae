//! A Harvest fixed-fee project becomes a Horae fixed-fee project with its
//! fee, and its time counts as Harvest's reports count it without fixed fees:
//! its hours, no amount.

use super::*;
use crate::importers::harvest::api_source::ApiInvoice;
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

/// A Harvest invoice of `amount` with one line on project 20.
fn fee_invoice(id: i64, amount: &str) -> serde_json::Value {
    let amount: serde_json::Value = serde_json::from_str(amount).unwrap();
    json!({"id": id, "client": {"id": 1}, "number": id.to_string(), "purchase_order": "",
           "amount": amount, "due_amount": 0, "tax": null, "tax_amount": 0, "tax2": null,
           "tax2_amount": 0, "discount": null, "discount_amount": 0, "subject": "Fee",
           "notes": null, "currency": "EUR", "state": "paid",
           "period_start": null, "period_end": null, "issue_date": "2026-01-15",
           "due_date": "2026-02-15", "paid_date": "2026-01-20", "updated_at": day(3),
           "line_items": [{"id": id * 10, "kind": "Service", "description": "Fixed fee",
                           "quantity": 1, "unit_price": amount, "amount": amount,
                           "taxed": false, "taxed2": false, "project": {"id": 20}}]})
}

/// The fee the Uninvoiced view lists as due, and the fee line an invoice
/// preview offers: whether it is selected and its remaining balance.
async fn fee_due(pool: &PgPool, org: Uuid) -> (Vec<i64>, Option<(bool, i64)>) {
    let mut read = begin_read(pool, Caller::session(org, org)).await.unwrap();
    let clients = crate::ops::invoices::uninvoiced::list(&mut read.tx, &read.actor).await;
    let clients = read.finish(clients).await.unwrap();
    let due = clients
        .iter()
        .flat_map(|client| client.fees.iter().map(|fee| fee.cents))
        .collect();

    let client = clients
        .first()
        .map(|client| client.client_id)
        .unwrap_or_default();
    let mut read = begin_read(pool, Caller::session(org, org)).await.unwrap();
    let period = (
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        read.actor.organization().unwrap().today(),
    );
    let preview = crate::ops::invoices::preview::prepare(
        &mut read.tx,
        &read.actor,
        client,
        period,
        None,
        None,
        None,
    )
    .await;
    let preview = read.finish(preview).await.unwrap();
    let line = preview.lines.iter().find_map(|line| {
        line.fee_balance
            .map(|balance| (line.selected, balance.remaining_cents))
    });
    (due, line)
}

async fn set_status(pool: &PgPool, org: Uuid, harvest_id: i64, status: &str) {
    sqlx::query!(
        "UPDATE invoices SET status = $3::text::invoice_status
          WHERE id = (SELECT invoice_id FROM harvest_invoices
                       WHERE org_id = $1 AND harvest_invoice_id = $2)",
        org,
        harvest_id,
        status,
    )
    .execute(pool)
    .await
    .unwrap();
}

/// A fee Harvest invoiced in part is due for the rest; a void or draft
/// invoice bills none of it until it is issued.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_fee_harvest_invoiced_in_part_is_due_for_the_rest(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = fee_data();
    data.invoices = serde_json::from_value(json!([fee_invoice(900, "800.00")])).unwrap();
    let report = import(&pool, org, &data).await;
    assert!(report.row_errors.is_empty(), "{:?}", report.row_errors);
    assert_eq!(
        fee_due(&pool, org).await,
        (vec![120_000], Some((true, 120_000)))
    );

    set_status(&pool, org, 900, "void").await;
    assert_eq!(
        fee_due(&pool, org).await,
        (vec![200_000], Some((true, 200_000)))
    );

    set_status(&pool, org, 900, "draft").await;
    assert_eq!(
        fee_due(&pool, org).await,
        (vec![200_000], Some((true, 200_000)))
    );
    set_status(&pool, org, 900, "sent").await;
    assert_eq!(
        fee_due(&pool, org).await,
        (vec![120_000], Some((true, 120_000)))
    );
}

/// A Horae invoice for a fee Harvest invoiced in part bills only the rest;
/// the draft editor and the Uninvoiced view then count each invoice once.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_invoice_for_a_fee_harvest_invoiced_in_part_bills_the_rest(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = fee_data();
    data.invoices = serde_json::from_value(json!([fee_invoice(900, "800.00")])).unwrap();
    import(&pool, org, &data).await;
    let lookup = async |entity, id| {
        provenance::lookup(&pool, org, entity, id)
            .await
            .unwrap()
            .unwrap()
    };
    let client = lookup(EntityType::Client, 1).await;
    let project = lookup(EntityType::Project, 20).await;

    let mut write = crate::ops::begin(&pool, Caller::session(org, org))
        .await
        .unwrap();
    let today = write.actor.organization().unwrap().today();
    let generation = crate::ops::invoices::Generation {
        client_id: client,
        period: (chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(), today),
        project_ids: Some(&[project]),
        overrides: None,
        request: None,
    };
    let result = crate::ops::invoices::generate(&mut write.tx, &write.actor, generation).await;
    let invoice = write.commit(result, &crate::ops::NoEvents).await.unwrap();
    let billed: Vec<_> = invoice.lines.iter().map(|line| line.amount_cents).collect();
    assert_eq!(billed, [120_000]);
    assert_eq!(fee_due(&pool, org).await.0, Vec::<i64>::new());

    let mut read = begin_read(&pool, Caller::session(org, org)).await.unwrap();
    let editor =
        crate::ops::invoices::editing::load(&mut read.tx, &read.actor, invoice.invoice.id).await;
    let editor = read.finish(editor).await.unwrap();
    let fees: Vec<_> = editor
        .review
        .fees
        .iter()
        .map(|fee| (fee.other_invoiced_cents, fee.remaining_cents))
        .collect();
    assert_eq!(fees, [(80_000, 0)]);

    // Voided in Harvest's terms: what it billed is due again.
    set_status(&pool, org, 900, "void").await;
    assert_eq!(fee_due(&pool, org).await.0, [80_000]);
}

/// An invoice Harvest deleted stays imported but no longer counts toward
/// the fee, and counts again if Harvest lists it again.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_fee_invoice_harvest_deleted_no_longer_counts(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = fee_data();
    let invoices: Vec<ApiInvoice> = serde_json::from_value(json!([
        fee_invoice(900, "800.00"),
        fee_invoice(901, "100.00")
    ]))
    .unwrap();
    data.invoices = invoices.clone();
    import(&pool, org, &data).await;
    assert_eq!(fee_due(&pool, org).await.0, [110_000]);

    data.invoices = invoices[1..].to_vec();
    let report = import(&pool, org, &data).await;
    assert_eq!(report.invoices_no_longer_listed, 1);
    assert_eq!(fee_due(&pool, org).await.0, [190_000]);

    data.invoices = invoices;
    import(&pool, org, &data).await;
    assert_eq!(fee_due(&pool, org).await.0, [110_000]);

    // A listing shorter than Harvest's total proves no deletion: the
    // invoice it misses still counts, and the run says why.
    data.invoices.truncate(1);
    data.invoices_short = Some("received 1 of the 2 invoices Harvest listed".into());
    let report = import(&pool, org, &data).await;
    assert_eq!(fee_due(&pool, org).await.0, [110_000]);
    assert_eq!(report.invoices_no_longer_listed, 0);
    let skipped: Vec<_> = report
        .row_errors
        .iter()
        .map(|row| (row.source_location.as_str(), row.reason.as_str()))
        .collect();
    assert_eq!(
        skipped,
        [(
            "invoices",
            "received 1 of the 2 invoices Harvest listed; invoices and drafts deleted in Harvest were not looked for"
        )]
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_fee_harvest_invoiced_in_full_is_not_due(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = fee_data();
    data.invoices = serde_json::from_value(json!([
        fee_invoice(900, "1500.00"),
        fee_invoice(901, "500.00")
    ]))
    .unwrap();
    import(&pool, org, &data).await;
    assert_eq!(fee_due(&pool, org).await, (vec![], Some((false, 0))));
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
