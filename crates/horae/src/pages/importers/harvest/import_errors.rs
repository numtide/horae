use dioxus::prelude::*;
use uuid::Uuid;

use super::{entity_label, presentation};
use crate::components::screen_state::{LoadError, Skeleton};
use crate::components::table::DataTable;
use crate::i18n::use_tr;
use crate::models::ErrorGroup;
use crate::route::Route;
use crate::server_fns;

/// What a finished run could not import, one row per problem. The run's own
/// page lists the records. Keyed by the run: its report no longer changes.
#[component]
pub(super) fn ImportErrors(id: Uuid) -> Element {
    let tr = use_tr();
    let mut summary = use_resource(move || server_fns::harvest_import_error_summary(id));
    let retry = use_callback(move |_| summary.restart());
    let pending = !matches!(*summary.state().read(), UseResourceState::Ready);
    rsx! {
        section { class: "card p-0 overflow-hidden mt-6", aria_labelledby: "import-errors-title", "data-testid": "import-errors",
            div { class: "flex items-center justify-between gap-3 flex-wrap px-6 py-4",
                h2 { id: "import-errors-title", tabindex: "-1", class: "card-title m-0", {tr.harvest_errors_title()} }
                a { class: "text-sm", href: format!("/api/import/harvest/jobs/{id}/errors"), {tr.harvest_errors_download()} }
            }
            match &*summary.read() {
                None => rsx! { Skeleton { rows: 2, columns: 3, label: tr.harvest_errors_loading() } },
                Some(Err(error)) => rsx! {
                    LoadError { error: error.clone(), what: tr.harvest_errors_what(), retry, pending, inset: true,
                        focus_on_recovery: "import-errors-title", retry_id: "retry-import-errors" }
                },
                Some(Ok(summary)) => rsx! {
                    DataTable { flush: true, compact: true,
                        table {
                            thead {
                                tr {
                                    th { scope: "col", {tr.harvest_errors_error()} }
                                    th { scope: "col", {tr.harvest_errors_type()} }
                                    th { scope: "col", class: "text-right", {tr.harvest_import_records()} }
                                }
                            }
                            tbody {
                                for (index, group) in summary.groups.iter().enumerate() {
                                    tr { key: "{index}", class: "row-link",
                                        td { Link { to: Route::HarvestRun { id }, "{name(group)}" } }
                                        td { class: "whitespace-nowrap", "{entity_label(group.entity)}" }
                                        td { class: "text-right text-mono", "{presentation::count(group.count)}" }
                                    }
                                }
                                if summary.omitted_errors > 0 {
                                    tr {
                                        td { colspan: 2, class: "text-secondary", {tr.harvest_errors_other()} }
                                        td { class: "text-right text-mono", "{presentation::count(summary.omitted_errors)}" }
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

fn name(group: &ErrorGroup) -> String {
    match (group.entry_kind, group.kind) {
        (Some(kind), _) => presentation::entry_kind_text(kind).0.to_owned(),
        (None, Some(kind)) => presentation::person_kind_label(kind).to_owned(),
        (None, None) => group.reason.clone(),
    }
}
