//! Each project prices time the way Harvest bills it: by project, task or
//! person, or with no billable rate.

use std::collections::HashMap;

use super::*;
use crate::ops::{Caller, begin_read};

/// Harvest projects 20–23 bill by Project, Tasks, People and none. Every
/// entry's own rate is 40, the task's rate on project 21 is 45, the project
/// rates 100, people's default rates 50 and 60, and one assignment 80, so a
/// wrong precedence shows in the amounts. Inactive assignment 32 is on a
/// project billed by project, so it adds nobody.
fn billing_data() -> HarvestData {
    let entry = |id: i64, project: i64, user: i64| {
        json!({"id":id,"spent_date":"2026-01-01","hours":1,"billable":true,"billable_rate":40,
               "project":{"id":project},"task":{"id":3},"user":{"id":user},"updated_at":day(3)})
    };
    let unbilled = |id: i64, project: i64, user: i64| {
        json!({"id":id,"spent_date":"2026-01-01","hours":1,"billable":false,
               "project":{"id":project},"task":{"id":3},"user":{"id":user},"updated_at":day(3)})
    };
    HarvestData {
        clients: serde_json::from_value(json!([
            {"id":1,"name":"Client","currency":"EUR"},
            {"id":6,"name":"Yen Client","currency":"JPY"}
        ]))
        .unwrap(),
        projects: serde_json::from_value(json!([
            {"id":20,"name":"By project","client":{"id":1},"bill_by":"Project","hourly_rate":100},
            {"id":21,"name":"By task","client":{"id":1},"bill_by":"Tasks","hourly_rate":100},
            {"id":22,"name":"By person","client":{"id":1},"bill_by":"People","hourly_rate":100},
            {"id":23,"name":"No rate","client":{"id":1},"bill_by":"none","hourly_rate":100},
            {"id":24,"name":"Internal","client":{"id":1},"bill_by":"none","is_billable":false},
            {"id":25,"name":"Yen","client":{"id":6},"bill_by":"Project","hourly_rate":12000}
        ]))
        .unwrap(),
        tasks: serde_json::from_value(json!([{"id":3,"name":"Task","default_hourly_rate":40}]))
            .unwrap(),
        task_assignments: serde_json::from_value(json!([
            {"id":50,"project":{"id":21},"task":{"id":3},"billable":true,"hourly_rate":45}
        ]))
        .unwrap(),
        users: serde_json::from_value(json!([
            {"id":4,"email":"known@example.com","default_hourly_rate":50,"cost_rate":30},
            {"id":5,"email":"second@example.com","default_hourly_rate":60}
        ]))
        .unwrap(),
        user_assignments: serde_json::from_value(json!([
            {"id":30,"project":{"id":22},"user":{"id":4},"use_default_rates":false,"hourly_rate":80},
            {"id":31,"project":{"id":22},"user":{"id":5},"use_default_rates":true,"hourly_rate":77},
            {"id":32,"project":{"id":20},"user":{"id":5},"is_active":false}
        ]))
        .unwrap(),
        time_entries: serde_json::from_value(json!([
            entry(40, 20, 4),
            entry(41, 20, 5),
            // The task's first entry is not billable; the task stays billable.
            unbilled(48, 21, 5),
            entry(42, 21, 4),
            entry(43, 22, 4),
            entry(44, 22, 5),
            entry(45, 23, 4),
            unbilled(46, 24, 4),
            entry(47, 25, 4)
        ]))
        .unwrap(),
        ..HarvestData::default()
    }
}

async fn project_id(pool: &PgPool, org: Uuid, harvest_id: i64) -> Uuid {
    provenance::lookup(pool, org, EntityType::Project, harvest_id)
        .await
        .unwrap()
        .unwrap()
}

/// Each Harvest project's spent amount as the project overview shows it, to
/// an administrator.
async fn spent(pool: &PgPool, org: Uuid) -> HashMap<i64, (i64, Option<i64>)> {
    let mut read = begin_read(pool, Caller::session(org, org)).await.unwrap();
    let spend = crate::ops::projects::spend(&mut read.tx, &read.actor, None).await;
    let spend = read.finish(spend).await.unwrap();
    let mut by_harvest = HashMap::new();
    for harvest_id in 20..=25 {
        let Some(id) = provenance::lookup(pool, org, EntityType::Project, harvest_id)
            .await
            .unwrap()
        else {
            continue;
        };
        if let Some(row) = spend.iter().find(|row| row.project_id == id) {
            by_harvest.insert(harvest_id, (row.spent_minutes, row.spent_cents));
        }
    }
    by_harvest
}

