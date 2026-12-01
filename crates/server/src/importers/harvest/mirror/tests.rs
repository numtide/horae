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
    Server::start(move |url| {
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
        Response::json(json!({ collection: records, "links": {"next": null} }))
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
        // Far from expiry: a token within a day of it is refreshed, which
        // would call Harvest's real OAuth endpoint.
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
    crate::config::HarvestConfig {
        client_id: "id".into(),
        client_secret: "secret".into(),
        redirect_url: "http://127.0.0.1/auth/harvest/callback".into(),
        encryption_key_hex: KEY.into(),
    }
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
    assert_eq!(marks(&pool, &org).await["time_entry"], mark);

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
async fn a_step_with_record_errors_keeps_its_watermark(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let mark = marks(&pool, &org).await["person"].clone();
    harvest.lock().unwrap().put("users", json!({"id":5,"first_name":"No","last_name":"Email","is_active":true,"updated_at":at(Utc::now())}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(counts(&report, MirrorEntity::Person).errored, 1);
    assert_eq!(report.errors[0].location, "person 5");
    assert_eq!(marks(&pool, &org).await["person"], mark);
    assert_ne!(marks(&pool, &org).await["client"], Value::Null);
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

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn account_changes_are_recorded_not_applied(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    // The import created Dana inactive; Harvest has her active.
    let differences = sqlx::query_scalar!(
        "SELECT kind FROM harvest_mirror_differences WHERE org_id = $1 ORDER BY kind",
        org.id
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(differences, ["active"]);
    harvest.lock().unwrap().put("users", json!({"id":4,"email":"dana@new.example","first_name":"Dana","last_name":"Dev","is_active":false,"updated_at":at(Utc::now())}));
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    let person = sqlx::query!(
        "SELECT email, active FROM users WHERE org_id = $1 AND email LIKE 'dana@%'",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (person.email.as_str(), person.active),
        ("dana@example.com", false)
    );
    let differences = sqlx::query_scalar!(
        "SELECT kind FROM harvest_mirror_differences WHERE org_id = $1 ORDER BY kind",
        org.id
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(differences, ["email"]);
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
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_project_rate_reaches_every_task_of_a_project_billed_by_project(pool: PgPool) {
    let (org, harvest, server) = mirrored(&pool).await;
    let now = at(Utc::now());
    harvest.lock().unwrap().put("projects", json!({"id":2,"name":"Website","client":{"id":1},"is_active":true,"bill_by":"Project","hourly_rate":150,"updated_at":now}));
    let report = pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(counts(&report, MirrorEntity::Project).updated, 1);
    let rate = || async {
        sqlx::query_scalar!(
            "SELECT pt.rate_cents FROM project_tasks pt JOIN projects p ON p.id = pt.project_id
              WHERE p.org_id = $1",
            org.id
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(rate().await, Some(15000));
    // A task assignment of that project keeps the project's rate, not its own.
    harvest.lock().unwrap().put("task_assignments", json!({"id":30,"project":{"id":2},"task":{"id":3},"is_active":true,"billable":true,"hourly_rate":100,"updated_at":at(Utc::now())}));
    pass(&pool, &org, &server, PassScope::Incremental)
        .await
        .unwrap();
    assert_eq!(rate().await, Some(15000));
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
