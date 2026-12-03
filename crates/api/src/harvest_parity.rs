//! `GET /api/import/harvest/parity/{id}/findings.csv`: a parity run's
//! findings, one row per differing field (contracts/parity.md, CSV
//! download). `id` is the run's id or its job's, so the CLI can ask by job.

use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use uuid::Uuid;

use crate::models::harvest_parity::ParityFinding;
use crate::ops;

const HEADERS: [&str; 13] = [
    "layer",
    "entity",
    "harvest_id",
    "horae_id",
    "aggregate_key",
    "bound",
    "class",
    "rule",
    "confirmed",
    "field",
    "harvest_value",
    "horae_value",
    "first_seen_run_id",
];

pub async fn download(
    session: tower_sessions::Session,
    axum::extract::Path(id): axum::extract::Path<Uuid>,
) -> Result<axum::response::Response, StatusCode> {
    let user_id = crate::auth::session::get_session_user_id(&session)
        .await
        .map_err(|error| {
            tracing::error!(%error, "Could not read the session of a parity download");
            StatusCode::SERVICE_UNAVAILABLE
        })?
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let state = crate::state::global_state().await;
    let org_id = sqlx::query_scalar!(
        "SELECT org_id FROM users WHERE id = $1 AND active = true",
        user_id,
    )
    .fetch_optional(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .ok_or(StatusCode::UNAUTHORIZED)?;
    response(&state.db, org_id, user_id, id).await
}

async fn response(
    pool: &sqlx::PgPool,
    org_id: Uuid,
    user_id: Uuid,
    id: Uuid,
) -> Result<axum::response::Response, StatusCode> {
    let mut read = ops::begin_read(pool, ops::Caller::session(org_id, user_id))
        .await
        .map_err(super::op_status)?;
    let result = ops::harvest_parity::findings(&mut read.tx, &read.actor, id).await;
    let (summary, findings) = read.finish(result).await.map_err(|error| match error {
        // A run that is not there is not there; nothing else is hidden by it.
        ops::OpError::NotFound(_) => StatusCode::NOT_FOUND,
        error => super::op_status(error),
    })?;
    // shortcut: the whole CSV is built in memory; a run holds tens of thousands of rows at most, stream it if that grows.
    let body = csv(&findings).map_err(|error| {
        tracing::error!(%error, "Could not write a parity CSV");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"parity-{}.csv\"", summary.id),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        body,
    )
        .into_response())
}

/// RFC 4180, one row per differing field; a finding without fields is one
/// row with the field columns empty.
pub fn csv(findings: &[ParityFinding]) -> Result<Vec<u8>, csv::Error> {
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer.write_record(HEADERS)?;
    for finding in findings {
        let common = [
            finding.layer.clone(),
            finding.entity.clone(),
            finding
                .harvest_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            finding
                .horae_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            finding
                .aggregate_key
                .as_ref()
                .map(|key| key.to_string())
                .unwrap_or_default(),
            finding
                .bound
                .as_ref()
                .map(|bound| bound.to_string())
                .unwrap_or_default(),
            finding.class.clone(),
            finding.rule.clone().unwrap_or_default(),
            finding.confirmed.to_string(),
        ];
        let fields: Vec<[&str; 3]> = if finding.fields.is_empty() {
            vec![["", "", ""]]
        } else {
            finding
                .fields
                .iter()
                .map(|field| {
                    [
                        field.field.as_str(),
                        field.harvest.as_str(),
                        field.horae.as_str(),
                    ]
                })
                .collect()
        };
        let first_seen = finding.first_seen_run_id.to_string();
        for field in fields {
            writer.write_record(
                common
                    .iter()
                    .map(String::as_str)
                    .chain(field)
                    .chain([first_seen.as_str()]),
            )?;
        }
    }
    writer
        .into_inner()
        .map_err(|error| error.into_error().into())
}

#[cfg(test)]
mod tests;
