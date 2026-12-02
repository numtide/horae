//! Parity against a Harvest test server: the data is imported from the same
//! server first, then differences of every class are planted on either side
//! (FR-036, T056 to T058).

use std::sync::{Arc, Mutex};

use chrono::{Duration, NaiveDate, Utc};
use horae_harvest::http::test_server::{Response, Server};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::*;
use crate::importers::harvest::credentials;

const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const OLD: &str = "2026-01-01T00:00:00Z";

fn config() -> HarvestConfig {
    HarvestConfig::for_tests(KEY)
}

/// A number with its exact decimal text, as Harvest sends it.
fn num(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// What the test server answers: Harvest's records, and its reports computed
/// from them the way Harvest computes them.
#[derive(Clone, Default)]
struct World {
    company: Value,
    users: Vec<Value>,
    clients: Vec<Value>,
    projects: Vec<Value>,
    tasks: Vec<Value>,
    task_assignments: Vec<Value>,
    user_assignments: Vec<Value>,
    entries: Vec<Value>,
    invoices: Vec<Value>,
    /// Expense amounts in hundredths, per project, in the uninvoiced report.
    expenses: Vec<(i64, i64)>,
    /// A billable amount Harvest's project report gets wrong by a cent.
    off_by_a_cent: Option<i64>,
    /// Reports without amounts, as for a user who cannot see rates.
    hide_amounts: bool,
}

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

fn entry(id: i64, day: NaiveDate, hours: &str, project: i64, rate: &str) -> Value {
    json!({
        "id": id, "spent_date": day.to_string(), "hours": num(hours),
        "rounded_hours": num(hours), "notes": format!("entry {id}"), "billable": true,
        "is_billed": false, "is_running": false, "client": {"id": 1},
        "project": {"id": project}, "task": {"id": 3}, "user": {"id": 4},
        "billable_rate": num(rate), "cost_rate": null, "updated_at": OLD, "created_at": OLD,
        "approval_status": "unsubmitted",
    })
}

fn project(id: i64, name: &str, bill_by: &str) -> Value {
    json!({
        "id": id, "name": name, "code": null, "client": {"id": 1}, "is_active": true,
        "is_billable": true, "bill_by": bill_by, "budget_by": "none", "budget": null,
        "is_fixed_fee": false, "fee": null, "hourly_rate": null, "starts_on": null,
        "ends_on": null, "updated_at": OLD,
    })
}

fn assignment(id: i64, project: i64, rate: &str) -> Value {
    json!({
        "id": id, "project": {"id": project}, "task": {"id": 3}, "is_active": true,
        "billable": true, "hourly_rate": num(rate), "budget": null, "updated_at": OLD,
    })
}

fn invoice(id: i64, number: &str, state: &str, lines: &[(&str, Option<i64>)]) -> Value {
    let total: i64 = lines
        .iter()
        .map(|(amount, _)| horae_core::money::parse_cents(amount).unwrap())
        .sum();
    let total = num(&money_text(total));
    json!({
        "id": id, "client": {"id": 1, "name": "Client"}, "number": number,
        "purchase_order": "", "amount": total, "due_amount": total, "tax": null,
        "tax_amount": 0, "tax2": null, "tax2_amount": 0, "discount": null,
        "discount_amount": 0, "subject": "Work", "notes": null, "currency": "USD",
        "state": state, "period_start": null, "period_end": null,
        "issue_date": today().to_string(), "due_date": (today() + Duration::days(30)).to_string(),
        "paid_date": null, "updated_at": OLD,
        "line_items": lines.iter().enumerate().map(|(position, (amount, project))| json!({
            "id": id * 10 + position as i64, "kind": "Service", "description": "Work",
            "quantity": 1, "unit_price": num(amount), "amount": num(amount),
            "taxed": false, "taxed2": false,
            "project": project.map(|id| json!({"id": id})),
        })).collect::<Vec<_>>(),
    })
}

impl World {
    fn new() -> Self {
        let today = today();
        let older = today - Duration::days(70);
        let mut billed = entry(10, today, "1.5", 2, "100");
        billed["is_billed"] = json!(true);
        billed["invoice"] = json!({"id": 900, "number": "1001"});
        let mut by_person = entry(13, today, "2", 7, "120");
        by_person["user"] = json!({"id": 4});
        Self {
            company: json!({
                "week_start_day": "Monday", "invoice_feature": true,
                "approval_feature": false, "expense_feature": true,
            }),
            users: vec![json!({
                "id": 4, "email": "known@example.com", "first_name": "Sync",
                "last_name": "User", "is_active": true, "timezone": null, "updated_at": OLD,
            })],
            clients: vec![json!({
                "id": 1, "name": "Client", "currency": "USD", "is_active": true,
                "address": null, "updated_at": OLD,
            })],
            projects: vec![
                project(2, "Project", "Tasks"),
                project(6, "Second", "Tasks"),
                project(7, "By person", "People"),
                project(8, "Fourth", "Tasks"),
            ],
            tasks: vec![json!({
                "id": 3, "name": "Task", "billable_by_default": true,
                "default_hourly_rate": 100, "is_active": true, "updated_at": OLD,
            })],
            task_assignments: vec![
                assignment(30, 2, "100"),
                assignment(31, 6, "100"),
                assignment(32, 7, "120"),
                assignment(33, 8, "100"),
            ],
            user_assignments: vec![json!({
                "id": 40, "project": {"id": 2}, "user": {"id": 4}, "is_active": true,
                "is_project_manager": false, "use_default_rates": true, "hourly_rate": null,
                "budget": null, "updated_at": OLD,
            })],
            entries: vec![
                billed,
                entry(11, today, "1.5", 2, "100"),
                entry(12, today, "0.5", 6, "100"),
                by_person,
                entry(14, older, "1", 2, "100"),
                entry(15, older, "1", 2, "100"),
                entry(16, today, "0.25", 2, "100"),
                entry(17, today, "1", 8, "100"),
            ],
            invoices: vec![
                invoice(900, "1001", "open", &[("150.00", Some(2))]),
                invoice(901, "1002", "open", &[("50.00", None), ("50.00", None)]),
            ],
            ..Self::default()
        }
    }

    fn client_of(&self, project: i64) -> i64 {
        self.projects
            .iter()
            .find(|p| p["id"] == project)
            .map_or(1, |p| p["client"]["id"].as_i64().unwrap())
    }

    fn in_range(entry: &Value, from: NaiveDate, to: NaiveDate) -> bool {
        let day: NaiveDate = entry["spent_date"].as_str().unwrap().parse().unwrap();
        day >= from && day <= to && entry["is_running"] != json!(true)
    }

    /// An entry's rounded hours in hundredths; fixtures use at most two
    /// decimals, so Harvest's exact sums are sums of these.
    fn hundredths(entry: &Value) -> i64 {
        let text = entry["rounded_hours"].to_string();
        let (sign, digits) = text
            .strip_prefix('-')
            .map_or((1, text.as_str()), |d| (-1, d));
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        assert!(fraction.len() <= 2, "{text}");
        sign * (whole.parse::<i64>().unwrap() * 100
            + format!("{fraction:0<2}").parse::<i64>().unwrap())
    }

    fn rate_cents(entry: &Value) -> i64 {
        cents(&serde_json::from_value(entry["billable_rate"].clone()).unwrap()).unwrap()
    }

    fn hours_text(hundredths: i64) -> Value {
        let sign = if hundredths < 0 { "-" } else { "" };
        let abs = hundredths.abs();
        num(&format!("{sign}{}.{:02}", abs / 100, abs % 100))
    }

    /// Harvest's time report: the exact sums of its entries' rounded decimal
    /// hours and amounts, printed to hundredths (half up).
    fn time_report(&self, dimension: &str, from: NaiveDate, to: NaiveDate) -> Vec<Value> {
        let mut groups: BTreeMap<i64, (i64, i64, i64)> = BTreeMap::new();
        for entry in self.entries.iter().filter(|e| Self::in_range(e, from, to)) {
            let project = entry["project"]["id"].as_i64().unwrap();
            let id = match dimension {
                "clients" => self.client_of(project),
                "projects" => project,
                "tasks" => entry["task"]["id"].as_i64().unwrap(),
                _ => entry["user"]["id"].as_i64().unwrap(),
            };
            let hours = Self::hundredths(entry);
            let group = groups.entry(id).or_default();
            group.0 += hours;
            if entry["billable"] == json!(true) {
                group.1 += hours;
                group.2 += Self::rate_cents(entry) * hours;
            }
        }
        groups
            .into_iter()
            .map(|(id, (total, billable, exact))| {
                let mut amount = (exact + 50).div_euclid(100);
                if dimension == "projects" && self.off_by_a_cent == Some(id) {
                    amount += 1;
                }
                let key = match dimension {
                    "clients" => "client_id",
                    "projects" => "project_id",
                    "tasks" => "task_id",
                    _ => "user_id",
                };
                let mut row = json!({
                    key: id, "currency": "USD",
                    "total_hours": Self::hours_text(total),
                    "billable_hours": Self::hours_text(billable),
                    "billable_amount": num(&money_text(amount)),
                });
                if self.hide_amounts {
                    row["billable_amount"] = Value::Null;
                }
                row
            })
            .collect()
    }

    fn uninvoiced(&self, from: NaiveDate, to: NaiveDate) -> Vec<Value> {
        let mut projects: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
        for entry in self.entries.iter().filter(|e| Self::in_range(e, from, to)) {
            if entry["billable"] != json!(true) || entry["is_billed"] == json!(true) {
                continue;
            }
            let hours = Self::hundredths(entry);
            let group = projects
                .entry(entry["project"]["id"].as_i64().unwrap())
                .or_default();
            group.0 += hours;
            group.1 += Self::rate_cents(entry) * hours;
        }
        projects
            .into_iter()
            .map(|(project, (hours, exact))| {
                let amount = (exact + 50).div_euclid(100);
                let expenses = self
                    .expenses
                    .iter()
                    .find(|(id, _)| *id == project)
                    .map_or(0, |(_, cents)| *cents);
                json!({
                    "client_id": self.client_of(project), "project_id": project,
                    "currency": "USD", "total_hours": Self::hours_text(hours),
                    "uninvoiced_hours": Self::hours_text(hours),
                    "uninvoiced_expenses": num(&money_text(expenses)),
                    "uninvoiced_amount": num(&money_text(amount + expenses)),
                })
            })
            .collect()
    }

    fn answer(&self, url: &url::Url) -> Response {
        let path = url.path().trim_start_matches("/v2/");
        let query = |name: &str| {
            url.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| NaiveDate::parse_from_str(&value, "%Y%m%d").unwrap())
        };
        let page = |key: &str, items: Vec<Value>| {
            Response::json(json!({key: items, "links": {"next": null}}))
        };
        match path {
            "company" => Response::json(self.company.clone()),
            "users" => page(path, self.users.clone()),
            "clients" => page(path, self.clients.clone()),
            "projects" => page(path, self.projects.clone()),
            "tasks" => page(path, self.tasks.clone()),
            "task_assignments" => page(path, self.task_assignments.clone()),
            "user_assignments" => page(path, self.user_assignments.clone()),
            "time_entries" => page(path, self.entries.clone()),
            "invoices" => page(path, self.invoices.clone()),
            "reports/uninvoiced" => page(
                "results",
                self.uninvoiced(query("from").unwrap(), query("to").unwrap()),
            ),
            report => {
                let dimension = report.strip_prefix("reports/time/").unwrap();
                page(
                    "results",
                    self.time_report(dimension, query("from").unwrap(), query("to").unwrap()),
                )
            }
        }
    }
}

