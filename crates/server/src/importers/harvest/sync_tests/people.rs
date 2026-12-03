//! Harvest people are matched or created before their entries (spec 019).

use super::super::api_source::http::{
    ApiHttp,
    test_server::{Response, Server},
};
use super::*;
use crate::jobs;
use horae_core::importers::harvest::types::{PersonOutcome, ReportPerson};
use horae_core::permissions::catalog::BuiltInProfile;

/// Every person case the people phase distinguishes, each with one entry.
fn people_data() -> HarvestData {
    let mut data = valid_data();
    data.users = serde_json::from_value(json!([
        {"id":4,"email":"known@example.com"},
        {"id":5,"email":"new@example.com","first_name":"New","last_name":"Person","is_active":false},
        {"id":6,"email":" OLD@example.com "},
        {"id":7,"first_name":"No","last_name":"Mail"},
        {"id":8,"email":"dup@example.com"},
        {"id":9,"email":"DUP@example.com"}
    ]))
    .unwrap();
    data.time_entries = (4..=9)
        .map(|user| {
            serde_json::from_value(json!({
                "id":100 + user,"spent_date":"2026-01-01","hours":1,"project":{"id":2},
                "task":{"id":3},"user":{"id":user},"updated_at":day(3)
            }))
            .unwrap()
        })
        .collect();
    data
}

/// A deactivated account with rates and a sign-in binding: an import must
/// leave every field of it alone.
async fn add_old_account(pool: &PgPool, org: Uuid) -> serde_json::Value {
    sqlx::query!(
        "INSERT INTO users (id, org_id, email, name, active, cost_rate_cents,
                            billable_rate_cents, oidc_subject, oidc_issuer)
         VALUES ($1, $2, 'old@example.com', 'Old Hand', false, 4000, 9000,
                 'subject-1', 'https://issuer.example')",
        Uuid::now_v7(),
        org,
    )
    .execute(pool)
    .await
    .unwrap();
    accounts(pool, org).await
}

