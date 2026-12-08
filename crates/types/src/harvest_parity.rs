//! What the Harvest parity check shows administrators: its runs, their
//! counts and findings, and the nightly schedule
//! (specs/027-harvest-mirror/contracts/parity.md).

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use horae_core::parity::FieldDiff;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Counts of one layer: equal pairs, each class, and the known ones by rule.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerCounts {
    pub equal: i64,
    pub missing_in_horae: i64,
    pub extra_in_horae: i64,
    pub different: i64,
    /// Replays Horae's operation refused (operations layer).
    #[serde(default)]
    pub refused: i64,
    /// Replays not compared: no Horae person, or nothing the operation
    /// edits changed (operations layer).
    #[serde(default)]
    pub skipped: i64,
    /// By rule name (`rounding`, `unsupported`, …).
    pub known: BTreeMap<String, i64>,
    /// Nothing to compare: the invoices layer of an account with its
    /// invoices feature off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_applicable: bool,
}

/// A field the importer does not carry, and how many records it differs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotImportedField {
    pub entity: String,
    pub field: String,
    pub records: i64,
    /// Whether the field can change an amount; such amounts still show in
    /// the totals layer.
    pub changes_amount: bool,
}

/// Expense amounts left out of the uninvoiced comparison (Horae has no
/// expenses), per report window and currency, in hundredths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludedExpenses {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub currency: String,
    pub cents: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParityRunSummary {
    pub id: Uuid,
    pub job_id: Uuid,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// `running`, `succeeded`, `partial` or `failed`.
    pub status: String,
    /// When the data Horae holds was captured from Harvest: the last import's
    /// start.
    pub snapshot_at: Option<DateTime<Utc>>,
    pub months: Vec<NaiveDate>,
    pub weeks: Vec<NaiveDate>,
    pub harvest_rounding: String,
    pub horae_rounding: String,
    /// By layer: `records`, `totals`, `invoices`.
    pub counts: BTreeMap<String, LayerCounts>,
    pub not_imported: Vec<NotImportedField>,
    pub expenses_excluded: Vec<ExcludedExpenses>,
    pub pending: i32,
    pub unexplained: i32,
    pub error: Option<String>,
    pub months_mode: ParityMonths,
    /// Harvest's reports read so far, of how many once the run knows.
    pub reports_read: i32,
    pub reports_total: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParityFinding {
    pub id: Uuid,
    pub layer: String,
    pub entity: String,
    pub harvest_id: Option<i64>,
    pub horae_id: Option<Uuid>,
    pub aggregate_key: Option<serde_json::Value>,
    pub class: String,
    pub rule: Option<String>,
    pub fields: Vec<FieldDiff>,
    /// For an aggregate that differs: what Horae should hold from Harvest's
    /// entries, the rounding rule's inputs.
    pub bound: Option<serde_json::Value>,
    pub confirmed: bool,
    pub first_seen_run_id: Uuid,
}

/// The nightly parity schedule; off until an administrator turns it on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParitySchedule {
    pub enabled: bool,
    /// `HH:MM` in the organization's time zone.
    pub local_time: String,
    pub next_due_at: Option<DateTime<Utc>>,
}

/// The parity panel of the Harvest section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParityOverview {
    pub schedule: Option<ParitySchedule>,
    /// Newest first.
    pub runs: Vec<ParityRunSummary>,
    /// Days since a finished run last had unexplained findings; `None` when
    /// none ever had.
    pub days_since_unexplained: Option<i64>,
    /// Whether a run can start: a connection and a completed full import.
    pub ready: bool,
    /// A check is queued or running.
    pub checking: bool,
    /// A check of every month has finished since the last import, whatever it
    /// found. The mirror needs one.
    pub all_months_checked: bool,
    /// The mirror can be turned on: since the last import a check of every
    /// month found nothing unexplained or new, and no check after it did.
    pub mirror_ready: bool,
}

/// Which months a run compares in the totals layer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParityMonths {
    /// The current month, the three before, and twelve older ones in rotation.
    #[default]
    Nightly,
    /// Every month since the first imported entry.
    All,
}

/// An amount in hundredths of `currency`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityAmount {
    pub currency: String,
    pub cents: i64,
}

/// How far apart Harvest and Horae are over some findings, never negative.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityImpact {
    pub minutes: i64,
    /// One per currency, largest first.
    pub amounts: Vec<ParityAmount>,
}

/// What makes findings one group; given back to list the group's records.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ParityCause {
    /// `records`, `totals`, `invoices` or `operations`.
    pub layer: String,
    pub entity: String,
    /// `missing_in_horae`, `extra_in_horae`, `different` or `refused`.
    pub class: String,
    /// The field that names the difference, or a replay's action; may be
    /// empty.
    pub cause: String,
}

/// Differences with the same cause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityGroup {
    pub cause: ParityCause,
    /// Records, aggregates or replayed changes in the group.
    pub records: i64,
    /// Findings an earlier run also had, and findings seen for the first time.
    pub confirmed: i64,
    pub pending: i64,
    /// When the oldest of them was first seen.
    pub since: DateTime<Utc>,
    pub impact: ParityImpact,
}

/// Results a rule explains, or leaves out of the comparison for now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityExplained {
    pub rule: String,
    pub not_compared: bool,
    pub records: i64,
    pub impact: ParityImpact,
}

/// A run's findings by cause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityDifferences {
    /// By layer (records, invoices, totals, operations), the largest first.
    pub groups: Vec<ParityGroup>,
    pub explained: Vec<ParityExplained>,
    /// Over the records layer only: invoices and totals repeat its hours and
    /// money.
    pub impact: ParityImpact,
}

/// What a finding is about, by name. Which names are set depends on it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParitySubject {
    /// A record's own name, or an invoice's number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<NaiveDate>,
    /// The first day of the month or week an aggregate covers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub month: Option<NaiveDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub week: Option<NaiveDate>,
}

/// Where Horae shows what a finding is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParityLink {
    TimeEntry { user_id: Uuid, date: NaiveDate },
    Client(Uuid),
    Project(Uuid),
    Task(Uuid),
    Person(Uuid),
    Invoice(Uuid),
}

/// How a field's values read: whole minutes, a decimal amount, or text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParityValueKind {
    Minutes,
    Money,
    Text,
}

/// One differing field. References to Harvest records are shown by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityField {
    pub field: String,
    pub kind: ParityValueKind,
    pub harvest: String,
    pub horae: String,
    /// What Harvest's own entries add up to, for an aggregate: it tells which
    /// side is off.
    pub expected: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityRecord {
    pub id: Uuid,
    pub harvest_id: Option<i64>,
    pub subject: ParitySubject,
    /// `None` when Horae does not have it.
    pub link: Option<ParityLink>,
    pub fields: Vec<ParityField>,
    pub confirmed: bool,
    pub minutes: i64,
    pub amount: Option<ParityAmount>,
}

/// A page of a group's records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityRecords {
    pub records: Vec<ParityRecord>,
    pub more: bool,
}
