//! Importing Harvest invoices and linking the time they billed (spec 025).

use super::checkpoints::{FirstEntry, config, fixture_page};
use super::*;
use horae_core::importers::harvest::types::{
    EntryErrorKind, EntryScan, InvoiceErrorKind, LinkConflictKind, LinkCounts,
};
use horae_core::types::{EntryState, InvoiceStatus};

/// A JSON number keeping its decimal text exactly, as Harvest sends it.
pub(super) fn num(text: &str) -> serde_json::Value {
    serde_json::Value::Number(text.parse().unwrap())
}

pub(super) fn invoice(
    id: i64,
    number: &str,
    state: &str,
    lines: &[&str],
    total: &str,
    due: &str,
) -> serde_json::Value {
    let line_items: Vec<_> = lines
        .iter()
        .enumerate()
        .map(|(n, amount)| {
            json!({"id": id * 10 + n as i64, "kind": "Service", "description": format!("Line {n}"),
                   "quantity": 1, "unit_price": num(amount), "amount": num(amount),
                   "taxed": false, "taxed2": false, "project": {"id": 2}})
        })
        .collect();
    json!({"id": id, "client": {"id": 1}, "number": number, "purchase_order": "PO-7",
           "amount": num(total), "due_amount": num(due), "tax": null, "tax_amount": 0, "tax2": null,
           "tax2_amount": 0, "discount": null, "discount_amount": 0, "subject": "Work",
           "notes": "Thanks", "currency": "USD", "state": state,
           "period_start": "2026-01-01", "period_end": "2026-01-31",
           "issue_date": "2026-02-01", "due_date": "2026-03-01", "paid_date": null,
           "updated_at": day(3), "line_items": line_items})
}

fn entry(id: i64, date: u32, billed_on: Option<i64>) -> serde_json::Value {
    json!({"id": id, "spent_date": format!("2026-01-{date:02}"), "hours": 1.25,
           "project": {"id": 2}, "task": {"id": 3}, "user": {"id": 4},
           "is_billed": billed_on.is_some(),
           "invoice": billed_on.map(|id| json!({"id": id, "number": id.to_string()})),
           "updated_at": day(3)})
}

/// Quickstart §2: invoices of each state, a draft, a number a Horae invoice
/// already has, amounts that do not add up, and entries billed on each, one on
/// an invoice the list does not return, and one not billed.
fn fixture() -> HarvestData {
    let mut data = valid_data();
    let mut partly_paid = invoice(
        100,
        "1001",
        "open",
        &["1000.00", "200.00", "-100.00"],
        "1050.00",
        "450.00",
    );
    partly_paid["discount"] = json!(10);
    partly_paid["discount_amount"] = num("110.00");
    partly_paid["tax"] = num("8.875");
    partly_paid["tax_amount"] = num("50.00");
    partly_paid["tax2"] = json!(2);
    partly_paid["tax2_amount"] = num("10.00");
    partly_paid["line_items"][0]["taxed"] = json!(true);
    partly_paid["line_items"][1]["kind"] = json!("Product");
    let mut paid = invoice(101, "1002", "paid", &["300.00"], "300.00", "0");
    paid["paid_date"] = json!("2026-02-10");
    data.invoices = serde_json::from_value(json!([
        partly_paid,
        paid,
        invoice(102, "1003", "closed", &["50.00"], "50.00", "50.00"),
        invoice(103, "1004", "draft", &["70.00"], "70.00", "70.00"),
        invoice(104, "HORAE-1", "open", &["10.00"], "10.00", "10.00"),
        invoice(105, "1006", "open", &["100.00"], "101.00", "101.00"),
    ]))
    .unwrap();
    data.time_entries = serde_json::from_value(json!([
        entry(10, 10, Some(100)),
        entry(11, 11, Some(101)),
        entry(12, 12, Some(102)),
        entry(13, 13, Some(103)),
        entry(14, 14, Some(104)),
        entry(15, 15, Some(105)),
        entry(16, 16, Some(999)),
        entry(17, 17, None),
    ]))
    .unwrap();
    data
}

/// A Horae-made invoice holding the number Harvest invoice 104 has.
async fn horae_invoice(pool: &PgPool, org: Uuid, number: &str) -> Uuid {
    let client = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO clients (id, org_id, name, currency) VALUES ($1, $2, 'Horae client', 'USD')",
        client,
        org,
    )
    .execute(pool)
    .await
    .unwrap();
    let id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO invoices (id, org_id, client_id, number, status, issued_on, due_on, currency)
         VALUES ($1, $2, $3, $4, 'sent', '2026-01-01', '2026-01-31', 'USD')",
        id,
        org,
        client,
        number,
    )
    .execute(pool)
    .await
    .unwrap();
    id
}

/// Each entry's state and invoice number, by Harvest entry id.
async fn billing(pool: &PgPool, org: Uuid) -> Vec<(i64, EntryState, Option<String>, Option<i32>)> {
    sqlx::query!(
        r#"SELECT m.harvest_import_id, te.state AS "state: EntryState", i.number AS "number?",
                  te.rounded_minutes
           FROM harvest_import_map m
           JOIN time_entries te ON te.id = m.horae_id
           LEFT JOIN invoices i ON i.id = te.invoice_id
           WHERE m.org_id = $1 AND m.harvest_entity_type = 'time_entry'
           ORDER BY 1"#,
        org,
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| {
        (
            row.harvest_import_id,
            row.state,
            row.number,
            row.rounded_minutes,
        )
    })
    .collect()
}

