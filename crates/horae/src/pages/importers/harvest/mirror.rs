use chrono::{DateTime, Utc};
use dioxus::prelude::*;

use super::presentation;
use crate::components::confirm_dialog::{ConfirmDialog, ConfirmTone};
use crate::components::screen_state::error_line;
use crate::components::table::DataTable;
use crate::components::today::local_time;
use crate::i18n::{Tr, use_tr};
use crate::models::harvest_mirror::{
    DifferenceKind, MirrorDifference, MirrorEntity, MirrorState, MirrorStatus, PassScope,
    PauseReason,
};
use crate::server_fns::mirror as server;

/// A clock skew above this is worth a warning: passes allow five minutes.
const SKEW_WARNING_SECS: i64 = 120;

/// What a confirmation is for.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    Pause,
    Resume,
    FullPass,
}

/// The mirror's status and controls in the Harvest section, for
/// administrators (spec 027, US4). Hidden from anyone else, and while the
/// mirror is off on a server that does not run it.
#[component]
pub(super) fn MirrorPanel(
    /// Read by the page, which depends on it too.
    status: Resource<Result<MirrorStatus, ServerFnError>>,
) -> Element {
    let tr = use_tr();
    let mut status = status;
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut notice = use_signal(|| None::<String>);
    let mut confirming = use_signal(|| None::<Change>);
    let mut minutes = use_signal(String::new);

    let run = use_callback(move |change: Option<Change>| {
        confirming.set(None);
        spawn(async move {
            busy.set(true);
            error.set(None);
            notice.set(None);
            let result = match change {
                Some(Change::Pause) => server::pause_harvest_mirror().await.map(|_| None),
                Some(Change::Resume) => server::resume_harvest_mirror().await.map(|_| None),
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
                    notice.set(message);
                    status.restart();
                }
                Err(failure) => error.set(Some(
                    error_line(&failure).unwrap_or_else(|| tr.harvest_mirror_failed()),
                )),
            }
        });
    });
    let save_interval = use_callback(move |_| {
        let Some(secs) = interval_secs(&minutes.peek()) else {
            error.set(Some(tr.harvest_mirror_interval_invalid()));
            return;
        };
        spawn(async move {
            busy.set(true);
            error.set(None);
            notice.set(None);
            let result = server::set_harvest_mirror_interval(secs).await;
            busy.set(false);
            match result {
                Ok(_) => {
                    minutes.set(String::new());
                    status.restart();
                }
                Err(failure) => error.set(Some(
                    error_line(&failure).unwrap_or_else(|| tr.harvest_mirror_failed()),
                )),
            }
        });
    });
    let confirm = use_callback(move |_| {
        // Copied out first: `run` writes `confirming`, which a held read would block.
        let change = *confirming.peek();
        run.call(change);
    });
    let dismiss = use_callback(move |_| confirming.set(None));

    let current = status.read();
    let mirror = match &*current {
        // Until it is known to apply, and for anyone it does not (not an
        // administrator, or the request failed), the panel stays out of the
        // way of the import above, which is what the page is for.
        None | Some(Err(_)) => return rsx! {},
        Some(Ok(mirror)) if mirror.state == MirrorState::Off && !mirror.server_switch => {
            return rsx! {};
        }
        Some(Ok(mirror)) => mirror.clone(),
    };
    drop(current);
    let busy_now = busy();
    let on = mirror.state == MirrorState::On;
    // This process's own switch: another replica may run passes it does not.
    let running = mirror.server_switch;
    let paused = mirror.state == MirrorState::Paused;
    let confirm_body = match confirming() {
        Some(Change::Resume) => tr.harvest_mirror_resume_hint(),
        Some(Change::FullPass) => tr.harvest_mirror_run_full_hint(),
        _ => tr.harvest_mirror_pause_hint(),
    };

    rsx! {
        section { class: "card mt-6 flex flex-col gap-4", aria_labelledby: "mirror-title", "data-testid": "mirror-panel",
            div { class: "flex items-center justify-between gap-3 flex-wrap",
                h2 { id: "mirror-title", tabindex: "-1", class: "card-title m-0", {tr.harvest_mirror_title()} }
                span { class: "badge {state_tone(mirror.state, running)}", "data-testid": "mirror-state", {state_label(tr, mirror.state, running)} }
            }
            if let Some(reason) = mirror.pause_reason {
                p { class: "text-sm text-secondary m-0", {pause_label(tr, reason)} }
            }
            if mirror.state == MirrorState::Off {
                p { class: "text-sm text-secondary m-0", {tr.harvest_mirror_off_hint()} }
            } else if !running {
                div { class: "alert alert-warning", role: "status", {tr.harvest_mirror_switch_off()} }
            }
            if mirror.state != MirrorState::Off {
                Facts { mirror: mirror.clone() }
                div { class: "flex gap-3 items-center flex-wrap",
                    // A pass queued here would wait for a server that runs passes.
                    if on && running {
                        button { r#type: "button", class: "btn btn-primary", "data-testid": "mirror-run", disabled: busy_now,
                            onclick: move |_| run.call(None), {tr.harvest_mirror_run()} }
                        button { r#type: "button", class: "btn btn-secondary", "data-testid": "mirror-run-full", disabled: busy_now,
                            onclick: move |_| confirming.set(Some(Change::FullPass)), {tr.harvest_mirror_run_full()} }
                    }
                    if on {
                        button { r#type: "button", class: "btn btn-secondary", "data-testid": "mirror-pause", disabled: busy_now,
                            onclick: move |_| confirming.set(Some(Change::Pause)), {tr.harvest_mirror_pause()} }
                    }
                    if paused {
                        button { r#type: "button", class: "btn btn-secondary", "data-testid": "mirror-resume",
                            disabled: busy_now || mirror.reconnect_required,
                            onclick: move |_| confirming.set(Some(Change::Resume)), {tr.harvest_mirror_resume()} }
                    }
                }
                form { class: "flex gap-3 items-end flex-wrap", "data-testid": "mirror-interval-form",
                    onsubmit: move |event| {
                        event.prevent_default();
                        save_interval.call(());
                    },
                    label { class: "form-group m-0",
                        span { class: "form-label", {tr.harvest_mirror_interval_minutes_label()} }
                        input { class: "form-input", r#type: "number", min: 1, max: 60, step: 1, inputmode: "numeric",
                            "data-testid": "mirror-interval",
                            placeholder: "{mirror.interval_secs / 60}",
                            value: "{minutes}", oninput: move |event| minutes.set(event.value()) }
                    }
                    button { r#type: "submit", class: "btn btn-secondary", disabled: busy_now || minutes.read().trim().is_empty(),
                        {tr.harvest_mirror_save_interval()} }
                }
            }
            if let Some(message) = notice() {
                div { class: "alert alert-success", role: "status", "{message}" }
            }
            if let Some(message) = error() {
                div { class: "alert alert-danger", role: "alert", "{message}" }
            }
            ConfirmDialog {
                id: "mirror-confirm",
                labelledby: "mirror-confirm-title",
                open: confirming().is_some(),
                title: match confirming() {
                    Some(Change::Resume) => tr.harvest_mirror_resume_title(),
                    Some(Change::FullPass) => tr.harvest_mirror_run_full_title(),
                    _ => tr.harvest_mirror_pause_title(),
                },
                confirm_label: match confirming() {
                    Some(Change::Resume) => tr.harvest_mirror_resume(),
                    Some(Change::FullPass) => tr.harvest_mirror_run_full(),
                    _ => tr.harvest_mirror_pause(),
                },
                tone: ConfirmTone::Neutral,
                busy: busy_now,
                on_confirm: confirm,
                on_dismiss: dismiss,
                p { class: "m-0", "{confirm_body}" }
            }
        }
    }
}

