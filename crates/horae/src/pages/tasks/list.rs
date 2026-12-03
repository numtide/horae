use super::*;
use crate::components::controls::Checkbox;
use crate::components::filter_bar::{FilterBar, SearchField};
use crate::components::menu::{Menu, MenuItem};
use crate::components::screen_state::{EmptyState, LoadError};
use crate::components::synced::SyncedBadge;
use crate::components::table::{BulkBar, DataTable, TableMessage, TableSkeleton};

/// The catalog under the page header: the filters, the list for the chosen
/// status, and the bar for the selected tasks. A reload keeps the list on
/// screen, dimmed, so filters, search and selection survive it.
#[component]
#[allow(clippy::too_many_arguments)]
pub(super) fn Listing(
    catalog: Catalog,
    status: Signal<Status>,
    query: Signal<String>,
    selected: Signal<BTreeSet<Uuid>>,
    restoring: Signal<Option<Uuid>>,
    on_row: Callback<actions::RowAction>,
    on_restore: Callback<TaskCatalogEntry>,
    on_bulk: Callback<Vec<TaskCatalogEntry>>,
) -> Element {
    let tr = crate::i18n::use_tr();
    let mut catalog = catalog;
    let mut selected = selected;
    let mut query = query;
    let retry = use_callback(move |()| catalog.restart());
    let clear_search = use_callback(move |_: MouseEvent| query.set(String::new()));
    let clear_selection = use_callback(move |()| selected.write().clear());
    // Only what is on screen counts: a task the search hides stays out of the action.
    let bulk = use_callback(move |_: MouseEvent| {
        if let Some(Ok(page)) = &*catalog.peek() {
            let needle = query.peek().trim().to_lowercase();
            let picked = selected.peek();
            let chosen = page
                .tasks
                .iter()
                .filter(|task| shows(task, Status::Active, &needle) && picked.contains(&task.id))
                .cloned()
                .collect();
            on_bulk.call(chosen);
        }
    });
    let busy = catalog.state()() != UseResourceState::Ready;
    let response = catalog.read();
    let page = match &*response {
        None => {
            return rsx! {
                Frame {
                    TableSkeleton { columns: 2, label: tr.tasks_loading() }
                }
            };
        }
        Some(Err(error)) => {
            return rsx! {
                Frame {
                    TableMessage { columns: 2,
                        LoadError { error: error.clone(), what: tr.tasks_load_subject(), retry, pending: busy,
                            inset: true, focus_on_recovery: "tasks-title" }
                    }
                }
            };
        }
        Some(Ok(page)) => page,
    };
    let shown = status();
    let active_count = page.tasks.iter().filter(|task| task.active).count();
    let archived_count = page.tasks.len() - active_count;
    let typed = query();
    let needle = typed.trim().to_lowercase();
    let visible: Vec<&TaskCatalogEntry> = page
        .tasks
        .iter()
        .filter(|task| shows(task, shown, &needle))
        .collect();
    let chosen_count = visible
        .iter()
        .filter(|task| selected.read().contains(&task.id))
        .count();
    let status_label = match shown {
        Status::Active => tr.tasks_filter_active(active_count),
        Status::Archived => tr.tasks_filter_archived(archived_count),
    };
    let flags = Flags {
        can_edit: page.can_edit,
        can_read_rates: page.can_read_rates,
        can_add_to_projects: page.can_add_to_projects,
    };
    let groups: Vec<(bool, Vec<TaskCatalogEntry>)> = [true, false]
        .into_iter()
        .map(|common| {
            let rows = visible
                .iter()
                .filter(|task| task.is_default == common)
                .map(|task| (*task).clone())
                .collect::<Vec<_>>();
            (common, rows)
        })
        .filter(|(_, rows)| !rows.is_empty())
        .collect();
    let archived: Vec<TaskCatalogEntry> = visible.iter().map(|task| (*task).clone()).collect();

    rsx! {
        FilterBar {
            filters: rsx! {
                Menu { id: "tasks-status", label: status_label, trigger_class: "text-sm px-4",
                    StatusOption { id: "tasks-status-active", value: Status::Active,
                        label: tr.tasks_filter_active(active_count), status, selected }
                    StatusOption { id: "tasks-status-archived", value: Status::Archived,
                        label: tr.tasks_filter_archived(archived_count), status, selected }
                }
            },
            search: rsx! { SearchField { id: "tasks-search", label: tr.tasks_search_label(), query } },
        }
        if !page.can_edit {
            p { class: "text-sm text-secondary mb-3", {tr.tasks_read_only()} }
        }
        if page.can_read_rates {
            p { id: "tasks-rate-hint", class: "text-sm text-secondary mb-3", {tr.tasks_rate_template_hint()} }
        }
        if visible.is_empty() {
            if !needle.is_empty() {
                EmptyState { icon: "tasks", title: tr.tasks_none_match_search(typed.trim()), body: tr.tasks_none_match_search_hint(),
                    actions: rsx! {
                        Button { id: "tasks-clear-search", variant: ButtonVariant::Secondary, label: tr.tasks_clear_search(), onclick: clear_search }
                    },
                }
            } else if shown == Status::Archived {
                EmptyState { icon: "tasks", title: tr.tasks_none_archived(), body: tr.tasks_none_archived_hint() }
            } else {
                EmptyState { icon: "tasks", title: tr.tasks_none_active(), body: tr.tasks_none_active_hint() }
            }
        } else if shown == Status::Active {
            for (common, rows) in groups {
                TaskGroup { key: "{common}", common, rows, flags, busy, selected, on_row }
            }
        } else {
            ArchivedTable { rows: archived, flags, busy, restoring, on_restore }
        }
        if page.can_edit && shown == Status::Active && chosen_count > 0 {
            BulkBar { count: chosen_count, on_clear: clear_selection,
                Button { id: "tasks-bulk-remove", variant: ButtonVariant::Secondary, small: true,
                    label: tr.tasks_bulk_remove(), onclick: bulk }
            }
        }
    }
}