/// Every row an import writes for invoices and links, to compare runs.
async fn snapshot(pool: &PgPool, org: Uuid) -> serde_json::Value {
    sqlx::query_scalar!(
        r#"SELECT jsonb_build_object(
             'invoices', (SELECT jsonb_agg(to_jsonb(i) ORDER BY i.id) FROM invoices i WHERE i.org_id = $1),
             'harvest', (SELECT jsonb_agg(to_jsonb(h) ORDER BY h.invoice_id) FROM harvest_invoices h WHERE h.org_id = $1),
             'lines', (SELECT jsonb_agg(to_jsonb(l) ORDER BY l.invoice_id, l.position) FROM harvest_invoice_lines l WHERE l.org_id = $1),
             'entries', (SELECT jsonb_agg(jsonb_build_array(te.id, te.state, te.invoice_id, te.rounded_minutes, te.updated_at) ORDER BY te.id)
                         FROM time_entries te WHERE te.org_id = $1)
           ) AS "snapshot!""#,
        org,
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The migration loosens Horae's rounding checks for imported invoices only:
/// each still refuses a Horae invoice it refused before, and Closed and
/// rates stay Harvest's.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn horae_invoices_keep_their_checks(pool: PgPool) {
    let org = setup(&pool).await;
    let client = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO clients (id, org_id, name, currency) VALUES ($1, $2, 'C', 'USD')",
        client,
        org
    )
    .execute(&pool)
    .await
    .unwrap();
    // A total of 1000 with `adjust` as both discount and tax: with no rates,
    // only an adjustment of 0 adds up under Horae's rounding.
    let insert = |number: &'static str,
                  source: &'static str,
                  status: &'static str,
                  discount_bps: i16,
                  adjust: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query!(
                "INSERT INTO invoices (id, org_id, client_id, number, issued_on, due_on, currency,
                                       total_cents, discount_cents, tax1_cents, discount_bps,
                                       status, source)
                 VALUES ($1, $2, $3, $4, '2026-01-01', '2026-01-31', 'USD', 1000, $8, $8, $5,
                         $6::text::invoice_status, $7::text::invoice_source)",
                Uuid::now_v7(),
                org,
                client,
                number,
                discount_bps,
                status,
                source,
                adjust,
            )
            .execute(&pool)
            .await
            .map_err(|error| {
                error
                    .as_database_error()
                    .unwrap()
                    .constraint()
                    .unwrap()
                    .to_owned()
            })
        }
    };
    insert("0", "horae", "sent", 0, 0).await.unwrap();
    // Constraints are checked by name, so the first is the one reported.
    assert_eq!(
        insert("1", "horae", "sent", 0, 100).await.unwrap_err(),
        "invoice_discount_exact"
    );
    insert("2", "harvest", "sent", 0, 100).await.unwrap();
    assert_eq!(
        insert("3", "horae", "closed", 0, 0).await.unwrap_err(),
        "invoices_closed_imported"
    );
    insert("4", "harvest", "closed", 0, 100).await.unwrap();
    assert_eq!(
        insert("5", "harvest", "sent", 1000, 100).await.unwrap_err(),
        "invoices_harvest_no_rates"
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_commit_imports_invoices_and_links_the_time_they_billed(pool: PgPool) {
    let org = setup(&pool).await;
    horae_invoice(&pool, org, "HORAE-1").await;
    let source = fixture();
    let before = snapshot(&pool, org).await;

    let preview = apply_api_data(&pool, org, "USD", ImportMode::DryRun, &source, day(4))
        .await
        .unwrap();
    assert_eq!(
        snapshot(&pool, org).await,
        before,
        "a preview writes nothing"
    );
    let commit = apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();

    for report in [&preview, &commit] {
        assert_eq!(
            (
                report.summary.invoices.created,
                report.summary.invoices.errored
            ),
            (4, 2)
        );
        assert_eq!(
            report.summary.links,
            LinkCounts {
                linked: 4,
                unlinked: 0,
                billed_without_invoice: 3,
                conflicts: 0
            }
        );
        let kinds: Vec<_> = report
            .row_errors
            .iter()
            .map(|error| (error.source_location.as_str(), error.invoice_kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("invoice 104 (HORAE-1)", Some(InvoiceErrorKind::NumberTaken)),
                (
                    "invoice 105 (1006)",
                    Some(InvoiceErrorKind::AmountsMismatch)
                ),
            ]
        );
        assert!(report.reconciles());
    }
    assert!(
        commit.row_errors[1].reason.contains("difference of -100"),
        "{:?}",
        commit.row_errors
    );

    let billed = |number: &str| (EntryState::Invoiced, Some(number.to_owned()), Some(75));
    let without = (EntryState::Invoiced, None, Some(75));
    let open = (EntryState::Open, None, None);
    let states: Vec<_> = billing(&pool, org)
        .await
        .into_iter()
        .map(|(id, state, number, rounded)| (id, (state, number, rounded)))
        .collect();
    assert_eq!(
        states,
        [
            (10, billed("1001")),
            (11, billed("1002")),
            (12, billed("1003")),
            (13, billed("1004")),
            (14, without.clone()),
            (15, without.clone()),
            (16, without),
            (17, open),
        ]
    );

    let invoice = sqlx::query!(
        r#"SELECT i.status AS "status: InvoiceStatus", i.total_cents, i.subtotal_cents,
                  i.discount_cents, i.tax1_cents, i.tax2_cents, i.po_number, i.subject, i.notes,
                  h.due_cents, h.discount_rate::text AS "discount_rate?",
                  h.tax1_rate::text AS "tax1_rate?", h.tax2_rate::text AS "tax2_rate?"
           FROM invoices i JOIN harvest_invoices h ON h.invoice_id = i.id
           WHERE i.org_id = $1 AND i.number = '1001'"#,
        org,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(invoice.status, InvoiceStatus::Sent);
    assert_eq!(
        (
            invoice.subtotal_cents,
            invoice.discount_cents,
            invoice.tax1_cents,
            invoice.tax2_cents,
            invoice.total_cents,
            invoice.due_cents
        ),
        (110_000, 11_000, 5000, 1000, 105_000, 45_000)
    );
    assert_eq!(
        (
            invoice.discount_rate.as_deref(),
            invoice.tax1_rate.as_deref(),
            invoice.tax2_rate.as_deref()
        ),
        (Some("10"), Some("8.875"), Some("2"))
    );
    assert_eq!(
        (
            invoice.po_number.as_str(),
            invoice.subject.as_str(),
            invoice.notes.as_deref()
        ),
        ("PO-7", "Work", Some("Thanks"))
    );
    let lines = sqlx::query!(
        r#"SELECT l.kind, l.amount_cents, l.taxed, l.project_id IS NOT NULL AS "project!"
           FROM harvest_invoice_lines l JOIN invoices i ON i.id = l.invoice_id
           WHERE i.org_id = $1 AND i.number = '1001' ORDER BY l.position"#,
        org,
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        lines
            .iter()
            .map(|l| (l.kind.as_str(), l.amount_cents, l.taxed, l.project))
            .collect::<Vec<_>>(),
        [
            ("Service", 100_000, true, true),
            ("Product", 20_000, false, true),
            ("Service", -10_000, false, true)
        ]
    );
    let statuses = sqlx::query!(
        r#"SELECT number, status AS "status: InvoiceStatus" FROM invoices
           WHERE org_id = $1 AND source = 'harvest' ORDER BY number"#,
        org,
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        statuses
            .iter()
            .map(|row| (row.number.as_str(), row.status))
            .collect::<Vec<_>>(),
        [
            ("1001", InvoiceStatus::Sent),
            ("1002", InvoiceStatus::Paid),
            ("1003", InvoiceStatus::Closed),
            ("1004", InvoiceStatus::Draft)
        ]
    );
    let events = sqlx::query_scalar!(
        "SELECT count(*) FROM horae_outbox WHERE org_id = $1 AND event_kind ILIKE '%invoice%'",
        org,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(events, Some(0), "an import raises no invoice events");
}

/// Review H1 and M3: an entry edited in Horae, then billed and unbilled in
/// Harvest, keeps its edit throughout, and is reported rather than updated.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_horae_edit_survives_billing_and_unbilling_in_harvest(pool: PgPool) {
    let org = setup(&pool).await;
    let mut source = valid_data();
    source.time_entries = serde_json::from_value(json!([entry(10, 10, None)])).unwrap();
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE time_entries SET notes = 'edited in Horae' WHERE org_id = $1",
        org
    )
    .execute(&pool)
    .await
    .unwrap();
    let db = &pool;
    let stored = || async move {
        sqlx::query!(
            r#"SELECT te.state::text AS "state!", te.notes, te.invoice_id IS NOT NULL AS "linked!",
                      m.harvest_updated_at AS "version: DateTime<Utc>"
               FROM time_entries te JOIN harvest_import_map m ON m.horae_id = te.id
               WHERE te.org_id = $1"#,
            org,
        )
        .fetch_one(db)
        .await
        .unwrap()
    };

    // Harvest bills it: linked, its fields and Harvest's version kept as they were.
    source.invoices = serde_json::from_value(json!([invoice(
        100,
        "1001",
        "open",
        &["10.00"],
        "10.00",
        "10.00"
    )]))
    .unwrap();
    source.time_entries[0].is_billed = true;
    source.time_entries[0].invoice = serde_json::from_value(json!({"id": 100})).unwrap();
    source.time_entries[0].updated_at = Some(day(5));
    let billed = apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(6))
        .await
        .unwrap();
    assert_eq!(billed.summary.links.linked, 1);
    let after = stored().await;
    assert_eq!(
        (after.state.as_str(), after.notes.as_deref(), after.linked),
        ("invoiced", Some("edited in Horae"), true)
    );
    assert_eq!(
        after.version,
        Some(day(3)),
        "Harvest's edit was not applied"
    );

    // Harvest unbills it with other notes: reopened, the Horae edit kept, reported.
    source.time_entries[0].is_billed = false;
    source.time_entries[0].invoice = None;
    source.time_entries[0].notes = Some("Harvest notes".into());
    source.time_entries[0].updated_at = Some(day(7));
    let unbilled = apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(8))
        .await
        .unwrap();
    assert_eq!(unbilled.summary.links.unlinked, 1);
    assert_eq!(
        unbilled.row_errors[0].entry_kind,
        Some(EntryErrorKind::ChangedInHorae)
    );
    let after = stored().await;
    assert_eq!(
        (after.state.as_str(), after.notes.as_deref(), after.linked),
        ("open", Some("edited in Horae"), false)
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_unchanged_rerun_skips_every_invoice_and_writes_nothing(pool: PgPool) {
    let org = setup(&pool).await;
    horae_invoice(&pool, org, "HORAE-1").await;
    let source = fixture();
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();
    let first = snapshot(&pool, org).await;
    let again = apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(5))
        .await
        .unwrap();
    assert_eq!(
        (
            again.summary.invoices.created,
            again.summary.invoices.updated
        ),
        (0, 0)
    );
    assert_eq!(again.summary.invoices.skipped, 4);
    assert_eq!(again.summary.links, LinkCounts::default());
    assert_eq!(snapshot(&pool, org).await, first);
}

