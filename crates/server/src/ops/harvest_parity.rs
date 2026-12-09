//! The Harvest parity check for administrators: start a run, turn the
//! nightly schedule on or off, and read runs and findings
//! (specs/027-harvest-mirror/contracts/parity.md). No permission grant
//! covers them; each refuses anyone but an active administrator.

use chrono::{NaiveTime, Utc};
use horae_jobs::{Cadence, Enqueue, Schedule, ZoneSource};
use uuid::Uuid;

use super::{Actor, Done, OpError, Tx};
use crate::models::harvest_mirror::MirrorNeed;
use crate::models::harvest_parity::{
    ParityCause, ParityDifferences, ParityFinding, ParityMonths, ParityOverview, ParityRecords,
    ParityRunSummary, ParitySchedule,
};
use crate::parity::{self, Payload};

const NOT_READY: &str =
    "Parity needs a Harvest connection and a completed full import; run a full import first";
const RUN_NOT_FOUND: &str = "Parity run not found";

fn storage(error: impl Into<anyhow::Error>) -> OpError {
    let error = error.into();
    match error.downcast::<sqlx::Error>() {
        Ok(error) => OpError::from(error),
        Err(error) => {
            tracing::error!(%error, "parity read failed");
            OpError::Internal("Could not complete the request. Please retry.".into())
        }
    }
}

/// Whether a run can start: a stored connection and a completed full import.
async fn ready(tx: &mut Tx, org_id: Uuid) -> Result<bool, OpError> {
    let connected = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM harvest_credentials WHERE org_id = $1) AS "connected!""#,
        org_id
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok(connected && parity::snapshot(tx, org_id).await?.is_some())
}

async fn schedule(tx: &mut Tx, org_id: Uuid) -> Result<Option<ParitySchedule>, OpError> {
    let row = sqlx::query!(
        r#"SELECT enabled, local_time AS "local_time: NaiveTime",
                  next_due_at AS "next_due_at: chrono::DateTime<Utc>"
             FROM horae_job_schedules WHERE org_id = $1 AND name = $2"#,
        org_id,
        parity::SCHEDULE,
    )
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|row| ParitySchedule {
        enabled: row.enabled,
        local_time: row
            .local_time
            .map(|time| time.format("%H:%M").to_string())
            .unwrap_or_default(),
        next_due_at: row.next_due_at,
    }))
}

/// The parity panel: the schedule, the latest runs and the days since a run
/// last had unexplained findings.
pub async fn overview(tx: &mut Tx, actor: &Actor) -> Result<ParityOverview, OpError> {
    actor.require_administrator()?;
    let org_id = actor.org_id();
    let last_unexplained = sqlx::query_scalar!(
        r#"SELECT max(finished_at) AS "at: chrono::DateTime<Utc>" FROM harvest_parity_runs
            WHERE org_id = $1 AND status IN ('succeeded', 'partial') AND unexplained > 0"#,
        org_id
    )
    .fetch_one(&mut **tx)
    .await?;
    let checking = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM horae_jobs
                          WHERE org_id = $1 AND kind = $2 AND status IN ('queued', 'running')) AS "checking!""#,
        org_id,
        parity::KIND,
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok(ParityOverview {
        schedule: schedule(tx, org_id).await?,
        runs: parity::store::runs(&mut **tx, org_id, None, None, 10)
            .await
            .map_err(storage)?,
        days_since_unexplained: last_unexplained.map(|at| (Utc::now() - at).num_days()),
        ready: ready(tx, org_id).await?,
        checking,
        mirror_ready: mirror_need(tx, org_id).await?.is_none(),
    })
}

/// What parity still needs before the mirror can be turned on. Nothing once
/// the latest run over every month, on the last import's data and as an
/// administrator of the connected account, is clean, so is every run after
/// it, and no import has written since. A nightly run skips months, and one of
/// anyone else part of the account, so they can spoil that and never restore it.
pub(super) async fn mirror_need(tx: &mut Tx, org_id: Uuid) -> Result<Option<MirrorNeed>, OpError> {
    let Some(snapshot) = parity::snapshot(tx, org_id).await? else {
        return Ok(Some(MirrorNeed::ParityCheck));
    };
    let runs = sqlx::query!(
        r#"SELECT r.unexplained, r.pending, whole.started_at AS "whole_at!: chrono::DateTime<Utc>"
             FROM harvest_parity_runs r
             JOIN (SELECT started_at, id FROM harvest_parity_runs
                    WHERE org_id = $1 AND status = 'succeeded' AND months_mode = 'all'
                      AND import_job_id = $2
                      AND harvest_role = 'administrator'
                      AND harvest_account_id = (SELECT harvest_account_id FROM harvest_credentials
                                                 WHERE org_id = $1)
                    ORDER BY started_at DESC, id DESC LIMIT 1) whole
               ON (r.started_at, r.id) >= (whole.started_at, whole.id)
            WHERE r.org_id = $1 AND r.status IN ('succeeded', 'partial')
            ORDER BY r.started_at DESC, r.id DESC"#,
        org_id,
        snapshot.import_job_id,
    )
    .fetch_all(&mut **tx)
    .await?;
    let Some(newest) = runs.first() else {
        return Ok(Some(MirrorNeed::ParityCheck));
    };
    if parity::imported_since(&mut **tx, org_id, newest.whole_at).await? {
        return Ok(Some(MirrorNeed::ParityCheck));
    }
    if newest.unexplained > 0 || newest.pending > 0 {
        return Ok(Some(MirrorNeed::Differences {
            unexplained: newest.unexplained,
            new: newest.pending,
        }));
    }
    // What an earlier run found is not on the page any more, and only a check
    // of every month can tell that it is gone.
    Ok(runs
        .iter()
        .any(|run| run.unexplained > 0 || run.pending > 0)
        .then_some(MirrorNeed::ParityCheck))
}