/// Whether the list for `status` shows the task, searched for `needle` (lower
/// case, trimmed; empty matches every name).
fn shows(task: &TaskCatalogEntry, status: Status, needle: &str) -> bool {
    task.active == (status == Status::Active)
        && (needle.is_empty() || task.name.to_lowercase().contains(needle))
}

/// What the viewer may do and see, the same for every row.
#[derive(Clone, Copy, PartialEq)]
struct Flags {
    can_edit: bool,
    can_read_rates: bool,
    can_add_to_projects: bool,
}

/// The table frame and a header with only the task's name and billable
/// columns, for the states before the catalog says what the viewer sees.
#[component]
fn Frame(children: Element) -> Element {
    let tr = crate::i18n::use_tr();
    rsx! {
        DataTable { striped: true,
            table { class: "name-table", aria_label: tr.tasks_title(),
                thead { tr {
                    th { scope: "col", {tr.tasks_column_task()} }
                    th { scope: "col", {tr.tasks_column_billable()} }
                } }
                tbody { {children} }
            }
        }
    }
}

/// One status in the status menu. Switching status empties the selection,
/// which belongs to the active list.
#[component]
fn StatusOption(
    id: &'static str,
    value: Status,
    label: String,
    status: Signal<Status>,
    selected: Signal<BTreeSet<Uuid>>,
) -> Element {
    let mut status = status;
    let mut selected = selected;
    let pick = use_callback(move |_: MouseEvent| {
        if *status.peek() != value {
            selected.write().clear();
            status.set(value);
        }
    });
    rsx! {
        MenuItem { id, selected: status() == value, onclick: pick, "{label}" }
    }
}

