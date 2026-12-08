use dioxus::prelude::*;
use horae_core::importers::harvest::types::{EntityType, ImportMode};
use uuid::Uuid;

use super::presentation::{self, Stage};
use super::{entity_label, history_table};
use crate::components::badge::Badge;
use crate::components::table::DataTable;
use crate::components::today::local_time;
use crate::i18n::{Tr, use_tr};
use crate::models::{JobErrorKind, JobStatus};
use crate::route::Route;

/// The latest run on the Harvest page: one table by record type, in the same
/// place from the preview to the finished import.
#[component]
pub(super) fn ImportCard(job: JobStatus, busy: bool, on_cancel: EventHandler<Uuid>) -> Element {
    let tr = use_tr();
    let id = job.id;
    let active = job.is_active();
    let cancelling = job.phase.as_deref() == Some("cancelling");
    let report = presentation::report(&job);
    let (variant, status) = history_table::status(tr, &job);
    let at = job.finished_at.unwrap_or(job.created_at);
    // A run that ended well is done with every type.
    let progress = active || job.can_retry();
    // With nothing counted yet there is no total either.
    let total = report
        .as_ref()
        .map(presentation::totals)
        .filter(|total| !progress || total.processed() > 0);
    rsx! {
        section { class: "card p-0 overflow-hidden", aria_labelledby: "import-title", "data-testid": "import-card",
            div { class: "flex items-center justify-between gap-3 flex-wrap px-6 py-4",
                div { class: "flex items-center gap-3 flex-wrap",
                    h2 { id: "import-title", tabindex: "-1", class: "card-title m-0", "{presentation::run_label(&job)}" }
                    span { "data-testid": "run-badge", Badge { variant, "{status}" } }
                    time { class: "text-sm text-mono text-secondary", datetime: at.to_rfc3339(),
                        {local_time(at).format("%d %b, %H:%M").to_string()}
                    }
                }
                div { class: "flex items-center gap-3",
                    if active {
                        button { r#type: "button", class: "btn btn-secondary btn-sm", "data-testid": "cancel-import".to_owned(),
                            disabled: busy || cancelling, onclick: move |_| on_cancel.call(id),
                            if cancelling { {tr.harvest_import_cancelling()} } else { {tr.harvest_import_cancel()} }
                        }
                    }
                    Link { to: Route::HarvestRun { id }, class: "text-sm", "data-testid": "open-run", {tr.harvest_import_open_run()} }
                }
            }
            Notices { job: job.clone() }
            DataTable { flush: true, compact: true, label: tr.harvest_import_table_label(),
                table {
                    thead {
                        tr {
                            th { scope: "col", {tr.harvest_import_records()} }
                            if progress { th { scope: "col", {tr.harvest_import_progress()} } }
                            th { scope: "col", class: "text-right", {tr.harvest_import_new()} }
                            th { scope: "col", class: "text-right", {tr.harvest_import_updated()} }
                            th { scope: "col", class: "text-right", {tr.harvest_import_unchanged()} }
                            th { scope: "col", class: "text-right", {tr.harvest_import_errors()} }
                        }
                    }
                    tbody {
                        for entity in EntityType::ALL {
                            {
                                let counts = report.as_ref().map(|report| *report.summary.counts(entity));
                                let stage = presentation::stage(&job, report.as_ref(), entity);
                                // Nothing counted yet is unknown until its type is done.
                                let counts = counts.filter(|counts| {
                                    !progress || stage == Stage::Done || counts.processed() > 0
                                });
                                rsx! {
                                    tr { key: "{entity.as_str()}",
                                        th { scope: "row", "{entity_label(entity)}" }
                                        if progress {
                                            td { Progress { job: job.clone(), entity, stage } }
                                        }
                                        Figure { value: counts.map(|counts| counts.created) }
                                        Figure { value: counts.map(|counts| counts.updated) }
                                        Figure { value: counts.map(|counts| counts.skipped) }
                                        Figure { value: counts.map(|counts| counts.errored), error: true }
                                    }
                                }
                            }
                        }
                        if let Some(total) = total {
                            tr {
                                th { scope: "row", {tr.harvest_import_total()} }
                                if progress { td {} }
                                Figure { value: total.created }
                                Figure { value: total.updated }
                                Figure { value: total.skipped }
                                Figure { value: total.errored, error: true }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A count's cell: zeros recede, and errors stand out.
#[component]
pub(super) fn Figure(value: Option<u64>, #[props(default)] error: bool) -> Element {
    let tone = match value {
        Some(1..) if error => "text-danger",
        Some(1..) => "",
        _ => "text-faint",
    };
    let text = value.map_or_else(|| "–".to_owned(), presentation::count);
    rsx! {
        td { class: "text-right text-mono {tone}", "{text}" }
    }
}

/// How far one type got. Only time entries know their size beforehand.
#[component]
fn Progress(job: JobStatus, entity: EntityType, stage: Stage) -> Element {
    let tr = use_tr();
    let total = job
        .total_count
        .and_then(|total| u64::try_from(total).ok())
        .filter(|total| *total > 0);
    if let (Stage::Working, EntityType::TimeEntry, Some(total)) = (stage, entity, total) {
        let done = presentation::report(&job)
            .map_or(0, |report| report.summary.time_entries.processed())
            .min(total);
        return rsx! {
            div { class: "flex flex-col gap-1",
                progress { class: "himp-bar", aria_label: entity_label(entity), max: "{total}", value: "{done}" }
                span { class: "text-xs text-mono text-secondary whitespace-nowrap", "data-testid": "run-count",
                    {tr.harvest_import_progress_count(presentation::count(done), presentation::count(total))}
                }
            }
        };
    }
    let writing = job.mode == Some(ImportMode::Commit);
    let (variant, key) = match stage {
        Stage::Waiting => ("neutral", "waiting"),
        Stage::Reading => ("info", "reading"),
        Stage::Read => ("neutral", "read"),
        Stage::Working if writing => ("info", "writing"),
        Stage::Working => ("info", "checking"),
        Stage::Done => ("success", "done"),
        Stage::Stopped if job.status == "cancelled" => ("neutral", "cancelled"),
        Stage::Stopped => ("danger", "stopped"),
    };
    rsx! {
        Badge { variant, {tr.harvest_import_stage(key)} }
    }
}

/// Why the run stopped or waits, and what it could not read.
#[component]
fn Notices(job: JobStatus) -> Element {
    let tr = use_tr();
    let report = presentation::report(&job);
    let failed = job.status == "failed";
    let reconnect = failed && job.error_kind == Some(JobErrorKind::ReconnectRequired);
    let written = report
        .as_ref()
        .is_some_and(|report| presentation::ready_and_skipped(report).0 > 0);
    let kept = job.can_retry() && job.mode == Some(ImportMode::Commit) && written;
    // Only a queued job waits to be tried again; a running one is that attempt.
    let waiting = job.status == "queued" && job.last_error.is_some();
    let limited = report.as_ref().is_some_and(|report| report.limited_access);
    let invoices_off = report.as_ref().is_some_and(|report| report.invoices_off);
    if !(failed || kept || waiting || limited || invoices_off) {
        return rsx! {};
    }
    rsx! {
        div { class: "flex flex-col gap-3 px-6 pb-4",
            if failed {
                div { class: "alert alert-danger m-0", role: "alert", "data-testid": "run-error", {failure(tr, &job)} }
            }
            if reconnect {
                p { class: "text-sm text-secondary m-0", {tr.harvest_import_reconnect_first()} }
            }
            if waiting {
                div { class: "alert alert-warning m-0", {tr.harvest_import_retrying()} }
            }
            if limited {
                div { class: "alert alert-warning m-0", "data-testid": "limited-access", {tr.harvest_run_limited_access()} }
            }
            if kept {
                p { class: "text-sm text-secondary m-0", {tr.harvest_import_kept()} }
            }
            if invoices_off {
                p { class: "text-sm text-secondary m-0", "data-testid": "invoices-off", {tr.harvest_invoices_off()} }
            }
        }
    }
}

fn failure(tr: Tr, job: &JobStatus) -> String {
    match job.error_kind {
        Some(JobErrorKind::ReconnectRequired) => tr.harvest_import_refused(),
        Some(JobErrorKind::Forbidden) => tr.harvest_import_forbidden(),
        Some(JobErrorKind::CollectionForbidden(collection)) => {
            tr.harvest_run_collection_forbidden(collection.as_str())
        }
        Some(JobErrorKind::InvoicesForbidden) => tr.harvest_run_invoices_forbidden(),
        Some(JobErrorKind::Unavailable) => tr.harvest_import_unavailable(),
        None => job
            .last_error
            .clone()
            .unwrap_or_else(|| tr.harvest_import_stopped()),
    }
}
