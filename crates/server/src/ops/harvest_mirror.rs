//! Turning the Harvest mirror on, pausing, resuming and passes on demand, for
//! administrators only (contracts/mirror.md). Each change writes the audit
//! log. Passes themselves run as jobs under the authority of the
//! administrator who turned the mirror on or resumed it (FR-017).

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{Actor, Done, OpError, Tx};
use crate::importers::harvest::account_switch;
use crate::importers::harvest::mirror::{self, differences, job};
use crate::models::harvest_mirror::{
    MirrorAuthority, MirrorDifference, MirrorEntity, MirrorJobError, MirrorLastPass, MirrorNeed,
    MirrorState, MirrorStatus, MirrorWatermark, PassScope, PauseReason,
};

const SWITCHED_OFF: &str =
    "The Harvest mirror is not enabled on this server (HORAE_HARVEST_MIRROR)";
const NOT_CONNECTED: &str = "Connect Harvest before turning the mirror on";
const NOT_ADMINISTRATOR: &str =
    "Reconnect Harvest as a Harvest administrator before turning the mirror on";
const UNKNOWN_ROLE: &str = "Check the Harvest connection before turning the mirror on: it has to be a Harvest administrator's";
const NO_FULL_IMPORT: &str =
    "Run a full Harvest import of the connected account before turning the mirror on";
const IMPORT_RUNNING: &str = "Wait for the queued and running Harvest imports to finish";
const NOT_CHECKED: &str =
    "Run a parity check of every month since the last import before turning the mirror on";
const NOT_SETTLED: &str = "Parity is not ready for the mirror: settle its unexplained and new differences, then check every month again";
const ALREADY_ON: &str = "The Harvest mirror is already on";
const PAUSED: &str = "The Harvest mirror is paused; resume it instead";
const NOT_ON: &str = "The Harvest mirror is not on";
const NOT_PAUSED: &str = "The Harvest mirror is not paused";
const RECONNECT: &str = "Harvest refused the connection; reconnect Harvest before resuming";
const INTERVAL: &str = "must be between 60 and 3600 seconds";

/// 1 to 60 minutes (FR-011).
fn interval(secs: u32) -> Result<u32, OpError> {
    if (60..=3600).contains(&secs) {
        Ok(secs)
    } else {
        Err(OpError::invalid("interval_secs", INTERVAL))
    }
}

/// The mirror's state, locked for the change that reads it.
async fn locked_state(
    tx: &mut Tx,
    org_id: Uuid,
) -> Result<Option<(MirrorState, Option<String>)>, OpError> {
    let row = sqlx::query!(
        "SELECT state, pause_reason FROM harvest_mirrors WHERE org_id = $1 FOR UPDATE",
        org_id
    )
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|row| (mirror::state_of(&row.state), row.pause_reason)))
}

