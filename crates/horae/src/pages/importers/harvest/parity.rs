//! The parity page: whether the mirror can be turned on and, if not, what
//! differs and how much is at stake (spec 027, contracts/parity.md).

use dioxus::prelude::*;
use uuid::Uuid;

use super::pause;
use crate::components::back_link::BackLink;
use crate::components::badge::Badge;
use crate::components::button::{Button, ButtonVariant};
use crate::components::card::MetricCard;
use crate::components::menu::{Menu, MenuDivider, MenuItem};
use crate::components::page_header::PageHeader;
use crate::components::screen_state::{EmptyState, LoadError, Skeleton, error_line};
use crate::components::today::local_time;
use crate::i18n::use_tr;
use crate::models::harvest_parity::{
    ParityDifferences, ParityMonths, ParityOverview, ParityRunSummary,
};
use crate::route::Route;
use crate::server_fns;

#[path = "parity/differences.rs"]
mod differences;
#[path = "parity/sections.rs"]
mod sections;
#[path = "parity/summary.rs"]
mod summary;
#[path = "parity/text.rs"]
mod text;

use differences::Differences;
use sections::{Checks, Explained, NotCopied};
pub(super) use summary::ParitySummary;
// For the router's test of where the records' links lead.
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use text::link_path;
use text::{Stage, Verdict, download_href};

const TITLE_ID: &str = "parity-title";

/// A run's differences, kept with the run they belong to.
type Found = Option<(Uuid, Result<ParityDifferences, ServerFnError>)>;

#[component]
pub fn HarvestParity() -> Element {
    let tr = use_tr();
    let mut overview = use_signal(|| None::<Result<ParityOverview, ServerFnError>>);
    // Bumped to read again after an action.
    let mut follow = use_signal(|| 0_u64);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    // The job a start queued, until it ends.
    let mut waiting = use_signal(|| None::<Uuid>);
    // The check opened from the list; none shows the latest completed one.
    let mut selected = use_signal(|| None::<Uuid>);
    // The last read failed; what is shown is from before it.
    let mut stale = use_signal(|| false);
    let mut starting = use_signal(|| false);

    let _poll = use_resource(move || {
        follow();
        async move {
            loop {
                let current = server_fns::harvest_parity_overview().await;
                // What is on screen stays through a read that fails, which is
                // tried again; only a refusal replaces it.
                let failed = matches!(&current, Err(error) if !text::refused(error))
                    && matches!(&*overview.peek(), Some(Ok(_)));
                if *stale.peek() != failed {
                    stale.set(failed);
                }
                if failed {
                    pause().await;
                    continue;
                }
                let checking = matches!(&current, Ok(current) if current.checking);
                let changed = match (&*overview.peek(), &current) {
                    (Some(Ok(before)), Ok(now)) => before != now,
                    _ => true,
                };
                let job = *waiting.peek();
                // A job can fail before it stores a run; its status says why.
                let unstored = job.filter(
                    |job| matches!(&current, Ok(o) if !o.runs.iter().any(|run| run.job_id == *job)),
                );
                if changed {
                    overview.set(Some(current));
                }
                if checking {
                    pause().await;
                    continue;
                }
                waiting.set(None);
                if let Some(job) = unstored
                    && let Ok(Some(status)) = server_fns::get_harvest_import_job(job).await
                {
                    error.set(status.last_error);
                }
                return;
            }
        }
    });
    let shown = use_memo(move || match &*overview.read() {
        Some(Ok(overview)) => text::shown_run(overview, selected()).map(|run| run.id),
        _ => None,
    });
    let mut differences = use_resource(move || {
        let run = shown();
        async move {
            let run = run?;
            Some((run, server_fns::harvest_parity_differences(run).await))
        }
    });

    let toasts = crate::components::toast::use_toast();
    let run = use_callback(move |months: ParityMonths| {
        spawn(async move {
            if *busy.peek() {
                return;
            }
            busy.set(true);
            starting.set(true);
            error.set(None);
            match server_fns::run_harvest_parity(months).await {
                Ok(job) => {
                    toasts.success(tr.harvest_parity_started_toast());
                    waiting.set(Some(job));
                    selected.set(None);
                    follow += 1;
                }
                Err(failure) => error.set(Some(
                    error_line(&failure).unwrap_or_else(|| failure.to_string()),
                )),
            }
            starting.set(false);
            busy.set(false);
        });
    });
    let schedule = use_callback(move |enabled: bool| {
        spawn(async move {
            if *busy.peek() {
                return;
            }
            busy.set(true);
            error.set(None);
            // A time set from the CLI is kept.
            let at = match &*overview.peek() {
                Some(Ok(overview)) => text::nightly_time(overview).to_owned(),
                _ => text::NIGHTLY_AT.to_owned(),
            };
            match server_fns::set_harvest_parity_schedule(enabled, at).await {
                Ok(_) => {
                    toasts.success(if enabled {
                        tr.harvest_parity_nightly_on_toast()
                    } else {
                        tr.harvest_parity_nightly_off_toast()
                    });
                    follow += 1;
                }
                Err(failure) => error.set(Some(
                    error_line(&failure).unwrap_or_else(|| failure.to_string()),
                )),
            }
            busy.set(false);
        });
    });
    let retry = use_callback(move |_: ()| follow += 1);
    let retry_differences = use_callback(move |_: ()| differences.restart());
    let select = use_callback(move |id: Uuid| {
        selected.set(Some(id));
        document::eval(&format!("document.getElementById('{TITLE_ID}')?.focus()"));
    });

    let current = overview.read();
    let content = match &*current {
        None => rsx! {
            PageHeader { title: tr.harvest_parity_title(), title_id: TITLE_ID }
            Skeleton { label: tr.harvest_parity_loading() }
        },
        Some(Err(failure)) => rsx! {
            PageHeader { title: tr.harvest_parity_title(), title_id: TITLE_ID }
            LoadError { error: failure.clone(), what: tr.harvest_parity_what(), retry,
                focus_on_recovery: TITLE_ID, retry_id: "parity-retry",
            }
        },
        Some(Ok(overview)) => {
            let found: Found = differences.read().clone().flatten();
            rsx! {
                Loaded {
                    overview: overview.clone(),
                    run: text::shown_run(overview, selected()).cloned(),
                    found: found.filter(|(id, _)| Some(*id) == shown()).map(|(_, found)| found.map_err(FoundError)),
                    busy: busy(), starting: starting(), stale: stale(), error: error(), waiting: waiting().is_some(),
                    on_run: run, on_schedule: schedule, on_select: select, on_retry: retry_differences,
                }
            }
        }
    };
    rsx! {
        div { class: "himp-page min-w-0", "data-testid": "parity-page",
            BackLink { to: Route::HarvestOverview { outcome: Default::default() }, label: tr.harvest_parity_back() }
            {content}
        }
    }
}

