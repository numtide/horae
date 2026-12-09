use dioxus::prelude::*;

use super::import_card::Figure;
use super::mirror::{pass_tone, pass_totals, when};
use super::presentation;
use crate::components::back_link::BackLink;
use crate::components::badge::Badge;
use crate::components::page_header::PageHeader;
use crate::components::screen_state::{EmptyState, LoadError, Skeleton};
use crate::components::table::DataTable;
use crate::i18n::{Tr, use_tr};
use crate::models::JobStatus;
use crate::models::harvest_mirror::{MirrorEntity, MirrorPassReport, PassScope};
use crate::route::Route;
use crate::server_fns;

const KIND: &str = "harvest_mirror_pass";
const LIMIT: i64 = 50;

/// The mirror's latest passes, and the last one's counts by type of record
/// (spec 027, FR-024).
#[component]
pub fn HarvestMirrorPasses() -> Element {
    let tr = use_tr();
    let mut passes = use_resource(|| {
        server_fns::list_harvest_import_jobs(None, Some(LIMIT), Some(vec![KIND.to_owned()]))
    });
    let retry = use_callback(move |_| passes.restart());
    let pending = !matches!(*passes.state().read(), UseResourceState::Ready);
    rsx! {
        div { class: "himp-page min-w-0",
            BackLink { to: Route::HarvestOverview { outcome: Default::default() }, label: tr.harvest_parity_back() }
            PageHeader { title: tr.harvest_mirror_passes_title(), title_id: "mirror-passes-title" }
            match &*passes.read() {
                None => rsx! { Skeleton { rows: 5, columns: 6, label: tr.harvest_mirror_passes_loading() } },
                Some(Err(error)) => rsx! {
                    LoadError { error: error.clone(), what: tr.harvest_mirror_passes_what(), retry, pending,
                        focus_on_recovery: "mirror-passes-title", retry_id: "retry-passes" }
                },
                Some(Ok(jobs)) if jobs.is_empty() => rsx! {
                    EmptyState { icon: "import", title: tr.harvest_mirror_last_pass_none() }
                },
                Some(Ok(jobs)) => rsx! {
                    if let Some(report) = jobs.iter().find_map(report) {
                        LastPass { report }
                    }
                    Passes { jobs: jobs.clone() }
                },
            }
        }
    }
}

/// What a pass reported. One that found the mirror off or paused read nothing.
fn report(job: &JobStatus) -> Option<MirrorPassReport> {
    job.report
        .clone()
        .and_then(|value| serde_json::from_value::<MirrorPassReport>(value).ok())
        .filter(|report| report.idle.is_none())
}

#[component]
fn Passes(jobs: Vec<JobStatus>) -> Element {
    let tr = use_tr();
    rsx! {
        DataTable { compact: true, label: tr.harvest_mirror_passes_title(),
            table {
                thead {
                    tr {
                        th { scope: "col", {tr.harvest_parity_when()} }
                        th { scope: "col", {tr.harvest_mirror_scope()} }
                        th { scope: "col", class: "text-right", {tr.harvest_import_new()} }
                        th { scope: "col", class: "text-right", {tr.harvest_import_updated()} }
                        th { scope: "col", class: "text-right", {tr.harvest_import_errors()} }
                        th { scope: "col", {tr.harvest_parity_status()} }
                    }
                }
                tbody {
                    for job in jobs {
                        {
                            let report = report(&job);
                            let totals = report.as_ref().map(pass_totals);
                            let scope = report.map(|report| match report.scope {
                                PassScope::Full => tr.harvest_mirror_scope_full(),
                                PassScope::Incremental => tr.harvest_mirror_scope_changes(),
                            });
                            rsx! {
                                tr { key: "{job.id}",
                                    td { class: "text-mono whitespace-nowrap", {when(job.created_at)} }
                                    td { {scope.unwrap_or_default()} }
                                    Figure { value: totals.map(|totals| totals.0) }
                                    Figure { value: totals.map(|totals| totals.1) }
                                    Figure { value: totals.map(|totals| totals.2), error: true }
                                    td {
                                        Badge { variant: pass_tone(&job.status), "{presentation::state_label(&job.status)}" }
                                        if let Some(reason) = job.last_error.as_ref().filter(|_| job.status == "failed") {
                                            p { class: "text-xs text-secondary m-0 mt-1", "{reason}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn LastPass(report: MirrorPassReport) -> Element {
    let tr = use_tr();
    rsx! {
        section { class: "card p-0 overflow-hidden mb-6", aria_labelledby: "last-pass-title",
            h2 { id: "last-pass-title", class: "card-title m-0 px-6 py-4", {tr.harvest_mirror_last_pass_title()} }
            DataTable { flush: true, compact: true, label: tr.harvest_mirror_last_pass_title(),
                table {
                    thead {
                        tr {
                            th { scope: "col", {tr.harvest_import_records()} }
                            th { scope: "col", class: "text-right", {tr.harvest_import_new()} }
                            th { scope: "col", class: "text-right", {tr.harvest_import_updated()} }
                            th { scope: "col", class: "text-right", {tr.harvest_mirror_skipped()} }
                            th { scope: "col", class: "text-right", {tr.harvest_mirror_unsupported()} }
                            th { scope: "col", class: "text-right", {tr.harvest_import_errors()} }
                        }
                    }
                    tbody {
                        for counts in report.entities {
                            tr { key: "{counts.entity.as_str()}",
                                th { scope: "row", {entity_label(tr, counts.entity)} }
                                Figure { value: counts.created }
                                Figure { value: counts.updated }
                                Figure { value: counts.skipped }
                                Figure { value: counts.unsupported }
                                Figure { value: counts.errored, error: true }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn entity_label(tr: Tr, entity: MirrorEntity) -> String {
    match entity {
        MirrorEntity::Person => tr.harvest_mirror_entity_person(),
        MirrorEntity::Client => tr.harvest_mirror_entity_client(),
        MirrorEntity::Project => tr.harvest_mirror_entity_project(),
        MirrorEntity::Task => tr.harvest_mirror_entity_task(),
        MirrorEntity::TaskAssignment => tr.harvest_mirror_entity_task_assignment(),
        MirrorEntity::UserAssignment => tr.harvest_mirror_entity_user_assignment(),
        MirrorEntity::Invoice => tr.harvest_mirror_entity_invoice(),
        MirrorEntity::TimeEntry => tr.harvest_mirror_entity_time_entry(),
        MirrorEntity::Expense => tr.harvest_mirror_entity_expense(),
        MirrorEntity::Estimate => tr.harvest_mirror_entity_estimate(),
    }
}
