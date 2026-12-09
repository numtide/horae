//! Layer 2: Harvest's time reports by month (by client, project, task and
//! person), its team report by week (2b), and its uninvoiced report, against
//! the operations behind Horae's reports and its uninvoiced view (FR-029).
//!
//! Report hours are compared at Harvest's precision. A difference is known
//! (`rounding`) only when it is no larger than what converting the
//! aggregate's own Harvest entries produced, and, for amounts, when Horae's
//! figure is the sum of its own lines; what Horae should hold from those
//! entries is stored with the finding. A project billed by person is
//! compared apart: its share is taken out of each amount, and the rest must
//! still agree. An aggregate is stale only when a record changed after the
//! snapshot, or while the run read Harvest, belongs to it. Expenses are left out: the time reports never
//! include them, and the uninvoiced report's expense amount is subtracted
//! and recorded on the run.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::NaiveDate;
use horae_core::importers::harvest::convert::hours_to_minutes;
use horae_core::importers::harvest::types::EntityType;
use horae_core::money::amount_step;
use horae_core::parity::{
    EntrySums, Facts, FieldDiff, Impact, Layer, Outcome, REPORT_DECIMALS, amount_explained,
    decimals, hours_explained, minutes_as_hours, month_end, week_approval,
};
use horae_harvest::v2::{ApiTimeEntry, ApiTimeReportRow};
use serde_json::json;
use uuid::Uuid;

use super::harvest::{Records, Reports};
use super::{
    Comparison, DIMENSIONS, Ids, Line, Provenance, Scope, cents, entry_groups, minutes, money_text,
};
use crate::models::ReportRow;
use crate::models::harvest_parity::ExcludedExpenses;
use crate::models::invoice::InvoiceSource;
use crate::ops::reports::ReportFilters;
use crate::ops::{Actor, OpError, Tx};

/// A report dimension: its index in [`DIMENSIONS`], Horae's group, the
/// finding's entity, and how a Harvest row names the group.
struct Dimension {
    index: usize,
    group_by: &'static str,
    entity: &'static str,
    row_id: fn(&ApiTimeReportRow) -> Option<i64>,
}

const REPORTS: [Dimension; 4] = [
    Dimension {
        index: 0,
        group_by: "client",
        entity: "report_client",
        row_id: |row| row.client_id,
    },
    Dimension {
        index: 1,
        group_by: "project",
        entity: "report_project",
        row_id: |row| row.project_id,
    },
    Dimension {
        index: 2,
        group_by: "task",
        entity: "report_task",
        row_id: |row| row.task_id,
    },
    Dimension {
        index: 3,
        group_by: "person",
        entity: "report_person",
        row_id: |row| row.user_id,
    },
];

/// One Harvest entry with what the totals layer groups it by.
struct Entry<'a> {
    entry: &'a ApiTimeEntry,
    groups: [String; 4],
    currency: String,
    fixed_fee: bool,
    /// Negative hours the importer could not net into an entry they correct.
    refused: bool,
}

impl Entry<'_> {
    /// The hours its report counts: the rounded ones.
    fn hours(&self) -> String {
        crate::importers::harvest::decimal(
            self.entry
                .rounded_hours
                .as_ref()
                .unwrap_or(&self.entry.hours),
        )
    }

    fn rate(&self) -> i64 {
        self.entry
            .billable_rate
            .as_ref()
            .and_then(cents)
            .unwrap_or_default()
    }
}

fn entries<'a>(records: &'a Records, scope: &Scope, provenance: &Provenance) -> Vec<Entry<'a>> {
    let currencies: HashMap<String, String> = records
        .clients
        .iter()
        .map(|client| {
            (
                client.id.to_string(),
                client
                    .currency
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .to_uppercase(),
            )
        })
        .collect();
    records
        .entries
        .iter()
        .filter(|entry| !entry.is_running)
        .map(|entry| {
            let groups = entry_groups(entry, records);
            Entry {
                currency: currencies.get(&groups[0]).cloned().unwrap_or_default(),
                fixed_fee: scope.fixed_fee.contains(&entry.project.id),
                refused: super::negative_hours(entry) && !provenance.is_correction(entry.id),
                entry,
                groups,
            }
        })
        .collect()
}

/// A group of one report: its id as text (or `horae:<id>` for a Horae
/// record without provenance) and its currency.
type GroupKey = (String, String);

