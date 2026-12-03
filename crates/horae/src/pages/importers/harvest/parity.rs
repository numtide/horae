use dioxus::prelude::*;

use super::pause;
use crate::components::screen_state::{EmptyState, ErrorState, Loading};
use crate::components::table::DataTable;
use crate::i18n::{Tr, use_tr};
use crate::models::harvest_parity::{LayerCounts, ParityMonths, ParityOverview, ParityRunSummary};
use crate::server_fns;

/// The nightly time a schedule is turned on with; changed from the CLI.
const NIGHTLY_AT: &str = "02:30";

/// The parity check in the Harvest section: run it, turn the nightly run on
/// or off, and read the latest results with their CSV (spec 027, US5). It
/// works without the mirror, on the last import's data.
#[component]
pub fn ParityPanel() -> Element {
    let tr = use_tr();
    let mut overview = use_signal(|| None::<Result<ParityOverview, String>>);
    // Bumped to read again after an action.
    let mut follow = use_signal(|| 0_u64);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    // The job a start queued, followed until it ends.
    let mut waiting = use_signal(|| None::<uuid::Uuid>);

    let _poll = use_resource(move || {
        follow();
        async move {
            loop {
                let current = server_fns::harvest_parity_overview()
                    .await
                    .map_err(|e| e.to_string());
                let running = matches!(&current, Ok(o) if o.runs.first().is_some_and(|run| run.status == "running"));
                let loaded = current.is_ok();
                if overview.peek().as_ref() != Some(&current) {
                    overview.set(Some(current));
                }
                let job = *waiting.peek();
                let ended = match job {
                    // A job can fail before it stores a run; its status says so.
                    Some(job) => match server_fns::get_harvest_import_job(job).await {
                        Ok(Some(status)) if status.is_active() => false,
                        Ok(Some(status)) => {
                            if status.status != "succeeded" {
                                error.set(status.last_error);
                            }
                            true
                        }
                        _ => true,
                    },
                    None => !running,
                };
                if ended && loaded {
                    if job.is_some() {
                        waiting.set(None);
                        follow += 1;
                    }
                    return;
                }
                pause().await;
            }
        }
    });

    let run = use_callback(move |_: ()| {
        spawn(async move {
            if *busy.peek() {
                return;
            }
            busy.set(true);
            error.set(None);
            match server_fns::run_harvest_parity(ParityMonths::Nightly).await {
                Ok(job) => {
                    waiting.set(Some(job));
                    follow += 1;
                }
                Err(e) => error.set(Some(e.to_string())),
            }
            busy.set(false);
        });
    });
    let toasts = crate::components::toast::use_toast();
    let schedule = use_callback(move |enabled: bool| {
        spawn(async move {
            if *busy.peek() {
                return;
            }
            busy.set(true);
            error.set(None);
            match server_fns::set_harvest_parity_schedule(enabled, NIGHTLY_AT.to_owned()).await {
                Ok(_) => {
                    toasts.success(if enabled {
                        tr.harvest_parity_nightly_on_toast()
                    } else {
                        tr.harvest_parity_nightly_off_toast()
                    });
                }
                Err(e) => error.set(Some(e.to_string())),
            }
            busy.set(false);
            follow += 1;
        });
    });
    let retry = use_callback(move |_| follow += 1);

    let running = waiting().is_some()
        || matches!(&*overview.read(), Some(Ok(o)) if o.runs.first().is_some_and(|run| run.status == "running"));
    rsx! {
        section { class: "card flex flex-col gap-4 mt-6", aria_labelledby: "parity-title", "data-testid": "parity-panel",
            div { class: "flex items-center justify-between gap-3 flex-wrap",
                h2 { id: "parity-title", tabindex: "-1", class: "card-title m-0", {tr.harvest_parity_title()} }
                if let Some(Ok(o)) = &*overview.read() {
                    if o.ready {
                        button { r#type: "button", class: "btn btn-primary", "data-testid": "parity-run",
                            disabled: busy() || running, onclick: move |_| run.call(()),
                            if running { {tr.harvest_parity_checking()} } else if busy() { {tr.harvest_parity_starting()} } else { {tr.harvest_parity_run()} }
                        }
                    }
                }
            }
            p { class: "text-sm text-secondary m-0", {tr.harvest_parity_hint()} }
            match &*overview.read() {
                None => rsx! { Loading { label: tr.harvest_parity_loading() } },
                Some(Err(_)) => rsx! {
                    ErrorState { title: tr.harvest_parity_failed(), body: crate::components::screen_state::LOAD_FAILED,
                        retry_id: "parity-retry", onretry: retry, focus_on_recovery: "parity-title", inset: true,
                    }
                },
                Some(Ok(o)) => rsx! {
                    if !o.ready {
                        p { class: "text-sm m-0", "data-testid": "parity-not-ready", {tr.harvest_parity_not_ready()} }
                    }
                    Schedule { overview: o.clone(), busy: busy(), on_change: schedule }
                    match o.days_since_unexplained {
                        Some(days) => rsx! { p { class: "text-sm m-0", {tr.harvest_parity_days_since(days)} } },
                        None if !o.runs.is_empty() => rsx! { p { class: "text-sm m-0", {tr.harvest_parity_never_unexplained()} } },
                        None => rsx! {},
                    }
                    match o.runs.split_first() {
                        None => rsx! { EmptyState { icon: "import", title: tr.harvest_parity_empty(), inset: true } },
                        Some((latest, earlier)) => rsx! {
                            LatestRun { run: latest.clone() }
                            if !earlier.is_empty() {
                                h3 { class: "text-sm font-semibold m-0", {tr.harvest_parity_history()} }
                                ul { class: "flex flex-col gap-2 m-0 p-0", "data-testid": "parity-history",
                                    for run in earlier.iter().cloned() {
                                        EarlierRun { key: "{run.id}", run }
                                    }
                                }
                            }
                        },
                    }
                },
            }
            if let Some(message) = error() {
                div { class: "alert alert-danger", role: "alert", "{message}" }
            }
        }
    }
}