/// The update time `/api/v1` filters on (spec 028) moves when Harvest changes
/// only a line or only the amount due, neither of which is a column of
/// `invoices`, and not when Harvest's version moves with nothing Horae shows.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_reimport_changing_only_a_line_or_the_amount_due_moves_updated_at(pool: PgPool) {
    let org = setup(&pool).await;
    let invoices = |line: &str, due: &str, version: u32| {
        let mut lined = invoice(106, "1007", "open", &["20.00"], "20.00", "20.00");
        lined["line_items"][0]["description"] = json!(line);
        let mut all = json!([
            lined,
            invoice(107, "1008", "open", &["30.00"], "30.00", due),
            invoice(108, "1009", "open", &["40.00"], "40.00", "40.00"),
        ]);
        for invoice in all.as_array_mut().unwrap() {
            invoice["updated_at"] = json!(day(version));
        }
        serde_json::from_value(all).unwrap()
    };
    let stamps = || async {
        sqlx::query!(
            r#"SELECT updated_at AS "updated_at: DateTime<Utc>" FROM invoices
                WHERE org_id = $1 ORDER BY number"#,
            org
        )
        .fetch_all(&pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.updated_at)
        .collect::<Vec<_>>()
    };
    let mut source = valid_data();
    source.invoices = invoices("Line 0", "30.00", 3);
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();
    let imported = stamps().await;

    source.invoices = invoices("Line 0", "30.00", 5);
    let rewritten = apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(5))
        .await
        .unwrap();
    assert_eq!(rewritten.summary.invoices.updated, 3);
    assert_eq!(stamps().await, imported, "new versions showing nothing new");

    source.invoices = invoices("Design review", "10.00", 6);
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(6))
        .await
        .unwrap();
    let changed = stamps().await;
    assert!(changed[0] > imported[0], "a line alone");
    assert!(changed[1] > imported[1], "the amount due alone");
    assert_eq!(changed[2], imported[2], "nothing shown");
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn entries_imported_before_invoices_are_linked_by_a_full_scan(pool: PgPool) {
    let org = setup(&pool).await;
    // A run from before this feature: entries only, no invoices read.
    let mut earlier = fixture();
    earlier.invoices.clear();
    for entry in &mut earlier.time_entries {
        entry.is_billed = false;
        entry.invoice = None;
    }
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &earlier, day(4))
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE harvest_credentials SET synced_watermark = synced_watermark - 'invoice'
         WHERE org_id = $1",
        org
    )
    .execute(&pool)
    .await
    .unwrap();
    let connection = credentials::load(&pool, org, KEY).await.unwrap().unwrap();
    assert_eq!(
        api_source::entry_scan(
            connection.watermark_for(EntityType::TimeEntry),
            connection.watermark_for(EntityType::Invoice),
            false,
        ),
        (EntryScan::Full, None),
        "the first run with invoices reads every entry"
    );

    let mut source = fixture();
    source.invoices.retain(|invoice| invoice.id != 104);
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(5))
        .await
        .unwrap();
    assert_eq!(report.summary.time_entries.skipped, 8);
    assert_eq!(report.summary.links.linked, 4);
    // 104 is no longer listed, 105 does not add up, 999 never was.
    assert_eq!(report.summary.links.billed_without_invoice, 3);
    // The invoice error holds the watermarks back (Q10), and the report says so.
    assert!(report.watermarks_held());

    let connection = credentials::load(&pool, org, KEY).await.unwrap().unwrap();
    let since = connection.watermark_for(EntityType::TimeEntry);
    let mark = connection.watermark_for(EntityType::Invoice);
    assert!(
        mark.is_none(),
        "an invoice error keeps the next run in full"
    );
    // Once invoices have imported, billing changes reach incremental runs
    // through each entry's own `updated_at` (T002).
    assert_eq!(
        api_source::entry_scan(since, Some(day(3)), false),
        (EntryScan::Incremental, since)
    );
}

/// A unit price is kept exactly as written, display only, even with more
/// decimals than the currency; amounts stay in exact hundredths (FR-004).
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn unit_prices_are_kept_as_written(pool: PgPool) {
    let org = setup(&pool).await;
    let mut source = valid_data();
    let mut usd = invoice(401, "4001", "open", &["1000.00"], "1000.00", "1000.00");
    usd["line_items"][0]["quantity"] = num("10.5");
    usd["line_items"][0]["unit_price"] = num("95.2381");
    let mut jpy = invoice(402, "4002", "open", &["161"], "161", "161");
    jpy["currency"] = json!("JPY");
    jpy["line_items"][0]["quantity"] = num("2");
    jpy["line_items"][0]["unit_price"] = num("80.50");
    source.invoices = serde_json::from_value(json!([usd, jpy])).unwrap();
    source.time_entries.clear();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();
    assert_eq!(report.error_count(), 0, "{:?}", report.row_errors);
    assert_eq!(report.summary.invoices.created, 2);
    let lines = sqlx::query!(
        r#"SELECT i.currency, l.unit_price::text AS "unit_price!", l.amount_cents, i.total_cents
           FROM harvest_invoice_lines l JOIN invoices i ON i.id = l.invoice_id
           WHERE i.org_id = $1 ORDER BY i.number"#,
        org,
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        lines
            .iter()
            .map(|l| (
                l.currency.as_str(),
                l.unit_price.as_str(),
                l.amount_cents,
                l.total_cents
            ))
            .collect::<Vec<_>>(),
        [
            ("USD", "95.2381", 100_000, 100_000),
            ("JPY", "80.50", 16_100, 16_100)
        ]
    );
}

