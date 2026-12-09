//! Layer 1: every record, paired by Harvest id through the import's
//! provenance and compared field by field (FR-028). Fields the importer does
//! not carry yet are compared too, each as its own known finding
//! (`not_imported`), so the gaps stay visible without hiding a real
//! difference.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use horae_core::importers::harvest::types::EntityType;
use horae_core::invoice::line_amount_cents;
use horae_core::parity::{Facts, FieldDiff, Impact, Layer, Outcome, diff_fields};
use uuid::Uuid;

use super::harvest::Records;
use super::{Comparison, Ids, Line, Provenance, Scope, cents, minutes, money_text};
use horae_harvest::v2::ApiTimeEntry;

use crate::importers::harvest::billing::{self, ProjectBilling, RateWrite};
use crate::importers::harvest::zones;
use crate::models::harvest_parity::ParitySubject;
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

/// Horae's rate as compared with Harvest's. A project Harvest bills by
/// project or by nothing is Horae's project mode, where the importer
/// stores a rate Harvest leaves out as 0: that 0 is Harvest's missing rate.
fn horae_rate(horae: Option<i64>, harvest_missing: bool, bill_by: Option<&str>) -> String {
    let project_mode = !matches!(bill_by, Some("Tasks" | "People"));
    if project_mode && harvest_missing && horae == Some(0) {
        String::new()
    } else {
        money(horae)
    }
}

