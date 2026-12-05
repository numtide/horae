//! Passes against the loopback Harvest server (T030, T031, T033).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use horae_core::permissions::catalog::BuiltInProfile;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::super::api_source::http::test_server::{Response, Server};
use super::*;
use crate::models::harvest_mirror::ReplayCounts;

const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

/// Harvest's collections as the test server serves them, filtered by
/// `updated_since` (exclusive), with the requests each collection received.
#[derive(Default)]
struct Harvest {
    records: HashMap<String, Vec<Value>>,
    requests: HashMap<String, usize>,
    /// Collections answered with this status instead of records.
    refuse: HashMap<String, u16>,
    /// `total_entries` a collection claims, whatever it returns.
    totals: HashMap<String, u64>,
    /// The `Date` header of every response.
    date: Option<String>,
    /// Records per page, following `links.next`; one page when unset.
    page_size: Option<usize>,
}

type Shared = Arc<Mutex<Harvest>>;

impl Harvest {
    fn put(&mut self, collection: &str, record: Value) {
        let records = self.records.entry(collection.to_owned()).or_default();
        records.retain(|old| old["id"] != record["id"]);
        records.push(record);
    }
}

fn serve(harvest: Shared) -> Server {
    serve_as(harvest, &["administrator"])
}

/// A Harvest whose connected user has `roles`.
fn serve_as(harvest: Shared, roles: &[&str]) -> Server {
    Server::start_as(roles, move |url| answer(&harvest, url))
}

fn answer(harvest: &Shared, url: &openidconnect::url::Url) -> Response {
    let collection = url.path().rsplit('/').next().unwrap().to_owned();
    let since = url
        .query_pairs()
        .find(|(key, _)| key == "updated_since")
        .map(|(_, value)| {
            DateTime::parse_from_rfc3339(&value)
                .unwrap()
                .with_timezone(&Utc)
        });
    let mut harvest = harvest.lock().unwrap();
    *harvest.requests.entry(collection.clone()).or_default() += 1;
    if let Some(&status) = harvest.refuse.get(&collection) {
        return Response {
            status,
            headers: vec![],
            body: vec![],
        };
    }
    let records: Vec<Value> = harvest
        .records
        .get(&collection)
        .into_iter()
        .flatten()
        .filter(|record| {
            since.is_none_or(|since| {
                record["updated_at"]
                    .as_str()
                    .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                    .is_some_and(|at| at > since)
            })
        })
        .cloned()
        .collect();
    let (records, next) = match harvest.page_size {
        Some(size) => {
            let number: usize = url
                .query_pairs()
                .find(|(key, _)| key == "page")
                .map_or(1, |(_, value)| value.parse().unwrap());
            let next = (records.len() > number * size).then(|| {
                let kept: Vec<_> = url
                    .query_pairs()
                    .filter(|(key, _)| key != "page")
                    .map(|(key, value)| (key.into_owned(), value.into_owned()))
                    .collect();
                let mut next = url.clone();
                next.query_pairs_mut()
                    .clear()
                    .extend_pairs(kept)
                    .append_pair("page", &(number + 1).to_string());
                next.to_string()
            });
            let page = records.into_iter().skip((number - 1) * size).take(size);
            (page.collect::<Vec<_>>(), next)
        }
        None => (records, None),
    };
    let total = harvest.totals.get(&collection).copied();
    let mut page = json!({ collection: records, "links": {"next": next} });
    if let Some(total) = total {
        page["total_entries"] = total.into();
    }
    let mut response = Response::json(page);
    response
        .headers
        .extend(harvest.date.clone().map(|date| ("Date", date)));
    response
}