struct Harness {
    pool: PgPool,
    org: Uuid,
    world: Arc<Mutex<World>>,
    server: Server,
}

impl Harness {
    /// An organization with an administrator and a connection, and `world`
    /// imported in full.
    async fn import(pool: PgPool, world: World) -> Self {
        let org = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO organizations (id, name) VALUES ($1, 'Parity')",
            org
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO users (id, org_id, email, name) VALUES ($1, $1, 'known@example.com', 'Sync User')",
            org,
        )
        .execute(&pool)
        .await
        .unwrap();
        crate::ops::testing::assign_profile(
            &pool,
            org,
            org,
            horae_core::permissions::catalog::BuiltInProfile::Administrator,
        )
        .await;
        credentials::store(
            &pool,
            org,
            org,
            KEY,
            &org.to_string(),
            "access",
            "refresh",
            None,
            None,
        )
        .await
        .unwrap();
        let world = Arc::new(Mutex::new(world));
        let served = world.clone();
        let server = Server::start(move |url| served.lock().unwrap().answer(url));
        let started = Utc::now();
        let report = crate::importers::harvest::import_from_for_test(
            &pool,
            org,
            &config(),
            ApiHttp::local(server.base.clone()),
        )
        .await
        .unwrap();
        assert!(report.row_errors.is_empty(), "{:?}", report.row_errors);
        sqlx::query!(
            r#"INSERT INTO horae_jobs (id, org_id, kind, payload, status, started_at, finished_at)
               VALUES ($1, $2, 'harvest_api_import',
                       '{"version":1,"payload":{"kind":"HarvestApi","value":{"mode":"Commit","sync":"Full"}}}',
                       'succeeded', $3, now())"#,
            Uuid::now_v7(),
            org,
            started as chrono::DateTime<Utc>,
        )
        .execute(&pool)
        .await
        .unwrap();
        Self {
            pool,
            org,
            world,
            server,
        }
    }

    fn world(&self) -> std::sync::MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }

    async fn run(&self, months: ParityMonths) -> (ParityRunSummary, Vec<ParityFinding>) {
        let run_id = run(
            &self.pool,
            &config(),
            self.org,
            Uuid::now_v7(),
            Payload {
                authority_id: self.org,
                months,
            },
            ApiHttp::local(self.server.base.clone()),
        )
        .await
        .unwrap();
        let summary = store::runs(&self.pool, self.org, Some(run_id), None, 1)
            .await
            .unwrap()
            .remove(0);
        let findings = store::findings(&self.pool, self.org, run_id).await.unwrap();
        (summary, findings)
    }

    async fn horae_entry(&self, harvest_id: i64) -> Uuid {
        sqlx::query_scalar!(
            "SELECT horae_id FROM harvest_import_map
              WHERE org_id = $1 AND harvest_entity_type = 'time_entry' AND harvest_import_id = $2",
            self.org,
            harvest_id,
        )
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

use crate::models::harvest_parity::{ParityFinding, ParityRunSummary};

fn find<'a>(
    findings: &'a [ParityFinding],
    entity: &str,
    matches: impl Fn(&ParityFinding) -> bool,
) -> &'a ParityFinding {
    findings
        .iter()
        .find(|finding| finding.entity == entity && matches(finding))
        .unwrap_or_else(|| panic!("no {entity} finding in {findings:#?}"))
}