/// Compares every record; returns Horae's entries as the totals layer sums
/// them, and adds to `scope.touched` where Horae still holds entries that
/// changed in Harvest after the snapshot.
pub(super) async fn compare(
    tx: &mut Tx,
    org_id: Uuid,
    scope: &mut Scope,
    harvest: &Records,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<Vec<Line>> {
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

/// Horae records of a kind that no Harvest record paired with. One that
/// came from Harvest is gone there (`extra_in_horae`); one created in Horae
/// is counted per entity, since Harvest never had it.
fn extras(
    out: &mut Comparison,
    entity: &'static str,
    horae: impl IntoIterator<Item = (Uuid, Impact)>,
    paired: &HashSet<Uuid>,
    provenance: &Provenance,
) {
    for (id, impact) in horae {
        if paired.contains(&id) {
            continue;
        }
        if provenance.harvest(id).is_none() {
            out.created_in_horae(horae_core::parity::Layer::Records, entity);
        } else {
            unpaired(
                out,
                entity,
                Ids {
                    harvest_id: provenance.harvest(id),
                    horae_id: Some(id),
                    impact,
                    ..Ids::default()
                },
                Outcome::ExtraInHorae,
                false,
            );
        }
    }
}

/// Records worth no hours or money by themselves.
fn worthless(ids: impl IntoIterator<Item = Uuid>) -> impl Iterator<Item = (Uuid, Impact)> {
    ids.into_iter().map(|id| (id, Impact::default()))
}

/// The subject of a record known by its name alone.
fn named(name: &str) -> Option<ParitySubject> {
    Some(ParitySubject {
        name: Some(name.trim().to_owned()),
        ..ParitySubject::default()
    })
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
        r#"SELECT u.id, u.email, u.name, u.active, u.timezone, u.billable_rate_cents,
                  u.cost_rate_cents,
                  EXISTS(SELECT 1 FROM harvest_import_map m
                          WHERE m.org_id = u.org_id AND m.harvest_entity_type = 'person'
                            AND m.horae_id = u.id AND m.created_at = u.created_at) AS "created!"
             FROM users u WHERE u.org_id = $1"#,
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
            ids.subject = named(&user.full_name());
            unpaired(out, "person", ids, Outcome::MissingInHorae, in_flight);
            continue;
        };
        paired.insert(row.id);
        ids.horae_id = Some(row.id);
        // A person the import created follows Harvest's zone and rates
        // (D-024); an account it matched keeps its own, so there they stay
        // listed as not imported.
        let followed = [
            (
                "timezone",
                // As the importer stores it: the IANA name.
                opt(user.timezone.as_deref().map(|name| {
                    zones::iana(name).map_or_else(|| name.to_owned(), |zone| zone.name().to_owned())
                })),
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
        ];
        let mut fields = vec![
            ("name", user.full_name(), row.name.trim().to_owned()),
            ("active", user.is_active.to_string(), row.active.to_string()),
        ];
        let mut not_imported = Vec::new();
        if row.created {
            fields.extend(followed);
        } else {
            not_imported.extend(followed);
        }
        let fields = diff_fields(fields);
        let not_imported = diff_fields(not_imported)
            .into_iter()
            .map(|field| {
                let changes_amount = field.field == "default_hourly_rate";
                (field, changes_amount)
            })
            .collect::<Vec<_>>();
        // Once the account exists its email is Horae's, the one the person
        // signs in with (D-028): a finding of its own, so that it neither
        // hides nor joins a difference in the other fields.
        let email = diff_fields([(
            "email",
            trimmed(user.email.as_deref()).to_lowercase(),
            row.email.trim().to_lowercase(),
        )]);
        if !email.is_empty() {
            out.add(
                Layer::Records,
                "person",
                ids.clone(),
                Outcome::Different(email),
                Facts {
                    sign_in_email: true,
                    ..Facts::default()
                },
            );
            // Already counted: not an equal pair too.
            if fields.is_empty() && not_imported.is_empty() {
                continue;
            }
        }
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
    let horae = worthless(horae.into_keys());
    extras(out, "person", horae, &paired, provenance);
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
            ids.subject = named(&client.name);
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
    let horae = worthless(horae.into_keys());
    extras(out, "client", horae, &paired, provenance);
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
                  p.budget_minutes, p.budget_amount_cents, ps.fee_amount_cents,
                  ps.rate_mode AS "rate_mode?", p.rate_cents,
                  p.starts_on AS "starts_on: NaiveDate", p.ends_on AS "ends_on: NaiveDate",
                  COALESCE(ps.monthly_reset, false) AS "monthly_reset!",
                  -- The currency its time is priced in, as the reports price it.
                  CASE WHEN ps.project_id IS NULL THEN c.currency ELSE p.currency END AS "currency!"
             FROM projects p
             JOIN clients c ON c.id = p.client_id
             LEFT JOIN project_settings ps ON ps.project_id = p.id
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
        // A non-billable project is never fixed fee in Horae.
        let fixed_fee = billing::project_type(project) == "fixed_fee";
        let fee = fixed_fee
            .then(|| project.fee.as_ref().and_then(cents))
            .flatten();
        let Some(row) = provenance
            .horae(EntityType::Project, project.id)
            .and_then(|id| horae.get(&id))
        else {
            ids.impact = Impact {
                minutes: 0,
                cents: fee.unwrap_or_default().abs(),
                currency: trimmed(project.currency.as_deref()).to_uppercase(),
            };
            ids.subject = Some(ParitySubject {
                name: Some(project.name.trim().to_owned()),
                client: project.client.name.clone(),
                ..ParitySubject::default()
            });
            unpaired(out, "project", ids, Outcome::MissingInHorae, in_flight);
            continue;
        };
        paired.insert(row.id);
        ids.horae_id = Some(row.id);
        ids.impact.currency = row.currency.trim().to_uppercase();
        // How Harvest bills the project, as the importer carries it (#499).
        let billing = ProjectBilling::of(
            project.bill_by.as_deref(),
            project.hourly_rate.as_ref(),
            &mut Vec::new(),
        );
        let mut fields = vec![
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
            (
                "billable",
                project.is_billable.to_string(),
                (row.project_type != "non_billable").to_string(),
            ),
            (
                "fixed_fee",
                fixed_fee.to_string(),
                (row.project_type == "fixed_fee").to_string(),
            ),
            (
                "fee",
                money(fee),
                money(
                    (row.project_type == "fixed_fee")
                        .then_some(row.fee_amount_cents)
                        .flatten(),
                ),
            ),
            ("starts_on", opt(project.starts_on), opt(row.starts_on)),
            ("ends_on", opt(project.ends_on), opt(row.ends_on)),
            // It changes amounts: a project Harvest sends without one
            // differs rather than going unchecked.
            (
                "currency",
                project
                    .currency
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .to_uppercase(),
                row.currency.trim().to_uppercase(),
            ),
        ];
        if let Some(billing) = billing {
            fields.push((
                "rate_mode",
                billing.rate_mode.to_owned(),
                row.rate_mode.clone().unwrap_or_default(),
            ));
            if let RateWrite::Set(rate) = billing.rate {
                fields.push(("rate", money(rate), money(row.rate_cents)));
            }
        }
        let fields = diff_fields(fields);
        let kind = budget_kind(project.budget_by.as_deref());
        let budget_hours = (kind == "hours")
            .then(|| project.budget.as_ref().and_then(minutes))
            .flatten();
        let budget_amount = (kind == "amount")
            .then(|| project.cost_budget.as_ref().and_then(cents))
            .flatten();
        let not_imported = [(
            diff_fields([
                ("budget_by", kind, row.budget_kind.clone()),
                ("budget", opt(budget_hours), opt(row.budget_minutes)),
                (
                    "budget_amount",
                    money(budget_amount),
                    money(row.budget_amount_cents),
                ),
                (
                    "budget_is_monthly",
                    project.budget_is_monthly.to_string(),
                    row.monthly_reset.to_string(),
                ),
            ]),
            false,
        )]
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
    let horae = horae.into_values().map(|row| {
        let fee = (row.project_type == "fixed_fee")
            .then_some(row.fee_amount_cents)
            .flatten();
        let impact = Impact {
            minutes: 0,
            cents: fee.unwrap_or_default().abs(),
            currency: row.currency.trim().to_uppercase(),
        };
        (row.id, impact)
    });
    extras(out, "project", horae, &paired, provenance);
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
            ids.subject = named(&task.name);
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
    let horae = worthless(horae.into_keys());
    extras(out, "task", horae, &paired, provenance);
    Ok(())
}

/// The rate Harvest bills a task on a project at, by the project's
/// `bill_by`: the project's rate, the task assignment's, none for a
/// project billed by nothing. `None` for billing by person, where the rate
/// is the person's (compared on the user assignment and the entries).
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
            subject: Some(ParitySubject {
                project: assignment.project.name.clone(),
                task: assignment.task.name.clone(),
                ..ParitySubject::default()
            }),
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
                // Read as the mirror reads it.
                assignment.billable.unwrap_or(false).to_string(),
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
            let horae = horae_rate(row.rate_cents, rate.is_empty(), bill_by);
            fields.push(("rate", rate, horae));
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
    // Projects and people the import or the mirror created: there the
    // manager flag follows Harvest (`managers.rs`).
    let created: HashSet<Uuid> = sqlx::query_scalar!(
        r#"SELECT m.horae_id FROM harvest_import_map m
             LEFT JOIN projects p ON m.harvest_entity_type = 'project' AND p.id = m.horae_id
             LEFT JOIN users u ON m.harvest_entity_type = 'person' AND u.id = m.horae_id
            WHERE m.org_id = $1 AND m.created_at = COALESCE(p.created_at, u.created_at)"#,
        org_id
    )
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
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
    let members: HashMap<(Uuid, Uuid), Option<i64>> = sqlx::query!(
        "SELECT a.project_id, a.user_id, a.rate_cents
           FROM assignments a JOIN projects p ON p.id = a.project_id
          WHERE p.org_id = $1",
        org_id
    )
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|row| ((row.project_id, row.user_id), row.rate_cents))
    .collect();
    let by_person: HashSet<i64> = harvest
        .projects
        .iter()
        .filter(|project| project.bill_by.as_deref() == Some("People"))
        .map(|project| project.id)
        .collect();
    let default_rates: HashMap<i64, Option<&serde_json::Number>> = harvest
        .users
        .iter()
        .map(|user| (user.id, user.default_hourly_rate.as_ref()))
        .collect();
    // Who has time on which project, among the entries the importer takes.
    let worked: HashSet<(i64, i64)> = harvest
        .entries
        .iter()
        .filter(|entry| !super::negative_hours(entry))
        .map(|entry| (entry.project.id, entry.user.id))
        .collect();
    let assigned: HashSet<(i64, i64)> = harvest
        .user_assignments
        .iter()
        .map(|assignment| (assignment.project.id, assignment.user.id))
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
            ..Facts::default()
        };
        let key = provenance
            .horae(EntityType::Project, assignment.project.id)
            .zip(provenance.horae(EntityType::Person, assignment.user.id));
        let Some(key) = key else {
            // The project or the person is itself missing, and reported.
            continue;
        };
        // An active assignment is a membership at the person's rate on the
        // project, as the importer carries it (#499): the assignment's own
        // rate, or with default rates the person's on a project billed by
        // person. An inactive one is a membership only on a project billed
        // by person where the person has time, which Harvest still prices;
        // anywhere else it is none. The importer also requires that it
        // created the project; a project it matched by name or code can show
        // a `member` difference here, which a fresh import never has.
        let on_by_person = by_person.contains(&assignment.project.id);
        let member_expected = assignment.is_active
            || (on_by_person && worked.contains(&(assignment.project.id, assignment.user.id)));
        let member = members.get(&key);
        let mut fields = vec![(
            "member",
            member_expected.to_string(),
            member.is_some().to_string(),
        )];
        if member_expected {
            let rate = if !assignment.use_default_rates {
                Some(assignment.hourly_rate.as_ref())
            } else if on_by_person {
                Some(default_rates.get(&assignment.user.id).copied().flatten())
            } else {
                None
            };
            // A rate the importer cannot keep exactly is reported by it.
            if let (Some(Ok(rate)), Some(member)) = (rate.map(billing::rate), member) {
                fields.push(("rate", money(rate), money(*member)));
            }
        }
        // A manager, on a project and a person the import created; elsewhere
        // the manager stays Horae's. The importer does not carry the budget.
        let manager = (
            "project_manager",
            (assignment.is_active && assignment.is_project_manager).to_string(),
            managers.contains(&key).to_string(),
        );
        let mut not_imported = vec![(
            "budget",
            opt(assignment.budget.as_ref().and_then(minutes)),
            opt(budgets.get(&key)),
        )];
        if created.contains(&key.0) && created.contains(&key.1) {
            fields.push(manager);
        } else {
            not_imported.push(manager);
        }
        let not_imported = diff_fields(not_imported)
            .into_iter()
            .map(|field| (field, false))
            .collect();
        out.add_record(
            "user_assignment",
            ids,
            diff_fields(fields),
            not_imported,
            facts,
        );
    }
    // The importer makes memberships from user assignments only, so one
    // between a Harvest project and person with no assignment is extra.
    for (project_id, user_id) in members.keys() {
        let (Some(project), Some(person)) = (
            provenance.harvest(*project_id),
            provenance.harvest(*user_id),
        ) else {
            continue;
        };
        if !assigned.contains(&(project, person)) {
            unpaired(
                out,
                "user_assignment",
                Ids {
                    key: Some(serde_json::json!({ "project": project, "person": person })),
                    ..Ids::default()
                },
                Outcome::ExtraInHorae,
                false,
            );
        }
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
    client_id: Uuid,
    minutes: i32,
    billable: bool,
    notes: Option<String>,
    state: String,
    harvest_invoice_id: Option<i64>,
    rate_cents: Option<i64>,
    report_billable: bool,
    uninvoiced: bool,
    currency: String,
    effective_minutes: i64,
    cents: i64,
}

