//! Parity runs and findings in PostgreSQL: a run row from the start, its
//! findings fingerprinted and confirmed against the latest earlier run that
//! compared the same scope (FR-032), and retention (FR-033: runs a year,
//! findings 90 days).

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use horae_core::importers::harvest::types::HarvestRole;
use horae_core::parity::{Class, FindingKey, Layer, Rule, fingerprint};
use sqlx::PgPool;
use uuid::Uuid;

use super::{Comparison, Finding, RunMeta, Snapshot, operations};
use crate::models::harvest_parity::{
    LayerCounts, NotImportedField, ParityFinding, ParityMonths, ParityRunSummary,
};

/// A run's `months_mode` column.
fn months_mode(months: ParityMonths) -> &'static str {
    match months {
        ParityMonths::Nightly => "nightly",
        ParityMonths::All => "all",
    }
}

/// Ends runs whose job is no longer active (cancelled, its lease lost, the
/// process restarted): the run's own code never got to store an outcome.
pub(super) async fn close_abandoned(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query!(
        r#"UPDATE harvest_parity_runs r
              SET status = 'failed', finished_at = now(),
                  error = COALESCE((SELECT j.last_error FROM horae_jobs j WHERE j.id = r.job_id),
                                   'the parity job ended before the run finished')
            WHERE r.status = 'running'
              AND NOT EXISTS (SELECT 1 FROM horae_jobs j
                               WHERE j.id = r.job_id AND j.status IN ('queued', 'running'))"#
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn start(
    pool: &PgPool,
    org_id: Uuid,
    job_id: Uuid,
    snapshot: Snapshot,
    months: ParityMonths,
) -> sqlx::Result<Uuid> {
    close_abandoned(pool).await?;
    let id = Uuid::now_v7();
    sqlx::query!(
        r#"INSERT INTO harvest_parity_runs
                (id, org_id, job_id, snapshot_at, import_job_id, months_mode, watermarks)
           VALUES ($1, $2, $3, $4, $5, $6,
                   COALESCE((SELECT synced_watermark FROM harvest_credentials WHERE org_id = $2), '{}'))"#,
        id,
        org_id,
        job_id,
        snapshot.at as chrono::DateTime<chrono::Utc>,
        snapshot.import_job_id,
        months_mode(months),
    )
    .execute(pool)
    .await?;
    Ok(id)
}

pub(super) async fn started_at(
    pool: &PgPool,
    run_id: Uuid,
) -> sqlx::Result<chrono::DateTime<chrono::Utc>> {
    sqlx::query_scalar!(
        r#"SELECT started_at AS "at: chrono::DateTime<chrono::Utc>"
             FROM harvest_parity_runs WHERE id = $1"#,
        run_id,
    )
    .fetch_one(pool)
    .await
}

/// How many of Harvest's reports a running check has read. Only shown, so a
/// write that fails does not stop the check.
pub(super) async fn progress(pool: &PgPool, org_id: Uuid, run_id: Uuid, read: i32, total: i32) {
    let written = sqlx::query!(
        r#"UPDATE harvest_parity_runs SET reports_read = $3, reports_total = $4
            WHERE id = $1 AND org_id = $2 AND status = 'running'"#,
        run_id,
        org_id,
        read,
        total,
    )
    .execute(pool)
    .await;
    if let Err(error) = written {
        tracing::warn!(%error, %run_id, "could not record a parity check's progress");
    }
}

pub(super) async fn fail(
    pool: &PgPool,
    org_id: Uuid,
    run_id: Uuid,
    error: &str,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"UPDATE harvest_parity_runs SET status = 'failed', finished_at = now(), error = $3
            WHERE id = $1 AND org_id = $2"#,
        run_id,
        org_id,
        error.chars().take(4096).collect::<String>(),
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// When each month was last compared by a finished run, for the rotation.
/// Timestamps, so an on-demand run after the nightly one does not tie.
pub(super) async fn last_compared(
    pool: &PgPool,
    org_id: Uuid,
) -> sqlx::Result<BTreeMap<NaiveDate, DateTime<Utc>>> {
    let rows = sqlx::query!(
        r#"SELECT m.month AS "month!: NaiveDate", max(r.started_at) AS "at!: DateTime<Utc>"
             FROM harvest_parity_runs r, unnest(r.months) AS m(month)
            WHERE r.org_id = $1 AND r.status IN ('succeeded', 'partial')
            GROUP BY m.month"#,
        org_id,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|row| (row.month, row.at)).collect())
}

/// What a finding was compared over: a month or a week of the totals
/// layer, which rotate, or the whole of what every run compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Covered {
    Month(NaiveDate),
    Week(NaiveDate),
    Always,
}

fn covered(finding: &Finding) -> Covered {
    let date = |name: &str, suffix: &str| {
        finding
            .aggregate_key
            .as_ref()?
            .get(name)?
            .as_str()
            .and_then(|text| NaiveDate::parse_from_str(&format!("{text}{suffix}"), "%Y-%m-%d").ok())
    };
    if finding.layer != Layer::Totals {
        return Covered::Always;
    }
    if let Some(month) = date("month", "-01") {
        Covered::Month(month)
    } else if let Some(week) = date("week", "") {
        Covered::Week(week)
    } else {
        Covered::Always
    }
}

/// An earlier completed run and the months and weeks it compared.
struct Earlier {
    id: Uuid,
    months: Vec<NaiveDate>,
    weeks: Vec<NaiveDate>,
}

impl Earlier {
    fn covers(&self, scope: Covered) -> bool {
        match scope {
            Covered::Month(month) => self.months.contains(&month),
            Covered::Week(week) => self.weeks.contains(&week),
            Covered::Always => true,
        }
    }
}

/// For each scope this run's findings have, the latest earlier completed
/// run that compared it: a finding is confirmed when that run had it too,
/// even when older months are compared only every few nights.
async fn previous(
    tx: &mut sqlx::PgConnection,
    org_id: Uuid,
    run_id: Uuid,
    findings: &[Finding],
) -> sqlx::Result<(HashMap<Covered, Uuid>, HashMap<(Uuid, Vec<u8>), Sighting>)> {
    let earlier: Vec<Earlier> = sqlx::query!(
        r#"SELECT id, months AS "months: Vec<NaiveDate>", weeks AS "weeks: Vec<NaiveDate>"
             FROM harvest_parity_runs
            WHERE org_id = $1 AND id <> $2 AND status IN ('succeeded', 'partial')
            ORDER BY started_at DESC, id DESC"#,
        org_id,
        run_id,
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| Earlier {
        id: row.id,
        months: row.months,
        weeks: row.weeks,
    })
    .collect();
    let scopes: HashSet<Covered> = findings.iter().map(covered).collect();
    let runs: HashMap<Covered, Uuid> = scopes
        .into_iter()
        .filter_map(|scope| {
            let run = earlier.iter().find(|run| run.covers(scope))?;
            Some((scope, run.id))
        })
        .collect();
    let ids: Vec<Uuid> = runs
        .values()
        .copied()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let seen = sqlx::query!(
        r#"SELECT run_id, fingerprint, first_seen_run_id, rule,
                  jsonb_path_query_array(fields, '$[*].field') AS "fields!: sqlx::types::Json<Vec<String>>"
             FROM harvest_parity_findings WHERE org_id = $1 AND run_id = ANY($2)"#,
        org_id,
        &ids,
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| {
        let compared = !row
            .rule
            .and_then(|rule| serde_json::from_value::<Rule>(serde_json::Value::String(rule)).ok())
            .is_some_and(Rule::not_compared);
        // A not-compared row only carries a sighting from before it.
        let first_seen =
            (compared || row.first_seen_run_id != row.run_id).then_some(row.first_seen_run_id);
        let sighting = Sighting {
            first_seen,
            fields: compared.then_some(row.fields.0),
        };
        ((row.run_id, row.fingerprint), sighting)
    })
    .collect();
    Ok((runs, seen))
}

/// A finding's row in an earlier run: the run that first saw it compared,
/// or `None` when that row is a not-compared one with no sighting behind it.
struct Sighting {
    first_seen: Option<Uuid>,
    /// The fields that differed; `None` for a not-compared row.
    fields: Option<Vec<String>>,
}

impl Sighting {
    /// Whether it saw the difference the finding is named after: an entry
    /// whose notes differed and whose hours now do too is a new difference.
    /// A row that was not compared keeps the history behind it.
    fn same_cause(&self, finding: &Finding) -> bool {
        finding.cause.is_empty()
            || finding.class != Class::Different
            || self
                .fields
                .as_ref()
                .is_none_or(|fields| fields.contains(&finding.cause))
    }
}

pub(super) async fn finish(
    pool: &PgPool,
    org_id: Uuid,
    run_id: Uuid,
    comparison: &Comparison,
    meta: &RunMeta,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    let (runs, earlier) = previous(&mut tx, org_id, run_id, &comparison.findings).await?;

    // Each finding with its fingerprint, whether it is confirmed, and the
    // run it was first seen in.
    let mut stored: Vec<(&Finding, Vec<u8>, bool, Uuid)> = Vec::new();
    for finding in &comparison.findings {
        let key_text = finding.aggregate_key.as_ref().map(|key| key.to_string());
        // A night that did not compare the finding keeps its history: it is
        // fingerprinted as it would have been and carries the earlier
        // sighting, but is not one itself.
        let not_compared = finding.rule.is_some_and(Rule::not_compared);
        let print = fingerprint(&FindingKey {
            layer: finding.layer,
            entity: finding.entity,
            harvest_id: finding.harvest_id,
            horae_id: finding.horae_id,
            aggregate_key: key_text.as_deref(),
            class: if not_compared {
                finding.compared
            } else {
                finding.class
            },
        })
        .to_vec();
        let seen = runs
            .get(&covered(finding))
            .and_then(|run| earlier.get(&(*run, print.clone())))
            .filter(|sighting| sighting.same_cause(finding))
            .and_then(|sighting| sighting.first_seen);
        stored.push((
            finding,
            print,
            seen.is_some() && !not_compared,
            seen.unwrap_or(run_id),
        ));
    }
    // A replay is one deterministic observation, not data in flux: its
    // pattern is confirmed the first time it appears (contracts/parity.md).
    let operations = operations::claim(&mut tx, org_id, run_id).await?;
    for pattern in &operations.findings {
        stored.push((
            &pattern.finding,
            pattern.pattern.clone(),
            pattern.finding.class != Class::Known,
            pattern.first_seen_run_id,
        ));
    }

    let mut ids = Vec::new();
    let mut layers = Vec::new();
    let mut entities = Vec::new();
    let mut harvest_ids = Vec::new();
    let mut horae_ids = Vec::new();
    let mut keys = Vec::new();
    let mut classes = Vec::new();
    let mut rules = Vec::new();
    let mut fields = Vec::new();
    let mut bounds = Vec::new();
    let mut fingerprints = Vec::new();
    let mut confirmed = Vec::new();
    let mut first_seen = Vec::new();
    let mut causes = Vec::new();
    let mut minutes_off = Vec::new();
    let mut cents_off = Vec::new();
    let mut currencies = Vec::new();
    let mut subjects = Vec::new();
    let (mut pending, mut unexplained) = (0, 0);
    for (finding, print, is_confirmed, seen_in) in stored {
        if finding.class != Class::Known {
            if is_confirmed {
                unexplained += 1;
            } else {
                pending += 1;
            }
        }
        ids.push(Uuid::now_v7());
        layers.push(finding.layer.as_str().to_owned());
        entities.push(finding.entity.to_owned());
        harvest_ids.push(finding.harvest_id);
        horae_ids.push(finding.horae_id);
        keys.push(finding.aggregate_key.clone());
        classes.push(finding.class.as_str().to_owned());
        rules.push(finding.rule.map(|rule| rule.as_str().to_owned()));
        fields.push(serde_json::to_value(&finding.fields)?);
        bounds.push(finding.bound.clone());
        fingerprints.push(print);
        confirmed.push(is_confirmed);
        first_seen.push(seen_in);
        causes.push(finding.cause.clone());
        minutes_off.push(finding.impact.minutes);
        cents_off.push(finding.impact.cents);
        currencies.push(finding.impact.currency.clone());
        let subject = finding.subject.as_ref().map(serde_json::to_value);
        subjects.push(subject.transpose()?);
    }
    // In chunks, so one statement's parameters stay bounded.
    const CHUNK: usize = 5_000;
    for start in (0..ids.len()).step_by(CHUNK) {
        let end = (start + CHUNK).min(ids.len());
        sqlx::query!(
            r#"INSERT INTO harvest_parity_findings
                    (id, org_id, run_id, layer, entity, harvest_id, horae_id, aggregate_key,
                     class, rule, fields, fingerprint, confirmed, first_seen_run_id, bound,
                     cause, minutes_off, cents_off, currency, subject)
               SELECT f.id, $1, $2, f.layer, f.entity, f.harvest_id, f.horae_id, f.aggregate_key,
                      f.class, f.rule, f.fields, f.fingerprint, f.confirmed, f.first_seen, f.bound,
                      f.cause, f.minutes_off, f.cents_off, f.currency, f.subject
                 FROM unnest($3::uuid[], $4::text[], $5::text[], $6::bigint[], $7::uuid[],
                             $8::jsonb[], $9::text[], $10::text[], $11::jsonb[], $12::bytea[],
                             $13::bool[], $14::uuid[], $15::jsonb[], $16::text[], $17::bigint[],
                             $18::bigint[], $19::text[], $20::jsonb[])
                   AS f(id, layer, entity, harvest_id, horae_id, aggregate_key, class, rule,
                        fields, fingerprint, confirmed, first_seen, bound, cause, minutes_off,
                        cents_off, currency, subject)"#,
            org_id,
            run_id,
            &ids[start..end],
            &layers[start..end],
            &entities[start..end],
            &harvest_ids[start..end] as &[Option<i64>],
            &horae_ids[start..end] as &[Option<Uuid>],
            &keys[start..end] as &[Option<serde_json::Value>],
            &classes[start..end],
            &rules[start..end] as &[Option<String>],
            &fields[start..end],
            &fingerprints[start..end],
            &confirmed[start..end],
            &first_seen[start..end],
            &bounds[start..end] as &[Option<serde_json::Value>],
            &causes[start..end],
            &minutes_off[start..end],
            &cents_off[start..end],
            &currencies[start..end],
            &subjects[start..end] as &[Option<serde_json::Value>],
        )
        .execute(&mut *tx)
        .await?;
    }

    let mut counts: BTreeMap<&str, &LayerCounts> = comparison
        .counts
        .iter()
        .map(|(layer, counts)| (layer.as_str(), counts))
        .collect();
    if let Some(replays) = &operations.counts {
        counts.insert(Layer::Operations.as_str(), replays);
    }
    let not_imported: Vec<NotImportedField> = comparison
        .not_imported
        .iter()
        .map(
            |((_, entity, field), (records, changes_amount))| NotImportedField {
                entity: (*entity).to_owned(),
                field: field.clone(),
                records: *records,
                changes_amount: *changes_amount,
            },
        )
        .collect();
    sqlx::query!(
        r#"UPDATE harvest_parity_runs
              SET status = 'succeeded', finished_at = now(), months = $3, weeks = $4,
                  harvest_rounding = $5, horae_rounding = $6, counts = $7, not_imported = $8,
                  expenses_excluded = $9, unexplained = $10, pending = $11, snapshot_at = $12,
                  harvest_account_id = $13, harvest_role = $14,
                  watermarks = COALESCE((SELECT synced_watermark FROM harvest_credentials
                                          WHERE org_id = $2), '{}')
            WHERE id = $1 AND org_id = $2"#,
        run_id,
        org_id,
        &meta.months as &[NaiveDate],
        &meta.weeks as &[NaiveDate],
        meta.harvest_rounding,
        meta.horae_rounding,
        serde_json::to_value(counts)?,
        serde_json::to_value(not_imported)?,
        serde_json::to_value(&comparison.expenses)?,
        unexplained,
        pending,
        meta.snapshot_at as DateTime<Utc>,
        meta.harvest_account_id,
        meta.harvest_role.map(HarvestRole::as_str),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// What a parity job stores as its report: the run's summary.
pub(super) async fn report(
    pool: &PgPool,
    org_id: Uuid,
    run_id: Uuid,
) -> anyhow::Result<serde_json::Value> {
    let summary = runs(pool, org_id, Some(run_id), None, 1)
        .await?
        .into_iter()
        .next();
    Ok(serde_json::to_value(summary)?)
}

/// Abandoned runs end, findings go 90 days after their run, runs after a
/// year.
pub(super) async fn retain(pool: &PgPool) -> anyhow::Result<()> {
    close_abandoned(pool).await?;
    sqlx::query!(
        r#"DELETE FROM harvest_parity_findings f USING harvest_parity_runs r
            WHERE f.run_id = r.id AND r.started_at < now() - interval '90 days'"#
    )
    .execute(pool)
    .await?;
    // Claimed replays go with their run's findings, which the CSV lists them
    // under; unclaimed ones after 90 days, for a mirror whose parity never runs.
    sqlx::query!(
        r#"DELETE FROM harvest_operation_replays o
            WHERE CASE WHEN o.run_id IS NULL THEN o.replayed_at < now() - interval '90 days'
                       ELSE EXISTS (SELECT 1 FROM harvest_parity_runs r
                                     WHERE r.id = o.run_id
                                       AND r.started_at < now() - interval '90 days') END"#
    )
    .execute(pool)
    .await?;
    sqlx::query!("DELETE FROM harvest_parity_runs WHERE started_at < now() - interval '1 year'")
        .execute(pool)
        .await?;
    Ok(())
}

/// Runs, newest first: one by id, or a page before `before`. A run still
/// marked running whose job is no longer active reads as failed, so the
/// panel does not wait on it before the cleanup closes it.
pub async fn runs<'e>(
    exec: impl sqlx::PgExecutor<'e>,
    org_id: Uuid,
    id: Option<Uuid>,
    before: Option<Uuid>,
    limit: i64,
) -> anyhow::Result<Vec<ParityRunSummary>> {
    let rows = sqlx::query!(
        r#"SELECT r.id, r.job_id, r.started_at AS "started_at: chrono::DateTime<chrono::Utc>",
                  r.finished_at AS "finished_at: chrono::DateTime<chrono::Utc>",
                  CASE WHEN abandoned THEN 'failed' ELSE r.status END AS "status!",
                  r.snapshot_at AS "snapshot_at: chrono::DateTime<chrono::Utc>",
                  r.months AS "months: Vec<NaiveDate>", r.weeks AS "weeks: Vec<NaiveDate>",
                  r.harvest_rounding, r.horae_rounding, r.counts, r.not_imported,
                  r.expenses_excluded, r.pending, r.unexplained,
                  r.months_mode = 'all' AS "all_months!", r.reports_read, r.reports_total,
                  CASE WHEN abandoned
                    THEN COALESCE(job.last_error, 'the parity job ended before the run finished')
                    ELSE r.error END AS error
             FROM harvest_parity_runs r
             LEFT JOIN horae_jobs job ON job.id = r.job_id
             CROSS JOIN LATERAL (SELECT r.status = 'running'
                  AND (job.id IS NULL OR job.status NOT IN ('queued', 'running')) AS abandoned) a
            WHERE r.org_id = $1 AND ($2::uuid IS NULL OR r.id = $2)
              AND ($3::uuid IS NULL OR (r.started_at, r.id) < (
                  SELECT started_at, id FROM harvest_parity_runs WHERE id = $3 AND org_id = $1))
            ORDER BY r.started_at DESC, r.id DESC
            LIMIT $4"#,
        org_id,
        id,
        before,
        limit.clamp(1, 100),
    )
    .fetch_all(exec)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(ParityRunSummary {
                id: row.id,
                job_id: row.job_id,
                started_at: row.started_at,
                finished_at: row.finished_at,
                status: row.status,
                snapshot_at: row.snapshot_at,
                months: row.months,
                weeks: row.weeks,
                harvest_rounding: row.harvest_rounding,
                horae_rounding: row.horae_rounding,
                counts: serde_json::from_value(row.counts)?,
                not_imported: serde_json::from_value(row.not_imported)?,
                expenses_excluded: serde_json::from_value(row.expenses_excluded)?,
                pending: row.pending,
                unexplained: row.unexplained,
                error: row.error,
                months_mode: if row.all_months {
                    ParityMonths::All
                } else {
                    ParityMonths::Nightly
                },
                reports_read: row.reports_read,
                reports_total: row.reports_total,
            })
        })
        .collect()
}

