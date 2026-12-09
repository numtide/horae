//! The Harvest parity check's server functions (contracts/parity.md), beside
//! the import ones so the CLI reaches them the same way. Administrators only.

use super::*;
use crate::models::harvest_parity::{
    ParityCause, ParityDifferences, ParityMonths, ParityOverview, ParityRecords, ParityRunSummary,
    ParitySchedule,
};

/// The parity panel: schedule, latest runs, readiness.
#[dioxus_fullstack::post("/api/import/harvest/parity/overview")]
pub async fn harvest_parity_overview() -> Result<ParityOverview, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut read = crate::ops::begin_read(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result = crate::ops::harvest_parity::overview(&mut read.tx, &read.actor).await;
    read.finish(result).await.map_err(op_error)
}

/// Queues a parity run and returns its job id (or the id of the run already
/// queued or running).
#[dioxus_fullstack::post("/api/import/harvest/parity/run")]
pub async fn run_harvest_parity(months: ParityMonths) -> Result<uuid::Uuid, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut write = crate::ops::begin(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result = crate::ops::harvest_parity::run(&mut write.tx, &write.actor, months).await;
    write
        .commit(result, &*state.plugins)
        .await
        .map_err(op_error)
}

#[dioxus_fullstack::post("/api/import/harvest/parity/runs")]
pub async fn list_harvest_parity_runs(
    before: Option<uuid::Uuid>,
    limit: Option<i64>,
) -> Result<Vec<ParityRunSummary>, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut read = crate::ops::begin_read(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result =
        crate::ops::harvest_parity::runs(&mut read.tx, &read.actor, before, limit.unwrap_or(20))
            .await;
    read.finish(result).await.map_err(op_error)
}

/// Turns the nightly run on at `local_time` (`HH:MM`, the organization's
/// zone) or off.
#[dioxus_fullstack::post("/api/import/harvest/parity/schedule")]
pub async fn set_harvest_parity_schedule(
    enabled: bool,
    local_time: String,
) -> Result<ParitySchedule, ServerFnError> {
    let at = chrono::NaiveTime::parse_from_str(local_time.trim(), "%H:%M")
        .map_err(|_| err(BAD_REQUEST, "Give the time as HH:MM"))?;
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut write = crate::ops::begin(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result =
        crate::ops::harvest_parity::set_schedule(&mut write.tx, &write.actor, enabled, at).await;
    write
        .commit(result, &*state.plugins)
        .await
        .map_err(op_error)
}

/// A run's findings grouped by cause, with the hours and money at stake.
#[dioxus_fullstack::post("/api/import/harvest/parity/differences")]
pub async fn harvest_parity_differences(
    run_id: uuid::Uuid,
) -> Result<ParityDifferences, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut read = crate::ops::begin_read(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result = crate::ops::harvest_parity::differences(&mut read.tx, &read.actor, run_id).await;
    read.finish(result).await.map_err(op_error)
}

/// A page of one group's records, from `offset`.
#[dioxus_fullstack::post("/api/import/harvest/parity/records")]
pub async fn harvest_parity_records(
    run_id: uuid::Uuid,
    group: ParityCause,
    offset: i64,
) -> Result<ParityRecords, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut read = crate::ops::begin_read(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result =
        crate::ops::harvest_parity::records(&mut read.tx, &read.actor, run_id, &group, offset)
            .await;
    read.finish(result).await.map_err(op_error)
}
