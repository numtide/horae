//! Layer 2: Harvest's time reports by month (by client, project, task and
//! person), its team report by week (2b), and its uninvoiced report, against
//! the operations behind Horae's reports and its uninvoiced view (FR-029).
//!
//! Report hours are compared as text at Harvest's precision; a difference
//! rounding explains is known (`rounding`), with the entries counted and the
//! precision in the aggregate key so the bound can be checked. Expenses are
//! left out: the time reports never include them, and the uninvoiced
//! report's expense amount is subtracted and recorded on the run.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::NaiveDate;
use horae_core::money::amount_step;
use horae_core::parity::{
    Facts, FieldDiff, Layer, Outcome, decimals, hours_explained, minutes_as_hours, month_end,
    rounding_explains, week_approval,
};
use horae_harvest::v2::{ApiTimeEntry, ApiTimeReportRow};
use serde_json::json;

use super::harvest::{Records, Reports};
use super::{Comparison, Ids, Provenance, Scope, cents, minutes, money_text};
use crate::models::ReportRow;
use crate::models::harvest_parity::ExcludedExpenses;
use crate::ops::reports::ReportFilters;
use crate::ops::{Actor, Tx};

/// A report dimension: Horae's group, the finding's entity and key name, and
/// how a Harvest row and entry name the group.
struct Dimension {
    group_by: &'static str,
    entity: &'static str,
    key: &'static str,
    row_id: fn(&ApiTimeReportRow) -> Option<i64>,
    entry_id: fn(&ApiTimeEntry, &Records) -> Option<i64>,
}

fn entry_client(entry: &ApiTimeEntry, records: &Records) -> Option<i64> {
    records
        .projects
        .iter()
        .find(|project| project.id == entry.project.id)
        .map(|project| project.client.id)
        .or(entry.client.as_ref().map(|client| client.id))
}

const DIMENSIONS: [Dimension; 4] = [
    Dimension {
        group_by: "client",
        entity: "report_client",
        key: "client",
        row_id: |row| row.client_id,
        entry_id: entry_client,
    },
    Dimension {
        group_by: "project",
        entity: "report_project",
        key: "project",
        row_id: |row| row.project_id,
        entry_id: |entry, _| Some(entry.project.id),
    },
    Dimension {
        group_by: "task",
        entity: "report_task",
        key: "task",
        row_id: |row| row.task_id,
        entry_id: |entry, _| Some(entry.task.id),
    },
    Dimension {
        group_by: "person",
        entity: "report_person",
        key: "person",
        row_id: |row| row.user_id,
        entry_id: |entry, _| Some(entry.user.id),
    },
];

/// Harvest's entries in a period, per group: all of them, the billable ones,
/// and whether any is on a project billed by person.
#[derive(Default, Clone, Copy)]
struct Tally {
    entries: u32,
    billable: u32,
    by_person: bool,
}

fn tallies(
    records: &Records,
    scope: &Scope,
    period: (NaiveDate, NaiveDate),
    entry_id: fn(&ApiTimeEntry, &Records) -> Option<i64>,
) -> HashMap<i64, Tally> {
    let mut tallies: HashMap<i64, Tally> = HashMap::new();
    for entry in &records.entries {
        if entry.is_running || entry.spent_date < period.0 || entry.spent_date > period.1 {
            continue;
        }
        let Some(id) = entry_id(entry, records) else {
            continue;
        };
        let tally = tallies.entry(id).or_default();
        tally.entries += 1;
        tally.billable += u32::from(entry.billable);
        tally.by_person |= scope.by_person.contains(&entry.project.id);
    }
    tallies
}

/// One group's figures on each side, keyed by the Harvest id as text (or
/// `horae:<id>` for a Horae record without provenance) and the currency.
type GroupKey = (String, String);

fn harvest_groups(
    rows: &[ApiTimeReportRow],
    row_id: fn(&ApiTimeReportRow) -> Option<i64>,
) -> BTreeMap<GroupKey, &ApiTimeReportRow> {
    rows.iter()
        .filter_map(|row| {
            let currency = row
                .currency
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_uppercase();
            Some(((row_id(row)?.to_string(), currency), row))
        })
        .collect()
}

