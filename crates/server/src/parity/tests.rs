//! Parity against a Harvest test server: the data is imported from the same
//! server first, then differences of every class are planted on either side
//! (FR-036, T056 to T058).

use std::sync::{Arc, Mutex};

use chrono::{Duration, NaiveDate, Utc};
use horae_harvest::http::test_server::{Response, Server};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::*;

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
    /// Entries created after the run listed the time entries: the reports
    /// count them and a listing by `updated_since` has them, the full
    /// listing does not.
    during_run: Vec<Value>,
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
        "cost_budget": null, "budget_is_monthly": false, "currency": "USD",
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
        billed["is_locked"] = json!(true);
        billed["locked_reason"] = json!("Item Invoiced");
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
            user_assignments: vec![
                json!({
                    "id": 40, "project": {"id": 2}, "user": {"id": 4}, "is_active": true,
                    "is_project_manager": false, "use_default_rates": true, "hourly_rate": null,
                    "budget": null, "updated_at": OLD,
                }),
                // The rate the project billed by person bills entry 13 at.
                json!({
                    "id": 41, "project": {"id": 7}, "user": {"id": 4}, "is_active": true,
                    "is_project_manager": false, "use_default_rates": false, "hourly_rate": 120,
                    "budget": null, "updated_at": OLD,
                }),
            ],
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

    /// The entries Harvest's reports count: one changed during the run as
    /// it is after the change.
    fn reported(&self) -> impl Iterator<Item = &Value> {
        let changed = |entry: &&Value| self.during_run.iter().any(|e| e["id"] == entry["id"]);
        self.entries
            .iter()
            .filter(move |entry| !changed(entry))
            .chain(&self.during_run)
    }

    /// The entries changed after `since`, as `updated_since` lists them.
    fn updated_since(&self, since: &str) -> Vec<Value> {
        let since = chrono::DateTime::parse_from_rfc3339(since).unwrap();
        self.reported()
            .filter(|entry| {
                let at = entry["updated_at"].as_str().unwrap();
                chrono::DateTime::parse_from_rfc3339(at).unwrap() > since
            })
            .cloned()
            .collect()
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

    /// Whether the entry is on a fixed-fee project.
    fn fixed_fee(&self, entry: &Value) -> bool {
        let project = &entry["project"]["id"];
        self.projects
            .iter()
            .any(|p| &p["id"] == project && p["is_fixed_fee"] == json!(true))
    }

    /// The rate a report prices an entry at: without `include_fixed_fee`,
    /// none on a fixed-fee project, whose time keeps its hours but leaves
    /// the amounts.
    fn report_rate(&self, entry: &Value, include_fixed_fee: bool) -> i64 {
        if self.fixed_fee(entry) && !include_fixed_fee {
            0
        } else {
            Self::rate_cents(entry)
        }
    }

    fn hours_text(hundredths: i64) -> Value {
        let sign = if hundredths < 0 { "-" } else { "" };
        let abs = hundredths.abs();
        num(&format!("{sign}{}.{:02}", abs / 100, abs % 100))
    }

    /// Harvest's time report: the exact sums of its entries' rounded decimal
    /// hours and amounts, printed to hundredths (half up).
    fn time_report(
        &self,
        dimension: &str,
        from: NaiveDate,
        to: NaiveDate,
        include_fixed_fee: bool,
    ) -> Vec<Value> {
        let mut groups: BTreeMap<i64, (i64, i64, i64)> = BTreeMap::new();
        for entry in self.reported().filter(|e| Self::in_range(e, from, to)) {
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
                group.2 += self.report_rate(entry, include_fixed_fee) * hours;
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

    fn uninvoiced(&self, from: NaiveDate, to: NaiveDate, include_fixed_fee: bool) -> Vec<Value> {
        let mut projects: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
        for entry in self.reported().filter(|e| Self::in_range(e, from, to)) {
            // Without fixed fees, a fixed-fee project's time is left out,
            // hours and all.
            if entry["billable"] != json!(true)
                || entry["is_billed"] == json!(true)
                || (!include_fixed_fee && self.fixed_fee(entry))
            {
                continue;
            }
            // Without fixed fees, a fixed-fee project's time is left out
            // whole: its hours as well as its amount.
            if !include_fixed_fee && self.fixed_fee(entry) {
                continue;
            }
            let hours = Self::hundredths(entry);
            let group = projects
                .entry(entry["project"]["id"].as_i64().unwrap())
                .or_default();
            group.0 += hours;
            if !self.fixed_fee(entry) {
                group.1 += self.report_rate(entry, include_fixed_fee) * hours;
            }
        }
        // With fixed fees, a fixed-fee project's amount is what is left of
        // its fee: the fee less the lines that name it on issued invoices.
        if include_fixed_fee {
            for project in self
                .projects
                .iter()
                .filter(|p| p["is_fixed_fee"] == json!(true))
            {
                let id = project["id"].as_i64().unwrap();
                let fee = cents(&serde_json::from_value(project["fee"].clone()).unwrap()).unwrap();
                let invoiced: i64 = self
                    .invoices
                    .iter()
                    .filter(|invoice| invoice["state"] != json!("draft"))
                    .flat_map(|invoice| invoice["line_items"].as_array().unwrap())
                    .filter(|line| line["project"]["id"] == id)
                    .map(|line| {
                        cents(&serde_json::from_value(line["amount"].clone()).unwrap()).unwrap()
                    })
                    .sum();
                projects.entry(id).or_default().1 += (fee - invoiced).max(0) * 100;
            }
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
        let fixed_fee = url
            .query_pairs()
            .any(|(key, value)| key == "include_fixed_fee" && value == "true");
        match path {
            "users" => page(path, self.users.clone()),
            "clients" => page(path, self.clients.clone()),
            "projects" => page(path, self.projects.clone()),
            "tasks" => page(path, self.tasks.clone()),
            "task_assignments" => page(path, self.task_assignments.clone()),
            "user_assignments" => page(path, self.user_assignments.clone()),
            "time_entries" => {
                let since = url.query_pairs().find(|(key, _)| key == "updated_since");
                page(
                    path,
                    match since {
                        Some((_, since)) => self.updated_since(&since),
                        None => self.entries.clone(),
                    },
                )
            }
            "invoices" if self.company["invoice_feature"] != json!(true) => Response {
                status: 403,
                headers: vec![],
                body: vec![],
            },
            "invoices" => page(path, self.invoices.clone()),
            "reports/uninvoiced" => page(
                "results",
                self.uninvoiced(query("from").unwrap(), query("to").unwrap(), fixed_fee),
            ),
            report => {
                let dimension = report.strip_prefix("reports/time/").unwrap();
                page(
                    "results",
                    self.time_report(
                        dimension,
                        query("from").unwrap(),
                        query("to").unwrap(),
                        fixed_fee,
                    ),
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
        let company = world.company.clone();
        let world = Arc::new(Mutex::new(world));
        let served = world.clone();
        let server =
            Server::start_with_company(company, move |url| served.lock().unwrap().answer(url));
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
    // The project billed by person (7) is priced from its people's rates on
    // both sides since the import carries them: no finding at all.
    assert!(findings.is_empty(), "{findings:#?}");
    assert!(summary.counts["records"].equal > 0);
    assert!(summary.counts["totals"].equal > 0);
    assert_eq!(summary.counts["invoices"].equal, 2);
    assert_eq!((summary.pending, summary.unexplained), (0, 0));
    assert_eq!(summary.months.len(), 4, "{:?}", summary.months);
    assert_eq!(summary.weeks.len(), 5);
}

/// An account with its invoices feature off has no invoices to compare: the
/// layer is not applicable rather than a failure.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_account_without_invoices_has_no_invoice_layer(pool: PgPool) {
    let mut world = World::new();
    world.company["invoice_feature"] = json!(false);
    world.invoices.clear();
    for entry in &mut world.entries {
        entry["is_billed"] = json!(false);
        entry["is_locked"] = json!(false);
        entry["invoice"] = Value::Null;
    }
    let harness = Harness::import(pool, world).await;
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded", "{:?}", summary.error);
    assert!(findings.is_empty(), "{findings:#?}");
    assert!(summary.counts["invoices"].not_applicable);
    assert_eq!(summary.counts["invoices"].equal, 0);
}

/// A Harvest draft is compared like an issued invoice: its record, the
/// entries it bills and the uninvoiced time all agree, even with a line
/// edited by hand to bill more than its entry holds.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_imported_draft_has_no_difference(pool: PgPool) {
    let mut world = World::new();
    world
        .invoices
        .push(invoice(902, "1003", "draft", &[("400.00", Some(2))]));
    let on_draft = world.entries.iter_mut().find(|e| e["id"] == 11).unwrap();
    on_draft["is_billed"] = json!(true);
    on_draft["is_locked"] = json!(true);
    on_draft["locked_reason"] = json!("Item Invoiced");
    on_draft["invoice"] = json!({"id": 902, "number": "1003"});
    let harness = Harness::import(pool, world).await;
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded");
    assert!(findings.is_empty(), "{findings:#?}");
    assert_eq!(summary.counts["invoices"].equal, 3);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn every_planted_difference_is_found_in_its_class(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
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
        // A draft Horae lacks is a plain difference, not `unsupported`.
        world
            .invoices
            .push(invoice(902, "1003", "draft", &[("10.00", None)]));
        let budgeted = world.projects.iter_mut().find(|p| p["id"] == 2).unwrap();
        budgeted["budget_by"] = json!("project");
        budgeted["budget"] = num("10");
    }

    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded", "{:?}", summary.error);

    let missing = find(&findings, "time_entry", |f| f.harvest_id == Some(16));
    assert_eq!(class(missing), ("missing_in_horae", None));
    let draft = find(&findings, "invoice", |f| f.harvest_id == Some(902));
    assert_eq!(class(draft), ("missing_in_horae", None));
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

/// A correction the import netted into its original compares as the sum of
/// both: no record, no total and no known rule differs from before it.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_netted_correction_compares_as_the_sum_of_its_entries(pool: PgPool) {
    let open = |findings: &[ParityFinding]| {
        let mut open: Vec<_> = findings
            .iter()
            .filter(|f| f.class != "known")
            .map(|f| (f.entity.clone(), f.aggregate_key.clone(), f.harvest_id))
            .collect();
        open.sort_by_key(|f| format!("{f:?}"));
        open
    };
    let harness = Harness::import(pool, World::new()).await;
    let (_, before) = harness.run(ParityMonths::Nightly).await;

    // Half an hour taken off billed entry 10, and imported again.
    {
        let mut world = harness.world();
        let mut correction = world.entries[0].clone();
        correction["id"] = json!(5000);
        correction["hours"] = num("-0.5");
        correction["rounded_hours"] = num("-0.5");
        world.entries.push(correction);
    }
    let report = crate::importers::harvest::import_from_for_test(
        &harness.pool,
        harness.org,
        &config(),
        ApiHttp::local(harness.server.base.clone()),
    )
    .await
    .unwrap();
    assert!(report.row_errors.is_empty(), "{:?}", report.row_errors);
    let minutes = sqlx::query_scalar!(
        "SELECT te.minutes FROM time_entries te
           JOIN harvest_import_map m ON m.horae_id = te.id AND m.harvest_import_id = 5000
          WHERE te.org_id = $1",
        harness.org
    )
    .fetch_one(&harness.pool)
    .await
    .unwrap();
    assert_eq!(minutes, 60);
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(open(&findings), open(&before), "{findings:#?}");
    assert!(
        !findings
            .iter()
            .any(|f| f.aggregate_key == Some(json!({"field": "negative_hours"}))),
        "{findings:#?}"
    );
}

/// Entries with negative hours the importer could not net are a known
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

/// A project billed by person is compared like any other now that the
/// import carries people's rates (#499): a wrong rate on the membership
/// shows on it, on the entry and on every total the entry is in.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_wrong_person_rate_is_a_difference(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let entry = harness.horae_entry(13).await;
    sqlx::query!(
        "UPDATE assignments a SET rate_cents = 15000
           FROM time_entries te
          WHERE te.id = $1 AND a.project_id = te.project_id AND a.user_id = te.user_id",
        entry
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    let (_, findings) = harness.run(ParityMonths::Nightly).await;

    let membership = find(&findings, "user_assignment", |f| f.harvest_id == Some(41));
    assert_eq!(class(membership), ("different", None));
    assert_eq!(field(membership, "rate"), ("120.00", "150.00"));
    let priced = find(&findings, "time_entry", |f| f.harvest_id == Some(13));
    assert_eq!(field(priced, "rate"), ("120.00", "150.00"));
    let month = today().format("%Y-%m").to_string();
    for (entity, key, id) in [
        ("report_project", "project", 7),
        ("report_person", "person", 4),
        ("report_client", "client", 1),
        ("report_task", "task", 3),
    ] {
        let total = find(&findings, entity, |f| {
            f.aggregate_key
                .as_ref()
                .is_some_and(|k| k[key] == id && k["month"] == month)
        });
        assert_eq!(class(total), ("different", None), "{entity}");
    }
}

fn fixed_fee(world: &mut World, project: i64, fee: &str) {
    let project = world
        .projects
        .iter_mut()
        .find(|p| p["id"] == project)
        .unwrap();
    project["is_fixed_fee"] = json!(true);
    project["fee"] = num(fee);
}

/// A fixed-fee project imports with its fee, and Horae's reports and
/// uninvoiced view then count its time as Harvest's do without fixed fees:
/// its hours, no amount, and none of it uninvoiced. What is left of the fee
/// after Harvest's invoices agrees too. Nothing differs.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_imported_fixed_fee_project_agrees_with_harvest(pool: PgPool) {
    let mut world = World::new();
    fixed_fee(&mut world, 8, "500");
    world
        .invoices
        .push(invoice(902, "1003", "paid", &[("200.00", Some(8))]));
    let harness = Harness::import(pool, world).await;
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded");
    assert!(findings.is_empty(), "{findings:#?}");
    assert!(summary.counts["totals"].equal > 0);
}

/// A fee Horae shows as due that Harvest has invoiced differs: here the
/// Harvest invoice that billed part of it is void in Horae.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_fee_wrongly_due_in_horae_is_a_difference(pool: PgPool) {
    let mut world = World::new();
    fixed_fee(&mut world, 8, "500");
    world
        .invoices
        .push(invoice(902, "1003", "paid", &[("200.00", Some(8))]));
    let harness = Harness::import(pool, world).await;
    sqlx::query!(
        "UPDATE invoices SET status = 'void' WHERE id = (
           SELECT invoice_id FROM harvest_invoices WHERE org_id = $1 AND harvest_invoice_id = 902)",
        harness.org,
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let fee = find(&findings, "uninvoiced_fee", |f| {
        f.aggregate_key.as_ref().is_some_and(|k| k["project"] == 8)
    });
    assert_eq!(class(fee), ("different", None));
    assert_eq!(field(fee, "fee_balance"), ("300.00", "500.00"));
}

/// A client whose fees are in two currencies in Horae cannot share one
/// preview; the run still compares each fee and reports the one that moved.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn fees_in_two_currencies_do_not_stop_the_run(pool: PgPool) {
    let mut world = World::new();
    fixed_fee(&mut world, 6, "300");
    fixed_fee(&mut world, 8, "500");
    let harness = Harness::import(pool, world).await;
    sqlx::query!(
        "UPDATE projects SET currency = 'EUR' WHERE id = (
           SELECT horae_id FROM harvest_import_map WHERE org_id = $1
              AND harvest_entity_type = 'project' AND harvest_import_id = 6)",
        harness.org,
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded");
    let fees: std::collections::BTreeSet<_> = findings
        .iter()
        .filter(|f| f.entity == "uninvoiced_fee")
        .map(|f| {
            let key = f.aggregate_key.as_ref().unwrap();
            (
                key["project"].to_string(),
                key["currency"].to_string(),
                class(f).0,
            )
        })
        .collect();
    assert_eq!(
        fees,
        std::collections::BTreeSet::from([
            ("6".to_owned(), "\"EUR\"".to_owned(), "extra_in_horae"),
            ("6".to_owned(), "\"USD\"".to_owned(), "missing_in_horae"),
        ])
    );
}

/// A project Harvest turned fixed fee after the import still prices its
/// time hourly in Horae: the project differs and its fee is missing; the
/// hourly share of its report amounts and of the client's uninvoiced time
/// is compared apart.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_fee_the_import_has_not_taken_is_a_difference(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    fixed_fee(&mut harness.world(), 8, "500");
    let (_, findings) = harness.run(ParityMonths::Nightly).await;

    let project = find(&findings, "project", |f| f.harvest_id == Some(8));
    assert_eq!(class(project), ("different", None));
    assert_eq!(field(project, "fixed_fee"), ("true", "false"));
    assert_eq!(field(project, "fee"), ("500.00", ""));
    let month = today().format("%Y-%m").to_string();
    let report = find(&findings, "report_project", |f| {
        f.aggregate_key
            .as_ref()
            .is_some_and(|k| k["project"] == 8 && k["month"] == month)
    });
    // The share Horae prices hourly is compared apart (#512); the project
    // and the fee above are what is wrong.
    assert_eq!(class(report), ("known", Some("not_imported")));
    assert_eq!(field(report, "billable_amount"), ("0.00", "100.00"));
    assert_eq!(report.bound.as_ref().unwrap()["fixed_fee_entries"], 1);
    // The uninvoiced report leaves the project's hours out too, and Horae
    // counts them while it prices the time hourly.
    let hours = find(&findings, "uninvoiced", |f| {
        f.aggregate_key == Some(json!({"client": 1}))
    });
    assert_eq!(class(hours), ("known", Some("not_imported")));
    let amount = find(&findings, "uninvoiced", |f| {
        f.aggregate_key == Some(json!({"client": 1, "currency": "USD"}))
    });
    assert_eq!(class(amount), ("known", Some("not_imported")));
    let fee = find(&findings, "uninvoiced_fee", |f| {
        f.aggregate_key.as_ref().is_some_and(|k| k["project"] == 8)
    });
    assert_eq!(class(fee), ("missing_in_horae", None));
}

/// A client whose only open time is fixed fee has no row in Harvest's
/// uninvoiced report: that is zero hours and 0.00, Horae's fixed-fee share
/// explains the rest, and nothing is extra.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_client_with_only_fixed_fee_time_has_no_uninvoiced_difference(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    {
        let mut world = harness.world();
        for project in &mut world.projects {
            project["is_fixed_fee"] = json!(true);
            project["fee"] = num("500");
        }
    }
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let uninvoiced: Vec<_> = findings
        .iter()
        .filter(|f| f.entity == "uninvoiced")
        .collect();
    assert_eq!(uninvoiced.len(), 2, "{uninvoiced:#?}");
    for finding in uninvoiced {
        assert_eq!(
            class(finding),
            ("known", Some("not_imported")),
            "{finding:#?}"
        );
    }
}