/// The common tasks or the others, each a table with its own select-all box.
#[component]
fn TaskGroup(
    common: bool,
    rows: Vec<TaskCatalogEntry>,
    flags: Flags,
    busy: bool,
    selected: Signal<BTreeSet<Uuid>>,
    on_row: Callback<actions::RowAction>,
) -> Element {
    let tr = crate::i18n::use_tr();
    let mut selected = selected;
    let (group_id, title, hint) = if common {
        (
            "tasks-common",
            tr.tasks_group_common(),
            tr.tasks_group_common_hint(),
        )
    } else {
        (
            "tasks-other",
            tr.tasks_group_other(),
            tr.tasks_group_other_hint(),
        )
    };
    let ids: Vec<Uuid> = rows
        .iter()
        .filter(|task| !task.synced_from_harvest)
        .map(|task| task.id)
        .collect();
    let chosen = ids.iter().filter(|id| selected.read().contains(id)).count();
    let all = chosen == ids.len();
    let toggle_all = use_callback(move |_: MouseEvent| {
        let mut picked = selected.write();
        if all {
            for id in &ids {
                picked.remove(id);
            }
        } else {
            picked.extend(ids.iter().copied());
        }
    });
    rsx! {
        section { aria_labelledby: group_id, class: "mb-6",
            h2 { id: group_id, class: "card-title mb-1", "{title}" }
            p { class: "text-sm text-secondary mb-3", "{hint}" }
            DataTable { striped: true, busy,
                table { class: "name-table", aria_label: title.clone(),
                    thead { tr {
                        th { scope: "col",
                            if flags.can_edit {
                                div { class: "flex items-center gap-3",
                                    Checkbox { id: "{group_id}-select", checked: all, mixed: chosen > 0 && !all, compact: true,
                                        label: tr.tasks_select_group(&title), onclick: toggle_all }
                                    span { {tr.tasks_column_task()} }
                                }
                            } else {
                                {tr.tasks_column_task()}
                            }
                        }
                        th { scope: "col", {tr.tasks_column_billable()} }
                        if flags.can_read_rates { th { scope: "col", {tr.tasks_rate_label()} } }
                        // Named without text: an absolutely placed `.sr-only` would
                        // escape the table's scroll container on narrow screens.
                        if flags.can_edit { th { scope: "col", aria_label: tr.action_menu() } }
                    } }
                    tbody {
                        for task in rows {
                            TaskRow { key: "{task.id}", task, flags, selected, on_row }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn TaskRow(
    task: TaskCatalogEntry,
    flags: Flags,
    selected: Signal<BTreeSet<Uuid>>,
    on_row: Callback<actions::RowAction>,
) -> Element {
    let tr = crate::i18n::use_tr();
    let mut selected = selected;
    let id = task.id;
    let checked = selected.read().contains(&id);
    let toggle = use_callback(move |_: MouseEvent| {
        let mut picked = selected.write();
        if !picked.remove(&id) {
            picked.insert(id);
        }
    });
    let synced = task.synced_from_harvest;
    rsx! {
        tr { class: if checked { "selected" },
            td {
                if flags.can_edit && !synced {
                    div { class: "flex items-center gap-3",
                        Checkbox { id: "task-select-{id}", checked, compact: true, label: String::new(),
                            labelledby: format!("task-name-{id}"), onclick: toggle }
                        span { id: "task-name-{id}", "{task.name}" }
                    }
                } else {
                    "{task.name}"
                }
                if synced {
                    span { class: "ml-2", SyncedBadge {} }
                }
            }
            td { if task.billable_default { {tr.tasks_yes()} } else { {tr.tasks_no()} } }
            if flags.can_read_rates {
                td { class: "text-mono text-sm whitespace-nowrap", {rate_label(tr, task.default_rate_cents)} }
            }
            if flags.can_edit {
                td { class: "text-right",
                    if !synced {
                        actions::TaskActions { task: task.clone(), can_add_to_projects: flags.can_add_to_projects, on_row }
                    }
                }
            }
        }
    }
}

/// The archived tasks: a plain list whose rows restore at once.
#[component]
fn ArchivedTable(
    rows: Vec<TaskCatalogEntry>,
    flags: Flags,
    busy: bool,
    restoring: Signal<Option<Uuid>>,
    on_restore: Callback<TaskCatalogEntry>,
) -> Element {
    let tr = crate::i18n::use_tr();
    let label = tr.tasks_filter_archived(rows.len());
    rsx! {
        DataTable { striped: true, busy,
            table { class: "name-table", aria_label: label,
                thead { tr {
                    th { scope: "col", {tr.tasks_column_task()} }
                    th { scope: "col", {tr.tasks_column_billable()} }
                    if flags.can_read_rates { th { scope: "col", {tr.tasks_rate_label()} } }
                    if flags.can_edit { th { scope: "col", aria_label: tr.action_menu() } }
                } }
                tbody {
                    for task in rows {
                        tr { key: "{task.id}",
                            td { "{task.name}"
                                if task.synced_from_harvest {
                                    span { class: "ml-2", SyncedBadge {} }
                                }
                            }
                            td { if task.billable_default { {tr.tasks_yes()} } else { {tr.tasks_no()} } }
                            if flags.can_read_rates {
                                td { class: "text-mono text-sm whitespace-nowrap", {rate_label(tr, task.default_rate_cents)} }
                            }
                            if flags.can_edit {
                                td { class: "text-right",
                                    if !task.synced_from_harvest {
                                        RestoreButton { task: task.clone(), restoring, on_restore }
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

#[component]
fn RestoreButton(
    task: TaskCatalogEntry,
    restoring: Signal<Option<Uuid>>,
    on_restore: Callback<TaskCatalogEntry>,
) -> Element {
    let tr = crate::i18n::use_tr();
    let id = task.id;
    let name = task.name.clone();
    let restore = use_callback(move |_: MouseEvent| on_restore.call(task.clone()));
    let running = restoring() == Some(id);
    rsx! {
        Button { id: "task-restore-{id}", variant: ButtonVariant::Secondary, small: true,
            label: if running { tr.action_restoring() } else { tr.action_restore() },
            aria_label: tr.tasks_restore_named(&name), disabled: restoring().is_some(),
            aria_busy: running.then_some("true"), onclick: restore }
    }
}
