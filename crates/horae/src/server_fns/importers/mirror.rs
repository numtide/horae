//! The Harvest mirror's server functions (contracts/mirror.md), POST paths
//! beside the import ones so the CLI can call them. Each runs one
//! `ops::harvest_mirror` operation, which refuses anyone but an
//! administrator.

use super::*;
use crate::models::harvest_mirror::{MirrorStatus, PassScope};

#[dioxus_fullstack::post("/api/import/harvest/mirror/status")]
pub async fn harvest_mirror_status() -> Result<MirrorStatus, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut read = crate::ops::begin_read(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result = crate::ops::harvest_mirror::status(&mut read.tx, &read.actor)
        .await
        .map(|status| MirrorStatus {
            server_switch: state.harvest_mirror,
            ..status
        });
    read.finish(result).await.map_err(op_error)
}

/// Whether the mirror refuses new records, for any signed-in person: the
/// screens disable their New and Start timer actions and say why. A read the
/// screens make, so its path stays outside the import ones.
#[dioxus_fullstack::post("/api/harvest/mirror/read-only")]
pub async fn harvest_mirror_read_only() -> Result<bool, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut read = crate::ops::begin_read(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result = crate::ops::harvest_mirror::read_only(&mut read.tx, &read.actor).await;
    read.finish(result).await.map_err(op_error)
}

#[dioxus_fullstack::post("/api/import/harvest/mirror/enable")]
pub async fn enable_harvest_mirror(interval_secs: u32) -> Result<MirrorStatus, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut write = crate::ops::begin(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result = crate::ops::harvest_mirror::enable(
        &mut write.tx,
        &write.actor,
        state.harvest_mirror,
        interval_secs,
    )
    .await;
    write
        .commit(result, &*state.plugins)
        .await
        .map_err(op_error)
}

#[dioxus_fullstack::post("/api/import/harvest/mirror/pause")]
pub async fn pause_harvest_mirror() -> Result<MirrorStatus, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut write = crate::ops::begin(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result = crate::ops::harvest_mirror::pause(&mut write.tx, &write.actor).await;
    write
        .commit(result, &*state.plugins)
        .await
        .map_err(op_error)
}

#[dioxus_fullstack::post("/api/import/harvest/mirror/resume")]
pub async fn resume_harvest_mirror() -> Result<MirrorStatus, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut write = crate::ops::begin(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result = crate::ops::harvest_mirror::resume(&mut write.tx, &write.actor).await;
    write
        .commit(result, &*state.plugins)
        .await
        .map_err(op_error)
}

/// Queues a pass, or returns the pass already queued or running: its job id.
#[dioxus_fullstack::post("/api/import/harvest/mirror/run")]
pub async fn run_harvest_mirror_pass(scope: PassScope) -> Result<uuid::Uuid, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut write = crate::ops::begin(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result = crate::ops::harvest_mirror::run_pass(&mut write.tx, &write.actor, scope).await;
    write
        .commit(result, &*state.plugins)
        .await
        .map_err(op_error)
}

#[dioxus_fullstack::post("/api/import/harvest/mirror/interval")]
pub async fn set_harvest_mirror_interval(
    interval_secs: u32,
) -> Result<MirrorStatus, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut write = crate::ops::begin(&state.db, caller)
        .await
        .map_err(op_error)?;
    let result =
        crate::ops::harvest_mirror::set_interval(&mut write.tx, &write.actor, interval_secs).await;
    write
        .commit(result, &*state.plugins)
        .await
        .map_err(op_error)
}