/// The import carries a fixed-fee project's fee, so Horae leaves the time
/// out of its amounts and its uninvoiced view as Harvest does: the totals
/// agree.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn fixed_fee_time_horae_carries_the_fee_of_agrees(pool: PgPool) {
    let mut world = World::new();
    fixed_fee(&mut world, 8, "500");
    let harness = Harness::import(pool, world).await;

    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let totals: Vec<_> = findings.iter().filter(|f| f.layer == "totals").collect();
    assert!(totals.is_empty(), "{totals:#?}");
}

/// Open time of an archived client is in Horae's uninvoiced view, and the
/// check sums its lines the same way: no difference.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_archived_clients_uninvoiced_time_is_compared_whole(pool: PgPool) {
    // Archived after the import, which refuses active projects of an
    // archived client.
    let harness = Harness::import(pool, World::new()).await;
    harness.world().clients[0]["is_active"] = json!(false);
    sqlx::query!(
        "UPDATE clients SET active = false WHERE org_id = $1",
        harness.org
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let uninvoiced: Vec<_> = findings
        .iter()
        .filter(|f| f.entity == "uninvoiced")
        .collect();
    assert!(uninvoiced.is_empty(), "{uninvoiced:#?}");
}

/// Gives Harvest's person 4 another email and name in Horae.
async fn set_person(harness: &Harness, email: &str, name: &str) {
    sqlx::query!(
        "UPDATE users SET email = $2, name = $3
          WHERE id = (SELECT horae_id FROM harvest_import_map
                       WHERE org_id = $1 AND harvest_entity_type = 'person'
                         AND harvest_import_id = 4)",
        harness.org,
        email,
        name,
    )
    .execute(&harness.pool)
    .await
    .unwrap();
}

