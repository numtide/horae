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
    /// An aggregate a record changed after the snapshot belongs to.
    Stale,
    /// A Horae record with no Harvest provenance: created in Horae, so
    /// Harvest has nothing to pair it with. Counted per entity, not listed.
    CreatedInHorae,
    /// A replay refused under Horae's approval or billing coverage, which
    /// Harvest does not have.
    ApprovalLock,
    /// A person's email: Horae keeps its own, the one they sign in with, once
    /// the account exists.
    SignInEmail,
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
            Self::CreatedInHorae => "created_in_horae",
            Self::ApprovalLock => "approval_lock",
            Self::SignInEmail => "sign_in_email",
        }
    }

    /// Rules under which the pair was not compared yet (it changed after the
    /// snapshot, or its deletion is not reconciled), as against rules that
    /// explain a difference.
    pub fn not_compared(self) -> bool {
        matches!(self, Self::InFlight | Self::Stale | Self::DeletionPending)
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

/// How far apart the two sides of a finding are: minutes, and hundredths of
/// `currency`. Never negative; a missing or extra record counts whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Impact {
    pub minutes: i64,
    pub cents: i64,
    pub currency: String,
}

/// Fields holding decimal hours.
const HOURS_FIELDS: [&str; 2] = ["hours", "billable_hours"];
/// Fields holding whole minutes.
const MINUTES_FIELDS: [&str; 2] = ["minutes", "uninvoiced_minutes"];
/// Fields holding an amount of the finding itself, as against a rate.
const AMOUNT_FIELDS: [&str; 9] = [
    "fee",
    "billable_amount",
    "uninvoiced_amount",
    "fee_balance",
    "total",
    "due_amount",
    "subtotal",
    "discount",
    "taxes",
];

/// What a field's values are, for showing them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// Decimal hours.
    Hours,
    /// Whole minutes.
    Minutes,
    /// A decimal amount or rate.
    Money,
    Text,
}

pub fn field_kind(field: &str) -> FieldKind {
    if HOURS_FIELDS.contains(&field) {
        FieldKind::Hours
    } else if MINUTES_FIELDS.contains(&field) {
        FieldKind::Minutes
    } else if AMOUNT_FIELDS.contains(&field)
        || matches!(
            field,
            "rate" | "default_rate" | "default_hourly_rate" | "cost_rate"
        )
    {
        FieldKind::Money
    } else {
        FieldKind::Text
    }
}

/// Decimal hours, negative ones included, as whole minutes, half up.
pub fn decimal_hours_to_minutes(text: &str) -> Option<i64> {
    i64::try_from(div_half_up(scaled_hours(text)? * 60, SCALE)).ok()
}

/// The impact the differing fields show by themselves: the widest gap in
/// hours and the widest in an amount. A value one side lacks counts as zero.
pub fn field_impact(fields: &[FieldDiff], currency: &str) -> Impact {
    let gap = |harvest: Option<i64>, horae: Option<i64>| {
        harvest
            .unwrap_or_default()
            .saturating_sub(horae.unwrap_or_default())
            .saturating_abs()
    };
    let mut impact = Impact {
        currency: currency.to_owned(),
        ..Impact::default()
    };
    for FieldDiff {
        field,
        harvest,
        horae,
    } in fields
    {
        match field_kind(field) {
            FieldKind::Hours => {
                let gap = gap(
                    decimal_hours_to_minutes(harvest),
                    decimal_hours_to_minutes(horae),
                );
                impact.minutes = impact.minutes.max(gap);
            }
            FieldKind::Minutes => {
                let gap = gap(harvest.parse().ok(), horae.parse().ok());
                impact.minutes = impact.minutes.max(gap);
            }
            FieldKind::Money if AMOUNT_FIELDS.contains(&field.as_str()) => {
                let cents = |text: &str| crate::money::parse_cents(text).ok();
                impact.cents = impact.cents.max(gap(cents(harvest), cents(horae)));
            }
            FieldKind::Money | FieldKind::Text => {}
        }
    }
    impact
}

