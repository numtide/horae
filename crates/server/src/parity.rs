//! The Harvest parity check (spec 027, US5): compares Horae with Harvest in
//! three layers (records, report totals, invoices), classifies every
//! difference and stores the run with its findings
//! (specs/027-harvest-mirror/contracts/parity.md).
//!
//! It needs no mirror. Horae's data is the last import's snapshot, or with
//! the mirror on the last pass's watermarks ([`snapshot`]), so a record
//! Harvest changed after it is in flight, not a difference, and the
//! aggregates it belongs to are stale. Horae's figures
//! come from the operations users see (`ops::reports::time`, the uninvoiced
//! view) under the authority of the administrator who asked for the run.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Context as _;
use chrono::{DateTime, NaiveDate, Utc};
use horae_core::importers::harvest::convert::hours_to_minutes;
use horae_core::importers::harvest::types::{EntityType, HarvestRole};
use horae_core::parity::{
    Class, Facts, FieldDiff, HarvestRounding, Impact, Layer, Outcome, Rule, classify,
    describe_horae_rounding, field_impact, infer_rounding, lead_field, months_to_compare,
    report_requests, weeks_to_compare,
};
use horae_harvest::http::ApiHttp;
use horae_harvest::v2::ApiTimeEntry;
use horae_jobs::{BoxFuture, Completed, JobContext, JobError, RetryPolicy};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::config::HarvestConfig;
use crate::importers::harvest::{ApiImportError, credentials};
use crate::models::harvest_parity::{ExcludedExpenses, LayerCounts, ParityMonths, ParitySubject};
use crate::ops::{self, Caller};
use crate::state::AppState;

pub(crate) mod differences;
mod harvest;
mod invoices;
mod operations;
mod records;
pub(crate) mod store;
mod totals;

#[cfg(test)]
mod tests;

pub const KIND: &str = "harvest_parity_check";
/// The nightly schedule's name, one per organization.
pub const SCHEDULE: &str = "harvest_parity_check";
/// Weeks before the current one that the person-week layer compares.
const PREVIOUS_WEEKS: u32 = 4;

/// One attempt: a failed run is stored as failed, and the next run (nightly
/// or on demand) is the retry.
pub const POLICY: RetryPolicy = RetryPolicy {
    max_attempts: 1,
    first_delay: std::time::Duration::ZERO,
    multiplier: 1,
    max_delay: std::time::Duration::ZERO,
};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Payload {
    /// The administrator whose authority the run reads Horae with: who asked
    /// for it, or who turned the nightly schedule on.
    pub authority_id: Uuid,
    pub months: ParityMonths,
}

pub fn concurrency_key(org_id: Uuid) -> String {
    format!("harvest:{org_id}:parity")
}

/// What Horae's Harvest data stands for: the last committed import.
#[derive(Debug, Clone, Copy)]
pub struct Snapshot {
    /// When that import's last attempt started reading Harvest.
    pub at: DateTime<Utc>,
    pub import_job_id: Uuid,
}

/// What Horae's data stands for, once a full import has completed (parity
/// has nothing to compare before that). With the mirror off, the last
/// committed API import. With it on or paused, imports are refused and the
/// mirror keeps Horae current, so once a pass has completed `at` is the
/// oldest stored watermark of the entities parity compares, or the import's
/// start if that is later: Harvest records changed after it may not be
/// applied yet.
pub async fn snapshot(
    conn: &mut sqlx::PgConnection,
    org_id: Uuid,
) -> sqlx::Result<Option<Snapshot>> {
    let Some(import) = import_snapshot(&mut *conn, org_id).await? else {
        return Ok(None);
    };
    let mirrored = sqlx::query_scalar!(
        r#"SELECT min(w.value::timestamptz) AS "at: DateTime<Utc>"
             FROM harvest_mirrors m
             JOIN harvest_credentials c ON c.org_id = m.org_id
             CROSS JOIN LATERAL jsonb_each_text(c.synced_watermark) w
            WHERE m.org_id = $1 AND m.state <> 'off' AND m.last_success_at IS NOT NULL
              AND w.key = ANY($2)"#,
        org_id,
        &MIRRORED_ENTITIES.map(String::from) as &[String],
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(Some(Snapshot {
        // Never before the import: a mirror turned on again keeps the
        // marks of its earlier session until its next pass.
        at: mirrored.map_or(import.at, |marks| marks.max(import.at)),
        ..import
    }))
}

/// The mirror's steps whose records parity compares.
const MIRRORED_ENTITIES: [&str; 8] = [
    "person",
    "client",
    "project",
    "task",
    "task_assignment",
    "user_assignment",
    "invoice",
    "time_entry",
];

/// The last committed API import, once a full one has completed.
async fn import_snapshot<'e>(
    exec: impl sqlx::PgExecutor<'e>,
    org_id: Uuid,
) -> sqlx::Result<Option<Snapshot>> {
    let row = sqlx::query!(
        r#"SELECT j.id,
                  COALESCE((SELECT max(a.started_at) FROM horae_job_attempts a WHERE a.job_id = j.id),
                           j.started_at, j.created_at) AS "at!: DateTime<Utc>"
             FROM horae_jobs j
            WHERE j.org_id = $1 AND j.kind = 'harvest_api_import' AND j.status = 'succeeded'
              AND j.payload->'payload'->'value'->>'mode' = 'Commit'
              AND EXISTS (SELECT 1 FROM horae_jobs f
                           WHERE f.org_id = $1 AND f.kind = 'harvest_api_import'
                             AND f.status = 'succeeded'
                             AND f.payload->'payload'->'value'->>'mode' = 'Commit'
                             AND f.payload->'payload'->'value'->>'sync' = 'Full')
            ORDER BY j.finished_at DESC NULLS LAST, j.id DESC
            LIMIT 1"#,
        org_id,
    )
    .fetch_optional(exec)
    .await?;
    Ok(row.map(|row| Snapshot {
        at: row.at,
        import_job_id: row.id,
    }))
}