/// [`findings`] as the CSV lists them: an operations finding becomes one
/// row per replay of its pattern in the run, with that replay's ids and
/// fields, and the pattern's key without its sample.
pub async fn findings_per_record(
    conn: &mut sqlx::PgConnection,
    org_id: Uuid,
    run_id: Uuid,
) -> anyhow::Result<Vec<ParityFinding>> {
    let mut findings = findings(&mut *conn, org_id, run_id).await?;
    findings.retain(|finding| finding.layer != Layer::Operations.as_str());
    let rows = sqlx::query!(
        r#"SELECT r.id, f.layer, f.entity, r.harvest_id, r.horae_id,
                  f.aggregate_key - 'sample' AS aggregate_key, f.class, f.rule, r.fields,
                  f.confirmed, f.first_seen_run_id
             FROM harvest_operation_replays r
             JOIN harvest_parity_findings f
               ON f.run_id = r.run_id AND f.org_id = r.org_id AND f.layer = 'operations'
              AND f.fingerprint = r.pattern
            WHERE r.org_id = $1 AND r.run_id = $2
            ORDER BY r.replayed_at, r.id"#,
        org_id,
        run_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        findings.push(ParityFinding {
            id: row.id,
            layer: row.layer,
            entity: row.entity,
            harvest_id: Some(row.harvest_id),
            horae_id: row.horae_id,
            aggregate_key: row.aggregate_key,
            class: row.class,
            rule: row.rule,
            fields: serde_json::from_value(row.fields)?,
            bound: None,
            confirmed: row.confirmed,
            first_seen_run_id: row.first_seen_run_id,
        });
    }
    // Skipped replays raise no finding; the CSV still names each one and why.
    let skipped = sqlx::query!(
        r#"SELECT id, harvest_id, horae_id,
                  jsonb_build_object('action', action, 'outcome', outcome, 'code', code) AS "aggregate_key!"
             FROM harvest_operation_replays
            WHERE org_id = $1 AND run_id = $2 AND outcome = 'skipped'
            ORDER BY replayed_at, id"#,
        org_id,
        run_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in skipped {
        findings.push(ParityFinding {
            id: row.id,
            layer: Layer::Operations.as_str().to_owned(),
            entity: "time_entry".to_owned(),
            harvest_id: Some(row.harvest_id),
            horae_id: row.horae_id,
            aggregate_key: Some(row.aggregate_key),
            class: "skipped".to_owned(),
            rule: None,
            fields: Vec::new(),
            bound: None,
            confirmed: false,
            first_seen_run_id: run_id,
        });
    }
    Ok(findings)
}

/// Every finding of a run, in a stable order for the CSV.
pub async fn findings<'e>(
    exec: impl sqlx::PgExecutor<'e>,
    org_id: Uuid,
    run_id: Uuid,
) -> anyhow::Result<Vec<ParityFinding>> {
    let rows = sqlx::query!(
        r#"SELECT id, layer, entity, harvest_id, horae_id, aggregate_key, class, rule, fields,
                  bound, confirmed, first_seen_run_id
             FROM harvest_parity_findings
            WHERE org_id = $1 AND run_id = $2
            ORDER BY layer, entity, id"#,
        org_id,
        run_id,
    )
    .fetch_all(exec)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(ParityFinding {
                id: row.id,
                layer: row.layer,
                entity: row.entity,
                harvest_id: row.harvest_id,
                horae_id: row.horae_id,
                aggregate_key: row.aggregate_key,
                class: row.class,
                rule: row.rule,
                fields: serde_json::from_value(row.fields)?,
                bound: row.bound,
                confirmed: row.confirmed,
                first_seen_run_id: row.first_seen_run_id,
            })
        })
        .collect()
}
