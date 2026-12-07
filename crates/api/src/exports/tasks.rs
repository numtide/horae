//! The task catalog as CSV or Excel: the active or the archived tasks, read
//! through the catalog's own operation, so a reader without rate access gets
//! no rate column.

use axum::extract::Query;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::IntoResponse;
use horae_core::money::RateTemplate;
use serde::Deserialize;
use tower_sessions::Session;

use super::{bounded, op_status, require_session};
use crate::models::permission_editor::PermissionRequester;
use crate::models::task::TaskCatalogPage;

#[derive(Default, Deserialize)]
pub struct TasksExportParams {
    /// "active" (default) or "archived".
    pub status: Option<String>,
    pub expected_org_id: Option<uuid::Uuid>,
    pub expected_user_id: Option<uuid::Uuid>,
}

const HEADERS: [&str; 4] = ["Task", "Common task", "Billable by default", "Status"];
const RATE_HEADER: &str = "Default hourly rate";

/// The rows of the export: a header, then one row per task, with the rate as
/// a plain two-decimal template (no currency) when the reader sees rates.
fn rows(page: &TaskCatalogPage, active: bool) -> Vec<Vec<String>> {
    let mut header: Vec<String> = HEADERS.iter().map(|h| (*h).to_owned()).collect();
    if page.can_read_rates {
        header.insert(3, RATE_HEADER.to_owned());
    }
    let yes_no = |value: bool| if value { "Yes" } else { "No" }.to_owned();
    let mut rows = vec![header];
    for task in page.tasks.iter().filter(|task| task.active == active) {
        let mut row = vec![
            task.name.clone(),
            yes_no(task.is_default),
            yes_no(task.billable_default),
            if task.active { "Active" } else { "Archived" }.to_owned(),
        ];
        if page.can_read_rates {
            let rate = task
                .default_rate_cents
                .and_then(RateTemplate::from_hundredths)
                .map(RateTemplate::format)
                .unwrap_or_default();
            row.insert(3, rate);
        }
        rows.push(row);
    }
    rows
}

async fn load(
    session: &Session,
    params: &TasksExportParams,
) -> Result<(Vec<Vec<String>>, &'static str), StatusCode> {
    let (user_id, org_id) = require_session(session).await?;
    let expected = match (params.expected_org_id, params.expected_user_id) {
        (None, None) => None,
        (Some(org_id), Some(user_id)) => Some(PermissionRequester { org_id, user_id }),
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    let (active, name) = match params.status.as_deref().unwrap_or("active") {
        "active" => (true, "tasks"),
        "archived" => (false, "archived-tasks"),
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    let state = crate::state::global_state().await;
    let mut read = crate::ops::begin_read(&state.db, crate::ops::Caller::session(org_id, user_id))
        .await
        .map_err(op_status)?;
    let page = crate::ops::projects::task_catalog(&mut read.tx, &read.actor, expected).await;
    let page = read.finish(page).await.map_err(op_status)?;
    Ok((rows(&page, active), name))
}

pub async fn export_tasks_csv(
    session: Session,
    Query(params): Query<TasksExportParams>,
) -> Result<impl IntoResponse, StatusCode> {
    let (rows, name) = load(&session, &params).await?;
    let mut writer = csv::Writer::from_writer(Vec::new());
    for row in &rows {
        writer
            .write_record(row)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    }
    let data = writer
        .into_inner()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((
        [
            (CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}.csv\""),
            ),
        ],
        data,
    ))
}

pub async fn export_tasks_xlsx(
    session: Session,
    Query(params): Query<TasksExportParams>,
) -> Result<impl IntoResponse, StatusCode> {
    let (rows, name) = load(&session, &params).await?;
    let permit = bounded::ExportPermit::acquire()?;
    let data = permit
        .render(move || {
            let mut workbook = rust_xlsxwriter::Workbook::new();
            let worksheet = workbook.add_worksheet();
            for (r, row) in rows.iter().enumerate() {
                for (c, cell) in row.iter().enumerate() {
                    worksheet
                        .write_string(r as u32, c as u16, cell)
                        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
                }
            }
            bounded::workbook_bytes(&mut workbook)
        })
        .await?;
    Ok((
        [
            (
                CONTENT_TYPE,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_owned(),
            ),
            (
                CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}.xlsx\""),
            ),
        ],
        data,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::task::TaskCatalogEntry;
    use uuid::Uuid;

    fn page(can_read_rates: bool) -> TaskCatalogPage {
        let task = |name: &str, active: bool| TaskCatalogEntry {
            id: Uuid::now_v7(),
            name: name.into(),
            billable_default: true,
            is_default: active,
            active,
            default_rate_cents: can_read_rates.then_some(8050),
            has_time: false,
            synced_from_harvest: false,
        };
        TaskCatalogPage {
            requester: PermissionRequester {
                org_id: Uuid::now_v7(),
                user_id: Uuid::now_v7(),
            },
            can_edit: false,
            can_read_rates,
            can_edit_rates: false,
            can_add_to_projects: false,
            tasks: vec![task("Design", true), task("Old", false)],
        }
    }

    #[test]
    fn rows_hold_the_chosen_status_and_the_rate_only_for_rate_readers() {
        assert_eq!(
            rows(&page(true), true),
            [
                vec![
                    "Task",
                    "Common task",
                    "Billable by default",
                    "Default hourly rate",
                    "Status"
                ],
                vec!["Design", "Yes", "Yes", "80.50", "Active"],
            ]
        );
        assert_eq!(
            rows(&page(false), false),
            [
                vec!["Task", "Common task", "Billable by default", "Status"],
                vec!["Old", "No", "Yes", "Archived"],
            ]
        );
    }
}