/// Harvest bills an hour on a project billed by "none" as a line of quantity
/// 1.0 at 0.0; such an invoice imports and its time is linked.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn zero_amount_lines_import(pool: PgPool) {
    let org = setup(&pool).await;
    let mut source = valid_data();
    let mut zero = invoice(301, "3001", "open", &["0.0"], "0.0", "0.0");
    zero["line_items"][0]["quantity"] = num("1.0");
    source.invoices = serde_json::from_value(json!([zero])).unwrap();
    source.time_entries = serde_json::from_value(json!([entry(10, 10, Some(301))])).unwrap();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();
    assert_eq!(report.error_count(), 0, "{:?}", report.row_errors);
    assert_eq!(
        (report.summary.invoices.created, report.summary.links.linked),
        (1, 1)
    );
    let line = sqlx::query!(
        r#"SELECT l.quantity::text AS "quantity!", l.amount_cents, i.total_cents
           FROM harvest_invoice_lines l JOIN invoices i ON i.id = l.invoice_id
           WHERE i.org_id = $1"#,
        org,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (line.quantity.as_str(), line.amount_cents, line.total_cents),
        ("1.0", 0, 0)
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn reimports_follow_harvest_and_keep_what_horae_billed(pool: PgPool) {
    let org = setup(&pool).await;
    let mut source = fixture();
    source.invoices.retain(|invoice| invoice.id < 104);
    source
        .time_entries
        .retain(|entry| entry.id <= 13 || entry.id == 17);
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();

    // In Harvest: 1001 is paid; a new invoice bills 17; 12 is no longer
    // billed (its invoice was deleted). In Horae: 1002 was voided, which
    // reopened 11, and 13 was moved from the draft 1004 to a Horae invoice.
    let mut next = source.clone();
    next.invoices[0].state = "paid".into();
    next.invoices[0].due_amount = "0".parse().unwrap();
    next.invoices[0].updated_at = day(5);
    next.invoices.retain(|invoice| invoice.id != 102);
    next.invoices.push(
        serde_json::from_value(invoice(106, "1007", "open", &["20.00"], "20.00", "20.00")).unwrap(),
    );
    for entry in &mut next.time_entries {
        match entry.id {
            12 => {
                entry.is_billed = false;
                entry.invoice = None;
                entry.updated_at = Some(day(5));
            }
            17 => {
                entry.is_billed = true;
                entry.invoice = serde_json::from_value(json!({"id": 106})).unwrap();
                entry.updated_at = Some(day(5));
            }
            13 => {
                entry.is_billed = true;
                entry.invoice = serde_json::from_value(json!({"id": 100})).unwrap();
                entry.updated_at = Some(day(5));
            }
            _ => {}
        }
    }
    let voided = sqlx::query_scalar!(
        "SELECT id FROM invoices WHERE org_id = $1 AND number = '1002'",
        org
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query!("UPDATE invoices SET status = 'void' WHERE id = $1", voided)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query!("UPDATE time_entries SET invoice_id = NULL, state = 'open', rounded_minutes = NULL WHERE invoice_id = $1", voided)
        .execute(&pool)
        .await
        .unwrap();
    let horae = horae_invoice(&pool, org, "HORAE-9").await;
    sqlx::query!(
        "UPDATE time_entries te SET invoice_id = $2, state = 'invoiced'
         FROM harvest_import_map m
         WHERE m.horae_id = te.id AND m.harvest_import_id = 13 AND m.org_id = $1",
        org,
        horae,
    )
    .execute(&pool)
    .await
    .unwrap();

    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &next, day(6))
        .await
        .unwrap();
    assert_eq!(
        (
            report.summary.invoices.created,
            report.summary.invoices.updated,
            report.summary.invoices.skipped
        ),
        (1, 1, 2)
    );
    assert_eq!(report.invoices_no_longer_listed, 1);
    assert_eq!(
        report.summary.links,
        LinkCounts {
            linked: 1,
            unlinked: 1,
            billed_without_invoice: 0,
            conflicts: 1
        }
    );
    assert_eq!(report.link_conflicts.len(), 1);
    assert_eq!(report.link_conflicts[0].harvest_time_entry_id, Some(13));
    assert_eq!(
        report.link_conflicts[0].horae_invoice_number.as_deref(),
        Some("HORAE-9")
    );

    let states: Vec<_> = billing(&pool, org)
        .await
        .into_iter()
        .map(|(id, state, number, _)| (id, state, number))
        .collect();
    assert_eq!(
        states,
        [
            (10, EntryState::Invoiced, Some("1001".to_owned())),
            // Harvest has not changed 1002, so its void in Horae stands.
            (11, EntryState::Open, None),
            (12, EntryState::Open, None),
            (13, EntryState::Invoiced, Some("HORAE-9".to_owned())),
            (17, EntryState::Invoiced, Some("1007".to_owned())),
        ]
    );
    let statuses = sqlx::query!(
        r#"SELECT i.number, i.status AS "status: InvoiceStatus", h.due_cents
           FROM invoices i JOIN harvest_invoices h ON h.invoice_id = i.id
           WHERE i.org_id = $1 ORDER BY i.number"#,
        org,
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        statuses
            .iter()
            .map(|row| (row.number.as_str(), row.status, row.due_cents))
            .collect::<Vec<_>>(),
        [
            ("1001", InvoiceStatus::Paid, 0),
            ("1002", InvoiceStatus::Void, 0),
            ("1003", InvoiceStatus::Closed, 5000),
            ("1004", InvoiceStatus::Draft, 7000),
            ("1007", InvoiceStatus::Sent, 2000),
        ]
    );

    // When Harvest changes the voided 1002, its entry's version does not
    // move, so the next run reads every entry and links 11 again.
    let mut conn = pool.acquire().await.unwrap();
    let voided = super::super::invoices::voided_versions(&mut conn, org)
        .await
        .unwrap();
    let mut window = api_source::EntryWindow::new(Some(day(6)), Some(day(6)), voided);
    window.see(&next.invoices);
    assert_eq!(window.scan(), (EntryScan::Incremental, Some(day(6))));
    let changed = next.invoices.iter_mut().find(|i| i.id == 101).unwrap();
    changed.updated_at = day(7);
    window.see(&next.invoices);
    assert_eq!(window.scan(), (EntryScan::Full, None));
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &next, day(8))
        .await
        .unwrap();
    let eleven = billing(&pool, org)
        .await
        .into_iter()
        .find(|(id, ..)| *id == 11)
        .map(|(_, state, number, _)| (state, number));
    assert_eq!(
        eleven,
        Some((EntryState::Invoiced, Some("1002".to_owned())))
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn invoice_errors_name_the_reason_and_leave_their_time_billed(pool: PgPool) {
    let org = setup(&pool).await;
    let mut source = valid_data();
    let mut precise = invoice(201, "2001", "open", &["10.005"], "10.005", "0");
    precise["line_items"][0]["unit_price"] = num("10.00");
    let mut currency = invoice(202, "2002", "open", &["10.00"], "10.00", "0");
    currency["currency"] = json!("XYZ");
    let mut client = invoice(203, "2003", "open", &["10.00"], "10.00", "0");
    client["client"] = json!({"id": 77});
    let mut long_subject = invoice(206, "2006", "open", &["10.00"], "10.00", "0");
    long_subject["subject"] = json!("s".repeat(201));
    source.invoices = serde_json::from_value(json!([
        precise,
        currency,
        client,
        invoice(204, "2004", "open", &["-10.00"], "-10.00", "0"),
        invoice(205, "2005", "sent", &["10.00"], "10.00", "0"),
        long_subject,
    ]))
    .unwrap();
    source.time_entries =
        serde_json::from_value(json!([entry(10, 10, Some(201)), entry(11, 11, Some(204))]))
            .unwrap();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();
    assert_eq!(report.summary.invoices.errored, 6);
    assert!(report.row_errors[5].reason.contains("subject is longer"));
    assert_eq!(
        report
            .row_errors
            .iter()
            .map(|error| error.invoice_kind)
            .collect::<Vec<_>>(),
        [
            Some(InvoiceErrorKind::AmountPrecision),
            Some(InvoiceErrorKind::UnknownCurrency),
            Some(InvoiceErrorKind::ClientMissing),
            Some(InvoiceErrorKind::NegativeTotal),
            Some(InvoiceErrorKind::UnknownState),
            None,
        ]
    );
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM invoices WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(0)
    );
    assert!(
        billing(&pool, org)
            .await
            .iter()
            .all(|(_, state, number, _)| *state == EntryState::Invoiced && number.is_none())
    );
}

/// Provenance of each Harvest entry agrees with the entry's version, so no
/// later run reads it as edited in Horae.
async fn provenance_current(pool: &PgPool, org: Uuid, harvest_id: i64) -> bool {
    sqlx::query_scalar!(
        r#"SELECT m.horae_updated_at = te.updated_at AS "current!"
           FROM harvest_import_map m JOIN time_entries te ON te.id = m.horae_id
           WHERE m.org_id = $1 AND m.harvest_entity_type = 'time_entry'
             AND m.harvest_import_id = $2"#,
        org,
        harvest_id,
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// One Harvest draft, 1001, whose single line someone edited by hand: it
/// bills 8 hours at 70.00 where its one entry, 10, holds 1.25 hours.
fn draft_data() -> HarvestData {
    let mut data = valid_data();
    let mut draft = invoice(100, "1001", "draft", &["560.00"], "560.00", "560.00");
    draft["line_items"][0]["quantity"] = num("8.0");
    draft["line_items"][0]["unit_price"] = num("70.00");
    data.invoices = serde_json::from_value(json!([draft])).unwrap();
    let mut billed = entry(10, 10, Some(100));
    billed["billable"] = json!(true);
    data.time_entries = serde_json::from_value(json!([billed])).unwrap();
    data
}

/// The minutes Uninvoiced offers for billing, over every client.
async fn uninvoiced_minutes(pool: &PgPool, org: Uuid) -> i64 {
    let mut read = crate::ops::begin_read(pool, crate::ops::Caller::session(org, org))
        .await
        .unwrap();
    let clients = crate::ops::invoices::uninvoiced::list(&mut read.tx, &read.actor).await;
    let clients = read.finish(clients).await.unwrap();
    clients.iter().map(|client| client.unbilled_minutes).sum()
}

async fn invoice_id(pool: &PgPool, org: Uuid, number: &str) -> Uuid {
    sqlx::query_scalar!(
        "SELECT id FROM invoices WHERE org_id = $1 AND number = $2",
        org,
        number,
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A Harvest draft is imported as a Horae draft with Harvest's lines, not
/// lines made from its time, and bills its time: Uninvoiced no longer offers
/// it. Issued in Harvest, the same invoice is sent and keeps its time.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_draft_bills_its_time_and_is_sent_once_harvest_issues_it(pool: PgPool) {
    let org = setup(&pool).await;
    let source = draft_data();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();
    assert_eq!(report.error_count(), 0, "{:?}", report.row_errors);
    assert_eq!(
        (report.summary.invoices.created, report.summary.links.linked),
        (1, 1)
    );
    assert_eq!(
        invoice_status(&pool, org, "1001").await,
        InvoiceStatus::Draft
    );
    let line = sqlx::query!(
        r#"SELECT l.quantity::text AS "quantity!", l.unit_price::text AS "unit_price!",
                  l.amount_cents, i.total_cents
           FROM harvest_invoice_lines l JOIN invoices i ON i.id = l.invoice_id
           WHERE i.org_id = $1"#,
        org,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (
            line.quantity.as_str(),
            line.unit_price.as_str(),
            line.amount_cents,
            line.total_cents
        ),
        ("8.0", "70.00", 56_000, 56_000)
    );
    let on_draft = (10, EntryState::Invoiced, Some("1001".to_owned()), Some(75));
    assert_eq!(billing(&pool, org).await, std::slice::from_ref(&on_draft));
    assert_eq!(uninvoiced_minutes(&pool, org).await, 0);

    let draft = invoice_id(&pool, org, "1001").await;
    let mut issued = source.clone();
    issued.invoices[0].state = "open".into();
    issued.invoices[0].updated_at = day(5);
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &issued, day(6))
        .await
        .unwrap();
    assert_eq!(
        (
            report.summary.invoices.created,
            report.summary.invoices.updated
        ),
        (0, 1)
    );
    assert_eq!(report.summary.links, LinkCounts::default());
    assert_eq!(invoice_id(&pool, org, "1001").await, draft);
    assert_eq!(
        invoice_status(&pool, org, "1001").await,
        InvoiceStatus::Sent
    );
    assert_eq!(billing(&pool, org).await, [on_draft]);
}

/// A draft deleted in Harvest is removed as soon as Harvest no longer lists
/// it, and its time reopens, even when the run reads none of its entries
/// (Harvest may not move their versions).
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_deleted_draft_is_removed_and_reopens_its_time(pool: PgPool) {
    let org = setup(&pool).await;
    let source = draft_data();
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();

    let mut deleted = source.clone();
    deleted.invoices.clear();
    deleted.time_entries.clear();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &deleted, day(6))
        .await
        .unwrap();
    assert_eq!(report.drafts_removed, ["1001"]);
    assert_eq!(report.summary.links.unlinked, 1);
    assert_eq!(report.invoices_no_longer_listed, 0);
    assert_eq!(
        billing(&pool, org).await,
        [(10, EntryState::Open, None, None)]
    );
    assert!(provenance_current(&pool, org, 10).await);
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM invoices WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(0)
    );
    assert_eq!(uninvoiced_minutes(&pool, org).await, 75);
}

/// An issued invoice Harvest no longer lists is left as it is, its time
/// still billed, and reported (FR-014).
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_issued_invoice_no_longer_listed_is_kept_and_reported(pool: PgPool) {
    let org = setup(&pool).await;
    let mut source = draft_data();
    source.invoices[0].state = "open".into();
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();

    let mut missing = source.clone();
    missing.invoices.clear();
    missing.time_entries.clear();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &missing, day(6))
        .await
        .unwrap();
    assert!(report.drafts_removed.is_empty());
    assert_eq!(report.invoices_no_longer_listed, 1);
    assert_eq!(report.summary.links, LinkCounts::default());
    assert_eq!(
        invoice_status(&pool, org, "1001").await,
        InvoiceStatus::Sent
    );
    assert_eq!(
        billing(&pool, org).await,
        [(10, EntryState::Invoiced, Some("1001".to_owned()), Some(75))]
    );
}