#[component]
fn Schedule(overview: ParityOverview, busy: bool, on_change: Callback<bool>) -> Element {
    let tr = use_tr();
    let on = overview
        .schedule
        .as_ref()
        .filter(|schedule| schedule.enabled);
    rsx! {
        div { class: "flex items-center gap-3 flex-wrap", "data-testid": "parity-schedule",
            span { class: "text-sm",
                {
                    match on {
                        Some(schedule) => tr.harvest_parity_nightly_on(schedule.local_time.clone()),
                        None => tr.harvest_parity_nightly_off(),
                    }
                }
            }
            if on.is_some() {
                button { r#type: "button", class: "btn btn-secondary btn-sm", "data-testid": "parity-schedule-off",
                    disabled: busy, onclick: move |_| on_change.call(false),
                    {tr.harvest_parity_turn_off()}
                }
            } else if overview.ready {
                button { r#type: "button", class: "btn btn-secondary btn-sm", "data-testid": "parity-schedule-on",
                    disabled: busy, onclick: move |_| on_change.call(true),
                    {tr.harvest_parity_turn_on()}
                }
            }
        }
    }
}

fn when(at: chrono::DateTime<chrono::Utc>) -> String {
    at.format("%d %b %Y, %H:%M UTC").to_string()
}

fn download_href(run: &ParityRunSummary) -> String {
    format!("/api/import/harvest/parity/{}/findings.csv", run.id)
}

fn layer_name(tr: Tr, layer: &str) -> String {
    match layer {
        "records" => tr.harvest_parity_layer_records(),
        "totals" => tr.harvest_parity_layer_totals(),
        "operations" => tr.harvest_parity_layer_operations(),
        _ => tr.harvest_parity_layer_invoices(),
    }
}