/// A person's email is Horae's once the account exists (D-028): a different
/// one is known, run after run, and their other fields are compared as ever.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_different_sign_in_email_is_known(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    let before = &summary.counts["records"];
    assert!(!before.known.contains_key("sign_in_email"));
    assert!(!findings.iter().any(|f| f.harvest_id == Some(4)));

    // Case is not a difference.
    set_person(&harness, "Known@Example.com", "Sync User").await;
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert!(
        !summary.counts["records"]
            .known
            .contains_key("sign_in_email")
    );
    assert!(!findings.iter().any(|f| f.harvest_id == Some(4)));

    // Twice: a second sighting would confirm a difference.
    set_person(&harness, "sign-in@example.com", "Sync User").await;
    for _ in 0..2 {
        let (summary, findings) = harness.run(ParityMonths::Nightly).await;
        let email = find(&findings, "person", |f| f.harvest_id == Some(4));
        assert_eq!(class(email), ("known", Some("sign_in_email")));
        assert_eq!(
            field(email, "email"),
            ("known@example.com", "sign-in@example.com")
        );
        let counts = &summary.counts["records"];
        assert_eq!(counts.known.get("sign_in_email"), Some(&1));
        assert_eq!(counts.different, 0);
        assert_eq!((summary.pending, summary.unexplained), (0, 0));
    }

    // The name differs too: that alone is a difference.
    set_person(&harness, "sign-in@example.com", "Another Name").await;
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    let name = find(&findings, "person", |f| f.class == "different");
    assert_eq!(field(name, "name"), ("Sync User", "Another Name"));
    assert_eq!(name.fields.len(), 1);
    let counts = &summary.counts["records"];
    assert_eq!(counts.known.get("sign_in_email"), Some(&1));
    assert_eq!((counts.different, summary.pending), (1, 1));
}

