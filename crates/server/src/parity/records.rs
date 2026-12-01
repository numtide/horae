//! Layer 1: every record, paired by Harvest id through the import's
//! provenance and compared field by field (FR-028). Fields the importer does
//! not carry yet are compared too, each as its own known finding
//! (`not_imported`), so the gaps stay visible without hiding a real
//! difference.

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::NaiveDate;
use horae_core::importers::harvest::types::EntityType;
use horae_core::parity::{Facts, FieldDiff, Outcome, diff_fields};
use uuid::Uuid;

use super::harvest::Records;
use super::{Comparison, Ids, Provenance, Scope, cents, minutes, money_text};
use crate::ops::Tx;

/// Text for an optional value; absent is empty.
fn opt<T: ToString>(value: Option<T>) -> String {
    value.map(|value| value.to_string()).unwrap_or_default()
}

fn trimmed(value: Option<&str>) -> String {
    value.unwrap_or_default().trim().to_owned()
}

fn money(value: Option<i64>) -> String {
    value.map(money_text).unwrap_or_default()
}

/// Compares every record; returns the days of entries deleted in Harvest
/// since the snapshot, which make their aggregates stale.
pub(super) async fn compare(
    tx: &mut Tx,
    org_id: Uuid,
    scope: &Scope,
    harvest: &Records,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<BTreeSet<NaiveDate>> {
    people(tx, org_id, scope, harvest, provenance, out).await?;
    clients(tx, org_id, scope, harvest, provenance, out).await?;
    projects(tx, org_id, scope, harvest, provenance, out).await?;
    tasks(tx, org_id, scope, harvest, provenance, out).await?;
    task_assignments(tx, org_id, scope, harvest, provenance, out).await?;
    user_assignments(tx, org_id, scope, harvest, provenance, out).await?;
    time_entries(tx, org_id, scope, harvest, provenance, out).await
}

/// Missing in Horae, or a Horae record Harvest no longer has, with the
/// in-flight rule when Harvest changed it after the snapshot.
fn unpaired(
    out: &mut Comparison,
    entity: &'static str,
    ids: Ids,
    outcome: Outcome,
    in_flight: bool,
) {
    out.add(
        horae_core::parity::Layer::Records,
        entity,
        ids,
        outcome,
        Facts {
            in_flight,
            ..Facts::default()
        },
    );
}

/// Horae records of a kind that no Harvest record paired with.
fn extras(
    out: &mut Comparison,
    entity: &'static str,
    horae: impl IntoIterator<Item = Uuid>,
    paired: &HashSet<Uuid>,
    provenance: &Provenance,
) {
    for id in horae {
        if !paired.contains(&id) {
            unpaired(
                out,
                entity,
                Ids {
                    harvest_id: provenance.harvest(id),
                    horae_id: Some(id),
                    key: None,
                },
                Outcome::ExtraInHorae,
                false,
            );
        }
    }
}

async fn people(
    tx: &mut Tx,
    org_id: Uuid,
    scope: &Scope,
    harvest: &Records,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<()> {
    let rows = sqlx::query!(
        "SELECT id, email, name, active, timezone, billable_rate_cents, cost_rate_cents
           FROM users WHERE org_id = $1",
        org_id
    )
    .fetch_all(&mut **tx)
    .await?;
    let horae: HashMap<Uuid, _> = rows.into_iter().map(|row| (row.id, row)).collect();
    let mut paired = HashSet::new();
    for user in &harvest.users {
        let in_flight = scope.changed_after_snapshot(user.updated_at);
        let mut ids = Ids {
            harvest_id: Some(user.id),
            ..Ids::default()
        };
        let Some(row) = provenance
            .horae(EntityType::Person, user.id)
            .and_then(|id| horae.get(&id))
        else {
            unpaired(out, "person", ids, Outcome::MissingInHorae, in_flight);
            continue;
        };
        paired.insert(row.id);
        ids.horae_id = Some(row.id);
        let fields = diff_fields([
            ("name", user.full_name(), row.name.trim().to_owned()),
            (
                "email",
                trimmed(user.email.as_deref()).to_lowercase(),
                row.email.trim().to_lowercase(),
            ),
            ("active", user.is_active.to_string(), row.active.to_string()),
        ]);
        let not_imported = diff_fields([
            (
                "timezone",
                opt(user.timezone.as_ref()),
                opt(row.timezone.as_ref()),
            ),
            (
                "default_hourly_rate",
                money(user.default_hourly_rate.as_ref().and_then(cents)),
                money(row.billable_rate_cents),
            ),
            (
                "cost_rate",
                money(user.cost_rate.as_ref().and_then(cents)),
                money(row.cost_rate_cents),
            ),
        ])
        .into_iter()
        .map(|field| {
            let changes_amount = field.field == "default_hourly_rate";
            (field, changes_amount)
        })
        .collect();
        out.add_record(
            "person",
            ids,
            fields,
            not_imported,
            Facts {
                in_flight,
                ..Facts::default()
            },
        );
    }
    extras(out, "person", horae.into_keys(), &paired, provenance);
    Ok(())
}

async fn clients(
    tx: &mut Tx,
    org_id: Uuid,
    scope: &Scope,
    harvest: &Records,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<()> {
    let rows = sqlx::query!(
        "SELECT id, name, currency, address, active FROM clients WHERE org_id = $1",
        org_id
    )
    .fetch_all(&mut **tx)
    .await?;
    let horae: HashMap<Uuid, _> = rows.into_iter().map(|row| (row.id, row)).collect();
    let mut paired = HashSet::new();
    for client in &harvest.clients {
        let in_flight = scope.changed_after_snapshot(client.updated_at);
        let mut ids = Ids {
            harvest_id: Some(client.id),
            ..Ids::default()
        };
        let Some(row) = provenance
            .horae(EntityType::Client, client.id)
            .and_then(|id| horae.get(&id))
        else {
            unpaired(out, "client", ids, Outcome::MissingInHorae, in_flight);
            continue;
        };
        paired.insert(row.id);
        ids.horae_id = Some(row.id);
        let fields = diff_fields([
            (
                "name",
                client.name.trim().to_owned(),
                row.name.trim().to_owned(),
            ),
            (
                "currency",
                trimmed(client.currency.as_deref()).to_uppercase(),
                row.currency.trim().to_uppercase(),
            ),
            (
                "active",
                client.is_active.to_string(),
                row.active.to_string(),
            ),
            (
                "address",
                trimmed(client.address.as_deref()),
                trimmed(row.address.as_deref()),
            ),
        ]);
        out.add_record(
            "client",
            ids,
            fields,
            Vec::new(),
            Facts {
                in_flight,
                ..Facts::default()
            },
        );
    }
    extras(out, "client", horae.into_keys(), &paired, provenance);
    Ok(())
}

/// Harvest's `budget_by` in Horae's terms.
fn budget_kind(budget_by: Option<&str>) -> String {
    match budget_by {
        Some("project" | "task" | "person") => "hours",
        Some("project_cost" | "task_fees") => "amount",
        Some("none") | None => "none",
        Some(other) => other,
    }
    .to_owned()
}

async fn projects(
    tx: &mut Tx,
    org_id: Uuid,
    scope: &Scope,
    harvest: &Records,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<()> {
    let rows = sqlx::query!(
        r#"SELECT p.id, p.client_id, p.name, p.code, p.active,
                  p.project_type::text AS "project_type!", p.budget_kind::text AS "budget_kind!",
                  p.budget_minutes, ps.fee_amount_cents
             FROM projects p LEFT JOIN project_settings ps ON ps.project_id = p.id
            WHERE p.org_id = $1"#,
        org_id
    )
    .fetch_all(&mut **tx)
    .await?;
    let horae: HashMap<Uuid, _> = rows.into_iter().map(|row| (row.id, row)).collect();
    let mut paired = HashSet::new();
    for project in &harvest.projects {
        let in_flight = scope.changed_after_snapshot(project.updated_at);
        let mut ids = Ids {
            harvest_id: Some(project.id),
            ..Ids::default()
        };
        let Some(row) = provenance
            .horae(EntityType::Project, project.id)
            .and_then(|id| horae.get(&id))
        else {
            unpaired(out, "project", ids, Outcome::MissingInHorae, in_flight);
            continue;
        };
        paired.insert(row.id);
        ids.horae_id = Some(row.id);
        let fields = diff_fields([
            (
                "client",
                project.client.id.to_string(),
                provenance.reference(Some(row.client_id)),
            ),
            (
                "name",
                project.name.trim().to_owned(),
                row.name.trim().to_owned(),
            ),
            (
                "code",
                trimmed(project.code.as_deref()),
                trimmed(row.code.as_deref()),
            ),
            (
                "active",
                project.is_active.to_string(),
                row.active.to_string(),
            ),
        ]);
        let budget_hours = (budget_kind(project.budget_by.as_deref()) == "hours")
            .then(|| project.budget.as_ref().and_then(minutes))
            .flatten();
        let not_imported = [
            (
                diff_fields([(
                    "billable",
                    project.is_billable.to_string(),
                    (row.project_type != "non_billable").to_string(),
                )]),
                true,
            ),
            (
                diff_fields([(
                    "fixed_fee",
                    project.is_fixed_fee.to_string(),
                    (row.project_type == "fixed_fee").to_string(),
                )]),
                true,
            ),
            (
                diff_fields([(
                    "fee",
                    money(
                        project
                            .is_fixed_fee
                            .then(|| project.fee.as_ref().and_then(cents))
                            .flatten(),
                    ),
                    money(row.fee_amount_cents),
                )]),
                true,
            ),
            (
                diff_fields([
                    (
                        "budget_by",
                        budget_kind(project.budget_by.as_deref()),
                        row.budget_kind.clone(),
                    ),
                    ("budget", opt(budget_hours), opt(row.budget_minutes)),
                ]),
                false,
            ),
        ]
        .into_iter()
        .flat_map(|(fields, changes_amount)| {
            fields.into_iter().map(move |field| (field, changes_amount))
        })
        .collect();
        out.add_record(
            "project",
            ids,
            fields,
            not_imported,
            Facts {
                in_flight,
                ..Facts::default()
            },
        );
    }
    extras(out, "project", horae.into_keys(), &paired, provenance);
    Ok(())
}

async fn tasks(
    tx: &mut Tx,
    org_id: Uuid,
    scope: &Scope,
    harvest: &Records,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<()> {
    let rows = sqlx::query!(
        "SELECT id, name, billable_default, default_rate_cents, active FROM tasks WHERE org_id = $1",
        org_id
    )
    .fetch_all(&mut **tx)
    .await?;
    let horae: HashMap<Uuid, _> = rows.into_iter().map(|row| (row.id, row)).collect();
    let mut paired = HashSet::new();
    for task in &harvest.tasks {
        let in_flight = scope.changed_after_snapshot(task.updated_at);
        let mut ids = Ids {
            harvest_id: Some(task.id),
            ..Ids::default()
        };
        let Some(row) = provenance
            .horae(EntityType::Task, task.id)
            .and_then(|id| horae.get(&id))
        else {
            unpaired(out, "task", ids, Outcome::MissingInHorae, in_flight);
            continue;
        };
        paired.insert(row.id);
        ids.horae_id = Some(row.id);
        // Horae keeps no zero template rate (spec 026).
        let rate = task
            .default_hourly_rate
            .as_ref()
            .and_then(cents)
            .filter(|rate| *rate > 0);
        let fields = diff_fields([
            (
                "name",
                task.name.trim().to_owned(),
                row.name.trim().to_owned(),
            ),
            (
                "billable",
                task.billable_by_default.to_string(),
                row.billable_default.to_string(),
            ),
            ("default_rate", money(rate), money(row.default_rate_cents)),
            ("active", task.is_active.to_string(), row.active.to_string()),
        ]);
        out.add_record(
            "task",
            ids,
            fields,
            Vec::new(),
            Facts {
                in_flight,
                ..Facts::default()
            },
        );
    }
    extras(out, "task", horae.into_keys(), &paired, provenance);
    Ok(())
}

/// The rate Harvest bills a task on a project at, by the project's
/// `bill_by`: the project's rate, the task assignment's, none for a
/// project billed by nothing. `None` for billing by person, which Horae
/// cannot represent (counted apart).
fn harvest_task_rate(
    bill_by: Option<&str>,
    project_rate: Option<&serde_json::Number>,
    assignment_rate: Option<&serde_json::Number>,
) -> Option<String> {
    match bill_by {
        Some("Project") => Some(money(project_rate.and_then(cents))),
        Some("Tasks") => Some(money(assignment_rate.and_then(cents))),
        Some("People") => None,
        _ => Some(String::new()),
    }
}

async fn task_assignments(
    tx: &mut Tx,
    org_id: Uuid,
    scope: &Scope,
    harvest: &Records,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<()> {
    // The rate the project's entries resolve to, before any per-person rate:
    // what `resolve_project_rate` gives for the link alone.
    let rows = sqlx::query!(
        r#"SELECT pt.project_id, pt.task_id, pt.billable, pt.active,
                  resolve_project_rate(ps.rate_mode, pt.rate_cents, NULL, p.rate_cents, NULL,
                    CASE WHEN p.currency = c.currency THEN c.default_rate_cents END) AS rate_cents
             FROM project_tasks pt
             JOIN projects p ON p.id = pt.project_id
             JOIN clients c ON c.id = p.client_id
             LEFT JOIN project_settings ps ON ps.project_id = p.id
            WHERE p.org_id = $1"#,
        org_id
    )
    .fetch_all(&mut **tx)
    .await?;
    let horae: HashMap<(Uuid, Uuid), _> = rows
        .into_iter()
        .map(|row| ((row.project_id, row.task_id), row))
        .collect();
    let projects: HashMap<i64, _> = harvest.projects.iter().map(|p| (p.id, p)).collect();
    let worked: HashSet<(i64, i64)> = harvest
        .entries
        .iter()
        .map(|entry| (entry.project.id, entry.task.id))
        .collect();
    let mut paired = HashSet::new();
    for assignment in &harvest.task_assignments {
        let project = projects.get(&assignment.project.id);
        let in_flight = scope.changed_after_snapshot(assignment.updated_at)
            || project.is_some_and(|project| scope.changed_after_snapshot(project.updated_at));
        let facts = Facts {
            in_flight,
            ..Facts::default()
        };
        let ids = Ids {
            harvest_id: Some(assignment.id),
            ..Ids::default()
        };
        let key = provenance
            .horae(EntityType::Project, assignment.project.id)
            .zip(provenance.horae(EntityType::Task, assignment.task.id));
        let Some(row) = key.and_then(|key| horae.get(&key)) else {
            if worked.contains(&(assignment.project.id, assignment.task.id)) {
                unpaired(
                    out,
                    "task_assignment",
                    ids,
                    Outcome::MissingInHorae,
                    in_flight,
                );
            } else {
                // The importer links tasks to projects from time entries
                // only, so an unused assignment never arrives.
                out.add_record(
                    "task_assignment",
                    ids,
                    Vec::new(),
                    vec![(FieldDiff::new("assignment", "present", ""), false)],
                    facts,
                );
            }
            continue;
        };
        paired.insert((row.project_id, row.task_id));
        let mut fields = vec![
            (
                "billable",
                opt(assignment.billable),
                row.billable.to_string(),
            ),
            (
                "active",
                assignment.is_active.to_string(),
                row.active.to_string(),
            ),
        ];
        let bill_by = project.and_then(|project| project.bill_by.as_deref());
        if let Some(rate) = harvest_task_rate(
            bill_by,
            project.and_then(|project| project.hourly_rate.as_ref()),
            assignment.hourly_rate.as_ref(),
        ) {
            fields.push(("rate", rate, money(row.rate_cents)));
        }
        let ids = Ids {
            horae_id: None,
            key: Some(serde_json::json!({
                "project": assignment.project.id,
                "task": assignment.task.id,
            })),
            ..ids
        };
        out.add_record(
            "task_assignment",
            ids,
            diff_fields(fields),
            Vec::new(),
            facts,
        );
    }
    for ((project_id, task_id), _) in horae {
        if !paired.contains(&(project_id, task_id))
            && provenance.harvest(project_id).is_some()
            && provenance.harvest(task_id).is_some()
        {
            unpaired(
                out,
                "task_assignment",
                Ids {
                    key: Some(serde_json::json!({
                        "project": provenance.harvest(project_id),
                        "task": provenance.harvest(task_id),
                    })),
                    ..Ids::default()
                },
                Outcome::ExtraInHorae,
                false,
            );
        }
    }
    Ok(())
}

async fn user_assignments(
    tx: &mut Tx,
    org_id: Uuid,
    scope: &Scope,
    harvest: &Records,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<()> {
    let managers: HashSet<(Uuid, Uuid)> = sqlx::query!(
        "SELECT project_id, manager_id FROM project_management_assignments WHERE org_id = $1",
        org_id
    )
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|row| (row.project_id, row.manager_id))
    .collect();
    let budgets: HashMap<(Uuid, Uuid), i64> = sqlx::query!(
        "SELECT project_id, user_id, budget_minutes FROM project_member_budgets WHERE org_id = $1",
        org_id
    )
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|row| ((row.project_id, row.user_id), row.budget_minutes))
    .collect();
    for assignment in &harvest.user_assignments {
        let ids = Ids {
            harvest_id: Some(assignment.id),
            key: Some(serde_json::json!({
                "project": assignment.project.id,
                "person": assignment.user.id,
            })),
            ..Ids::default()
        };
        let facts = Facts {
            in_flight: scope.changed_after_snapshot(assignment.updated_at),
            // A person's rate on a project billed by person is counted once
            // per run with the project (`billing_mode`).
            ..Facts::default()
        };
        let key = provenance
            .horae(EntityType::Project, assignment.project.id)
            .zip(provenance.horae(EntityType::Person, assignment.user.id));
        let Some(key) = key else {
            // The project or the person is itself missing, and reported.
            continue;
        };
        // Horae has no general project membership: what it models of an
        // assignment is a manager and a budget, and the importer carries
        // neither yet.
        let not_imported = diff_fields([
            (
                "project_manager",
                assignment.is_project_manager.to_string(),
                managers.contains(&key).to_string(),
            ),
            (
                "budget",
                opt(assignment.budget.as_ref().and_then(minutes)),
                opt(budgets.get(&key)),
            ),
        ])
        .into_iter()
        .map(|field| (field, false))
        .collect();
        out.add_record("user_assignment", ids, Vec::new(), not_imported, facts);
    }
    Ok(())
}

/// A Horae entry's approval as Harvest names it.
fn approval(state: &str) -> &'static str {
    match state {
        "approved" | "invoiced" => "approved",
        "submitted" => "submitted",
        _ => "unsubmitted",
    }
}

struct HoraeEntry {
    id: Uuid,
    spent_date: NaiveDate,
    user_id: Uuid,
    project_id: Uuid,
    task_id: Uuid,
    minutes: i32,
    billable: bool,
    notes: Option<String>,
    state: String,
    harvest_invoice_id: Option<i64>,
    rate_cents: Option<i64>,
}

/// Returns the days of Horae entries Harvest no longer lists.
async fn time_entries(
    tx: &mut Tx,
    org_id: Uuid,
    scope: &Scope,
    harvest: &Records,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<BTreeSet<NaiveDate>> {
    // The rate each entry bills at, resolved as the reports resolve it.
    let rows = sqlx::query_as!(
        HoraeEntry,
        r#"SELECT te.id, te.spent_date AS "spent_date: NaiveDate", te.user_id, te.project_id, te.task_id, te.minutes,
                  te.billable, te.notes, te.state::text AS "state!",
                  hi.harvest_invoice_id AS "harvest_invoice_id?",
                  CASE WHEN ps.project_id IS NULL OR p.project_type = 'time_and_materials'
                    THEN resolve_project_rate(ps.rate_mode, pt.rate_cents, a.rate_cents, p.rate_cents,
                      CASE WHEN ps.project_id IS NULL OR p.currency = o.default_currency THEN u.billable_rate_cents END,
                      CASE WHEN p.currency = c.currency THEN c.default_rate_cents END) END AS rate_cents
             FROM time_entries te
             JOIN projects p ON p.id = te.project_id
             JOIN clients c ON c.id = p.client_id
             JOIN users u ON u.id = te.user_id
             JOIN organizations o ON o.id = te.org_id
             LEFT JOIN project_settings ps ON ps.project_id = p.id
             LEFT JOIN project_tasks pt ON pt.project_id = te.project_id AND pt.task_id = te.task_id
             LEFT JOIN assignments a ON a.project_id = te.project_id AND a.user_id = te.user_id
             LEFT JOIN harvest_invoices hi ON hi.invoice_id = te.invoice_id
            WHERE te.org_id = $1"#,
        org_id
    )
    .fetch_all(&mut **tx)
    .await?;
    let horae: HashMap<Uuid, HoraeEntry> = rows.into_iter().map(|row| (row.id, row)).collect();
    let mut paired = HashSet::new();
    let by_person: &BTreeSet<i64> = &scope.by_person;
    for entry in &harvest.entries {
        // A running timer, or an entry changed or created after the
        // snapshot, is not compared.
        let in_flight = entry.is_running
            || scope.changed_after_snapshot(entry.updated_at)
            || scope.changed_after_snapshot(entry.created_at);
        let mut ids = Ids {
            harvest_id: Some(entry.id),
            ..Ids::default()
        };
        let Some(row) = provenance
            .horae(EntityType::TimeEntry, entry.id)
            .and_then(|id| horae.get(&id))
        else {
            unpaired(out, "time_entry", ids, Outcome::MissingInHorae, in_flight);
            continue;
        };
        paired.insert(row.id);
        ids.horae_id = Some(row.id);
        // Within half a minute is the importer's conversion, not a difference.
        let hours = crate::importers::harvest::decimal(&entry.hours);
        let harvest_minutes =
            if horae_core::parity::entry_minutes_match(&hours, i64::from(row.minutes)) {
                Some(i64::from(row.minutes))
            } else {
                minutes(&entry.hours)
            };
        let harvest_rate = entry
            .billable
            .then(|| entry.billable_rate.as_ref().and_then(cents))
            .flatten();
        let mut fields = vec![
            (
                "date",
                entry.spent_date.to_string(),
                row.spent_date.to_string(),
            ),
            (
                "person",
                entry.user.id.to_string(),
                provenance.reference(Some(row.user_id)),
            ),
            (
                "project",
                entry.project.id.to_string(),
                provenance.reference(Some(row.project_id)),
            ),
            (
                "task",
                entry.task.id.to_string(),
                provenance.reference(Some(row.task_id)),
            ),
            ("minutes", opt(harvest_minutes), row.minutes.to_string()),
            (
                "billable",
                entry.billable.to_string(),
                row.billable.to_string(),
            ),
            (
                "notes",
                trimmed(entry.notes.as_deref()),
                trimmed(row.notes.as_deref()),
            ),
            (
                "invoiced",
                entry.is_billed.to_string(),
                (row.state == "invoiced").to_string(),
            ),
            (
                "invoice",
                opt(entry.invoice.as_ref().map(|invoice| invoice.id)),
                opt(row.harvest_invoice_id),
            ),
        ];
        let person_rate = by_person.contains(&entry.project.id);
        if entry.billable && !person_rate {
            fields.push(("rate", money(harvest_rate), money(row.rate_cents)));
        }
        let not_imported = if scope.approvals {
            diff_fields([(
                "approval",
                opt(entry.approval_status.as_deref()),
                approval(&row.state).to_owned(),
            )])
            .into_iter()
            .map(|field| (field, false))
            .collect()
        } else {
            Vec::new()
        };
        out.add_record(
            "time_entry",
            ids,
            diff_fields(fields),
            not_imported,
            Facts {
                in_flight,
                ..Facts::default()
            },
        );
    }
    // Entries Harvest no longer lists were deleted there after the import:
    // their days' aggregates are stale.
    let deleted = horae
        .values()
        .filter(|row| !paired.contains(&row.id) && provenance.harvest(row.id).is_some())
        .map(|row| row.spent_date)
        .collect();
    extras(out, "time_entry", horae.into_keys(), &paired, provenance);
    Ok(deleted)
}
