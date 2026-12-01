//! Harvest parity: how a comparison of Horae with Harvest is classified, the
//! rounding rule that explains small amount differences, and the calendar the
//! report layer covers (specs/027-harvest-mirror/contracts/parity.md).
//!
//! Pure: the server lists both sides, normalizes them with the importer's
//! conversions and hands the results here.

use std::collections::BTreeMap;

use chrono::{Datelike, Duration, Months, NaiveDate, Weekday};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::types::RoundDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    Records,
    Totals,
    Invoices,
    /// The mirror's replays of Harvest's changes through Horae's operations.
    Operations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    MissingInHorae,
    ExtraInHorae,
    Different,
    /// Horae's operation refused a change Harvest accepted (operations
    /// layer only).
    Refused,
    Known,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    Rounding,
    Unsupported,
    /// A field the importer does not carry yet: one finding per field.
    NotImported,
    DeletionPending,
    /// Harvest changed the record after the compared snapshot: the import's
    /// capture start with the mirror off, the watermark with it on.
    InFlight,
    /// An aggregate over a period that a record changed after the snapshot
    /// touches.
    Stale,
    /// A replay refused for permission as the entry's owner: Harvest does
    /// not say who made the change, and a manager may have made it.
    OwnerRefused,
    /// A replay refused under Horae's approval or billing coverage, which
    /// Harvest does not have.
    ApprovalLock,
}

impl Layer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Records => "records",
            Self::Totals => "totals",
            Self::Invoices => "invoices",
            Self::Operations => "operations",
        }
    }
}

impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MissingInHorae => "missing_in_horae",
            Self::ExtraInHorae => "extra_in_horae",
            Self::Different => "different",
            Self::Refused => "refused",
            Self::Known => "known",
        }
    }
}

impl Rule {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rounding => "rounding",
            Self::Unsupported => "unsupported",
            Self::NotImported => "not_imported",
            Self::DeletionPending => "deletion_pending",
            Self::InFlight => "in_flight",
            Self::Stale => "stale",
            Self::OwnerRefused => "owner_refused",
            Self::ApprovalLock => "approval_lock",
        }
    }
}

/// One differing field, with both values as exact text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDiff {
    pub field: String,
    pub harvest: String,
    pub horae: String,
}

impl FieldDiff {
    pub fn new(field: &str, harvest: impl ToString, horae: impl ToString) -> Self {
        Self {
            field: field.to_owned(),
            harvest: harvest.to_string(),
            horae: horae.to_string(),
        }
    }
}

/// The differing fields of two values, in the order given. Each tuple is a
/// field name and its Harvest and Horae text.
pub fn diff_fields<'a>(
    pairs: impl IntoIterator<Item = (&'a str, String, String)>,
) -> Vec<FieldDiff> {
    pairs
        .into_iter()
        .filter(|(_, harvest, horae)| harvest != horae)
        .map(|(field, harvest, horae)| FieldDiff::new(field, harvest, horae))
        .collect()
}

/// What pairing found, before any rule applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Equal,
    MissingInHorae,
    ExtraInHorae,
    Different(Vec<FieldDiff>),
}

/// The facts the rules look at. The server decides each from its data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Facts {
    /// Every differing field is an amount, and [`rounding_explains`] holds
    /// for each.
    pub rounding: bool,
    /// The difference comes from something Horae does not model (expenses,
    /// billing by person, a field the importer does not carry).
    pub unsupported: bool,
    /// Every differing field is one the importer does not carry.
    pub not_imported: bool,
    /// Gone from Harvest, and the last reconciliation ran before that could
    /// have been seen.
    pub deletion_pending: bool,
    /// Harvest changed the record after the compared snapshot.
    pub in_flight: bool,
    /// An aggregate whose period a record changed after the snapshot touches.
    pub stale: bool,
}

/// The class and rule of a non-equal outcome; `None` for an equal pair. The
/// rules apply in the contract's order and the first that holds wins.
pub fn classify(outcome: &Outcome, facts: Facts) -> Option<(Class, Option<Rule>)> {
    let class = match outcome {
        Outcome::Equal => return None,
        Outcome::MissingInHorae => Class::MissingInHorae,
        Outcome::ExtraInHorae => Class::ExtraInHorae,
        Outcome::Different(_) => Class::Different,
    };
    let rule = [
        (facts.rounding && class == Class::Different, Rule::Rounding),
        (facts.unsupported, Rule::Unsupported),
        (
            facts.not_imported && class == Class::Different,
            Rule::NotImported,
        ),
        (
            facts.deletion_pending && class == Class::ExtraInHorae,
            Rule::DeletionPending,
        ),
        (facts.in_flight, Rule::InFlight),
        (facts.stale, Rule::Stale),
    ]
    .into_iter()
    .find_map(|(holds, rule)| holds.then_some(rule));
    Some(match rule {
        Some(rule) => (Class::Known, Some(rule)),
        None => (class, None),
    })
}

