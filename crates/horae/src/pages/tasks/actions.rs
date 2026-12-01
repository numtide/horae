use super::*;
use crate::components::confirm_dialog::{ConfirmDialog, ConfirmTone};
use crate::components::menu::{MenuDivider, MenuItem, RowActions};
use crate::models::task::TaskLinksAdded;

/// What a row's menu asks for.
#[derive(Clone, PartialEq)]
pub(super) enum RowAction {
    Edit(TaskCatalogEntry),
    Archive(TaskCatalogEntry),
    AddAll(TaskCatalogEntry),
    Delete(TaskCatalogEntry),
}

/// The change waiting for confirmation.
#[derive(Clone, PartialEq)]
pub(super) enum Pending {
    Archive(TaskCatalogEntry),
    AddAll(TaskCatalogEntry),
    Delete(TaskCatalogEntry),
    /// The selected tasks: those with time are archived, the others deleted.
    Bulk(Vec<TaskCatalogEntry>),
}

/// One active task's "Actions" menu. Delete stays in the menu for a task
/// with time, disabled, and says why.
#[component]
pub(super) fn TaskActions(
    task: TaskCatalogEntry,
    can_add_to_projects: bool,
    on_row: Callback<RowAction>,
) -> Element {
    let tr = crate::i18n::use_tr();
    let id = task.id;
    let has_time = task.has_time;
    let name = task.name.clone();
    let (edited, archived, added, deleted) = (task.clone(), task.clone(), task.clone(), task);
    let edit = use_callback(move |_: MouseEvent| on_row.call(RowAction::Edit(edited.clone())));
    let archive =
        use_callback(move |_: MouseEvent| on_row.call(RowAction::Archive(archived.clone())));
    let add_all = use_callback(move |_: MouseEvent| on_row.call(RowAction::AddAll(added.clone())));
    let delete = use_callback(move |_: MouseEvent| {
        if !has_time {
            on_row.call(RowAction::Delete(deleted.clone()));
        }
    });
    rsx! {
        RowActions { id: "task-actions-{id}", name,
            MenuItem { id: "task-edit-{id}", onclick: edit, {tr.action_edit()} }
            if can_add_to_projects {
                MenuItem { id: "task-add-all-{id}", onclick: add_all, {tr.tasks_add_all()} }
            }
            MenuDivider {}
            MenuItem { id: "task-archive-{id}", onclick: archive, {tr.action_archive()} }
            MenuItem { id: "task-delete-{id}", danger: !has_time, disabled: has_time, onclick: delete,
                {tr.tasks_delete()}
                if has_time { span { class: "menu-item-hint", {tr.tasks_delete_has_time()} } }
            }
        }
    }
}

/// What "add to all projects" did: links added and links turned back on, as
/// a sentence each.
fn added_notice(tr: crate::i18n::Tr, links: TaskLinksAdded) -> String {
    match (links.added, links.reactivated) {
        (added, 0) => tr.tasks_added_all_notice(added),
        (0, reactivated) => tr.tasks_reactivated_notice(reactivated),
        (added, reactivated) => format!(
            "{} {}",
            tr.tasks_added_all_notice(added),
            tr.tasks_reactivated_notice(reactivated)
        ),
    }
}