/// An imported invoice Harvest turns back into a draft stays the same
/// invoice, now a draft, and keeps its time; issued again, it is sent.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_invoice_back_to_draft_keeps_its_time(pool: PgPool) {
    let org = setup(&pool).await;
    let source = fixture();
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();
    let linked = billing(&pool, org).await;
    let id = invoice_id(&pool, org, "1001").await;

    let mut next = source.clone();
    next.invoices[0].state = "draft".into();
    next.invoices[0].updated_at = day(5);
    next.time_entries.clear();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &next, day(6))
        .await
        .unwrap();
    assert_eq!(report.summary.invoices.updated, 1);
    assert_eq!(report.summary.links, LinkCounts::default());
    assert_eq!(invoice_id(&pool, org, "1001").await, id);
    assert_eq!(
        invoice_status(&pool, org, "1001").await,
        InvoiceStatus::Draft
    );
    assert_eq!(billing(&pool, org).await, linked);

    let mut issued = source.clone();
    issued.invoices[0].updated_at = day(7);
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &issued, day(8))
        .await
        .unwrap();
    assert_eq!(report.summary.invoices.updated, 1);
    assert_eq!(report.summary.links, LinkCounts::default());
    assert_eq!(
        invoice_status(&pool, org, "1001").await,
        InvoiceStatus::Sent
    );
    assert_eq!(billing(&pool, org).await, linked);
}