async fn accounts(pool: &PgPool, org: Uuid) -> serde_json::Value {
    sqlx::query_scalar!(
        r#"SELECT COALESCE(jsonb_agg(to_jsonb(u) ORDER BY u.email), '[]') AS "rows!"
           FROM users u WHERE org_id = $1"#,
        org,
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn person_links(pool: &PgPool, org: Uuid) -> Vec<i64> {
    sqlx::query_scalar!(
        "SELECT harvest_import_id FROM harvest_import_map
         WHERE org_id = $1 AND harvest_entity_type = 'person' ORDER BY harvest_import_id",
        org,
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// "User created" events queued for delivery, committed with their accounts.
pub(in crate::importers::harvest) async fn queued_user_events(pool: &PgPool, org: Uuid) -> i64 {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM horae_outbox
           WHERE org_id = $1 AND event_kind = 'user_created'
             AND payload->>'event' = 'user_created' AND payload->'user'->>'method' IS NULL"#,
        org,
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

fn kinds(report: &ImportReport) -> Vec<(String, PersonErrorKind)> {
    report
        .row_errors
        .iter()
        .map(|e| (e.source_location.clone(), e.person.as_ref().unwrap().kind))
        .collect()
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn people_are_matched_or_created_and_their_entries_import(pool: PgPool) {
    let org = setup(&pool).await;
    let before = add_old_account(&pool, org).await;
    let report = apply_api_data(
        &pool,
        org,
        "USD",
        ImportMode::Commit,
        &people_data(),
        day(4),
    )
    .await
    .unwrap();

    assert_eq!(
        (
            report.summary.people.created,
            report.summary.people.skipped,
            report.summary.people.errored
        ),
        (1, 2, 3)
    );
    assert_eq!(report.summary.time_entries.created, 3);
    assert_eq!(
        kinds(&report),
        vec![
            ("person 7".into(), PersonErrorKind::MissingEmail),
            ("person 8".into(), PersonErrorKind::DuplicateEmail),
            ("person 9".into(), PersonErrorKind::DuplicateEmail),
            ("time_entry 107".into(), PersonErrorKind::PersonNotImported),
            ("time_entry 108".into(), PersonErrorKind::PersonNotImported),
            ("time_entry 109".into(), PersonErrorKind::PersonNotImported),
        ]
    );
    assert_eq!(person_links(&pool, org).await, vec![4, 5, 6]);

    let created = sqlx::query!(
        r#"SELECT id, name, active, cost_rate_cents,
                  billable_rate_cents, oidc_subject, oidc_issuer
           FROM users WHERE org_id = $1 AND email = 'new@example.com'"#,
        org,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (created.name.as_str(), created.active),
        ("New Person", false)
    );
    assert_eq!(
        (created.cost_rate_cents, created.billable_rate_cents),
        (None, None)
    );
    assert_eq!((created.oidc_subject, created.oidc_issuer), (None, None));
    assert_eq!(
        crate::testing::built_in_profile(&pool, org, created.id).await,
        Some((BuiltInProfile::Member, false))
    );

    // Everyone who existed before the import is exactly as they were.
    let after = accounts(&pool, org).await;
    let existing = |rows: &serde_json::Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .filter(|row| row["email"] != "new@example.com")
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(existing(&after), existing(&before));

    let new_person = report
        .people
        .iter()
        .find(|p| p.harvest_id == Some(5))
        .unwrap();
    assert_eq!(
        new_person,
        &ReportPerson {
            harvest_id: Some(5),
            horae_id: created.id,
            email: Some("new@example.com".into()),
            name: "New Person".into(),
            outcome: PersonOutcome::Created,
            harvest_active: Some(false),
        }
    );
    assert_eq!(report.people.len(), 3);
    assert_eq!(queued_user_events(&pool, org).await, 1);
}

/// A person the import created is active or archived as Harvest has them, on
/// every import; an account it matched keeps its own state (FR-003).
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_created_person_follows_harvest_active_on_every_import(pool: PgPool) {
    let org = setup(&pool).await;
    // Archived in Horae, active in Harvest (person 6): stays archived.
    add_old_account(&pool, org).await;
    let mut data = people_data();
    data.users[1].is_active = true;
    let active = |email: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar!(
                "SELECT active FROM users WHERE org_id = $1 AND email = $2",
                org,
                email
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    for (harvest_active, day_number) in [(true, 4), (false, 5), (true, 6)] {
        data.users[1].is_active = harvest_active;
        apply_api_data(
            &pool,
            org,
            "USD",
            ImportMode::Commit,
            &data,
            day(day_number),
        )
        .await
        .unwrap();
        assert_eq!(active("new@example.com").await, harvest_active);
        assert!(!active("old@example.com").await);
    }
    // Following Harvest binds no sign-in and sets no rate.
    let created = sqlx::query!(
        "SELECT oidc_subject, billable_rate_cents FROM users
          WHERE org_id = $1 AND email = 'new@example.com'",
        org,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (created.oidc_subject, created.billable_rate_cents),
        (None, None)
    );
    // The account matched by email (person 4, the organization's own
    // account) stays active even when Harvest archives the person.
    data.users[0].is_active = false;
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(7))
        .await
        .unwrap();
    let admin = sqlx::query_scalar!("SELECT active FROM users WHERE id = $1", org)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(admin);
}

async fn active(pool: &PgPool, org: Uuid, email: &str) -> bool {
    sqlx::query_scalar!(
        "SELECT active FROM users WHERE org_id = $1 AND email = $2",
        org,
        email
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn set_active(pool: &PgPool, org: Uuid, email: &str, active: bool) {
    sqlx::query!(
        "UPDATE users SET active = $3 WHERE org_id = $1 AND email = $2",
        org,
        email,
        active
    )
    .execute(pool)
    .await
    .unwrap();
}

/// An archive or an activation done in Horae stays until Harvest changes the
/// person's value; then Harvest's new value applies.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_change_in_horae_stays_until_harvest_changes(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = people_data();
    let import = |data: HarvestData, run: u32| {
        let pool = pool.clone();
        async move {
            apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(run))
                .await
                .unwrap();
        }
    };
    data.users[1].is_active = true;
    import(data.clone(), 4).await;
    assert!(active(&pool, org, "new@example.com").await);
    // Archived in Horae while Harvest keeps them active: stays archived.
    set_active(&pool, org, "new@example.com", false).await;
    import(data.clone(), 5).await;
    assert!(!active(&pool, org, "new@example.com").await);
    // Harvest archives, then reactivates them: the reactivation applies.
    data.users[1].is_active = false;
    import(data.clone(), 6).await;
    data.users[1].is_active = true;
    import(data.clone(), 7).await;
    assert!(active(&pool, org, "new@example.com").await);
    // The other way: archived in Harvest, activated in Horae, stays active.
    data.users[1].is_active = false;
    import(data.clone(), 8).await;
    assert!(!active(&pool, org, "new@example.com").await);
    set_active(&pool, org, "new@example.com", true).await;
    import(data.clone(), 9).await;
    assert!(active(&pool, org, "new@example.com").await);
}

async fn timezone(pool: &PgPool, org: Uuid, email: &str) -> Option<String> {
    sqlx::query_scalar!(
        "SELECT timezone FROM users WHERE org_id = $1 AND email = $2",
        org,
        email
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A created person takes Harvest's zone, as an IANA name, and follows it
/// only when Harvest changes it; a matched account keeps its own.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_created_person_follows_harvest_timezone_changes(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = people_data();
    let import = |data: HarvestData, run: u32| {
        let pool = pool.clone();
        async move {
            apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(run))
                .await
                .unwrap()
        }
    };
    data.users[0].timezone = Some("Berlin".into());
    data.users[1].timezone = Some("Mountain Time (US & Canada)".into());
    import(data.clone(), 4).await;
    assert_eq!(timezone(&pool, org, "known@example.com").await, None);
    assert_eq!(
        timezone(&pool, org, "new@example.com").await.as_deref(),
        Some("America/Denver")
    );
    // Set in Horae: stays while Harvest's does not change.
    sqlx::query!(
        "UPDATE users SET timezone = 'Europe/Madrid' WHERE org_id = $1 AND email = $2",
        org,
        "new@example.com"
    )
    .execute(&pool)
    .await
    .unwrap();
    import(data.clone(), 5).await;
    assert_eq!(
        timezone(&pool, org, "new@example.com").await.as_deref(),
        Some("Europe/Madrid")
    );
    // Changed in Harvest: lands.
    data.users[1].timezone = Some("London".into());
    import(data.clone(), 6).await;
    assert_eq!(
        timezone(&pool, org, "new@example.com").await.as_deref(),
        Some("Europe/London")
    );
    // A name Horae has no zone for is reported and changes nothing.
    data.users[1].timezone = Some("Atlantis".into());
    let report = import(data.clone(), 7).await;
    assert!(
        report
            .row_errors
            .iter()
            .any(|error| error.source_location.ends_with("timezone")),
        "{:?}",
        report.row_errors
    );
    assert_eq!(
        timezone(&pool, org, "new@example.com").await.as_deref(),
        Some("Europe/London")
    );
}

async fn rates(pool: &PgPool, org: Uuid, email: &str) -> (Option<i64>, Option<i64>) {
    let row = sqlx::query!(
        "SELECT billable_rate_cents, cost_rate_cents FROM users WHERE org_id = $1 AND email = $2",
        org,
        email
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (row.billable_rate_cents, row.cost_rate_cents)
}

/// A created person takes Harvest's default and cost rates and follows
/// them only when Harvest changes them (harvest-parity D-024); the matched
/// account keeps its own (spec 019 FR-003).
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_created_person_follows_harvest_rate_changes(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = people_data();
    let import = |data: HarvestData, run: u32| {
        let pool = pool.clone();
        async move {
            apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(run))
                .await
                .unwrap()
        }
    };
    data.users[0].default_hourly_rate = Some("90".parse().unwrap());
    data.users[1].default_hourly_rate = Some("57".parse().unwrap());
    data.users[1].cost_rate = Some("31.5".parse().unwrap());
    import(data.clone(), 4).await;
    assert_eq!(rates(&pool, org, "known@example.com").await, (None, None));
    assert_eq!(
        rates(&pool, org, "new@example.com").await,
        (Some(5_700), Some(3_150))
    );
    // Set in Horae: stays while Harvest's does not change.
    sqlx::query!(
        "UPDATE users SET billable_rate_cents = 6_000 WHERE org_id = $1 AND email = $2",
        org,
        "new@example.com"
    )
    .execute(&pool)
    .await
    .unwrap();
    import(data.clone(), 5).await;
    assert_eq!(
        rates(&pool, org, "new@example.com").await,
        (Some(6_000), Some(3_150))
    );
    // Changed in Harvest: lands, including a rate Harvest removes.
    data.users[1].default_hourly_rate = Some("65".parse().unwrap());
    data.users[1].cost_rate = None;
    import(data.clone(), 6).await;
    assert_eq!(
        rates(&pool, org, "new@example.com").await,
        (Some(6_500), None)
    );
    // A rate Horae cannot keep exactly is reported and changes nothing.
    data.users[1].default_hourly_rate = Some("65.555".parse().unwrap());
    let report = import(data.clone(), 7).await;
    assert!(
        report
            .row_errors
            .iter()
            .any(|error| error.source_location == "person 5 default_hourly_rate"),
        "{:?}",
        report.row_errors
    );
    assert_eq!(
        rates(&pool, org, "new@example.com").await,
        (Some(6_500), None)
    );
}

/// The import makes a created person a manager of a created project when
/// Harvest does, with the managed grants, and a later import that finds the
/// flag gone, the assignment inactive or deleted takes both back.
/// The matched account is never made one.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_import_follows_harvest_project_managers(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = people_data();
    data.users[1].is_active = true;
    data.user_assignments = serde_json::from_value(json!([
        {"id":60,"project":{"id":2},"user":{"id":5},"is_project_manager":true},
        {"id":61,"project":{"id":2},"user":{"id":4},"is_project_manager":true}
    ]))
    .unwrap();
    let managers = || async {
        sqlx::query!(
            r#"SELECT u.email,
                      'project_write_managed' = ANY(s.grants) AS "write!"
                 FROM project_management_assignments d
                 JOIN users u ON u.id = d.manager_id
                 JOIN person_permission_states s ON s.user_id = u.id
                WHERE d.org_id = $1 ORDER BY u.email"#,
            org
        )
        .fetch_all(&pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.email, row.write))
        .collect::<Vec<_>>()
    };
    let write_grant = || async {
        sqlx::query_scalar!(
            r#"SELECT 'project_write_managed' = ANY(s.grants) AS "write!"
                 FROM person_permission_states s JOIN users u ON u.id = s.user_id
                WHERE s.org_id = $1 AND u.email = 'new@example.com'"#,
            org
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    assert_eq!(managers().await, [("new@example.com".to_owned(), true)]);

    data.user_assignments[0].is_active = false;
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(5))
        .await
        .unwrap();
    assert!(managers().await.is_empty());
    assert!(!write_grant().await);

    // A preview records and applies nothing.
    data.user_assignments[0].is_active = true;
    apply_api_data(&pool, org, "USD", ImportMode::DryRun, &data, day(6))
        .await
        .unwrap();
    assert!(managers().await.is_empty());
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(6))
        .await
        .unwrap();
    assert_eq!(managers().await, [("new@example.com".to_owned(), true)]);

    // Harvest deleted the assignment: the import reads them all, so it ends.
    data.user_assignments.remove(0);
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(7))
        .await
        .unwrap();
    assert!(managers().await.is_empty());
    assert!(!write_grant().await);
}

/// A created person who became the organization's last active administrator
/// is not archived by Harvest; a matched member is not archived either.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn harvest_never_archives_the_last_administrator_or_a_matched_member(pool: PgPool) {
    let org = setup(&pool).await;
    sqlx::query!(
        "INSERT INTO users (id, org_id, email, name) VALUES ($1, $2, 'member@example.com', 'Member')",
        Uuid::now_v7(),
        org,
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut data = people_data();
    data.users[1].is_active = true;
    data.users.extend(
        serde_json::from_value::<Vec<_>>(json!([
            {"id":10,"email":"member@example.com","is_active":false}
        ]))
        .unwrap(),
    );
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    assert!(active(&pool, org, "member@example.com").await);
    let created = sqlx::query_scalar!(
        "SELECT id FROM users WHERE org_id = $1 AND email = 'new@example.com'",
        org
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    crate::ops::testing::assign_profile(&pool, org, created, BuiltInProfile::Administrator).await;
    // The organization's own administrator leaves; the created one is the last.
    set_active(&pool, org, "known@example.com", false).await;
    data.users[1].is_active = false;
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(5))
        .await
        .unwrap();
    assert!(active(&pool, org, "new@example.com").await);
    // The refused archive was not taken as seen: once another administrator
    // is back, the next import applies it with Harvest unchanged.
    set_active(&pool, org, "known@example.com", true).await;
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(6))
        .await
        .unwrap();
    assert!(!active(&pool, org, "new@example.com").await);
}

/// A created person who requested the running import is not archived by it;
/// the archive applies on a later run, once their import has finished.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn harvest_never_archives_the_person_running_the_import(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = people_data();
    data.users[1].is_active = true;
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    let created = sqlx::query_scalar!(
        "SELECT id FROM users WHERE org_id = $1 AND email = 'new@example.com'",
        org
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let job = Uuid::now_v7();
    let set_job = |kind: &'static str, status: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query!(
                "INSERT INTO horae_jobs (id, org_id, kind, payload, status, original_requester_id)
                 VALUES ($1, $2, $3, '{}', $4, $5)
                 ON CONFLICT (id) DO UPDATE SET kind = $3, status = $4",
                job,
                org,
                kind,
                status,
                created,
            )
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    data.users[1].is_active = false;
    set_job("harvest_api_import", "running").await;
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(5))
        .await
        .unwrap();
    assert!(active(&pool, org, "new@example.com").await);
    // A running job of another kind does not protect them.
    set_job("export", "running").await;
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(6))
        .await
        .unwrap();
    assert!(!active(&pool, org, "new@example.com").await);
}