/// Runs, newest first, a page before `before`.
pub async fn runs(
    tx: &mut Tx,
    actor: &Actor,
    before: Option<Uuid>,
    limit: i64,
) -> Result<Vec<ParityRunSummary>, OpError> {
    actor.require_administrator()?;
    parity::store::runs(&mut **tx, actor.org_id(), None, before, limit)
        .await
        .map_err(storage)
}

/// Queues a run, or returns the one already queued or running.
pub async fn run(tx: &mut Tx, actor: &Actor, months: ParityMonths) -> Result<Done<Uuid>, OpError> {
    actor.require_administrator()?;
    let org_id = actor.org_id();
    if !ready(tx, org_id).await? {
        return Err(OpError::conflict(NOT_READY));
    }
    let payload = serde_json::to_value(Payload {
        authority_id: actor.id(),
        months,
    })
    .map_err(storage)?;
    let key = parity::concurrency_key(org_id);
    let enqueued = horae_jobs::enqueue_in(
        tx,
        Enqueue {
            org_id,
            kind: parity::KIND,
            payload,
            idempotency_key: None,
            concurrency_key: Some(&key),
            run_at: None,
            priority: 0,
            max_attempts: parity::POLICY.max_attempts,
        },
    )
    .await
    .map_err(storage)?;
    Ok(Done::new(enqueued.id()))
}

/// Turns the nightly run on at `local_time` (the organization's zone), on
/// the actor's authority, or off. Off by default: there is no schedule until
/// an administrator turns it on.
pub async fn set_schedule(
    tx: &mut Tx,
    actor: &Actor,
    enabled: bool,
    local_time: NaiveTime,
) -> Result<Done<ParitySchedule>, OpError> {
    actor.require_administrator()?;
    let org_id = actor.org_id();
    if enabled {
        let payload = serde_json::to_value(Payload {
            authority_id: actor.id(),
            months: ParityMonths::Nightly,
        })
        .map_err(storage)?;
        let key = parity::concurrency_key(org_id);
        horae_jobs::upsert_schedule(
            tx,
            Schedule {
                org_id,
                name: parity::SCHEDULE,
                kind: parity::KIND,
                payload,
                cadence: Cadence::Daily(local_time),
                zone: ZoneSource::Organization,
                concurrency_key: Some(&key),
                priority: 0,
                max_attempts: parity::POLICY.max_attempts,
            },
        )
        .await
        .map_err(storage)?;
    }
    horae_jobs::set_schedule_enabled(tx, org_id, parity::SCHEDULE, enabled)
        .await
        .map_err(storage)?;
    schedule(tx, org_id)
        .await?
        .map(Done::new)
        .ok_or_else(|| OpError::not_found("No nightly parity schedule"))
}

async fn summary(tx: &mut Tx, org_id: Uuid, run_id: Uuid) -> Result<ParityRunSummary, OpError> {
    parity::store::runs(&mut **tx, org_id, Some(run_id), None, 1)
        .await
        .map_err(storage)?
        .into_iter()
        .next()
        .ok_or_else(|| OpError::not_found(RUN_NOT_FOUND))
}

/// A run's findings grouped by cause.
pub async fn differences(
    tx: &mut Tx,
    actor: &Actor,
    run_id: Uuid,
) -> Result<ParityDifferences, OpError> {
    actor.require_administrator()?;
    let run = summary(tx, actor.org_id(), run_id).await?;
    parity::differences::by_cause(tx, actor.org_id(), &run)
        .await
        .map_err(storage)
}

/// A page of one group's records, from `offset`.
pub async fn records(
    tx: &mut Tx,
    actor: &Actor,
    run_id: Uuid,
    group: &ParityCause,
    offset: i64,
) -> Result<ParityRecords, OpError> {
    actor.require_administrator()?;
    summary(tx, actor.org_id(), run_id).await?;
    parity::differences::records(tx, actor.org_id(), run_id, group, offset)
        .await
        .map_err(storage)
}

/// A run's findings, for its CSV. `id` is the run's id or its job's.
pub async fn findings(
    tx: &mut Tx,
    actor: &Actor,
    id: Uuid,
) -> Result<(ParityRunSummary, Vec<ParityFinding>), OpError> {
    actor.require_administrator()?;
    let org_id = actor.org_id();
    let run_id = sqlx::query_scalar!(
        "SELECT id FROM harvest_parity_runs WHERE org_id = $1 AND (id = $2 OR job_id = $2)
          ORDER BY started_at DESC LIMIT 1",
        org_id,
        id,
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| OpError::not_found(RUN_NOT_FOUND))?;
    let summary = summary(tx, org_id, run_id).await?;
    let findings = parity::store::findings_per_record(tx, org_id, run_id)
        .await
        .map_err(storage)?;
    Ok((summary, findings))
}

#[cfg(test)]
mod tests;