/// Whole seconds, as Harvest writes them: PostgreSQL keeps microseconds, so a
/// finer time would read as newer than the version stored from it.
fn at(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// An account imported an hour ago: one of everything.
fn imported() -> Harvest {
    let old = at(Utc::now() - Duration::hours(1));
    let mut harvest = Harvest::default();
    harvest.put("users", json!({"id":4,"email":"dana@example.com","first_name":"Dana","last_name":"Dev","is_active":true,"updated_at":old}));
    harvest.put(
        "clients",
        json!({"id":1,"name":"Acme","currency":"USD","is_active":true,"updated_at":old}),
    );
    harvest.put("projects", json!({"id":2,"name":"Website","client":{"id":1},"is_active":true,"bill_by":"Tasks","updated_at":old}));
    harvest.put("tasks", json!({"id":3,"name":"Design","billable_by_default":true,"default_hourly_rate":90,"is_active":true,"updated_at":old}));
    harvest.put("task_assignments", json!({"id":30,"project":{"id":2},"task":{"id":3},"is_active":true,"billable":true,"hourly_rate":100,"updated_at":old}));
    harvest.put("user_assignments", json!({"id":40,"project":{"id":2},"user":{"id":4},"is_active":true,"is_project_manager":false,"use_default_rates":true,"hourly_rate":null,"budget":10,"updated_at":old}));
    harvest.put("time_entries", json!({"id":10,"spent_date":"2026-11-02","hours":1.5,"notes":"kickoff","billable":true,"is_billed":false,"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},"billable_rate":100,"updated_at":old}));
    for collection in ["invoices", "expenses", "estimates"] {
        harvest.records.insert(collection.to_owned(), Vec::new());
    }
    harvest
}

struct Org {
    id: Uuid,
    admin: Uuid,
}

async fn setup(pool: &PgPool) -> Org {
    let id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO organizations (id, name) VALUES ($1, 'Mirror')",
        id
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO users (id, org_id, email, name) VALUES ($1, $1, 'admin@example.com', 'Admin')",
        id
    )
    .execute(pool)
    .await
    .unwrap();
    crate::ops::testing::assign_profile(pool, id, id, BuiltInProfile::Administrator).await;
    credentials::store(
        pool,
        id,
        id,
        KEY,
        "mirror-account",
        "access",
        "refresh",
        // Far from expiry, so passes do not refresh it.
        Some(Utc::now() + Duration::days(30)),
        None,
    )
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO harvest_mirrors (id, org_id, state, authority_id, enabled_at)
         VALUES ($1, $2, 'on', $2, now())",
        Uuid::now_v7(),
        id
    )
    .execute(pool)
    .await
    .unwrap();
    Org { id, admin: id }
}

fn config() -> crate::config::HarvestConfig {
    crate::config::HarvestConfig::for_tests(KEY)
}

async fn pass(
    pool: &PgPool,
    org: &Org,
    server: &Server,
    scope: PassScope,
) -> Result<MirrorPassReport, ApiImportError> {
    run_pass(
        pool,
        org.id,
        &config(),
        ApiHttp::local(server.base.clone()),
        scope,
        None,
    )
    .await
}

/// The first pass after an import, read in full: what later passes change.
async fn mirrored(pool: &PgPool) -> (Org, Shared, Server) {
    let org = setup(pool).await;
    let harvest = Arc::new(Mutex::new(imported()));
    let server = serve(harvest.clone());
    let report = pass(pool, &org, &server, PassScope::Full).await.unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    harvest.lock().unwrap().requests.clear();
    (org, harvest, server)
}

fn counts(report: &MirrorPassReport, entity: MirrorEntity) -> MirrorEntityCounts {
    *report.counts(entity).unwrap()
}

async fn stored_mark(pool: &PgPool, org: &Org, entity: &str) -> DateTime<Utc> {
    marks(pool, org).await[entity]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

async fn marks(pool: &PgPool, org: &Org) -> Value {
    sqlx::query_scalar!(
        "SELECT synced_watermark FROM harvest_credentials WHERE org_id = $1",
        org.id
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Every row a pass could write, by version: equal before and after means
/// nothing was written.
async fn versions(pool: &PgPool) -> String {
    sqlx::query_scalar!(
        r#"SELECT string_agg(x, ',' ORDER BY x) AS "versions!" FROM (
             SELECT 'u' || xmin::text AS x FROM users
             UNION ALL SELECT 'c' || xmin::text FROM clients
             UNION ALL SELECT 'p' || xmin::text FROM projects
             UNION ALL SELECT 't' || xmin::text FROM tasks
             UNION ALL SELECT 'pt' || xmin::text FROM project_tasks
             UNION ALL SELECT 'b' || xmin::text FROM project_member_budgets
             UNION ALL SELECT 'a' || xmin::text FROM assignments
             UNION ALL SELECT 'e' || xmin::text FROM time_entries
             UNION ALL SELECT 'i' || xmin::text FROM invoices
             UNION ALL SELECT 'm' || xmin::text FROM harvest_import_map
             UNION ALL SELECT 'd' || xmin::text FROM harvest_mirror_differences) v"#
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_pass_applies_one_change_of_every_entity_in_dependency_order(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let now = at(Utc::now());
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.put("users", json!({"id":4,"email":"dana@example.com","first_name":"Dana","last_name":"Developer","is_active":true,"updated_at":now}));
        harvest.put(
            "clients",
            json!({"id":1,"name":"Acme Ltd","currency":"USD","is_active":true,"updated_at":now}),
        );
        harvest.put("projects", json!({"id":2,"name":"Website 2","client":{"id":1},"is_active":true,"bill_by":"Tasks","updated_at":now}));
        harvest.put("tasks", json!({"id":3,"name":"Design work","billable_by_default":true,"default_hourly_rate":95,"is_active":true,"updated_at":now}));
        harvest.put("task_assignments", json!({"id":30,"project":{"id":2},"task":{"id":3},"is_active":true,"billable":true,"hourly_rate":120,"updated_at":now}));
        harvest.put("user_assignments", json!({"id":40,"project":{"id":2},"user":{"id":4},"is_active":true,"is_project_manager":false,"use_default_rates":true,"hourly_rate":null,"budget":12,"updated_at":now}));
        harvest.put("invoices", json!({"id":50,"client":{"id":1},"number":"1001","amount":180.0,"due_amount":180.0,
            "currency":"USD","state":"open","issue_date":"2026-11-03","updated_at":now,
            "line_items":[{"id":1,"kind":"Service","description":"Design","quantity":1.5,"unit_price":120,"amount":180.0,"project":{"id":2}}]}));
        // Billed on the invoice: the entry step finds it in the run's cache.
        harvest.put("time_entries", json!({"id":10,"spent_date":"2026-11-02","hours":1.5,"notes":"kickoff call","billable":true,"is_billed":true,"invoice":{"id":50},"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},"billable_rate":120,"updated_at":now}));
    }
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let order: Vec<_> = report.entities.iter().map(|counts| counts.entity).collect();
    assert_eq!(order, MirrorEntity::PASS_ORDER);
    for entity in [
        MirrorEntity::Person,
        MirrorEntity::Client,
        MirrorEntity::Project,
        MirrorEntity::Task,
        MirrorEntity::TaskAssignment,
        MirrorEntity::UserAssignment,
        MirrorEntity::TimeEntry,
    ] {
        assert_eq!(counts(&report, entity).updated, 1, "{entity:?}");
    }
    assert_eq!(counts(&report, MirrorEntity::Invoice).created, 1);
    let stored = sqlx::query!(
        r#"SELECT u.name AS person, c.name AS client, p.name AS project, t.name AS task,
                  t.default_rate_cents, pt.rate_cents, b.budget_minutes,
                  te.minutes, te.notes, te.state::text AS "state!", i.number AS "invoice?"
             FROM time_entries te
             JOIN users u ON u.id = te.user_id
             JOIN projects p ON p.id = te.project_id
             JOIN clients c ON c.id = p.client_id
             JOIN tasks t ON t.id = te.task_id
             JOIN project_tasks pt ON pt.project_id = p.id AND pt.task_id = t.id
             JOIN project_member_budgets b ON b.project_id = p.id AND b.user_id = u.id
             LEFT JOIN invoices i ON i.id = te.invoice_id
            WHERE te.org_id = $1"#,
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (
            stored.person.as_str(),
            stored.client.as_str(),
            stored.project.as_str(),
            stored.task.as_str()
        ),
        ("Dana Developer", "Acme Ltd", "Website 2", "Design work")
    );
    assert_eq!(
        (
            stored.default_rate_cents,
            stored.rate_cents,
            stored.budget_minutes
        ),
        (Some(9500), Some(12000), 720)
    );
    assert_eq!(stored.notes.as_deref(), Some("kickoff call"));
    assert_eq!(
        (stored.state.as_str(), stored.invoice.as_deref()),
        ("invoiced", Some("1001"))
    );
}

/// The invoice number of entry 10.
async fn entry_invoice(pool: &PgPool, org: &Org) -> (String, Option<String>) {
    let row = sqlx::query!(
        r#"SELECT te.state::text AS "state!", i.number AS "number?"
             FROM time_entries te LEFT JOIN invoices i ON i.id = te.invoice_id
            WHERE te.org_id = $1"#,
        org.id
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (row.state, row.number)
}

/// Entry 10 billed on invoice 1001, both last changed an hour ago and
/// mirrored: an incremental pass reads neither again until Harvest moves it.
async fn billed_on_an_old_invoice(pool: &PgPool) -> (Org, Shared, Server) {
    let (org, harvest, server) = mirrored(pool).await;
    let old = at(Utc::now() - Duration::hours(1));
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.put("invoices", json!({"id":50,"client":{"id":1},"number":"1001","amount":150.0,"due_amount":150.0,
            "currency":"USD","state":"open","issue_date":"2026-11-03","updated_at":old,
            "line_items":[{"id":1,"kind":"Service","description":"Design","quantity":1.5,"unit_price":100,"amount":150.0,"project":{"id":2}}]}));
        harvest.put("time_entries", billed_entry("kickoff", &old));
    }
    pass(pool, &org, &server, PassScope::Full).await.unwrap();
    assert_eq!(
        entry_invoice(pool, &org).await,
        ("invoiced".into(), Some("1001".into()))
    );
    (org, harvest, server)
}

fn billed_entry(notes: &str, updated_at: &str) -> Value {
    json!({"id":10,"spent_date":"2026-11-02","hours":1.5,"notes":notes,"billable":true,"is_billed":true,
        "invoice":{"id":50},"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},
        "billable_rate":100,"updated_at":updated_at})
}

/// Entry 10 as Horae holds it: notes, minutes, frozen rounding, state and
/// invoice number.
async fn stored_entry(
    pool: &PgPool,
    org: &Org,
) -> (Option<String>, i32, Option<i32>, String, Option<String>) {
    let row = sqlx::query!(
        r#"SELECT te.notes, te.minutes, te.rounded_minutes, te.state::text AS "state!",
                  i.number AS "number?"
             FROM time_entries te LEFT JOIN invoices i ON i.id = te.invoice_id
            WHERE te.org_id = $1"#,
        org.id
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (
        row.notes,
        row.minutes,
        row.rounded_minutes,
        row.state,
        row.number,
    )
}

/// Invoice 1001's total and subtotal, and its line amounts.
async fn invoice_amounts(pool: &PgPool, org: &Org) -> (i64, i64, Vec<i64>) {
    let invoice = sqlx::query!(
        r#"SELECT id, total_cents, subtotal_cents AS "subtotal_cents!" FROM invoices
            WHERE org_id = $1 AND number = '1001'"#,
        org.id
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let lines = sqlx::query_scalar!(
        "SELECT amount_cents FROM harvest_invoice_lines WHERE invoice_id = $1 ORDER BY position",
        invoice.id
    )
    .fetch_all(pool)
    .await
    .unwrap();
    (invoice.total_cents, invoice.subtotal_cents, lines)
}

/// Harvest's edit of entry 10: new notes and 1.6 hours (96 minutes).
fn edit_entry(harvest: &Shared, invoice: i64) {
    let mut entry = billed_entry("kickoff call", &at(Utc::now()));
    entry["hours"] = json!(1.6);
    entry["invoice"] = json!({ "id": invoice });
    harvest.lock().unwrap().put("time_entries", entry);
}

/// Harvest wins for what it billed (spec 027): the import's billed time takes
/// Harvest's fields, keeps its invoice and freezes its rounding again, while
/// the imported invoice keeps Harvest's amounts.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_harvest_edit_to_time_on_an_imported_invoice_is_applied(pool: PgPool) {
    let (org, harvest, server) = billed_on_an_old_invoice(&pool).await;
    sqlx::query!(
        "UPDATE organizations SET round_minutes = 15, round_dir = 'up' WHERE id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    let before = invoice_amounts(&pool, &org).await;
    edit_entry(&harvest, 50);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(counts(&report, MirrorEntity::TimeEntry).updated, 1);
    assert_eq!(
        stored_entry(&pool, &org).await,
        (
            Some("kickoff call".into()),
            96,
            Some(105),
            "invoiced".into(),
            Some("1001".into())
        )
    );
    assert_eq!(invoice_amounts(&pool, &org).await, before);
    // Applied, so the next pass finds nothing to do.
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

/// Billed on an invoice Horae never imported: billed with no invoice, and
/// Harvest's edit applies the same way.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_harvest_edit_to_time_billed_without_an_invoice_is_applied(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let mut entry = billed_entry("kickoff", &at(Utc::now() - Duration::hours(1)));
    entry["invoice"] = json!({"id": 99});
    harvest.lock().unwrap().put("time_entries", entry);
    pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    edit_entry(&harvest, 99);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        stored_entry(&pool, &org).await,
        (
            Some("kickoff call".into()),
            96,
            Some(96),
            "invoiced".into(),
            None
        )
    );
}

/// What Horae did to billed time stands: Harvest's edit is refused and
/// reported, and the entry keeps its fields.
async fn assert_edit_refused(pool: &PgPool, org: &Org, harvest: &Shared, server: &Server) {
    edit_entry(harvest, 50);
    let report = pass(pool, org, server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(
        report
            .errors
            .iter()
            .any(|error| error.location == "time_entry 10"),
        "{:?}",
        report.errors
    );
    let (notes, minutes, ..) = stored_entry(pool, org).await;
    assert_eq!((notes.as_deref(), minutes), (Some("kickoff"), 90));
}

/// Keeps the import's record of the entry's version, so only the state
/// written here reads as Horae's.
async fn as_imported(pool: &PgPool, org: &Org) {
    sqlx::query!(
        "UPDATE harvest_import_map m SET horae_updated_at = te.updated_at
           FROM time_entries te
          WHERE m.org_id = $1 AND m.harvest_entity_type = 'time_entry' AND te.id = m.horae_id",
        org.id
    )
    .execute(pool)
    .await
    .unwrap();
}

/// A period submitted in Horae refuses Harvest's fields, but not its billing:
/// time Harvest moves to another imported invoice follows it there.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn billed_time_in_a_submitted_period_still_follows_harvests_invoice(pool: PgPool) {
    let (org, harvest, server) = billed_on_an_old_invoice(&pool).await;
    sqlx::query!(
        "INSERT INTO approvals (id, org_id, user_id, period_start, period_end)
         SELECT $1, $2, user_id, spent_date, spent_date FROM time_entries WHERE org_id = $2",
        Uuid::now_v7(),
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    harvest.lock().unwrap().put("invoices", json!({"id":51,"client":{"id":1},"number":"1002","amount":150.0,"due_amount":150.0,
        "currency":"USD","state":"open","issue_date":"2026-11-04","updated_at":at(Utc::now()),
        "line_items":[{"id":2,"kind":"Service","description":"Design","quantity":1.5,"unit_price":100,"amount":150.0,"project":{"id":2}}]}));
    edit_entry(&harvest, 51);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    let refused = report
        .errors
        .iter()
        .find(|error| error.location == "time_entry 10")
        .unwrap_or_else(|| panic!("{:?}", report.errors));
    assert!(refused.reason.contains("submitted"), "{}", refused.reason);
    let (notes, minutes, _, state, number) = stored_entry(&pool, &org).await;
    assert_eq!(
        (notes.as_deref(), minutes, state.as_str(), number.as_deref()),
        (Some("kickoff"), 90, "invoiced", Some("1002"))
    );
}

/// Harvest changes the notes of billed time but not its minutes, after the
/// organization changed its rounding: what was frozen stays.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn unchanged_minutes_keep_their_frozen_rounding(pool: PgPool) {
    let (org, harvest, server) = billed_on_an_old_invoice(&pool).await;
    // 96 minutes, frozen with no rounding.
    edit_entry(&harvest, 50);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(stored_entry(&pool, &org).await.2, Some(96));
    sqlx::query!(
        "UPDATE organizations SET round_minutes = 15, round_dir = 'up' WHERE id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut entry = billed_entry("kickoff call, revised", &at(Utc::now()));
    entry["hours"] = json!(1.6);
    harvest.lock().unwrap().put("time_entries", entry);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let (notes, minutes, rounded, ..) = stored_entry(&pool, &org).await;
    assert_eq!(
        (notes.as_deref(), minutes, rounded),
        (Some("kickoff call, revised"), 96, Some(96))
    );
}

/// Harvest turns only the billable flag of billed time off: the flag is
/// applied and the time stays on its invoice.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_harvest_change_to_only_the_billable_flag_is_applied(pool: PgPool) {
    let (org, harvest, server) = billed_on_an_old_invoice(&pool).await;
    let mut entry = billed_entry("kickoff", &at(Utc::now()));
    entry["billable"] = json!(false);
    harvest.lock().unwrap().put("time_entries", entry);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(counts(&report, MirrorEntity::TimeEntry).updated, 1);
    let billable = sqlx::query_scalar!(
        "SELECT billable FROM time_entries WHERE org_id = $1",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!billable);
    assert_eq!(
        entry_invoice(&pool, &org).await,
        ("invoiced".into(), Some("1001".into()))
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_harvest_edit_to_billed_time_edited_in_horae_is_refused(pool: PgPool) {
    let (org, harvest, server) = billed_on_an_old_invoice(&pool).await;
    sqlx::query!(
        "UPDATE time_entries SET billable = false WHERE org_id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_edit_refused(&pool, &org, &harvest, &server).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_harvest_edit_to_time_on_a_horae_invoice_is_refused(pool: PgPool) {
    let (org, harvest, server) = billed_on_an_old_invoice(&pool).await;
    sqlx::query!(
        "UPDATE invoices SET source = 'horae' WHERE org_id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_edit_refused(&pool, &org, &harvest, &server).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_harvest_edit_to_time_submitted_in_horae_is_refused(pool: PgPool) {
    let (org, harvest, server) = billed_on_an_old_invoice(&pool).await;
    sqlx::query!(
        "UPDATE time_entries SET state = 'submitted', invoice_id = NULL WHERE org_id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    as_imported(&pool, &org).await;
    assert_edit_refused(&pool, &org, &harvest, &server).await;
}

/// Harvest moves a billed entry's version without changing its fields (a
/// re-rate, for one). The pass does not re-read the invoice, and the entry
/// keeps its link.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_entry_moved_on_an_unchanged_invoice_keeps_its_link(pool: PgPool) {
    let (org, harvest, server) = billed_on_an_old_invoice(&pool).await;
    let now = at(Utc::now());
    harvest
        .lock()
        .unwrap()
        .put("time_entries", billed_entry("kickoff", &now));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    // Nothing but the version moved: no field to write.
    let entries = counts(&report, MirrorEntity::TimeEntry);
    assert_eq!((entries.updated, entries.skipped), (0, 1));
    let invoices = counts(&report, MirrorEntity::Invoice);
    assert_eq!(
        (invoices.created, invoices.updated, invoices.skipped),
        (0, 0, 0)
    );
    assert_eq!(
        entry_invoice(&pool, &org).await,
        ("invoiced".into(), Some("1001".into()))
    );
}

/// An entry Harvest edits on an older draft the pass does not re-read stays
/// on the imported Horae draft, not billed without an invoice.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_entry_edited_on_an_unchanged_draft_stays_on_it(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let old = at(Utc::now() - Duration::hours(1));
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.put("invoices", json!({"id":50,"client":{"id":1},"number":"1001","amount":150.0,"due_amount":150.0,
            "currency":"USD","state":"draft","issue_date":"2026-11-03","updated_at":old,
            "line_items":[{"id":1,"kind":"Service","description":"Design","quantity":1.5,"unit_price":100,"amount":150.0,"project":{"id":2}}]}));
        harvest.put("time_entries", billed_entry("kickoff", &old));
    }
    pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    edit_entry(&harvest, 50);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(counts(&report, MirrorEntity::Invoice).updated, 0);
    let (notes, minutes, _, state, number) = stored_entry(&pool, &org).await;
    assert_eq!(
        (notes, minutes, state, number),
        (
            Some("kickoff call".into()),
            96,
            "invoiced".into(),
            Some("1001".into())
        )
    );
    let status = sqlx::query_scalar!(
        "SELECT status::text FROM invoices WHERE org_id = $1 AND number = '1001'",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status.as_deref(), Some("draft"));
}

/// A pass lists every invoice over all of Harvest's pages. A draft Harvest
/// deleted is removed and its time reopened, though its entry's version did
/// not move; a draft on a later page stays.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_pass_removes_a_deleted_draft_from_a_listing_over_pages(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let old = at(Utc::now() - Duration::hours(1));
    let draft = |id: i64, number: &str| {
        json!({"id":id,"client":{"id":1},"number":number,"amount":150.0,"due_amount":150.0,
            "currency":"USD","state":"draft","issue_date":"2026-11-03","updated_at":old,
            "line_items":[{"id":id * 10,"kind":"Service","description":"Design","quantity":1.5,"unit_price":100,"amount":150.0,"project":{"id":2}}]})
    };
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.page_size = Some(1);
        harvest.put("invoices", draft(50, "1001"));
        harvest.put("invoices", draft(51, "1002"));
        harvest.put("invoices", draft(52, "1003"));
        harvest.put("time_entries", json!({"id":10,"spent_date":"2026-11-02","hours":1.5,"billable":true,"is_billed":true,"invoice":{"id":51},"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},"billable_rate":100,"updated_at":old}));
    }
    pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    assert_eq!(
        entry_invoice(&pool, &org).await,
        ("invoiced".into(), Some("1002".into()))
    );

    harvest
        .lock()
        .unwrap()
        .records
        .get_mut("invoices")
        .unwrap()
        .retain(|invoice| invoice["id"] != 51);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.drafts_removed, ["1002"]);
    assert_eq!(entry_invoice(&pool, &org).await, ("open".into(), None));
    let numbers = sqlx::query_scalar!(
        "SELECT number FROM invoices WHERE org_id = $1 ORDER BY number",
        org.id
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(numbers, ["1001", "1003"]);
}

/// Harvest lists a manager only the invoices that manager may see, so a
/// draft missing from that listing may still exist: it stays, its time stays
/// billed, and the pass says drafts were not checked.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_manager_s_listing_removes_no_draft(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let old = at(Utc::now() - Duration::hours(1));
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.put("invoices", json!({"id":51,"client":{"id":1},"number":"1002","amount":150.0,"due_amount":150.0,
            "currency":"USD","state":"draft","issue_date":"2026-11-03","updated_at":old,
            "line_items":[{"id":510,"kind":"Service","description":"Design","quantity":1.5,"unit_price":100,"amount":150.0,"project":{"id":2}}]}));
        harvest.put("time_entries", json!({"id":10,"spent_date":"2026-11-02","hours":1.5,"billable":true,"is_billed":true,"invoice":{"id":51},"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},"billable_rate":100,"updated_at":old}));
    }
    pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    assert_eq!(
        entry_invoice(&pool, &org).await,
        ("invoiced".into(), Some("1002".into()))
    );

    // The same account, connected as a manager who cannot see the draft.
    harvest
        .lock()
        .unwrap()
        .records
        .get_mut("invoices")
        .unwrap()
        .clear();
    let manager = serve_as(harvest.clone(), &["manager"]);
    let report = pass(&pool, &org, &manager, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.limited_access);
    assert!(report.drafts_unchecked);
    assert!(report.drafts_removed.is_empty());
    assert_eq!(
        entry_invoice(&pool, &org).await,
        ("invoiced".into(), Some("1002".into()))
    );
}

/// A Harvest draft comes in as a read-only draft that bills its time, and
/// the pass after Harvest issues it sends the same invoice.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_pass_imports_a_draft_and_sends_it_once_harvest_does(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let now = at(Utc::now());
    let draft = json!({"id":50,"client":{"id":1},"number":"1001","amount":180.0,"due_amount":180.0,
        "currency":"USD","state":"draft","issue_date":"2026-11-03","updated_at":now,
        "line_items":[{"id":1,"kind":"Service","description":"Design","quantity":1.5,"unit_price":120,"amount":180.0,"project":{"id":2}}]});
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.put("invoices", draft.clone());
        harvest.put("time_entries", json!({"id":10,"spent_date":"2026-11-02","hours":1.5,"billable":true,"is_billed":true,"invoice":{"id":50},"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},"billable_rate":120,"updated_at":now}));
    }
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(counts(&report, MirrorEntity::Invoice).created, 1);
    let stored = || async {
        sqlx::query!(
            r#"SELECT i.id, i.status::text AS "status!", te.state::text AS "state!"
                 FROM time_entries te JOIN invoices i ON i.id = te.invoice_id
                WHERE te.org_id = $1"#,
            org.id
        )
        .fetch_one(&pool)
        .await
        .map(|row| (row.id, row.status, row.state))
        .unwrap()
    };
    let (id, status, state) = stored().await;
    assert_eq!((status.as_str(), state.as_str()), ("draft", "invoiced"));

    let mut write = crate::ops::begin(&pool, crate::ops::Caller::session(org.id, org.admin))
        .await
        .unwrap();
    let refused = crate::ops::invoices::set_status(
        &mut write.tx,
        &write.actor,
        id,
        horae_core::types::InvoiceStatus::Void,
    )
    .await;
    assert!(refused.is_err(), "the mirror keeps the draft read only");
    drop(write);

    let mut issued = draft;
    issued["state"] = json!("open");
    issued["updated_at"] = json!(at(Utc::now() + Duration::minutes(1)));
    harvest.lock().unwrap().put("invoices", issued);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(counts(&report, MirrorEntity::Invoice).updated, 1);
    assert_eq!(
        stored().await,
        (id, "sent".to_owned(), "invoiced".to_owned())
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_pass_without_changes_writes_nothing_and_asks_once_per_entity(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let before = versions(&pool).await;
    let started = std::time::Instant::now();
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert!(report.errors.is_empty());
    assert_eq!(versions(&pool).await, before);
    for counts in &report.entities {
        assert_eq!((counts.created, counts.updated), (0, 0), "{counts:?}");
    }
    let requests = harvest.lock().unwrap().requests.clone();
    let mut asked: Vec<_> = requests.iter().map(|(c, n)| (c.as_str(), *n)).collect();
    asked.sort_unstable();
    assert_eq!(
        asked,
        [
            ("clients", 1),
            ("estimates", 1),
            ("expenses", 1),
            ("invoices", 1),
            ("projects", 1),
            ("task_assignments", 1),
            ("tasks", 1),
            ("time_entries", 1),
            ("user_assignments", 1),
            ("users", 1),
        ]
    );
    // SC-002: an empty pass, measured against the loopback server.
    println!(
        "empty pass: {} requests in {elapsed:?}",
        requests.values().sum::<usize>()
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_entry_on_a_project_created_during_the_pass_waits_for_the_next(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let mark = marks(&pool, &org).await["time_entry"].clone();
    let now = at(Utc::now());
    // Harvest created project 9 after the pass read projects.
    harvest.lock().unwrap().put("time_entries", json!({"id":11,"spent_date":"2026-11-03","hours":1,"billable":true,"client":{"id":1},"project":{"id":9},"task":{"id":3},"user":{"id":4},"updated_at":now}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let entries = counts(&report, MirrorEntity::TimeEntry);
    assert_eq!(
        (entries.deferred, entries.errored, entries.created),
        (1, 0, 0)
    );
    // The mark stays before the deferred entry.
    assert!(stored_mark(&pool, &org, "time_entry").await < now.parse::<DateTime<Utc>>().unwrap());

    {
        let mut harvest = harvest.lock().unwrap();
        harvest.put("projects", json!({"id":9,"name":"Later","client":{"id":1},"is_active":true,"bill_by":"Tasks","updated_at":now}));
        harvest.put("task_assignments", json!({"id":31,"project":{"id":9},"task":{"id":3},"is_active":true,"billable":true,"hourly_rate":80,"updated_at":now}));
    }
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(counts(&report, MirrorEntity::TimeEntry).created, 1);
    assert_ne!(marks(&pool, &org).await["time_entry"], mark);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_stopped_pass_resumes_from_the_stored_watermarks(pool: PgPool) {
    let org = setup(&pool).await;
    let harvest = Arc::new(Mutex::new(imported()));
    harvest.lock().unwrap().refuse.insert("tasks".into(), 400);
    let server = serve(harvest.clone());
    let started = Utc::now();
    assert!(
        pass(&pool, &org, &server, PassScope::Incremental)
            .await
            .is_err()
    );
    let finished = Utc::now();
    let stored = marks(&pool, &org).await;
    for entity in ["person", "client", "project"] {
        let mark: DateTime<Utc> = stored[entity].as_str().unwrap().parse().unwrap();
        // The step's start less the margin.
        assert!(
            mark >= started - MARGIN && mark <= finished - MARGIN,
            "{entity}"
        );
    }
    assert!(stored.get("task").is_none());

    {
        let mut resumed = harvest.lock().unwrap();
        resumed.refuse.clear();
        resumed.requests.clear();
    }
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    // The steps that finished read only from their marks: nothing changed.
    let projects = sqlx::query_scalar!("SELECT count(*) FROM projects WHERE org_id = $1", org.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(projects, Some(1));
    let tasks = sqlx::query_scalar!("SELECT count(*) FROM tasks WHERE org_id = $1", org.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tasks, Some(1));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_step_with_record_errors_stores_its_mark_just_before_the_oldest(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    // Newer than the imported records, older than any step's start.
    let failing = Utc::now() - Duration::minutes(30);
    let failing = at(failing).parse::<DateTime<Utc>>().unwrap();
    harvest.lock().unwrap().put("users", json!({"id":5,"first_name":"No","last_name":"Email","is_active":true,"updated_at":at(failing)}));
    let report = pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    assert_eq!(counts(&report, MirrorEntity::Person).errored, 1);
    assert_eq!(report.errors[0].location, "person 5");
    assert_eq!(
        stored_mark(&pool, &org, "person").await,
        failing - Duration::seconds(1)
    );
    let person = report
        .watermarks
        .iter()
        .find(|mark| mark.entity == MirrorEntity::Person)
        .unwrap();
    assert!(person.held);
    // The failing record is read, and fails, on every pass.
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(counts(&report, MirrorEntity::Person).errored, 1);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn unsupported_records_and_fields_are_counted_never_errors(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let now = at(Utc::now());
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.put("expenses", json!({"id":70,"updated_at":now}));
        harvest.put("expenses", json!({"id":71,"updated_at":now}));
        harvest.refuse.insert("estimates".into(), 403);
        harvest.put("user_assignments", json!({"id":40,"project":{"id":2},"user":{"id":4},"is_active":true,"is_project_manager":true,"use_default_rates":false,"hourly_rate":140,"budget":10,"updated_at":now}));
    }
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(counts(&report, MirrorEntity::Expense).unsupported, 2);
    assert_eq!(counts(&report, MirrorEntity::Estimate).unsupported, 0);
    // The manager flag follows Harvest here (see the manager tests); the
    // person's own rate is the assignment's.
    let assignments = counts(&report, MirrorEntity::UserAssignment);
    assert_eq!(
        (
            assignments.unsupported,
            assignments.updated,
            assignments.errored
        ),
        (0, 1, 0)
    );
    let rate = sqlx::query_scalar!(
        "SELECT a.rate_cents FROM assignments a JOIN projects p ON p.id = a.project_id
          WHERE p.org_id = $1",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rate, Some(14000));
}

async fn designations(pool: &PgPool, org: &Org) -> i64 {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM project_management_assignments WHERE org_id = $1"#,
        org.id
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Whether the person holds managed project read and write, and managed
/// time read and approve, in that order.
async fn managed_grants(pool: &PgPool, org: &Org, person: Uuid) -> [bool; 4] {
    let grants = sqlx::query_scalar!(
        "SELECT grants FROM person_permission_states WHERE org_id = $1 AND user_id = $2",
        org.id,
        person
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let has = |grant: &str| grants.iter().any(|held| held == grant);
    [
        "project_read_managed",
        "project_write_managed",
        "time_read_managed",
        "time_approve_managed",
    ]
    .map(has)
}

const ALL: [bool; 4] = [true; 4];
const NONE: [bool; 4] = [false; 4];

/// The administrator saves the person's permissions, less `without`.
async fn save_permissions(
    pool: &PgPool,
    org: &Org,
    person: Uuid,
    without: &[horae_core::permissions::catalog::Permission],
) {
    use crate::models::permission_editor::{PermissionRequester, ProfileAction, ProfileCommand};
    let mut write = crate::ops::begin_gated(
        pool,
        crate::ops::Caller::session(org.id, org.admin),
        crate::db::OrganizationLock::AccessChange,
        crate::ops::WriteIsolation::ReadCommitted,
    )
    .await
    .unwrap();
    let current = crate::ops::permissions::load_person_permissions(&mut write.tx, org.id, person)
        .await
        .unwrap()
        .unwrap();
    let access_revision = sqlx::query_scalar!(
        "SELECT access_revision FROM organizations WHERE id = $1",
        org.id
    )
    .fetch_one(&mut *write.tx)
    .await
    .unwrap();
    let command = ProfileCommand {
        request_id: Uuid::now_v7(),
        expected_access_revision: access_revision,
        user_id: person,
        expected_person_revision: current.revision,
        action: ProfileAction::Edit,
        grants: current
            .grants
            .iter()
            .filter(|grant| !without.contains(grant))
            .collect(),
        remove_projects: vec![],
        remove_people: vec![],
    };
    let requester = PermissionRequester {
        org_id: org.id,
        user_id: org.admin,
    };
    let result =
        crate::ops::permissions::profiles::save(&mut write.tx, &write.actor, &command, requester)
            .await;
    write
        .commit(result, &crate::ops::testing::Recorder::default())
        .await
        .unwrap();
}

fn manager_flag(harvest: &Shared, manager: bool) {
    harvest.lock().unwrap().put("user_assignments", json!({"id":40,"project":{"id":2},"user":{"id":4},"is_active":true,"is_project_manager":manager,"use_default_rates":true,"hourly_rate":null,"budget":10,"updated_at":at(Utc::now())}));
}

async fn audited(pool: &PgPool, org: &Org) -> Vec<String> {
    sqlx::query_scalar!(
        "SELECT action FROM audit_log WHERE org_id = $1 AND action LIKE 'harvest.%' ORDER BY id",
        org.id
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// A Harvest project manager manages the project in Horae, with managed
/// project read and write and managed time read and approve; when Harvest
/// ends it, both go.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_harvest_project_manager_gets_the_project_and_loses_it_with_harvest(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let person = dana(&pool, &org).await;
    assert_eq!(managed_grants(&pool, &org, person).await, NONE);
    let revision = || async {
        sqlx::query_scalar!(
            "SELECT access_revision FROM organizations WHERE id = $1",
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = revision().await;

    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 1);
    assert_eq!(managed_grants(&pool, &org, person).await, ALL);
    assert!(revision().await > before);
    assert_eq!(
        audited(&pool, &org).await,
        [
            "harvest.project_manager_added",
            "harvest.permissions_granted"
        ]
    );
    // No difference to settle: Horae follows Harvest here.
    let differences = sqlx::query_scalar!(
        "SELECT count(*) FROM harvest_mirror_differences WHERE org_id = $1 AND kind = 'manager'",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(differences, Some(0));

    manager_flag(&harvest, false);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 0);
    assert_eq!(managed_grants(&pool, &org, person).await, NONE);
    assert_eq!(audited(&pool, &org).await.len(), 4);
}

/// A grant the person held before Harvest made them a manager stays when
/// Harvest ends it; only what Harvest added goes.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn grants_an_administrator_gave_stay_when_harvest_ends_the_management(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let person = dana(&pool, &org).await;
    sqlx::query!(
        "UPDATE person_permission_states SET grants = grants || '{project_read_managed}'
          WHERE org_id = $1 AND user_id = $2",
        org.id,
        person
    )
    .execute(&pool)
    .await
    .unwrap();
    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(managed_grants(&pool, &org, person).await, ALL);
    manager_flag(&harvest, false);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(
        managed_grants(&pool, &org, person).await,
        [true, false, false, false]
    );
}

/// After an administrator saves the person's permissions, the grants are
/// theirs: Harvest ending the management takes the designation only.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_administrators_save_keeps_the_grants_harvest_gave(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let person = dana(&pool, &org).await;
    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    save_permissions(&pool, &org, person, &[]).await;
    manager_flag(&harvest, false);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 0);
    assert_eq!(managed_grants(&pool, &org, person).await, ALL);
}

/// A designation an administrator removes stays removed while Harvest's
/// flag does not change, and the grants Harvest gave go with it.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_designation_removed_in_horae_stays_removed_until_harvest_changes(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let person = dana(&pool, &org).await;
    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    sqlx::query!(
        "DELETE FROM project_management_assignments WHERE org_id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    // Harvest touches the assignment without changing the flag.
    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 0);
    assert_eq!(managed_grants(&pool, &org, person).await, NONE);
}

fn dana_active(harvest: &Shared, active: bool) {
    harvest.lock().unwrap().put("users", json!({"id":4,"email":"dana@example.com","first_name":"Dana","last_name":"Dev","is_active":active,"updated_at":at(Utc::now())}));
}

/// An inactive person is never made a manager; one who stops being active
/// loses Harvest's designation and grants, and gets them back when active
/// again.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn only_an_active_person_manages_a_project(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let person = dana(&pool, &org).await;
    dana_active(&harvest, false);
    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 0);
    assert_eq!(managed_grants(&pool, &org, person).await, NONE);

    dana_active(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 1);
    assert_eq!(managed_grants(&pool, &org, person).await, ALL);

    // Archived in Horae: the next pass takes both, the flag unchanged.
    sqlx::query!("UPDATE users SET active = false WHERE id = $1", person)
        .execute(&pool)
        .await
        .unwrap();
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 0);
    assert_eq!(managed_grants(&pool, &org, person).await, NONE);

    // Active again: the management resumes with what Harvest had given.
    sqlx::query!("UPDATE users SET active = true WHERE id = $1", person)
        .execute(&pool)
        .await
        .unwrap();
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 1);
    assert_eq!(managed_grants(&pool, &org, person).await, ALL);
}

/// A grant an administrator removed does not come back when the person is
/// deactivated and activated again; only a new manager flag in Harvest
/// gives it again.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn reactivation_does_not_bring_back_a_grant_an_administrator_removed(pool: PgPool) {
    use horae_core::permissions::catalog::Permission;
    let (org, harvest, server) = mirrored(&pool).await;
    let person = dana(&pool, &org).await;
    let without_approve = [true, true, true, false];
    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(managed_grants(&pool, &org, person).await, ALL);
    save_permissions(&pool, &org, person, &[Permission::TimeApproveManaged]).await;
    assert_eq!(managed_grants(&pool, &org, person).await, without_approve);

    set_active(&pool, person, false).await;
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 0);
    set_active(&pool, person, true).await;
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 1);
    assert_eq!(managed_grants(&pool, &org, person).await, without_approve);

    // Harvest ends the management and sets it again: that is a new flag.
    manager_flag(&harvest, false);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(managed_grants(&pool, &org, person).await, ALL);
}

/// Sets the person's active flag in Horae.
async fn set_active(pool: &PgPool, person: Uuid, active: bool) {
    sqlx::query!("UPDATE users SET active = $2 WHERE id = $1", person, active)
        .execute(pool)
        .await
        .unwrap();
}

/// An administrator removes Harvest's designation, the person is
/// deactivated and activated again: the designation and the grants stay
/// gone. `pass_between` runs a pass between the removal and the
/// deactivation.
async fn designation_removed_then_reactivated(pool: PgPool, pass_between: bool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let person = dana(&pool, &org).await;
    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 1);
    sqlx::query!(
        "DELETE FROM project_management_assignments WHERE org_id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    if pass_between {
        pass(&pool, &org, &server, PassScope::Incremental)
            .await
            .unwrap();
    }
    set_active(&pool, person, false).await;
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    set_active(&pool, person, true).await;
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 0);
    assert_eq!(managed_grants(&pool, &org, person).await, NONE);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn reactivation_does_not_bring_back_a_removed_designation(pool: PgPool) {
    designation_removed_then_reactivated(pool, false).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn reactivation_does_not_bring_back_a_removed_designation_after_a_pass(pool: PgPool) {
    designation_removed_then_reactivated(pool, true).await;
}

/// A person whose Harvest flag rests on a designation an administrator
/// made gets Harvest's grants back when active again.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn reactivation_restores_grants_under_an_administrators_designation(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let person = dana(&pool, &org).await;
    let project = sqlx::query_scalar!(
        "SELECT horae_id FROM harvest_import_map
          WHERE org_id = $1 AND harvest_entity_type = 'project' AND harvest_import_id = 2",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO project_management_assignments (id, org_id, project_id, manager_id)
         VALUES ($1, $2, $3, $4)",
        Uuid::now_v7(),
        org.id,
        project,
        person
    )
    .execute(&pool)
    .await
    .unwrap();
    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(managed_grants(&pool, &org, person).await, ALL);
    set_active(&pool, person, false).await;
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(managed_grants(&pool, &org, person).await, NONE);
    assert_eq!(designations(&pool, &org).await, 1);
    set_active(&pool, person, true).await;
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(managed_grants(&pool, &org, person).await, ALL);
}

/// An assignment Harvest deleted ends the management at the next full pass;
/// an incremental pass cannot see it.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_full_pass_ends_the_management_of_a_deleted_assignment(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let person = dana(&pool, &org).await;
    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 1);
    harvest
        .lock()
        .unwrap()
        .records
        .insert("user_assignments".into(), Vec::new());
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 1);
    pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    assert_eq!(designations(&pool, &org).await, 0);
    assert_eq!(managed_grants(&pool, &org, person).await, NONE);
}

/// A person whose stored permissions do not read is reported, and the pass
/// still succeeds; the grant lands on a later pass once the state is fixed.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_unreadable_permission_state_is_reported_not_fatal(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let person = dana(&pool, &org).await;
    let set_version = |version: i32| {
        let pool = pool.clone();
        async move {
            sqlx::query!(
                "UPDATE person_permission_states SET catalog_version = $2 WHERE user_id = $1",
                person,
                version
            )
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let version = sqlx::query_scalar!(
        "SELECT catalog_version FROM person_permission_states WHERE user_id = $1",
        person
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    set_version(version + 100).await;
    manager_flag(&harvest, true);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(
        report
            .errors
            .iter()
            .any(|error| error.location == format!("person {person} permissions")),
        "{:?}",
        report.errors
    );
    // No designation without the grants that go with it.
    assert_eq!(designations(&pool, &org).await, 0);
    set_version(version).await;
    assert_eq!(managed_grants(&pool, &org, person).await, NONE);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 1);
    assert_eq!(managed_grants(&pool, &org, person).await, ALL);
}

/// A person the mirror matched rather than created keeps their permissions:
/// the flag is recorded as a difference.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_matched_person_is_never_made_a_manager(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let person = dana(&pool, &org).await;
    // As if the account had been there before the mirror matched it.
    sqlx::query!(
        "UPDATE users SET created_at = created_at - interval '1 day' WHERE id = $1",
        person
    )
    .execute(&pool)
    .await
    .unwrap();
    manager_flag(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(designations(&pool, &org).await, 0);
    assert_eq!(managed_grants(&pool, &org, person).await, NONE);
    let difference = sqlx::query!(
        "SELECT harvest_value, horae_value FROM harvest_mirror_differences
          WHERE org_id = $1 AND kind = 'manager'",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (
            difference.harvest_value.as_str(),
            difference.horae_value.as_str()
        ),
        ("true", "false")
    );
}

/// A person the mirror created follows Harvest's active flag; an email
/// change is recorded, never applied.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_created_person_follows_harvest_active_and_an_email_change_is_recorded(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let dana = || async {
        sqlx::query!(
            "SELECT email, active FROM users WHERE org_id = $1 AND email LIKE 'dana@%'",
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let differences = || async {
        sqlx::query_scalar!(
            "SELECT kind FROM harvest_mirror_differences WHERE org_id = $1 ORDER BY kind",
            org.id
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    // Created active, as Harvest has her: nothing to record.
    assert!(dana().await.active);
    assert!(differences().await.is_empty());
    harvest.lock().unwrap().put("users", json!({"id":4,"email":"dana@new.example","first_name":"Dana","last_name":"Dev","is_active":false,"updated_at":at(Utc::now())}));
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    let person = dana().await;
    assert_eq!(
        (person.email.as_str(), person.active),
        ("dana@example.com", false)
    );
    assert_eq!(differences().await, ["email"]);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_created_person_follows_a_timezone_change_in_harvest(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let zone = || async {
        sqlx::query_scalar!(
            "SELECT timezone FROM users WHERE org_id = $1 AND email = 'dana@example.com'",
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(zone().await, None);
    harvest.lock().unwrap().put("users", json!({"id":4,"email":"dana@example.com","first_name":"Dana","last_name":"Dev","is_active":true,"timezone":"Paris","updated_at":at(Utc::now())}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(zone().await.as_deref(), Some("Europe/Paris"));
    assert_eq!(counts(&report, MirrorEntity::Person).updated, 1);
}

/// The person the mirror acts as is never archived by it, even when the
/// mirror created them and Harvest archives them.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn the_mirror_never_archives_its_authority(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let dana = sqlx::query_scalar!(
        "SELECT id FROM users WHERE org_id = $1 AND email = 'dana@example.com'",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    crate::ops::testing::assign_profile(&pool, org.id, dana, BuiltInProfile::Administrator).await;
    sqlx::query!(
        "UPDATE harvest_mirrors SET authority_id = $2 WHERE org_id = $1",
        org.id,
        dana
    )
    .execute(&pool)
    .await
    .unwrap();
    harvest.lock().unwrap().put("users", json!({"id":4,"email":"dana@example.com","first_name":"Dana","last_name":"Dev","is_active":false,"updated_at":at(Utc::now())}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let active = sqlx::query_scalar!("SELECT active FROM users WHERE id = $1", dana)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(active);
}

/// A 403 on a collection the mirror needs names it and pauses the mirror.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_refused_collection_pauses_the_mirror_and_names_it(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    harvest
        .lock()
        .unwrap()
        .refuse
        .insert("user_assignments".into(), 403);
    let result = pass(&pool, &org, &server, PassScope::Incremental).await;
    assert!(
        matches!(
            result,
            Err(ApiImportError::CollectionForbidden(
                crate::models::HarvestCollection::UserAssignments
            ))
        ),
        "{result:?}"
    );
    let mirror = sqlx::query!(
        "SELECT state, pause_reason FROM harvest_mirrors WHERE org_id = $1",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (mirror.state.as_str(), mirror.pause_reason.as_deref()),
        ("paused", Some("connection_refused"))
    );
}

/// A Harvest with its invoices feature off: `/invoices` answers 403, as
/// Harvest does whoever asks.
fn serve_without_invoices(harvest: &Shared) -> Server {
    harvest
        .lock()
        .unwrap()
        .refuse
        .insert("invoices".into(), 403);
    let shared = harvest.clone();
    Server::start_with_company(json!({"invoice_feature": false}), move |url| {
        answer(&shared, url)
    })
}

/// The pass reads no invoices and says so. It forgets the invoice mark, so
/// parity's snapshot does not wait on it.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_pass_skips_invoices_when_the_account_has_them_off(pool: PgPool) {
    let (org, harvest, _) = mirrored(&pool).await;
    let server = serve_without_invoices(&harvest);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.invoices_off);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(harvest.lock().unwrap().requests.get("invoices"), None);
    assert!(marks(&pool, &org).await.get("invoice").is_none());
}

/// Off, then on: the pass that finds invoices back reads them all, however
/// old, and links the time billed on them.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_pass_after_invoices_come_back_on_links_the_time(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let old = at(Utc::now() - Duration::hours(1));
    harvest.lock().unwrap().put("time_entries", json!({"id":10,"spent_date":"2026-11-02","hours":1.5,"notes":"kickoff","billable":true,"is_billed":true,"invoice":{"id":50},"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},"billable_rate":100,"updated_at":at(Utc::now())}));
    let off = serve_without_invoices(&harvest);
    pass(&pool, &org, &off, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(entry_invoice(&pool, &org).await, ("invoiced".into(), None));
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.refuse.remove("invoices");
        harvest.put("invoices", json!({"id":50,"client":{"id":1},"number":"1001","amount":150.0,"due_amount":150.0,
            "currency":"USD","state":"open","issue_date":"2026-11-03","updated_at":old,
            "line_items":[{"id":1,"kind":"Service","description":"Design","quantity":1.5,"unit_price":100,"amount":150.0,"project":{"id":2}}]}));
    }
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        entry_invoice(&pool, &org).await,
        ("invoiced".into(), Some("1001".into()))
    );
}

/// With the feature on, a 403 on invoices is the connected user's, and
/// still pauses the mirror.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_refused_invoice_read_with_the_feature_on_is_an_error(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    harvest
        .lock()
        .unwrap()
        .refuse
        .insert("invoices".into(), 403);
    let result = pass(&pool, &org, &server, PassScope::Incremental).await;
    assert!(
        matches!(result, Err(ApiImportError::InvoicesForbidden)),
        "{result:?}"
    );
}

/// A connection Harvest refuses `/users/me` pauses the mirror before it
/// reads any collection, rather than mirroring without knowing its role.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_refused_role_check_pauses_the_mirror_before_reading(pool: PgPool) {
    let (org, harvest, _) = mirrored(&pool).await;
    let refused = Response {
        status: 403,
        headers: vec![],
        body: vec![],
    };
    let server = Server::start_with_me(refused, |url| panic!("read {url} without a role"));
    let result = pass(&pool, &org, &server, PassScope::Incremental).await;
    assert!(
        matches!(result, Err(ApiImportError::Forbidden)),
        "{result:?}"
    );
    assert!(harvest.lock().unwrap().requests.is_empty());
    let reason = sqlx::query_scalar!(
        "SELECT pause_reason FROM harvest_mirrors WHERE org_id = $1",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reason.as_deref(), Some("connection_refused"));
}

/// A connection that is not a Harvest administrator still mirrors, and the
/// pass report and the status say its assignments may be incomplete.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_manager_connection_mirrors_and_says_it_may_be_incomplete(pool: PgPool) {
    let org = setup(&pool).await;
    let server = serve_as(Arc::new(Mutex::new(imported())), &["manager"]);
    let report = pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.limited_access);
    assert_eq!(counts(&report, MirrorEntity::TimeEntry).created, 1);
    let job = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO horae_jobs (id, org_id, kind, payload, status, report)
         VALUES ($1, $2, 'harvest_mirror_pass', '{}', 'succeeded', $3)",
        job,
        org.id,
        serde_json::to_value(&report).unwrap(),
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE harvest_mirrors SET last_pass_job_id = $2 WHERE org_id = $1",
        org.id,
        job
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut read = crate::ops::begin_read(&pool, crate::ops::Caller::session(org.id, org.admin))
        .await
        .unwrap();
    let status = crate::ops::harvest_mirror::status(&mut read.tx, &read.actor)
        .await
        .unwrap();
    assert!(status.limited_access);
}

/// An account the mirror matched by email keeps its own active state, even
/// when Harvest archives the person; the difference is recorded.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_matched_account_keeps_its_active_state(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    harvest.lock().unwrap().put("users", json!({"id":6,"email":"admin@example.com","first_name":"Ada","last_name":"Admin","is_active":false,"updated_at":at(Utc::now())}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let active = sqlx::query_scalar!("SELECT active FROM users WHERE id = $1", org.admin)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(active);
    let difference = sqlx::query!(
        "SELECT user_id, harvest_value, horae_value FROM harvest_mirror_differences
          WHERE org_id = $1 AND kind = 'active'",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (
            difference.user_id,
            difference.harvest_value.as_str(),
            difference.horae_value.as_str()
        ),
        (Some(org.admin), "false", "true")
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn membership_follows_harvest_and_each_change_is_audited(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let members = || async {
        sqlx::query!(
            r#"SELECT count(a.id) AS "assigned!", count(b.id) AS "budgets!"
                 FROM projects p
                 LEFT JOIN assignments a ON a.project_id = p.id
                 LEFT JOIN project_member_budgets b ON b.project_id = p.id
                WHERE p.org_id = $1"#,
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = members().await;
    assert_eq!((before.assigned, before.budgets), (1, 1));
    harvest.lock().unwrap().put("user_assignments", json!({"id":40,"project":{"id":2},"user":{"id":4},"is_active":false,"is_project_manager":false,"use_default_rates":true,"hourly_rate":null,"budget":10,"updated_at":at(Utc::now())}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(counts(&report, MirrorEntity::UserAssignment).updated, 1);
    let after = members().await;
    assert_eq!((after.assigned, after.budgets), (0, 0));
    let audited = sqlx::query_scalar!(
        r#"SELECT data -> 'changes' -> 0 ->> 'change' AS "change!" FROM audit_log
            WHERE org_id = $1 AND action = 'harvest_mirror.assignments_changed'
            ORDER BY created_at"#,
        org.id
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audited, ["added", "removed"]);
    // What the removal took with it.
    let taken = sqlx::query_scalar!(
        r#"SELECT data -> 'changes' -> 0 ->> 'budget_minutes' AS "budget!" FROM audit_log
            WHERE org_id = $1 AND action = 'harvest_mirror.assignments_changed'
              AND data -> 'changes' -> 0 ->> 'change' = 'removed'"#,
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(taken, "600");
}

/// The project's rate mode and rate, its task's rate, and the time's amount.
async fn billing(pool: &PgPool, org: &Org) -> (Option<String>, Option<i64>, Option<i64>, i64) {
    let row = sqlx::query!(
        r#"SELECT ps.rate_mode AS "rate_mode?", p.rate_cents, pt.rate_cents AS task_rate
             FROM projects p JOIN project_tasks pt ON pt.project_id = p.id
             LEFT JOIN project_settings ps ON ps.project_id = p.id
            WHERE p.org_id = $1"#,
        org.id
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let mut read = crate::ops::begin_read(pool, crate::ops::Caller::session(org.id, org.admin))
        .await
        .unwrap();
    let spend = crate::ops::projects::spend(&mut read.tx, &read.actor, None).await;
    let spend = read.finish(spend).await.unwrap();
    let amount = spend.iter().filter_map(|row| row.spent_cents).sum();
    (row.rate_mode, row.rate_cents, row.task_rate, amount)
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_project_bills_as_harvest_bills_it(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    // Billed by task at the assignment's 100: an hour and a half is 150.
    assert_eq!(
        billing(&pool, &org).await,
        (Some("task".into()), None, Some(10_000), 15_000)
    );
    let now = at(Utc::now());
    harvest.lock().unwrap().put("projects", json!({"id":2,"name":"Website","client":{"id":1},"is_active":true,"bill_by":"Project","hourly_rate":150,"updated_at":now}));
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(
        billing(&pool, &org).await,
        (Some("project".into()), Some(15_000), Some(10_000), 22_500)
    );
    // A task assignment sets its own rate, which project billing ignores.
    harvest.lock().unwrap().put("task_assignments", json!({"id":30,"project":{"id":2},"task":{"id":3},"is_active":true,"billable":true,"hourly_rate":120,"updated_at":at(Utc::now())}));
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(
        billing(&pool, &org).await,
        (Some("project".into()), Some(15_000), Some(12_000), 22_500)
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_project_harvest_stops_billing_becomes_non_billable(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let project_type = || async {
        sqlx::query_scalar!(
            r#"SELECT project_type::text AS "project_type!" FROM projects WHERE org_id = $1"#,
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(project_type().await, "time_and_materials");
    harvest.lock().unwrap().put("projects", json!({"id":2,"name":"Website","client":{"id":1},"is_active":true,"is_billable":false,"bill_by":"Tasks","updated_at":at(Utc::now())}));
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(project_type().await, "non_billable");
    // Its time leaves the billable amounts.
    assert_eq!(billing(&pool, &org).await.3, 0);
}

/// A project Harvest turns fixed fee becomes one with Harvest's fee, prices
/// its time at nothing, follows a new fee, and goes back to hourly when
/// Harvest drops the fee.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_project_follows_harvest_fixed_fee(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let fee = || async {
        let row = sqlx::query!(
            r#"SELECT p.project_type::text AS "project_type!", ps.fee_mode, ps.fee_amount_cents
                 FROM projects p JOIN project_settings ps ON ps.project_id = p.id
                WHERE p.org_id = $1"#,
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        (row.project_type, row.fee_mode, row.fee_amount_cents)
    };
    let put = |fixed: bool, fee: i64| {
        harvest.lock().unwrap().put("projects", json!({"id":2,"name":"Website","client":{"id":1},"is_active":true,"bill_by":"Tasks","is_fixed_fee":fixed,"fee":fee,"updated_at":at(Utc::now())}));
    };
    put(true, 1000);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(
        fee().await,
        ("fixed_fee".into(), Some("single".into()), Some(100_000))
    );
    assert_eq!(billing(&pool, &org).await.3, 0);

    put(true, 1200);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(fee().await.2, Some(120_000));

    put(false, 1200);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(fee().await.0, "time_and_materials");
    assert_eq!(billing(&pool, &org).await.3, 15_000);
}

/// An issued invoice a pass no longer lists was deleted in Harvest: it stays
/// imported but no longer counts toward the project's fee, and counts again
/// once Harvest lists it again.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_pass_stops_counting_a_deleted_invoice_toward_the_fee(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let old = at(Utc::now() - Duration::hours(1));
    let paid = |id: i64, number: &str, amount: f64| {
        json!({"id":id,"client":{"id":1},"number":number,"amount":amount,"due_amount":0,
            "currency":"USD","state":"paid","issue_date":"2026-11-03","paid_date":"2026-11-04",
            "updated_at":old,
            "line_items":[{"id":id * 10,"kind":"Service","description":"Fee","quantity":1,"unit_price":amount,"amount":amount,"project":{"id":2}}]})
    };
    let invoices = [paid(51, "1001", 300.0), paid(52, "1002", 100.0)];
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.put("projects", json!({"id":2,"name":"Website","client":{"id":1},"is_active":true,"bill_by":"Tasks","is_fixed_fee":true,"fee":1000,"updated_at":old}));
        for invoice in &invoices {
            harvest.put("invoices", invoice.clone());
        }
    }
    let invoiced = || async {
        sqlx::query_scalar!(
            r#"SELECT harvest_invoiced_cents(id) AS "cents!" FROM projects WHERE org_id = $1"#,
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    assert_eq!(invoiced().await, 40_000);

    harvest
        .lock()
        .unwrap()
        .records
        .get_mut("invoices")
        .unwrap()
        .retain(|invoice| invoice["id"] != 51);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(invoiced().await, 10_000);
    let kept = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM invoices WHERE org_id = $1"#,
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, 2);

    harvest.lock().unwrap().put("invoices", invoices[0].clone());
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(invoiced().await, 40_000);
}

/// A pass that receives fewer invoices than Harvest listed proves no
/// deletion: an issued invoice and a draft missing from it are neither
/// marked nor removed, and the pass says the check was skipped. The next
/// complete pass does both.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_short_invoice_read_neither_marks_nor_removes(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let old = at(Utc::now() - Duration::hours(1));
    let invoice = |id: i64, number: &str, state: &str| {
        json!({"id":id,"client":{"id":1},"number":number,"amount":100.0,"due_amount":0,
            "currency":"USD","state":state,"issue_date":"2026-11-03","updated_at":old,
            "line_items":[{"id":id * 10,"kind":"Service","description":"Fee","quantity":1,"unit_price":100,"amount":100.0,"project":{"id":2}}]})
    };
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.put("invoices", invoice(50, "1001", "paid"));
        harvest.put("invoices", invoice(51, "1002", "paid"));
        harvest.put("invoices", invoice(52, "1003", "draft"));
    }
    pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    let state = || async {
        let unlisted = sqlx::query_scalar!(
            "SELECT unlisted FROM harvest_invoices WHERE org_id = $1 AND harvest_invoice_id = 51",
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let numbers = sqlx::query_scalar!(
            "SELECT number FROM invoices WHERE org_id = $1 ORDER BY number",
            org.id
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        (unlisted, numbers)
    };
    let all = vec!["1001".to_owned(), "1002".to_owned(), "1003".to_owned()];
    assert_eq!(state().await, (false, all.clone()));

    {
        let mut harvest = harvest.lock().unwrap();
        harvest
            .records
            .get_mut("invoices")
            .unwrap()
            .retain(|invoice| invoice["id"] == 50);
        harvest.totals.insert("invoices".into(), 3);
    }
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(state().await, (false, all));
    assert!(report.drafts_removed.is_empty());
    assert_eq!(counts(&report, MirrorEntity::Invoice).errored, 1);
    assert!(
        report.errors.iter().any(|error| error
            .reason
            .contains("received 1 of the 3 invoices Harvest listed; invoices and drafts deleted in Harvest were not looked for")),
        "{:?}",
        report.errors
    );

    harvest.lock().unwrap().totals.remove("invoices");
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(report.drafts_removed, ["1003"]);
    assert_eq!(
        state().await,
        (true, vec!["1001".to_owned(), "1002".to_owned()])
    );
}

/// On a project billed by person, an assignment that uses the default rates
/// carries the person's rate, and follows it when only the person changes.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_person_billed_project_carries_the_default_rate_on_the_assignment(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let now = at(Utc::now());
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.put("projects", json!({"id":2,"name":"Website","client":{"id":1},"is_active":true,"bill_by":"People","updated_at":now}));
        harvest.put("users", json!({"id":4,"email":"dana@example.com","first_name":"Dana","last_name":"Dev","is_active":true,"default_hourly_rate":70,"updated_at":now}));
    }
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    let member_rate = || async {
        sqlx::query_scalar!(
            "SELECT a.rate_cents FROM assignments a JOIN projects p ON p.id = a.project_id
              WHERE p.org_id = $1",
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(member_rate().await, Some(7_000));
    assert_eq!(billing(&pool, &org).await.3, 10_500);
    // The mirror created the account, so it takes the rate too (D-024).
    let account = || async {
        let row = sqlx::query!(
            "SELECT billable_rate_cents, cost_rate_cents FROM users
              WHERE org_id = $1 AND email = 'dana@example.com'",
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        (row.billable_rate_cents, row.cost_rate_cents)
    };
    assert_eq!(account().await, (Some(7_000), None));

    harvest.lock().unwrap().put("users", json!({"id":4,"email":"dana@example.com","first_name":"Dana","last_name":"Dev","is_active":true,"default_hourly_rate":80,"cost_rate":30,"updated_at":at(Utc::now())}));
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(member_rate().await, Some(8_000));
    assert_eq!(account().await, (Some(8_000), Some(3_000)));

    // A cost rate set in Horae stays while Harvest's does not change.
    sqlx::query!(
        "UPDATE users SET cost_rate_cents = 4_500 WHERE org_id = $1 AND email = 'dana@example.com'",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    harvest.lock().unwrap().put("users", json!({"id":4,"email":"dana@example.com","first_name":"Dana","last_name":"Dev","is_active":true,"default_hourly_rate":85,"cost_rate":30,"updated_at":at(Utc::now())}));
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(account().await, (Some(8_500), Some(4_500)));
}

/// On a project billed by person, an inactive assignment keeps a person who
/// has time on the project, at its rate.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_inactive_assignment_keeps_a_person_with_time_on_a_person_billed_project(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let now = at(Utc::now());
    {
        let mut harvest = harvest.lock().unwrap();
        harvest.put("projects", json!({"id":2,"name":"Website","client":{"id":1},"is_active":true,"bill_by":"People","updated_at":now}));
        harvest.put("user_assignments", json!({"id":40,"project":{"id":2},"user":{"id":4},"is_active":false,"is_project_manager":false,"use_default_rates":false,"hourly_rate":90,"budget":10,"updated_at":now}));
    }
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let rates = sqlx::query_scalar!(
        "SELECT a.rate_cents FROM assignments a JOIN projects p ON p.id = a.project_id
          WHERE p.org_id = $1",
        org.id
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rates, [Some(9_000)]);
}

/// A Horae project the mirror matched by code keeps its billing; where
/// Harvest bills it otherwise, a difference says so.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_matched_project_keeps_its_billing_and_records_the_difference(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let client = sqlx::query_scalar!("SELECT id FROM clients WHERE org_id = $1", org.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let native = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO projects (id, org_id, client_id, code, name, currency, created_at)
         VALUES ($1, $2, $3, 'NAT', 'Native', 'USD', now() - interval '1 day')",
        native,
        org.id,
        client,
    )
    .execute(&pool)
    .await
    .unwrap();
    harvest.lock().unwrap().put("projects", json!({"id":9,"name":"Native","code":"NAT","client":{"id":1},"is_active":true,"bill_by":"Project","hourly_rate":150,"updated_at":at(Utc::now())}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let settings = sqlx::query_scalar!(
        "SELECT count(*) FROM project_settings WHERE project_id = $1",
        native
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(settings, Some(0));
    let difference = sqlx::query!(
        "SELECT user_id, project_id, harvest_value, horae_value FROM harvest_mirror_differences
          WHERE org_id = $1 AND kind = 'billing'",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (
            difference.user_id,
            difference.project_id,
            difference.harvest_value.as_str(),
            difference.horae_value.as_str()
        ),
        (None, Some(native), "project 150.00 USD", "legacy USD")
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_lost_authority_or_a_refused_connection_pauses_the_mirror(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    sqlx::query!("UPDATE users SET active = false WHERE id = $1", org.admin)
        .execute(&pool)
        .await
        .unwrap();
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(report.idle, Some(MirrorState::Paused));
    let reason = || async {
        sqlx::query_scalar!(
            "SELECT pause_reason FROM harvest_mirrors WHERE org_id = $1",
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(reason().await.as_deref(), Some("authority_lost"));
    // A paused mirror's pass does nothing.
    harvest.lock().unwrap().requests.clear();
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(report.idle, Some(MirrorState::Paused));
    assert!(harvest.lock().unwrap().requests.is_empty());

    sqlx::query!("UPDATE users SET active = true WHERE id = $1", org.admin)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE harvest_mirrors SET state = 'on', pause_reason = NULL WHERE org_id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    harvest.lock().unwrap().refuse.insert("users".into(), 401);
    let error = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap_err();
    assert!(
        matches!(error, ApiImportError::ReconnectRequired),
        "{error}"
    );
    assert_eq!(reason().await.as_deref(), Some("connection_refused"));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_expiring_token_is_refreshed_at_the_configured_host(pool: PgPool) {
    let org = setup(&pool).await;
    sqlx::query!(
        "UPDATE harvest_credentials SET token_expires_at = now() + interval '1 hour'
          WHERE org_id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    let server = serve(Arc::new(Mutex::new(imported())));
    // The configuration's identity host is a closed loopback port: the
    // refresh fails there as unavailable, and the pass may be retried.
    let error = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap_err();
    assert!(matches!(error, ApiImportError::Unavailable(_)), "{error}");
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_full_pass_reads_every_entity_whatever_its_watermark(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    let users = harvest.lock().unwrap().requests.get("users").copied();
    assert_eq!(users, Some(1));
    let report = pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    assert_eq!(
        counts(&report, MirrorEntity::TimeEntry).skipped,
        1,
        "{report:?}"
    );
    assert_eq!(counts(&report, MirrorEntity::Client).skipped, 1);
}

// Shadow operations (T082, T083): each entry a pass applies is replayed
// through the Timesheet's operation first, and rolled back.

/// Entry 10 as Harvest changes it now: new notes, and `billable` as given.
fn edited_entry(harvest: &Shared, billable: bool) {
    let now = at(Utc::now());
    harvest.lock().unwrap().put("time_entries", json!({"id":10,"spent_date":"2026-11-02","hours":1.5,"notes":"kickoff call","billable":billable,"is_billed":false,"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},"billable_rate":100,"updated_at":now}));
}

async fn dana(pool: &PgPool, org: &Org) -> Uuid {
    sqlx::query_scalar!(
        "SELECT id FROM users WHERE org_id = $1 AND email = 'dana@example.com'",
        org.id
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A replay as a pass stored it.
#[derive(Debug)]
struct Stored {
    action: String,
    outcome: String,
    rule: Option<String>,
    code: Option<String>,
    fields: Value,
    treated_as_active: bool,
}

/// The replays a pass stored, oldest first.
async fn replays(pool: &PgPool, org: &Org) -> Vec<Stored> {
    sqlx::query_as!(
        Stored,
        "SELECT action, outcome, rule, code, fields, treated_as_active
           FROM harvest_operation_replays WHERE org_id = $1 ORDER BY replayed_at, id",
        org.id
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn last_replay(pool: &PgPool, org: &Org) -> Stored {
    replays(pool, org).await.pop().expect("a replay")
}

/// [`mirrored`] without the first pass's replays. Dana is as the import left
/// her: never activated in Horae, and active in Harvest.
async fn mirrored_fresh(pool: &PgPool) -> (Org, Shared, Server) {
    let (org, harvest, server) = mirrored(pool).await;
    sqlx::query!(
        "DELETE FROM harvest_operation_replays WHERE org_id = $1",
        org.id
    )
    .execute(pool)
    .await
    .unwrap();
    (org, harvest, server)
}

/// A person an import created inactive and nobody activated: one from a CSV
/// file, or from an import before people followed Harvest's active flag
/// (D-022). Harvest's value stays recorded as seen, so passes leave them be.
async fn never_activated(pool: &PgPool, person: Uuid) {
    sqlx::query!(
        "UPDATE users SET active = false, activated_at = NULL WHERE id = $1",
        person
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn activate(pool: &PgPool, person: Uuid, active: bool) {
    sqlx::query!("UPDATE users SET active = $2 WHERE id = $1", person, active)
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_new_entry_replays_accepted_and_equal(pool: PgPool) {
    let (org, harvest, server) = mirrored_fresh(&pool).await;
    never_activated(&pool, dana(&pool, &org).await).await;
    let now = at(Utc::now());
    harvest.lock().unwrap().put("time_entries", json!({"id":11,"spent_date":"2026-11-03","hours":2.25,"notes":"review","billable":true,"is_billed":false,"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},"billable_rate":100,"updated_at":now}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        report.operations,
        ReplayCounts {
            equal: 1,
            ..ReplayCounts::default()
        },
        "{:?}",
        replays(&pool, &org).await
    );
    let stored = last_replay(&pool, &org).await;
    assert_eq!(
        (stored.action.as_str(), stored.outcome.as_str(), stored.rule),
        ("create", "equal", None)
    );
    assert_eq!(stored.fields, json!([]));
    // Never activated in Horae, so active for the replay only, and marked.
    assert!(stored.treated_as_active);
    let (active, activated) = sqlx::query!(
        "SELECT active, activated_at IS NOT NULL AS \"activated!\" FROM users WHERE id = $1",
        dana(&pool, &org).await
    )
    .fetch_one(&pool)
    .await
    .map(|row| (row.active, row.activated))
    .unwrap();
    assert_eq!((active, activated), (false, false));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_entry_stored_differently_names_the_field(pool: PgPool) {
    let (org, harvest, server) = mirrored_fresh(&pool).await;
    // An activated person replays as stored, without the mark.
    activate(&pool, dana(&pool, &org).await, true).await;
    // Horae holds the task as not billable on the project; Harvest bills it.
    sqlx::query!(
        "UPDATE project_tasks SET billable = false
          WHERE project_id IN (SELECT id FROM projects WHERE org_id = $1)",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    edited_entry(&harvest, true);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(report.operations.different, 1);
    let stored = last_replay(&pool, &org).await;
    assert_eq!(
        (stored.action.as_str(), stored.outcome.as_str()),
        ("update", "different")
    );
    assert_eq!(
        stored.fields,
        json!([{"field": "billable", "harvest": "true", "horae": "false"}])
    );
    assert!(!stored.treated_as_active);
    // Harvest's version is still applied.
    let notes = sqlx::query_scalar!("SELECT notes FROM time_entries WHERE org_id = $1", org.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(notes.as_deref(), Some("kickoff call"));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_validation_refusal_stays_unexplained(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    sqlx::query!("UPDATE tasks SET active = false WHERE org_id = $1", org.id)
        .execute(&pool)
        .await
        .unwrap();
    edited_entry(&harvest, true);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(report.operations.refused, 1);
    let stored = last_replay(&pool, &org).await;
    assert_eq!((stored.outcome.as_str(), stored.rule), ("refused", None));
    assert_eq!(
        stored.code.as_deref(),
        Some("conflict: The selected person cannot currently track this project/task")
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_permission_refusal_as_the_owner_stays_unexplained(pool: PgPool) {
    // Every valid profile grants writing one's own time, so only broken
    // permission state gets here: exactly what parity should surface.
    let (org, harvest, server) = mirrored(&pool).await;
    let dana = dana(&pool, &org).await;
    sqlx::query!(
        "UPDATE person_permission_states SET grants = array_remove(grants, 'time_write_own')
          WHERE user_id = $1",
        dana
    )
    .execute(&pool)
    .await
    .unwrap();
    edited_entry(&harvest, true);
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(report.operations.refused, 1);
    let stored = last_replay(&pool, &org).await;
    assert_eq!(
        (stored.outcome.as_str(), stored.rule.as_deref()),
        ("refused", None)
    );
    assert!(stored.code.unwrap().starts_with("forbidden: "));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_edit_under_approval_coverage_is_an_approval_lock(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let dana = dana(&pool, &org).await;
    sqlx::query!(
        "INSERT INTO approvals (id, org_id, user_id, period_start, period_end)
         VALUES ($1, $2, $3, '2026-11-02', '2026-11-08')",
        Uuid::now_v7(),
        org.id,
        dana,
    )
    .execute(&pool)
    .await
    .unwrap();
    edited_entry(&harvest, true);
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    let stored = last_replay(&pool, &org).await;
    assert_eq!(
        (stored.outcome.as_str(), stored.rule.as_deref()),
        ("refused", Some("approval_lock"))
    );
}

/// The skip reason of the pass's one replay, which it counted as skipped.
async fn skipped_because(pool: &PgPool, org: &Org, server: &Server) -> Option<String> {
    let report = pass(pool, org, server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(
        report.operations.skipped,
        1,
        "{:?}",
        replays(pool, org).await
    );
    let stored = last_replay(pool, org).await;
    assert_eq!(stored.outcome, "skipped");
    assert!(!stored.treated_as_active);
    stored.code
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_change_the_operation_does_not_edit_is_skipped(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    // Only `updated_at` moves: an approval or invoice change, or a re-read.
    let now = at(Utc::now());
    harvest.lock().unwrap().put("time_entries", json!({"id":10,"spent_date":"2026-11-02","hours":1.5,"notes":"kickoff","billable":true,"is_billed":false,"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},"billable_rate":100,"updated_at":now}));
    assert_eq!(
        skipped_because(&pool, &org, &server).await.as_deref(),
        Some("nothing the operation edits changed")
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_person_deactivated_in_horae_is_skipped(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let dana = dana(&pool, &org).await;
    activate(&pool, dana, true).await;
    activate(&pool, dana, false).await;
    edited_entry(&harvest, true);
    assert_eq!(
        skipped_because(&pool, &org, &server).await.as_deref(),
        Some("person inactive in Horae")
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_person_the_import_matched_but_did_not_create_is_not_treated_as_active(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let dana = dana(&pool, &org).await;
    never_activated(&pool, dana).await;
    // Created inactive in Horae before the import matched her by email.
    sqlx::query!(
        "UPDATE users SET created_at = created_at - interval '1 day' WHERE id = $1",
        dana
    )
    .execute(&pool)
    .await
    .unwrap();
    edited_entry(&harvest, true);
    assert_eq!(
        skipped_because(&pool, &org, &server).await.as_deref(),
        Some("person inactive in Horae")
    );
    // begin_replay keeps her as stored too.
    let replay = crate::ops::begin_replay(
        &pool,
        crate::ops::Caller::session(org.id, dana),
        crate::ops::ReplayAccount::TreatNeverActivatedAsActive,
    )
    .await;
    assert_eq!(replay.err(), Some(crate::ops::OpError::unauthenticated()));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_person_inactive_in_harvest_is_skipped(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    never_activated(&pool, dana(&pool, &org).await).await;
    let now = at(Utc::now());
    harvest.lock().unwrap().put("users", json!({"id":4,"email":"dana@example.com","first_name":"Dana","last_name":"Dev","is_active":false,"updated_at":now}));
    edited_entry(&harvest, true);
    assert_eq!(
        skipped_because(&pool, &org, &server).await.as_deref(),
        Some("person inactive in Harvest")
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn entries_past_the_cap_are_counted_not_replayed(pool: PgPool) {
    let (org, _, _) = mirrored(&pool).await;
    let entry: super::super::api_source::ApiTimeEntry = serde_json::from_value(json!({"id":10,"spent_date":"2026-11-02","hours":1.5,"notes":"kickoff","billable":true,"project":{"id":2},"task":{"id":3},"user":{"id":4},"updated_at":at(Utc::now())})).unwrap();
    let before = replays(&pool, &org).await.len();
    let mut counts = ReplayCounts {
        equal: replay::CAP,
        ..ReplayCounts::default()
    };
    replay::page(&pool, org.id, None, &[&entry], &mut counts)
        .await
        .unwrap();
    assert_eq!(counts.not_replayed, 1);
    assert_eq!(replays(&pool, &org).await.len(), before);

    // Skips cost no transaction, so they leave the cap alone.
    let mut counts = ReplayCounts {
        skipped: replay::CAP,
        ..ReplayCounts::default()
    };
    replay::page(&pool, org.id, None, &[&entry], &mut counts)
        .await
        .unwrap();
    assert_eq!(counts.not_replayed, 0);
    assert_eq!(replays(&pool, &org).await.len(), before + 1);
}

/// Every table a time write, its events or its notifications could reach,
/// and the person's row, which the replay activates in its transaction.
async fn footprint(pool: &PgPool, person: Uuid) -> ([i64; 5], String) {
    let row = sqlx::query!(
        r#"SELECT (SELECT count(*) FROM time_entries) AS "entries!",
                  (SELECT count(*) FROM audit_log) AS "audit!",
                  (SELECT count(*) FROM horae_outbox) AS "outbox!",
                  (SELECT count(*) FROM project_budget_notifications) AS "notifications!",
                  (SELECT count(*) FROM harvest_import_map) AS "map!",
                  (SELECT format('%s %s %s', active, updated_at, activated_at)
                     FROM users WHERE id = $1) AS "person!""#,
        person
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (
        [
            row.entries,
            row.audit,
            row.outbox,
            row.notifications,
            row.map,
        ],
        row.person,
    )
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_replay_leaves_nothing_behind(pool: PgPool) {
    use crate::models::scoped_time::{
        TimesheetCommand, TimesheetEntryInput, TimesheetWriteContext,
    };
    let (org, _, _) = mirrored(&pool).await;
    let dana = dana(&pool, &org).await;
    never_activated(&pool, dana).await;
    let (project, task) = sqlx::query!(
        "SELECT project_id, task_id FROM project_tasks
          WHERE project_id IN (SELECT id FROM projects WHERE org_id = $1)",
        org.id
    )
    .fetch_one(&pool)
    .await
    .map(|row| (row.project_id, row.task_id))
    .unwrap();
    let before = footprint(&pool, dana).await;
    let caller = crate::ops::Caller::session(org.id, dana);
    let signed_out = Some(crate::ops::OpError::unauthenticated());
    // One connection, so every transaction below reuses the replay's.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();

    // As stored, a never-activated person is refused, replay or not.
    let as_stored =
        crate::ops::begin_replay(&pool, caller, crate::ops::ReplayAccount::AsStored).await;
    assert_eq!(as_stored.err(), signed_out);

    let mut replay = crate::ops::begin_replay(
        &pool,
        caller,
        crate::ops::ReplayAccount::TreatNeverActivatedAsActive,
    )
    .await
    .unwrap();
    let (tx, actor) = replay.parts();
    assert!(crate::ops::replaying(tx).await.unwrap());
    let context = TimesheetWriteContext {
        expected_requester: actor.requester(),
        subject_id: dana,
    };
    let command = TimesheetCommand::Create {
        entry: TimesheetEntryInput {
            project_id: project,
            task_id: task,
            spent_date: "2026-11-03".parse().unwrap(),
            minutes: 60,
            notes: None,
            billable: true,
            start_minute: None,
        },
    };
    let done = crate::ops::time::apply(tx, actor, &context, command)
        .await
        .unwrap();
    // The operation built its event; only a commit would dispatch it.
    assert_eq!(done.events.len(), 1);
    replay.finish().await;

    assert_eq!(footprint(&pool, dana).await, before);
    // Outside the replay she is as the import left her, and refused.
    let (active, activated) = sqlx::query!(
        "SELECT active, activated_at IS NOT NULL AS \"activated!\" FROM users WHERE id = $1",
        dana
    )
    .fetch_one(&pool)
    .await
    .map(|row| (row.active, row.activated))
    .unwrap();
    assert_eq!((active, activated), (false, false));
    assert_eq!(crate::ops::begin(&pool, caller).await.err(), signed_out);
    // The flag dies with the replay's transaction.
    let mut write = crate::ops::begin(&pool, crate::ops::Caller::session(org.id, org.admin))
        .await
        .unwrap();
    assert!(!crate::ops::replaying(&mut write.tx).await.unwrap());
    // A value naming another transaction, as one left on the session would.
    sqlx::query!("SELECT set_config('horae.replay', (txid_current() - 1)::text, true)")
        .fetch_one(&mut *write.tx)
        .await
        .unwrap();
    assert!(!crate::ops::replaying(&mut write.tx).await.unwrap());
}

/// An administrator changes an imported person while a pass replays one of
/// her entries. Both take the organization before the person, so the replay
/// waits instead of deadlocking the administrator's request.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_replay_waits_behind_an_access_change_instead_of_deadlocking(pool: PgPool) {
    let (org, _, _) = mirrored(&pool).await;
    let dana = dana(&pool, &org).await;
    let mut access = pool.begin().await.unwrap();
    crate::db::lock_organization(
        &mut access,
        org.id,
        crate::db::OrganizationLock::AccessChange,
    )
    .await
    .unwrap();
    let replay = tokio::spawn({
        let pool = pool.clone();
        let caller = crate::ops::Caller::session(org.id, dana);
        async move {
            let replay = crate::ops::begin_replay(
                &pool,
                caller,
                crate::ops::ReplayAccount::TreatNeverActivatedAsActive,
            )
            .await
            .unwrap();
            replay.finish().await;
        }
    });
    // Until the replay is blocked on a lock.
    let mut waiting = 0;
    for _ in 0..200 {
        waiting = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM pg_stat_activity
                WHERE datname = current_database() AND wait_event_type = 'Lock'"#
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(waiting, 1);
    // The access change then writes the person, as ops::people does.
    sqlx::query!("UPDATE users SET name = name WHERE id = $1", dana)
        .execute(&mut *access)
        .await
        .unwrap();
    access.commit().await.unwrap();
    replay.await.unwrap();
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_deactivated_person_stays_refused_inside_a_replay(pool: PgPool) {
    let (org, _, _) = mirrored(&pool).await;
    let dana = dana(&pool, &org).await;
    activate(&pool, dana, true).await;
    activate(&pool, dana, false).await;
    let replay = crate::ops::begin_replay(
        &pool,
        crate::ops::Caller::session(org.id, dana),
        crate::ops::ReplayAccount::TreatNeverActivatedAsActive,
    )
    .await;
    assert_eq!(replay.err(), Some(crate::ops::OpError::unauthenticated()));
}

/// Migration 0022 marks as activated everyone with a trace of having been
/// active, and everyone the import did not create; only an imported person
/// nobody activated stays never activated (research R-12).
#[sqlx::test(migrations = false)]
async fn the_migration_leaves_only_untouched_imported_people_never_activated(pool: PgPool) {
    let at = crate::db::MIGRATOR
        .iter()
        .position(|migration| migration.description == "harvest operation replays")
        .expect("migration 0022");
    let (before, replays) = crate::db::MIGRATOR.migrations.split_at(at);
    for migration in before {
        sqlx::raw_sql(&migration.sql).execute(&pool).await.unwrap();
    }
    let org = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO organizations (id, name) VALUES ($1, 'Backfill')",
        org
    )
    .execute(&pool)
    .await
    .unwrap();
    // (name, OIDC binding, map row created this long after the person)
    let people = [
        ("imported", false, Some(Duration::zero())),
        ("imported and signed in", true, Some(Duration::zero())),
        ("matched by email", false, Some(Duration::days(1))),
        ("created inactive in Horae", false, None),
    ];
    for (index, (name, bound, mapped_after)) in people.into_iter().enumerate() {
        let id = Uuid::now_v7();
        let subject = bound.then(|| format!("subject-{index}"));
        sqlx::query!(
            "INSERT INTO users (id, org_id, email, name, active, oidc_subject)
             VALUES ($1, $2, $3, $4, false, $5)",
            id,
            org,
            format!("{index}@example.com"),
            name,
            subject,
        )
        .execute(&pool)
        .await
        .unwrap();
        if let Some(after) = mapped_after {
            sqlx::query!(
                "INSERT INTO harvest_import_map
                   (org_id, harvest_entity_type, harvest_import_id, horae_id, created_at)
                 SELECT $1, 'person', $2, id, created_at + $4 FROM users WHERE id = $3",
                org,
                index as i64 + 1,
                id,
                sqlx::postgres::types::PgInterval::try_from(after).unwrap(),
            )
            .execute(&pool)
            .await
            .unwrap();
        }
    }
    sqlx::raw_sql(&replays[0].sql).execute(&pool).await.unwrap();
    let never: Vec<String> = sqlx::query_scalar!(
        "SELECT name FROM users WHERE org_id = $1 AND activated_at IS NULL",
        org
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(never, ["imported"]);
}

/// As after `invoices::forget_invoice_mark`, or an import with errors.
async fn forget_invoice_mark(pool: &PgPool, org: &Org) {
    sqlx::query!(
        "UPDATE harvest_credentials SET synced_watermark = synced_watermark - 'invoice'
          WHERE org_id = $1",
        org.id
    )
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_failing_invoice_is_read_again_without_full_entry_reads(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    forget_invoice_mark(&pool, &org).await;
    // Newer than the imported records, older than any step's start.
    let failing = Utc::now() - Duration::minutes(30);
    let failing = at(failing).parse::<DateTime<Utc>>().unwrap();
    // Client 999 is not in Horae: the invoice errors on every pass.
    harvest.lock().unwrap().put("invoices", json!({"id":51,"client":{"id":999},"number":"1002","amount":10.0,"due_amount":10.0,
        "currency":"USD","state":"open","issue_date":"2026-11-03","updated_at":at(failing),
        "line_items":[{"id":2,"kind":"Service","description":"X","quantity":1,"unit_price":10,"amount":10.0,"project":{"id":2}}]}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(counts(&report, MirrorEntity::Invoice).errored, 1);
    // Without an invoice mark the entries were read in full (entry 10 is
    // unchanged), and the mark is stored just before the failing invoice.
    assert_eq!(counts(&report, MirrorEntity::TimeEntry).skipped, 1);
    assert_eq!(
        stored_mark(&pool, &org, "invoice").await,
        failing - Duration::seconds(1)
    );
    for _ in 0..2 {
        let report = pass(&pool, &org, &server, PassScope::Incremental)
            .await
            .unwrap();
        assert_eq!(counts(&report, MirrorEntity::Invoice).errored, 1);
        assert_eq!(counts(&report, MirrorEntity::TimeEntry).skipped, 0);
    }
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_running_timer_is_counted_and_holds_nothing(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let mark = marks(&pool, &org).await["time_entry"].clone();
    harvest.lock().unwrap().put("time_entries", json!({"id":12,"spent_date":"2026-11-03","hours":0.5,"is_running":true,"billable":true,"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},"updated_at":at(Utc::now())}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    let entries = counts(&report, MirrorEntity::TimeEntry);
    assert_eq!(
        (entries.running, entries.deferred, entries.errored),
        (1, 0, 0)
    );
    assert_ne!(marks(&pool, &org).await["time_entry"], mark);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_full_entry_read_stores_the_invoice_mark_whatever_its_record_errors(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    forget_invoice_mark(&pool, &org).await;
    // Newer than the imported records, older than any step's start.
    let failing = Utc::now() - Duration::minutes(30);
    let failing = at(failing).parse::<DateTime<Utc>>().unwrap();
    // Negative hours: an error of the entry, read only by the full read.
    harvest.lock().unwrap().put("time_entries", json!({"id":12,"spent_date":"2026-11-03","hours":-1,"billable":true,"client":{"id":1},"project":{"id":2},"task":{"id":3},"user":{"id":4},"updated_at":at(failing)}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(counts(&report, MirrorEntity::TimeEntry).errored, 1);
    assert!(marks(&pool, &org).await.get("invoice").is_some());
    // The entry mark moves back to just before the failing entry.
    assert_eq!(
        stored_mark(&pool, &org, "time_entry").await,
        failing - Duration::seconds(1)
    );
    // The next pass reads entries from the entry mark, not in full: the
    // failing entry again, but not the unchanged entry 10.
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    let entries = counts(&report, MirrorEntity::TimeEntry);
    assert_eq!((entries.errored, entries.skipped), (1, 0));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_entry_whose_parent_step_read_past_it_is_an_error(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    // Client 77 is not in Horae, and the entry is older than the client
    // step's mark: Horae should have had the client before it.
    harvest.lock().unwrap().put("time_entries", json!({"id":13,"spent_date":"2026-11-03","hours":1,"billable":true,"client":{"id":77},"project":{"id":2},"task":{"id":3},"user":{"id":4},"updated_at":at(Utc::now() - Duration::hours(1))}));
    let report = pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    let entries = counts(&report, MirrorEntity::TimeEntry);
    assert_eq!((entries.errored, entries.deferred), (1, 0));
    let error = report
        .errors
        .iter()
        .find(|error| error.location == "time_entry 13")
        .unwrap();
    assert!(error.reason.contains("client 77"), "{}", error.reason);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn deferred_records_are_listed_with_what_they_wait_for(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    harvest.lock().unwrap().put("time_entries", json!({"id":11,"spent_date":"2026-11-03","hours":1,"billable":true,"client":{"id":1},"project":{"id":9},"task":{"id":3},"user":{"id":4},"updated_at":at(Utc::now())}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(report.deferred.len(), 1);
    assert_eq!(report.deferred[0].location, "time_entry 11");
    assert!(report.deferred[0].reason.contains("project 9"));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_skewed_clock_keeps_every_mark_and_fails_the_pass(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let before = marks(&pool, &org).await;
    harvest.lock().unwrap().date = Some((Utc::now() + Duration::minutes(10)).to_rfc2822());
    let error = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("clock"), "{error}");
    assert_eq!(marks(&pool, &org).await, before);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn fewer_records_than_harvest_listed_hold_the_mark(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let mark = marks(&pool, &org).await["person"].clone();
    harvest.lock().unwrap().totals.insert("users".into(), 5);
    let report = pass(&pool, &org, &server, PassScope::Full).await.unwrap();
    assert_eq!(counts(&report, MirrorEntity::Person).errored, 1);
    assert!(
        report.errors[0]
            .reason
            .contains("received 1 of the 5 users"),
        "{:?}",
        report.errors
    );
    assert_eq!(marks(&pool, &org).await["person"], mark);

    // The status says which marks the last pass held, and how old they are.
    let job = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO horae_jobs (id, org_id, kind, payload, status, report)
         VALUES ($1, $2, 'harvest_mirror_pass', '{}', 'succeeded', $3)",
        job,
        org.id,
        serde_json::to_value(&report).unwrap(),
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE harvest_mirrors SET last_pass_job_id = $2 WHERE org_id = $1",
        org.id,
        job
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut read = crate::ops::begin_read(&pool, crate::ops::Caller::session(org.id, org.admin))
        .await
        .unwrap();
    let status = crate::ops::harvest_mirror::status(&mut read.tx, &read.actor)
        .await
        .unwrap();
    let person = status
        .watermarks
        .iter()
        .find(|mark| mark.entity == MirrorEntity::Person)
        .unwrap();
    assert!(person.held && person.age_secs.is_some());
    let client = status
        .watermarks
        .iter()
        .find(|mark| mark.entity == MirrorEntity::Client)
        .unwrap();
    assert!(!client.held);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_membership_holding_horae_only_data_stays_for_an_administrator(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    sqlx::query!(
        "INSERT INTO project_member_costs (id, org_id, project_id, user_id, cost_rate_cents)
         SELECT $1, $2, a.project_id, a.user_id, 5000 FROM assignments a
           JOIN projects p ON p.id = a.project_id WHERE p.org_id = $2",
        Uuid::now_v7(),
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    harvest.lock().unwrap().put("user_assignments", json!({"id":40,"project":{"id":2},"user":{"id":4},"is_active":false,"is_project_manager":false,"use_default_rates":true,"hourly_rate":null,"budget":10,"updated_at":at(Utc::now())}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(counts(&report, MirrorEntity::UserAssignment).unsupported, 1);
    let assigned = sqlx::query_scalar!(
        "SELECT count(*) FROM assignments a JOIN projects p ON p.id = a.project_id
          WHERE p.org_id = $1",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(assigned, Some(1));
    let difference = sqlx::query!(
        "SELECT harvest_value, horae_value FROM harvest_mirror_differences
          WHERE org_id = $1 AND kind = 'member'",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(difference.harvest_value, "false");
    assert!(
        difference.horae_value.contains("1 cost rates"),
        "{}",
        difference.horae_value
    );
}

/// A correction whose original comes a pass later: the first pass reports
/// it and holds the mark, and the next one reads it again and nets it.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_correction_before_its_original_nets_on_the_next_pass(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let entry = |id: i64, hours: f64, when: DateTime<Utc>| {
        json!({"id":id,"spent_date":"2026-11-03","hours":hours,"notes":"review","billable":true,
               "is_billed":false,"client":{"id":1},"project":{"id":2},"task":{"id":3},
               "user":{"id":4},"billable_rate":100,"updated_at":at(when)})
    };
    harvest
        .lock()
        .unwrap()
        .put("time_entries", entry(21, -1.0, Utc::now()));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(counts(&report, MirrorEntity::TimeEntry).errored, 1);

    harvest
        .lock()
        .unwrap()
        .put("time_entries", entry(20, 3.0, Utc::now()));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let minutes = sqlx::query_scalar!(
        "SELECT te.minutes FROM time_entries te
           JOIN harvest_import_map m ON m.horae_id = te.id AND m.org_id = te.org_id
          WHERE te.org_id = $1 AND m.harvest_entity_type = 'time_entry'
            AND m.harvest_import_id = 21",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(minutes, 120);
}