/// What the report by project shows for each Harvest project.
async fn reported(pool: &PgPool, org: Uuid) -> HashMap<i64, Option<i64>> {
    let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    let mut read = begin_read(pool, Caller::session(org, org)).await.unwrap();
    let report = crate::ops::reports::time(
        &mut read.tx,
        &read.actor,
        (date, date),
        "project",
        Default::default(),
    )
    .await;
    let report = read.finish(report).await.unwrap();
    let mut by_harvest = HashMap::new();
    for harvest_id in 20..=25 {
        let id = project_id(pool, org, harvest_id).await;
        let row = report.iter().find(|row| row.group_id == id).unwrap();
        by_harvest.insert(harvest_id, row.billable_cents);
    }
    by_harvest
}

/// The project's rate mode (none without settings), rate and currency.
async fn settings(
    pool: &PgPool,
    org: Uuid,
    harvest_id: i64,
) -> (Option<String>, Option<i64>, String) {
    let project = project_id(pool, org, harvest_id).await;
    let row = sqlx::query!(
        r#"SELECT ps.rate_mode AS "rate_mode?", p.rate_cents, p.currency FROM projects p
           LEFT JOIN project_settings ps ON ps.project_id = p.id WHERE p.id = $1"#,
        project,
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (row.rate_mode, row.rate_cents, row.currency)
}

fn configured(
    mode: &str,
    rate: Option<i64>,
    currency: &str,
) -> (Option<String>, Option<i64>, String) {
    (Some(mode.to_owned()), rate, currency.to_owned())
}

/// Whether the project's task 3 is billable, and its rate.
async fn task_link(pool: &PgPool, org: Uuid, harvest_id: i64) -> (bool, Option<i64>) {
    let project = project_id(pool, org, harvest_id).await;
    let row = sqlx::query!(
        "SELECT billable, rate_cents FROM project_tasks WHERE project_id = $1",
        project,
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (row.billable, row.rate_cents)
}

async fn members(pool: &PgPool, org: Uuid, harvest_id: i64) -> Vec<(String, Option<i64>)> {
    let project = project_id(pool, org, harvest_id).await;
    sqlx::query!(
        "SELECT u.email, a.rate_cents FROM assignments a JOIN users u ON u.id = a.user_id
         WHERE a.project_id = $1 ORDER BY u.email",
        project,
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.email, row.rate_cents))
    .collect()
}

fn errors(report: &ImportReport) -> Vec<(&str, &str)> {
    let mut errors = report
        .row_errors
        .iter()
        .map(|error| (error.source_location.as_str(), error.reason.as_str()))
        .collect::<Vec<_>>();
    errors.sort();
    errors
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn each_project_prices_by_its_harvest_billing_method(pool: PgPool) {
    let org = setup(&pool).await;
    let report = apply_api_data(
        &pool,
        org,
        "EUR",
        ImportMode::Commit,
        &billing_data(),
        day(4),
    )
    .await
    .unwrap();
    assert!(report.row_errors.is_empty(), "{:?}", report.row_errors);

    // No rate is a zero project rate, which the project editor accepts.
    for (harvest_id, expected) in [
        (20, configured("project", Some(10_000), "EUR")),
        (21, configured("task", None, "EUR")),
        (22, configured("person", None, "EUR")),
        (23, configured("project", Some(0), "EUR")),
        (24, configured("project", Some(0), "EUR")),
        (25, configured("project", Some(1_200_000), "JPY")),
    ] {
        assert_eq!(
            settings(&pool, org, harvest_id).await,
            expected,
            "project {harvest_id}"
        );
    }
    // The task assignment, not the task's first (non-billable) entry, prices it.
    assert_eq!(task_link(&pool, org, 21).await, (true, Some(4_500)));
    // By project: 100 for both people, not the task's 40. By task: the
    // assignment's 45. By person: the assignment's 80 for one, the default 60
    // for the other (not the assignment's ignored 77). No rate and
    // non-billable: nothing. Yen: 12,000 an hour.
    let expected = HashMap::from([
        (20, (120, Some(20_000))),
        (21, (120, Some(4_500))),
        (22, (120, Some(14_000))),
        (23, (60, Some(0))),
        (24, (60, Some(0))),
        (25, (60, Some(1_200_000))),
    ]);
    assert_eq!(spent(&pool, org).await, expected);
    let reported = reported(&pool, org).await;
    for (harvest_id, (_, amount)) in &expected {
        assert_eq!(reported[harvest_id], *amount, "project {harvest_id}");
    }

    let people = sqlx::query!(
        "SELECT email, billable_rate_cents, cost_rate_cents FROM users
         WHERE org_id = $1 ORDER BY email",
        org,
    )
    .fetch_all(&pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.email, row.billable_rate_cents, row.cost_rate_cents))
    .collect::<Vec<_>>();
    // A created person takes Harvest's rates (harvest-parity D-024); the
    // matched account keeps its own (spec 019 FR-003). The assignment that
    // uses the default rate carries it too.
    assert_eq!(
        people,
        [
            ("known@example.com".to_owned(), None, None),
            ("second@example.com".to_owned(), Some(6_000), None),
        ]
    );
    assert_eq!(
        members(&pool, org, 22).await,
        [
            ("known@example.com".to_owned(), Some(8_000)),
            ("second@example.com".to_owned(), Some(6_000)),
        ]
    );
    // An inactive assignment adds nobody.
    assert!(members(&pool, org, 20).await.is_empty());

    // The new settings keep what a project without them shows.
    let project = project_id(&pool, org, 20).await;
    let row = sqlx::query!(
        "SELECT report_visibility, include_nonbillable, budget_scope, alert_enabled,
                terms_days, creator_id FROM project_settings WHERE project_id = $1",
        project,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (
            row.report_visibility.as_str(),
            row.include_nonbillable,
            row.budget_scope.as_str(),
            row.alert_enabled,
            row.terms_days,
            row.creator_id,
        ),
        ("project_members", true, "project", false, 30, org)
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_reimport_follows_harvest_billing_changes(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = billing_data();
    apply_api_data(&pool, org, "EUR", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    // Settings Horae owns stay as an administrator left them.
    let by_task = project_id(&pool, org, 21).await;
    sqlx::query!(
        "UPDATE project_settings SET report_visibility = 'managers' WHERE project_id = $1",
        by_task
    )
    .execute(&pool)
    .await
    .unwrap();

    data.clients[1].currency = Some("USD".into());
    data.projects[0].bill_by = Some("Tasks".into());
    data.projects[1].bill_by = Some("Project".into());
    data.projects[1].hourly_rate = Some("120.5".parse().unwrap());
    data.task_assignments.extend(
        serde_json::from_value::<Vec<_>>(json!([
            {"id":51,"project":{"id":20},"task":{"id":3},"billable":true,"hourly_rate":70}
        ]))
        .unwrap(),
    );
    data.users[1].default_hourly_rate = Some("65".parse().unwrap());
    data.user_assignments[0].hourly_rate = Some("90".parse().unwrap());
    let report = apply_api_data(&pool, org, "EUR", ImportMode::Commit, &data, day(5))
        .await
        .unwrap();
    assert!(report.row_errors.is_empty(), "{:?}", report.row_errors);

    assert_eq!(
        settings(&pool, org, 20).await,
        configured("task", Some(10_000), "EUR")
    );
    assert_eq!(
        settings(&pool, org, 21).await,
        configured("project", Some(12_050), "EUR")
    );
    // No time of the project is invoiced, so it follows its client's currency.
    assert_eq!(
        settings(&pool, org, 25).await,
        configured("project", Some(1_200_000), "USD")
    );
    let visibility = sqlx::query_scalar!(
        "SELECT report_visibility FROM project_settings WHERE project_id = $1",
        by_task
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(visibility, "managers");
    // The link the entries made takes the assignment's rate.
    assert_eq!(task_link(&pool, org, 20).await, (true, Some(7_000)));
    assert_eq!(
        members(&pool, org, 22).await,
        [
            ("known@example.com".to_owned(), Some(9_000)),
            // The person's new default rate, through the assignment using it.
            ("second@example.com".to_owned(), Some(6_500)),
        ]
    );
    let spent = spent(&pool, org).await;
    assert_eq!(spent[&20], (120, Some(14_000)));
    assert_eq!(spent[&21], (120, Some(12_050)));
    assert_eq!(spent[&22], (120, Some(15_500)));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_rate_horae_cannot_keep_is_left_out_on_its_own(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = billing_data();
    data.projects[0].hourly_rate = Some("100.005".parse().unwrap());
    data.projects[1].bill_by = Some("Milestones".into());
    data.task_assignments[0].hourly_rate = Some("45.001".parse().unwrap());
    data.users[1].default_hourly_rate = Some("60.001".parse().unwrap());
    data.user_assignments[0].hourly_rate = Some("80.125".parse().unwrap());
    let report = apply_api_data(&pool, org, "EUR", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    // The person's own rate (D-024) is reported on the person too.
    assert_eq!(
        errors(&report),
        [
            (
                "person 5 default_hourly_rate",
                "rate 60.001 has more than two decimals"
            ),
            (
                "project 20 hourly_rate",
                "rate 100.005 has more than two decimals"
            ),
            (
                "project 21 bill_by",
                "unknown Harvest billing method \"Milestones\""
            ),
            (
                "task_assignment 50 hourly_rate",
                "rate 45.001 has more than two decimals"
            ),
            (
                "user_assignment 30 hourly_rate",
                "rate 80.125 has more than two decimals"
            ),
            (
                "user_assignment 31 default_hourly_rate",
                "rate 60.001 has more than two decimals"
            ),
        ]
    );
    assert!(report.reconciles());
    // Every record and entry imported; only the rates are missing.
    assert_eq!(
        settings(&pool, org, 20).await,
        configured("project", None, "EUR")
    );
    assert_eq!(
        settings(&pool, org, 21).await,
        (None, None, "EUR".to_owned())
    );
    assert_eq!(task_link(&pool, org, 21).await, (true, None));
    assert_eq!(
        members(&pool, org, 22).await,
        [
            ("known@example.com".to_owned(), None),
            ("second@example.com".to_owned(), None),
        ]
    );
    let spent = spent(&pool, org).await;
    assert_eq!(
        [20, 21, 22, 23, 24, 25].map(|id| spent[&id].0),
        [120, 120, 120, 60, 60, 60]
    );
    // Neither person has a rate on the project.
    assert_eq!(spent[&22], (120, Some(0)));
}

/// On a project billed by person, Harvest still prices the time of a person
/// whose assignment is inactive; one without time on the project stays out.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_inactive_assignment_keeps_a_person_with_time_on_a_people_project(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = billing_data();
    data.users.extend(
        serde_json::from_value::<Vec<_>>(json!([
            {"id":6,"email":"former@example.com","default_hourly_rate":75},
            {"id":7,"email":"idle@example.com"}
        ]))
        .unwrap(),
    );
    data.user_assignments.extend(
        serde_json::from_value::<Vec<_>>(json!([
            {"id":33,"project":{"id":22},"user":{"id":6},"is_active":false,"use_default_rates":true},
            {"id":34,"project":{"id":22},"user":{"id":7},"is_active":false,
             "use_default_rates":false,"hourly_rate":90}
        ]))
        .unwrap(),
    );
    data.time_entries.extend(
        serde_json::from_value::<Vec<_>>(json!([
            {"id":49,"spent_date":"2026-01-01","hours":1,"billable":true,"billable_rate":40,
             "project":{"id":22},"task":{"id":3},"user":{"id":6},"updated_at":day(3)},
            {"id":50,"spent_date":"2026-01-01","hours":1,"billable":true,"billable_rate":40,
             "project":{"id":22},"task":{"id":3},"user":{"id":6},"updated_at":day(3)}
        ]))
        .unwrap(),
    );
    let report = apply_api_data(&pool, org, "EUR", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    assert!(report.row_errors.is_empty(), "{:?}", report.row_errors);
    let expected = |former| {
        vec![
            ("former@example.com".to_owned(), Some(former)),
            ("known@example.com".to_owned(), Some(8_000)),
            ("second@example.com".to_owned(), Some(6_000)),
        ]
    };
    assert_eq!(members(&pool, org, 22).await, expected(7_500));
    assert_eq!(spent(&pool, org).await[&22], (240, Some(29_000)));

    // A re-import without the entries keeps the person and their new rate.
    data.users[2].default_hourly_rate = Some("70".parse().unwrap());
    data.time_entries.clear();
    let report = apply_api_data(&pool, org, "EUR", ImportMode::Commit, &data, day(5))
        .await
        .unwrap();
    assert!(report.row_errors.is_empty(), "{:?}", report.row_errors);
    assert_eq!(members(&pool, org, 22).await, expected(7_000));
    assert_eq!(spent(&pool, org).await[&22], (240, Some(28_000)));
}

async fn project_type(pool: &PgPool, org: Uuid, harvest_id: i64) -> String {
    let project = project_id(pool, org, harvest_id).await;
    sqlx::query_scalar!(
        r#"SELECT project_type::text AS "project_type!" FROM projects WHERE id = $1"#,
        project,
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn set_project_type(pool: &PgPool, org: Uuid, harvest_id: i64, project_type: &str) {
    let project = project_id(pool, org, harvest_id).await;
    sqlx::query!(
        "UPDATE projects SET project_type = $2::text::project_type WHERE id = $1",
        project,
        project_type,
    )
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_project_harvest_does_not_bill_is_non_billable_until_harvest_changes_it(pool: PgPool) {
    let org = setup(&pool).await;
    let mut data = billing_data();
    apply_api_data(&pool, org, "EUR", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    assert_eq!(project_type(&pool, org, 24).await, "non_billable");
    assert_eq!(project_type(&pool, org, 20).await, "time_and_materials");
    // Its entries stay out of billable amounts, as in Harvest.
    assert_eq!(reported(&pool, org).await[&24], Some(0));

    // A type set in Horae stays while Harvest's does not change.
    set_project_type(&pool, org, 20, "non_billable").await;
    set_project_type(&pool, org, 21, "non_billable").await;
    apply_api_data(&pool, org, "EUR", ImportMode::Commit, &data, day(5))
        .await
        .unwrap();
    assert_eq!(project_type(&pool, org, 20).await, "non_billable");

    // A change in Harvest lands, either way.
    data.projects[0].is_billable = false;
    data.projects[1].is_billable = true;
    data.projects[4].is_billable = true;
    apply_api_data(&pool, org, "EUR", ImportMode::Commit, &data, day(6))
        .await
        .unwrap();
    assert_eq!(project_type(&pool, org, 20).await, "non_billable");
    // Harvest's 21 is billable as before: Horae's type stays.
    assert_eq!(project_type(&pool, org, 21).await, "non_billable");
    assert_eq!(project_type(&pool, org, 24).await, "time_and_materials");
    data.projects[0].is_billable = true;
    apply_api_data(&pool, org, "EUR", ImportMode::Commit, &data, day(7))
        .await
        .unwrap();
    assert_eq!(project_type(&pool, org, 20).await, "time_and_materials");
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_horae_project_matched_by_code_keeps_its_billing(pool: PgPool) {
    let org = setup(&pool).await;
    let (client, project) = (Uuid::now_v7(), Uuid::now_v7());
    sqlx::query!(
        "INSERT INTO clients (id, org_id, name, currency) VALUES ($1, $2, 'Native', 'EUR')",
        client,
        org,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO projects (id, org_id, client_id, code, name, currency)
         VALUES ($1, $2, $3, 'NAT', 'Native project', 'EUR')",
        project,
        org,
        client,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO project_settings (id, org_id, project_id, creator_id, rate_mode)
         VALUES ($1, $2, $3, $2, 'task')",
        Uuid::now_v7(),
        org,
        project,
    )
    .execute(&pool)
    .await
    .unwrap();
    let entry = |id: i64| {
        json!({"id":id,"spent_date":"2026-01-01","hours":1,"billable":true,"billable_rate":40,
               "project":{"id":20},"task":{"id":3},"user":{"id":4},"updated_at":day(3)})
    };
    let data = HarvestData {
        clients: serde_json::from_value(json!([{"id":1,"name":"Native","currency":"USD"}]))
            .unwrap(),
        projects: serde_json::from_value(json!([
            {"id":20,"name":"Native project","code":"NAT","client":{"id":1},
             "bill_by":"Project","hourly_rate":100}
        ]))
        .unwrap(),
        tasks: serde_json::from_value(json!([{"id":3,"name":"Task"}])).unwrap(),
        task_assignments: serde_json::from_value(json!([
            {"id":50,"project":{"id":20},"task":{"id":3},"billable":true,"hourly_rate":45}
        ]))
        .unwrap(),
        users: serde_json::from_value(json!([{"id":4,"email":"known@example.com"}])).unwrap(),
        time_entries: serde_json::from_value(json!([entry(40), entry(41)])).unwrap(),
        ..HarvestData::default()
    };
    let report = apply_api_data(&pool, org, "EUR", ImportMode::Commit, &data, day(4))
        .await
        .unwrap();
    // The difference is reported once, and both entries import.
    assert_eq!(
        errors(&report),
        [(
            "project 20 currency",
            "Harvest bills the project in USD; Horae keeps EUR because the project was made in Horae"
        )]
    );
    assert_eq!(project_id(&pool, org, 20).await, project);
    assert_eq!(
        settings(&pool, org, 20).await,
        configured("task", None, "EUR")
    );
    // Neither the assignment's rate nor the entries' USD rate prices it.
    assert_eq!(task_link(&pool, org, 20).await, (true, None));
    assert_eq!(spent(&pool, org).await[&20].0, 120);
}