/// Project fields the check did not compare before: currency and dates are
/// carried, so a change is a difference; amount budgets and monthly budgets
/// are not, so they are counted as `not_imported`.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn project_currency_dates_and_budgets_are_compared(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    {
        let mut world = harness.world();
        let dated = world.projects.iter_mut().find(|p| p["id"] == 6).unwrap();
        dated["starts_on"] = json!("2026-02-01");
        dated["ends_on"] = json!("2026-03-31");
        let priced = world.projects.iter_mut().find(|p| p["id"] == 8).unwrap();
        priced["currency"] = json!("EUR");
        let unpriced = world.projects.iter_mut().find(|p| p["id"] == 7).unwrap();
        unpriced["currency"] = Value::Null;
        let budgeted = world.projects.iter_mut().find(|p| p["id"] == 2).unwrap();
        budgeted["budget_by"] = json!("project_cost");
        budgeted["cost_budget"] = num("1000");
        budgeted["budget_is_monthly"] = json!(true);
    }
    let (_, findings) = harness.run(ParityMonths::Nightly).await;

    let dated = find(&findings, "project", |f| f.harvest_id == Some(6));
    assert_eq!(class(dated), ("different", None));
    assert_eq!(field(dated, "starts_on"), ("2026-02-01", ""));
    assert_eq!(field(dated, "ends_on"), ("2026-03-31", ""));
    let priced = find(&findings, "project", |f| f.harvest_id == Some(8));
    assert_eq!(field(priced, "currency"), ("EUR", "USD"));
    // A currency Harvest leaves out differs instead of going unchecked.
    let unpriced = find(&findings, "project", |f| f.harvest_id == Some(7));
    assert_eq!(field(unpriced, "currency"), ("", "USD"));
    for name in ["budget_amount", "budget_is_monthly", "budget_by"] {
        find(&findings, "project", |f| {
            f.rule.as_deref() == Some("not_imported")
                && f.aggregate_key == Some(json!({ "field": name }))
        });
    }
}