/// Whether rounding explains an amount difference (FR-031): the two differ by
/// at most half a currency step per line or entry, `2 × |d| ≤ lines × step`
/// in hundredths, and Horae's value is the sum of its own rounded lines. No
/// line means no rounding, so any difference stands.
pub fn rounding_explains(
    harvest: i64,
    horae: i64,
    horae_sum_of_lines: i64,
    lines: u32,
    step: i64,
) -> bool {
    let difference = i128::from(harvest) - i128::from(horae);
    horae == horae_sum_of_lines && 2 * difference.abs() <= i128::from(lines) * i128::from(step)
}

/// Whether rounding explains a difference in report hours. Harvest sums each
/// entry's decimal hours, and Horae each entry's whole minutes (rounded half
/// up from those hours), so `entries` entries may differ by half a minute
/// each, and the report's total by half its last digit. In integers, in
/// units of a minute over `10^d` for Harvest's `d` decimals:
/// `2 × |hours × 60 − minutes × 10^d| ≤ entries × 10^d + 60`. Unreadable text
/// is never explained.
pub fn hours_explained(harvest_hours: &str, horae_minutes: i64, entries: u32) -> bool {
    hours_within(harvest_hours, horae_minutes, entries, 60)
}

/// Whether one entry's minutes are its decimal hours to within half a
/// minute: the importer's half-up conversion, and nothing more.
pub fn entry_minutes_match(harvest_hours: &str, horae_minutes: i64) -> bool {
    hours_within(harvest_hours, horae_minutes, 1, 0)
}

fn hours_within(harvest_hours: &str, horae_minutes: i64, entries: u32, slack: i128) -> bool {
    let places = decimals(harvest_hours);
    if places > 18 {
        return false;
    }
    let digits: String = harvest_hours.chars().filter(|c| *c != '.').collect();
    let Ok(scaled_hours) = digits.parse::<i128>() else {
        return false;
    };
    let unit = 10_i128.pow(places);
    let difference = scaled_hours * 60 - i128::from(horae_minutes) * unit;
    2 * difference.abs() <= i128::from(entries) * unit + slack
}

/// The decimals of a decimal text: `"1.50"` → 2, `"3"` → 0.
pub fn decimals(text: &str) -> u32 {
    text.split_once('.')
        .map_or(0, |(_, fraction)| fraction.len() as u32)
}

/// `minutes` as decimal hours with `decimals` digits, half up, in integer
/// arithmetic: `minutes_as_hours(100, 2)` is `"1.67"`. Report hours are
/// compared as text at Harvest's precision.
pub fn minutes_as_hours(minutes: i64, decimals: u32) -> String {
    let negative = minutes < 0;
    let scale = 10_i128.pow(decimals.min(30));
    let numerator = i128::from(minutes).abs() * scale;
    let scaled = (numerator * 2 + 60) / 120;
    let whole = scaled / scale;
    let sign = if negative && scaled != 0 { "-" } else { "" };
    if decimals == 0 {
        return format!("{sign}{whole}");
    }
    let fraction = scaled % scale;
    format!(
        "{sign}{whole}.{fraction:0width$}",
        width = decimals.min(30) as usize
    )
}

/// Harvest's account rounding, as its entries reveal it. The API has no
/// setting for it, but every entry carries `hours` and `rounded_hours`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HarvestRounding {
    /// No entry to tell from, or entries that no single rule explains.
    Unknown,
    /// Rounding changes no entry, and every entry is already a multiple of
    /// the smallest increment, so it may be on as well as off.
    Ambiguous,
    Off,
    On {
        increment: u32,
        direction: RoundDir,
    },
}

const INCREMENTS: [u32; 6] = [60, 30, 15, 10, 6, 5];

