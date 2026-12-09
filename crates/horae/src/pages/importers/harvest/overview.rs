use dioxus::prelude::*;
use horae_core::importers::harvest::types::{ConnectionCheck, ImportMode, SourceKind, SyncScope};
use uuid::Uuid;

use super::connect_banner::ConnectBanner;
use super::connect_outcome::ConnectOutcome;
use super::connection_card::ConnectionCard;
use super::history_table::{self, HistoryTable};
use super::import_card::ImportCard;
use super::import_errors::ImportErrors;
use super::mirror::MirrorPanel;
use super::parity::ParitySummary;
use super::{Conn, go_to_harvest, import_kinds, pause, presentation, use_connection};
use crate::components::card::Card;
use crate::components::screen_state::{
    EmptyState, ErrorState, LoadError, PageFailed, Skeleton, error_line, is_refusal, is_signed_out,
};
use crate::components::toast::use_toast;
use crate::i18n::{Tr, use_tr};
use crate::models::harvest_mirror::{MirrorNeed, MirrorState};
use crate::models::{CommitAvailability, JobErrorKind, JobStatus, RetryAvailability};
use crate::route::Route;
use crate::server_fns;

/// The Harvest page: the connection with the one thing to do next, the latest
/// run, parity, the mirror and the runs before. While the mirror is on or
/// paused it comes first, in place of the import.
#[component]
pub fn HarvestOverview(outcome: ConnectOutcome) -> Element {
    let tr = use_tr();
    let mut status = use_connection();
    let mut mirror = use_resource(server_fns::mirror::harvest_mirror_status);
    let mut history = use_signal(|| None::<Result<Vec<JobStatus>, ServerFnError>>);
    // Bumped to read the runs again after an action.
    let mut follow = use_signal(|| 0_u64);
    // Bumped when a run ends.
    let mut ended = use_signal(|| 0_u64);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    // Checking the connection found that Harvest no longer accepts it.
    let mut check_refused = use_signal(|| false);
    let toasts = use_toast();
    // The runs shown are from before a read that failed.
    let mut stale = use_signal(|| false);

    // Follow the latest runs while one is active. When it ends, read the
    // connection and the mirror again: an import changes what they allow.
    let _poll = use_resource(move || {
        follow();
        async move {
            let mut was_active = false;
            loop {
                let current =
                    server_fns::list_harvest_import_jobs(None, Some(5), import_kinds()).await;
                // One failed read says nothing of a run under way: keep it and ask again.
                let keep = matches!(&current, Err(failure) if !is_refusal(failure) && !is_signed_out(failure))
                    && matches!(&*history.peek(), Some(Ok(jobs)) if jobs.iter().any(JobStatus::is_active));
                if *stale.peek() != keep {
                    stale.set(keep);
                }
                if keep {
                    was_active = true;
                    pause().await;
                    continue;
                }
                let active = matches!(&current, Ok(jobs) if jobs.iter().any(JobStatus::is_active));
                let same = matches!((&*history.peek(), &current), (Some(Ok(before)), Ok(now)) if before == now);
                if !same {
                    history.set(Some(current));
                }
                if !active {
                    if was_active {
                        status.restart();
                        mirror.restart();
                        ended += 1;
                    }
                    return;
                }
                was_active = true;
                pause().await;
            }
        }
    });
    let refresh_history = use_callback(move |_| follow += 1);
    let recheck = use_callback(move |_| status.restart());
    let reread_mirror = use_callback(move |_: ()| mirror.restart());
    let changed = use_callback(move |_: ()| {
        check_refused.set(false);
        status.restart();
        mirror.restart();
        follow += 1;
    });

    let signed_out = matches!(&*history.read(), Some(Err(failure)) if is_signed_out(failure));
    let conn = Conn::from_resource(&status);
    let generation = conn.ready().map(|s| s.account_generation);
    // One way to run every action: refuse a second click, keep the error here.
    let act = use_callback(move |action: Action| {
        spawn(async move {
            if *busy.peek() {
                return;
            }
            busy.set(true);
            error.set(None);
            let start = |mode, sync| server_fns::start_harvest_api_import(mode, sync, generation);
            let result = match action {
                Action::Connect => go_to_harvest().await,
                Action::Preview => start(ImportMode::DryRun, SyncScope::Full).await.map(|_| ()),
                Action::Sync => start(ImportMode::Commit, SyncScope::Incremental)
                    .await
                    .map(|_| ()),
                Action::Import(id) => server_fns::commit_harvest_import_preview(id)
                    .await
                    .map(|_| ()),
                Action::Continue(id) => server_fns::retry_harvest_import_job(id).await.map(|_| ()),
                Action::Cancel(id) => server_fns::cancel_harvest_import_job(id).await.map(|_| ()),
                Action::Check => server_fns::check_harvest_connection().await.map(|check| {
                    let accepted = check == ConnectionCheck::Accepted;
                    check_refused.set(!accepted);
                    if accepted {
                        toasts.success(tr.harvest_checked_toast());
                    }
                    status.restart();
                    mirror.restart();
                }),
            };
            if let Err(failure) = result {
                let what = tr.harvest_action_failed(action.key());
                error.set(Some(match error_line(&failure) {
                    Some(reason) => tr.harvest_action_failed_because(reason, what),
                    None => what,
                }));
            }
            // A refusal usually means the run moved on, so it is read again too.
            if action != Action::Connect {
                follow += 1;
            }
            busy.set(false);
        });
    });
    let connect = use_callback(move |_: ()| act.call(Action::Connect));
    let cancel = use_callback(move |id: Uuid| act.call(Action::Cancel(id)));
    let has_connection = conn.ready().is_some_and(|status| status.connected);
    let check = use_callback(move |_: ()| {
        // With no connection to ask Harvest about, its status is read again.
        if has_connection {
            act.call(Action::Check);
        } else {
            changed.call(());
        }
    });

    let jobs = match &*history.read() {
        Some(Ok(jobs)) => Some(jobs.clone()),
        _ => None,
    };
    let latest = jobs.as_ref().and_then(|jobs| {
        jobs.iter()
            .find(|job| job.source == Some(SourceKind::HarvestApi))
            .filter(|job| !of_previous_account(job))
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
    // Nothing is offered that a mirror the page couldn't read might refuse.
    let unreadable = matches!(&*mirror.read(), Some(Err(failure)) if !is_refusal(failure));
    let importable = mirror_known && !mirrored && !unreadable;
    // Harvest refused the connection in a check this page did not make.
    // Without an OAuth app there is no reconnecting: setting one up comes first.
    let refused_before = conn
        .ready()
        .is_some_and(|status| status.configured && status.connected)
        && matches!(&*mirror.read(), Some(Ok(status)) if status.needs == Some(MirrorNeed::Reconnection));
    let next = if mirror_known && jobs.is_some() {
        Next::of(
            &conn,
            latest.as_ref(),
            !importable,
            mirror_refused || check_refused(),
        )
    } else {
        Next::Unknown
    };
    let next = match next {
        // A run under way, or stopped by the refusal, says more.
        Next::Unknown | Next::Running(_) | Next::Reconnect { .. } => next,
        _ if refused_before => Next::Reconnect {
            forbidden: false,
            stopped: None,
        },
        next => next,
    };
    let refused = mirror_refused
        || check_refused()
        || refused_before
        || matches!(&next, Next::Reconnect { forbidden, .. } if !*forbidden);
    let (primary, secondary) = next.offers(tr);
    let busy_now = busy();
    let actions = rsx! {
        if let Some(offer) = secondary {
            button { r#type: "button", class: "btn btn-secondary", "data-testid": offer.id.to_owned(), disabled: busy_now,
                onclick: move |_| act.call(offer.action), "{offer.label}"
            }
        }
        match primary {
            Some(Primary::Offer(offer)) => rsx! {
                button { r#type: "button", class: "btn btn-primary", "data-testid": offer.id.to_owned(), disabled: busy_now,
                    onclick: move |_| act.call(offer.action),
                    if busy_now && offer.action == Action::Connect { {tr.harvest_connecting()} } else { "{offer.label}" }
                }
            },
            Some(Primary::Running(label)) => rsx! {
                button { r#type: "button", class: "btn btn-primary", disabled: true, "{label}" }
            },
            Some(Primary::Setup) => rsx! {
                Link { to: Route::HarvestOAuth { focus: Default::default() }, class: "btn btn-primary",
                    "data-testid": "setup-harvest-oauth", {tr.harvest_set_up()}
                }
            },
            None => rsx! {},
        }
    };
    // While mirrored there is a run to show only if one started before.
    let shown = latest.clone().filter(|job| !mirrored || job.is_active());
    let failed_run = shown.as_ref().filter(|job| !job.is_active()).filter(|job| {
        presentation::report(job).is_some_and(|report| presentation::totals(&report).errored > 0)
    });
    let announcement = latest
        .as_ref()
        .map(|job| {
            tr.harvest_run_announcement(
                presentation::run_label(job),
                history_table::status(tr, job).1,
            )
        })
        .unwrap_or_default();

    if signed_out {
        return rsx! {
            div { class: "himp-page min-w-0", PageFailed { ended: true } }
        };
    }
    rsx! {
        div { class: "himp-page min-w-0",
            ConnectionCard { connection: conn.clone(), refused, importing, csv: importable, on_check: check, on_changed: changed, actions }
            // Always mounted, so that a run ending is announced.
            p { class: "sr-only", role: "status", "{announcement}" }
            if let Some(failure) = outcome.0 {
                div { class: "mb-6", ConnectBanner { failure, busy: busy_now, on_connect: connect } }
            }
            if let Some(message) = error() {
                div { class: "alert alert-danger mb-6", role: "alert", "data-testid": "action-error", "{message}" }
            }
            if stale() {
                div { class: "alert alert-warning mb-6", role: "status", "data-testid": "runs-stale", {tr.harvest_parity_stale()} }
            }
            // With a card in the import's place, the connection fails up here.
            if matches!(conn, Conn::Err(_)) && (mirrored || shown.is_some()) {
                div { class: "alert alert-danger mb-6 flex items-center justify-between gap-3 flex-wrap", role: "alert", "data-testid": "connection-error",
                    {tr.harvest_connection_failed()}
                    button { r#type: "button", class: "btn btn-secondary btn-sm", "data-testid": "recheck-connection".to_owned(),
                        onclick: move |_| status.restart(), {tr.harvest_parity_try_again()}
                    }
                }
            }
            if mirrored {
                MirrorPanel { status: mirror, acting: busy, on_connect: connect, on_check: check }
            }
            match (&conn, &*history.read(), shown.clone()) {
                (_, _, Some(job)) => rsx! {
                    div { class: if mirrored { "mt-6" },
                        ImportCard { job, busy: busy_now, on_cancel: cancel }
                    }
                },
                _ if mirrored => rsx! {},
                (Conn::Err(_), ..) => rsx! {
                    Card { title: tr.harvest_import_title(), id: "import-title", focusable: true, flush: true,
                        ErrorState {
                            title: tr.harvest_connection_failed(),
                            body: tr.harvest_connection_failed_hint(),
                            retry_id: "recheck-connection", onretry: recheck,
                            focus_on_recovery: "import-title", inset: true,
                        }
                    }
                },
                // History shows this failure, with the way to try again.
                (_, Some(Err(_)), _) => rsx! {},
                (Conn::Loading, ..) | (_, None, _) => rsx! {
                    Card { title: tr.harvest_import_title(), id: "import-title", focusable: true, flush: true,
                        Skeleton { rows: 6, columns: 5, label: tr.harvest_import_loading() }
                    }
                },
                (Conn::Ready(status), ..) => rsx! {
                    Card { title: tr.harvest_import_title(), id: "import-title", focusable: true, flush: true,
                        if !status.configured {
                            EmptyState { icon: "import", title: tr.harvest_import_empty(), body: tr.harvest_import_empty_set_up(), inset: true }
                        } else if !status.connected {
                            EmptyState { icon: "import", title: tr.harvest_import_empty(), body: tr.harvest_import_empty_connect(), inset: true }
                        } else if status.has_provenance {
                            EmptyState { icon: "import", title: tr.harvest_import_empty_recent(), inset: true }
                        } else {
                            EmptyState { icon: "import", title: tr.harvest_import_empty_preview(), body: tr.harvest_import_empty_preview_hint(), inset: true }
                        }
                    }
                },
            }
            for id in failed_run.map(|job| job.id) {
                ImportErrors { key: "{id}", id }
            }
            if has_connection {
                ParitySummary { refresh: ended, on_checked: reread_mirror }
            }
            if !mirrored {
                MirrorPanel { status: mirror, acting: busy, on_connect: connect, on_check: check }
            }
            section { class: "card p-0 overflow-hidden mt-6", aria_labelledby: "history-title",
                // The flush table draws its own rule under the header; the other states need one.
                div { class: if jobs.as_ref().is_some_and(|jobs| !jobs.is_empty()) { "flex items-center justify-between gap-3 px-6 py-4" } else { "flex items-center justify-between gap-3 px-6 py-4 border-b" },
                    h2 { id: "history-title", tabindex: "-1", class: "card-title m-0", {tr.harvest_history_title()} }
                    Link { to: Route::HarvestRuns {}, class: "text-sm", "data-testid": "all-runs", {tr.harvest_history_all()} }
                }
                match &*history.read() {
                    None => rsx! { Skeleton { rows: 3, columns: 6, label: tr.harvest_history_loading() } },
                    Some(Err(failure)) => rsx! {
                        LoadError { error: failure.clone(), what: tr.harvest_history_what(), retry: refresh_history,
                            retry_id: "refresh-history", focus_on_recovery: "history-title", inset: true }
                    },
                    Some(Ok(jobs)) if jobs.is_empty() => rsx! {
                        EmptyState { icon: "import", title: tr.harvest_history_empty(), inset: true }
                    },
                    Some(Ok(jobs)) => rsx! { HistoryTable { jobs: jobs.clone(), flush: true } },
                }
            }
        }
    }
}

/// A run of a Harvest account no longer connected says nothing of this one.
fn of_previous_account(job: &JobStatus) -> bool {
    job.retry_availability == RetryAvailability::PreviousAccount
        || job.commit_availability == CommitAvailability::PreviousAccount
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Connect,
    Preview,
    Sync,
    Import(Uuid),
    Continue(Uuid),
    Cancel(Uuid),
    Check,
}

impl Action {
    fn key(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Preview => "preview",
            Self::Sync => "sync",
            Self::Import(_) => "import",
            Self::Continue(_) => "continue",
            Self::Cancel(_) => "cancel",
            Self::Check => "check",
        }
    }
}

/// A button of the header.
#[derive(Clone, PartialEq)]
struct Offer {
    id: &'static str,
    label: String,
    action: Action,
}

impl Offer {
    fn new(id: &'static str, label: String, action: Action) -> Self {
        Self { id, label, action }
    }
}

enum Primary {
    Offer(Offer),
    /// A run is under way: the action is there, and waits.
    Running(String),
    Setup,
}

/// What there is to do next on the page.
#[derive(Clone, PartialEq)]
enum Next {
    /// Not known yet, or the mirror does it.
    Unknown,
    Setup,
    Connect {
        bound: bool,
    },
    /// Harvest refused the connection or, `forbidden`, its user's permissions.
    Reconnect {
        forbidden: bool,
        stopped: Option<JobStatus>,
    },
    Running(JobStatus),
    Continue(JobStatus),
    /// `limited`: the Harvest user isn't an administrator, so reconnecting as
    /// one comes first. The same goes for `Preview`.
    Import {
        job: JobStatus,
        limited: bool,
    },
    Sync,
    Preview {
        limited: bool,
    },
}

impl Next {
    fn of(conn: &Conn, latest: Option<&JobStatus>, mirrored: bool, mirror_refused: bool) -> Self {
        let Some(status) = conn.ready() else {
            return Self::Unknown;
        };
        if !status.configured {
            return Self::Setup;
        }
        if !status.connected {
            return Self::Connect {
                bound: status.account_id.is_some(),
            };
        }
        if mirror_refused {
            return Self::Reconnect {
                forbidden: false,
                stopped: None,
            };
        }
        if let Some(job) = latest.filter(|job| job.is_active()) {
            return Self::Running(job.clone());
        }
        if mirrored {
            return Self::Unknown;
        }
        let limited = status.limited_access();
        let Some(job) = latest else {
            return if status.has_provenance {
                Self::Sync
            } else {
                Self::Preview { limited }
            };
        };
        let retryable = job.can_retry() && job.retry_availability == RetryAvailability::Available;
        let refused = job.status == "failed" && !job.refusal_over;
        let refusal = match job.error_kind.filter(|_| refused) {
            Some(JobErrorKind::ReconnectRequired) => Some(false),
            Some(
                JobErrorKind::Forbidden
                | JobErrorKind::CollectionForbidden(_)
                | JobErrorKind::InvoicesForbidden,
            ) => Some(true),
            Some(JobErrorKind::Unavailable) | None => None,
        };
        if let Some(forbidden) = refusal {
            Self::Reconnect {
                forbidden,
                stopped: retryable.then(|| job.clone()),
            }
        } else if retryable {
            Self::Continue(job.clone())
        } else if job.commit_availability == CommitAvailability::Available
            && !(status.has_provenance && ready(job) == 0)
        {
            Self::Import {
                job: job.clone(),
                limited,
            }
        } else if status.has_provenance
            || (job.mode == Some(ImportMode::Commit) && job.status == "succeeded")
        {
            Self::Sync
        } else {
            Self::Preview { limited }
        }
    }

    /// The header's main action, and the other one when there is a choice.
    fn offers(&self, tr: Tr) -> (Option<Primary>, Option<Offer>) {
        let continue_run = |job: &JobStatus| {
            Offer::new(
                "retry-run",
                tr.harvest_continue(run_key(job)),
                Action::Continue(job.id),
            )
        };
        let preview_again =
            || Offer::new("new-preview", tr.harvest_preview_again(), Action::Preview);
        let as_administrator = || {
            Offer::new(
                "reconnect",
                tr.harvest_reconnect_administrator(),
                Action::Connect,
            )
        };
        let (primary, secondary) = match self {
            Self::Unknown => return (None, None),
            Self::Setup => return (Some(Primary::Setup), None),
            Self::Running(job) => {
                let label = tr.harvest_running(run_key(job));
                return (Some(Primary::Running(label)), None);
            }
            Self::Connect { bound } => {
                let label = if *bound {
                    tr.harvest_reconnect()
                } else {
                    tr.harvest_connect()
                };
                (Offer::new("connect-harvest", label, Action::Connect), None)
            }
            Self::Reconnect { forbidden, stopped } => {
                let reconnect = if *forbidden {
                    as_administrator()
                } else {
                    Offer::new("reconnect", tr.harvest_reconnect(), Action::Connect)
                };
                (reconnect, stopped.as_ref().map(continue_run))
            }
            Self::Continue(job) => (
                continue_run(job),
                (job.mode != Some(ImportMode::Commit)).then(preview_again),
            ),
            Self::Import { job, limited } => {
                let ready = ready(job);
                let label = tr.harvest_import_records_action(
                    i64::try_from(ready).unwrap_or(i64::MAX),
                    presentation::count(ready),
                );
                let import = Offer::new("commit-preview", label, Action::Import(job.id));
                if *limited {
                    (as_administrator(), Some(import))
                } else {
                    (import, Some(preview_again()))
                }
            }
            Self::Sync => (Offer::new("resync", tr.harvest_sync(), Action::Sync), None),
            Self::Preview { limited: false } => (
                Offer::new("preview-api", tr.harvest_preview(), Action::Preview),
                None,
            ),
            Self::Preview { limited: true } => {
                let anyway =
                    Offer::new("preview-api", tr.harvest_preview_anyway(), Action::Preview);
                (as_administrator(), Some(anyway))
            }
        };
        (Some(Primary::Offer(primary)), secondary)
    }
}

/// The records a preview would write.
fn ready(job: &JobStatus) -> u64 {
    presentation::report(job).map_or(0, |report| presentation::ready_and_skipped(&report).0)
}

/// Which of a preview, an import and a sync a run is, for the catalog.
fn run_key(job: &JobStatus) -> &'static str {
    match (job.mode, job.sync) {
        (Some(ImportMode::Commit), Some(SyncScope::Incremental)) => "sync",
        (Some(ImportMode::Commit), _) => "import",
        _ => "preview",
    }
}