/// An inactive assignment is a membership only on a project billed by
/// person where the person has time; the check compares both ways.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn inactive_assignments_are_compared_by_membership(pool: PgPool) {
    let mut world = World::new();
    // Entry 13 puts the person's time on project 7, billed by person.
    world.user_assignments[1]["is_active"] = json!(false);
    world.user_assignments.push(json!({
        "id": 42, "project": {"id": 6}, "user": {"id": 4}, "is_active": false,
        "is_project_manager": false, "use_default_rates": true, "hourly_rate": null,
        "budget": null, "updated_at": OLD,
    }));
    let harness = Harness::import(pool, world).await;
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let assignments: Vec<_> = findings
        .iter()
        .filter(|f| f.entity == "user_assignment")
        .collect();
    assert!(assignments.is_empty(), "{assignments:#?}");

    // Horae drops the membership the time holds, and keeps one Harvest made
    // inactive on a project billed otherwise.
    let pool = &harness.pool;
    sqlx::query!(
        "DELETE FROM assignments a USING harvest_import_map m
          WHERE m.org_id = $1 AND m.harvest_entity_type = 'project'
            AND m.harvest_import_id = 7 AND a.project_id = m.horae_id",
        harness.org,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO assignments (id, project_id, user_id)
         SELECT $2, m.horae_id, u.horae_id FROM harvest_import_map m, harvest_import_map u
          WHERE m.org_id = $1 AND m.harvest_entity_type = 'project' AND m.harvest_import_id = 6
            AND u.org_id = $1 AND u.harvest_entity_type = 'person' AND u.harvest_import_id = 4",
        harness.org,
        Uuid::now_v7(),
    )
    .execute(pool)
    .await
    .unwrap();
    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let held = find(&findings, "user_assignment", |f| f.harvest_id == Some(41));
    assert_eq!(class(held), ("different", None));
    assert_eq!(field(held, "member"), ("true", "false"));
    let kept = find(&findings, "user_assignment", |f| f.harvest_id == Some(42));
    assert_eq!(class(kept), ("different", None));
    assert_eq!(field(kept, "member"), ("false", "true"));
}

