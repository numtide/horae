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
    Server::start_as(roles, move |url| {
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
        let total = harvest.totals.get(&collection).copied();
        let mut page = json!({ collection: records, "links": {"next": null} });
        if let Some(total) = total {
            page["total_entries"] = total.into();
        }
        let mut response = Response::json(page);
        response
            .headers
            .extend(harvest.date.clone().map(|date| ("Date", date)));
        response
    })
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
    // The manager flag; the person's own rate is the assignment's.
    let assignments = counts(&report, MirrorEntity::UserAssignment);
    assert_eq!(
        (
            assignments.unsupported,
            assignments.updated,
            assignments.errored
        ),
        (1, 1, 0)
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
    // The manager flag is recorded, never applied.
    let designated = sqlx::query_scalar!(
        "SELECT count(*) FROM project_management_assignments WHERE org_id = $1",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(designated, Some(0));
    let difference = sqlx::query!(
        "SELECT kind, harvest_value, horae_value FROM harvest_mirror_differences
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
    assert!(matches!(result, Err(ApiImportError::Forbidden)), "{result:?}");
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
    // The account has no rate.
    let account = sqlx::query_scalar!(
        "SELECT billable_rate_cents FROM users WHERE org_id = $1 AND email = 'dana@example.com'",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(account, None);

    harvest.lock().unwrap().put("users", json!({"id":4,"email":"dana@example.com","first_name":"Dana","last_name":"Dev","is_active":true,"default_hourly_rate":80,"updated_at":at(Utc::now())}));
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(member_rate().await, Some(8_000));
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