/// What has to happen before the mirror can be turned on, the first first.
async fn need(tx: &mut Tx, org_id: Uuid) -> Result<Option<MirrorNeed>, OpError> {
    let checks = sqlx::query!(
        r#"SELECT
             EXISTS(SELECT 1 FROM harvest_credentials WHERE org_id = $1) AS "stored!",
             -- A connection Harvest refused does not count until someone connects
             -- again, or Harvest accepts it: in a check of the connection, an
             -- import or a parity check.
             EXISTS(SELECT 1 FROM harvest_credentials c
                    CROSS JOIN LATERAL (SELECT GREATEST(c.refused_at,
                        (SELECT max(j.finished_at) FROM horae_jobs j
                          WHERE j.org_id = $1 AND j.kind = 'harvest_api_import'
                            AND j.status = 'failed' AND j.error_kind = 'reconnect_required')) AS at) refused
                     WHERE c.org_id = $1
                       AND (refused.at IS NULL
                            OR c.connected_at > refused.at
                            OR c.checked_at > refused.at
                            OR EXISTS(SELECT 1 FROM horae_jobs j
                                       WHERE j.org_id = $1 AND j.status = 'succeeded'
                                         AND j.kind IN ('harvest_api_import', $2)
                                         AND j.started_at > refused.at))) AS "connected!",
             EXISTS(SELECT 1 FROM harvest_credentials
                     WHERE org_id = $1 AND harvest_role = 'administrator') AS "administrator!",
             -- Harvest has said who the connection acts as, whatever the role.
             EXISTS(SELECT 1 FROM harvest_credentials
                     WHERE org_id = $1 AND checked_at IS NOT NULL) AS "identified!",
             EXISTS(SELECT 1 FROM horae_jobs
                     WHERE org_id = $1 AND kind = 'harvest_api_import' AND status = 'succeeded'
                       AND account_generation = COALESCE(
                           (SELECT account_generation FROM harvest_connection_generations
                             WHERE org_id = $1), 0)
                       AND payload -> 'payload' -> 'value' ->> 'sync' = 'Full'
                       AND payload -> 'payload' -> 'value' ->> 'mode' = 'Commit') AS "imported!",
             EXISTS(SELECT 1 FROM horae_jobs
                     WHERE org_id = $1 AND kind IN ('harvest_api_import', 'harvest_csv_import')
                       AND status IN ('queued', 'running')) AS "importing!""#,
        org_id,
        crate::parity::KIND,
    )
    .fetch_one(&mut **tx)
    .await?;
    if !checks.stored {
        Ok(Some(MirrorNeed::Connection))
    } else if !checks.connected {
        Ok(Some(MirrorNeed::Reconnection))
    } else if !checks.identified {
        Ok(Some(MirrorNeed::ConnectionCheck))
    } else if !checks.administrator {
        Ok(Some(MirrorNeed::Administrator))
    } else if !checks.imported {
        Ok(Some(MirrorNeed::Import))
    } else if checks.importing {
        Ok(Some(MirrorNeed::ImportEnd))
    } else {
        super::harvest_parity::mirror_need(tx, org_id).await
    }
}

/// Turns the mirror on: stores the actor as the passes' authority, schedules
/// a pass every `interval_secs` and queues the first.
pub async fn enable(
    tx: &mut Tx,
    actor: &Actor,
    switch: bool,
    interval_secs: u32,
) -> Result<Done<MirrorStatus>, OpError> {
    actor.require_administrator()?;
    if !switch {
        return Err(OpError::conflict(SWITCHED_OFF));
    }
    let interval_secs = interval(interval_secs)?;
    let org_id = actor.org_id();
    // Serializes with import requests, which take the same gate.
    account_switch::gate(tx, org_id).await.map_err(storage)?;
    match locked_state(tx, org_id).await? {
        Some((MirrorState::On, _)) => return Err(OpError::conflict(ALREADY_ON)),
        Some((MirrorState::Paused, _)) => return Err(OpError::conflict(PAUSED)),
        _ => {}
    }
    if let Some(need) = need(tx, org_id).await? {
        return Err(OpError::conflict(match need {
            MirrorNeed::Connection | MirrorNeed::Reconnection => NOT_CONNECTED,
            MirrorNeed::ConnectionCheck => UNKNOWN_ROLE,
            MirrorNeed::Administrator => NOT_ADMINISTRATOR,
            MirrorNeed::Import => NO_FULL_IMPORT,
            MirrorNeed::ImportEnd => IMPORT_RUNNING,
            MirrorNeed::ParityCheck => NOT_CHECKED,
            MirrorNeed::Differences { .. } => NOT_SETTLED,
        }));
    }
    // Spec 026's second delivery (task rate templates, migration 0013) is
    // part of every schema this code runs against, so it needs no check.
    sqlx::query!(
        "INSERT INTO harvest_mirrors (id, org_id, state, interval_secs, authority_id, enabled_at)
         VALUES ($1, $2, 'on', $3, $4, now())
         ON CONFLICT (org_id) DO UPDATE
            SET state = 'on', pause_reason = NULL, refused_revision = NULL, interval_secs = EXCLUDED.interval_secs,
                authority_id = EXCLUDED.authority_id, enabled_at = now(), updated_at = now()",
        Uuid::now_v7(),
        org_id,
        interval_secs as i32,
        actor.id(),
    )
    .execute(&mut **tx)
    .await?;
    job::schedule_pass(tx, org_id, interval_secs)
        .await
        .map_err(internal)?;
    horae_jobs::set_schedule_enabled(tx, org_id, job::PASS_KIND, true)
        .await
        .map_err(internal)?;
    job::enqueue_pass(tx, org_id, PassScope::Incremental)
        .await
        .map_err(internal)?;
    mirror::audit(
        tx,
        org_id,
        Some(actor.id()),
        "harvest_mirror.enabled",
        serde_json::json!({ "interval_secs": interval_secs }),
    )
    .await?;
    Ok(Done::new(read(tx, org_id).await?))
}