/// Harvest's entries behind one group, summed exactly: the hours of all of
/// them, and the hours and amounts of the billable ones. The reports are
/// read without fixed fees, so a billable entry on a fixed-fee project adds
/// its hours and no amount; `fixed_fee` counts those entries. Entries the
/// importer refused are summed apart (`refused_*`): Horae cannot hold them,
/// and only Harvest's side counts them.
#[derive(Default, Clone, Copy)]
struct Expected {
    all: EntrySums,
    billable: EntrySums,
    fixed_fee: EntrySums,
    refused_all: EntrySums,
    refused_billable: EntrySums,
}

impl Expected {
    fn add(&mut self, entry: &Entry<'_>) {
        let hours = entry.hours();
        let (all, billable) = if entry.refused {
            (&mut self.refused_all, &mut self.refused_billable)
        } else {
            (&mut self.all, &mut self.billable)
        };
        all.add_hours(&hours);
        if !entry.entry.billable {
            return;
        }
        billable.add_hours(&hours);
        if entry.fixed_fee {
            self.fixed_fee.add_hours(&hours);
        } else {
            billable.add_amount(&hours, entry.rate(), &entry.currency);
        }
    }

    /// What Horae should hold, from these entries: the bound's inputs.
    fn bound(&self) -> serde_json::Value {
        json!({
            "entries": self.all.entries,
            "billable_entries": self.billable.entries,
            "expected_minutes": self.all.minutes,
            "expected_billable_minutes": self.billable.minutes,
            "expected_amount": money_text(self.billable.amount_of_lines),
            "fixed_fee_entries": self.fixed_fee.entries,
            "negative_hours_entries": self.refused_all.entries,
        })
    }
}

/// Horae's billable line amounts of one group, and the share of them (and
/// of their minutes) on projects Harvest bills for a fixed fee.
#[derive(Default, Clone, Copy)]
struct Lines {
    cents: i64,
    fixed_fee: i64,
    fixed_fee_minutes: i64,
}

impl Lines {
    fn add(&mut self, line: &Line) {
        self.cents += line.cents;
        if line.fixed_fee {
            self.fixed_fee += line.cents;
            self.fixed_fee_minutes += line.minutes;
        }
    }
}

/// How one differing field is explained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Explained {
    Rounding,
    /// Only the share of fixed-fee projects differs: the importer does not
    /// carry the fee.
    NotImported,
    No,
}

/// The facts of an aggregate whose fields were explained as given.
fn facts(explained: &[Explained], stale: bool) -> Facts {
    let all = |allowed: &[Explained]| {
        !explained.is_empty() && explained.iter().all(|e| allowed.contains(e))
    };
    use Explained::{NotImported, Rounding};
    Facts {
        rounding: all(&[Rounding]),
        not_imported: all(&[Rounding, NotImported]),
        stale,
        ..Facts::default()
    }
}

/// How a differing amount is explained: by rounding; by entries the
/// importer refused (counted on Harvest's side only); by Horae's share of
/// fixed-fee projects alone (Harvest's amount leaves that time out; Horae
/// prices it hourly only while it does not carry the project's fee, so the
/// share is taken out of Horae's side and the rest must agree); or not at
/// all. Time billed by person is priced on both sides since Horae carries
/// people's rates (#499).
fn amount(
    harvest: i64,
    horae: i64,
    lines: Lines,
    expected: &Expected,
    rows: u32,
    currency: &str,
) -> Explained {
    let step = amount_step(currency);
    if amount_explained(harvest, horae, lines.cents, rows, &expected.billable, step) {
        return Explained::Rounding;
    }
    let (mut horae, mut own, mut sums) = (horae, lines.cents, expected.billable);
    if expected.refused_billable.entries > 0 {
        sums = sums.with_harvest_only(&expected.refused_billable);
        if amount_explained(harvest, horae, own, rows, &sums, step) {
            return Explained::NotImported;
        }
    }
    if lines.fixed_fee != 0 {
        horae -= lines.fixed_fee;
        own -= lines.fixed_fee;
        if amount_explained(harvest, horae, own, rows, &sums, step) {
            return Explained::NotImported;
        }
    }
    Explained::No
}

/// How a differing hours total is explained: by rounding, by entries the
/// importer refused (Harvest's side counts them, Horae's cannot), by
/// `fixed_fee_minutes` of Horae's that Harvest's total leaves out (the
/// uninvoiced report's fixed-fee time, which Horae counts while it prices
/// that time hourly), or not at all.
fn hours_explanation(
    rows: &[&str],
    horae: i64,
    sums: &EntrySums,
    refused: &EntrySums,
    fixed_fee_minutes: i64,
) -> Explained {
    if hours_explained(rows, horae, sums) {
        return Explained::Rounding;
    }
    let mut sums = *sums;
    if refused.entries > 0 {
        sums = sums.with_harvest_only(refused);
        if hours_explained(rows, horae, &sums) {
            return Explained::NotImported;
        }
    }
    if fixed_fee_minutes != 0 && hours_explained(rows, horae - fixed_fee_minutes, &sums) {
        return Explained::NotImported;
    }
    Explained::No
}

