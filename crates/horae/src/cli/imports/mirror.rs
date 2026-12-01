//! `horae mirror …` (spec 027, contracts/cli.md): the mirror's server
//! functions over HTTP, with the import commands' session file, envelope and
//! exit codes.

use serde_json::{Value, json};
use uuid::Uuid;

use super::{CliError, Observation, finish_submission, get_job, transport::Transport};
use crate::cli::MirrorAction;

const BASE: &str = "/api/import/harvest/mirror";

pub(super) async fn execute(
    action: &MirrorAction,
    client: &Transport,
    observation: &Observation,
) -> Result<(&'static str, Value, u8), CliError> {
    let post = |path: &'static str, body: Value| async move {
        client.post(&format!("{BASE}/{path}"), &body, None).await
    };
    match action {
        MirrorAction::Status => Ok(("observed", post("status", json!({})).await?, 0)),
        MirrorAction::Enable { interval } => Ok((
            "enabled",
            post("enable", json!({ "interval_secs": interval * 60 })).await?,
            0,
        )),
        MirrorAction::Pause => Ok(("paused", post("pause", json!({})).await?, 0)),
        MirrorAction::Resume => Ok(("resumed", post("resume", json!({})).await?, 0)),
        MirrorAction::Interval { minutes } => Ok((
            "changed",
            post("interval", json!({ "interval_secs": minutes * 60 })).await?,
            0,
        )),
        MirrorAction::Run { full, wait } => {
            let scope = if *full { "full" } else { "incremental" };
            let id: Uuid = serde_json::from_value(post("run", json!({ "scope": scope })).await?)
                .map_err(|_| CliError::failure("protocol", "Invalid pass acknowledgement"))?;
            observation.job_id.set(Some(id));
            let job = get_job(client, id).await?;
            finish_submission(client, job, wait).await
        }
    }
}