/// A failed read as a prop: two compare equal when they read the same.
#[derive(Clone, Debug)]
struct FoundError(ServerFnError);

impl PartialEq for FoundError {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_string() == other.0.to_string()
    }
}

#[component]
fn Loaded(
    overview: ParityOverview,
    /// The check whose results are shown.
    run: Option<ParityRunSummary>,
    /// Its differences; `None` while they load.
    found: Option<Result<ParityDifferences, FoundError>>,
    busy: bool,
    /// A check is being started.
    starting: bool,
    /// The last read failed and is being tried again.
    stale: bool,
    error: Option<String>,
    /// A check was started here and has not ended.
    waiting: bool,
    on_run: Callback<ParityMonths>,
    on_schedule: Callback<bool>,
    on_select: Callback<Uuid>,
    on_retry: Callback<()>,
) -> Element {
    let tr = use_tr();
    let checking = overview.checking || waiting;
    let verdict = if waiting {
        Verdict::Checking
    } else {
        Verdict::of(&overview)
    };
    let failed = (verdict == Verdict::Failed)
        .then(|| overview.runs.first())
        .flatten();
    let nightly = overview
        .schedule
        .as_ref()
        .filter(|schedule| schedule.enabled);
    let nightly_on = nightly.is_some();
    let nightly_label = match nightly {
        Some(schedule) => tr.harvest_parity_nightly_on(schedule.local_time.clone()),
        None => tr.harvest_parity_nightly_off(),
    };
    // A clean check that is not enough: it did not cover every month.
    let nothing_left = matches!(verdict, Verdict::NotReady)
        && text::shown_run(&overview, None).is_some_and(text::clean);
    // The menu offers the check the main action does not run.
    let months = text::months_to_run(&overview);
    let (other, other_id) = match months {
        ParityMonths::All => (ParityMonths::Nightly, "parity-run-nightly"),
        ParityMonths::Nightly => (ParityMonths::All, "parity-run-all"),
    };
    let run_label = |months| match months {
        ParityMonths::All => tr.harvest_parity_run_all(),
        ParityMonths::Nightly => tr.harvest_parity_run(),
    };
    let label = if starting {
        tr.harvest_parity_starting()
    } else if checking {
        tr.harvest_parity_checking()
    } else {
        run_label(months)
    };
    let running = overview
        .runs
        .first()
        .filter(|run| checking && run.status == "running");
    let run_main = use_callback(move |_| on_run.call(months));
    // A failed check is tried again whole: over the months it was to compare.
    let failed_months = failed.map(|run| run.months_mode).unwrap_or_default();
    let run_again = use_callback(move |_| on_run.call(failed_months));
    let run_other = use_callback(move |_| on_run.call(other));
    let toggle_nightly = use_callback(move |_| on_schedule.call(!nightly_on));
    let disabled = busy || checking;
    let actions = overview.ready.then(|| {
        rsx! {
            Button { label, disabled, onclick: run_main, "data-testid": "parity-run" }
            Menu { id: "parity-actions", label: tr.action_menu(), align_right: true, trigger_class: "text-sm py-3 px-5", busy,
                MenuItem { id: other_id, disabled, onclick: run_other, {run_label(other)} }
                MenuItem { id: "parity-nightly", disabled: busy, onclick: toggle_nightly,
                    span { class: "flex items-center justify-between gap-4 w-full",
                        {tr.harvest_parity_nightly()}
                        Badge { variant: if nightly_on { "success" } else { "neutral" }, "{nightly_label}" }
                    }
                }
                if let Some(run) = &run {
                    MenuDivider {}
                    a { role: "menuitem", tabindex: "-1", class: "menu-item", href: download_href(run), download: "",
                        {tr.harvest_parity_download()}
                    }
                }
            }
        }
    });
    rsx! {
        PageHeader { title: tr.harvest_parity_title(), title_id: TITLE_ID,
            meta: rsx! {
                span { role: "status", "data-testid": "parity-verdict",
                    Badge { variant: verdict.tone(), {tr.harvest_parity_verdict(verdict.key())} }
                }
                if nothing_left {
                    Badge { variant: "neutral", {tr.harvest_parity_all_months_unchecked()} }
                }
            },
            actions,
        }
        if checking {
            Progress { stage: Stage::of(running) }
            if let Some(running) = running {
                RunningFacts { run: running.clone() }
            }
        }
        if stale {
            div { class: "alert alert-warning mb-6", role: "status", "data-testid": "parity-stale", {tr.harvest_parity_stale()} }
        }
        if let Some(message) = error {
            div { class: "alert alert-danger mb-6", role: "alert", "{message}" }
        }
        if let Some(failed) = failed {
            div { class: "alert alert-danger mb-6 flex items-center justify-between gap-4 flex-wrap", role: "alert", "data-testid": "parity-error",
                span { class: "wrap-anywhere", {failed.error.clone().unwrap_or_default()} }
                if overview.ready {
                    Button { variant: ButtonVariant::Secondary, small: true, label: tr.harvest_parity_try_again(),
                        disabled, onclick: run_again, "data-testid": "parity-try-again",
                    }
                }
            }
        }
        match &run {
            None if checking => rsx! {},
            // Only checks that failed: the error and the list say it.
            None if !overview.runs.is_empty() => rsx! {},
            None if overview.ready => rsx! {
                EmptyState { icon: "history", title: tr.harvest_parity_empty() }
            },
            None => rsx! {
                EmptyState { icon: "import", title: tr.harvest_parity_import_first(),
                    actions: rsx! {
                        Link { to: Route::HarvestOverview { outcome: Default::default() }, class: "btn btn-secondary", {tr.harvest_parity_go_to_import()} }
                    },
                }
            },
            Some(run) => rsx! {
                if checking {
                    p { class: "text-sm text-secondary mt-0 mb-2",
                        {tr.harvest_parity_previous(local_time(run.started_at).format(text::WHEN).to_string())}
                    }
                } else {
                    Facts { run: run.clone(), failed_at: failed.map(|run| run.started_at) }
                }
                Metrics { run: run.clone(), runs: overview.runs.clone(), found: found.as_ref().and_then(|found| found.as_ref().ok()).filter(|found| !text::gone(run, found)).cloned() }
                for id in [run.id] {
                    Differences { key: "{id}", run: run.clone(), found: found.clone().map(|found| found.map(|found| found.groups)), busy: checking, on_retry }
                }
                if let Some(Ok(found)) = &found {
                    Explained { rows: text::explained(run, found) }
                }
            },
        }
        if !overview.runs.is_empty() {
            Checks { runs: overview.runs.clone(), shown: run.as_ref().map(|run| run.id), on_select }
        }
        if let Some(run) = &run {
            NotCopied { run: run.clone() }
        }
    }
}