fn class(finding: &ParityFinding) -> (&str, Option<&str>) {
    (finding.class.as_str(), finding.rule.as_deref())
}

fn field<'a>(finding: &'a ParityFinding, name: &str) -> (&'a str, &'a str) {
    let field = finding
        .fields
        .iter()
        .find(|field| field.field == name)
        .unwrap_or_else(|| panic!("no field {name} in {finding:#?}"));
    (field.harvest.as_str(), field.horae.as_str())
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_untouched_import_has_nothing_unexplained(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded");
    let unexplained: Vec<_> = findings.iter().filter(|f| f.class != "known").collect();
    assert!(unexplained.is_empty(), "{unexplained:#?}");
    // The project billed by person is reported once, with its amounts.
    let billing = find(&findings, "billing_mode", |f| f.harvest_id == Some(7));
    assert_eq!(class(billing), ("known", Some("unsupported")));
    assert_eq!(field(billing, "bill_by"), ("People", ""));
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert!(summary.counts["records"].equal > 0);
    assert!(summary.counts["totals"].equal > 0);
    assert_eq!(summary.counts["invoices"].equal, 2);
    assert_eq!((summary.pending, summary.unexplained), (0, 0));
    assert_eq!(summary.months.len(), 4, "{:?}", summary.months);
    assert_eq!(summary.weeks.len(), 5);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn every_planted_difference_is_found_in_its_class(pool: PgPool) {
    let mut world = World::new();
    world
        .invoices
        .push(invoice(902, "draft", "draft", &[("10.00", None)]));
    let harness = Harness::import(pool, world).await;
    let pool = &harness.pool;
    // Horae side: a missing entry, an extra one, changed minutes, a changed
    // rate and a moved invoice link.
    let missing = harness.horae_entry(16).await;
    sqlx::query!("DELETE FROM time_entries WHERE id = $1", missing)
        .execute(pool)
        .await
        .unwrap();
    let changed = harness.horae_entry(11).await;
    sqlx::query!(
        "UPDATE time_entries SET minutes = 75 WHERE id = $1",
        changed
    )
    .execute(pool)
    .await
    .unwrap();
    let template = sqlx::query!(
        "SELECT user_id, project_id, task_id, spent_date FROM time_entries WHERE id = $1",
        changed
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let extra = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO time_entries (id, org_id, user_id, project_id, task_id, spent_date, minutes, billable)
         VALUES ($1, $2, $3, $4, $5, $6, 30, true)",
        extra,
        harness.org,
        template.user_id,
        template.project_id,
        template.task_id,
        template.spent_date,
    )
    .execute(pool)
    .await
    .unwrap();
    let second = harness.horae_entry(12).await;
    sqlx::query!(
        "UPDATE project_tasks SET rate_cents = 12000
          WHERE project_id = (SELECT project_id FROM time_entries WHERE id = $1)",
        second
    )
    .execute(pool)
    .await
    .unwrap();
    let billed = harness.horae_entry(10).await;
    sqlx::query!(
        "UPDATE time_entries SET invoice_id = NULL, state = 'open' WHERE id = $1",
        billed
    )
    .execute(pool)
    .await
    .unwrap();
    // Harvest side: an entry changed after the import, one deleted, a report
    // off by a cent, an invoice total off within the rounding bound, an
    // expense, and a budget the importer does not carry.
    {
        let mut world = harness.world();
        let after = (Utc::now() + Duration::seconds(5)).to_rfc3339();
        let late = world.entries.iter_mut().find(|e| e["id"] == 14).unwrap();
        late["hours"] = num("3");
        late["rounded_hours"] = num("3");
        late["updated_at"] = json!(after);
        world.entries.retain(|e| e["id"] != 15);
        world.off_by_a_cent = Some(8);
        let rounded = world.invoices.iter_mut().find(|i| i["id"] == 901).unwrap();
        rounded["amount"] = num("100.01");
        rounded["due_amount"] = num("100.01");
        world.expenses.push((2, 2500));
        let budgeted = world.projects.iter_mut().find(|p| p["id"] == 2).unwrap();
        budgeted["budget_by"] = json!("project");
        budgeted["budget"] = num("10");
    }

    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded", "{:?}", summary.error);

    let missing = find(&findings, "time_entry", |f| f.harvest_id == Some(16));
    assert_eq!(class(missing), ("missing_in_horae", None));
    // An entry created in Horae is counted, not listed.
    assert!(!findings.iter().any(|f| f.horae_id == Some(extra)));
    let created = find(&findings, "time_entry", |f| {
        f.rule.as_deref() == Some("created_in_horae")
    });
    assert_eq!(field(created, "records"), ("", "1"));
    let minutes = find(&findings, "time_entry", |f| f.harvest_id == Some(11));
    assert_eq!(class(minutes), ("different", None));
    assert_eq!(field(minutes, "minutes"), ("90", "75"));
    let rate = find(&findings, "time_entry", |f| f.harvest_id == Some(12));
    assert_eq!(field(rate, "rate"), ("100.00", "120.00"));
    let link = find(&findings, "invoice", |f| f.harvest_id == Some(900));
    assert_eq!(class(link), ("different", None));
    assert_eq!(field(link, "linked_entries"), ("10", ""));
    let entry_link = find(&findings, "time_entry", |f| f.harvest_id == Some(10));
    assert_eq!(field(entry_link, "invoice"), ("900", ""));
    let report = find(&findings, "report_project", |f| {
        f.aggregate_key
            .as_ref()
            .is_some_and(|key| key["project"] == 8)
    });
    assert_eq!(class(report), ("different", None));
    assert_eq!(field(report, "billable_amount"), ("100.01", "100.00"));
    // The rounding rule's inputs are kept beside the key, not in it.
    assert_eq!(report.bound.as_ref().unwrap()["billable_entries"], 1);
    assert_eq!(report.bound.as_ref().unwrap()["expected_amount"], "100.00");
    assert!(
        report
            .aggregate_key
            .as_ref()
            .unwrap()
            .get("entries")
            .is_none()
    );
    let rounding = find(&findings, "invoice", |f| f.harvest_id == Some(901));
    assert_eq!(class(rounding), ("known", Some("rounding")));
    assert_eq!(field(rounding, "total"), ("100.01", "100.00"));
    let late = find(&findings, "time_entry", |f| f.harvest_id == Some(14));
    assert_eq!(class(late), ("known", Some("in_flight")));
    let stale = find(&findings, "report_project", |f| {
        f.aggregate_key
            .as_ref()
            .is_some_and(|key| key["project"] == 2)
            && f.rule.as_deref() == Some("stale")
    });
    assert_eq!(stale.class, "known");
    let deleted = find(&findings, "time_entry", |f| f.harvest_id == Some(15));
    assert_eq!(class(deleted), ("extra_in_horae", None));
    let draft = find(&findings, "invoice", |f| f.harvest_id == Some(902));
    assert_eq!(class(draft), ("known", Some("unsupported")));
    // One finding per field the importer does not carry, not one per record.
    let budget = find(&findings, "project", |f| {
        f.aggregate_key
            .as_ref()
            .is_some_and(|key| key["field"] == "budget")
    });
    assert_eq!(class(budget), ("known", Some("not_imported")));
    assert_eq!(field(budget, "records"), ("1", ""));
    assert!(
        summary
            .not_imported
            .iter()
            .any(|field| field.entity == "project"
                && field.field == "budget_by"
                && field.records == 1)
    );
    assert!(
        summary
            .expenses_excluded
            .iter()
            .any(|expense| { expense.currency == "USD" && expense.cents == 2500 })
    );
    // First sightings: nothing is unexplained yet.
    assert_eq!(summary.unexplained, 0);
    assert!(summary.pending > 0);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_difference_is_unexplained_only_when_seen_twice(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let changed = harness.horae_entry(11).await;
    sqlx::query!(
        "UPDATE time_entries SET minutes = 75 WHERE id = $1",
        changed
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    let minutes = |findings: &[ParityFinding]| {
        findings
            .iter()
            .find(|f| f.entity == "time_entry" && f.harvest_id == Some(11))
            .cloned()
    };
    let (first, findings) = harness.run(ParityMonths::Nightly).await;
    let pending = minutes(&findings).unwrap();
    assert!(!pending.confirmed);
    assert_eq!(first.unexplained, 0);
    assert!(first.pending >= 1);

    let (second, findings) = harness.run(ParityMonths::Nightly).await;
    let confirmed = minutes(&findings).unwrap();
    assert!(confirmed.confirmed);
    assert_eq!(confirmed.first_seen_run_id, first.id);
    assert!(second.unexplained >= 1);

    // Gone in the next run: not counted.
    sqlx::query!(
        "UPDATE time_entries SET minutes = 90 WHERE id = $1",
        changed
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    let (third, findings) = harness.run(ParityMonths::Nightly).await;
    assert!(minutes(&findings).is_none());
    assert_eq!((third.pending, third.unexplained), (0, 0));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_amount_harvest_withholds_is_a_difference(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    harness.world().hide_amounts = true;
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let report = find(&findings, "report_project", |f| {
        f.aggregate_key
            .as_ref()
            .is_some_and(|key| key["project"] == 8)
    });
    assert_eq!(class(report), ("different", None));
    assert_eq!(field(report, "billable_amount"), ("", "100.00"));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_run_whose_job_ended_reads_as_failed_and_is_closed(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let run = sqlx::query_scalar!(
        "INSERT INTO harvest_parity_runs (id, org_id, job_id) VALUES ($1, $2, $3) RETURNING id",
        Uuid::now_v7(),
        harness.org,
        Uuid::now_v7(),
    )
    .fetch_one(&harness.pool)
    .await
    .unwrap();
    // The panel sees it ended before any cleanup ran.
    let shown = store::runs(&harness.pool, harness.org, Some(run), None, 1)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(shown.status, "failed");
    assert!(shown.error.is_some());
    store::close_abandoned(&harness.pool).await.unwrap();
    let stored = sqlx::query_scalar!("SELECT status FROM harvest_parity_runs WHERE id = $1", run)
        .fetch_one(&harness.pool)
        .await
        .unwrap();
    assert_eq!(stored, "failed");
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn the_report_layer_stays_under_the_reports_limit(pool: PgPool) {
    let mut world = World::new();
    world
        .entries
        .push(entry(18, today() - Duration::days(3 * 365), "1", 2, "100"));
    let harness = Harness::import(pool, world).await;
    let before = harness
        .server
        .count
        .load(std::sync::atomic::Ordering::Acquire);
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    let sent = harness
        .server
        .count
        .load(std::sync::atomic::Ordering::Acquire)
        - before;
    assert_eq!(summary.months.len(), 16);
    // Every request of the run: ten record lists, the reports and the
    // uninvoiced windows. The reports alone stay well under 90.
    let reports = sent - 9;
    assert!(reports < 90, "{reports} report requests");
    assert!(findings.iter().all(|f| f.class == "known"), "{findings:#?}");
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_rounding_mismatch_is_one_configuration_finding(pool: PgPool) {
    let mut world = World::new();
    // Harvest rounds every entry up to a quarter hour; Horae does not round.
    for entry in &mut world.entries {
        let id = entry["id"].as_i64().unwrap();
        if id == 11 {
            entry["hours"] = num("1.1");
            entry["rounded_hours"] = num("1.25");
        }
    }
    let harness = Harness::import(pool, world).await;
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.harvest_rounding, "up 15");
    assert_eq!(summary.horae_rounding, "off");
    let setting = find(&findings, "rounding_setting", |_| true);
    assert_eq!(class(setting), ("different", None));
    assert_eq!(field(setting, "rounding"), ("up 15", "off"));
    // The totals were compared under Harvest's rule: no hours differ.
    let hours: Vec<_> = findings
        .iter()
        .filter(|f| f.layer == "totals" && f.fields.iter().any(|field| field.field == "hours"))
        .collect();
    assert!(hours.is_empty(), "{hours:#?}");
    // And Horae's own setting is unchanged.
    let round = sqlx::query_scalar!(
        "SELECT round_minutes FROM organizations WHERE id = $1",
        harness.org
    )
    .fetch_one(&harness.pool)
    .await
    .unwrap();
    assert_eq!(round, 0);
}

/// Entries with negative hours, which the importer refuses, are a known
/// difference: the missing record and every total they change are
/// `not_imported`, never unexplained.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn entries_with_negative_hours_are_known(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let (_, before) = harness.run(ParityMonths::Nightly).await;
    // Harvest lists a correction the import refused.
    harness
        .world()
        .entries
        .push(entry(5000, today(), "-1.5", 8, "100"));
    let (_, after) = harness.run(ParityMonths::Nightly).await;

    let open = |findings: &[ParityFinding]| {
        findings
            .iter()
            .filter(|f| f.class != "known")
            .map(|f| (f.entity.clone(), f.aggregate_key.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        open(&after),
        open(&before),
        "{:#?}",
        after
            .iter()
            .filter(|f| f.class != "known")
            .collect::<Vec<_>>()
    );
    assert!(
        after.iter().any(|f| f.entity == "time_entry"
            && f.rule.as_deref() == Some("not_imported")
            && f.aggregate_key == Some(json!({"field": "negative_hours"}))),
        "{after:?}"
    );
    let month = today().format("%Y-%m").to_string();
    let project = after
        .iter()
        .find(|f| {
            f.entity == "report_project"
                && f.aggregate_key
                    .as_ref()
                    .is_some_and(|k| k["project"] == 8 && k["month"] == month)
        })
        .expect("the project's month differs");
    assert_eq!(
        (project.class.as_str(), project.rule.as_deref()),
        ("known", Some("not_imported")),
        "{project:?}"
    );
}

/// A check queued as the page queues it runs through the worker, which
/// hands the handler its payload already out of the versioned envelope.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_queued_check_runs_through_the_worker(pool: PgPool) {
    use crate::config::{HarvestClient, HarvestDeployment};

    let harness = Harness::import(pool, World::new()).await;
    let pool = &harness.pool;
    let mut write = ops::begin(pool, Caller::session(harness.org, harness.org))
        .await
        .unwrap();
    let result =
        crate::ops::harvest_parity::run(&mut write.tx, &write.actor, ParityMonths::Nightly).await;
    let job_id = write.commit(result, &ops::NoEvents).await.unwrap();

    let state = AppState::new(
        pool.clone(),
        Arc::new(crate::plugin::PluginRegistry::empty()),
    )
    .with_harvest(HarvestDeployment {
        client: Some(HarvestClient {
            client_id: "test".into(),
            client_secret: "test".into(),
        }),
        redirect_url: Some("http://localhost/auth/harvest/callback".into()),
        encryption_key_hex: Some(KEY.into()),
    });
    let mut registry = horae_jobs::Registry::default();
    registry.register(ParityJob {
        state,
        api_base: Some(harness.server.base.to_string()),
    });
    let job = horae_jobs::claim_registered(pool, &registry, "test-worker")
        .await
        .unwrap()
        .expect("the queued check");
    horae_jobs::execute(pool, &registry, "test-worker", job)
        .await
        .unwrap();

    let job = sqlx::query!(
        "SELECT status, last_error FROM horae_jobs WHERE id = $1",
        job_id
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(job.status, "succeeded", "{:?}", job.last_error);
    let runs = store::runs(pool, harness.org, None, None, 5).await.unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "succeeded");
}

mod planted;
mod review2;
mod review3;