/// Whether an import, from the API or a file, may have changed Horae's data
/// and ended since `at`. One that failed or was cancelled keeps what it wrote,
/// if it started; a preview writes nothing.
pub(crate) async fn imported_since<'e>(
    exec: impl sqlx::PgExecutor<'e>,
    org_id: Uuid,
    at: DateTime<Utc>,
) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS(
               SELECT 1 FROM horae_jobs
                WHERE org_id = $1 AND kind IN ('harvest_api_import', 'harvest_csv_import')
                  AND payload->'payload'->'value'->>'mode' = 'Commit'
                  AND finished_at >= $2
                  AND (status = 'succeeded'
                       OR (status IN ('failed', 'cancelled') AND started_at IS NOT NULL))
           ) AS "imported!""#,
        org_id,
        at as DateTime<Utc>,
    )
    .fetch_one(exec)
    .await
}

/// A non-equal result, before it is fingerprinted and stored.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Finding {
    pub layer: Layer,
    pub entity: &'static str,
    pub harvest_id: Option<i64>,
    pub horae_id: Option<Uuid>,
    pub aggregate_key: Option<serde_json::Value>,
    pub class: Class,
    pub rule: Option<Rule>,
    /// The class before any rule: what a not-compared finding (in flight,
    /// stale) would be, so its fingerprint links the nights around it.
    pub compared: Class,
    pub fields: Vec<FieldDiff>,
    /// For an aggregate, the inputs of its rounding rule: what Horae should
    /// hold from Harvest's entries. Not part of the fingerprint.
    pub bound: Option<serde_json::Value>,
    /// What groups it with others of its layer, entity and class.
    pub cause: String,
    pub impact: Impact,
    /// The names of a record Horae does not have.
    pub subject: Option<ParitySubject>,
}

/// Which record or aggregate a result is about, and what it is worth.
#[derive(Debug, Clone, Default)]
pub(crate) struct Ids {
    pub harvest_id: Option<i64>,
    pub horae_id: Option<Uuid>,
    pub key: Option<serde_json::Value>,
    pub bound: Option<serde_json::Value>,
    /// With no minutes or amount, the differing fields give them.
    pub impact: Impact,
    pub subject: Option<ParitySubject>,
}

