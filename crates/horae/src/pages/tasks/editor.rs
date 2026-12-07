use super::*;
use crate::components::{
    controls::Checkbox,
    form::{FormGroup, Input},
    modal::{Modal, ModalAction, ModalActions, ModalBody, ModalHeader},
    select_field::SelectField,
};
use crate::models::task::TaskRateEdit;
use horae_core::money::parse_cents;

#[derive(Clone, PartialEq)]
pub(super) struct Selection {
    pub task: Option<TaskCatalogEntry>,
    pub requester: PermissionRequester,
    pub can_edit_rates: bool,
    pub can_add_to_projects: bool,
}

/// The dialog that creates or edits a task.
#[component]
pub(super) fn TaskEditor(
    selected: Signal<Option<Selection>>,
    on_saved: Callback<ToastSpec>,
    on_denied: Callback<()>,
) -> Element {
    let mut selected = selected;
    let busy = use_signal(|| false);
    let dismiss = use_callback(move |()| {
        if !*busy.peek() {
            selected.set(None);
        }
    });
    let key = selected
        .read()
        .as_ref()
        .and_then(|selection| selection.task.as_ref())
        .map(|task| task.id.to_string())
        .unwrap_or_else(|| "new".into());
    rsx! {
        Modal { id: "task-editor", labelledby: "task-editor-title", open: selected.read().is_some(), busy: busy(),
            focus_fallback: Some("tasks-title"),
            on_dismiss: dismiss,
            if let Some(selection) = selected() {
                TaskForm { key: "{key}", selection, busy, on_saved, on_denied }
            }
        }
    }
}