pub async fn pause(tx: &mut Tx, actor: &Actor) -> Result<Done<MirrorStatus>, OpError> {
    actor.require_administrator()?;
    let org_id = actor.org_id();
    if !matches!(locked_state(tx, org_id).await?, Some((MirrorState::On, _))) {
        return Err(OpError::conflict(NOT_ON));
    }
    mirror::pause_in(tx, org_id, PauseReason::Administrator, Some(actor.id()))
        .await
        .map_err(internal)?;
    Ok(Done::new(read(tx, org_id).await?))
}

/// Turns a paused mirror back on under the actor's authority, and queues a
/// pass. A mirror Harvest refused stays paused until someone connects again.
pub async fn resume(tx: &mut Tx, actor: &Actor) -> Result<Done<MirrorStatus>, OpError> {
    actor.require_administrator()?;
    let org_id = actor.org_id();
    if !matches!(
        locked_state(tx, org_id).await?,
        Some((MirrorState::Paused, _))
    ) {
        return Err(OpError::conflict(NOT_PAUSED));
    }
    if reconnect_required(tx, org_id).await? {
        return Err(OpError::conflict(RECONNECT));
    }
    sqlx::query!(
        "UPDATE harvest_mirrors SET state = 'on', pause_reason = NULL, refused_revision = NULL,
                authority_id = $2, updated_at = now()
          WHERE org_id = $1",
        org_id,
        actor.id(),
    )
    .execute(&mut **tx)
    .await?;
    horae_jobs::set_schedule_enabled(tx, org_id, job::PASS_KIND, true)
        .await
        .map_err(internal)?;
    job::enqueue_pass(tx, org_id, PassScope::Incremental)
        .await
        .map_err(internal)?;
    mirror::audit(
        tx,
        org_id,
        Some(actor.id()),
        "harvest_mirror.resumed",
        serde_json::json!({}),
    )
    .await?;
    Ok(Done::new(read(tx, org_id).await?))
}

/// Queues a pass now, or returns the pass already queued or running. A full
/// pass reads every entity whatever its watermark (FR-018).
pub async fn run_pass(tx: &mut Tx, actor: &Actor, scope: PassScope) -> Result<Done<Uuid>, OpError> {
    actor.require_administrator()?;
    let org_id = actor.org_id();
    if !matches!(locked_state(tx, org_id).await?, Some((MirrorState::On, _))) {
        return Err(OpError::conflict(NOT_ON));
    }
    let id = job::enqueue_pass(tx, org_id, scope)
        .await
        .map_err(internal)?;
    mirror::audit(
        tx,
        org_id,
        Some(actor.id()),
        "harvest_mirror.pass_requested",
        serde_json::json!({ "scope": scope, "job_id": id }),
    )
    .await?;
    Ok(Done::new(id))
}

pub async fn set_interval(
    tx: &mut Tx,
    actor: &Actor,
    interval_secs: u32,
) -> Result<Done<MirrorStatus>, OpError> {
    actor.require_administrator()?;
    let interval_secs = interval(interval_secs)?;
    let org_id = actor.org_id();
    if !matches!(
        locked_state(tx, org_id).await?,
        Some((MirrorState::On | MirrorState::Paused, _))
    ) {
        return Err(OpError::conflict(NOT_ON));
    }
    sqlx::query!(
        "UPDATE harvest_mirrors SET interval_secs = $2, updated_at = now() WHERE org_id = $1",
        org_id,
        interval_secs as i32,
    )
    .execute(&mut **tx)
    .await?;
    job::schedule_pass(tx, org_id, interval_secs)
        .await
        .map_err(internal)?;
    mirror::audit(
        tx,
        org_id,
        Some(actor.id()),
        "harvest_mirror.interval_changed",
        serde_json::json!({ "interval_secs": interval_secs }),
    )
    .await?;
    Ok(Done::new(read(tx, org_id).await?))
}

