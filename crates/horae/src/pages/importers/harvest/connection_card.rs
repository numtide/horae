use dioxus::prelude::*;
use horae_core::importers::harvest::types::ConnectionStatus;

use super::change_account::ChangeAccount;
use super::{Conn, HarvestLogo};
use crate::components::back_link::BackLink;
use crate::components::confirm_dialog::ConfirmDialog;
use crate::components::menu::{Menu, MenuDivider};
use crate::components::page_header::PageHeader;
use crate::route::Route;
use crate::server_fns;

/// The page header: Harvest, its connection status, what to do next and the
/// menu (CSV, check, OAuth app, change account, disconnect); then the account.
#[component]
pub(super) fn ConnectionCard(
    connection: Conn,
    /// The latest run found that Harvest no longer accepts the connection.
    #[props(default)]
    refused: bool,
    /// A run on this page is queued or running. `active_imports` is read
    /// only with the connection, so it misses a run started since.
    #[props(default)]
    importing: bool,
    /// Whether a CSV can be imported: not while the mirror is on or paused.
    csv: bool,
    /// What there is to do next, before the menu.
    actions: Element,
    on_check: EventHandler<()>,
    on_changed: EventHandler<()>,
) -> Element {
    let tr = crate::i18n::use_tr();
    let toasts = crate::components::toast::use_toast();
    let navigator = use_navigator();
    let mut busy = use_signal(|| false);
    let mut confirm_disconnect = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let change = use_signal(|| None::<ConnectionStatus>);
    let loaded = connection.ready().cloned().map(|mut status| {
        if importing {
            status.active_imports = status.active_imports.max(1);
        }
        status
    });
    let account = loaded.as_ref().and_then(|s| s.account_id.clone());
    let connected = loaded.as_ref().is_some_and(|s| s.connected);
    let identity = loaded.as_ref().and_then(|s| s.identity.clone());
    let limited = loaded
        .as_ref()
        .is_some_and(ConnectionStatus::limited_access);
    let refused = refused && connected;
    let label = if refused {
        "Access refused"
    } else {
        connection.label()
    };
    let tone = if refused {
        "badge-danger"
    } else {
        connection.tone()
    };

    let disconnect = move |_| async move {
        if *busy.peek() {
            return;
        }
        busy.set(true);
        error.set(None);
        match server_fns::harvest_disconnect().await {
            Ok(()) => {
                confirm_disconnect.set(false);
                toasts.success(tr.harvest_disconnected_toast());
                on_changed.call(());
            }
            Err(e) => error.set(Some(format!(
                "Could not disconnect Harvest. Check the connection before trying again. {e}"
            ))),
        }
        busy.set(false);
    };
    let dismiss = use_callback(move |_| {
        if !*busy.peek() {
            confirm_disconnect.set(false);
        }
    });

    rsx! {
        BackLink { to: Route::ImporterIndex {}, label: "Back to Importers" }
        PageHeader { title: "Harvest",
            leading: rsx! { HarvestLogo {} },
            meta: rsx! {
                span { class: "badge {tone} badge-sm", "data-testid": "connection-status", "{label}" }
            },
            actions: rsx! {
                {actions}
                Menu { id: "harvest-connection", label: tr.action_menu(), align_right: true,
                    trigger_class: "text-sm py-3 px-5",
                    if csv {
                        button { r#type: "button", role: "menuitem", tabindex: "-1", class: "menu-item",
                            "data-testid": "use-csv".to_owned(),
                            onclick: move |_| { navigator.push(Route::HarvestCsv {}); },
                            {tr.harvest_menu_csv()}
                        }
                    }
                    if loaded.as_ref().is_some_and(|s| s.configured) {
                        if csv { MenuDivider {} }
                        button { r#type: "button", role: "menuitem", tabindex: "-1", class: "menu-item",
                            "data-testid": "refresh-connection".to_owned(),
                            onclick: move |_| on_check.call(()),
                            {tr.harvest_menu_check()}
                        }
                        button { r#type: "button", role: "menuitem", tabindex: "-1", class: "menu-item",
                            "data-testid": "harvest-oauth-app".to_owned(),
                            onclick: move |_| { navigator.push(Route::HarvestOAuth { focus: Default::default() }); },
                            {tr.harvest_menu_oauth()}
                        }
                    }
                    if let Some(status) = loaded.clone().filter(|s| s.account_id.is_some()) {
                        MenuDivider {}
                        {
                            let blocker = status.change_account_blocker();
                            rsx! {
                                button { r#type: "button", role: "menuitem", tabindex: "-1",
                                    class: if blocker.is_some() { "menu-item disabled" } else { "menu-item" },
                                    "data-testid": "change-account".to_owned(),
                                    // aria-disabled, not disabled: menu.js skips disabled
                                    // items, and the reason would never be read out.
                                    disabled: busy(),
                                    aria_disabled: blocker.is_some(),
                                    onclick: {
                                        let mut change = change;
                                        move |_| {
                                            if blocker.is_none() {
                                                change.set(Some(status.clone()));
                                            }
                                        }
                                    },
                                    {tr.harvest_menu_change_account()}
                                    if let Some(reason) = blocker {
                                        span { class: "himp-menu-hint", {tr.harvest_menu_unavailable(reason)} }
                                    }
                                }
                            }
                        }
                        if connected {
                            {
                                let blocker = loaded.as_ref().and_then(ConnectionStatus::disconnect_blocker);
                                rsx! {
                                    button { r#type: "button", role: "menuitem", tabindex: "-1",
                                        class: if blocker.is_some() { "menu-item disabled" } else { "menu-item danger" },
                                        "data-testid": "disconnect-harvest".to_owned(),
                                        disabled: busy(),
                                        aria_disabled: blocker.is_some(),
                                        onclick: move |_| {
                                            if blocker.is_none() {
                                                error.set(None);
                                                confirm_disconnect.set(true);
                                            }
                                        },
                                        {tr.harvest_menu_disconnect()}
                                        if let Some(reason) = blocker {
                                            span { class: "himp-menu-hint", {tr.harvest_menu_unavailable(reason)} }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            },
        }
        if let Some(account) = &account {
            dl { class: "text-sm flex items-center gap-4 flex-wrap m-0 mb-6", "data-testid": "harvest-identity",
                div { class: "flex items-center gap-2",
                    dt { class: "text-secondary", {tr.harvest_account_label()} }
                    dd { class: "flex items-center gap-2 m-0",
                        if let Some(company) = identity.as_ref().and_then(|identity| identity.company.as_ref()) { span { "{company}" } }
                        span { class: "text-mono text-secondary", "{account}" }
                    }
                }
                if let Some(identity) = &identity {
                    if !identity.user.is_empty() {
                        div { class: "flex items-center gap-2",
                            dt { class: "text-secondary", {tr.harvest_user_label()} }
                            dd { class: "m-0", "{identity.user}" }
                        }
                    }
                    if let Some(role) = identity.role {
                        div { class: "flex items-center gap-2",
                            dt { class: "text-secondary", {tr.harvest_role_label()} }
                            dd { class: "m-0",
                                if limited {
                                    span { class: "badge badge-warning badge-sm", {tr.harvest_role(role.as_str())} }
                                } else {
                                    {tr.harvest_role(role.as_str())}
                                }
                            }
                        }
                    }
                }
            }
            if limited {
                div { class: "alert alert-warning mb-6", role: "status", "data-testid": "harvest-limited", {tr.harvest_limited()} }
            }
        }
        if let Some(message) = error() {
            if !confirm_disconnect() {
                div { class: "alert alert-danger mb-4", role: "alert", "{message}" }
            }
        }
        ConfirmDialog { id: "harvest-disconnect", labelledby: "harvest-disconnect-title", open: confirm_disconnect(), busy: busy(),
            title: "Disconnect Harvest?",
            confirm_label: if busy() { "Disconnecting…" } else { "Disconnect Harvest" },
            on_confirm: disconnect,
            on_dismiss: dismiss,
            if confirm_disconnect() {
                p {
                    "Horae deletes its access to Harvest"
                    if let Some(account) = &account { " account " span { class: "text-mono", "{account}" } }
                    ". Clients, projects and time already imported stay as they are."
                }
                p { "You can reconnect later, but only to this same account." }
                if let Some(message) = error() { p { role: "alert", class: "text-danger", "{message}" } }
            }
        }
        ChangeAccount { inspected: change, busy, on_changed }
    }
}
