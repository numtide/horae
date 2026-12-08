use dioxus::prelude::*;

use super::text::{self, Verdict};
use crate::components::badge::Badge;
use crate::components::today::local_time;
use crate::i18n::use_tr;
use crate::route::Route;
use crate::server_fns;

/// Parity on the Harvest page, above the mirror it decides: the verdict and
/// its figures, with the way to the rest.
#[component]
pub fn ParitySummary() -> Element {
    let tr = use_tr();
    let read = use_resource(|| async move {
        let overview = server_fns::harvest_parity_overview().await.ok()?;
        let impact = match text::shown_run(&overview, None) {
            Some(run) => server_fns::harvest_parity_differences(run.id)
                .await
                .ok()
                .filter(|found| !text::gone(run, found))
                .map(|found| found.impact),
            None => None,
        };
        Some((overview, impact))
    });
    let current = read.read();
    // Out of the way of the import until it is known, as the mirror is.
    let Some(Some((overview, impact))) = &*current else {
        return rsx! {};
    };
    let verdict = Verdict::of(overview);
    let run = text::shown_run(overview, None);
    rsx! {
        section { class: "card mt-6 flex flex-col gap-4", aria_labelledby: "parity-summary-title", "data-testid": "parity-summary",
            div { class: "flex items-center justify-between gap-3 flex-wrap",
                div { class: "flex items-center gap-3 flex-wrap",
                    h2 { id: "parity-summary-title", class: "card-title m-0", {tr.harvest_parity_title()} }
                    Badge { variant: verdict.tone(), {tr.harvest_parity_verdict(verdict.key())} }
                }
                Link { to: Route::HarvestParity {}, class: "text-sm", "data-testid": "open-parity", {tr.harvest_parity_open()} }
            }
            if let Some(run) = run {
                dl { class: "mirror-facts text-sm",
                    dt { {tr.harvest_parity_unexplained()} }
                    dd { class: if run.unexplained > 0 { "text-mono text-danger" } else { "text-mono" }, {text::count(run.unexplained.into())} }
                    dt { {tr.harvest_parity_new()} }
                    dd { class: "text-mono", {text::count(run.pending.into())} }
                    if let Some(impact) = impact {
                        dt { {tr.harvest_parity_hours_off()} }
                        dd { class: "text-mono", {text::hours(impact.minutes)} }
                        dt { {tr.harvest_parity_amount_off()} }
                        dd { class: "text-mono", {text::or_none(text::amounts(&impact.amounts))} }
                    }
                    dt { {tr.harvest_parity_last_check()} }
                    dd { class: "text-mono", {local_time(run.started_at).format(text::WHEN).to_string()} }
                }
            }
        }
    }
}