/// The field that names a difference, so that findings differing in several
/// fields fall in one group: the one that moves hours or money most
/// directly, or the first.
pub fn lead_field(fields: &[FieldDiff]) -> Option<&str> {
    const FIRST: [&str; 9] = [
        "fixed_fee",
        "fee",
        "minutes",
        "rate",
        "rate_mode",
        "billable",
        "total",
        "due_amount",
        "member",
    ];
    FIRST
        .into_iter()
        .find(|name| fields.iter().any(|field| field.field == *name))
        .or_else(|| fields.first().map(|field| field.field.as_str()))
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
    /// An aggregate a record changed after the snapshot belongs to.
    pub stale: bool,
    /// A Horae record without Harvest provenance.
    pub created_in_horae: bool,
    /// The only differing field is a person's email.
    pub sign_in_email: bool,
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
        (
            facts.created_in_horae && class == Class::ExtraInHorae,
            Rule::CreatedInHorae,
        ),
        (
            facts.sign_in_email && class == Class::Different,
            Rule::SignInEmail,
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

/// Fixed point for exact sums of decimal hours: 10^9 parts of an hour.
const SCALE: i128 = 1_000_000_000;
/// Decimals Harvest's reports print at least; JSON numbers drop trailing
/// zeros, so `1.5` stands for `1.50`.
pub const REPORT_DECIMALS: u32 = 2;

/// Decimal hours as hours × 10^9; `None` for unreadable text or more than
/// nine decimals.
fn scaled_hours(text: &str) -> Option<i128> {
    let places = decimals(text);
    if places > 9 {
        return None;
    }
    let negative = text.starts_with('-');
    let digits: String = text
        .trim_start_matches('-')
        .chars()
        .filter(|c| *c != '.')
        .collect();
    let value = digits.parse::<i128>().ok()? * 10_i128.pow(9 - places);
    Some(if negative { -value } else { value })
}

/// Half up, away from zero, of `numerator / denominator` (positive).
fn div_half_up(numerator: i128, denominator: i128) -> i128 {
    let half = denominator / 2;
    if numerator >= 0 {
        (numerator + half) / denominator
    } else {
        -((-numerator + half) / denominator)
    }
}

/// Exact sums over the Harvest entries behind one aggregate, so the rounding
/// rule allows what converting those entries actually produced and nothing
/// more (FR-031). A missing or extra entry changes a total by its whole
/// value, which no conversion produces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntrySums {
    /// Σ hours × 60, in minutes × 10^9.
    pub exact_minutes: i128,
    /// Σ each entry's whole minutes, half up: what the importer stores.
    pub minutes: i64,
    /// Σ rate × hours, in hundredths × 10^9.
    pub exact_amount: i128,
    /// Σ Horae's line amount of each entry's whole minutes at its rate.
    pub amount_of_lines: i64,
    pub entries: u32,
    /// An entry was unreadable: nothing is explained.
    pub invalid: bool,
}

impl EntrySums {
    pub fn add_hours(&mut self, hours: &str) {
        match scaled_hours(hours) {
            Some(scaled) => {
                let whole = div_half_up(scaled * 60, SCALE);
                self.exact_minutes += scaled * 60;
                self.minutes += i64::try_from(whole).unwrap_or(i64::MAX);
                self.entries += 1;
            }
            None => self.invalid = true,
        }
    }

    /// These sums with `part`'s entries on Harvest's side only, for entries
    /// Harvest counts and the importer refused: Horae's side (whole minutes,
    /// lines) stays as it is.
    pub fn with_harvest_only(&self, part: &EntrySums) -> EntrySums {
        EntrySums {
            exact_minutes: self.exact_minutes + part.exact_minutes,
            exact_amount: self.exact_amount + part.exact_amount,
            ..*self
        }
    }

    /// A billable entry's amount at `rate_cents` an hour, in `currency`.
    pub fn add_amount(&mut self, hours: &str, rate_cents: i64, currency: &str) {
        let Some(scaled) = scaled_hours(hours) else {
            self.invalid = true;
            return;
        };
        self.exact_amount += i128::from(rate_cents) * scaled;
        let minutes = i32::try_from(div_half_up(scaled * 60, SCALE)).unwrap_or(i32::MAX);
        // A correction's line takes back what the same positive line adds:
        // half up on the magnitude, as `div_half_up` rounds.
        match crate::invoice::line_amount_cents(rate_cents, minutes.abs(), currency) {
            Ok(line) => self.amount_of_lines += i64::from(minutes.signum()) * line,
            Err(_) => self.invalid = true,
        }
    }
}

/// Whether rounding explains a difference in report hours. Each side is
/// checked against Harvest's entries on its own: Horae must hold exactly
/// the sum of each entry's whole minutes, and Harvest's rows must print the
/// entries' exact sum of decimal hours to within half their last digit (at
/// least [`REPORT_DECIMALS`], so 0.005 h a row): Harvest's reports are the
/// exact sums of the hours its listing gives. The gap between the two sides
/// is then at most that printing plus what converting each entry to whole
/// minutes moved it. In integers, in minutes × 10^9. Unreadable text is
/// never explained.
pub fn hours_explained(rows: &[&str], horae_minutes: i64, entries: &EntrySums) -> bool {
    if entries.invalid || horae_minutes != entries.minutes {
        return false;
    }
    let mut printed = 0_i128;
    let mut printing = 0_i128;
    for row in rows {
        let Some(scaled) = scaled_hours(row) else {
            return false;
        };
        printed += scaled * 60;
        // Half a unit of the last digit, in minutes × 10^9.
        printing += 30 * SCALE / 10_i128.pow(decimals(row).max(REPORT_DECIMALS));
    }
    (printed - entries.exact_minutes).abs() <= printing
}

/// Whether rounding explains a difference in a report amount (FR-031). Each
/// side is checked against Harvest's entries on its own: Horae's value is
/// the sum of its own lines and exactly the sum of each entry's line at its
/// whole minutes; Harvest's total is its entries' exact sum printed in
/// `rows` rows, half a step each. In hundredths × 10^9.
pub fn amount_explained(
    harvest: i64,
    horae: i64,
    horae_sum_of_lines: i64,
    rows: u32,
    entries: &EntrySums,
    step: i64,
) -> bool {
    if entries.invalid || horae != horae_sum_of_lines || horae != entries.amount_of_lines {
        return false;
    }
    let printed = 2 * (i128::from(harvest) * SCALE - entries.exact_amount).abs();
    printed <= i128::from(rows) * i128::from(step) * SCALE
}

/// Whether one entry's minutes are its decimal hours to within half a
/// minute: the importer's half-up conversion, and nothing more.
pub fn entry_minutes_match(harvest_hours: &str, horae_minutes: i64) -> bool {
    scaled_hours(harvest_hours)
        .is_some_and(|scaled| 2 * (scaled * 60 - i128::from(horae_minutes) * SCALE).abs() <= SCALE)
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
/// first, then oldest first). `last_compared` holds when each month was last
/// compared, in any ordered time (the server passes timestamps, so two runs
/// on one day do not tie). Sorted ascending.
pub fn months_to_compare<T: Ord + Copy>(
    today: NaiveDate,
    earliest: Option<NaiveDate>,
    last_compared: &BTreeMap<NaiveDate, T>,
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
/// ids or aggregate key and class give the same fingerprint. The differing
/// fields and their values stay out, so a difference whose value moves or
/// that another field joins (a growing total, an entry edited again) is
/// still the same finding; they are stored beside it for the CSV.
pub struct FindingKey<'a> {
    pub layer: Layer,
    pub entity: &'a str,
    pub harvest_id: Option<i64>,
    pub horae_id: Option<uuid::Uuid>,
    /// Canonical JSON text of the aggregate key, which names the aggregate
    /// and nothing it measures.
    pub aggregate_key: Option<&'a str>,
    pub class: Class,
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

/// Report requests a run sends: four time reports per month, one team
/// report per week, and one uninvoiced report per 365-day window.
pub fn report_requests(months: usize, weeks: usize, uninvoiced_windows: usize) -> usize {
    months * 4 + weeks + uninvoiced_windows
}

#[cfg(test)]
mod tests;