/// A single field's explanation, when it differs at all.
fn explanations(different: bool, explained: Explained) -> Vec<Explained> {
    if different {
        vec![explained]
    } else {
        Vec::new()
    }
}

/// Decimal text written with at least `places` decimals: `1.5` → `1.50`.
fn padded(text: &str, places: u32) -> String {
    let have = decimals(text);
    if have >= places {
        return text.to_owned();
    }
    let dot = if have == 0 { "." } else { "" };
    format!("{text}{dot}{}", "0".repeat((places - have) as usize))
}

fn currency_of(text: Option<&str>) -> String {
    text.unwrap_or_default().trim().to_uppercase()
}

fn harvest_groups(
    rows: &[ApiTimeReportRow],
    row_id: fn(&ApiTimeReportRow) -> Option<i64>,
) -> BTreeMap<GroupKey, &ApiTimeReportRow> {
    rows.iter()
        .filter_map(|row| {
            Some((
                (
                    row_id(row)?.to_string(),
                    currency_of(row.currency.as_deref()),
                ),
                row,
            ))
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

/// Both sides' entries of one period and dimension, by group.
struct Period<'a> {
    dimension: &'a Dimension,
    first: NaiveDate,
    last: NaiveDate,
    expected: HashMap<GroupKey, Expected>,
    lines: HashMap<GroupKey, Lines>,
}

impl<'a> Period<'a> {
    fn new(
        dimension: &'a Dimension,
        (first, last): (NaiveDate, NaiveDate),
        entries: &[Entry<'_>],
        lines: &[Line],
    ) -> Self {
        let within = |day: NaiveDate| day >= first && day <= last;
        let mut expected: HashMap<GroupKey, Expected> = HashMap::new();
        for entry in entries.iter().filter(|e| within(e.entry.spent_date)) {
            expected
                .entry((
                    entry.groups[dimension.index].clone(),
                    entry.currency.clone(),
                ))
                .or_default()
                .add(entry);
        }
        let mut sums: HashMap<GroupKey, Lines> = HashMap::new();
        for line in lines.iter().filter(|l| l.billable && within(l.day)) {
            sums.entry((line.groups[dimension.index].clone(), line.currency.clone()))
                .or_default()
                .add(line);
        }
        Self {
            dimension,
            first,
            last,
            expected,
            lines: sums,
        }
    }
}

/// Compares two reports of the same period and dimension.
fn compare_groups(
    out: &mut Comparison,
    scope: &Scope,
    entity: &'static str,
    period_key: (&str, String),
    period: &Period<'_>,
    harvest: BTreeMap<GroupKey, &ApiTimeReportRow>,
    horae: BTreeMap<GroupKey, &ReportRow>,
) {
    let dimension = DIMENSIONS[period.dimension.index];
    let keys: BTreeSet<&GroupKey> = harvest.keys().chain(horae.keys()).collect();
    for group in keys {
        let mut key = serde_json::Map::new();
        key.insert(period_key.0.to_owned(), json!(period_key.1));
        key.insert(
            dimension.to_owned(),
            group
                .0
                .parse::<i64>()
                .map_or_else(|_| json!(group.0), |id| json!(id)),
        );
        key.insert("currency".to_owned(), json!(group.1));
        let stale = scope
            .touched
            .within(dimension, &group.0, period.first, period.last);
        let expected = period.expected.get(group).copied().unwrap_or_default();
        let mut bound = None;
        // A group one side lacks counts whole.
        let mut impact = Impact::default();
        let (outcome, facts) = match (harvest.get(group), horae.get(group)) {
            (Some(row), None) => {
                if minutes(&row.total_hours) == Some(0) {
                    continue;
                }
                if expected.all.entries == 0 && expected.refused_all.entries > 0 {
                    // Only entries the importer refused: compared against
                    // nothing, so each field can be explained by them.
                    let nothing = ReportRow {
                        group_id: uuid::Uuid::nil(),
                        label: String::new(),
                        total_minutes: 0,
                        rounded_minutes: 0,
                        billable_minutes: 0,
                        billable_cents: row.billable_amount.as_ref().map(|_| 0),
                        cost_cents: None,
                        currency: group.1.clone(),
                        cost_currency: String::new(),
                    };
                    let (fields, explained) =
                        group_fields(row, &nothing, &group.1, &expected, Lines::default());
                    bound = Some(expected.bound());
                    (Outcome::Different(fields), self::facts(&explained, stale))
                } else {
                    let amount = row.billable_amount.as_ref().and_then(cents);
                    impact.minutes = super::signed_minutes(&row.total_hours)
                        .unwrap_or_default()
                        .abs();
                    impact.cents = amount.unwrap_or_default().abs();
                    (Outcome::MissingInHorae, self::facts(&[], stale))
                }
            }
            (None, Some(row)) => {
                if row.total_minutes == 0 {
                    continue;
                }
                impact.minutes = row.total_minutes.abs();
                impact.cents = row.billable_cents.unwrap_or_default().abs();
                (Outcome::ExtraInHorae, self::facts(&[], stale))
            }
            (Some(theirs), Some(ours)) => {
                let lines = period.lines.get(group).copied().unwrap_or_default();
                let (fields, explained) = group_fields(theirs, ours, &group.1, &expected, lines);
                if fields.is_empty() {
                    (Outcome::Equal, Facts::default())
                } else {
                    bound = Some(expected.bound());
                    (Outcome::Different(fields), self::facts(&explained, stale))
                }
            }
            (None, None) => continue,
        };
        out.add(
            Layer::Totals,
            entity,
            Ids {
                key: Some(serde_json::Value::Object(key)),
                bound,
                impact,
                ..Ids::default()
            },
            outcome,
            facts,
        );
    }
}

/// The differing fields of one group, and how each is explained. An amount
/// one side reports and the other withholds is a difference too, and so is
/// a Horae value off the sum of Harvest's entries when Harvest happens to
/// print the same figure: a Horae-only entry can close the gap between
/// Harvest's exact sum and its per-entry conversion. The finding's `bound`
/// then shows the expected value.
fn group_fields(
    harvest: &ApiTimeReportRow,
    horae: &ReportRow,
    currency: &str,
    expected: &Expected,
    lines: Lines,
) -> (Vec<FieldDiff>, Vec<Explained>) {
    let mut fields = Vec::new();
    let mut explained = Vec::new();
    for (field, theirs, ours, sums, refused) in [
        (
            "hours",
            &harvest.total_hours,
            horae.rounded_minutes,
            &expected.all,
            &expected.refused_all,
        ),
        (
            "billable_hours",
            &harvest.billable_hours,
            horae.billable_minutes,
            &expected.billable,
            &expected.refused_billable,
        ),
    ] {
        let text = crate::importers::harvest::decimal(theirs);
        let places = decimals(&text).max(REPORT_DECIMALS);
        let ours_text = minutes_as_hours(ours, places);
        let theirs_text = padded(&text, places);
        if theirs_text != ours_text || ours != sums.minutes {
            // The time reports keep fixed-fee hours on both sides.
            explained.push(hours_explanation(&[&text], ours, sums, refused, 0));
            fields.push(FieldDiff::new(field, theirs_text, ours_text));
        }
    }
    let theirs = harvest.billable_amount.as_ref().and_then(cents);
    match (theirs, horae.billable_cents) {
        (Some(theirs), Some(ours))
            if theirs != ours
                || ours != lines.cents
                || ours != expected.billable.amount_of_lines =>
        {
            explained.push(amount(theirs, ours, lines, expected, 1, currency));
            fields.push(FieldDiff::new(
                "billable_amount",
                money_text(theirs),
                money_text(ours),
            ));
        }
        (Some(theirs), None) => {
            explained.push(Explained::No);
            fields.push(FieldDiff::new("billable_amount", money_text(theirs), ""));
        }
        (None, Some(ours)) => {
            explained.push(Explained::No);
            fields.push(FieldDiff::new("billable_amount", "", money_text(ours)));
        }
        _ => {}
    }
    (fields, explained)
}

async fn horae_report(
    tx: &mut Tx,
    actor: &Actor,
    period: (NaiveDate, NaiveDate),
    group_by: &str,
) -> anyhow::Result<Vec<ReportRow>> {
    Ok(crate::ops::reports::time(tx, actor, period, group_by, ReportFilters::default()).await?)
}

#[expect(
    clippy::too_many_arguments,
    reason = "both sides of the layer, read before it runs"
)]
pub(super) async fn compare(
    tx: &mut Tx,
    actor: &Actor,
    scope: &Scope,
    records: &Records,
    reports: &Reports,
    provenance: &Provenance,
    lines: &[Line],
    out: &mut Comparison,
) -> anyhow::Result<()> {
    let entries = entries(records, scope, provenance);
    for month in &reports.months {
        let period = (month.month, month_end(month.month));
        let label = month.month.format("%Y-%m").to_string();
        for (dimension, rows) in
            REPORTS
                .iter()
                .zip([&month.clients, &month.projects, &month.tasks, &month.team])
        {
            let horae = horae_report(tx, actor, period, dimension.group_by).await?;
            compare_groups(
                out,
                scope,
                dimension.entity,
                ("month", label.clone()),
                &Period::new(dimension, period, &entries, lines),
                harvest_groups(rows, dimension.row_id),
                horae_groups(&horae, provenance),
            );
        }
    }
    weeks(
        tx, actor, scope, records, reports, provenance, &entries, lines, out,
    )
    .await?;
    uninvoiced(tx, actor, scope, reports, provenance, &entries, lines, out).await?;
    fees(tx, actor, scope, reports, provenance, out).await?;
    Ok(())
}

/// What is left to invoice of each fixed-fee project's fee: the project's row
/// of Harvest's uninvoiced report with fixed fees, less its expenses, against
/// the balance of its single fee in Horae's invoice preview, which the
/// uninvoiced view lists too. A fee Horae shows as due that Harvest has
/// invoiced is a difference here.
async fn fees(
    tx: &mut Tx,
    actor: &Actor,
    scope: &Scope,
    reports: &Reports,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<()> {
    // By Harvest project and currency, with the project's client.
    let mut harvest: BTreeMap<(i64, String), (String, i64)> = BTreeMap::new();
    for row in reports
        .fees
        .iter()
        .filter(|row| scope.fixed_fee.contains(&row.project_id))
    {
        let expense = row
            .uninvoiced_expenses
            .as_ref()
            .and_then(cents)
            .unwrap_or_default();
        let fee = harvest
            .entry((row.project_id, currency_of(row.currency.as_deref())))
            .or_insert_with(|| (row.client_id.to_string(), 0));
        fee.1 += cents(&row.uninvoiced_amount).unwrap_or_default() - expense;
    }
    let projects: Vec<Uuid> = scope
        .fixed_fee
        .iter()
        .filter_map(|&id| provenance.horae(EntityType::Project, id))
        .collect();
    let projects = sqlx::query!(
        r#"SELECT id, client_id AS "client_id!" FROM projects
            WHERE org_id = $1 AND id = ANY($2)"#,
        actor.org_id(),
        &projects,
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut horae: BTreeMap<(i64, String), (String, i64)> = BTreeMap::new();
    for project in projects {
        let client = project.client_id;
        // One project at a time: a client's fees in several currencies
        // cannot share a preview. A single fee is offered on any date once
        // due; the period only bounds time and monthly fees.
        let today = (scope.today, scope.today);
        let only = [project.id];
        let preview = match crate::ops::invoices::preview::prepare(
            tx,
            actor,
            client,
            today,
            Some(&only),
            None,
            None,
        )
        .await
        {
            Ok(preview) => preview,
            // Nothing to bill, or a fee whose currency no preview takes:
            // no balance in Horae, so a fee Harvest shows as due is a
            // difference.
            Err(OpError::NotFound(_) | OpError::Conflict(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        for line in &preview.lines {
            let (
                Some(balance),
                InvoiceSource::Fee {
                    project_id,
                    period_key,
                },
            ) = (line.fee_balance, &line.source)
            else {
                continue;
            };
            let Some(id) = provenance.harvest(*project_id) else {
                continue;
            };
            if period_key == "single" && scope.fixed_fee.contains(&id) {
                let fee = horae
                    .entry((id, line.currency.trim().to_uppercase()))
                    .or_insert_with(|| (provenance.reference(Some(client)), 0));
                fee.1 += balance.remaining_cents.max(0);
            }
        }
    }
    let keys: BTreeSet<_> = harvest.keys().chain(horae.keys()).cloned().collect();
    for key in keys {
        let theirs = harvest.get(&key);
        let ours = horae.get(&key);
        let outcome = match (theirs, ours) {
            (Some((_, theirs)), Some((_, ours))) if theirs == ours => Outcome::Equal,
            (Some((_, 0)), None) | (None, Some((_, 0))) => continue,
            (Some(_), None) => Outcome::MissingInHorae,
            (None, Some(_)) => Outcome::ExtraInHorae,
            (Some((_, theirs)), Some((_, ours))) => Outcome::Different(vec![FieldDiff::new(
                "fee_balance",
                money_text(*theirs),
                money_text(*ours),
            )]),
            (None, None) => continue,
        };
        let cents = |side: Option<&(String, i64)>| side.map_or(0, |(_, cents)| *cents);
        let impact = Impact {
            cents: (cents(theirs) - cents(ours)).abs(),
            ..Impact::default()
        };
        let client = theirs.or(ours).map(|(client, _)| client.as_str());
        let stale = client.is_some_and(|client| scope.touched.ever("client", client));
        out.add(
            Layer::Totals,
            "uninvoiced_fee",
            Ids {
                key: Some(json!({ "project": key.0, "currency": key.1 })),
                impact,
                ..Ids::default()
            },
            outcome,
            facts(&[], stale),
        );
    }
    Ok(())
}

/// 2b: hours per person per week, and the week's approval when the account
/// uses approvals.
#[expect(
    clippy::too_many_arguments,
    reason = "both sides of the layer, read before it runs"
)]
async fn weeks(
    tx: &mut Tx,
    actor: &Actor,
    scope: &Scope,
    records: &Records,
    reports: &Reports,
    provenance: &Provenance,
    entries: &[Entry<'_>],
    lines: &[Line],
    out: &mut Comparison,
) -> anyhow::Result<()> {
    let person = &REPORTS[3];
    for ((first, last), (_, rows)) in scope.weeks.iter().zip(&reports.weeks) {
        let period = (*first, *last);
        let horae = horae_report(tx, actor, period, "person").await?;
        compare_groups(
            out,
            scope,
            "person_week",
            ("week", first.to_string()),
            &Period::new(person, period, entries, lines),
            harvest_groups(rows, person.row_id),
            horae_groups(&horae, provenance),
        );
        if scope.approvals {
            week_approvals(tx, actor.org_id(), records, provenance, period, out).await?;
        }
    }
    Ok(())
}

async fn week_approvals(
    tx: &mut Tx,
    org_id: uuid::Uuid,
    records: &Records,
    provenance: &Provenance,
    period: (NaiveDate, NaiveDate),
    out: &mut Comparison,
) -> anyhow::Result<()> {
    let mut theirs: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for entry in &records.entries {
        if entry.spent_date >= period.0 && entry.spent_date <= period.1 {
            theirs
                .entry(entry.user.id.to_string())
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
    let mut ours: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in rows {
        ours.entry(provenance.reference(Some(row.user_id)))
            .or_default()
            .push(row.state);
    }
    let people: BTreeSet<&String> = theirs.keys().chain(ours.keys()).collect();
    for person in people {
        let harvest = week_approval(theirs.get(person).into_iter().flatten().copied());
        let horae = week_approval(ours.get(person).into_iter().flatten().map(String::as_str));
        if harvest != horae {
            // Horae's importer does not carry approvals yet.
            out.add_not_imported(
                Layer::Totals,
                "person_week",
                &[(FieldDiff::new("approval", harvest, horae), false)],
            );
        }
    }
    Ok(())
}

/// The uninvoiced view per client (hours) and per client and currency
/// (amounts) over the whole history, with Harvest's expense amounts taken
/// out and recorded.
#[expect(
    clippy::too_many_arguments,
    reason = "both sides of the layer, read before it runs"
)]
async fn uninvoiced(
    tx: &mut Tx,
    actor: &Actor,
    scope: &Scope,
    reports: &Reports,
    provenance: &Provenance,
    entries: &[Entry<'_>],
    lines: &[Line],
    out: &mut Comparison,
) -> anyhow::Result<()> {
    // Harvest's rows: hours per client, amounts per client and currency.
    let mut hours: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut amounts: BTreeMap<GroupKey, (i64, u32)> = BTreeMap::new();
    let mut expenses: BTreeMap<(NaiveDate, NaiveDate, String), i64> = BTreeMap::new();
    for ((from, to), rows) in &reports.uninvoiced {
        for row in rows {
            let client = row.client_id.to_string();
            let currency = currency_of(row.currency.as_deref());
            hours
                .entry(client.clone())
                .or_default()
                .push(crate::importers::harvest::decimal(&row.uninvoiced_hours));
            let expense = row
                .uninvoiced_expenses
                .as_ref()
                .and_then(cents)
                .unwrap_or_default();
            *expenses.entry((*from, *to, currency.clone())).or_default() += expense;
            let amount = amounts.entry((client, currency)).or_default();
            amount.0 += cents(&row.uninvoiced_amount).unwrap_or_default() - expense;
            amount.1 += 1;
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

    // Harvest's uninvoiced entries, and Horae's, per client and currency.
    let mut expected: HashMap<GroupKey, Expected> = HashMap::new();
    let mut expected_hours: HashMap<String, Expected> = HashMap::new();
    for entry in entries {
        if entry.entry.billable && !entry.entry.is_billed && entry.entry.spent_date <= scope.today {
            expected
                .entry((entry.groups[0].clone(), entry.currency.clone()))
                .or_default()
                .add(entry);
            // Read without fixed fees, Harvest's uninvoiced hours leave
            // fixed-fee projects out too, not only their amounts.
            if !entry.fixed_fee {
                expected_hours
                    .entry(entry.groups[0].clone())
                    .or_default()
                    .add(entry);
            }
        }
    }
    let mut ours_lines: HashMap<GroupKey, Lines> = HashMap::new();
    let mut ours_fixed_fee_minutes: HashMap<String, i64> = HashMap::new();
    for line in lines.iter().filter(|line| line.uninvoiced) {
        ours_lines
            .entry((line.groups[0].clone(), line.currency.clone()))
            .or_default()
            .add(line);
        if line.fixed_fee {
            *ours_fixed_fee_minutes
                .entry(line.groups[0].clone())
                .or_default() += line.minutes;
        }
    }

    let ours = crate::ops::invoices::uninvoiced::list(tx, actor).await?;
    let mut paired = BTreeSet::new();
    let mut paired_amounts = BTreeSet::new();
    let key_of = |client: &str| {
        client
            .parse::<i64>()
            .map_or_else(|_| json!(client), |id| json!(id))
    };
    for client in &ours {
        let id = provenance.reference(Some(client.client_id));
        let stale = scope.touched.ever("client", &id);
        paired.insert(id.clone());
        let rows = hours.get(&id);
        let theirs: Option<i64> = rows.map(|rows| row_minutes(rows));
        let sums = expected_hours.get(&id).copied().unwrap_or_default();
        let fixed_fee_minutes = ours_fixed_fee_minutes.get(&id).copied().unwrap_or_default();
        let outcome = match theirs {
            None if client.unbilled_minutes == 0 => None,
            // No row can still be what Harvest prints for a client whose
            // only open time is fixed fee: compare it as zero hours.
            None => Some(
                match hours_explanation(
                    &[],
                    client.unbilled_minutes,
                    &sums.billable,
                    &sums.refused_billable,
                    fixed_fee_minutes,
                ) {
                    Explained::No => (Outcome::ExtraInHorae, Explained::No),
                    explained => (
                        Outcome::Different(vec![FieldDiff::new(
                            "uninvoiced_minutes",
                            0,
                            client.unbilled_minutes,
                        )]),
                        explained,
                    ),
                },
            ),
            // As in `group_fields`, Horae must also hold its entries' sum.
            Some(minutes)
                if minutes != client.unbilled_minutes
                    || client.unbilled_minutes != sums.billable.minutes =>
            {
                let texts: Vec<&str> = rows.into_iter().flatten().map(String::as_str).collect();
                Some((
                    Outcome::Different(vec![FieldDiff::new(
                        "uninvoiced_minutes",
                        minutes,
                        client.unbilled_minutes,
                    )]),
                    hours_explanation(
                        &texts,
                        client.unbilled_minutes,
                        &sums.billable,
                        &sums.refused_billable,
                        fixed_fee_minutes,
                    ),
                ))
            }
            Some(_) => Some((Outcome::Equal, Explained::No)),
        };
        if let Some((outcome, explained)) = outcome {
            let different = matches!(outcome, Outcome::Different(_));
            out.add(
                Layer::Totals,
                "uninvoiced",
                Ids {
                    key: Some(json!({ "client": key_of(&id) })),
                    bound: different.then(|| sums.bound()),
                    impact: Impact {
                        minutes: (theirs.unwrap_or_default() - client.unbilled_minutes).abs(),
                        ..Impact::default()
                    },
                    ..Ids::default()
                },
                outcome,
                facts(&explanations(different, explained), stale),
            );
        }
        for time in &client.time {
            let group = (id.clone(), time.currency.trim().to_uppercase());
            paired_amounts.insert(group.clone());
            let sums = expected.get(&group).copied().unwrap_or_default();
            let lines = ours_lines.get(&group).copied().unwrap_or_default();
            let row = amounts.get(&group).copied();
            let theirs = row.map_or(0, |(cents, _)| cents);
            let (outcome, explained) = match row {
                None if time.cents == 0 => continue,
                // As for hours: no row is zero for fixed-fee-only time.
                None => match amount(0, time.cents, lines, &sums, 0, &group.1) {
                    Explained::No => (Outcome::ExtraInHorae, Explained::No),
                    explained => (
                        Outcome::Different(vec![FieldDiff::new(
                            "uninvoiced_amount",
                            money_text(0),
                            money_text(time.cents),
                        )]),
                        explained,
                    ),
                },
                Some((theirs, rows))
                    if theirs != time.cents
                        || time.cents != lines.cents
                        || time.cents != sums.billable.amount_of_lines =>
                {
                    (
                        Outcome::Different(vec![FieldDiff::new(
                            "uninvoiced_amount",
                            money_text(theirs),
                            money_text(time.cents),
                        )]),
                        amount(theirs, time.cents, lines, &sums, rows, &group.1),
                    )
                }
                Some(_) => (Outcome::Equal, Explained::No),
            };
            let different = matches!(outcome, Outcome::Different(_));
            out.add(
                Layer::Totals,
                "uninvoiced",
                Ids {
                    key: Some(json!({ "client": key_of(&id), "currency": group.1 })),
                    bound: different.then(|| sums.bound()),
                    impact: Impact {
                        cents: (theirs - time.cents).abs(),
                        ..Impact::default()
                    },
                    ..Ids::default()
                },
                outcome,
                facts(&explanations(different, explained), stale),
            );
        }
    }
    for (client, rows) in &hours {
        if !paired.contains(client) && row_minutes(rows) != 0 {
            out.add(
                Layer::Totals,
                "uninvoiced",
                Ids {
                    key: Some(json!({ "client": key_of(client) })),
                    impact: Impact {
                        minutes: row_minutes(rows).abs(),
                        ..Impact::default()
                    },
                    ..Ids::default()
                },
                Outcome::MissingInHorae,
                facts(&[], scope.touched.ever("client", client)),
            );
        }
    }
    for ((client, currency), (cents, _)) in amounts {
        if !paired_amounts.contains(&(client.clone(), currency.clone())) && cents != 0 {
            out.add(
                Layer::Totals,
                "uninvoiced",
                Ids {
                    key: Some(json!({"client": key_of(&client), "currency": currency})),
                    impact: Impact {
                        cents: cents.abs(),
                        ..Impact::default()
                    },
                    ..Ids::default()
                },
                Outcome::MissingInHorae,
                facts(&[], scope.touched.ever("client", &client)),
            );
        }
    }
    Ok(())
}

/// Report rows' decimal hours as whole minutes, summed.
fn row_minutes(rows: &[String]) -> i64 {
    rows.iter()
        .map(|text| hours_to_minutes(text).unwrap_or_default())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Billable entries of `hours` at `rate` cents an hour, in EUR.
    fn billed(entries: &[(&str, i64)]) -> EntrySums {
        let mut sums = EntrySums::default();
        for (hours, rate) in entries {
            sums.add_hours(hours);
            sums.add_amount(hours, *rate, "EUR");
        }
        sums
    }

    fn explain(harvest: i64, horae: i64, lines: Lines, expected: &Expected) -> Explained {
        amount(harvest, horae, lines, expected, 1, "EUR")
    }

    #[test]
    fn a_fixed_fee_share_harvest_leaves_out_is_not_imported() {
        // 5 h of hourly time and 10 h on a fixed-fee project, at 100.00:
        // Harvest's amount holds the 5 h, Horae prices all 15.
        let mut billable = billed(&[("5", 10_000)]);
        billable.add_hours("10");
        let expected = Expected {
            all: billable,
            billable,
            fixed_fee: billed(&[("10", 10_000)]),
            ..Expected::default()
        };
        let lines = Lines {
            cents: 150_000,
            fixed_fee: 100_000,
            fixed_fee_minutes: 600,
        };
        assert_eq!(
            explain(50_000, 150_000, lines, &expected),
            Explained::NotImported
        );
        // An extra hour on the hourly side is not hidden by the fixed fee.
        let extra = Lines {
            cents: 160_000,
            ..lines
        };
        assert_eq!(explain(50_000, 160_000, extra, &expected), Explained::No);
        // Once Horae carries the fee it prices that time at nothing, as
        // Harvest's amount does: the two agree, with nothing to explain.
        let carried = Lines {
            cents: 50_000,
            fixed_fee: 0,
            fixed_fee_minutes: 600,
        };
        assert_eq!(
            explain(50_000, 50_000, carried, &expected),
            Explained::Rounding
        );
    }

    #[test]
    fn uninvoiced_fixed_fee_hours_harvest_leaves_out_are_not_imported() {
        // Harvest's uninvoiced 5 h leave out the 10 h of a fixed-fee
        // project; Horae, pricing that time hourly, counts all 15 h.
        let hourly = billed(&[("5", 10_000)]);
        let none = EntrySums::default();
        assert_eq!(
            hours_explanation(&["5.00"], 900, &hourly, &none, 600),
            Explained::NotImported
        );
        // Without that time on Horae's side either, the totals agree.
        assert_eq!(
            hours_explanation(&["5.00"], 300, &hourly, &none, 0),
            Explained::Rounding
        );
        // A missing hour of hourly time is not hidden by the fixed fee.
        assert_eq!(
            hours_explanation(&["5.00"], 840, &hourly, &none, 600),
            Explained::No
        );
    }
}