/// A connection that is not a Harvest administrator still imports, and the
/// report says its assignments, and so rates, may be incomplete.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_manager_connection_imports_and_says_it_may_be_incomplete(pool: PgPool) {
    let org = setup(&pool).await;
    let server = Server::start_as(&["manager", "project_creator"], |url| {
        super::checkpoints::fixture_page(url, super::checkpoints::FirstEntry::Valid)
    });
    let report = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &super::checkpoints::config(),
        ImportMode::Commit,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        None,
    )
    .await
    .unwrap();
    assert!(report.limited_access);
    assert!(report.summary.time_entries.created > 0);
    let admin = Server::start(|url| {
        super::checkpoints::fixture_page(url, super::checkpoints::FirstEntry::Valid)
    });
    let report = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &super::checkpoints::config(),
        ImportMode::Commit,
        SyncScope::Full,
        ApiHttp::local(admin.base.clone()),
        None,
    )
    .await
    .unwrap();
    assert!(!report.limited_access);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_second_commit_creates_nobody_and_follows_the_harvest_identity(pool: PgPool) {
    let org = setup(&pool).await;
    add_old_account(&pool, org).await;
    let data = people_data();
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    // An administrator changes the created person's email; the link holds.
    sqlx::query!(
        "UPDATE users SET email = 'renamed@example.com' WHERE org_id = $1 AND email = 'new@example.com'",
        org,
    )
    .execute(&pool)
    .await
    .unwrap();
    let before = accounts(&pool, org).await;
    let again = apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    assert_eq!(
        (again.summary.people.created, again.summary.people.skipped),
        (0, 3)
    );
    assert_eq!(
        (
            again.summary.time_entries.created,
            again.summary.time_entries.skipped
        ),
        (0, 3)
    );
    assert!(
        again
            .people
            .iter()
            .all(|p| p.outcome == PersonOutcome::Matched)
    );
    assert_eq!(accounts(&pool, org).await, before);
    assert_eq!(
        queued_user_events(&pool, org).await,
        1,
        "only the first run creates"
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_preview_reports_people_and_writes_none(pool: PgPool) {
    let org = setup(&pool).await;
    let before = add_old_account(&pool, org).await;
    let preview = apply_api_data(
        &pool,
        org,
        "USD",
        ImportMode::DryRun,
        &people_data(),
        day(4),
    )
    .await
    .unwrap();
    assert_eq!(accounts(&pool, org).await, before);
    assert!(person_links(&pool, org).await.is_empty());
    assert_eq!(queued_user_events(&pool, org).await, 0);
    let commit = apply_api_data(
        &pool,
        org,
        "USD",
        ImportMode::Commit,
        &people_data(),
        day(4),
    )
    .await
    .unwrap();
    assert_eq!(preview.summary, commit.summary);
    assert_eq!(preview.row_errors, commit.row_errors);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_email_shared_by_two_accounts_is_never_guessed(pool: PgPool) {
    let org = setup(&pool).await;
    add_user(&pool, org, "same@example.com").await;
    add_user(&pool, org, "SAME@example.com").await;
    let mut data = valid_data();
    data.users = serde_json::from_value(json!([{"id":4,"email":"Same@example.com"}])).unwrap();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    assert_eq!(
        kinds(&report),
        vec![
            ("person 4".into(), PersonErrorKind::AmbiguousPerson),
            ("time_entry 10".into(), PersonErrorKind::PersonNotImported),
        ]
    );
    assert!(person_links(&pool, org).await.is_empty());
    assert_eq!(report.summary.time_entries.created, 0);
}

/// The created person's entries arrive on two pages, so a durable preview must
/// bring the rolled-back account back for the second page.
fn paged_people(url: &openidconnect::url::Url) -> Response {
    let collection = url.path().rsplit('/').next().unwrap();
    let second = url.query_pairs().any(|(k, v)| k == "cursor" && v == "two");
    let items = match collection {
        "clients" => json!([{"id":1,"name":"Client"}]),
        "projects" => json!([{"id":2,"name":"Project","client":{"id":1}}]),
        "tasks" => json!([{"id":3,"name":"Task"}]),
        "users" => {
            json!([{"id":5,"email":"new@example.com","first_name":"New","last_name":"Person"}])
        }
        "task_assignments" | "user_assignments" | "invoices" => json!([]),
        "time_entries" => json!([{
            "id":if second {11} else {10}, "spent_date":"2026-01-01", "hours":1,
            "project":{"id":2}, "task":{"id":3}, "user":{"id":5}, "updated_at":day(3)
        }]),
        _ => panic!("unexpected collection"),
    };
    let next = (collection == "time_entries" && !second).then(|| {
        let mut next = url.clone();
        next.query_pairs_mut().clear().append_pair("cursor", "two");
        next.to_string()
    });
    Response::json(json!({collection:items,"links":{"next":next}}))
}

async fn durable_people_run(pool: &PgPool, org: Uuid, mode: ImportMode) -> ImportReport {
    durable_people_job(pool, org, mode, paged_people)
        .await
        .unwrap()
}

async fn durable_people_job(
    pool: &PgPool,
    org: Uuid,
    mode: ImportMode,
    pages: fn(&openidconnect::url::Url) -> Response,
) -> Result<ImportReport, ApiImportError> {
    jobs::enqueue(
        pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode,
            sync: SyncScope::Full,
        },
        &format!("people-{mode}"),
        Default::default(),
    )
    .await
    .unwrap();
    let server = Server::start(pages);
    let (lease, _stop) = jobs::claim_lease_for_test(pool).await;
    let cfg = HarvestConfig::for_tests(KEY);
    run_api_import_with_http(
        pool,
        org,
        "USD",
        &cfg,
        mode,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        Some(&lease),
    )
    .await
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_durable_preview_keeps_simulated_people_across_pages(pool: PgPool) {
    let org = setup(&pool).await;
    let before = accounts(&pool, org).await;
    let preview = durable_people_run(&pool, org, ImportMode::DryRun).await;
    assert_eq!(preview.error_count(), 0, "{:?}", preview.row_errors);
    assert_eq!(preview.summary.people.created, 1);
    assert_eq!(preview.summary.time_entries.created, 2);
    assert_eq!(accounts(&pool, org).await, before);
    assert!(person_links(&pool, org).await.is_empty());

    let commit = durable_people_run(&pool, org, ImportMode::Commit).await;
    assert_eq!(preview.summary, commit.summary);
    assert_eq!(person_links(&pool, org).await, vec![5]);
    assert_eq!(queued_user_events(&pool, org).await, 1);
}

/// Harvest fails while serving entries, after the people batch has committed.
fn failing_entries(url: &openidconnect::url::Url) -> Response {
    if url.path().ends_with("/time_entries") {
        return Response {
            status: 500,
            headers: vec![],
            body: vec![],
        };
    }
    paged_people(url)
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_created_person_is_announced_even_when_the_job_fails_later(pool: PgPool) {
    let org = setup(&pool).await;
    let error = durable_people_job(&pool, org, ImportMode::Commit, failing_entries)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("HTTP 500"), "{error}");
    assert_eq!(person_links(&pool, org).await, vec![5]);
    assert_eq!(queued_user_events(&pool, org).await, 1);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_email_match_never_takes_over_another_harvest_persons_account(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = valid_data();
    data.users = serde_json::from_value(json!([{"id":1,"email":"a@example.com"}])).unwrap();
    data.time_entries[0].user.id = 1;
    apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    // In Harvest, person 1 moved to a new email and person 3 took the old one.
    data.users = serde_json::from_value(json!([
        {"id":1,"email":"a2@example.com"},
        {"id":3,"email":"a@example.com"}
    ]))
    .unwrap();
    let mut entry = data.time_entries[0].clone();
    entry.id = 30;
    entry.user.id = 3;
    data.time_entries.push(entry);
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    assert_eq!(
        kinds(&report),
        vec![
            ("person 3".into(), PersonErrorKind::AmbiguousPerson),
            ("time_entry 30".into(), PersonErrorKind::PersonNotImported),
        ]
    );
    assert!(report.row_errors[0].reason.contains("Harvest person 1"));
    assert_eq!(person_links(&pool, org).await, vec![1]);
    assert_eq!(report.summary.time_entries.skipped, 1);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_email_used_outside_the_workspace_is_reported_not_created(pool: PgPool) {
    let org = setup(&pool).await;
    let elsewhere = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO organizations (id, name) VALUES ($1, 'Elsewhere')",
        elsewhere
    )
    .execute(&pool)
    .await
    .unwrap();
    add_user(&pool, elsewhere, "Taken@Example.com").await;
    let mut data = valid_data();
    data.users = serde_json::from_value(json!([{"id":4,"email":"taken@example.com"}])).unwrap();
    let report = apply_api_data(&pool, org, "USD", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    assert_eq!(
        kinds(&report),
        vec![
            ("person 4".into(), PersonErrorKind::EmailInUse),
            ("time_entry 10".into(), PersonErrorKind::PersonNotImported),
        ]
    );
    assert!(person_links(&pool, org).await.is_empty());
    assert_eq!(queued_user_events(&pool, org).await, 0);
}

/// Sign-in creates `Late@Example.com` while the import waits on that email's
/// lock. Even on a REPEATABLE READ connection the import's recheck must see
/// it, or it would add `late@example.com` beside it.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_account_created_while_the_import_waits_is_never_duplicated(pool: PgPool) {
    let org = setup(&pool).await;
    let elsewhere = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO organizations (id, name) VALUES ($1, 'Elsewhere')",
        elsewhere
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut signup = pool.begin().await.unwrap();
    let blocker = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *signup)
        .await
        .unwrap();
    crate::db::lock_new_user_email(&mut signup, "Late@Example.com")
        .await
        .unwrap();
    sqlx::query!(
        "INSERT INTO users (id, org_id, email, name) VALUES ($1, $2, 'Late@Example.com', 'Late')",
        Uuid::now_v7(),
        elsewhere,
    )
    .execute(&mut *signup)
    .await
    .unwrap();
    let mut data = valid_data();
    data.users = serde_json::from_value(json!([{"id":4,"email":"late@example.com"}])).unwrap();
    let rr = crate::testing::repeatable_read_pool(&pool).await;
    let import = tokio::spawn(async move {
        apply_api_data(&rr, org, "USD", ImportMode::Commit, &data, day(4)).await
    });
    crate::testing::wait_for_blocked(&pool, blocker).await;
    signup.commit().await.unwrap();
    let report = tokio::time::timeout(std::time::Duration::from_secs(10), import)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        kinds(&report),
        vec![
            ("person 4".into(), PersonErrorKind::EmailInUse),
            ("time_entry 10".into(), PersonErrorKind::PersonNotImported),
        ]
    );
    let accounts = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM users WHERE lower(email) = 'late@example.com'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(accounts, 1);
}