fn horae_groups<'a>(
    rows: &'a [ReportRow],
    provenance: &Provenance,
) -> BTreeMap<GroupKey, &'a ReportRow> {
    rows.iter()
        .map(|row| {
            (
                (
                    provenance.reference(Some(row.group_id)),
                    row.currency.trim().to_uppercase(),
                ),
                row,
            )
        })
        .collect()
}

/// Compares two reports of the same period and dimension.
#[expect(
    clippy::too_many_arguments,
    reason = "one aggregate comparison, used by the month and week layers"
)]
fn compare_groups(
    out: &mut Comparison,
    entity: &'static str,
    key_name: &str,
    period_key: (&str, String),
    harvest: BTreeMap<GroupKey, &ApiTimeReportRow>,
    horae: BTreeMap<GroupKey, &ReportRow>,
    tallies: &HashMap<i64, Tally>,
    stale: bool,
) {
    let keys: BTreeSet<&GroupKey> = harvest.keys().chain(horae.keys()).collect();
    for group in keys {
        let tally = group
            .0
            .parse::<i64>()
            .ok()
            .and_then(|id| tallies.get(&id).copied())
            .unwrap_or_default();
        let mut key = serde_json::Map::new();
        key.insert(period_key.0.to_owned(), json!(period_key.1));
        key.insert(
            key_name.to_owned(),
            group
                .0
                .parse::<i64>()
                .map_or_else(|_| json!(group.0), |id| json!(id)),
        );
        key.insert("currency".to_owned(), json!(group.1));
        let facts = Facts {
            stale,
            ..Facts::default()
        };
        let (outcome, facts) = match (harvest.get(group), horae.get(group)) {
            (Some(row), None) => {
                if minutes(&row.total_hours) == Some(0) {
                    continue;
                }
                (Outcome::MissingInHorae, facts)
            }
            (None, Some(row)) => {
                if row.total_minutes == 0 {
                    continue;
                }
                (Outcome::ExtraInHorae, facts)
            }
            (Some(theirs), Some(ours)) => {
                let (fields, explained, amount_only) = group_fields(theirs, ours, &group.1, tally);
                if let Some(places) = fields
                    .first()
                    .map(|_| decimals(&crate::importers::harvest::decimal(&theirs.total_hours)))
                {
                    key.insert("entries".to_owned(), json!(tally.entries));
                    key.insert("billable_entries".to_owned(), json!(tally.billable));
                    key.insert("decimals".to_owned(), json!(places));
                }
                let facts = Facts {
                    rounding: !fields.is_empty() && explained,
                    unsupported: !fields.is_empty() && amount_only && tally.by_person,
                    ..facts
                };
                let outcome = if fields.is_empty() {
                    Outcome::Equal
                } else {
                    Outcome::Different(fields)
                };
                (outcome, facts)
            }
            (None, None) => continue,
        };
        out.add(
            Layer::Totals,
            entity,
            Ids {
                key: Some(serde_json::Value::Object(key)),
                ..Ids::default()
            },
            outcome,
            facts,
        );
    }
}

/// The differing fields of one group, whether rounding explains every one,
/// and whether only the amount differs.
fn group_fields(
    harvest: &ApiTimeReportRow,
    horae: &ReportRow,
    currency: &str,
    tally: Tally,
) -> (Vec<FieldDiff>, bool, bool) {
    let mut fields = Vec::new();
    let mut explained = true;
    for (field, theirs, ours, entries) in [
        (
            "hours",
            &harvest.total_hours,
            horae.rounded_minutes,
            tally.entries,
        ),
        (
            "billable_hours",
            &harvest.billable_hours,
            horae.billable_minutes,
            tally.billable,
        ),
    ] {
        let text = crate::importers::harvest::decimal(theirs);
        let ours_text = minutes_as_hours(ours, decimals(&text));
        if text != ours_text {
            explained &= hours_explained(&text, ours, entries);
            fields.push(FieldDiff::new(field, text, ours_text));
        }
    }
    let hours_differ = !fields.is_empty();
    if let (Some(theirs), Some(ours)) = (
        harvest.billable_amount.as_ref().and_then(cents),
        horae.billable_cents,
    ) && theirs != ours
    {
        explained &= rounding_explains(theirs, ours, ours, tally.billable, amount_step(currency));
        fields.push(FieldDiff::new(
            "billable_amount",
            money_text(theirs),
            money_text(ours),
        ));
    }
    (fields, explained, !hours_differ)
}

