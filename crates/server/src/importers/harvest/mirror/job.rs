//! The `harvest_mirror_pass` job kind (contracts/jobs-crate.md): its payload,
//! policy, schedule and handler.

use std::time::Duration;

use horae_jobs::{
    BoxFuture, Cadence, Completed, Enqueue, EnqueueError, JobContext, JobError, RetryPolicy,
    Schedule, ZoneSource,
};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::models::harvest_mirror::PassScope;
use crate::state::AppState;

pub const PASS_KIND: &str = "harvest_mirror_pass";

const PASS_POLICY: RetryPolicy = RetryPolicy {
    max_attempts: 3,
    first_delay: Duration::from_secs(30),
    multiplier: 2,
    max_delay: Duration::from_secs(300),
};

/// Above the imports, so a pass due now is claimed before other work.
const PASS_PRIORITY: i16 = 10;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value")]
enum Payload {
    #[serde(rename = "harvest_mirror_pass")]
    Pass { scope: PassScope },
}

/// One queued or running pass per organization.
fn concurrency_key(org_id: Uuid) -> String {
    format!("harvest:{org_id}:pass")
}

fn payload(scope: PassScope) -> serde_json::Value {
    serde_json::to_value(Payload::Pass { scope }).expect("a plain enum serializes")
}

/// Queues a pass, or returns the one already queued or running.
pub(crate) async fn enqueue_pass(
    conn: &mut PgConnection,
    org_id: Uuid,
    scope: PassScope,
) -> Result<Uuid, EnqueueError> {
    let key = concurrency_key(org_id);
    horae_jobs::enqueue_in(
        conn,
        Enqueue {
            org_id,
            kind: PASS_KIND,
            payload: payload(scope),
            idempotency_key: None,
            concurrency_key: Some(&key),
            run_at: None,
            priority: PASS_PRIORITY,
            max_attempts: PASS_POLICY.max_attempts,
        },
    )
    .await
    .map(horae_jobs::Enqueued::id)
}

/// Stores the incremental pass every `interval_secs`. Changing the interval
/// plans the schedule again.
pub(crate) async fn schedule_pass(
    conn: &mut PgConnection,
    org_id: Uuid,
    interval_secs: u32,
) -> anyhow::Result<()> {
    let key = concurrency_key(org_id);
    horae_jobs::upsert_schedule(
        conn,
        Schedule {
            org_id,
            name: PASS_KIND,
            kind: PASS_KIND,
            payload: payload(PassScope::Incremental),
            cadence: Cadence::Every(interval_secs),
            zone: ZoneSource::Utc,
            concurrency_key: Some(&key),
            priority: PASS_PRIORITY,
            max_attempts: PASS_POLICY.max_attempts,
        },
    )
    .await?;
    Ok(())
}

pub(crate) struct PassJob {
    pub state: AppState,
}

impl horae_jobs::Handler for PassJob {
    fn kind(&self) -> &'static str {
        PASS_KIND
    }

    fn policy(&self) -> RetryPolicy {
        PASS_POLICY
    }

    fn run<'a>(
        &'a self,
        ctx: &'a JobContext,
        payload: serde_json::Value,
    ) -> BoxFuture<'a, Result<Completed, JobError>> {
        Box::pin(async move {
            let Payload::Pass { scope } =
                serde_json::from_value(payload).map_err(|error| JobError {
                    error: anyhow::Error::from(error).context("invalid mirror pass payload"),
                    permanent: true,
                    error_kind: None,
                })?;
            run(&self.state, ctx, scope)
                .await
                .map_err(crate::jobs::job_error)
        })
    }
}

async fn run(state: &AppState, ctx: &JobContext, scope: PassScope) -> anyhow::Result<Completed> {
    let org_id = ctx.org_id();
    // The status shows this pass as the last one, unless it found the
    // mirror paused or off and did nothing.
    let last_pass = async {
        sqlx::query!(
            "UPDATE harvest_mirrors SET last_pass_job_id = $2 WHERE org_id = $1",
            org_id,
            ctx.id(),
        )
        .execute(&state.db)
        .await
    };
    let Some(cfg) =
        super::super::client_settings::resolve(&state.db, &state.harvest, org_id).await?
    else {
        // No OAuth client: no pass can reach Harvest until one is configured.
        super::pause_in(
            &mut *state.db.acquire().await?,
            org_id,
            crate::models::harvest_mirror::PauseReason::ConnectionRefused,
            None,
        )
        .await?;
        anyhow::bail!(super::ApiImportError::ReconnectRequired);
    };
    let http = super::ApiHttp::at(&cfg.api_base)?;
    let result = super::run_pass(&state.db, org_id, &cfg, http, scope, Some(ctx)).await;
    if !matches!(&result, Ok(report) if report.idle.is_some()) {
        last_pass.await?;
    }
    let report = result?;
    let processed = report
        .entities
        .iter()
        .map(|counts| counts.created + counts.updated)
        .sum::<u64>();
    Ok(Completed {
        report: serde_json::to_value(&report)?,
        processed_count: i64::try_from(processed)?,
    })
}
