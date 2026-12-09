use dioxus::prelude::*;

use super::super::{Fact, pause};
use super::text::{self, Stage, Verdict};
use crate::components::badge::Badge;
use crate::components::screen_state::{LoadError, Skeleton, error_line};
use crate::components::today::local_time;
use crate::i18n::use_tr;
use crate::models::harvest_parity::{ParityImpact, ParityMonths, ParityOverview};
use crate::route::Route;
use crate::server_fns;

type Read = Result<(ParityOverview, Option<ParityImpact>), ServerFnError>;

async fn read() -> Read {
    let overview = server_fns::harvest_parity_overview().await?;
    let impact = match text::shown_run(&overview, None) {
        Some(run) => server_fns::harvest_parity_differences(run.id)
            .await
            .ok()
            .filter(|found| !text::gone(run, found))
            .map(|found| found.impact),
        None => None,
    };
    Ok((overview, impact))
}

/// Parity on the Harvest page: the verdict and its figures, what it needs
/// when there is none, and the way to the rest.
#[component]
pub fn ParitySummary(
    /// Bumped when an import ends, which changes what can be checked.
    refresh: Signal<u64>,
    /// A check ended, which changes whether the mirror can be turned on.
    on_checked: EventHandler<()>,
) -> Element {
    let tr = use_tr();
    let mut current = use_signal(|| None::<Read>);
    let mut follow = use_signal(|| 0_u64);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut stale = use_signal(|| false);
    let _poll = use_resource(move || {
        follow();
        refresh();
        async move {
            let mut was_checking = false;
            loop {
                let now = read().await;
                // One failed read says nothing of a check under way.
                let keep = matches!(&now, Err(failure) if !text::refused(failure))
                    && matches!(&*current.peek(), Some(Ok((overview, _))) if overview.checking);
                if *stale.peek() != keep {
                    stale.set(keep);
                }
                if keep {
                    was_checking = true;
                    pause().await;
                    continue;
                }
                let checking = matches!(&now, Ok((overview, _)) if overview.checking);
                let same = matches!((&*current.peek(), &now), (Some(Ok(before)), Ok(now)) if before == now);
                if !same {
                    current.set(Some(now));
                }
                if !checking {
                    if was_checking {
                        on_checked.call(());
                    }
                    return;
                }
                was_checking = true;
                pause().await;
            }
        }
    });
    let retry = use_callback(move |_| follow += 1);
    let check = use_callback(move |_: MouseEvent| {
        spawn(async move {
            if *busy.peek() {
                return;
            }
            busy.set(true);
            error.set(None);
            if let Err(failure) = server_fns::run_harvest_parity(ParityMonths::All).await {
                error.set(Some(
                    error_line(&failure).unwrap_or_else(|| tr.harvest_parity_start_failed()),
                ));
            }
            busy.set(false);
            follow += 1;
        });
    });

    let shown = current.read();
    let overview = match &*shown {
        Some(Ok((overview, _))) => Some(overview),
        _ => None,
    };
    let verdict = overview.map(Verdict::of);
    rsx! {
        section { class: "card p-0 overflow-hidden mt-6", aria_labelledby: "parity-summary-title", "data-testid": "parity-summary",
            div { class: "flex items-center justify-between gap-3 flex-wrap px-6 py-4",
                div { class: "flex items-center gap-3 flex-wrap",
                    h2 { id: "parity-summary-title", tabindex: "-1", class: "card-title m-0", {tr.harvest_parity_title()} }
                    if let Some(verdict) = verdict {
                        Badge { variant: verdict.tone(), {tr.harvest_parity_verdict(verdict.key())} }
                    }
                }
                match verdict {
                    Some(Verdict::NoCheck) => rsx! {
                        button { r#type: "button", class: "btn btn-secondary btn-sm", "data-testid": "run-parity".to_owned(),
                            disabled: busy(), onclick: check, {tr.harvest_parity_run()}
                        }
                    },
                    Some(Verdict::Unavailable) | None => rsx! {},
                    Some(_) => rsx! {
                        Link { to: Route::HarvestParity {}, class: "text-sm", "data-testid": "open-parity", {tr.harvest_parity_open()} }
                    },
                }
            }
            if let Some(message) = error() {
                div { class: "px-6 pb-4",
                    div { class: "alert alert-danger m-0", role: "alert", "{message}" }
                }
            }
            if stale() {
                div { class: "px-6 pb-4",
                    div { class: "alert alert-warning m-0", role: "status", {tr.harvest_parity_stale()} }
                }
            }
            match &*shown {
                None => rsx! { Skeleton { rows: 3, columns: 2, label: tr.harvest_parity_loading() } },
                Some(Err(failure)) => rsx! {
                    LoadError { error: failure.clone(), what: tr.harvest_parity_what(), retry, inset: true,
                        focus_on_recovery: "parity-summary-title", retry_id: "retry-parity-summary" }
                },
                Some(Ok((overview, impact))) => rsx! {
                    Figures { overview: overview.clone(), impact: impact.clone() }
                },
            }
        }
    }
}