/// Infer Harvest's rounding from `(minutes, rounded minutes)` of its entries:
/// the largest common increment of the rounded values, and the direction
/// every entry moved. Unknown unless one rule reproduces every entry.
pub fn infer_rounding(entries: &[(u32, u32)]) -> HarvestRounding {
    if entries.is_empty() {
        return HarvestRounding::Unknown;
    }
    if entries.iter().all(|(minutes, rounded)| minutes == rounded) {
        let smallest = INCREMENTS[INCREMENTS.len() - 1];
        return if entries.iter().all(|(minutes, _)| minutes % smallest == 0) {
            HarvestRounding::Ambiguous
        } else {
            HarvestRounding::Off
        };
    }
    let Some(increment) = INCREMENTS
        .into_iter()
        .find(|inc| entries.iter().all(|(_, rounded)| rounded % inc == 0))
    else {
        return HarvestRounding::Unknown;
    };
    [RoundDir::Up, RoundDir::Down, RoundDir::Nearest]
        .into_iter()
        .find(|dir| {
            entries.iter().all(|(minutes, rounded)| {
                crate::rounding::round(*minutes, increment, *dir) == *rounded
            })
        })
        .map_or(HarvestRounding::Unknown, |direction| HarvestRounding::On {
            increment,
            direction,
        })
}

impl HarvestRounding {
    /// Whether Horae's organization rounding (`round_minutes`, `round_dir`)
    /// is the same rule. An unknown or ambiguous rule never conflicts.
    pub fn matches(self, increment: u32, direction: RoundDir) -> bool {
        match self {
            Self::Unknown | Self::Ambiguous => true,
            Self::Off => increment == 0,
            Self::On {
                increment: harvest,
                direction: harvest_dir,
            } => harvest == increment && harvest_dir == direction,
        }
    }

    /// The rule as text, for the run and its configuration finding.
    pub fn describe(self) -> String {
        match self {
            Self::Unknown => "unknown".into(),
            Self::Ambiguous => "ambiguous".into(),
            Self::Off => "off".into(),
            Self::On {
                increment,
                direction,
            } => format!("{direction} {increment}"),
        }
    }
}

/// Horae's rounding as [`HarvestRounding::describe`] writes it.
pub fn describe_horae_rounding(increment: u32, direction: RoundDir) -> String {
    if increment == 0 {
        "off".into()
    } else {
        format!("{direction} {increment}")
    }
}

/// The first day of `date`'s month.
pub fn month_of(date: NaiveDate) -> NaiveDate {
    date.with_day(1).expect("every month has a first day")
}

/// The last day of the month that starts on `month`.
pub fn month_end(month: NaiveDate) -> NaiveDate {
    month + Months::new(1) - Duration::days(1)
}

/// Months the nightly run compares recently: this one and the three before.
pub const RECENT_MONTHS: u32 = 4;
/// Older months compared per night, least recently compared first.
pub const OLDER_PER_NIGHT: usize = 12;

/// The months a run compares (FR-035): all of them from `earliest` to
/// `today`'s month when `all`, otherwise the recent ones and the
/// [`OLDER_PER_NIGHT`] older ones compared longest ago (never compared
/// first, then oldest first). Sorted ascending.
pub fn months_to_compare(
    today: NaiveDate,
    earliest: Option<NaiveDate>,
    last_compared: &BTreeMap<NaiveDate, NaiveDate>,
    all: bool,
) -> Vec<NaiveDate> {
    let current = month_of(today);
    let earliest = earliest.map(month_of).unwrap_or(current).min(current);
    let recent_start = current - Months::new(RECENT_MONTHS - 1);
    let mut months = Vec::new();
    let mut month = earliest;
    while month <= current {
        months.push(month);
        month = month + Months::new(1);
    }
    if all {
        return months;
    }
    let (mut older, recent): (Vec<_>, Vec<_>) =
        months.into_iter().partition(|month| *month < recent_start);
    older.sort_by_key(|month| (last_compared.get(month).copied(), *month));
    older.truncate(OLDER_PER_NIGHT);
    let mut chosen: Vec<_> = older.into_iter().chain(recent).collect();
    chosen.sort();
    chosen
}

/// Weeks the person-week layer compares: the current one and the
/// `previous` before it, oldest first, as (first day, last day).
pub fn weeks_to_compare(
    today: NaiveDate,
    week_start: Weekday,
    previous: u32,
) -> Vec<(NaiveDate, NaiveDate)> {
    let back = (7 + today.weekday().num_days_from_monday() - week_start.num_days_from_monday()) % 7;
    let start = today - Duration::days(i64::from(back));
    (0..=previous)
        .rev()
        .map(|weeks| {
            let first = start - Duration::weeks(i64::from(weeks));
            (first, first + Duration::days(6))
        })
        .collect()
}