/// Horae keeps no lock of its own; an entry Harvest locks while Horae's
/// state does not is counted as `not_imported`, not skipped.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_entrys_lock_is_counted_as_not_imported(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    {
        let mut world = harness.world();
        let approved = world.entries.iter_mut().find(|e| e["id"] == 11).unwrap();
        approved["is_locked"] = json!(true);
        approved["locked_reason"] = json!("Item Approved");
    }
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    let lock = find(&findings, "time_entry", |f| {
        f.aggregate_key == Some(json!({"field": "is_locked"}))
    });
    assert_eq!(class(lock), ("known", Some("not_imported")));
    assert_eq!(summary.unexplained, 0);
}

/// Harvest's archive and period locks have no Horae counterpart, so they
/// are not compared and leave no permanent not_imported line.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_archive_or_period_lock_is_not_compared(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    {
        let mut world = harness.world();
        for (id, reason) in [
            (11, "Item Archived"),
            (12, "Item Locked for this Time Period"),
        ] {
            let locked = world.entries.iter_mut().find(|e| e["id"] == id).unwrap();
            locked["is_locked"] = json!(true);
            locked["locked_reason"] = json!(reason);
        }
    }
    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded", "{:?}", summary.error);
    assert!(
        findings.iter().all(|f| f.entity != "time_entry"),
        "{findings:#?}"
    );
    assert_eq!(summary.unexplained, 0);
}

/// With the mirror on, Horae's data stands for the last pass, not the
/// import: a change Harvest made between the import and the pass is
/// compared (a pass applied it, or failed to), and only one after the pass's
/// watermarks is in flight.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn under_the_mirror_the_pass_watermarks_are_the_snapshot(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let now = Utc::now();
    let (between, pass, after) = (
        now + Duration::seconds(5),
        now + Duration::seconds(60),
        now + Duration::seconds(120),
    );
    mirror_on(&harness, pass).await;
    {
        let mut world = harness.world();
        for (id, at) in [(11, between), (12, after)] {
            let changed = world.entries.iter_mut().find(|e| e["id"] == id).unwrap();
            changed["notes"] = json!("changed in Harvest");
            changed["updated_at"] = json!(at.to_rfc3339());
        }
    }

    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(summary.status, "succeeded", "{:?}", summary.error);
    assert_eq!(
        summary.snapshot_at.map(|at| at.timestamp()),
        Some(pass.timestamp())
    );
    let applied = find(&findings, "time_entry", |f| f.harvest_id == Some(11));
    assert_eq!(class(applied), ("different", None));
    assert_eq!(field(applied, "notes"), ("changed in Harvest", "entry 11"));
    let late = find(&findings, "time_entry", |f| f.harvest_id == Some(12));
    assert_eq!(class(late), ("known", Some("in_flight")));
}

