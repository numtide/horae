use std::cell::Cell;
use std::rc::Rc;

use chrono::{DateTime, Utc};
use dioxus::prelude::*;

use super::Fact;
use super::presentation;
use crate::components::badge::Badge;
use crate::components::confirm_dialog::{ConfirmDialog, ConfirmTone};
use crate::components::menu::{Menu, MenuDivider};
use crate::components::screen_state::{LoadError, Skeleton, error_line, is_refusal};
use crate::components::table::{DataTable, NameCell};
use crate::components::today::local_time;
use crate::i18n::{Tr, use_tr};
use crate::models::harvest_mirror::{
    DifferenceKind, MirrorDifference, MirrorNeed, MirrorPassReport, MirrorState, MirrorStatus,
    PassScope, PauseReason,
};
use crate::route::Route;
use crate::server_fns::mirror as server;

/// A clock skew above this is worth a warning: passes allow five minutes.
const SKEW_WARNING_SECS: i64 = 120;

/// What a confirmation is for.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    /// With a pass every so many seconds.
    TurnOn(u32),
    Pause,
    Resume,
    FullPass,
    Interval,
}

/// The mirror's status and controls in the Harvest section, for
/// administrators (spec 027, US4). Hidden from anyone else, and while the
/// mirror is off on a server that does not run it.
#[component]
pub(super) fn MirrorPanel(
    /// Read by the page, which depends on it too.
    status: Resource<Result<MirrorStatus, ServerFnError>>,
    /// The page is connecting, checking or doing anything else.
    acting: Signal<bool>,
    on_connect: EventHandler<()>,
    on_check: EventHandler<()>,
) -> Element {
    let tr = use_tr();
    let mut status = status;
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut notice = use_signal(|| None::<String>);
    let mut confirming = use_signal(|| None::<Change>);
    let mut minutes = use_signal(String::new);
    let mut invalid = use_signal(|| false);
    // Turned on, the panel moves to the top of the page, where it is another
    // instance: focus follows it there.
    let turned_on = use_hook(|| Rc::new(Cell::new(false)));
    use_drop({
        let turned_on = turned_on.clone();
        move || {
            if turned_on.get() {
                document::eval(
                    "requestAnimationFrame(() => document.getElementById('mirror-title')?.focus())",
                );
            }
        }
    });

    // `None` starts an incremental pass, which needs no confirmation.
    let run = use_callback(move |change: Option<Change>| {
        let secs = interval_secs(&minutes.peek());
        if change == Some(Change::Interval) && secs.is_none() {
            invalid.set(true);
            return;
        }
        confirming.set(None);
        let turned_on = turned_on.clone();
        spawn(async move {
            busy.set(true);
            error.set(None);
            notice.set(None);
            let result = match change {
                Some(Change::TurnOn(secs)) => {
                    server::enable_harvest_mirror(secs).await.map(|_| None)
                }
                Some(Change::Pause) => server::pause_harvest_mirror().await.map(|_| None),
                Some(Change::Resume) => server::resume_harvest_mirror().await.map(|_| None),
                Some(Change::Interval) => {
                    server::set_harvest_mirror_interval(secs.unwrap_or_default())
                        .await
                        .map(|_| None)
                }
                Some(Change::FullPass) => server::run_harvest_mirror_pass(PassScope::Full)
                    .await
                    .map(|_| Some(tr.harvest_mirror_pass_queued())),
                None => server::run_harvest_mirror_pass(PassScope::Incremental)
                    .await
                    .map(|_| Some(tr.harvest_mirror_pass_queued())),
            };
            busy.set(false);
            match result {
                Ok(message) => {
                    turned_on.set(matches!(change, Some(Change::TurnOn(_))));
                    notice.set(message);
                    status.restart();
                }
                Err(failure) => {
                    error.set(Some(
                        error_line(&failure).unwrap_or_else(|| tr.harvest_mirror_change_failed()),
                    ));
                    // Refused for something that changed since the page read it.
                    if matches!(change, Some(Change::TurnOn(_))) {
                        status.restart();
                    }
                }
            }
        });
    });
    let confirm = use_callback(move |_| {
        // Copied out first: `run` writes `confirming`, which a held read would block.
        let change = *confirming.peek();
        if change.is_some() {
            run.call(change);
        }
    });
    let dismiss = use_callback(move |_| confirming.set(None));
    let retry = use_callback(move |_| status.restart());
    let pending = !matches!(*status.state().read(), UseResourceState::Ready);

    let current = status.read();
    let mirror = match &*current {
        None => None,
        Some(Err(failure)) if is_refusal(failure) => return rsx! {},
        Some(Ok(mirror)) if mirror.state == MirrorState::Off && !mirror.server_switch => {
            return rsx! {};
        }
        Some(Ok(mirror)) => Some(mirror.clone()),
        Some(Err(failure)) => {
            let failure = failure.clone();
            return rsx! {
                section { class: "card p-0 overflow-hidden mt-6", aria_labelledby: "mirror-title",
                    h2 { id: "mirror-title", tabindex: "-1", class: "card-title m-0 px-6 py-4", {tr.harvest_mirror_title()} }
                    LoadError { error: failure, what: tr.harvest_mirror_what(), retry, pending, inset: true,
                        focus_on_recovery: "mirror-title", retry_id: "retry-mirror" }
                }
            };
        }
    };
    drop(current);
    let Some(mirror) = mirror else {
        return rsx! {
            section { class: "card p-0 overflow-hidden mt-6", aria_labelledby: "mirror-title",
                h2 { id: "mirror-title", tabindex: "-1", class: "card-title m-0 px-6 py-4", {tr.harvest_mirror_title()} }
                Skeleton { rows: 2, columns: 2, label: tr.harvest_mirror_loading() }
            }
        };
    };
    let busy_now = busy();
    let off = mirror.state == MirrorState::Off;
    let on = mirror.state == MirrorState::On;
    // This process's own switch: another replica may run passes it does not.
    let running = mirror.server_switch;
    let skew = mirror
        .clock_skew_secs
        .filter(|secs| secs.abs() > SKEW_WARNING_SECS);
    let (title, confirm_label) = match confirming() {
        Some(Change::TurnOn(_)) => (
            tr.harvest_mirror_turn_on_title(),
            tr.harvest_mirror_turn_on_confirm(),
        ),
        Some(Change::Resume) => (tr.harvest_mirror_resume_title(), tr.harvest_mirror_resume()),
        Some(Change::FullPass) => (
            tr.harvest_mirror_run_full_title(),
            tr.harvest_mirror_run_full(),
        ),
        Some(Change::Interval) => (
            tr.harvest_mirror_interval_title(),
            tr.harvest_mirror_save_interval(),
        ),
        Some(Change::Pause) | None => (tr.harvest_mirror_pause_title(), tr.harvest_mirror_pause()),
    };
    let interval = mirror.interval_secs / 60;
    let turn_on = Change::TurnOn(mirror.interval_secs.unsigned_abs());
    let needs = mirror.needs;

    rsx! {
        section { class: if off { "card p-0 overflow-hidden mt-6" } else { "card p-0 overflow-hidden" },
            aria_labelledby: "mirror-title", "data-testid": "mirror-panel",
            div { class: "flex items-center justify-between gap-3 flex-wrap px-6 py-4",
                div { class: "flex items-center gap-3 flex-wrap",
                    h2 { id: "mirror-title", tabindex: "-1", class: "card-title m-0", {tr.harvest_mirror_title()} }
                    span { class: "badge {state_tone(mirror.state, running)}", "data-testid": "mirror-state", {state_label(tr, mirror.state, running)} }
                }
                if off {
                    button { r#type: "button", class: "btn btn-secondary btn-sm", "data-testid": "mirror-turn-on".to_owned(),
                        disabled: busy_now || needs.is_some(),
                        onclick: move |_| confirming.set(Some(turn_on)), {tr.harvest_mirror_turn_on()} }
                } else {
                    div { class: "flex items-center gap-3",
                        if !on {
                            button { r#type: "button", class: "btn btn-secondary btn-sm", "data-testid": "mirror-resume".to_owned(),
                                disabled: busy_now || mirror.reconnect_required,
                                onclick: move |_| confirming.set(Some(Change::Resume)), {tr.harvest_mirror_resume()} }
                        }
                        Menu { id: "mirror-actions", label: tr.action_menu(), align_right: true,
                            aria_label: tr.harvest_mirror_actions_label(), busy: busy_now, disabled: busy_now,
                            // A pass queued here would wait for a server that runs passes.
                            if on && running {
                                button { r#type: "button", role: "menuitem", tabindex: "-1", class: "menu-item", "data-testid": "mirror-run".to_owned(),
                                    onclick: move |_| run.call(None), {tr.harvest_mirror_run()} }
                                button { r#type: "button", role: "menuitem", tabindex: "-1", class: "menu-item", "data-testid": "mirror-run-full".to_owned(),
                                    onclick: move |_| confirming.set(Some(Change::FullPass)), {tr.harvest_mirror_run_full()} }
                            }
                            button { r#type: "button", role: "menuitem", tabindex: "-1", class: "menu-item", "data-testid": "mirror-change-interval".to_owned(),
                                onclick: move |_| {
                                    minutes.set(interval.to_string());
                                    invalid.set(false);
                                    confirming.set(Some(Change::Interval));
                                },
                                {tr.harvest_mirror_change_interval()} }
                            if on {
                                MenuDivider {}
                                button { r#type: "button", role: "menuitem", tabindex: "-1", class: "menu-item", "data-testid": "mirror-pause".to_owned(),
                                    onclick: move |_| confirming.set(Some(Change::Pause)), {tr.harvest_mirror_pause()} }
                            }
                        }
                    }
                }
            }
            div { class: "fact-notices flex flex-col gap-3 px-6 pb-4",
                if !off && !running {
                    div { class: "alert alert-warning", role: "status", {tr.harvest_mirror_switch_off()} }
                }
                if let Some(until) = mirror.rate_limit_wait_until {
                    div { class: "alert alert-info", role: "status", {tr.harvest_mirror_rate_limit(when(until))} }
                }
                if let Some(secs) = skew {
                    div { class: "alert alert-warning", role: "status", "data-testid": "mirror-clock-skew",
                        {tr.harvest_mirror_clock_skew(secs.abs())}
                    }
                }
                if mirror.limited_access {
                    div { class: "alert alert-warning", role: "status", "data-testid": "mirror-limited-access", {tr.harvest_run_limited_access()} }
                }
                if let Some(message) = notice() {
                    div { class: "alert alert-success", role: "status", "{message}" }
                }
                if let Some(message) = error() {
                    div { class: "alert alert-danger", role: "alert", "{message}" }
                }
            }
            if off {
                dl { class: "fact-rows text-sm",
                    if let Some(need) = needs {
                        Fact { label: tr.harvest_needs(),
                            span { class: "flex items-center justify-end gap-3 flex-wrap",
                                span { "data-testid": "mirror-needs", {need_label(tr, need)} }
                                if need == MirrorNeed::Administrator {
                                    button { r#type: "button", class: "btn btn-secondary btn-sm", "data-testid": "mirror-reconnect".to_owned(), disabled: acting(),
                                        onclick: move |_| on_connect.call(()), {tr.harvest_reconnect_administrator()} }
                                } else if need == MirrorNeed::ConnectionCheck {
                                    button { r#type: "button", class: "btn btn-secondary btn-sm", "data-testid": "mirror-check".to_owned(), disabled: acting(),
                                        onclick: move |_| on_check.call(()), {tr.harvest_menu_check()} }
                                }
                            }
                        }
                    } else {
                        Fact { label: tr.harvest_mirror_interval_label(), {tr.harvest_mirror_interval(interval)} }
                    }
                }
            } else {
                Facts { mirror: mirror.clone() }
            }
            ConfirmDialog {
                id: "mirror-confirm",
                labelledby: "mirror-confirm-title",
                open: confirming().is_some(),
                title,
                confirm_label,
                tone: ConfirmTone::Neutral,
                busy: busy_now,
                on_confirm: confirm,
                on_dismiss: dismiss,
                match confirming() {
                    Some(Change::Interval) => rsx! {
                        form {
                            onsubmit: move |event| {
                                event.prevent_default();
                                confirm.call(());
                            },
                            label { class: "form-group m-0",
                                span { class: "form-label", {tr.harvest_mirror_interval_minutes_label()} }
                                input { class: "form-input", r#type: "number", min: 1, max: 60, step: 1, inputmode: "numeric",
                                    "data-testid": "mirror-interval".to_owned(),
                                    value: "{minutes}", oninput: move |event| minutes.set(event.value()) }
                            }
                            if invalid() {
                                p { class: "text-sm text-danger", role: "alert", {tr.harvest_mirror_interval_invalid()} }
                            }
                        }
                    },
                    Some(Change::TurnOn(_)) => rsx! {
                        p { {tr.harvest_mirror_turn_on_hint()} }
                        p { class: "m-0", {tr.harvest_mirror_turn_on_no_way_back()} }
                    },
                    Some(Change::Resume) => rsx! { p { class: "m-0", {tr.harvest_mirror_resume_hint()} } },
                    Some(Change::FullPass) => rsx! { p { class: "m-0", {tr.harvest_mirror_run_full_hint()} } },
                    Some(Change::Pause) | None => rsx! { p { class: "m-0", {tr.harvest_mirror_pause_hint()} } },
                }
            }
        }
        if !mirror.differences.is_empty() {
            Differences { rows: mirror.differences.clone() }
        }
    }
}