impl HoraeEntry {
    fn groups(&self, provenance: &Provenance) -> [String; 4] {
        [self.client_id, self.project_id, self.task_id, self.user_id]
            .map(|id| provenance.reference(Some(id)))
    }

    /// What the reports bill for it.
    fn worth(&self) -> i64 {
        if self.report_billable { self.cents } else { 0 }
    }
}

/// The minutes Harvest bills an entry for: its hours after the account's
/// rounding. Negative for a correction.
fn billed_minutes(entry: &ApiTimeEntry) -> i64 {
    let hours = entry.rounded_hours.as_ref().unwrap_or(&entry.hours);
    super::signed_minutes(hours).unwrap_or_default()
}

/// What Harvest bills for `minutes` of an entry: nothing on a fixed-fee
/// project, which bills its fee.
fn harvest_worth(entry: &ApiTimeEntry, scope: &Scope, minutes: i64, currency: &str) -> i64 {
    if !entry.billable || scope.fixed_fee.contains(&entry.project.id) {
        return 0;
    }
    let rate = entry.billable_rate.as_ref().and_then(cents).unwrap_or(0);
    i32::try_from(minutes)
        .ok()
        .and_then(|minutes| line_amount_cents(rate, minutes, currency).ok())
        .unwrap_or_default()
}