pub async fn status(tx: &mut Tx, actor: &Actor) -> Result<MirrorStatus, OpError> {
    actor.require_administrator()?;
    let mut status = read(tx, actor.org_id()).await?;
    if status.state == MirrorState::Off {
        status.needs = need(tx, actor.org_id()).await?;
    }
    Ok(status)
}

/// Whether Harvest refused the mirror's connection and nobody has connected
/// since. Renewing the token is not connecting: Harvest may refuse it again.
async fn reconnect_required(tx: &mut Tx, org_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS(
               SELECT 1 FROM harvest_mirrors m
                WHERE m.org_id = $1 AND m.pause_reason = 'connection_refused'
                  AND NOT EXISTS(
                      SELECT 1 FROM harvest_credentials c
                        JOIN harvest_connection_generations g USING (org_id)
                       WHERE c.org_id = m.org_id
                         AND g.connection_revision > COALESCE(m.refused_revision, -1))
           ) AS "required!""#,
        org_id
    )
    .fetch_one(&mut **tx)
    .await
}

async fn read(tx: &mut Tx, org_id: Uuid) -> Result<MirrorStatus, OpError> {
    let row = sqlx::query!(
        r#"SELECT m.state, m.pause_reason, m.interval_secs, m.authority_id, u.name AS authority_name,
                  m.enabled_at AS "enabled_at: DateTime<Utc>",
                  m.last_success_at AS "last_success_at: DateTime<Utc>", m.last_pass_job_id,
                  c.synced_watermark AS "watermarks?", c.harvest_account_id AS "account?",                  s.next_due_at AS "next_pass_at?: DateTime<Utc>"
             FROM harvest_mirrors m
             JOIN users u ON u.id = m.authority_id
             LEFT JOIN harvest_credentials c ON c.org_id = m.org_id
             LEFT JOIN horae_job_schedules s
               ON s.org_id = m.org_id AND s.name = $2 AND s.enabled
            WHERE m.org_id = $1"#,
        org_id,
        job::PASS_KIND,
    )
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(MirrorStatus {
            state: MirrorState::Off,
            pause_reason: None,
            reconnect_required: false,
            interval_secs: 300,
            authority: None,
            enabled_at: None,
            last_pass: None,
            last_success_at: None,
            lag_secs: None,
            watermarks: Vec::new(),
            recent_errors: Vec::new(),
            next_pass_at: None,
            rate_limit_wait_until: None,
            clock_skew_secs: None,
            differences: Vec::new(),
            server_switch: false,
            limited_access: false,
            replay_cap_reached_at: None,
            needs: None,
        });
    };
    let last_pass = match row.last_pass_job_id {
        Some(id) => sqlx::query!(
            r#"SELECT id, status, started_at AS "started_at: DateTime<Utc>",
                      finished_at AS "finished_at: DateTime<Utc>", report
                 FROM horae_jobs WHERE id = $1 AND org_id = $2"#,
            id,
            org_id
        )
        .fetch_optional(&mut **tx)
        .await?
        .map(|job| MirrorLastPass {
            job_id: job.id,
            status: job.status,
            started_at: job.started_at,
            finished_at: job.finished_at,
            report: job
                .report
                .and_then(|report| serde_json::from_value(report).ok()),
        }),
        None => None,
    };
    // A step the last pass ran held its mark when it stored none (a short
    // read) or stored it before a failed or deferred record; the report says
    // which.
    let held = |entity| {
        last_pass
            .as_ref()
            .and_then(|pass| pass.report.as_ref())
            .is_some_and(|report| {
                report.counts(entity).is_some()
                    && report
                        .watermarks
                        .iter()
                        .find(|mark| mark.entity == entity)
                        .is_none_or(|mark| mark.held)
            })
    };
    let now = Utc::now();
    let watermarks: Vec<MirrorWatermark> = MirrorEntity::PASS_ORDER
        .into_iter()
        .filter_map(|entity| {
            let at = row.watermarks.as_ref()?.get(entity.as_str())?.as_str()?;
            let at = DateTime::parse_from_rfc3339(at).ok()?.with_timezone(&Utc);
            Some(MirrorWatermark {
                entity,
                at,
                age_secs: Some((now - at).num_seconds()),
                held: held(entity),
            })
        })
        .collect();
    let recent_errors = sqlx::query!(
        r#"SELECT id, COALESCE(finished_at, updated_at) AS "at!: DateTime<Utc>",
                  last_error AS "message!"
             FROM horae_jobs
            WHERE org_id = $1 AND kind = $2 AND last_error IS NOT NULL
            ORDER BY COALESCE(finished_at, updated_at) DESC LIMIT 10"#,
        org_id,
        job::PASS_KIND,
    )
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|error| MirrorJobError {
        job_id: error.id,
        at: error.at,
        message: error.message,
    })
    .collect();
    let replay_cap_reached_at = sqlx::query_scalar!(
        r#"SELECT max(COALESCE(finished_at, updated_at)) AS "at: DateTime<Utc>"
             FROM horae_jobs
            WHERE org_id = $1 AND kind = $2
              AND (report -> 'operations' ->> 'not_replayed')::bigint > 0"#,
        org_id,
        job::PASS_KIND,
    )
    .fetch_one(&mut **tx)
    .await?;
    let differences = sqlx::query!(
        r#"SELECT d.kind, d.user_id, u.name AS "person_name?", d.project_id, p.name AS "project_name?",
                  d.harvest_value, d.horae_value, d.seen_at AS "seen_at: DateTime<Utc>"
             FROM harvest_mirror_differences d
             LEFT JOIN users u ON u.id = d.user_id
             LEFT JOIN projects p ON p.id = d.project_id
            WHERE d.org_id = $1
            ORDER BY d.kind, u.name, p.name"#,
        org_id,
    )
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|row| MirrorDifference {
        kind: differences::kind_of(&row.kind),
        person_id: row.user_id,
        person_name: row.person_name,
        project_id: row.project_id,
        project_name: row.project_name,
        harvest_value: row.harvest_value,
        horae_value: row.horae_value,
        seen_at: row.seen_at,
    })
    .collect();
    let account = row.account.as_deref();
    let limited_access = last_pass
        .as_ref()
        .and_then(|pass| pass.report.as_ref())
        .is_some_and(|report| report.limited_access);
    Ok(MirrorStatus {
        state: mirror::state_of(&row.state),
        pause_reason: row.pause_reason.as_deref().map(|reason| match reason {
            "administrator" => PauseReason::Administrator,
            "authority_lost" => PauseReason::AuthorityLost,
            _ => PauseReason::ConnectionRefused,
        }),
        reconnect_required: reconnect_required(tx, org_id).await?,
        interval_secs: row.interval_secs,
        authority: Some(MirrorAuthority {
            id: row.authority_id,
            name: row.authority_name,
        }),
        enabled_at: Some(row.enabled_at),
        lag_secs: watermarks
            .iter()
            .map(|mark| mark.at)
            .min()
            .map(|oldest| (now - oldest).num_seconds()),
        watermarks,
        last_pass,
        last_success_at: row.last_success_at,
        recent_errors,
        next_pass_at: row.next_pass_at,
        rate_limit_wait_until: account.and_then(horae_harvest::http::limiter::wait_until),
        clock_skew_secs: account.and_then(horae_harvest::http::limiter::clock_skew_secs),
        differences,
        // The adapters know the server's configuration.
        server_switch: false,
        limited_access,
        replay_cap_reached_at,
        needs: None,
    })
}

#[cfg(test)]
mod read_only_tests;
#[cfg(test)]
mod tests;

fn storage(error: anyhow::Error) -> OpError {
    match error.downcast::<sqlx::Error>() {
        Ok(error) => OpError::from(error),
        Err(error) => internal(error),
    }
}

fn internal(error: impl std::fmt::Display) -> OpError {
    tracing::error!(%error, "Harvest mirror change failed");
    OpError::Internal("Could not complete the request. Please retry.".into())
}