#[component]
fn Figures(overview: ParityOverview, impact: Option<ParityImpact>) -> Element {
    let tr = use_tr();
    let verdict = Verdict::of(&overview);
    let when = |at| local_time(at).format(text::WHEN).to_string();
    let latest = overview.runs.first();
    // The check under way, which has no run until it starts.
    let running = latest.filter(|run| run.status == "running");
    let finished = text::shown_run(&overview, None);
    rsx! {
        dl { class: "fact-rows text-sm",
            match verdict {
                Verdict::Unavailable => rsx! {
                    Fact { label: tr.harvest_needs(), {tr.harvest_needs_import()} }
                },
                Verdict::NoCheck => rsx! {
                    Fact { label: tr.harvest_parity_last_check(), span { class: "text-faint", {text::NONE} } }
                },
                Verdict::Checking => rsx! {
                    Fact { label: tr.harvest_parity_status(),
                        if let Stage::Reports { read, total } = Stage::of(running) {
                            span { class: "text-mono", {tr.harvest_parity_progress(read.to_string(), total.to_string())} }
                        } else {
                            {tr.harvest_parity_stage(Stage::of(running).key())}
                        }
                    }
                    if let Some(run) = running {
                        Fact { label: tr.harvest_parity_started(), span { class: "text-mono", {when(run.started_at)} } }
                    }
                },
                Verdict::Failed => rsx! {
                    if let Some(run) = latest {
                        if let Some(reason) = &run.error {
                            Fact { label: tr.harvest_parity_error(), "{reason}" }
                        }
                        Fact { label: tr.harvest_parity_last_check(), span { class: "text-mono", {when(run.started_at)} } }
                    }
                    if let Some(run) = finished {
                        Fact { label: tr.harvest_parity_last_finished(), span { class: "text-mono", {when(run.started_at)} } }
                    }
                },
                Verdict::Ready | Verdict::NotReady => rsx! {
                    if let Some(run) = finished {
                        Fact { label: tr.harvest_parity_unexplained(),
                            span { class: if run.unexplained > 0 { "text-mono text-danger" } else { "text-mono" }, {text::count(run.unexplained.into())} }
                        }
                        Fact { label: tr.harvest_parity_new(), span { class: "text-mono", {text::count(run.pending.into())} } }
                        if let Some(impact) = &impact {
                            Fact { label: tr.harvest_parity_hours_off(), span { class: "text-mono", {text::hours(impact.minutes)} } }
                            Fact { label: tr.harvest_parity_amount_off(), span { class: "text-mono", {text::or_none(text::amounts(&impact.amounts))} } }
                        }
                        Fact { label: tr.harvest_parity_last_check(), span { class: "text-mono", {when(run.started_at)} } }
                    }
                },
            }
        }
    }
}