/// A week's approval state from its entries' states, as both sides are
/// summarized: approved when every entry is, submitted when any is waiting,
/// and unsubmitted otherwise (including a week without entries).
pub fn week_approval<'a>(states: impl IntoIterator<Item = &'a str>) -> &'static str {
    let mut any = false;
    let mut all_approved = true;
    let mut submitted = false;
    for state in states {
        any = true;
        all_approved &= state == "approved";
        submitted |= state == "submitted";
    }
    if any && all_approved {
        "approved"
    } else if submitted {
        "submitted"
    } else {
        "unsubmitted"
    }
}

/// What identifies a finding across runs (FR-032): the same layer, entity,
/// ids or aggregate key, class and values give the same fingerprint.
pub struct FindingKey<'a> {
    pub layer: Layer,
    pub entity: &'a str,
    pub harvest_id: Option<i64>,
    pub horae_id: Option<uuid::Uuid>,
    /// Canonical JSON text of the aggregate key.
    pub aggregate_key: Option<&'a str>,
    pub class: Class,
    pub fields: &'a [FieldDiff],
}

pub fn fingerprint(key: &FindingKey<'_>) -> [u8; 32] {
    let mut hash = Sha256::new();
    // Length-prefixed parts, so no two different keys share an encoding.
    let mut part = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    };
    part(key.layer.as_str().as_bytes());
    part(key.entity.as_bytes());
    part(&key.harvest_id.map(i64::to_be_bytes).unwrap_or_default());
    part(
        key.horae_id
            .map(|id| *id.as_bytes())
            .unwrap_or_default()
            .as_slice(),
    );
    part(key.aggregate_key.unwrap_or_default().as_bytes());
    part(key.class.as_str().as_bytes());
    for field in key.fields {
        part(field.field.as_bytes());
        part(field.harvest.as_bytes());
        part(field.horae.as_bytes());
    }
    hash.finalize().into()
}

/// What groups the operations layer's replays into one finding: the action,
/// the outcome, the known rule, the refusal code and the names of the
/// differing fields. No ids or values, so one rule that refuses many entries
/// reads as one finding with a count.
pub struct OperationPattern<'a> {
    /// `create`, `update` or `delete`.
    pub action: &'a str,
    /// `equal`, `different`, `refused` or `skipped`.
    pub outcome: &'a str,
    pub rule: Option<Rule>,
    pub code: Option<&'a str>,
    pub fields: &'a [FieldDiff],
    /// The person had never been activated and was active for the replay
    /// only: such replays group apart, so a reviewer sees it.
    pub treated_as_active: bool,
}

impl OperationPattern<'_> {
    /// The pattern's fingerprint, also the finding's.
    pub fn fingerprint(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        let mut part = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        };
        part(Layer::Operations.as_str().as_bytes());
        part(self.action.as_bytes());
        part(self.outcome.as_bytes());
        part(self.rule.map_or("", Rule::as_str).as_bytes());
        part(self.code.unwrap_or_default().as_bytes());
        part(&[u8::from(self.treated_as_active)]);
        for field in self.fields {
            part(field.field.as_bytes());
        }
        hash.finalize().into()
    }
}

/// The Reports API allows 100 requests per 15 minutes (research R-1); the
/// parity job keeps to 90 so a person using Harvest's own reports meanwhile
/// does not trip the limit.
pub const REPORT_REQUESTS_PER_WINDOW: usize = 90;
pub const REPORT_WINDOW: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// How long to wait before the next report request, given when the earlier
/// ones were sent (as offsets from any fixed origin) and now.
pub fn report_wait(sent: &[std::time::Duration], now: std::time::Duration) -> std::time::Duration {
    let in_window: Vec<_> = sent
        .iter()
        .filter(|at| now.saturating_sub(**at) < REPORT_WINDOW)
        .collect();
    if in_window.len() < REPORT_REQUESTS_PER_WINDOW {
        return std::time::Duration::ZERO;
    }
    let oldest = in_window.iter().copied().min().copied().unwrap_or_default();
    (oldest + REPORT_WINDOW).saturating_sub(now)
}

/// Report requests a run sends: four time reports per month, one team
/// report per week, and one uninvoiced report per 365-day window.
pub fn report_requests(months: usize, weeks: usize, uninvoiced_windows: usize) -> usize {
    months * 4 + weeks + uninvoiced_windows
}

#[cfg(test)]
mod tests;