/// Turns the mirror on with every compared step's watermark, and its last
/// pass, at `pass`.
async fn mirror_on(harness: &Harness, pass: chrono::DateTime<Utc>) {
    let marks: serde_json::Map<String, Value> = MIRRORED_ENTITIES
        .iter()
        .map(|entity| ((*entity).to_owned(), json!(pass.to_rfc3339())))
        .collect();
    sqlx::query!(
        "UPDATE harvest_credentials SET synced_watermark = $2 WHERE org_id = $1",
        harness.org,
        Value::Object(marks),
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO harvest_mirrors (id, org_id, state, authority_id, enabled_at, last_success_at)
         VALUES ($1, $2, 'on', $2, $3, $3)",
        Uuid::now_v7(),
        harness.org,
        pass as chrono::DateTime<Utc>,
    )
    .execute(&harness.pool)
    .await
    .unwrap();
}

/// A mirror turned off, imported over and turned on again keeps its old
/// marks until its next pass. The snapshot stays at the import, so a wrong
/// value on a record the import applied is still a difference.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_reenabled_mirror_s_old_marks_do_not_hide_the_import(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let now = Utc::now();
    mirror_on(&harness, now - Duration::days(1)).await;
    harness
        .world()
        .entries
        .iter_mut()
        .find(|e| e["id"] == 11)
        .unwrap()["updated_at"] = json!((now - Duration::hours(1)).to_rfc3339());
    let entry = harness.horae_entry(11).await;
    sqlx::query!(
        "UPDATE time_entries SET notes = 'wrong in Horae' WHERE id = $1",
        entry
    )
    .execute(&harness.pool)
    .await
    .unwrap();

    let (summary, findings) = harness.run(ParityMonths::Nightly).await;
    assert!(
        summary
            .snapshot_at
            .is_some_and(|at| at > now - Duration::days(1))
    );
    let record = find(&findings, "time_entry", |f| f.harvest_id == Some(11));
    assert_eq!(class(record), ("different", None));
    assert_eq!(field(record, "notes"), ("entry 11", "wrong in Horae"));
}

/// A Horae membership between a Harvest project and person that Harvest has
/// no assignment for is extra.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_membership_harvest_does_not_assign_is_extra(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    harness
        .world()
        .user_assignments
        .retain(|assignment| assignment["id"] != 40);

    let (_, findings) = harness.run(ParityMonths::Nightly).await;
    let extra = find(&findings, "user_assignment", |f| {
        f.aggregate_key == Some(json!({"project": 2, "person": 4}))
    });
    assert_eq!(class(extra), ("extra_in_horae", None));
}

/// A replay as a mirror pass stores it (research R-12).
async fn stage(
    pool: &PgPool,
    org: Uuid,
    harvest_id: i64,
    outcome: &str,
    rule: Option<horae_core::parity::Rule>,
    code: Option<&str>,
    fields: &[horae_core::parity::FieldDiff],
) {
    let pattern_fields: &[horae_core::parity::FieldDiff] =
        if outcome == "refused" { &[] } else { fields };
    let pattern = horae_core::parity::OperationPattern {
        action: "update",
        outcome,
        rule,
        code,
        fields: pattern_fields,
        treated_as_active: true,
    }
    .fingerprint();
    sqlx::query!(
        "INSERT INTO harvest_operation_replays
           (id, org_id, action, outcome, rule, code, harvest_id, fields, pattern,
            treated_as_active)
         VALUES ($1, $2, 'update', $3, $4, $5, $6, $7, $8, true)",
        Uuid::now_v7(),
        org,
        outcome,
        rule.map(horae_core::parity::Rule::as_str),
        code,
        harvest_id,
        serde_json::to_value(fields).unwrap(),
        pattern.as_slice(),
    )
    .execute(pool)
    .await
    .unwrap();
}

/// A parity run with nothing but the staged replays: no Harvest records.
async fn store_run(pool: &PgPool, org: Uuid) -> Uuid {
    let snapshot = Snapshot {
        at: Utc::now(),
        import_job_id: Uuid::now_v7(),
    };
    let run_id = store::start(pool, org, Uuid::now_v7(), snapshot, ParityMonths::Nightly)
        .await
        .unwrap();
    let meta = RunMeta {
        snapshot_at: snapshot.at,
        months: Vec::new(),
        weeks: Vec::new(),
        harvest_rounding: "unknown".into(),
        horae_rounding: "off".into(),
        harvest_account_id: "900001".into(),
        harvest_role: None,
    };
    store::finish(pool, org, run_id, &Comparison::default(), &meta)
        .await
        .unwrap();
    run_id
}

