//! The task catalog (`DESIGN.md`, *Tasks*): every task at once, narrowed by
//! status and search on screen; editing in a dialog; per-row actions; and,
//! for selected tasks, one action that archives those with time and deletes
//! the others.

use std::collections::BTreeSet;

use dioxus::prelude::*;
use horae_core::money::RateTemplate;
use uuid::Uuid;

use crate::components::button::{Button, ButtonVariant};
use crate::components::export_dialog::ExportDialog;
use crate::components::page_header::PageHeader;
use crate::components::screen_state::{NoAccess, is_refusal, load_pinned};
use crate::components::toast::{ToastKind, ToastSpec, use_toast};
use crate::i18n::Tr;
use crate::models::permission_editor::PermissionRequester;
use crate::models::task::{TaskCatalogEntry, TaskCatalogPage};
use crate::server_fns;

#[path = "tasks/actions.rs"]
mod actions;
#[path = "tasks/editor.rs"]
mod editor;
#[path = "tasks/list.rs"]
mod list;

const FORBIDDEN: u16 = 403;
const UNAUTHORIZED: u16 = 401;
/// A rejected input or a conflicting change: the server's message says what to fix.
const BAD_REQUEST: u16 = 400;
const CONFLICT: u16 = 409;

/// Which half of the catalog the list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Active,
    Archived,
}

type Catalog = Resource<Result<TaskCatalogPage, ServerFnError>>;

/// How a mutation ended, as the screen reports it.
enum Outcome {
    /// The confirmation, raised as a toast.
    Done(ToastSpec),
    /// The session or the person's task permissions changed.
    Denied,
    /// The server refused the input; its message says why.
    Refused(String),
    /// No answer arrived: the change may or may not have been applied.
    Unconfirmed,
}

fn outcome<T>(result: Result<T, ServerFnError>, done: impl FnOnce(T) -> ToastSpec) -> Outcome {
    match result {
        Ok(value) => Outcome::Done(done(value)),
        Err(ServerFnError::ServerError {
            code: UNAUTHORIZED | FORBIDDEN,
            ..
        }) => Outcome::Denied,
        Err(ServerFnError::ServerError {
            code: BAD_REQUEST | CONFLICT,
            message,
            ..
        }) => Outcome::Refused(message),
        Err(_) => Outcome::Unconfirmed,
    }
}