/// Everything a run found, by layer.
#[derive(Debug, Default)]
pub(crate) struct Comparison {
    pub findings: Vec<Finding>,
    pub counts: BTreeMap<Layer, LayerCounts>,
    /// By layer, entity and field: records affected, and whether it changes
    /// amounts. Stored as one finding per field, not one per record.
    pub not_imported: BTreeMap<(Layer, &'static str, String), (i64, bool)>,
    /// Horae records without provenance, by layer and entity.
    pub created_in_horae: BTreeMap<(Layer, &'static str), i64>,
    pub expenses: Vec<ExcludedExpenses>,
}

impl Comparison {
    pub fn add(
        &mut self,
        layer: Layer,
        entity: &'static str,
        ids: Ids,
        outcome: Outcome,
        facts: Facts,
    ) {
        let counts = self.counts.entry(layer).or_default();
        let Some((class, rule)) = classify(&outcome, facts) else {
            counts.equal += 1;
            return;
        };
        match (class, rule) {
            (Class::Known, Some(rule)) => {
                *counts.known.entry(rule.as_str().to_owned()).or_default() += 1;
            }
            (Class::MissingInHorae, _) => counts.missing_in_horae += 1,
            (Class::ExtraInHorae, _) => counts.extra_in_horae += 1,
            _ => counts.different += 1,
        }
        let (compared, fields) = match outcome {
            Outcome::Different(fields) => (Class::Different, fields),
            Outcome::MissingInHorae => (Class::MissingInHorae, Vec::new()),
            _ => (Class::ExtraInHorae, Vec::new()),
        };
        let mut impact = ids.impact;
        if let Some(currency) = ids.key.as_ref().and_then(|key| key["currency"].as_str()) {
            impact.currency = currency.to_owned();
        }
        if impact.minutes == 0 && impact.cents == 0 {
            impact = field_impact(&fields, &impact.currency);
        }
        let cause = match (layer, entity) {
            // A client's uninvoiced hours and its amounts are findings apart,
            // whichever side lacks them.
            (Layer::Totals, "uninvoiced") => Some(
                if ids
                    .key
                    .as_ref()
                    .is_some_and(|key| key["currency"].is_string())
                {
                    "uninvoiced_amount"
                } else {
                    "uninvoiced_minutes"
                },
            ),
            // A report's row is one difference however many of its columns
            // differ.
            (Layer::Totals, _) => None,
            _ => lead_field(&fields),
        };
        self.findings.push(Finding {
            cause: cause.unwrap_or_default().to_owned(),
            impact,
            subject: ids.subject,
            layer,
            entity,
            harvest_id: ids.harvest_id,
            horae_id: ids.horae_id,
            aggregate_key: ids.key,
            class,
            rule,
            compared,
            fields,
            bound: ids.bound,
        });
    }

    /// A record compared on fields Horae imports (`fields`) and on fields
    /// the importer does not carry (`not_imported`, each with whether it can
    /// change an amount). A difference in an imported field is a finding; a
    /// record that differs only in fields the importer does not carry is
    /// counted as known, and each such field is summed for the run.
    pub fn add_record(
        &mut self,
        entity: &'static str,
        ids: Ids,
        fields: Vec<FieldDiff>,
        not_imported: Vec<(FieldDiff, bool)>,
        facts: Facts,
    ) {
        if fields.is_empty() && !not_imported.is_empty() {
            self.add_not_imported(Layer::Records, entity, &not_imported);
            return;
        }
        let outcome = if fields.is_empty() {
            Outcome::Equal
        } else {
            Outcome::Different(fields)
        };
        self.add(Layer::Records, entity, ids, outcome, facts);
        for (field, changes_amount) in &not_imported {
            self.not_imported_field(Layer::Records, entity, &field.field, *changes_amount);
        }
    }

    /// A record or aggregate that differs only in fields the importer does
    /// not carry: counted as known, each field summed for the run.
    pub fn add_not_imported(
        &mut self,
        layer: Layer,
        entity: &'static str,
        fields: &[(FieldDiff, bool)],
    ) {
        *self
            .counts
            .entry(layer)
            .or_default()
            .known
            .entry(Rule::NotImported.as_str().to_owned())
            .or_default() += 1;
        for (field, changes_amount) in fields {
            self.not_imported_field(layer, entity, &field.field, *changes_amount);
        }
    }

    fn not_imported_field(
        &mut self,
        layer: Layer,
        entity: &'static str,
        field: &str,
        changes_amount: bool,
    ) {
        let summary = self
            .not_imported
            .entry((layer, entity, field.to_owned()))
            .or_default();
        summary.0 += 1;
        summary.1 |= changes_amount;
    }

    /// A Horae record without provenance: counted, and summed per entity.
    pub fn created_in_horae(&mut self, layer: Layer, entity: &'static str) {
        *self
            .counts
            .entry(layer)
            .or_default()
            .known
            .entry(Rule::CreatedInHorae.as_str().to_owned())
            .or_default() += 1;
        *self.created_in_horae.entry((layer, entity)).or_default() += 1;
    }

    /// Harvest's names for the totals Horae lacks, whose client, project, task
    /// or person it may lack too.
    fn name_totals(&mut self, records: &harvest::Records) {
        let clients: HashMap<i64, &str> =
            records.clients.iter().map(|c| (c.id, &*c.name)).collect();
        let projects: HashMap<i64, &str> =
            records.projects.iter().map(|p| (p.id, &*p.name)).collect();
        let tasks: HashMap<i64, &str> = records.tasks.iter().map(|t| (t.id, &*t.name)).collect();
        let people: HashMap<i64, String> = records
            .users
            .iter()
            .map(|u| (u.id, u.full_name()))
            .collect();
        for finding in &mut self.findings {
            if finding.layer != Layer::Totals || finding.compared != Class::MissingInHorae {
                continue;
            }
            let Some(key) = &finding.aggregate_key else {
                continue;
            };
            let id = |kind: &str| key[kind].as_i64();
            let name = |names: &HashMap<i64, &str>, id: Option<i64>| {
                id.and_then(|id| names.get(&id))
                    .map(|name| (*name).to_owned())
            };
            finding.subject = Some(ParitySubject {
                client: name(&clients, id("client")),
                project: name(&projects, id("project")),
                task: name(&tasks, id("task")),
                person: id("person").and_then(|id| people.get(&id).cloned()),
                ..ParitySubject::default()
            });
        }
    }

    /// The per-field and per-entity summaries as one known finding each, so
    /// the CSV lists them without a row per record.
    pub fn summarize(&mut self) {
        let known = |layer, entity: &'static str, key, rule, field: FieldDiff| Finding {
            layer,
            entity,
            harvest_id: None,
            horae_id: None,
            aggregate_key: Some(key),
            class: Class::Known,
            rule: Some(rule),
            compared: Class::Known,
            fields: vec![field],
            bound: None,
            cause: String::new(),
            impact: Impact::default(),
            subject: None,
        };
        for ((layer, entity, field), (records, _)) in &self.not_imported {
            self.findings.push(known(
                *layer,
                entity,
                serde_json::json!({ "field": field }),
                Rule::NotImported,
                FieldDiff::new("records", records, ""),
            ));
        }
        for ((layer, entity), records) in &self.created_in_horae {
            self.findings.push(known(
                *layer,
                entity,
                serde_json::json!({ "source": "horae" }),
                Rule::CreatedInHorae,
                FieldDiff::new("records", "", records),
            ));
        }
    }
}

/// The report groups a record changed after the snapshot belongs to (C1 of
/// the review): by dimension (`client`, `project`, `task`, `person`), group
/// (the Harvest id as text, or `horae:<id>`) and day. Only those aggregates
/// are stale; any other difference in the same period stands.
#[derive(Debug, Default)]
pub(crate) struct Touched(BTreeSet<(&'static str, String, NaiveDate)>);

/// The four report dimensions, in the order [`Line::groups`] holds them.
pub(crate) const DIMENSIONS: [&str; 4] = ["client", "project", "task", "person"];

impl Touched {
    pub fn add(&mut self, dimension: &'static str, group: String, day: NaiveDate) {
        self.0.insert((dimension, group, day));
    }

    /// Every group of an entry's day.
    pub fn entry(&mut self, day: NaiveDate, groups: &[String; 4]) {
        for (dimension, group) in DIMENSIONS.into_iter().zip(groups) {
            self.add(dimension, group.clone(), day);
        }
    }

    /// Whether a group was touched on a day from `first` to `last`.
    pub fn within(
        &self,
        dimension: &'static str,
        group: &str,
        first: NaiveDate,
        last: NaiveDate,
    ) -> bool {
        self.0
            .range((dimension, group.to_owned(), first)..=(dimension, group.to_owned(), last))
            .next()
            .is_some()
    }

    /// Whether a group was touched on any day.
    pub fn ever(&self, dimension: &'static str, group: &str) -> bool {
        self.within(dimension, group, NaiveDate::MIN, NaiveDate::MAX)
    }
}

/// One Horae entry as the totals layer sums it: its report groups, and what
/// the report and the uninvoiced view count of it.
#[derive(Debug, Clone)]
pub(crate) struct Line {
    pub day: NaiveDate,
    /// The group of each of [`DIMENSIONS`].
    pub groups: [String; 4],
    pub currency: String,
    /// Billable as the reports count it.
    pub billable: bool,
    /// Eligible for the uninvoiced view.
    pub uninvoiced: bool,
    /// The entry's line amount, as the reports and the uninvoiced view sum it.
    pub cents: i64,
    /// The entry's minutes after the organization's rounding, as the
    /// uninvoiced view sums them.
    pub minutes: i64,
    /// On a project Harvest bills a fixed fee for.
    pub fixed_fee: bool,
}

/// Harvest ids and Horae ids, both ways, from the import's provenance.
#[derive(Debug, Default)]
pub(crate) struct Provenance {
    /// By `EntityType::as_str`, the column's enum label.
    to_horae: HashMap<(String, i64), Uuid>,
    /// From originals only: a correction shares its original's entry.
    to_harvest: HashMap<Uuid, i64>,
    /// Harvest entries of negative hours netted into another entry's Horae
    /// entry.
    corrections: HashSet<i64>,
}

impl Provenance {
    async fn load(tx: &mut ops::Tx, org_id: Uuid) -> sqlx::Result<Self> {
        let rows = sqlx::query!(
            r#"SELECT harvest_entity_type::text AS "kind!", harvest_import_id, horae_id,
                      correction_minutes IS NOT NULL AS "correction!"
                 FROM harvest_import_map WHERE org_id = $1"#,
            org_id,
        )
        .fetch_all(&mut **tx)
        .await?;
        let mut provenance = Self::default();
        for row in rows {
            provenance
                .to_horae
                .insert((row.kind, row.harvest_import_id), row.horae_id);
            if row.correction {
                provenance.corrections.insert(row.harvest_import_id);
            } else {
                provenance
                    .to_harvest
                    .insert(row.horae_id, row.harvest_import_id);
            }
        }
        Ok(provenance)
    }

    /// Whether the Harvest time entry is a correction netted into the entry
    /// of the one it corrects.
    pub fn is_correction(&self, harvest_id: i64) -> bool {
        self.corrections.contains(&harvest_id)
    }

    pub fn horae(&self, kind: EntityType, harvest_id: i64) -> Option<Uuid> {
        self.to_horae
            .get(&(kind.as_str().to_owned(), harvest_id))
            .copied()
    }

    pub fn harvest(&self, horae_id: Uuid) -> Option<i64> {
        self.to_harvest.get(&horae_id).copied()
    }

    /// A Horae reference as the Harvest id it was imported from, for
    /// comparing references as text.
    pub fn reference(&self, horae_id: Option<Uuid>) -> String {
        match horae_id {
            Some(id) => self
                .harvest(id)
                .map_or_else(|| format!("horae:{id}"), |harvest| harvest.to_string()),
            None => String::new(),
        }
    }
}

/// The calendar a run covers and what it learned from Harvest's records.
pub(crate) struct Scope {
    pub snapshot: Snapshot,
    pub today: NaiveDate,
    pub months: Vec<NaiveDate>,
    pub weeks: Vec<(NaiveDate, NaiveDate)>,
    pub windows: Vec<(NaiveDate, NaiveDate)>,
    /// The report groups records changed after the snapshot belong to,
    /// before and after the change: only those aggregates are stale.
    pub touched: Touched,
    /// Harvest projects with a fixed fee. The reports are read without
    /// fixed fees, so Harvest leaves their time out of its amounts and of
    /// its uninvoiced hours. Horae does the same for a project it carries
    /// the fee of, and prices the time hourly otherwise: that share of an
    /// amount or of uninvoiced hours is compared apart.
    pub fixed_fee: BTreeSet<i64>,
    pub approvals: bool,
    /// The account's invoices feature: off, there are no invoices or invoice
    /// links to compare.
    pub invoices: bool,
}

impl Scope {
    pub fn changed_after_snapshot(&self, updated_at: Option<DateTime<Utc>>) -> bool {
        updated_at.is_some_and(|at| at > self.snapshot.at)
    }
}

/// Decimal hours as whole minutes, the importer's conversion; unreadable
/// text gives `None`.
pub(crate) fn minutes(hours: &serde_json::Number) -> Option<i64> {
    hours_to_minutes(&crate::importers::harvest::decimal(hours)).ok()
}

/// Decimal hours as whole minutes, negative ones included.
pub(crate) fn signed_minutes(hours: &serde_json::Number) -> Option<i64> {
    let text = crate::importers::harvest::decimal(hours);
    match text.strip_prefix('-') {
        Some(digits) => hours_to_minutes(digits).ok().map(|minutes| -minutes),
        None => hours_to_minutes(&text).ok(),
    }
}

/// Whether the entry has negative hours. The importer nets such a
/// correction into the entry it corrects; one it could not (no single
/// original, billed or priced unlike it, or a net below zero) has no Horae
/// entry, a known difference, never an unexplained one.
pub(crate) fn negative_hours(entry: &ApiTimeEntry) -> bool {
    matches!(
        hours_to_minutes(&crate::importers::harvest::decimal(&entry.hours)),
        Err(horae_core::importers::harvest::convert::ConvertError::Negative(_))
    )
}

/// A decimal amount as hundredths, the importer's conversion.
pub(crate) fn cents(amount: &serde_json::Number) -> Option<i64> {
    let text = crate::importers::harvest::decimal(amount);
    // Report totals go negative with entries of negative hours; the
    // importer's parser takes rates, which never do.
    let (sign, digits) = text
        .strip_prefix('-')
        .map_or((1, text.as_str()), |d| (-1, d));
    horae_core::importers::harvest::convert::money_to_cents(digits)
        .ok()
        .map(|cents| sign * cents)
}

/// Hundredths as plain decimal text: `12345` → `123.45`.
pub(crate) fn money_text(cents: i64) -> String {
    horae_core::money::format_cents_plain(cents)
}

/// What a finished comparison stores besides its findings.
pub(crate) struct RunMeta {
    /// The snapshot the run compared against: under the mirror, the
    /// watermarks when Horae was read.
    pub snapshot_at: DateTime<Utc>,
    pub months: Vec<NaiveDate>,
    pub weeks: Vec<NaiveDate>,
    pub harvest_rounding: String,
    pub horae_rounding: String,
    /// The Harvest account the run read, and the role it read it with.
    pub harvest_account_id: String,
    pub harvest_role: Option<HarvestRole>,
}

/// Runs a parity check for the job and stores it; the run row exists from
/// the start, so a failure is stored too.
pub async fn run(
    pool: &PgPool,
    cfg: &HarvestConfig,
    org_id: Uuid,
    job_id: Uuid,
    payload: Payload,
    http: ApiHttp,
) -> anyhow::Result<Uuid> {
    let began = Utc::now();
    let snapshot = snapshot(&mut *pool.acquire().await?, org_id)
        .await?
        .context("parity needs a completed full Harvest import")?;
    let run_id = store::start(pool, org_id, job_id, snapshot, payload.months).await?;
    match compare(pool, cfg, org_id, run_id, payload, snapshot, http).await {
        Ok((comparison, meta)) => {
            store::finish(pool, org_id, run_id, &comparison, &meta).await?;
            Ok(run_id)
        }
        Err(error) => {
            store::fail(pool, org_id, run_id, &format!("{error:#}")).await?;
            if ApiImportError::is_refused_connection(&error) {
                credentials::mark_refused(pool, org_id, began).await?;
            }
            Err(error)
        }
    }
}

const IMPORTED_DURING: &str = "a Harvest import finished during the parity run; run it again";

/// Sets the flag the blocking reads watch when the run's future is dropped
/// (the job cancelled or its lease lost).
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

async fn compare(
    pool: &PgPool,
    cfg: &HarvestConfig,
    org_id: Uuid,
    run_id: Uuid,
    payload: Payload,
    snapshot: Snapshot,
    http: ApiHttp,
) -> anyhow::Result<(Comparison, RunMeta)> {
    // The authority is checked first and again in the comparing transaction.
    let organization = {
        let read = ops::begin_read(pool, Caller::session(org_id, payload.authority_id)).await?;
        let organization = read
            .actor
            .require_administrator()
            .and_then(|()| read.actor.organization().cloned());
        read.finish(organization).await?
    };
    let today = organization.today();

    // The import's lock is held only to load the connection (a token refresh
    // must not race an import) and while Horae is read, never while Harvest
    // is read and paced, so an import started meanwhile is not refused.
    let (session, connection) = crate::importers::harvest::open_session(pool, org_id, cfg)
        .await
        .map_err(anyhow::Error::from)?;
    crate::importers::harvest::release_session(session).await?;
    let stopped = Arc::new(AtomicBool::new(false));
    let _stop = StopOnDrop(stopped.clone());
    let reader = harvest::Reader::new(
        http,
        connection.access_token.clone(),
        connection.account_id.clone(),
        stopped,
    );
    // The entries are listed again from here once the reports are read. The
    // margin covers clock skew and what Harvest committed while it paged.
    let reading_from = Utc::now() - crate::importers::harvest::mirror::MARGIN;
    let (mut reader, records) = tokio::task::spawn_blocking(move || {
        let mut reader = reader;
        let records = reader.records();
        (reader, records)
    })
    .await?;
    let mut records = records?;

    let earliest = records.entries.iter().map(|entry| entry.spent_date).min();
    let last_compared = store::last_compared(pool, org_id).await?;
    let months = months_to_compare(
        today,
        earliest,
        &last_compared,
        payload.months == ParityMonths::All,
    );
    let week_start = records
        .company
        .week_start_day
        .as_deref()
        .and_then(|day| day.parse::<chrono::Weekday>().ok())
        .unwrap_or(chrono::Weekday::Mon);
    let weeks = weeks_to_compare(today, week_start, PREVIOUS_WEEKS);
    let windows = harvest::windows(earliest.unwrap_or(today), today);
    let mut scope = Scope {
        // Filled once the entries are listed again and Horae is read.
        touched: Touched::default(),
        fixed_fee: records
            .projects
            .iter()
            .filter(|project| project.is_fixed_fee)
            .map(|project| project.id)
            .collect(),
        approvals: records.company.approval_feature,
        invoices: records.company.invoice_feature,
        snapshot,
        today,
        months,
        weeks,
        windows,
    };
    let (months, weeks, windows) = (
        scope.months.clone(),
        scope.weeks.clone(),
        scope.windows.clone(),
    );
    // One uninvoiced report more than windows: the one with fixed fees.
    let total = report_requests(months.len(), weeks.len(), windows.len() + 1);
    let total = i32::try_from(total)?;
    store::progress(pool, org_id, run_id, 0, total).await;
    let (read, mut progress) = tokio::sync::watch::channel(0);
    // Reading the reports of every month takes long, and time is logged in
    // Harvest meanwhile: an entry created after the listing above is in the
    // reports read after it. Listed again, it is in flight and its totals
    // are stale, not different.
    let mut reading = tokio::task::spawn_blocking(move || {
        let reports = reader.reports(&months, &weeks, &windows, &read)?;
        anyhow::Ok((reports, reader.entries_since(reading_from)?))
    });
    let (reports, again) = loop {
        tokio::select! {
            reports = &mut reading => break reports??,
            Ok(()) = progress.changed() => {
                let read = *progress.borrow_and_update();
                store::progress(pool, org_id, run_id, read, total).await;
            }
        }
    };
    store::progress(pool, org_id, run_id, total, total).await;
    records.list_again(again);

    let rounding = infer_rounding(
        &records
            .entries
            .iter()
            .filter(|entry| !entry.is_running)
            .filter_map(|entry| {
                let minutes = u32::try_from(minutes(&entry.hours)?).ok()?;
                let rounded = u32::try_from(minutes_of(entry.rounded_hours.as_ref())?).ok()?;
                Some((minutes, rounded))
            })
            .collect::<Vec<_>>(),
    );

    let (session, _) = crate::importers::harvest::open_session(pool, org_id, cfg)
        .await
        .map_err(anyhow::Error::from)?;
    let result = async {
        // An import that committed while Harvest was read changed what
        // Horae's data stands for: this run's snapshot no longer holds.
        let current = self::snapshot(&mut *pool.acquire().await?, org_id)
            .await?
            .filter(|current| current.import_job_id == snapshot.import_job_id)
            .context(IMPORTED_DURING)?;
        let started = store::started_at(pool, run_id).await?;
        anyhow::ensure!(
            !imported_since(pool, org_id, started).await?,
            IMPORTED_DURING
        );
        // A mirror pass that committed meanwhile moved the watermarks: Horae
        // is read now, under the lock, so records are in flight against them.
        scope.snapshot = current;
        scope.touched = touched(&records, current);
        horae_side(
            pool,
            org_id,
            payload,
            scope,
            &records,
            &reports,
            rounding,
            &organization,
        )
        .await
    }
    .await;
    crate::importers::harvest::release_session(session).await?;
    result
}

fn minutes_of(hours: Option<&serde_json::Number>) -> Option<i64> {
    minutes(hours?)
}

/// A Harvest entry's report groups, by [`DIMENSIONS`]: its project's client
/// (or the entry's own when the project is unknown), project, task, person.
fn entry_groups(entry: &ApiTimeEntry, records: &harvest::Records) -> [String; 4] {
    let client = records
        .projects
        .iter()
        .find(|project| project.id == entry.project.id)
        .map(|project| project.client.id)
        .or(entry.client.as_ref().map(|client| client.id))
        .map_or_else(String::new, |id| id.to_string());
    [
        client,
        entry.project.id.to_string(),
        entry.task.id.to_string(),
        entry.user.id.to_string(),
    ]
}

/// Harvest's side of what changed after the snapshot: every group of an
/// entry in flight, and the client groups of a changed project's entries
/// (moving a project to another client moves only the project, research
/// R-2 P5). Horae's side (where an entry was before) is added by the records
/// layer. A changed person, client or task re-rates nothing on its own: an
/// entry Harvest re-rates moves its own `updated_at` (P3). An entry changed
/// while the run read Harvest touches its groups whatever the snapshot:
/// under the mirror a pass may have applied the change already, and the
/// reports read before it still lack it.
fn touched(records: &harvest::Records, snapshot: Snapshot) -> Touched {
    let after = |at: Option<DateTime<Utc>>| at.is_some_and(|at| at > snapshot.at);
    let projects: BTreeSet<i64> = records
        .projects
        .iter()
        .filter(|project| after(project.updated_at))
        .map(|project| project.id)
        .collect();
    let mut touched = Touched::default();
    for entry in &records.changed_during {
        touched.entry(entry.spent_date, &entry_groups(entry, records));
    }
    for entry in &records.entries {
        let groups = entry_groups(entry, records);
        if entry.is_running || after(entry.updated_at) || after(entry.created_at) {
            touched.entry(entry.spent_date, &groups);
        } else if projects.contains(&entry.project.id) {
            touched.add("client", groups[0].clone(), entry.spent_date);
            if let Some(client) = &entry.client {
                touched.add("client", client.id.to_string(), entry.spent_date);
            }
        }
    }
    touched
}

#[expect(
    clippy::too_many_arguments,
    reason = "the run's inputs, gathered before Horae is read"
)]
async fn horae_side(
    pool: &PgPool,
    org_id: Uuid,
    payload: Payload,
    mut scope: Scope,
    records: &harvest::Records,
    reports: &harvest::Reports,
    rounding: HarvestRounding,
    organization: &ops::OrganizationSettings,
) -> anyhow::Result<(Comparison, RunMeta)> {
    // Never committed: when Harvest rounds differently, Horae's totals are
    // computed under Harvest's rule inside it and then rolled back.
    let ops::WriteTx { mut tx, actor } =
        ops::begin(pool, Caller::session(org_id, payload.authority_id)).await?;
    actor.require_administrator()?;
    let horae_increment = u32::try_from(organization.round_minutes).unwrap_or(0);
    let horae_rounding = describe_horae_rounding(horae_increment, organization.round_dir);
    let provenance = Provenance::load(&mut tx, org_id).await?;
    let mut comparison = Comparison::default();

    if !rounding.matches(horae_increment, organization.round_dir) {
        comparison.add(
            Layer::Totals,
            "rounding_setting",
            Ids::default(),
            Outcome::Different(vec![FieldDiff::new(
                "rounding",
                rounding.describe(),
                &horae_rounding,
            )]),
            Facts::default(),
        );
        if let HarvestRounding::On {
            increment,
            direction,
        } = rounding
        {
            sqlx::query!(
                "UPDATE organizations SET round_minutes = $2, round_dir = $3 WHERE id = $1",
                org_id,
                i16::try_from(increment)?,
                direction as horae_core::types::RoundDir,
            )
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query!(
                "UPDATE organizations SET round_minutes = 0 WHERE id = $1",
                org_id
            )
            .execute(&mut *tx)
            .await?;
        }
    }

    let lines = records::compare(
        &mut tx,
        org_id,
        &mut scope,
        records,
        &provenance,
        &mut comparison,
    )
    .await?;
    let scope = &scope;
    totals::compare(
        &mut tx,
        &actor,
        scope,
        records,
        reports,
        &provenance,
        &lines,
        &mut comparison,
    )
    .await?;
    invoices::compare(
        &mut tx,
        org_id,
        scope,
        records,
        &provenance,
        &mut comparison,
    )
    .await?;
    tx.rollback().await?;
    comparison.name_totals(records);
    comparison.summarize();

    Ok((
        comparison,
        RunMeta {
            snapshot_at: scope.snapshot.at,
            months: scope.months.clone(),
            weeks: scope.weeks.iter().map(|(first, _)| *first).collect(),
            harvest_rounding: rounding.describe(),
            horae_rounding,
            harvest_account_id: records.account.clone(),
            harvest_role: records.role,
        },
    ))
}

/// The parity job's handler, registered beside the import kinds.
pub(crate) struct ParityJob {
    pub state: AppState,
    /// Harvest's data API in place of the organization's; tests give their
    /// loopback server.
    pub api_base: Option<String>,
}

impl horae_jobs::Handler for ParityJob {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn policy(&self) -> RetryPolicy {
        POLICY
    }