async fn time_entries(
    tx: &mut Tx,
    org_id: Uuid,
    scope: &mut Scope,
    harvest: &Records,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<Vec<Line>> {
    // Each entry as `ops::reports::time` and the uninvoiced view count it:
    // its rate resolved as they resolve it, its minutes after the
    // organization's rounding, whether each counts it, and its line amount.
    // The totals layer sums these to check that Horae's reports equal the sum
    // of their own lines (FR-031).
    let rows = sqlx::query_as!(
        HoraeEntry,
        r#"SELECT te.id, te.spent_date AS "spent_date: NaiveDate", te.user_id, te.project_id,
                  te.task_id, p.client_id, te.minutes, te.billable, te.notes,
                  te.state::text AS "state!",
                  hi.harvest_invoice_id AS "harvest_invoice_id?",
                  r.rate_cents,
                  (te.billable AND (te.state = 'invoiced' OR (p.project_type <> 'non_billable'
                    AND COALESCE(pt.billable, t.billable_default)))) AS "report_billable!",
                  (te.billable AND NOT te.is_running AND te.invoice_id IS NULL
                    AND te.state IN ('open', 'approved') AND te.spent_date <= $2
                    AND p.project_type <> 'non_billable'
                    AND (ps.project_id IS NULL OR p.project_type = 'time_and_materials')
                    AND COALESCE(pt.billable, t.billable_default)) AS "uninvoiced!",
                  r.currency AS "currency!",
                  r.minutes::bigint AS "effective_minutes!",
                  COALESCE(line.amount_cents,
                    line_amount_cents(COALESCE(r.rate_cents, 0), r.minutes, r.currency))::bigint AS "cents!"
             FROM time_entries te
             JOIN projects p ON p.id = te.project_id
             JOIN clients c ON c.id = p.client_id
             JOIN tasks t ON t.id = te.task_id
             JOIN users u ON u.id = te.user_id
             JOIN organizations o ON o.id = te.org_id
             LEFT JOIN project_settings ps ON ps.project_id = p.id
             LEFT JOIN project_tasks pt ON pt.project_id = te.project_id AND pt.task_id = te.task_id
             LEFT JOIN assignments a ON a.project_id = te.project_id AND a.user_id = te.user_id
             LEFT JOIN harvest_invoices hi ON hi.invoice_id = te.invoice_id
             LEFT JOIN invoices invoice ON invoice.id = te.invoice_id
             LEFT JOIN invoice_line_items line ON line.invoice_id = te.invoice_id AND line.time_entry_id = te.id
             CROSS JOIN LATERAL (SELECT
                  CASE WHEN ps.project_id IS NULL OR p.project_type = 'time_and_materials'
                    THEN resolve_project_rate(ps.rate_mode, pt.rate_cents, a.rate_cents, p.rate_cents,
                      CASE WHEN ps.project_id IS NULL OR p.currency = o.default_currency THEN u.billable_rate_cents END,
                      CASE WHEN p.currency = c.currency THEN c.default_rate_cents END) END AS rate_cents,
                  effective_minutes(te.minutes, te.rounded_minutes, o.round_minutes, o.round_dir) AS minutes,
                  COALESCE(invoice.currency,
                    CASE WHEN ps.project_id IS NULL THEN c.currency ELSE p.currency END) AS currency) r
            WHERE te.org_id = $1"#,
        org_id,
        scope.today as NaiveDate,
    )
    .fetch_all(&mut **tx)
    .await?;
    let horae: HashMap<Uuid, HoraeEntry> = rows.into_iter().map(|row| (row.id, row)).collect();
    let mut paired = HashSet::new();
    let bill_by: HashMap<i64, Option<&str>> = harvest
        .projects
        .iter()
        .map(|project| (project.id, project.bill_by.as_deref()))
        .collect();
    let currencies: HashMap<i64, String> = harvest
        .projects
        .iter()
        .map(|project| {
            let currency = trimmed(project.currency.as_deref()).to_uppercase();
            (project.id, currency)
        })
        .collect();
    let mut touched = Vec::new();
    // A running timer, or an entry changed or created after the snapshot, is
    // not compared.
    let in_flight_of = |entry: &ApiTimeEntry| {
        entry.is_running
            || scope.changed_after_snapshot(entry.updated_at)
            || scope.changed_after_snapshot(entry.created_at)
    };
    // A correction is compared within its original: Horae's entry holds the
    // net of both, so Harvest's side is their minutes summed.
    let mut corrected: HashMap<Uuid, (i64, bool)> = HashMap::new();
    // What those corrections take off the minutes Harvest bills.
    let mut corrected_billed: HashMap<Uuid, i64> = HashMap::new();
    for entry in &harvest.entries {
        if provenance.is_correction(entry.id)
            && let Some(id) = provenance.horae(EntityType::TimeEntry, entry.id)
        {
            let (sum, in_flight) = corrected.entry(id).or_default();
            *sum += super::signed_minutes(&entry.hours).unwrap_or_default();
            *in_flight |= in_flight_of(entry);
            *corrected_billed.entry(id).or_default() += billed_minutes(entry);
        }
    }
    for entry in &harvest.entries {
        let in_flight = in_flight_of(entry);
        let mut ids = Ids {
            harvest_id: Some(entry.id),
            ..Ids::default()
        };
        let mapped = provenance.horae(EntityType::TimeEntry, entry.id);
        if provenance.is_correction(entry.id) {
            paired.extend(mapped);
            continue;
        }
        let Some(row) = mapped.and_then(|id| horae.get(&id)) else {
            if super::negative_hours(entry) {
                // The importer refuses negative hours: known, summed per run.
                let hours = crate::importers::harvest::decimal(&entry.hours);
                let field = FieldDiff::new("negative_hours", hours, "");
                out.add_not_imported(Layer::Records, "time_entry", &[(field, true)]);
            } else {
                let minutes = minutes(&entry.hours).unwrap_or_default();
                let currency = currencies
                    .get(&entry.project.id)
                    .cloned()
                    .unwrap_or_default();
                ids.impact = Impact {
                    minutes,
                    cents: harvest_worth(entry, scope, billed_minutes(entry), &currency),
                    currency,
                };
                ids.subject = Some(ParitySubject {
                    person: entry.user.name.clone(),
                    project: entry.project.name.clone(),
                    task: entry.task.name.clone(),
                    date: Some(entry.spent_date),
                    ..ParitySubject::default()
                });
                unpaired(out, "time_entry", ids, Outcome::MissingInHorae, in_flight);
            }
            continue;
        };
        paired.insert(row.id);
        ids.horae_id = Some(row.id);
        let correction = corrected.get(&row.id).copied();
        let in_flight = in_flight || correction.is_some_and(|(_, in_flight)| in_flight);
        if in_flight {
            // Where Horae still holds it, before Harvest's change.
            touched.push(row.id);
        }
        // Within half a minute is the importer's conversion, not a difference.
        let hours = crate::importers::harvest::decimal(&entry.hours);
        let harvest_minutes = match correction {
            // Each entry converted as the importer does, then netted.
            Some((sum, _)) => minutes(&entry.hours).map(|minutes| minutes + sum),
            None if horae_core::parity::entry_minutes_match(&hours, i64::from(row.minutes)) => {
                Some(i64::from(row.minutes))
            }
            None => minutes(&entry.hours),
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
        ];
        if scope.invoices {
            fields.push((
                "invoice",
                opt(entry.invoice.as_ref().map(|invoice| invoice.id)),
                opt(row.harvest_invoice_id),
            ));
        }
        // A fixed-fee project bills its fee, not its time: Harvest keeps an
        // hourly rate on the entry that nothing prices, Horae none.
        if entry.billable && !scope.fixed_fee.contains(&entry.project.id) {
            let bill_by = bill_by.get(&entry.project.id).copied().flatten();
            let horae = horae_rate(row.rate_cents, harvest_rate.is_none(), bill_by);
            fields.push(("rate", money(harvest_rate), horae));
        }
        // Horae keeps no lock of its own: an entry is locked while its state
        // holds it, as the Harvest-compatible API reports it. Harvest locks
        // approved entries too, and the importer carries no approvals. Its
        // archive and period locks have no Horae counterpart, so such an
        // entry's lock is not compared.
        let mut not_imported = Vec::new();
        let modelled = entry
            .locked_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("Invoiced") || reason.contains("Approved"));
        if !entry.is_locked || modelled {
            not_imported.push((
                "is_locked",
                entry.is_locked.to_string(),
                matches!(row.state.as_str(), "submitted" | "approved" | "invoiced").to_string(),
            ));
        }
        if scope.approvals {
            not_imported.push((
                "approval",
                opt(entry.approval_status.as_deref()),
                approval(&row.state).to_owned(),
            ));
        }
        let not_imported = diff_fields(not_imported)
            .into_iter()
            .map(|field| (field, false))
            .collect();
        let fields = diff_fields(fields);
        let differs = |name: &str| fields.iter().any(|field| field.field == name);
        ids.impact.currency = row.currency.trim().to_uppercase();
        if differs("minutes") {
            let harvest = harvest_minutes.unwrap_or_default();
            ids.impact.minutes = (harvest - i64::from(row.minutes)).abs();
        }
        if ["minutes", "rate", "billable"].into_iter().any(differs) {
            // Both sides as they bill them, after rounding.
            let minutes = if differs("minutes") {
                let correction = corrected_billed.get(&row.id).copied();
                billed_minutes(entry) + correction.unwrap_or_default()
            } else {
                row.effective_minutes
            };
            let harvest = harvest_worth(entry, scope, minutes, &ids.impact.currency);
            ids.impact.cents = (harvest - row.worth()).abs();
        }
        out.add_record(
            "time_entry",
            ids,
            fields,
            not_imported,
            Facts {
                in_flight,
                ..Facts::default()
            },
        );
    }
    for id in touched {
        let row = &horae[&id];
        scope.touched.entry(row.spent_date, &row.groups(provenance));
    }
    // A project Harvest changed after the snapshot may have moved to another
    // client: Horae's client of its entries is stale too.
    let moved: HashSet<i64> = harvest
        .projects
        .iter()
        .filter(|project| scope.changed_after_snapshot(project.updated_at))
        .map(|project| project.id)
        .collect();
    let mut lines = Vec::with_capacity(horae.len());
    for row in horae.values() {
        let groups = row.groups(provenance);
        let project = provenance.harvest(row.project_id);
        if project.is_some_and(|project| moved.contains(&project)) {
            scope
                .touched
                .add("client", groups[0].clone(), row.spent_date);
        }
        lines.push(Line {
            day: row.spent_date,
            groups,
            currency: row.currency.trim().to_uppercase(),
            billable: row.report_billable,
            uninvoiced: row.uninvoiced,
            cents: row.cents,
            minutes: row.effective_minutes,
            fixed_fee: project.is_some_and(|project| scope.fixed_fee.contains(&project)),
        });
    }
    // An entry Harvest no longer lists is extra in Horae: without the mirror
    // nothing tells whether it was deleted before or after the snapshot.
    let horae = horae.into_values().map(|row| {
        let impact = Impact {
            minutes: i64::from(row.minutes),
            cents: row.worth().abs(),
            currency: row.currency.trim().to_uppercase(),
        };
        (row.id, impact)
    });
    extras(out, "time_entry", horae, &paired, provenance);
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::horae_rate;

    #[test]
    fn a_missing_rate_is_horaes_zero_only_on_project_mode() {
        for bill_by in [Some("Project"), Some("none"), None] {
            assert_eq!(horae_rate(Some(0), true, bill_by), "");
            // A rate Harvest has, or a real Horae rate, is compared as is.
            assert_eq!(horae_rate(Some(0), false, bill_by), "0.00");
            assert_eq!(horae_rate(Some(5_000), true, bill_by), "50.00");
        }
        assert_eq!(horae_rate(Some(0), true, Some("Tasks")), "0.00");
        assert_eq!(horae_rate(Some(0), true, Some("People")), "0.00");
    }
}
