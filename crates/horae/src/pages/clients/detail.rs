use dioxus::prelude::*;
use horae_core::{duration::format_hhmm, money::format_cents};
use uuid::Uuid;

use crate::components::{
    back_link::BackLink,
    badge::Badge,
    card::Card,
    menu::{Menu, MenuDivider, MenuItem},
    page_header::PageHeader,
    screen_state::{EmptyState, LoadError, Loading},
    table::NameCell,
    toast::{ToastId, ToastSpec, use_toast},
};
use crate::models::client::ClientDetailView;
use crate::route::Route;
use crate::server_fns;

/// The header's "Actions" trigger, where focus returns after a change.
const ACTIONS_TRIGGER: &str = "client-actions-trigger";

#[component]
pub fn ClientDetail(id: Uuid) -> Element {
    // Route reuse must discard client-local requests, errors and editors together.
    rsx! { for id in [id] { ClientDetailContent { key: "{id}", id } } }
}

#[component]
fn ClientDetailContent(id: Uuid) -> Element {
    let tr = crate::i18n::use_tr();
    let mut show_editor = use_signal(|| false);
    let mut archive_pending = use_signal(|| false);
    let binding = use_signal(|| None::<super::Binding>);
    let mut details = use_resource(move || async move {
        // An editor opened under the previous authority must not survive a refresh.
        show_editor.set(false);
        let view = server_fns::client_detail_view(id.to_string(), *binding.peek()).await?;
        super::bind(binding, view.requester)?;
        Ok::<_, ServerFnError>(view)
    });
    let retry = use_callback(move |_| details.restart());
    // The sections' reads need only the client id, so they start beside the
    // view instead of after it. Invoices start at once when the session holds
    // the grant, and otherwise once the view grants them; the view decides
    // whether they show.
    let session = crate::components::session::use_session();
    let session_reads_invoices = use_hook(|| session.reads_invoices());
    let mut projects =
        use_resource(
            move || async move { server_fns::list_projects(Some(id.to_string()), true).await },
        );
    let mut spend = use_resource(|| async { server_fns::list_project_spend(None).await });
    let wants_invoices = use_memo(move || {
        session_reads_invoices
            || matches!(&*details.read(), Some(Ok(view)) if view.can_read_invoices)
    });
    let mut invoices = use_resource(move || async move {
        if !wants_invoices() {
            return None;
        }
        Some(server_fns::list_client_invoices(id.to_string()).await)
    });
    // After a change to the client, its view and sections read again.
    let reload = use_callback(move |()| {
        details.restart();
        projects.restart();
        spend.restart();
        invoices.restart();
    });
    // The header control to refocus once a save or status change has reloaded.
    let mut refocus = use_signal(|| None::<&'static str>);
    let toasts = use_toast();
    use_effect(move || {
        if details.state()() != UseResourceState::Ready {
            return;
        }
        let managed = matches!(&*details.peek(), Some(Ok(view)) if view.can_manage);
        // Undo needs the authority to manage the client; a failed, denied or
        // rebound reload takes it off the toasts this page raised.
        if !managed {
            toasts.drop_actions();
        }
        // One-shot: a failed, denied or rebound reload consumes it without focusing.
        if let Some(opener) = refocus.take()
            && managed
        {
            super::restore_opener_focus(opener, "page-back");
        }
    });
    let mut restoring = use_signal(|| false);
    let mut status_error = use_signal(|| None::<super::status::StatusError>);
    // The loaded client's name, for the toasts.
    let name = move || match &*details.peek() {
        Some(Ok(view)) => view.details.client.name.clone(),
        _ => String::new(),
    };
    let open_editor = use_callback(move |_: MouseEvent| show_editor.set(true));
    // Restores the client from the menu, or from the Undo of the toast that
    // confirmed its archive, which then confirms the restore instead.
    let mut restore_from = move |toast: Option<ToastId>| {
        if *restoring.peek() {
            return;
        }
        restoring.set(true);
        let before = toast.and_then(|toast| toasts.begin(toast));
        let name = name();
        spawn(async move {
            let result = server_fns::set_client_active(id.to_string(), true).await;
            restoring.set(false);
            match (result, toast) {
                (Ok(_), toast) => {
                    status_error.set(None);
                    let done = ToastSpec::success(tr.clients_restored_toast(&name));
                    match toast {
                        Some(toast) => toasts.update(toast, done),
                        None => toasts.show(done),
                    };
                    refocus.set(Some(ACTIONS_TRIGGER));
                    reload.call(());
                }
                (Err(error), Some(toast)) => {
                    toasts.fail(toast, before, tr.toast_undo_failed(error.to_string()));
                }
                (Err(error), None) => {
                    status_error.set(Some(super::status::StatusError::new(id, error)));
                }
            }
        });
    };
    let restore = use_callback(move |_: MouseEvent| restore_from(None));
    let undo_archive = use_callback(move |toast: ToastId| restore_from(Some(toast)));
    // Archiving one client carries no other record, so it applies at once and
    // its toast offers Undo. One archive request at a time.
    let archive = use_callback(move |_: MouseEvent| {
        if *archive_pending.peek() {
            return;
        }
        archive_pending.set(true);
        status_error.set(None);
        let name = name();
        spawn(async move {
            let result = server_fns::set_client_active(id.to_string(), false).await;
            archive_pending.set(false);
            match result {
                Ok(_) => {
                    toasts.show(
                        ToastSpec::success(tr.clients_archived_toast(&name))
                            .with_action(tr.toast_undo(), undo_archive),
                    );
                    refocus.set(Some(ACTIONS_TRIGGER));
                    reload.call(());
                }
                Err(error) => status_error.set(Some(super::status::StatusError::new(id, error))),
            }
        });
    });
    let ready = details.state()() == UseResourceState::Ready;
    let data = details.read();
    // Billing visibility is a separate grant and never implies management.
    // A reloading resource keeps its previous value, so require a settled one.
    let can_manage = ready && matches!(&*data, Some(Ok(view)) if view.can_manage);
    let synced = matches!(&*data, Some(Ok(view)) if view.synced_from_harvest);
    let mirror_read_only = crate::components::synced::use_mirror_read_only();
    let can_read_invoices = ready && matches!(&*data, Some(Ok(view)) if view.can_read_invoices);

    rsx! {
        div { class: "client-detail min-w-0",
            BackLink { to: Route::ClientList { filter: Default::default() }, label: "Back to Clients" }
            if !ready && !matches!(&*data, Some(Err(_))) {
                Loading { label: "Loading client…" }
            } else if let Some(Err(error)) = &*data {
                LoadError { error: error.clone(), what: "this client", retry, pending: !ready, focus_on_recovery: "page-back" }
            } else if let Some(Ok(ClientDetailView { details: detail, .. })) = &*data {
                div { class: "border-b mb-4",
                    PageHeader {
                        title: detail.client.name.clone(),
                        context: rsx! { "Added to Horae {detail.client.created_at.format(\"%d %b %Y\")}" },
                        meta: rsx! {
                            span { class: "text-mono text-xs text-secondary rounded-full border bg-tertiary px-2 py-1",
                                "{detail.client.currency.trim()}"
                            }
                            if !detail.client.active { Badge { variant: "neutral", "Archived" } }
                            if synced { crate::components::synced::SyncedBadge {} }
                        },
                        actions: can_manage.then(|| rsx! {
                            if detail.client.active && !mirror_read_only() {
                                Link { to: Route::NewInvoiceForClient { client: id.to_string() }, class: "btn btn-primary", "New invoice" }
                                Link { to: Route::NewProjectForClient { client: id.to_string() }, class: "btn btn-secondary", "New project" }
                            }
                            if !synced {
                            Menu { id: "client-actions", align_right: true, trigger_class: "text-sm py-3 px-5",
                                label: if restoring() { tr.clients_restoring() } else { tr.action_menu() }, busy: restoring(),
                                MenuItem { id: "client-edit", onclick: open_editor, {tr.clients_edit()} }
                                MenuDivider {}
                                if detail.client.active {
                                    MenuItem { id: "client-status", disabled: archive_pending(), onclick: archive,
                                        {tr.clients_archive()}
                                    }
                                } else {
                                    MenuItem { id: "client-status", disabled: restoring(), onclick: restore,
                                        if restoring() { {tr.clients_restoring()} } else { {tr.clients_restore()} }
                                    }
                                }
                            }
                            }
                        }),
                    }
                }
                if let Some(error) = status_error() {
                    super::status::StatusAlert { error }
                }
                div { class: "client-detail-grid grid gap-4 items-start",
                    ClientProjects { client_id: id, projects, spend }
                    div { class: "flex flex-col gap-4 min-w-0",
                        Card { title: "Billing", id: "client-billing-title", class: "min-w-0",
                            p { class: "text-sm wrap-anywhere m-0 mb-4",
                                if let Some(address) = detail.client.address.as_deref().filter(|value| !value.trim().is_empty()) {
                                    for line in address.lines() { span { class: "block", "{line}" } }
                                } else { "No billing address set" }
                            }
                            dl { class: "text-sm m-0 flex flex-col gap-3",
                                if let Some(billing) = &detail.billing {
                                    div { class: "flex flex-wrap justify-between gap-2 border-t pt-3",
                                        dt { class: "text-secondary", "Default rate" }
                                        dd { class: "text-mono m-0 wrap-anywhere",
                                            {billing.default_rate_cents.map(|rate| format!("{} / h", format_cents(rate, detail.client.currency.trim()))).unwrap_or_else(|| "Not set".into())}
                                        }
                                    }
                                }
                                div { class: "flex flex-wrap justify-between gap-2",
                                    dt { class: "text-secondary", "Tax ID" }
                                    dd { class: "text-mono m-0 wrap-anywhere",
                                        "{detail.client.tax_id.as_deref().filter(|value| !value.trim().is_empty()).unwrap_or(\"Not set\")}"
                                    }
                                }
                            }
                        }
                        if can_read_invoices { ClientInvoices { invoices } }
                    }
                }
            }
            super::form::ClientEditor { open: show_editor() && can_manage, client_id: Some(id), focus_fallback: "page-back",
                on_dismiss: move |_| show_editor.set(false),
                on_saved: move |_| {
                    toasts.success(tr.clients_saved_toast());
                    refocus.set(Some(ACTIONS_TRIGGER));
                    show_editor.set(false);
                    reload.call(());
                },
            }
        }
    }
}

#[component]
fn ClientProjects(
    client_id: Uuid,
    mut projects: Resource<Result<Vec<crate::models::Project>, ServerFnError>>,
    mut spend: Resource<Result<Vec<crate::models::ProjectSpend>, ServerFnError>>,
) -> Element {
    let retry = use_callback(move |_| projects.restart());
    let ready = projects.state()() == UseResourceState::Ready;
    let spend_ready = spend.state()() == UseResourceState::Ready;
    let data = projects.read();
    let spend_data = spend.read();
    let totals = spend_ready
        .then(|| spend_data.as_ref().and_then(|result| result.as_ref().ok()))
        .flatten();

    rsx! {
        section { class: "card p-0 min-w-0 overflow-hidden", aria_labelledby: "client-projects-title",
            div { class: "flex flex-wrap items-center gap-3 px-5 py-4 border-b",
                h2 { id: "client-projects-title", tabindex: "-1", class: "card-title m-0", "Projects" }
                if ready {
                    if let Some(Ok(rows)) = &*data {
                        span { class: "text-xs text-secondary",
                            "{rows.iter().filter(|project| project.active).count()} active · {rows.iter().filter(|project| !project.active).count()} inactive"
                        }
                    }
                }
                Link { to: Route::ProjectsForClient { client: client_id.to_string() }, class: "text-sm font-semibold ml-auto", "View in Projects" }
            }
            if !ready && !matches!(&*data, Some(Err(_))) {
                Loading { label: "Loading projects…", class: "p-5" }
            } else if let Some(Ok(rows)) = &*data {
                if rows.is_empty() {
                    EmptyState { icon: "projects", title: "No projects to show", inset: true,
                        body: "Projects of this client that you can see appear here.",
                    }
                } else {
                    if !spend_ready {
                        Loading { label: "Loading project totals…", class: "px-5" }
                    } else if let Some(Err(_)) = &*spend_data {
                        div { class: "alert alert-danger m-4", role: "alert",
                            "Could not load project totals. "
                            button { r#type: "button", class: "btn btn-secondary btn-sm",
                                onclick: move |_| spend.restart(), "Try again" }
                        }
                    }
                    div { class: "overflow-x-auto", role: "region", aria_label: "Client projects", tabindex: "0",
                        table { class: "name-table",
                            thead { tr {
                                th { scope: "col", "Project" }
                                th { scope: "col", class: "text-right", "Hours" }
                                th { scope: "col", class: "text-right", "Spent" }
                                th { scope: "col", "Status" }
                            } }
                            tbody {
                                for project in rows {
                                    {
                                        let total = totals.and_then(|rows| rows.iter().find(|row| row.project_id == project.id));
                                        let hours = total.map(|row| format_hhmm(row.spent_minutes)).unwrap_or_else(|| "—".into());
                                        let amount = total.and_then(|row| row.spent_cents).map(|cents| format_cents(cents, project.currency.trim())).unwrap_or_else(|| "—".into());
                                        rsx! { tr { key: "{project.id}",
                                            NameCell { secondary: rsx! { "{project.project_type.label()} · {project.currency.trim()}" },
                                                Link { to: Route::ProjectDetail { id: project.id }, class: "text-strong wrap-anywhere",
                                                    if let Some(code) = &project.code { "[{code}] " }
                                                    "{project.name}"
                                                }
                                            }
                                            td { class: "text-mono text-right whitespace-nowrap", "{hours}" }
                                            td { class: "text-mono text-right whitespace-nowrap", "{amount}" }
                                            td { if project.active { Badge { variant: "success", "Active" } } else { Badge { variant: "neutral", "Inactive" } } }
                                        } }
                                    }
                                }
                            }
                        }
                    }
                }
            } else if let Some(Err(error)) = &*data {
                LoadError { error: error.clone(), what: "projects", retry, pending: !ready, inset: true,
                    focus_on_recovery: "client-projects-title",
                }
            }
        }
    }
}

#[component]
fn ClientInvoices(
    mut invoices: Resource<Option<Result<Vec<crate::models::Invoice>, ServerFnError>>>,
) -> Element {
    let retry = use_callback(move |_| invoices.restart());
    // `Some(None)`: not started yet, because the grant was still unknown.
    let read = invoices.read();
    let data = read.as_ref().and_then(Option::as_ref);
    let ready = invoices.state()() == UseResourceState::Ready && data.is_some();
    rsx! {
        Card { title: "Invoices", id: "client-invoices-title", focusable: true, class: "min-w-0",
            if !ready && !matches!(data, Some(Err(_))) {
                Loading { label: "Loading invoices…" }
            } else if let Some(Ok(rows)) = data {
                if rows.is_empty() {
                    EmptyState { icon: "invoices", title: "No invoices yet", inset: true,
                        body: "Invoices generated for this client appear here.",
                    }
                } else {
                    ul { role: "list", class: "data-list",
                        for invoice in rows {
                            li { key: "{invoice.id}", class: "flex flex-wrap items-center justify-between gap-2 text-sm",
                                Link { to: Route::InvoiceDetail { id: invoice.id }, class: "font-semibold wrap-anywhere", "{invoice.number}" }
                                span { class: "text-mono text-secondary wrap-anywhere", "{format_cents(invoice.total_cents, invoice.currency.trim())}" }
                                super::super::invoices::StatusBadge { shown: super::super::invoices::Shown::Status(invoice.status) }
                            }
                        }
                    }
                }
            } else if let Some(Err(error)) = data {
                LoadError { error: error.clone(), what: "invoices", retry, pending: !ready, inset: true,
                    focus_on_recovery: "client-invoices-title",
                }
            }
        }
    }
}
