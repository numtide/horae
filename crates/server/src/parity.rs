//! The Harvest parity check (spec 027, US5): compares Horae with Harvest in
//! three layers (records, report totals, invoices), classifies every
//! difference and stores the run with its findings
//! (specs/027-harvest-mirror/contracts/parity.md).
//!
//! It needs no mirror. Horae's data is the last import's snapshot, so a
//! record Harvest changed after that import started is in flight, not a
//! difference, and an aggregate it touches is stale. Horae's figures come
//! from the operations users see (`ops::reports::time`, the uninvoiced view)
//! under the authority of the administrator who asked for the run.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Context as _;
use chrono::{DateTime, NaiveDate, Utc};
use horae_core::importers::harvest::convert::hours_to_minutes;
use horae_core::importers::harvest::types::EntityType;
use horae_core::parity::{
    Class, Facts, FieldDiff, HarvestRounding, Layer, Outcome, Rule, classify,
    describe_horae_rounding, infer_rounding, months_to_compare, weeks_to_compare,
};
use horae_harvest::http::ApiHttp;
use horae_jobs::{BoxFuture, Completed, JobContext, JobError, RetryPolicy};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::config::HarvestConfig;
use crate::models::harvest_parity::{ExcludedExpenses, LayerCounts, ParityMonths};
use crate::ops::{self, Caller};
use crate::state::AppState;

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

/// The last committed API import, once a full one has completed; parity
/// has nothing to compare before that.
pub async fn snapshot<'e>(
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
    pub fields: Vec<FieldDiff>,
}

/// Which record or aggregate a result is about.
#[derive(Debug, Clone, Default)]
pub(crate) struct Ids {
    pub harvest_id: Option<i64>,
    pub horae_id: Option<Uuid>,
    pub key: Option<serde_json::Value>,
}

/// Everything a run found, by layer.
#[derive(Debug, Default)]
pub(crate) struct Comparison {
    pub findings: Vec<Finding>,
    pub counts: BTreeMap<Layer, LayerCounts>,
    /// By entity and field: records affected, and whether it changes amounts.
    pub not_imported: BTreeMap<(String, String), (i64, bool)>,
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
        let fields = match outcome {
            Outcome::Different(fields) => fields,
            _ => Vec::new(),
        };
        self.findings.push(Finding {
            layer,
            entity,
            harvest_id: ids.harvest_id,
            horae_id: ids.horae_id,
            aggregate_key: ids.key,
            class,
            rule,
            fields,
        });
    }

    /// A record compared on fields Horae imports (`fields`) and on fields
    /// the importer does not carry (`not_imported`, each with whether it can
    /// change an amount). The second kind is one known finding per field,
    /// summed per field for the run.
    pub fn add_record(
        &mut self,
        entity: &'static str,
        ids: Ids,
        fields: Vec<FieldDiff>,
        not_imported: Vec<(FieldDiff, bool)>,
        facts: Facts,
    ) {
        let all_equal = fields.is_empty() && not_imported.is_empty();
        if !fields.is_empty() || all_equal {
            let outcome = if all_equal {
                Outcome::Equal
            } else {
                Outcome::Different(fields)
            };
            self.add(Layer::Records, entity, ids.clone(), outcome, facts);
        }
        for (field, changes_amount) in not_imported {
            self.add_not_imported(
                Layer::Records,
                entity,
                ids.clone(),
                field,
                changes_amount,
                facts,
            );
        }
    }

    /// A field the importer does not carry: a known finding of its own, and
    /// one more record in the run's per-field summary.
    pub fn add_not_imported(
        &mut self,
        layer: Layer,
        entity: &'static str,
        ids: Ids,
        field: FieldDiff,
        changes_amount: bool,
        facts: Facts,
    ) {
        let summary = self
            .not_imported
            .entry((entity.to_owned(), field.field.clone()))
            .or_default();
        summary.0 += 1;
        summary.1 |= changes_amount;
        self.add(
            layer,
            entity,
            ids,
            Outcome::Different(vec![field]),
            Facts {
                not_imported: true,
                ..facts
            },
        );
    }
}

/// Harvest ids and Horae ids, both ways, from the import's provenance.
#[derive(Debug, Default)]
pub(crate) struct Provenance {
    /// By `EntityType::as_str`, the column's enum label.
    to_horae: HashMap<(String, i64), Uuid>,
    to_harvest: HashMap<Uuid, i64>,
}

impl Provenance {
    async fn load(tx: &mut ops::Tx, org_id: Uuid) -> sqlx::Result<Self> {
        let rows = sqlx::query!(
            r#"SELECT harvest_entity_type::text AS "kind!", harvest_import_id, horae_id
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
            provenance
                .to_harvest
                .insert(row.horae_id, row.harvest_import_id);
        }
        Ok(provenance)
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
    /// Months and weeks (by first day) a record changed after the snapshot
    /// touches: their aggregates are stale.
    pub stale_days: BTreeSet<NaiveDate>,
    /// Harvest projects billed by person, which Horae cannot represent yet.
    pub by_person: BTreeSet<i64>,
    pub approvals: bool,
}

impl Scope {
    pub fn changed_after_snapshot(&self, updated_at: Option<DateTime<Utc>>) -> bool {
        updated_at.is_some_and(|at| at > self.snapshot.at)
    }