/// Confirms the pending change, runs it and reports how it ended.
#[component]
pub(super) fn ActionDialog(
    pending: Signal<Option<Pending>>,
    requester: Signal<Option<PermissionRequester>>,
    on_done: Callback<String>,
    on_denied: Callback<()>,
    /// A refused selection: says why and loads the list again.
    on_refused: Callback<String>,
) -> Element {
    let tr = crate::i18n::use_tr();
    let mut pending = pending;
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let confirm = use_callback(move |()| {
        let (Some(action), Some(who)) = (pending.peek().clone(), *requester.peek()) else {
            return;
        };
        if *busy.peek() {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn(async move {
            let result = match action {
                Pending::Archive(task) => outcome(
                    server_fns::set_task_active(task.id.to_string(), false, who).await,
                    |_| tr.tasks_archived_notice(),
                ),
                Pending::AddAll(task) => outcome(
                    server_fns::add_task_to_all_projects(task.id.to_string(), who).await,
                    |links| added_notice(tr, links),
                ),
                Pending::Delete(task) => outcome(
                    server_fns::delete_task(task.id.to_string(), who).await,
                    |()| tr.tasks_deleted_notice(),
                ),
                Pending::Bulk(tasks) => {
                    // Send the split the dialog showed; the server never
                    // deletes a task that has time by then.
                    let (archive, delete): (Vec<_>, Vec<_>) =
                        tasks.iter().partition(|task| task.has_time);
                    let result = server_fns::archive_or_delete_tasks(
                        archive.iter().map(|task| task.id).collect(),
                        delete.iter().map(|task| task.id).collect(),
                        who,
                    )
                    .await;
                    match outcome(result, |removal| {
                        tr.tasks_bulk_notice(removal.archived, removal.deleted)
                    }) {
                        // The split shown may be stale: load the list again
                        // with the selection kept, rather than leave it open.
                        Outcome::Refused(message) => {
                            busy.set(false);
                            pending.set(None);
                            on_refused.call(message);
                            return;
                        }
                        other => other,
                    }
                }
            };
            busy.set(false);
            match result {
                Outcome::Done(message) => {
                    pending.set(None);
                    on_done.call(message);
                }
                Outcome::Denied => {
                    pending.set(None);
                    on_denied.call(());
                }
                Outcome::Refused(message) => error.set(Some(message)),
                Outcome::Unconfirmed => {
                    pending.set(None);
                    on_done.call(tr.tasks_action_failed());
                }
            }
        });
    });
    let keep = use_callback(move |()| {
        if !*busy.peek() {
            error.set(None);
            pending.set(None);
        }
    });
    let current = pending();
    let (title, confirm_label, tone) = match &current {
        Some(Pending::AddAll(_)) => (
            tr.tasks_add_all_title(),
            tr.tasks_add_all_confirm(),
            ConfirmTone::Neutral,
        ),
        Some(Pending::Delete(_)) => (
            tr.tasks_delete_title(),
            tr.tasks_delete_confirm(),
            ConfirmTone::Danger,
        ),
        Some(Pending::Bulk(tasks)) => (
            tr.tasks_bulk_title(tasks.len()),
            tr.tasks_bulk_confirm(),
            if tasks.iter().all(|task| task.has_time) {
                ConfirmTone::Neutral
            } else {
                ConfirmTone::Danger
            },
        ),
        Some(Pending::Archive(_)) | None => (
            tr.tasks_archive_title(),
            tr.tasks_archive_confirm(),
            ConfirmTone::Neutral,
        ),
    };
    let cancel_label = match &current {
        Some(Pending::Delete(_)) => tr.tasks_keep(),
        _ => tr.tasks_activity_keep(),
    };
    rsx! {
        ConfirmDialog { id: "task-action-dialog", labelledby: "task-action-title",
            open: current.is_some(), busy: busy(), tone,
            focus_fallback: Some("tasks-title"),
            title, confirm_label, cancel_label,
            on_confirm: confirm, on_dismiss: keep,
            match &current {
                Some(Pending::AddAll(task)) => rsx! { p { {tr.tasks_add_all_body(&task.name)} } },
                Some(Pending::Delete(task)) => rsx! { p { {tr.tasks_delete_body(&task.name)} } },
                Some(Pending::Bulk(tasks)) => {
                    let archived = tasks.iter().filter(|task| task.has_time).count();
                    let deleted = tasks.len() - archived;
                    rsx! {
                        p { {tr.tasks_bulk_rule()} }
                        ul { class: "data-list",
                            if archived > 0 { li { id: "task-bulk-archived", {tr.tasks_bulk_archived(archived)} } }
                            if deleted > 0 { li { id: "task-bulk-deleted", {tr.tasks_bulk_deleted(deleted)} } }
                        }
                    }
                }
                Some(Pending::Archive(_)) | None => rsx! { p { {tr.tasks_archive_body()} } },
            }
            if let Some(message) = error() {
                p { class: "alert alert-danger", role: "alert", "{message}" }
            }
        }
    }
}