fn need_label(tr: Tr, need: MirrorNeed) -> String {
    match need {
        MirrorNeed::Connection | MirrorNeed::Reconnection => tr.harvest_needs_connection(),
        MirrorNeed::ConnectionCheck | MirrorNeed::Administrator => tr.harvest_needs_administrator(),
        MirrorNeed::Import => tr.harvest_needs_import(),
        MirrorNeed::ImportEnd => tr.harvest_needs_import_end(),
        MirrorNeed::ParityCheck => tr.harvest_needs_check(),
        MirrorNeed::Differences {
            unexplained: 0,
            new,
        } => tr.harvest_needs_new(new),
        MirrorNeed::Differences { unexplained, .. } => tr.harvest_needs_unexplained(unexplained),
    }
}

/// The figures of FR-024. A pass's counts by type are on the passes page.
#[component]
fn Facts(mirror: MirrorStatus) -> Element {
    let tr = use_tr();
    let last = mirror.last_pass.as_ref();
    let report = last.and_then(|pass| pass.report.as_ref());
    let last_at = last.and_then(|pass| {
        let started = pass.started_at?;
        Some(match pass.finished_at {
            Some(end) => format!(
                "{} · {}",
                when(started),
                clock((end - started).num_seconds())
            ),
            None => when(started),
        })
    });
    rsx! {
        dl { class: "fact-rows text-sm",
            if let Some(reason) = mirror.pause_reason {
                Fact { label: tr.harvest_mirror_state_paused(),
                    span { class: if mirror.reconnect_required { "text-danger" }, {pause_label(tr, reason)} }
                }
            }
            Fact { label: tr.harvest_mirror_last_pass_title(),
                span { class: "flex items-center justify-end gap-2 flex-wrap", "data-testid": "mirror-last-pass",
                    if let Some(pass) = last {
                        span { class: "text-mono", {last_at.unwrap_or_default()} }
                        Badge { variant: pass_tone(&pass.status), "{presentation::state_label(&pass.status)}" }
                    } else {
                        {tr.harvest_mirror_last_pass_none()}
                    }
                }
            }
            if let Some(report) = report {
                Fact { label: tr.harvest_mirror_changes(), span { class: "text-mono", {changes(tr, report)} } }
                if report.invoices_off {
                    Fact { label: tr.harvest_mirror_entity_invoice(),
                        span { "data-testid": "mirror-invoices-off", {tr.harvest_invoices_off()} }
                    }
                }
                if !report.drafts_removed.is_empty() || report.drafts_unchecked {
                    Fact { label: tr.harvest_mirror_drafts(),
                        if report.drafts_unchecked {
                            {tr.harvest_drafts_unchecked()}
                        } else {
                            {tr.harvest_drafts_removed(report.drafts_removed.len() as i64, report.drafts_removed.join(", "))}
                        }
                    }
                }
            }
            if let Some(failure) = mirror.recent_errors.first() {
                Fact { label: tr.harvest_mirror_last_error(),
                    span { "data-testid": "mirror-errors",
                        span { class: "text-mono text-faint", {when(failure.at)} }
                        " {failure.message}"
                    }
                }
            }
            if let Some(lag) = mirror.lag_secs {
                Fact { label: tr.harvest_mirror_lag_label(), span { class: "text-mono", "{clock(lag)}" } }
            }
            Fact { label: tr.harvest_mirror_next_pass_label(),
                if let Some(next) = mirror.next_pass_at {
                    span { class: "text-mono", {when(next)} }
                } else {
                    {tr.harvest_mirror_next_pass_none()}
                }
            }
            Fact { label: tr.harvest_mirror_interval_label(),
                span { "data-testid": "mirror-interval-value", {tr.harvest_mirror_interval(i64::from(mirror.interval_secs / 60))} }
            }
            if let Some(authority) = &mirror.authority {
                Fact { label: tr.harvest_mirror_authority_label(), "{authority.name}" }
            }
            Fact { label: tr.harvest_mirror_to_settle(), span { class: "text-mono", "{mirror.differences.len()}" } }
            Fact { label: tr.harvest_mirror_passes_title(),
                Link { to: Route::HarvestMirrorPasses {}, "data-testid": "all-passes", {tr.harvest_mirror_all_passes()} }
            }
        }
    }
}

