use dioxus::prelude::*;
use horae_core::importers::harvest::types::{ImportMode, ImportReport, SourceKind, SyncScope};

use super::connect_banner::ConnectBanner;
use super::connect_outcome::ConnectOutcome;
use super::connection_card::ConnectionCard;
use super::history_table::HistoryTable;
use super::mirror::MirrorPanel;
use super::parity::ParitySummary;
use super::run_panel::RunPanel;
use super::{Conn, go_to_harvest, import_kinds, pause, presentation, use_connection};
use crate::components::screen_state::{EmptyState, ErrorState, LOAD_FAILED, Loading};
use crate::components::today::local_time;
use crate::models::harvest_mirror::MirrorState;
use crate::models::{CommitAvailability, JobErrorKind, JobStatus, RetryAvailability};
use crate::route::Route;
use crate::server_fns;

/// The Harvest page: the connection, the two steps (Preview → Import) with
/// the current run's progress in place, and the latest runs.
#[component]
pub fn HarvestOverview(outcome: ConnectOutcome) -> Element {
    let tr = crate::i18n::use_tr();
    let mut status = use_connection();
    let mut mirror = use_resource(server_fns::mirror::harvest_mirror_status);
    let mut history = use_signal(|| None::<Result<Vec<JobStatus>, String>>);
    // Bumped to read the runs again after an action.
    let mut follow = use_signal(|| 0_u64);
    let recheck = use_callback(move |_| status.restart());
    let refresh_history = use_callback(move |_| follow += 1);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);

    // Follow the latest runs while one is active. When it ends, read the
    // connection again: an import changes what it allows.
    let _poll = use_resource(move || {
        follow();
        async move {
            let mut was_active = false;
            loop {
                let current = server_fns::list_harvest_import_jobs(None, Some(5), import_kinds())
                    .await
                    .map_err(|e| e.to_string());
                let active = matches!(&current, Ok(jobs) if jobs.iter().any(JobStatus::is_active));
                if history.peek().as_ref() != Some(&current) {
                    history.set(Some(current));
                }
                if !active {
                    if was_active {
                        status.restart();
                    }
                    return;
                }
                was_active = true;
                pause().await;
            }
        }
    });

    let changed = use_callback(move |_: ()| {
        status.restart();
        mirror.restart();
        follow += 1;
    });
    let run_changed = use_callback(move |_: Option<uuid::Uuid>| follow += 1);

    let conn = Conn::from_resource(&status);
    let connection = conn.ready().cloned();
    let generation = connection.as_ref().map(|s| s.account_generation);
    let account = connection.as_ref().and_then(|s| s.account_id.clone());
    let start = move |mode: ImportMode, sync: SyncScope| {
        spawn(async move {
            if *busy.peek() {
                return;
            }
            busy.set(true);
            error.set(None);
            if let Err(e) = server_fns::start_harvest_api_import(mode, sync, generation).await {
                error.set(Some(e.to_string()));
            }
            follow += 1;
            busy.set(false);
        });
    };
    let connect = use_callback(move |_: ()| {
        spawn(async move {
            if *busy.peek() {
                return;
            }
            busy.set(true);
            error.set(None);
            if let Err(e) = go_to_harvest().await {
                error.set(Some(format!(
                    "Could not start Harvest connection. Try connecting again. {e}"
                )));
            }
            busy.set(false);
        });
    });

    let jobs = match &*history.read() {
        Some(Ok(jobs)) => Some(jobs.clone()),
        _ => None,
    };
    let latest_api = jobs.as_ref().and_then(|jobs| {
        jobs.iter()
            .find(|job| job.source == Some(SourceKind::HarvestApi))
            .cloned()
    });
    // Followed live, unlike `active_imports`, which is read with the connection.
    let importing = jobs
        .as_ref()
        .is_some_and(|jobs| jobs.iter().any(JobStatus::is_active));
    // The server refuses imports while the mirror is on or paused.
    let (mirror_known, mirrored, mirror_refused) = match &*mirror.read() {
        None => (false, false, false),
        Some(Err(_)) => (true, false, false),
        Some(Ok(status)) => (
            true,
            status.state != MirrorState::Off,
            status.reconnect_required,
        ),
    };
    let refused = mirror_refused
        || (!mirrored
            && latest_api.as_ref().is_some_and(|job| {
                job.status == "failed" && job.error_kind == Some(JobErrorKind::ReconnectRequired)
            }));
    let step = if mirror_known {
        Step::of(&conn, latest_api, mirrored)
    } else {
        Step::Loading
    };
    let (first, second) = step.progress();
    let csv_link = rsx! {
        if !mirrored {
            Link { to: Route::HarvestCsv {}, class: "text-sm", "data-testid": "use-csv", "Import a CSV export instead" }
        }
    };

    rsx! {
        div { class: "himp-page min-w-0",
            ConnectionCard { connection: conn.clone(), refused, importing, on_changed: changed }
            section { class: "card flex flex-col gap-6", aria_label: "Import from Harvest",
                if let Some(failure) = outcome.0 {
                    ConnectBanner { failure, busy: busy(), on_connect: connect }
                }
                ol { class: "himp-steps", aria_label: "Import steps",
                    li { class: "himp-step", "data-state": first,
                        aria_current: (first == "current").then_some("step"),
                        aria_label: (first == "done").then_some("Preview, done"),
                        span { class: "himp-step-dot", "1" } "Preview"
                    }
                    li { class: "himp-step-line", aria_hidden: "true" }
                    li { class: "himp-step", "data-state": second,
                        aria_current: (second == "current").then_some("step"),
                        aria_label: (second == "done").then_some("Import, done"),
                        span { class: "himp-step-dot", "2" } "Import"
                    }
                }
                match &step {
                    Step::Loading => rsx! { Loading { label: "Checking connection…" } },
                    // The detail is a transport message; the state says what to do instead.
                    Step::Unavailable(_) => rsx! {
                        ErrorState {
                            title: "Could not check Harvest connection",
                            body: "The connection status did not load.",
                            retry_id: "recheck-connection",
                            onretry: recheck,
                            inset: true,
                            actions: csv_link,
                        }
                    },
                    Step::Setup => rsx! {
                        div { class: "flex flex-col gap-4",
                            h2 { class: "card-title m-0", "Set up the Harvest OAuth app" }
                            p { class: "text-sm text-secondary", "Set up the Harvest OAuth app before connecting." }
                            div { class: "flex gap-4 items-center flex-wrap",
                                Link { to: Route::HarvestOAuth { focus: Default::default() }, class: "btn btn-primary", "data-testid": "setup-harvest-oauth", "Set up OAuth app" }
                                {csv_link}
                            }
                        }
                    },
                    Step::Connect { bound } => rsx! {
                        div { class: "flex flex-col gap-4",
                            h2 { class: "card-title m-0",
                                if *bound { "Reconnect your Harvest account" } else { "Connect your Harvest account" }
                            }
                            p { class: "text-sm text-secondary",
                                if *bound { "Imported data and the account binding are kept. Harvest asks you to approve read-only access again." }
                                else { "Harvest asks you to approve read-only access. Afterwards you come back here to preview the import." }
                            }
                            div { class: "flex gap-4 items-center flex-wrap",
                                button { r#type: "button", class: "btn btn-primary", "data-testid": "connect-harvest".to_owned(),
                                    disabled: busy(), onclick: move |_| connect.call(()),
                                    if busy() { "Connecting…" } else if *bound { "Reconnect Harvest" } else { "Connect Harvest" }
                                }
                                {csv_link}
                            }
                        }
                    },
                    Step::Ready => rsx! {
                        div { class: "flex flex-col gap-4",
                            h2 { class: "card-title m-0", "See what Harvest would bring in" }
                            p { class: "text-sm text-secondary",
                                "The preview reads clients, projects, tasks, people and time entries, and lists anything that can't be imported. Nothing in Horae changes until you import."
                            }
                            div { class: "flex gap-4 items-center flex-wrap",
                                button { r#type: "button", class: "btn btn-primary", "data-testid": "preview-api".to_owned(),
                                    disabled: busy(), onclick: move |_| start(ImportMode::DryRun, SyncScope::Full),
                                    "Start preview"
                                }
                                {csv_link}
                            }
                        }
                    },
                    Step::Run(job) => rsx! {
                        for job in [job.clone()] {
                            RunPanel { key: "{job.id}", job, account: account.clone(), generation, can_start: !mirrored, on_change: run_changed, summary: true }
                        }
                    },
                    Step::Imported(last) => rsx! {
                        div { class: "flex flex-col gap-4",
                            h2 { class: "card-title m-0", "Harvest is imported" }
                            if last.is_some() || !mirrored {
                                p { class: "text-sm text-secondary",
                                    if let Some(job) = last { "{imported_line(job)} " }
                                    if !mirrored { "To bring in what changed in Harvest since then, sync. Edits you made in Horae are kept." }
                                }
                            }
                            div { class: "flex gap-4 items-center flex-wrap",
                                if mirror_refused {
                                    button { r#type: "button", class: "btn btn-primary", "data-testid": "reconnect".to_owned(),
                                        disabled: busy(), onclick: move |_| connect.call(()),
                                        {tr.harvest_reconnect()}
                                    }
                                } else if !mirrored {
                                    button { r#type: "button", class: "btn btn-primary", "data-testid": "resync".to_owned(),
                                        disabled: busy(), onclick: move |_| start(ImportMode::Commit, SyncScope::Incremental),
                                        "Sync changes"
                                    }
                                }
                                if let Some(job) = last {
                                    Link { to: Route::HarvestRun { id: job.id }, class: "text-sm", "View the import" }
                                }
                            }
                        }
                    },
                }
                if let Some(message) = error() {
                    div { class: "alert alert-danger", role: "alert", "{message}" }
                }
            }
            if connection.as_ref().is_some_and(|status| status.connected) {
                ParitySummary {}
            }
            MirrorPanel { status: mirror }
            section { class: "card p-0 overflow-hidden mt-6", aria_labelledby: "history-title",
                // The flush table draws its own rule under the header; the other states need one.
                div { class: if matches!(&*history.read(), Some(Ok(jobs)) if !jobs.is_empty()) { "flex items-center justify-between gap-3 px-6 py-4" } else { "flex items-center justify-between gap-3 px-6 py-4 border-b" },
                    h2 { id: "history-title", tabindex: "-1", class: "card-title m-0", "History" }
                    Link { to: Route::HarvestRuns {}, class: "text-sm", "data-testid": "all-runs", "All runs" }
                }
                match &*history.read() {
                    None => rsx! { Loading { label: "Loading runs…", class: "p-5" } },
                    Some(Err(_)) => rsx! {
                        ErrorState { title: "Could not load runs", body: LOAD_FAILED,
                            retry_id: "refresh-history", onretry: refresh_history,
                            focus_on_recovery: "history-title", inset: true,
                        }
                    },
                    Some(Ok(jobs)) if jobs.is_empty() => rsx! {
                        EmptyState { icon: "import", title: "No runs yet", body: "Start a preview to create one.", inset: true }
                    },
                    Some(Ok(jobs)) => rsx! { HistoryTable { jobs: jobs.clone(), flush: true } },
                }
            }
        }
    }
}