#[component]
fn LatestRun(run: ParityRunSummary) -> Element {
    let tr = use_tr();
    let date = when(run.started_at);
    rsx! {
        div { class: "flex flex-col gap-3", "data-testid": "parity-latest",
            div { class: "flex items-center gap-3 flex-wrap",
                span { class: if run.status == "succeeded" { "badge badge-success" } else if run.status == "running" { "badge badge-neutral" } else { "badge badge-danger" },
                    {tr.harvest_parity_status(run.status.clone())}
                }
                time { class: "text-sm text-secondary", datetime: run.started_at.to_rfc3339(), "{date}" }
                if run.status != "running" {
                    a { class: "text-sm", href: download_href(&run), download: "", "data-testid": "parity-download",
                        aria_label: tr.harvest_parity_download_label(date.clone()),
                        {tr.harvest_parity_download()}
                    }
                }
            }
            if let Some(at) = run.snapshot_at {
                p { class: "text-sm text-secondary m-0", {tr.harvest_parity_snapshot(when(at))} }
            }
            if let Some(message) = &run.error {
                div { class: "alert alert-danger", role: "alert", {tr.harvest_parity_run_failed(message.clone())} }
            }
            if run.status == "succeeded" || run.status == "partial" {
                div { class: "flex gap-3 flex-wrap",
                    span { class: if run.unexplained > 0 { "badge badge-danger" } else { "badge badge-success" }, "data-testid": "parity-unexplained",
                        {tr.harvest_parity_unexplained(i64::from(run.unexplained))}
                    }
                    span { class: "badge badge-neutral", "data-testid": "parity-pending",
                        {tr.harvest_parity_pending(i64::from(run.pending))}
                    }
                }
                Counts { run: run.clone() }
                if run.counts.get("invoices").is_some_and(|counts| counts.not_applicable) {
                    p { class: "text-sm text-secondary m-0", "data-testid": "parity-invoices-off",
                        {tr.harvest_invoices_off()}
                    }
                }
                p { class: "text-sm text-secondary m-0",
                    {tr.harvest_parity_rounding(run.harvest_rounding.clone(), run.horae_rounding.clone())}
                }
                if let Some(skipped) = run.counts.get("operations").map(|counts| counts.skipped).filter(|&skipped| skipped > 0) {
                    p { class: "text-sm text-secondary m-0", "data-testid": "parity-skipped",
                        {tr.harvest_parity_skipped(skipped)}
                    }
                }
                if !run.not_imported.is_empty() {
                    h3 { class: "text-sm font-semibold m-0", {tr.harvest_parity_not_imported_title()} }
                    ul { class: "text-sm m-0", "data-testid": "parity-not-imported",
                        for field in run.not_imported.iter() {
                            li { key: "{field.entity}-{field.field}",
                                {tr.harvest_parity_not_imported_row(field.records, field.entity.clone(), field.field.clone())}
                                if field.changes_amount {
                                    {" "}
                                    span { class: "badge badge-warning", {tr.harvest_parity_changes_amount()} }
                                }
                            }
                        }
                    }
                }
                for expense in run.expenses_excluded.iter() {
                    p { key: "{expense.from}-{expense.currency}", class: "text-sm text-secondary m-0",
                        {tr.harvest_parity_expenses(horae_core::money::format_cents(expense.cents, &expense.currency), expense.from.to_string(), expense.to.to_string())}
                    }
                }
            }
        }
    }
}

/// Known results under rules that explain a difference, or (`not_compared`)
/// under rules that say the pair was not compared yet: in flight, stale.
fn known(counts: &LayerCounts, not_compared: bool) -> i64 {
    const NOT_COMPARED: [&str; 3] = ["in_flight", "stale", "deletion_pending"];
    counts
        .known
        .iter()
        .filter(|(rule, _)| NOT_COMPARED.contains(&rule.as_str()) == not_compared)
        .map(|(_, count)| count)
        .sum()
}

#[component]
fn Counts(run: ParityRunSummary) -> Element {
    let tr = use_tr();
    rsx! {
        DataTable { compact: true, label: tr.harvest_parity_counts_label(),
            table { aria_label: tr.harvest_parity_counts_label(),
                thead {
                    tr {
                        th { scope: "col", {tr.harvest_parity_layer()} }
                        th { scope: "col", class: "text-right", {tr.harvest_parity_equal()} }
                        th { scope: "col", class: "text-right", {tr.harvest_parity_missing()} }
                        th { scope: "col", class: "text-right", {tr.harvest_parity_extra()} }
                        th { scope: "col", class: "text-right", {tr.harvest_parity_different()} }
                        th { scope: "col", class: "text-right", {tr.harvest_parity_refused()} }
                        th { scope: "col", class: "text-right", {tr.harvest_parity_explained()} }
                        th { scope: "col", class: "text-right", {tr.harvest_parity_not_compared()} }
                    }
                }
                tbody {
                    for (layer, counts) in run.counts.iter().filter(|(_, counts)| !counts.not_applicable) {
                        tr { key: "{layer}",
                            th { scope: "row", class: "font-normal", {layer_name(tr, layer)} }
                            td { class: "text-right text-mono", "{counts.equal}" }
                            td { class: "text-right text-mono", "{counts.missing_in_horae}" }
                            td { class: "text-right text-mono", "{counts.extra_in_horae}" }
                            td { class: "text-right text-mono", "{counts.different}" }
                            td { class: "text-right text-mono", {counts.refused.to_string()} }
                            td { class: "text-right text-mono", {known(counts, false).to_string()} }
                            td { class: "text-right text-mono", {known(counts, true).to_string()} }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn EarlierRun(run: ParityRunSummary) -> Element {
    let tr = use_tr();
    let date = when(run.started_at);
    rsx! {
        li { class: "flex items-center gap-3 flex-wrap text-sm",
            time { datetime: run.started_at.to_rfc3339(), "{date}" }
            span { {tr.harvest_parity_status(run.status.clone())} }
            if run.status == "succeeded" || run.status == "partial" {
                span { {tr.harvest_parity_unexplained(i64::from(run.unexplained))} }
                a { href: download_href(&run), download: "", aria_label: tr.harvest_parity_download_label(date.clone()),
                    {tr.harvest_parity_download()}
                }
            }
        }
    }
}
