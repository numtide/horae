//! Parity runs and findings in PostgreSQL: a run row from the start, its
//! findings fingerprinted and confirmed against the previous completed run
//! (FR-032), and retention (FR-033: runs a year, findings 90 days).

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use horae_core::parity::{Class, FindingKey, Layer, fingerprint};
use sqlx::PgPool;
use uuid::Uuid;

use super::{Comparison, Finding, RunMeta, Snapshot, operations};
use crate::models::harvest_parity::{
    LayerCounts, NotImportedField, ParityFinding, ParityRunSummary,
};

pub(super) async fn start(
    pool: &PgPool,
    org_id: Uuid,
    job_id: Uuid,
    snapshot: Snapshot,
) -> sqlx::Result<Uuid> {
    let id = Uuid::now_v7();
    sqlx::query!(
        r#"INSERT INTO harvest_parity_runs (id, org_id, job_id, snapshot_at, import_job_id, watermarks)
           VALUES ($1, $2, $3, $4, $5,
                   COALESCE((SELECT synced_watermark FROM harvest_credentials WHERE org_id = $2), '{}'))"#,
        id,
        org_id,
        job_id,
        snapshot.at as chrono::DateTime<chrono::Utc>,
        snapshot.import_job_id,
    )
    .execute(pool)
    .await?;
    Ok(id)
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
pub(super) async fn last_compared(
    pool: &PgPool,
    org_id: Uuid,
) -> sqlx::Result<BTreeMap<NaiveDate, NaiveDate>> {
    let rows = sqlx::query!(
        r#"SELECT m.month AS "month!: NaiveDate", max(r.started_at)::date AS "at!: NaiveDate"
             FROM harvest_parity_runs r, unnest(r.months) AS m(month)
            WHERE r.org_id = $1 AND r.status IN ('succeeded', 'partial')
            GROUP BY m.month"#,
        org_id,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|row| (row.month, row.at)).collect())
}

pub(super) async fn finish(
    pool: &PgPool,
    org_id: Uuid,
    run_id: Uuid,
    comparison: &Comparison,
    meta: &RunMeta,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    // The previous completed run's fingerprints, and where each was first seen.
    let previous: HashMap<Vec<u8>, Uuid> = sqlx::query!(
        r#"SELECT f.fingerprint, f.first_seen_run_id
             FROM harvest_parity_findings f
            WHERE f.run_id = (SELECT id FROM harvest_parity_runs
                               WHERE org_id = $1 AND id <> $2 AND status IN ('succeeded', 'partial')
                               ORDER BY started_at DESC, id DESC LIMIT 1)"#,
        org_id,
        run_id,
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| (row.fingerprint, row.first_seen_run_id))
    .collect();

    // Each finding with its fingerprint, whether it is confirmed, and the
    // run it was first seen in.
    let mut stored: Vec<(&Finding, Vec<u8>, bool, Uuid)> = Vec::new();
    for finding in &comparison.findings {
        let key_text = finding.aggregate_key.as_ref().map(|key| key.to_string());
        let print = fingerprint(&FindingKey {
            layer: finding.layer,
            entity: finding.entity,
            harvest_id: finding.harvest_id,
            horae_id: finding.horae_id,
            aggregate_key: key_text.as_deref(),
            class: finding.class,
            fields: &finding.fields,
        })
        .to_vec();
        let seen = previous.get(&print).copied();
        stored.push((finding, print, seen.is_some(), seen.unwrap_or(run_id)));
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
    let mut fingerprints = Vec::new();
    let mut confirmed = Vec::new();
    let mut first_seen = Vec::new();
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
        fingerprints.push(print);
        confirmed.push(is_confirmed);
        first_seen.push(seen_in);
    }
    // In chunks, so one statement's parameters stay bounded.
    const CHUNK: usize = 5_000;
    for start in (0..ids.len()).step_by(CHUNK) {
        let end = (start + CHUNK).min(ids.len());
        sqlx::query!(
            r#"INSERT INTO harvest_parity_findings
                    (id, org_id, run_id, layer, entity, harvest_id, horae_id, aggregate_key,
                     class, rule, fields, fingerprint, confirmed, first_seen_run_id)
               SELECT f.id, $1, $2, f.layer, f.entity, f.harvest_id, f.horae_id, f.aggregate_key,
                      f.class, f.rule, f.fields, f.fingerprint, f.confirmed, f.first_seen
                 FROM unnest($3::uuid[], $4::text[], $5::text[], $6::bigint[], $7::uuid[],
                             $8::jsonb[], $9::text[], $10::text[], $11::jsonb[], $12::bytea[],
                             $13::bool[], $14::uuid[])
                   AS f(id, layer, entity, harvest_id, horae_id, aggregate_key, class, rule,
                        fields, fingerprint, confirmed, first_seen)"#,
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
            |((entity, field), (records, changes_amount))| NotImportedField {
                entity: entity.clone(),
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
                  expenses_excluded = $9, unexplained = $10, pending = $11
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

/// Findings 90 days after their run, runs after a year.
pub(super) async fn retain(pool: &PgPool) -> anyhow::Result<()> {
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

/// Runs, newest first: one by id, or a page before `before`.
pub async fn runs<'e>(
    exec: impl sqlx::PgExecutor<'e>,
    org_id: Uuid,
    id: Option<Uuid>,
    before: Option<Uuid>,
    limit: i64,
) -> anyhow::Result<Vec<ParityRunSummary>> {
    let rows = sqlx::query!(
        r#"SELECT id, job_id, started_at AS "started_at: chrono::DateTime<chrono::Utc>",
                  finished_at AS "finished_at: chrono::DateTime<chrono::Utc>", status,
                  snapshot_at AS "snapshot_at: chrono::DateTime<chrono::Utc>",
                  months AS "months: Vec<NaiveDate>", weeks AS "weeks: Vec<NaiveDate>",
                  harvest_rounding, horae_rounding, counts, not_imported, expenses_excluded,
                  pending, unexplained, error
             FROM harvest_parity_runs
            WHERE org_id = $1 AND ($2::uuid IS NULL OR id = $2)
              AND ($3::uuid IS NULL OR (started_at, id) < (
                  SELECT started_at, id FROM harvest_parity_runs WHERE id = $3 AND org_id = $1))
            ORDER BY started_at DESC, id DESC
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
                  confirmed, first_seen_run_id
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
                confirmed: row.confirmed,
                first_seen_run_id: row.first_seen_run_id,
            })
        })
        .collect()
}