async fn bare_org(pool: &PgPool) -> Uuid {
    let org = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO organizations (id, name) VALUES ($1, 'Replays')",
        org
    )
    .execute(pool)
    .await
    .unwrap();
    org
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn replays_become_one_confirmed_finding_per_pattern(pool: PgPool) {
    use horae_core::parity::{FieldDiff, Rule};
    let org = bare_org(&pool).await;
    let daily = "conflict: Daily hours cannot exceed 240.";
    let refusal = [FieldDiff::new("outcome", "accepted", daily)];
    for id in 1..=3 {
        stage(&pool, org, id, "refused", None, Some(daily), &refusal).await;
    }
    let billable = [FieldDiff::new("billable", "true", "false")];
    stage(&pool, org, 4, "different", None, None, &billable).await;
    let locked = format!("conflict: {}", crate::ops::time::APPROVAL_COVERAGE);
    let lock = [FieldDiff::new("outcome", "accepted", &locked)];
    stage(
        &pool,
        org,
        5,
        "refused",
        Some(Rule::ApprovalLock),
        Some(&locked),
        &lock,
    )
    .await;
    stage(&pool, org, 6, "equal", None, None, &[]).await;
    stage(
        &pool,
        org,
        7,
        "skipped",
        None,
        Some("nothing the operation edits changed"),
        &[],
    )
    .await;

    let run_id = store_run(&pool, org).await;
    let summary = store::runs(&pool, org, Some(run_id), None, 1)
        .await
        .unwrap()
        .remove(0);
    let counts = &summary.counts["operations"];
    assert_eq!(
        (
            counts.equal,
            counts.different,
            counts.refused,
            counts.skipped
        ),
        (1, 1, 3, 1)
    );
    assert_eq!(counts.known.get("approval_lock"), Some(&1));
    // Two unexplained patterns at once: no second run needed.
    assert_eq!((summary.unexplained, summary.pending), (2, 0));

    let findings = store::findings(&pool, org, run_id).await.unwrap();
    assert_eq!(findings.len(), 3, "{findings:#?}");
    let refused = find(&findings, "time_entry", |f| f.class == "refused");
    assert!(refused.confirmed);
    let key = refused.aggregate_key.as_ref().unwrap();
    assert_eq!(key["replays"], 3);
    assert_eq!(key["code"], daily);
    assert_eq!(key["treated_as_active"], true);
    assert_eq!(key["sample"].as_array().unwrap().len(), 3);
    let known = find(&findings, "time_entry", |f| f.class == "known");
    assert_eq!(class(known), ("known", Some("approval_lock")));
    assert!(!known.confirmed);
    let different = find(&findings, "time_entry", |f| f.class == "different");
    assert_eq!(field(different, "billable"), ("true", "false"));

    // The CSV lists each replay behind a pattern, and each skipped one with why.
    let mut conn = pool.acquire().await.unwrap();
    let rows = store::findings_per_record(&mut conn, org, run_id)
        .await
        .unwrap();
    let mut ids: Vec<_> = rows.iter().filter_map(|row| row.harvest_id).collect();
    ids.sort_unstable();
    assert_eq!(ids, [1, 2, 3, 4, 5, 7]);
    let skipped = rows.iter().find(|row| row.class == "skipped").unwrap();
    assert_eq!(skipped.harvest_id, Some(7));
    assert_eq!(
        skipped.aggregate_key.as_ref().unwrap()["code"],
        "nothing the operation edits changed"
    );
    assert!(
        rows.iter()
            .all(|row| row.aggregate_key.as_ref().unwrap().get("sample").is_none())
    );

    // The next run takes only what was replayed since.
    stage(&pool, org, 8, "refused", None, Some(daily), &refusal).await;
    let next = store_run(&pool, org).await;
    let findings = store::findings(&pool, org, next).await.unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].aggregate_key.as_ref().unwrap()["replays"], 1);
    assert_eq!(findings[0].first_seen_run_id, run_id);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_failed_run_leaves_the_replays_for_the_next(pool: PgPool) {
    let org = bare_org(&pool).await;
    stage(&pool, org, 1, "equal", None, None, &[]).await;
    let snapshot = Snapshot {
        at: Utc::now(),
        import_job_id: Uuid::now_v7(),
    };
    let failed = store::start(&pool, org, Uuid::now_v7(), snapshot, ParityMonths::Nightly)
        .await
        .unwrap();
    store::fail(&pool, org, failed, "Harvest was down")
        .await
        .unwrap();
    let run_id = store_run(&pool, org).await;
    let summary = store::runs(&pool, org, Some(run_id), None, 1)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(summary.counts["operations"].equal, 1);
}

mod differences;
mod in_flight;
mod planted;
mod review2;
mod review3;