/// What the running check is doing, and how far it has got when it can tell.
#[component]
fn Progress(stage: Stage) -> Element {
    let tr = use_tr();
    rsx! {
        div { class: "mb-4", "data-testid": "parity-progress",
            div { class: "flex items-center justify-between gap-4 mb-2 text-sm",
                span { id: "parity-stage", {tr.harvest_parity_stage(stage.key())} }
                if let Stage::Reports { read, total } = stage {
                    span { class: "text-mono text-secondary whitespace-nowrap", {tr.harvest_parity_progress(read, total)} }
                }
            }
            if let Stage::Reports { read, total } = stage {
                progress { class: "himp-bar", max: "{total}", value: "{read}", aria_labelledby: "parity-stage" }
            } else {
                progress { class: "himp-bar", aria_labelledby: "parity-stage" }
            }
        }
    }
}

/// When the running check started and the data it compares.
#[component]
fn RunningFacts(run: ParityRunSummary) -> Element {
    let tr = use_tr();
    let when = |at| local_time(at).format(text::WHEN).to_string();
    rsx! {
        dl { class: "flex flex-wrap gap-4 text-sm mt-0 mb-6", aria_label: tr.harvest_parity_facts_label(),
            Fact { label: tr.harvest_parity_started(), value: when(run.started_at) }
            if let Some(at) = run.snapshot_at {
                Fact { label: tr.harvest_parity_snapshot(), value: when(at) }
            }
        }
    }
}

