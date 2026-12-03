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