async fn invoice_status(pool: &PgPool, org: Uuid, number: &str) -> InvoiceStatus {
    sqlx::query_scalar!(
        r#"SELECT status AS "status: InvoiceStatus" FROM invoices
           WHERE org_id = $1 AND number = $2"#,
        org,
        number,
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// An invoice deleted in Harvest whose number a new Harvest invoice takes:
/// Horae's copy and its links give way to the new one (Q13).
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_deleted_invoice_gives_its_number_to_the_next(pool: PgPool) {
    let org = setup(&pool).await;
    let source = fixture();
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();

    // Entry 13 was submitted in Horae while it still held the link: it keeps
    // its state, and its provenance stays current (it was not edited).
    sqlx::query!(
        "WITH entry AS (
           UPDATE time_entries te SET state = 'submitted',
                  invoice_id = (SELECT id FROM invoices WHERE org_id = $1 AND number = '1001')
             FROM harvest_import_map m
            WHERE m.org_id = $1 AND m.harvest_entity_type = 'time_entry'
              AND m.harvest_import_id = 13 AND te.id = m.horae_id
           RETURNING te.id, te.updated_at)
         UPDATE harvest_import_map m SET horae_updated_at = entry.updated_at
           FROM entry WHERE m.org_id = $1 AND m.horae_id = entry.id",
        org,
    )
    .execute(&pool)
    .await
    .unwrap();
    let before = billing(&pool, org).await;

    // Entries unread: only the removal changes them.
    let mut next = source.clone();
    next.invoices[0].id = 106;
    next.invoices[0].updated_at = day(5);
    next.time_entries.clear();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &next, day(6))
        .await
        .unwrap();
    assert_eq!(report.invoices_removed, ["1001"]);
    assert_eq!(report.summary.invoices.created, 1);
    assert_eq!(report.summary.links.unlinked, 1);
    let after = billing(&pool, org).await;
    assert_eq!(billed_on(&pool, org, 10).await, (EntryState::Open, None));
    assert_eq!(
        billed_on(&pool, org, 13).await,
        (EntryState::Submitted, None)
    );
    assert!(provenance_current(&pool, org, 13).await);
    let untouched = |rows: &[(i64, EntryState, Option<String>, Option<i32>)]| {
        rows.iter()
            .filter(|(id, ..)| ![10, 13].contains(id))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(untouched(&after), untouched(&before));

    // Harvest bills entry 10 on the new invoice.
    next.time_entries = serde_json::from_value(json!([entry(10, 10, Some(106))])).unwrap();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &next, day(7))
        .await
        .unwrap();
    assert!(report.invoices_removed.is_empty());
    assert!(
        report
            .row_errors
            .iter()
            .all(|error| !error.source_location.contains("1001")),
        "{:?}",
        report.row_errors
    );
    let holder = sqlx::query_scalar!(
        "SELECT h.harvest_invoice_id FROM invoices i JOIN harvest_invoices h ON h.invoice_id = i.id
         WHERE i.org_id = $1 AND i.number = '1001'",
        org,
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(holder, [106]);
    let linked = billing(&pool, org).await;
    assert!(linked.iter().any(|(id, state, number, _)| {
        *id == 10 && *state == EntryState::Invoiced && number.as_deref() == Some("1001")
    }));

    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &next, day(8))
        .await
        .unwrap();
    assert!(report.invoices_removed.is_empty());
    assert_eq!(report.summary.invoices.created, 0);
    assert_eq!(billing(&pool, org).await, linked);
}

/// Two listed Harvest invoices that swap numbers between runs block each
/// other: both are reported, and neither is removed (Q13).
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn invoices_that_swap_numbers_are_reported_not_removed(pool: PgPool) {
    let org = setup(&pool).await;
    let source = fixture();
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();
    let before = billing(&pool, org).await;

    let mut next = source.clone();
    next.invoices[0].number = "1002".into();
    next.invoices[0].updated_at = day(5);
    next.invoices[1].number = "1001".into();
    next.invoices[1].updated_at = day(5);
    next.time_entries.clear();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &next, day(6))
        .await
        .unwrap();
    assert!(report.invoices_removed.is_empty());
    let taken: Vec<_> = report
        .row_errors
        .iter()
        .filter(|error| error.invoice_kind == Some(InvoiceErrorKind::NumberTaken))
        .map(|error| error.source_location.clone())
        .collect();
    assert_eq!(taken, ["invoice 100 (1002)", "invoice 101 (1001)"]);
    let numbers = sqlx::query!(
        "SELECT h.harvest_invoice_id, i.number FROM invoices i
           JOIN harvest_invoices h ON h.invoice_id = i.id
          WHERE i.org_id = $1 AND h.harvest_invoice_id IN (100, 101) ORDER BY 1",
        org,
    )
    .fetch_all(&pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.harvest_invoice_id, row.number))
    .collect::<Vec<_>>();
    assert_eq!(numbers, [(100, "1001".into()), (101, "1002".into())]);
    assert_eq!(billing(&pool, org).await, before);
}

/// A CSV that bills an entry an API run imported keeps its provenance
/// current, so the next API run does not take the billing for a Horae edit
/// (review M-B).
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_csv_billing_keeps_api_provenance_current(pool: PgPool) {
    use super::super::csv_source::{csv_body, import_body};
    let org = setup(&pool).await;
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &valid_data(), day(4))
        .await
        .unwrap();
    let csv = "Date,Client,Project,Task,Hours,Email,Notes,Invoiced?\n\
               2026-01-01,Client,Project,Task,1,known@example.com,,Yes\n";
    let report = import_body(&pool, org, "USD", csv_body(csv), ImportMode::Commit)
        .await
        .unwrap();
    assert_eq!(report.error_count(), 0, "{report:?}");
    assert_eq!(report.summary.links.billed_without_invoice, 1);
    assert!(provenance_current(&pool, org, 10).await);
}

/// A link the page write skips, because the entry was submitted after its
/// row was read, is reported as a conflict instead of counted (review L-B).
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_skipped_link_is_reported_not_counted(pool: PgPool) {
    let org = setup(&pool).await;
    let source = fixture();
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();
    let row = sqlx::query!(
        "SELECT te.id, i.id AS invoice
         FROM harvest_import_map m JOIN time_entries te ON te.id = m.horae_id,
              invoices i
         WHERE m.org_id = $1 AND m.harvest_entity_type = 'time_entry'
           AND m.harvest_import_id = 17 AND i.org_id = $1 AND i.number = '1001'",
        org,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE time_entries SET state = 'submitted' WHERE id = $1",
        row.id
    )
    .execute(&pool)
    .await
    .unwrap();

    let mut report = ImportReport::new(SourceKind::HarvestApi, ImportMode::Commit);
    report.summary.links.linked = 1;
    let mut writes = vec![apply::LinkWrite::link(row.id, row.invoice, "entry 17")];
    let mut conn = pool.acquire().await.unwrap();
    apply::write_links(&mut conn, org, &mut writes, &mut report)
        .await
        .unwrap();
    assert_eq!(report.summary.links.linked, 0);
    assert_eq!(report.summary.links.conflicts, 1);
    assert_eq!(
        report.link_conflicts[0].kind,
        LinkConflictKind::SubmittedInHorae
    );
}