    /// Whether a period from `first` to `last` holds a day a record changed
    /// after the snapshot touches.
    pub fn stale(&self, first: NaiveDate, last: NaiveDate) -> bool {
        self.stale_days.range(first..=last).next().is_some()
    }
}

/// Decimal hours as whole minutes, the importer's conversion; unreadable
/// text gives `None`.
pub(crate) fn minutes(hours: &serde_json::Number) -> Option<i64> {
    hours_to_minutes(&crate::importers::harvest::decimal(hours)).ok()
}

/// A decimal amount as hundredths, the importer's conversion.
pub(crate) fn cents(amount: &serde_json::Number) -> Option<i64> {
    horae_core::importers::harvest::convert::money_to_cents(&crate::importers::harvest::decimal(
        amount,
    ))
    .ok()
}

/// Hundredths as plain decimal text: `12345` → `123.45`.
pub(crate) fn money_text(cents: i64) -> String {
    horae_core::money::format_cents_plain(cents)
}

/// What a finished comparison stores besides its findings.
pub(crate) struct RunMeta {
    pub months: Vec<NaiveDate>,
    pub weeks: Vec<NaiveDate>,
    pub harvest_rounding: String,
    pub horae_rounding: String,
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
    let snapshot = snapshot(pool, org_id)
        .await?
        .context("parity needs a completed full Harvest import")?;
    let run_id = store::start(pool, org_id, job_id, snapshot).await?;
    match compare(pool, cfg, org_id, payload, snapshot, http).await {
        Ok((comparison, meta)) => {
            store::finish(pool, org_id, run_id, &comparison, &meta).await?;
            Ok(run_id)
        }
        Err(error) => {
            store::fail(pool, org_id, run_id, &format!("{error:#}")).await?;
            Err(error)
        }
    }
}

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

    let (session, connection) = crate::importers::harvest::open_session(pool, org_id, cfg)
        .await
        .map_err(anyhow::Error::from)?;
    let stopped = Arc::new(AtomicBool::new(false));
    let _stop = StopOnDrop(stopped.clone());
    let result = async {
        let reader = harvest::Reader::new(
            http,
            connection.access_token.clone(),
            connection.account_id.clone(),
            stopped,
        );
        let (mut reader, records) = tokio::task::spawn_blocking(move || {
            let mut reader = reader;
            let records = reader.records();
            (reader, records)
        })
        .await?;
        let records = records?;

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
        let scope = Scope {
            stale_days: stale_days(&records, snapshot),
            by_person: records
                .projects
                .iter()
                .filter(|project| project.bill_by.as_deref() == Some("People"))
                .map(|project| project.id)
                .collect(),
            approvals: records.company.approval_feature,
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
        let reports =
            tokio::task::spawn_blocking(move || reader.reports(&months, &weeks, &windows))
                .await??;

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
        horae_side(
            pool,
            org_id,
            payload,
            &scope,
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

/// Every day a record changed after the snapshot touches: an entry's own
/// day (an entry created after it too), and every day with an entry of a
/// project, client, task or person changed after it (moving a project to
/// another client moves only the project).
fn stale_days(records: &harvest::Records, snapshot: Snapshot) -> BTreeSet<NaiveDate> {
    let after = |at: Option<DateTime<Utc>>| at.is_some_and(|at| at > snapshot.at);
    let projects: BTreeSet<i64> = records
        .projects
        .iter()
        .filter(|project| after(project.updated_at))
        .map(|project| project.id)
        .collect();
    let clients: BTreeSet<i64> = records
        .clients
        .iter()
        .filter(|client| after(client.updated_at))
        .map(|client| client.id)
        .collect();
    let tasks: BTreeSet<i64> = records
        .tasks
        .iter()
        .filter(|task| after(task.updated_at))
        .map(|task| task.id)
        .collect();
    let users: BTreeSet<i64> = records
        .users
        .iter()
        .filter(|user| after(user.updated_at))
        .map(|user| user.id)
        .collect();
    records
        .entries
        .iter()
        .filter(|entry| {
            entry.is_running
                || after(entry.updated_at)
                || after(entry.created_at)
                || projects.contains(&entry.project.id)
                || tasks.contains(&entry.task.id)
                || users.contains(&entry.user.id)
                || entry
                    .client
                    .as_ref()
                    .is_some_and(|client| clients.contains(&client.id))
        })
        .map(|entry| entry.spent_date)
        .collect()
}

#[expect(
    clippy::too_many_arguments,
    reason = "the run's inputs, gathered before Horae is read"
)]
async fn horae_side(
    pool: &PgPool,
    org_id: Uuid,
    payload: Payload,
    scope: &Scope,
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

    let deleted = records::compare(
        &mut tx,
        org_id,
        scope,
        records,
        &provenance,
        &mut comparison,
    )
    .await?;
    let scope = &Scope {
        stale_days: scope.stale_days.union(&deleted).copied().collect(),
        by_person: scope.by_person.clone(),
        months: scope.months.clone(),
        weeks: scope.weeks.clone(),
        windows: scope.windows.clone(),
        ..*scope
    };
    totals::compare(
        &mut tx,
        &actor,
        scope,
        records,
        reports,
        &provenance,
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

    Ok((
        comparison,
        RunMeta {
            months: scope.months.clone(),
            weeks: scope.weeks.iter().map(|(first, _)| *first).collect(),
            harvest_rounding: rounding.describe(),
            horae_rounding,
        },
    ))
}

/// The parity job's handler, registered beside the import kinds.
pub(crate) struct ParityJob {
    pub state: AppState,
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
            let payload: Payload = horae_jobs::decode_payload(payload)?;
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
                    ApiHttp::new()?,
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