/// The figures of FR-024: interval, authority, lag, next pass, the last
/// pass with its counts, waits, recent errors and what is left to settle.
#[component]
fn Facts(mirror: MirrorStatus) -> Element {
    let tr = use_tr();
    let interval = tr.harvest_mirror_interval(i64::from(mirror.interval_secs / 60));
    let next = mirror
        .next_pass_at
        .map_or_else(|| tr.harvest_mirror_next_pass_none(), when);
    let skew = mirror
        .clock_skew_secs
        .filter(|secs| secs.abs() > SKEW_WARNING_SECS);
    let last = mirror.last_pass.clone();
    rsx! {
        dl { class: "mirror-facts text-sm",
            dt { {tr.harvest_mirror_interval_label()} }
            dd { "data-testid": "mirror-interval-value", "{interval}" }
            if let Some(authority) = &mirror.authority {
                dt { {tr.harvest_mirror_authority_label()} }
                dd { "{authority.name}" }
            }
            if let Some(lag) = mirror.lag_secs {
                dt { {tr.harvest_mirror_lag_label()} }
                dd { class: "text-mono", "{clock(lag)}" }
            }
            dt { {tr.harvest_mirror_next_pass_label()} }
            dd { "{next}" }
        }
        if let Some(until) = mirror.rate_limit_wait_until {
            div { class: "alert alert-info", role: "status", {tr.harvest_mirror_rate_limit(when(until))} }
        }
        if let Some(secs) = skew {
            div { class: "alert alert-warning", role: "status", "data-testid": "mirror-clock-skew",
                {tr.harvest_mirror_clock_skew(secs.abs())}
            }
        }
        h3 { class: "text-sm font-semibold m-0", {tr.harvest_mirror_last_pass_title()} }
        match last {
            None => rsx! { p { class: "text-sm text-secondary m-0", {tr.harvest_mirror_last_pass_none()} } },
            Some(pass) => {
                let started = pass.started_at.map(when).unwrap_or_default();
                let took = match (pass.started_at, pass.finished_at) {
                    (Some(start), Some(end)) => clock((end - start).num_seconds()),
                    _ => String::new(),
                };
                let outcome = presentation::state_label(&pass.status);
                rsx! {
                    p { class: "text-sm m-0", "data-testid": "mirror-last-pass",
                        {tr.harvest_mirror_last_pass_summary(took, started, outcome)}
                    }
                    if pass.report.as_ref().is_some_and(|report| report.invoices_off) {
                        p { class: "text-sm text-secondary m-0", "data-testid": "mirror-invoices-off",
                            {tr.harvest_invoices_off()}
                        }
                    }
                    if let Some(report) = pass.report.as_ref().filter(|report| !report.drafts_removed.is_empty()) {
                        p { class: "text-sm text-secondary m-0",
                            {tr.harvest_drafts_removed(report.drafts_removed.len() as i64, report.drafts_removed.join(", "))}
                        }
                    }
                    if pass.report.as_ref().is_some_and(|report| report.drafts_unchecked) {
                        p { class: "text-sm text-secondary m-0", {tr.harvest_drafts_unchecked()} }
                    }
                    if let Some(report) = pass.report {
                        DataTable { label: tr.harvest_mirror_last_pass_title(), compact: true,
                            table {
                                thead {
                                    tr {
                                        th { scope: "col", {tr.harvest_mirror_entity_label()} }
                                        th { scope: "col", class: "text-right", {tr.harvest_mirror_created()} }
                                        th { scope: "col", class: "text-right", {tr.harvest_mirror_updated()} }
                                        th { scope: "col", class: "text-right", {tr.harvest_mirror_skipped()} }
                                        th { scope: "col", class: "text-right", {tr.harvest_mirror_unsupported()} }
                                        th { scope: "col", class: "text-right", {tr.harvest_mirror_errored()} }
                                    }
                                }
                                tbody {
                                    for counts in report.entities {
                                        tr { key: "{counts.entity.as_str()}",
                                            th { scope: "row", {entity_label(tr, counts.entity)} }
                                            td { class: "text-right text-mono", "{counts.created}" }
                                            td { class: "text-right text-mono", "{counts.updated}" }
                                            td { class: "text-right text-mono", "{counts.skipped}" }
                                            td { class: "text-right text-mono", "{counts.unsupported}" }
                                            td { class: "text-right text-mono", "{counts.errored}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        h3 { class: "text-sm font-semibold m-0", {tr.harvest_mirror_errors_title()} }
        if mirror.recent_errors.is_empty() {
            p { class: "text-sm text-secondary m-0", {tr.harvest_mirror_errors_none()} }
        } else {
            ul { class: "mirror-errors text-sm", "data-testid": "mirror-errors",
                for failure in mirror.recent_errors {
                    li { key: "{failure.job_id}", class: "flex gap-2",
                        span { class: "text-mono text-faint", "{when(failure.at)}" }
                        span { "{failure.message}" }
                    }
                }
            }
        }
        h3 { class: "text-sm font-semibold m-0", {tr.harvest_mirror_differences_title()} }
        p { class: "text-sm text-secondary m-0", {tr.harvest_mirror_differences_hint()} }
        if mirror.differences.is_empty() {
            p { class: "text-sm text-secondary m-0", {tr.harvest_mirror_differences_none()} }
        } else {
            for kind in [DifferenceKind::Member, DifferenceKind::Manager, DifferenceKind::Email, DifferenceKind::Active, DifferenceKind::Billing] {
                Differences { key: "{kind:?}", kind, rows: mirror.differences.iter().filter(|row| row.kind == kind).cloned().collect::<Vec<_>>() }
            }
        }
    }
}

/// One kind of difference, with its count.
#[component]
fn Differences(kind: DifferenceKind, rows: Vec<MirrorDifference>) -> Element {
    let tr = use_tr();
    if rows.is_empty() {
        return rsx! {};
    }
    let kind_label = match kind {
        DifferenceKind::Member => tr.harvest_mirror_difference_member(),
        DifferenceKind::Manager => tr.harvest_mirror_difference_manager(),
        DifferenceKind::Email => tr.harvest_mirror_difference_email(),
        DifferenceKind::Active => tr.harvest_mirror_difference_active(),
        DifferenceKind::Billing => tr.harvest_mirror_difference_billing(),
    };
    let title = tr.harvest_mirror_difference_group(rows.len() as i64, kind_label);
    let lines: Vec<(String, String)> = rows
        .into_iter()
        .map(|row| {
            let key = format!("{:?}-{:?}", row.person_id, row.project_id);
            let line = match (row.person_name, row.project_name) {
                // A billing difference names no person.
                (None, Some(project)) => tr.harvest_mirror_difference_billing_row(
                    row.harvest_value,
                    row.horae_value,
                    project,
                ),
                (person, Some(project)) => tr.harvest_mirror_difference_project_row(
                    row.harvest_value,
                    row.horae_value,
                    person,
                    project,
                ),
                (person, None) => {
                    tr.harvest_mirror_difference_row(row.harvest_value, row.horae_value, person)
                }
            };
            (key, line)
        })
        .collect();
    rsx! {
        h4 { class: "text-sm m-0", "{title}" }
        ul { class: "text-sm",
            for (key, line) in lines {
                li { key: "{key}", "{line}" }
            }
        }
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

fn when(at: DateTime<Utc>) -> String {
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