async fn horae_report(
    tx: &mut Tx,
    actor: &Actor,
    period: (NaiveDate, NaiveDate),
    group_by: &str,
) -> anyhow::Result<Vec<ReportRow>> {
    Ok(crate::ops::reports::time(tx, actor, period, group_by, ReportFilters::default()).await?)
}

pub(super) async fn compare(
    tx: &mut Tx,
    actor: &Actor,
    scope: &Scope,
    records: &Records,
    reports: &Reports,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<()> {
    for month in &reports.months {
        let period = (month.month, month_end(month.month));
        let stale = scope.stale(period.0, period.1);
        let label = month.month.format("%Y-%m").to_string();
        for (dimension, rows) in
            DIMENSIONS
                .iter()
                .zip([&month.clients, &month.projects, &month.tasks, &month.team])
        {
            let horae = horae_report(tx, actor, period, dimension.group_by).await?;
            compare_groups(
                out,
                dimension.entity,
                dimension.key,
                ("month", label.clone()),
                harvest_groups(rows, dimension.row_id),
                horae_groups(&horae, provenance),
                &tallies(records, scope, period, dimension.entry_id),
                stale,
            );
        }
    }
    weeks(tx, actor, scope, records, reports, provenance, out).await?;
    uninvoiced(tx, actor, scope, records, reports, provenance, out).await?;
    billing_by_person(scope, reports, out);
    Ok(())
}

/// 2b: hours per person per week, and the week's approval when the account
/// uses approvals.
async fn weeks(
    tx: &mut Tx,
    actor: &Actor,
    scope: &Scope,
    records: &Records,
    reports: &Reports,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<()> {
    let person = &DIMENSIONS[3];
    for ((first, last), (_, rows)) in scope.weeks.iter().zip(&reports.weeks) {
        let period = (*first, *last);
        let horae = horae_report(tx, actor, period, "person").await?;
        compare_groups(
            out,
            "person_week",
            "person",
            ("week", first.to_string()),
            harvest_groups(rows, person.row_id),
            horae_groups(&horae, provenance),
            &tallies(records, scope, period, person.entry_id),
            scope.stale(period.0, period.1),
        );
        if scope.approvals {
            week_approvals(tx, actor.org_id(), scope, records, provenance, period, out).await?;
        }
    }
    Ok(())
}

async fn week_approvals(
    tx: &mut Tx,
    org_id: uuid::Uuid,
    scope: &Scope,
    records: &Records,
    provenance: &Provenance,
    period: (NaiveDate, NaiveDate),
    out: &mut Comparison,
) -> anyhow::Result<()> {
    let mut theirs: BTreeMap<i64, Vec<&str>> = BTreeMap::new();
    for entry in &records.entries {
        if entry.spent_date >= period.0 && entry.spent_date <= period.1 {
            theirs
                .entry(entry.user.id)
                .or_default()
                .push(entry.approval_status.as_deref().unwrap_or("unsubmitted"));
        }
    }
    let rows = sqlx::query!(
        r#"SELECT user_id, CASE WHEN state IN ('approved', 'invoiced') THEN 'approved'
                               WHEN state = 'submitted' THEN 'submitted'
                               ELSE 'unsubmitted' END AS "state!"
             FROM time_entries WHERE org_id = $1 AND spent_date BETWEEN $2 AND $3"#,
        org_id,
        period.0 as NaiveDate,
        period.1 as NaiveDate,
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut ours: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for row in rows {
        if let Some(id) = provenance.harvest(row.user_id) {
            ours.entry(id).or_default().push(row.state);
        }
    }
    for (person, states) in theirs {
        let harvest = week_approval(states);
        let horae = week_approval(ours.get(&person).into_iter().flatten().map(String::as_str));
        if harvest != horae {
            // Horae's importer does not carry approvals yet.
            out.add_not_imported(
                Layer::Totals,
                "person_week",
                Ids {
                    key: Some(json!({"week": period.0.to_string(), "person": person})),
                    ..Ids::default()
                },
                FieldDiff::new("approval", harvest, horae),
                false,
                Facts {
                    stale: scope.stale(period.0, period.1),
                    ..Facts::default()
                },
            );
        }
    }
    Ok(())
}

/// The uninvoiced view per client (hours) and per client and currency
/// (amounts) over the whole history, with Harvest's expense amounts taken
/// out and recorded.
async fn uninvoiced(
    tx: &mut Tx,
    actor: &Actor,
    scope: &Scope,
    records: &Records,
    reports: &Reports,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<()> {
    let mut hours: BTreeMap<i64, (i64, u32)> = BTreeMap::new();
    let mut amounts: BTreeMap<(i64, String), i64> = BTreeMap::new();
    let mut expenses: BTreeMap<(NaiveDate, NaiveDate, String), i64> = BTreeMap::new();
    for ((from, to), rows) in &reports.uninvoiced {
        for row in rows {
            let currency = row
                .currency
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_uppercase();
            let client = hours.entry(row.client_id).or_default();
            client.0 += minutes(&row.uninvoiced_hours).unwrap_or_default();
            client.1 += 1;
            let expense = row
                .uninvoiced_expenses
                .as_ref()
                .and_then(cents)
                .unwrap_or_default();
            *expenses.entry((*from, *to, currency.clone())).or_default() += expense;
            *amounts.entry((row.client_id, currency)).or_default() +=
                cents(&row.uninvoiced_amount).unwrap_or_default() - expense;
        }
    }
    out.expenses = expenses
        .into_iter()
        .filter(|(_, cents)| *cents != 0)
        .map(|((from, to, currency), cents)| ExcludedExpenses {
            from,
            to,
            currency,
            cents,
        })
        .collect();

    // Harvest's uninvoiced entries per client, for the rounding bound.
    let mut entries: HashMap<i64, u32> = HashMap::new();
    for entry in &records.entries {
        if entry.billable
            && !entry.is_billed
            && !entry.is_running
            && entry.spent_date <= scope.today
            && let Some(client) = entry_client(entry, records)
        {
            *entries.entry(client).or_default() += 1;
        }
    }
    let stale = !scope.stale_days.is_empty();
    let ours = crate::ops::invoices::uninvoiced::list(tx, actor).await?;
    let mut paired = BTreeSet::new();
    let mut paired_amounts = BTreeSet::new();
    for client in &ours {
        let id = provenance.reference(Some(client.client_id));
        let harvest_id = id.parse::<i64>().ok();
        let theirs = harvest_id.and_then(|id| hours.get(&id).copied());
        let n = harvest_id
            .and_then(|id| entries.get(&id).copied())
            .unwrap_or(0);
        let key = json!({"client": harvest_id.map_or_else(|| json!(id), |id| json!(id))});
        if let Some(id) = harvest_id {
            paired.insert(id);
        }
        let outcome = match theirs {
            None if client.unbilled_minutes == 0 => None,
            None => Some((Outcome::ExtraInHorae, false)),
            Some((minutes, rows)) if minutes != client.unbilled_minutes => {
                // Each row was converted half up as well as each entry.
                let difference = i128::from(minutes - client.unbilled_minutes).abs();
                let explained = 2 * difference <= i128::from(n) + i128::from(rows);
                Some((
                    Outcome::Different(vec![FieldDiff::new(
                        "uninvoiced_minutes",
                        minutes,
                        client.unbilled_minutes,
                    )]),
                    explained,
                ))
            }
            Some(_) => Some((Outcome::Equal, false)),
        };
        if let Some((outcome, rounding)) = outcome {
            let mut key = key.clone();
            if rounding {
                key["entries"] = json!(n);
            }
            out.add(
                Layer::Totals,
                "uninvoiced",
                Ids {
                    key: Some(key),
                    ..Ids::default()
                },
                outcome,
                Facts {
                    rounding,
                    stale,
                    ..Facts::default()
                },
            );
        }
        for amount in &client.time {
            let currency = amount.currency.trim().to_uppercase();
            let key = json!({
                "client": harvest_id.map_or_else(|| json!(id), |id| json!(id)),
                "currency": currency,
            });
            let theirs = harvest_id.and_then(|id| amounts.get(&(id, currency.clone())).copied());
            if let Some(id) = harvest_id {
                paired_amounts.insert((id, currency.clone()));
            }
            let (outcome, rounding) = match theirs {
                None if amount.cents == 0 => continue,
                None => (Outcome::ExtraInHorae, false),
                Some(theirs) if theirs != amount.cents => (
                    Outcome::Different(vec![FieldDiff::new(
                        "uninvoiced_amount",
                        money_text(theirs),
                        money_text(amount.cents),
                    )]),
                    rounding_explains(
                        theirs,
                        amount.cents,
                        amount.cents,
                        n,
                        amount_step(&currency),
                    ),
                ),
                Some(_) => (Outcome::Equal, false),
            };
            out.add(
                Layer::Totals,
                "uninvoiced",
                Ids {
                    key: Some(key),
                    ..Ids::default()
                },
                outcome,
                Facts {
                    rounding,
                    stale,
                    ..Facts::default()
                },
            );
        }
    }
    for (client, (minutes, _)) in hours {
        if !paired.contains(&client) && minutes != 0 {
            out.add(
                Layer::Totals,
                "uninvoiced",
                Ids {
                    key: Some(json!({"client": client})),
                    ..Ids::default()
                },
                Outcome::MissingInHorae,
                Facts {
                    stale,
                    ..Facts::default()
                },
            );
        }
    }
    for ((client, currency), cents) in amounts {
        if !paired_amounts.contains(&(client, currency.clone())) && cents != 0 {
            out.add(
                Layer::Totals,
                "uninvoiced",
                Ids {
                    key: Some(json!({"client": client, "currency": currency})),
                    ..Ids::default()
                },
                Outcome::MissingInHorae,
                Facts {
                    stale,
                    ..Facts::default()
                },
            );
        }
    }
    Ok(())
}

/// Each project billed by person, once per run, with its billable amounts
/// over the compared months: Horae cannot represent per-person rates yet.
fn billing_by_person(scope: &Scope, reports: &Reports, out: &mut Comparison) {
    for project in &scope.by_person {
        let mut amounts: BTreeMap<String, i64> = BTreeMap::new();
        for month in &reports.months {
            for row in month
                .projects
                .iter()
                .filter(|row| row.project_id == Some(*project))
            {
                *amounts
                    .entry(row.currency.clone().unwrap_or_default())
                    .or_default() += row
                    .billable_amount
                    .as_ref()
                    .and_then(cents)
                    .unwrap_or_default();
            }
        }
        let mut fields = vec![FieldDiff::new("bill_by", "People", "")];
        fields.extend(amounts.into_iter().map(|(currency, cents)| {
            FieldDiff::new(
                &format!("billable_amount {currency}"),
                money_text(cents),
                "",
            )
        }));
        out.add(
            Layer::Totals,
            "billing_mode",
            Ids {
                harvest_id: Some(*project),
                ..Ids::default()
            },
            Outcome::Different(fields),
            Facts {
                unsupported: true,
                ..Facts::default()
            },
        );
    }
}