/// Harvest bills an entry edited in Horae and changes its hours in the same
/// window: the entry is billed with Horae's fields and the row says Harvest's
/// change was not applied (review L-A).
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_harvest_change_to_an_edited_billed_entry_is_reported(pool: PgPool) {
    let org = setup(&pool).await;
    let source = fixture();
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &source, day(4))
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE time_entries te SET notes = 'edited in Horae'
         FROM harvest_import_map m
         WHERE m.horae_id = te.id AND m.harvest_import_id = 17 AND m.org_id = $1",
        org,
    )
    .execute(&pool)
    .await
    .unwrap();

    let mut next = source.clone();
    let seventeen = next.time_entries.iter_mut().find(|e| e.id == 17).unwrap();
    seventeen.is_billed = true;
    seventeen.invoice = serde_json::from_value(json!({"id": 100})).unwrap();
    seventeen.hours = "2".parse().unwrap();
    seventeen.updated_at = Some(day(5));
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &next, day(6))
        .await
        .unwrap();
    let changed: Vec<_> = report
        .row_errors
        .iter()
        .filter(|error| error.entry_kind == Some(EntryErrorKind::ChangedInHorae))
        .collect();
    assert_eq!(changed.len(), 1, "{:?}", report.row_errors);
    assert_eq!(report.summary.links.linked, 1);
    let row = sqlx::query!(
        r#"SELECT te.minutes, te.state AS "state: EntryState", i.number AS "number?"
           FROM harvest_import_map m JOIN time_entries te ON te.id = m.horae_id
           LEFT JOIN invoices i ON i.id = te.invoice_id
           WHERE m.org_id = $1 AND m.harvest_import_id = 17"#,
        org,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (row.minutes, row.state, row.number.as_deref()),
        (75, EntryState::Invoiced, Some("1001"))
    );
}

/// What the job-path stub serves: the fixture's catalog, these invoices and
/// entries, and a 403 on time entries when `entries_fail`.
struct Account {
    invoices: Vec<serde_json::Value>,
    entries: Vec<serde_json::Value>,
    entries_fail: bool,
}

/// A Harvest stub over `account` that filters entries by `updated_since`, as
/// Harvest does, so an incremental job reads only what changed. With the
/// invoices feature off it answers 403 to `/invoices`, as Harvest does.
fn account_server(
    account: std::sync::Arc<std::sync::Mutex<Account>>,
    invoice_feature: bool,
) -> super::super::api_source::http::test_server::Server {
    use super::super::api_source::http::test_server::{Response, Server};
    let catalog = valid_data();
    let company = json!({ "invoice_feature": invoice_feature });
    Server::start_with_company(company, move |url| {
        let collection = url.path().rsplit('/').next().unwrap();
        let account = account.lock().unwrap();
        let items = match collection {
            "invoices" if !invoice_feature => {
                return Response {
                    status: 403,
                    headers: vec![],
                    body: vec![],
                };
            }
            "clients" => serde_json::to_value(&catalog.clients).unwrap(),
            "projects" => serde_json::to_value(&catalog.projects).unwrap(),
            "tasks" => serde_json::to_value(&catalog.tasks).unwrap(),
            "users" => serde_json::to_value(&catalog.users).unwrap(),
            "task_assignments" => serde_json::to_value(&catalog.task_assignments).unwrap(),
            "user_assignments" => serde_json::to_value(&catalog.user_assignments).unwrap(),
            "invoices" => json!(account.invoices),
            "time_entries" if account.entries_fail => {
                return Response {
                    status: 403,
                    headers: vec![],
                    body: vec![],
                };
            }
            "time_entries" => {
                let since = url
                    .query_pairs()
                    .find(|(key, _)| key == "updated_since")
                    .map(|(_, value)| DateTime::parse_from_rfc3339(&value).unwrap());
                json!(
                    account
                        .entries
                        .iter()
                        .filter(|entry| since.is_none_or(|since| {
                            DateTime::parse_from_rfc3339(entry["updated_at"].as_str().unwrap())
                                .unwrap()
                                >= since
                        }))
                        .collect::<Vec<_>>()
                )
            }
            other => panic!("unexpected collection {other}"),
        };
        Response::json(json!({collection: items, "next_page": null, "links": {"next": null}}))
    })
}

/// One import job, enqueued and claimed as production runs it. The report,
/// when the job finished.
async fn job(
    pool: &PgPool,
    org: Uuid,
    server: &super::super::api_source::http::test_server::Server,
    sync: SyncScope,
) -> Option<ImportReport> {
    use crate::{config::JobPolicy, jobs};
    jobs::enqueue(
        pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode: ImportMode::Commit,
            sync,
        },
        &Uuid::now_v7().to_string(),
        JobPolicy { max_attempts: 1 },
    )
    .await
    .unwrap();
    let (lease, stop) = jobs::claim_lease_for_test(pool).await;
    let mut finished = None;
    jobs::run_claimed(pool, &lease, stop, async {
        let report = run_api_import_with_http(
            pool,
            org,
            "USD",
            &config(),
            ImportMode::Commit,
            sync,
            super::super::api_source::http::ApiHttp::local(server.base.clone()),
            Some(&lease),
        )
        .await?;
        let stored = job_report(&report);
        finished = Some(report);
        stored
    })
    .await
    .unwrap();
    finished
}

async fn invoice_mark(pool: &PgPool, org: Uuid) -> Option<DateTime<Utc>> {
    credentials::load(pool, org, KEY)
        .await
        .unwrap()
        .unwrap()
        .watermark_for(EntityType::Invoice)
}

async fn billed_on(pool: &PgPool, org: Uuid, entry: i64) -> (EntryState, Option<String>) {
    let (_, state, number, _) = billing(pool, org)
        .await
        .into_iter()
        .find(|(id, ..)| *id == entry)
        .unwrap();
    (state, number)
}