/// Where the Harvest page stands. A run is shown while it is active, when it
/// stopped, or when it is a preview that can still be imported.
#[derive(Clone, PartialEq)]
enum Step {
    Loading,
    Unavailable(String),
    Setup,
    Connect { bound: bool },
    Ready,
    Run(JobStatus),
    Imported(Option<JobStatus>),
}

impl Step {
    /// `mirrored`: the mirror is on or paused, so a run can only be watched.
    fn of(conn: &Conn, latest: Option<JobStatus>, mirrored: bool) -> Self {
        let status = match conn {
            Conn::Loading => return Self::Loading,
            Conn::Err(detail) => return Self::Unavailable(detail.clone()),
            Conn::Ready(status) => status,
        };
        if !status.configured {
            return Self::Setup;
        }
        if !status.connected {
            return Self::Connect {
                bound: status.account_id.is_some(),
            };
        }
        match latest {
            Some(job)
                if job.is_active()
                    || (!mirrored
                        && ((job.can_retry()
                            && job.retry_availability == RetryAvailability::Available)
                            || job.commit_availability == CommitAvailability::Available)) =>
            {
                Self::Run(job)
            }
            Some(job) if job.mode == Some(ImportMode::Commit) && job.status == "succeeded" => {
                Self::Imported(Some(job))
            }
            _ if status.has_provenance || mirrored => Self::Imported(None),
            _ => Self::Ready,
        }
    }

    /// The Preview and Import steps' states: "current", "done" or "".
    fn progress(&self) -> (&'static str, &'static str) {
        match self {
            Self::Ready => ("current", ""),
            Self::Run(job) if job.mode == Some(ImportMode::Commit) => ("done", "current"),
            Self::Run(job) if job.status == "succeeded" => ("done", "current"),
            Self::Run(_) => ("current", ""),
            Self::Imported(_) => ("done", "done"),
            _ => ("", ""),
        }
    }
}

fn imported_line(job: &JobStatus) -> String {
    let Some(report) = job
        .report
        .clone()
        .and_then(|value| serde_json::from_value::<ImportReport>(value).ok())
    else {
        return String::new();
    };
    let (ready, skipped) = presentation::ready_and_skipped(&report);
    let when = local_time(job.finished_at.unwrap_or(job.created_at)).format("%d %b %Y, %H:%M");
    format!(
        "{} records imported on {when}; {} skipped.",
        presentation::count(ready),
        presentation::count(skipped)
    )
}
