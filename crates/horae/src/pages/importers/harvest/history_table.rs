use dioxus::prelude::*;
use horae_core::importers::harvest::types::SourceKind;

use super::import_card::Figure;
use super::presentation;
use crate::components::badge::Badge;
use crate::components::table::DataTable;
use crate::components::today::local_time;
use crate::i18n::Tr;
use crate::models::{CommitAvailability, JobStatus};
use crate::route::Route;

/// Runs newest first: when, preview or import, counts (also while it runs) and
/// status. Each row opens its run. `flush` inside the card that frames it.
#[component]
pub(super) fn HistoryTable(
    jobs: Vec<JobStatus>,
    #[props(default)] flush: bool,
    #[props(default)] busy: bool,
) -> Element {
    let tr = crate::i18n::use_tr();
    rsx! {
        DataTable { flush, compact: true, busy,
            table {
                thead {
                    tr {
                        th { scope: "col", {tr.harvest_parity_when()} }
                        th { scope: "col", {tr.harvest_history_run()} }
                        th { scope: "col", class: "text-right", {tr.harvest_import_new()} }
                        th { scope: "col", class: "text-right", {tr.harvest_import_updated()} }
                        th { scope: "col", class: "text-right", {tr.harvest_import_errors()} }
                        th { scope: "col", {tr.harvest_parity_status()} }
                    }
                }
                tbody {
                    for job in jobs.iter() {
                        tr { key: "{job.id}", class: "row-link",
                            td { class: "text-mono whitespace-nowrap",
                                {
                                    // The latest few go without the year, which a narrow card can't fit.
                                    let format = if flush { "%d %b, %H:%M" } else { "%d %b %Y, %H:%M" };
                                    let date = local_time(job.created_at).format(format).to_string();
                                    // The row's one link: named by more than its date.
                                    let name = tr.harvest_history_open(date.clone(), presentation::run_label(job), status(tr, job).1);
                                    rsx! {
                                        Link { to: Route::HarvestRun { id: job.id }, class: "text-secondary", "data-testid": "run-{job.id}", aria_label: name,
                                            time { datetime: job.created_at.to_rfc3339(), "{date}" }
                                        }
                                    }
                                }
                            }
                            td {
                                "{presentation::run_label(job)}"
                                if job.source != Some(SourceKind::HarvestApi) {
                                    span { class: "text-xs text-faint ml-2", "{presentation::source_label(&job.kind)}" }
                                }
                            }
                            {
                                let totals = presentation::report(job).map(|report| presentation::totals(&report));
                                rsx! {
                                    Figure { value: totals.map(|totals| totals.created) }
                                    Figure { value: totals.map(|totals| totals.updated) }
                                    Figure { value: totals.map(|totals| totals.errored), error: true }
                                }
                            }
                            td { class: "whitespace-nowrap",
                                {
                                    let (variant, text) = status(tr, job);
                                    rsx! { Badge { variant, "{text}" } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The run's status and the `Badge` variant it shows with.
pub(super) fn status(tr: Tr, job: &JobStatus) -> (String, String) {
    let (variant, text) = match job.commit_availability {
        // Its row is the way to review and import it.
        CommitAvailability::Available => ("warning", tr.harvest_history_ready()),
        CommitAvailability::Committed => ("neutral", tr.harvest_history_imported()),
        CommitAvailability::NewerImport => ("neutral", tr.harvest_history_replaced()),
        _ => {
            let variant = match job.status.as_str() {
                "succeeded" => "success",
                "failed" => "danger",
                "running" => "info",
                _ => "neutral",
            };
            (variant, presentation::state_label(&job.status).into())
        }
    };
    (variant.into(), text)
}