    fn run<'a>(
        &'a self,
        ctx: &'a JobContext,
        payload: serde_json::Value,
    ) -> BoxFuture<'a, Result<Completed, JobError>> {
        Box::pin(async move {
            // The worker has already unwrapped the versioned envelope.
            let payload: Payload = serde_json::from_value(payload).map_err(|error| JobError {
                error: anyhow::Error::from(error).context("invalid parity payload"),
                permanent: true,
                error_kind: None,
            })?;
            let org_id = ctx.org_id();
            let cfg = crate::importers::harvest::client_settings::resolve(
                &self.state.db,
                &self.state.harvest,
                org_id,
            )
            .await?
            .context("Harvest is not configured")?;
            let run_id = ctx
                .run(run(
                    &self.state.db,
                    &cfg,
                    org_id,
                    ctx.id(),
                    payload,
                    ApiHttp::at(self.api_base.as_deref().unwrap_or(&cfg.api_base))?,
                ))
                .await
                .map_err(|error| JobError {
                    permanent: true,
                    error_kind: None,
                    error,
                })?;
            Ok(Completed {
                report: store::report(&self.state.db, org_id, run_id).await?,
                processed_count: 0,
            })
        })
    }

    fn cleanup<'a>(&'a self, pool: &'a PgPool) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(store::retain(pool))
    }
}