/// When the shown check ran and what it compared.
#[component]
fn Facts(run: ParityRunSummary, failed_at: Option<chrono::DateTime<chrono::Utc>>) -> Element {
    let tr = use_tr();
    let when = |at| local_time(at).format(text::WHEN).to_string();
    let rounding = tr.harvest_parity_rounding_value(run.harvest_rounding, run.horae_rounding);
    rsx! {
        dl { class: "flex flex-wrap gap-4 text-sm mt-0 mb-6", aria_label: tr.harvest_parity_facts_label(),
            if let Some(at) = failed_at {
                Fact { label: tr.harvest_parity_failed_at(), value: when(at) }
            }
            Fact { label: tr.harvest_parity_checked(), value: when(run.started_at) }
            if let Some(at) = run.snapshot_at {
                Fact { label: tr.harvest_parity_snapshot(), value: when(at) }
            }
            Fact { label: tr.harvest_parity_rounding(), value: rounding }
        }
    }
}

#[component]
fn Fact(label: String, value: String) -> Element {
    rsx! {
        div { class: "flex gap-2",
            dt { class: "text-secondary", "{label}" }
            dd { class: "m-0 text-mono", "{value}" }
        }
    }
}

/// The check in four figures. With nothing different, what is at stake gives
/// way to how solid that is.
#[component]
fn Metrics(
    run: ParityRunSummary,
    runs: Vec<ParityRunSummary>,
    found: Option<ParityDifferences>,
) -> Element {
    let tr = use_tr();
    let (delta, direction) = match text::previous(&runs, &run) {
        Some(previous) if previous.unexplained != run.unexplained => {
            let change = run.unexplained - previous.unexplained;
            let date = local_time(previous.started_at)
                .format(text::DAY)
                .to_string();
            let sign = if change > 0 { "+" } else { "−" };
            (
                tr.harvest_parity_since_check(format!("{sign}{}", change.abs()), date),
                if change > 0 { "down" } else { "up" },
            )
        }
        _ => (String::new(), ""),
    };
    let impact = found.map(|found| found.impact);
    rsx! {
        section { class: "parity-metrics mb-6", aria_label: tr.harvest_parity_summary_label(), "data-testid": "parity-metrics",
            MetricCard { label: tr.harvest_parity_unexplained(), value: text::count(run.unexplained.into()), delta, direction }
            MetricCard { label: tr.harvest_parity_new(), value: text::count(run.pending.into()) }
            if text::clean(&run) {
                MetricCard { label: tr.harvest_parity_clean_checks(), value: text::count(text::clean_checks(&runs, &run)) }
                MetricCard { label: tr.harvest_parity_compared(), value: text::count(text::compared(&run)) }
            } else {
                MetricCard { label: tr.harvest_parity_hours_off(),
                    value: impact.as_ref().map_or_else(|| text::NONE.to_owned(), |impact| text::hours(impact.minutes)),
                }
                AmountOff { amounts: impact.map(|impact| impact.amounts).unwrap_or_default() }
            }
        }
    }
}

/// The largest currency's amount, with any others under it.
#[component]
fn AmountOff(amounts: Vec<crate::models::harvest_parity::ParityAmount>) -> Element {
    let tr = use_tr();
    let Some((first, others)) = amounts.split_first() else {
        return rsx! { MetricCard { label: tr.harvest_parity_amount_off(), value: text::NONE } };
    };
    rsx! {
        MetricCard {
            label: tr.harvest_parity_amount_off_in(first.currency.clone()),
            value: text::money(first.cents),
            delta: text::amounts(others),
        }
    }
}