/// What differs from Harvest that the mirror leaves to a person, because it
/// changes who can do what.
#[component]
fn Differences(rows: Vec<MirrorDifference>) -> Element {
    let tr = use_tr();
    rsx! {
        section { class: "card p-0 overflow-hidden mt-6", aria_labelledby: "mirror-differences-title", "data-testid": "mirror-differences",
            h2 { id: "mirror-differences-title", class: "card-title m-0 px-6 py-4", {tr.harvest_mirror_differences_title()} }
            DataTable { flush: true, compact: true,
                table {
                    thead {
                        tr {
                            th { scope: "col", {tr.harvest_parity_difference()} }
                            th { scope: "col", {tr.harvest_parity_side_harvest()} }
                            th { scope: "col", {tr.harvest_parity_side_horae()} }
                        }
                    }
                    tbody {
                        for row in rows {
                            {
                                let key = format!("{:?}-{:?}-{:?}", row.kind, row.person_id, row.project_id);
                                let kind = difference_label(tr, row.kind);
                                // A billing difference names no person.
                                let (name, detail) = match (row.person_name, row.project_name) {
                                    (Some(person), Some(project)) => (person, tr.harvest_mirror_difference_on(kind, project)),
                                    (Some(name), None) | (None, Some(name)) => (name, kind),
                                    (None, None) => (kind, String::new()),
                                };
                                rsx! {
                                    tr { key: "{key}",
                                        NameCell { secondary: rsx! { "{detail}" }, "{name}" }
                                        td { "{row.harvest_value}" }
                                        td { "{row.horae_value}" }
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

fn difference_label(tr: Tr, kind: DifferenceKind) -> String {
    match kind {
        DifferenceKind::Member => tr.harvest_mirror_difference_member(),
        DifferenceKind::Manager => tr.harvest_mirror_difference_manager(),
        DifferenceKind::Email => tr.harvest_mirror_difference_email(),
        DifferenceKind::Active => tr.harvest_mirror_difference_active(),
        DifferenceKind::Billing => tr.harvest_mirror_difference_billing(),
    }
}

/// A pass's new, updated and errored records over every type.
pub(super) fn pass_totals(report: &MirrorPassReport) -> (u64, u64, u64) {
    report
        .entities
        .iter()
        .fold((0, 0, 0), |(created, updated, errored), counts| {
            (
                created + counts.created,
                updated + counts.updated,
                errored + counts.errored,
            )
        })
}

fn changes(tr: Tr, report: &MirrorPassReport) -> String {
    let (created, updated, errored) = pass_totals(report);
    tr.harvest_mirror_changes_value(
        presentation::count(created),
        i64::try_from(errored).unwrap_or(i64::MAX),
        presentation::count(updated),
    )
}

pub(super) fn pass_tone(status: &str) -> &'static str {
    match status {
        "succeeded" => "success",
        "failed" => "danger",
        "running" => "info",
        _ => "neutral",
    }
}

/// Minutes typed into the interval field as seconds, 1 to 60 minutes.
fn interval_secs(minutes: &str) -> Option<u32> {
    minutes
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|minutes| (1..=60).contains(minutes))
        .map(|minutes| minutes * 60)
}

/// Seconds as `H:MM:SS`.
fn clock(secs: i64) -> String {
    let secs = secs.max(0);
    format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

pub(super) fn when(at: DateTime<Utc>) -> String {
    local_time(at).format("%d %b %Y, %H:%M").to_string()
}

fn state_label(tr: Tr, state: MirrorState, running: bool) -> String {
    match state {
        MirrorState::On if !running => tr.harvest_mirror_state_on_not_running(),
        MirrorState::On => tr.harvest_mirror_state_on(),
        MirrorState::Paused => tr.harvest_mirror_state_paused(),
        MirrorState::Off => tr.harvest_mirror_state_off(),
    }
}

fn state_tone(state: MirrorState, running: bool) -> &'static str {
    match state {
        MirrorState::On if running => "badge-success",
        MirrorState::On => "badge-warning",
        MirrorState::Paused => "badge-warning",
        MirrorState::Off => "badge-neutral",
    }
}

fn pause_label(tr: Tr, reason: PauseReason) -> String {
    match reason {
        PauseReason::Administrator => tr.harvest_mirror_paused_administrator(),
        PauseReason::ConnectionRefused => tr.harvest_mirror_paused_connection(),
        PauseReason::AuthorityLost => tr.harvest_mirror_paused_authority(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interval_takes_whole_minutes_from_one_to_sixty() {
        assert_eq!(interval_secs(" 5 "), Some(300));
        assert_eq!(interval_secs("60"), Some(3600));
        assert_eq!(interval_secs("0"), None);
        assert_eq!(interval_secs("61"), None);
        assert_eq!(interval_secs("1.5"), None);
    }

    #[test]
    fn clock_shows_hours_minutes_and_seconds() {
        assert_eq!(clock(3725), "1:02:05");
        assert_eq!(clock(-4), "0:00:00");
    }
}