/// Drafts and Q13 on the job path, which production runs: a draft bills its
/// time; an invoice voided in Horae comes back when Harvest changes it, the
/// job that brings it back stops before its entries, and the next job still
/// reads them all and bills them again (review 3, M1); then a deleted
/// invoice gives its number to a new one.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn jobs_import_drafts_bring_voids_back_and_free_deleted_numbers(pool: PgPool) {
    let org = setup(&pool).await;
    // The newest entry sets the incremental mark, so entries 10 and 11 are read
    // only by a full read or once Harvest moves them.
    let mut newest = entry(17, 17, None);
    newest["updated_at"] = json!(day(4));
    let account = std::sync::Arc::new(std::sync::Mutex::new(Account {
        invoices: vec![
            invoice(100, "1001", "open", &["300.00"], "300.00", "300.00"),
            invoice(101, "1002", "draft", &["50.00"], "50.00", "50.00"),
        ],
        entries: vec![entry(10, 10, Some(100)), entry(11, 11, Some(101)), newest],
        entries_fail: false,
    }));
    let server = account_server(account.clone(), true);
    let first = job(&pool, org, &server, SyncScope::Full).await.unwrap();
    assert_eq!(first.error_count(), 0, "{:?}", first.row_errors);
    assert!(invoice_mark(&pool, org).await.is_some());
    assert_eq!(
        billed_on(&pool, org, 10).await,
        (EntryState::Invoiced, Some("1001".into()))
    );
    assert_eq!(
        billed_on(&pool, org, 11).await,
        (EntryState::Invoiced, Some("1002".into()))
    );
    assert_eq!(
        invoice_status(&pool, org, "1002").await,
        InvoiceStatus::Draft
    );

    // Voided in Horae, which reopens its time.
    let voided = invoice_id(&pool, org, "1001").await;
    sqlx::query!("UPDATE invoices SET status = 'void' WHERE id = $1", voided)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE time_entries SET invoice_id = NULL, state = 'open', rounded_minutes = NULL
          WHERE invoice_id = $1",
        voided
    )
    .execute(&pool)
    .await
    .unwrap();

    // Changed in Harvest, and the job stops before its entries.
    {
        let mut account = account.lock().unwrap();
        account.invoices[0]["updated_at"] = json!(day(6));
        account.entries_fail = true;
    }
    assert!(
        job(&pool, org, &server, SyncScope::Incremental)
            .await
            .is_none()
    );
    assert_eq!(
        invoice_status(&pool, org, "1001").await,
        InvoiceStatus::Sent
    );
    assert_eq!(billed_on(&pool, org, 10).await, (EntryState::Open, None));
    assert_eq!(invoice_mark(&pool, org).await, None);

    // The next job reads every entry and bills the time again.
    account.lock().unwrap().entries_fail = false;
    let report = job(&pool, org, &server, SyncScope::Incremental)
        .await
        .unwrap();
    assert_eq!(report.invoice_scan, Some(EntryScan::Full));
    assert_eq!(
        billed_on(&pool, org, 10).await,
        (EntryState::Invoiced, Some("1001".into()))
    );
    assert!(invoice_mark(&pool, org).await.is_some());

    // Deleted in Harvest, its number taken by a new invoice that bills the
    // same time (billing moves the entry's `updated_at`, T002).
    {
        let mut account = account.lock().unwrap();
        account.invoices[0]["id"] = json!(106);
        account.invoices[0]["updated_at"] = json!(day(7));
        account.entries[0]["invoice"] = json!({"id": 106, "number": "1001"});
        account.entries[0]["updated_at"] = json!(day(7));
    }
    let report = job(&pool, org, &server, SyncScope::Incremental)
        .await
        .unwrap();
    assert_eq!(report.invoices_removed, ["1001"]);
    assert_eq!(report.error_count(), 0, "{:?}", report.row_errors);
    assert_eq!(
        billed_on(&pool, org, 10).await,
        (EntryState::Invoiced, Some("1001".into()))
    );
    assert_eq!(
        billed_on(&pool, org, 11).await,
        (EntryState::Invoiced, Some("1002".into()))
    );
    let report = job(&pool, org, &server, SyncScope::Incremental)
        .await
        .unwrap();
    assert!(report.invoices_removed.is_empty());
    assert_eq!(report.summary.invoices.created, 0);
}

/// A 403 names the collection the connection cannot read on the inline path
/// too; only invoices read as invoices.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_inline_run_refused_a_collection_names_it(pool: PgPool) {
    use super::super::ApiImportError;
    use super::super::api_source::http::test_server::{Response, Server};
    use crate::models::HarvestCollection;
    let org = setup(&pool).await;
    for refused in ["/invoices", "/user_assignments", "/time_entries"] {
        let server = Server::start(move |url| {
            if url.path().ends_with(refused) {
                return Response {
                    status: 403,
                    headers: vec![],
                    body: vec![],
                };
            }
            fixture_page(url, FirstEntry::Valid)
        });
        let result = run_api_import_with_http(
            &pool,
            org,
            "USD",
            &config(),
            ImportMode::Commit,
            SyncScope::Full,
            super::super::api_source::http::ApiHttp::local(server.base.clone()),
            None,
        )
        .await;
        let named = match &result {
            Err(ApiImportError::InvoicesForbidden) => Some("/invoices"),
            Err(ApiImportError::CollectionForbidden(HarvestCollection::UserAssignments)) => {
                Some("/user_assignments")
            }
            Err(ApiImportError::CollectionForbidden(HarvestCollection::TimeEntries)) => {
                Some("/time_entries")
            }
            _ => None,
        };
        assert_eq!(named, Some(refused), "{result:?}");
    }
}

/// An account with its invoices feature off answers 403 to `/invoices`
/// whoever asks: the run reads no invoices and says so.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_inline_run_skips_invoices_when_the_account_has_them_off(pool: PgPool) {
    use super::super::api_source::http::test_server::{Response, Server};
    let org = setup(&pool).await;
    let server = Server::start_with_company(json!({"invoice_feature": false}), |url| {
        if url.path().ends_with("/invoices") {
            return Response {
                status: 403,
                headers: vec![],
                body: vec![],
            };
        }
        fixture_page(url, FirstEntry::Valid)
    });
    let report = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        ImportMode::Commit,
        SyncScope::Full,
        super::super::api_source::http::ApiHttp::local(server.base.clone()),
        None,
    )
    .await
    .unwrap();
    assert!(report.invoices_off);
    assert_eq!(report.summary.time_entries.created, 2);
}

/// An account that turns invoicing off still marks its old entries billed on
/// their invoices. A run that cannot list invoices leaves those links alone,
/// and forgets the invoice mark.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn turning_invoices_off_keeps_the_links_already_imported(pool: PgPool) {
    let org = setup(&pool).await;
    let account = std::sync::Arc::new(std::sync::Mutex::new(Account {
        invoices: vec![invoice(
            100,
            "1001",
            "open",
            &["300.00"],
            "300.00",
            "300.00",
        )],
        entries: vec![entry(10, 10, Some(100))],
        entries_fail: false,
    }));
    let on = account_server(account.clone(), true);
    job(&pool, org, &on, SyncScope::Full).await.unwrap();
    assert_eq!(
        billed_on(&pool, org, 10).await,
        (EntryState::Invoiced, Some("1001".into()))
    );
    let off = account_server(account, false);
    let report = job(&pool, org, &off, SyncScope::Full).await.unwrap();
    assert!(report.invoices_off);
    assert_eq!(report.error_count(), 0, "{:?}", report.row_errors);
    assert_eq!(
        billed_on(&pool, org, 10).await,
        (EntryState::Invoiced, Some("1001".into()))
    );
    assert_eq!(invoice_mark(&pool, org).await, None);
}

/// Entries imported while invoices were off are billed with no invoice. When
/// the feature comes back on, an incremental run reads them all again and
/// links them, though the entries themselves have not changed.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn turning_invoices_back_on_links_the_time(pool: PgPool) {
    let org = setup(&pool).await;
    // The newest entry sets the incremental mark past entry 10.
    let mut newest = entry(17, 17, None);
    newest["updated_at"] = json!(day(4));
    let account = std::sync::Arc::new(std::sync::Mutex::new(Account {
        invoices: vec![invoice(
            100,
            "1001",
            "open",
            &["300.00"],
            "300.00",
            "300.00",
        )],
        entries: vec![entry(10, 10, Some(100)), newest],
        entries_fail: false,
    }));
    let off = account_server(account.clone(), false);
    let report = job(&pool, org, &off, SyncScope::Full).await.unwrap();
    assert_eq!(report.error_count(), 0, "{:?}", report.row_errors);
    assert_eq!(
        billed_on(&pool, org, 10).await,
        (EntryState::Invoiced, None)
    );
    let on = account_server(account, true);
    let report = job(&pool, org, &on, SyncScope::Incremental).await.unwrap();
    assert_eq!(report.invoice_scan, Some(EntryScan::Full));
    assert_eq!(
        billed_on(&pool, org, 10).await,
        (EntryState::Invoiced, Some("1001".into()))
    );
}