#[component]
pub fn TaskCatalog() -> Element {
    let tr = crate::i18n::use_tr();
    let mirror_read_only = crate::components::synced::use_mirror_read_only();
    let status = use_signal(|| Status::Active);
    let query = use_signal(String::new);
    let mut selected = use_signal(BTreeSet::<Uuid>::new);
    let mut requester = use_signal(|| None::<PermissionRequester>);
    let mut editing = use_signal(|| None::<editor::Selection>);
    let mut pending = use_signal(|| None::<actions::Pending>);
    let mut notice = use_signal(|| None::<String>);
    let mut restoring = use_signal(|| None::<Uuid>);
    let mut export_open = use_signal(|| false);
    let mut export_scope = use_signal(|| "active".to_string());
    let mut catalog: Catalog = use_resource(move || async move {
        let pinned = *requester.peek();
        let (result, changed) = load_pinned(
            pinned,
            server_fns::load_task_catalog,
            |page: &TaskCatalogPage| page.requester,
        )
        .await;
        if changed {
            // What was open belongs to the account that was signed in before.
            editing.set(None);
            pending.set(None);
            selected.write().clear();
            notice.set(None);
        }
        if let Ok(page) = &result
            && *requester.peek() != Some(page.requester)
        {
            requester.set(Some(page.requester));
        }
        result
    });
    let toasts = use_toast();
    let on_done = use_callback(move |toast: ToastSpec| {
        toasts.show(toast);
        selected.write().clear();
        catalog.restart();
    });
    // No answer arrived: the list loads again so the person can check it.
    let on_unconfirmed = use_callback(move |()| {
        notice.set(Some(tr.tasks_action_failed()));
        selected.write().clear();
        catalog.restart();
    });
    let on_refused = use_callback(move |message: String| {
        notice.set(Some(message));
        catalog.restart();
    });
    let on_denied = use_callback(move |()| {
        editing.set(None);
        pending.set(None);
        notice.set(Some(tr.tasks_access_changed()));
        catalog.restart();
    });
    let on_row = use_callback(move |action: actions::RowAction| {
        notice.set(None);
        match action {
            actions::RowAction::Edit(task) => {
                if let Some(Ok(page)) = &*catalog.peek() {
                    editing.set(Some(editor::Selection {
                        task: Some(task),
                        requester: page.requester,
                        can_edit_rates: page.can_edit_rates,
                        can_add_to_projects: page.can_add_to_projects,
                    }));
                }
            }
            actions::RowAction::Archive(task) => pending.set(Some(actions::Pending::Archive(task))),
            actions::RowAction::AddAll(task) => pending.set(Some(actions::Pending::AddAll(task))),
            actions::RowAction::Delete(task) => pending.set(Some(actions::Pending::Delete(task))),
        }
    });
    let on_bulk = use_callback(move |tasks: Vec<TaskCatalogEntry>| {
        notice.set(None);
        pending.set(Some(actions::Pending::Bulk(tasks)));
    });
    // Restoring applies at once: it only brings the task back to the catalog.
    let on_restore = use_callback(move |task: TaskCatalogEntry| {
        let Some(who) = *requester.peek() else {
            return;
        };
        if restoring.peek().is_some() {
            return;
        }
        // Point to Add to all projects only for someone who may use it.
        let can_add = matches!(&*catalog.peek(), Some(Ok(page)) if page.can_add_to_projects);
        restoring.set(Some(task.id));
        notice.set(None);
        spawn(async move {
            let result = server_fns::set_task_active(task.id.to_string(), true, who).await;
            restoring.set(None);
            let restored = if can_add {
                tr.tasks_restored_add_all_notice()
            } else {
                tr.tasks_restored_notice()
            };
            match outcome(result, |_| ToastSpec::success(restored)) {
                Outcome::Done(toast) => on_done.call(toast),
                Outcome::Denied => on_denied.call(()),
                Outcome::Refused(message) => notice.set(Some(message)),
                Outcome::Unconfirmed => on_unconfirmed.call(()),
            }
        });
    });
    let open_new = use_callback(move |_: MouseEvent| {
        if let Some(Ok(page)) = &*catalog.peek() {
            notice.set(None);
            editing.set(Some(editor::Selection {
                task: None,
                requester: page.requester,
                can_edit_rates: page.can_edit_rates,
                can_add_to_projects: page.can_add_to_projects,
            }));
        }
    });
    // The export starts at the list on screen.
    let open_export = use_callback(move |_: MouseEvent| {
        let shown = match *status.peek() {
            Status::Active => "active",
            Status::Archived => "archived",
        };
        export_scope.set(shown.to_string());
        export_open.set(true);
    });
    let close_export = use_callback(move |()| export_open.set(false));
    let export_href = use_callback(move |(scope, format): (String, String)| {
        let pin = (*requester.peek())
            .map(|who| {
                format!(
                    "&expected_org_id={}&expected_user_id={}",
                    who.org_id, who.user_id
                )
            })
            .unwrap_or_default();
        format!("/api/tasks/export/{format}?status={scope}{pin}")
    });
    let on_saved = use_callback(move |toast: ToastSpec| {
        editing.set(None);
        on_done.call(toast);
    });

    let response = catalog.read();
    let refused = matches!(&*response, Some(Err(error)) if is_refusal(error));
    let can_edit = matches!(&*response, Some(Ok(page)) if page.can_edit);
    let loaded = matches!(&*response, Some(Ok(_)));
    drop(response);

    rsx! {
        section { aria_labelledby: "tasks-title", class: "min-w-0",
            PageHeader { title: tr.tasks_title(), title_id: "tasks-title",
                actions: rsx! {
                    if can_edit && mirror_read_only() {
                        crate::components::synced::UnavailableNew { label: tr.tasks_new() }
                    } else if can_edit {
                        Button { id: "tasks-new", label: tr.tasks_new(), onclick: open_new }
                    }
                    if loaded {
                        Button { id: "tasks-export", variant: ButtonVariant::Secondary, label: tr.tasks_export(), onclick: open_export }
                    }
                },
            }
            if let Some(message) = notice() {
                p { class: "text-sm text-secondary mb-3", role: "status", "{message}" }
            }
            if refused {
                NoAccess {}
            } else {
                list::Listing { catalog, status, query, selected, restoring, on_row, on_restore, on_bulk }
            }
            editor::TaskEditor { selected: editing, on_saved, on_denied }
            actions::ActionDialog { pending, requester, on_done, on_unconfirmed, on_denied, on_refused }
            ExportDialog { id: "tasks-export-dialog", title_id: "tasks-export-title", title: tr.tasks_export_title(),
                open: export_open(), scope_label: tr.tasks_export_scope(),
                scopes: vec![
                    ("active".to_string(), tr.tasks_status_active()),
                    ("archived".to_string(), tr.tasks_status_archived()),
                ],
                scope: export_scope, hint: tr.tasks_export_hint(),
                href: export_href, on_dismiss: close_export,
            }
        }
    }
}

/// A task's default rate is a template with no currency: "80.50 / h".
fn rate_label(tr: Tr, cents: Option<i64>) -> String {
    match cents.and_then(RateTemplate::from_hundredths) {
        Some(template) => tr.tasks_rate_per_hour(template.format()),
        None => tr.tasks_rate_none(),
    }
}