#[component]
fn TaskForm(
    selection: Selection,
    busy: Signal<bool>,
    on_saved: Callback<ToastSpec>,
    on_denied: Callback<()>,
) -> Element {
    let tr = crate::i18n::use_tr();
    let mut busy = busy;
    let task = selection.task.clone();
    let mut name = use_signal(|| {
        task.as_ref()
            .map(|task| task.name.clone())
            .unwrap_or_default()
    });
    let mut billable = use_signal(|| task.as_ref().is_none_or(|task| task.billable_default));
    let mut common = use_signal(|| task.as_ref().is_some_and(|task| task.is_default));
    let mut add_all = use_signal(|| false);
    let mut rate_action =
        use_signal(|| if task.is_none() { "set" } else { "preserve" }.to_string());
    let mut amount = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let task_id = task.as_ref().map(|task| task.id);
    let requester = selection.requester;
    let can_edit_rates = selection.can_edit_rates;
    let can_add_to_projects = selection.can_add_to_projects;
    let toggle_billable = use_callback(move |_: MouseEvent| billable.set(!billable()));
    let toggle_common = use_callback(move |_: MouseEvent| common.set(!common()));
    let toggle_add_all = use_callback(move |_: MouseEvent| add_all.set(!add_all()));
    let pick_rate_action = use_callback(move |value: String| rate_action.set(value));
    let type_name = use_callback(move |event: FormEvent| name.set(event.value()));
    let type_amount = use_callback(move |event: FormEvent| amount.set(event.value()));
    let submit = use_callback(move |event: FormEvent| {
        event.prevent_default();
        if busy() {
            return;
        }
        if name.read().trim().is_empty() {
            error.set(Some(tr.tasks_name_required()));
            return;
        }
        let rate = match rate_action.read().as_str() {
            "set" if task_id.is_none() && amount.read().trim().is_empty() => {
                TaskRateEdit::Preserve {}
            }
            "clear" if can_edit_rates => TaskRateEdit::Clear {},
            "set" if can_edit_rates => {
                let typed = amount.read();
                match RateTemplate::parse(&typed) {
                    Ok(template) => TaskRateEdit::Set {
                        amount_cents: template.hundredths(),
                    },
                    // Zero is no rate.
                    Err(_) if parse_cents(&typed).is_ok_and(|cents| cents == 0) => {
                        TaskRateEdit::Clear {}
                    }
                    Err(_) => {
                        error.set(Some(tr.tasks_rate_invalid()));
                        return;
                    }
                }
            }
            _ => TaskRateEdit::Preserve {},
        };
        busy.set(true);
        error.set(None);
        let (edited_name, edited_billable, edited_common) = (name(), billable(), common());
        let add_to_all = task_id.is_none() && can_add_to_projects && add_all();
        spawn(async move {
            let saved = match task_id {
                Some(id) => {
                    server_fns::update_task(
                        id.to_string(),
                        edited_name,
                        edited_billable,
                        edited_common,
                        rate,
                        requester,
                    )
                    .await
                }
                None => {
                    server_fns::create_task(
                        edited_name,
                        edited_billable,
                        edited_common,
                        rate,
                        requester,
                    )
                    .await
                }
            };
            let toast = match (&saved, add_to_all) {
                (Ok(created), true) => {
                    // The task exists now: a failure here is reported, not undone.
                    match server_fns::add_task_to_all_projects(created.id.to_string(), requester)
                        .await
                    {
                        // A new task has no links to turn back on.
                        Ok(links) => ToastSpec::success(tr.tasks_created_added(links.added)),
                        Err(_) => ToastSpec {
                            kind: ToastKind::Warning,
                            ..ToastSpec::success(tr.tasks_created_not_added())
                        },
                    }
                }
                _ if task_id.is_some() => ToastSpec::success(tr.tasks_updated()),
                _ => ToastSpec::success(tr.tasks_created()),
            };
            busy.set(false);
            match outcome(saved, |_| toast) {
                Outcome::Done(toast) => on_saved.call(toast),
                Outcome::Denied => on_denied.call(()),
                Outcome::Refused(message) => error.set(Some(message)),
                Outcome::Unconfirmed => error.set(Some(tr.tasks_save_unconfirmed())),
            }
        });
    });
    let primary = ModalAction::submit(
        if busy() {
            tr.tasks_saving()
        } else {
            tr.tasks_save()
        },
        "task-edit-form",
    )
    .id("task-save")
    .disabled(busy());
    let title = if task_id.is_some() {
        tr.tasks_editor_edit()
    } else {
        tr.tasks_editor_new()
    };
    rsx! {
        ModalActions { primary }
        ModalHeader { id: "task-editor-title", title }
        ModalBody {
            form { id: "task-edit-form", onsubmit: submit,
                if let Some(message) = error() { p { id: "task-edit-error", role: "alert", class: "alert alert-danger", "{message}" } }
                FormGroup { id: "task-name", label: tr.tasks_name_label(),
                    Input { id: "task-name", value: name(), disabled: busy(), oninput: type_name }
                }
                div { class: "flex flex-col gap-3",
                    Checkbox { id: "task-billable", label: tr.tasks_column_billable(), checked: billable(), disabled: busy(), onclick: toggle_billable }
                    div {
                        Checkbox { id: "task-common", hint_id: "task-common-hint".to_string(), label: tr.tasks_common_label(), checked: common(), disabled: busy(), onclick: toggle_common }
                        p { id: "task-common-hint", class: "form-hint", {tr.tasks_common_hint()} }
                    }
                    if task_id.is_none() && can_add_to_projects {
                        div {
                            Checkbox { id: "task-add-all", hint_id: "task-add-all-hint".to_string(), label: tr.tasks_add_all_label(), checked: add_all(), disabled: busy(), onclick: toggle_add_all }
                            p { id: "task-add-all-hint", class: "form-hint", {tr.tasks_add_all_hint()} }
                        }
                    }
                }
                p { class: "form-hint", {tr.tasks_defaults_hint()} }
                if can_edit_rates {
                    if let Some(task) = &task {
                        p { class: "text-sm text-secondary mt-3", {tr.tasks_rate_current(rate_label(tr, task.default_rate_cents))} }
                        FormGroup { id: "task-rate-action", label: tr.tasks_rate_label(),
                            SelectField { id: "task-rate-action", label: tr.tasks_rate_label(), disabled: busy(), selected: rate_action(),
                                options: vec![
                                    ("preserve".into(), tr.tasks_rate_keep()),
                                    ("set".into(), tr.tasks_rate_set()),
                                    ("clear".into(), tr.tasks_rate_clear()),
                                ],
                                onselect: pick_rate_action,
                            }
                        }
                    }
                    if rate_action() == "set" {
                        // An existing task also has the rate action select, named for the rate.
                        FormGroup { id: "task-rate", label: if task_id.is_some() { tr.tasks_rate_amount_label() } else { tr.tasks_rate_label() },
                            Input { id: "task-rate", value: amount(), disabled: busy(), oninput: type_amount }
                        }
                        p { class: "form-hint", {tr.tasks_rate_template_hint()} }
                        if task_id.is_none() { p { class: "form-hint", {tr.tasks_rate_optional_hint()} } }
                    }
                }
            }
        }
    }
}
