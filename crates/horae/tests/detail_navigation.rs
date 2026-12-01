#![cfg(feature = "server")]

//! Exercise the production detail pages through Dioxus routing, with controlled
//! server responses. This checks client resource identity, not HTTP or DB access.

use std::cell::RefCell;
use std::rc::Rc;

use dioxus::history::MemoryHistory;
use dioxus::prelude::*;
use dioxus::router::Navigator;
use dioxus::router::components::HistoryProvider;
use futures_util::FutureExt;
use horae_core::types::{InvoiceStatus, ProjectRole};
use tokio::sync::oneshot;
use uuid::Uuid;

#[path = "../src/components/back_link.rs"]
pub mod back_link;
#[path = "../src/components/badge.rs"]
pub mod badge;
#[path = "../src/components/button.rs"]
pub mod button;
#[path = "../src/components/card.rs"]
pub mod card;
#[path = "../src/components/combobox.rs"]
pub mod combobox;
#[path = "../src/components/confirm_dialog.rs"]
pub mod confirm_dialog;
#[path = "../src/components/controls.rs"]
pub mod controls;
#[path = "../src/components/date_field.rs"]
pub mod date_field;
#[path = "../src/components/date_picker.rs"]
pub mod date_picker;
#[allow(dead_code)]
#[path = "../src/components/debounce.rs"]
pub mod debounce;
#[path = "../src/components/filter_bar.rs"]
pub mod filter_bar;
#[path = "../src/components/form.rs"]
pub mod form;
#[allow(dead_code)]
#[path = "../src/i18n.rs"]
mod i18n;
#[path = "../src/components/icons.rs"]
pub mod icons;
#[path = "../src/components/menu.rs"]
pub mod menu;
#[path = "../src/components/modal.rs"]
pub mod modal;
#[path = "../src/components/page_header.rs"]
pub mod page_header;
#[allow(dead_code)]
#[path = "../src/components/screen_state.rs"]
pub mod screen_state;
#[path = "../src/components/select_field.rs"]
pub mod select_field;
#[path = "../src/components/session.rs"]
pub mod session;
#[path = "../src/components/table.rs"]
pub mod table;
#[path = "../src/components/toast.rs"]
pub mod toast;
#[allow(dead_code)]
#[path = "../src/components/today.rs"]
pub mod today;
#[allow(dead_code)]
#[path = "../src/components/synced.rs"]
pub mod synced;
mod components {
    pub use super::{
        back_link, badge, button, card, combobox, confirm_dialog, controls, date_field, debounce,
        filter_bar, form, icons, menu, modal, page_header, screen_state, select_field, session,
        synced, table, toast, today,
    };
}
#[path = "../src/pages/clients.rs"]
mod clients;
#[path = "../src/pages/new_project/edit_return.rs"]
mod edit_return;
#[path = "../src/pages/invoices.rs"]
mod invoices;
#[path = "../src/pages/projects.rs"]
mod projects;
pub use horae_types::{
    assignment, client, invoice, organization, own_permissions, permission_editor, project,
    project_creation, task, user,
};
mod models {
    pub use super::{
        client, invoice, organization, own_permissions, permission_editor, project,
        project_creation, user,
    };
    pub use super::{
        client::Client,
        invoice::Invoice,
        organization::{OrgBranding, branding_value_error},
        project::{Project, ProjectBudgetOverview, ProjectDetails, ProjectTagLink},
        server_fns::ProjectSpend,
    };
}

type InvoiceResponse = Result<invoice::InvoiceDetailView, ServerFnError>;
type AssignmentResponse = Result<Vec<assignment::Assignment>, ServerFnError>;
type ProjectDetailsResponse = Result<project::ProjectDetails, ServerFnError>;
type DeferredResponse<T> = Rc<RefCell<Option<oneshot::Receiver<Result<T, ServerFnError>>>>>;

#[path = "detail_navigation/clients.rs"]
mod client_tests;
#[path = "detail_navigation/detail.rs"]
mod detail_tests;
#[path = "detail_navigation/overview.rs"]
mod overview_tests;
type ClientDetailsResponse = Result<client::ClientDetails, ServerFnError>;
type ClientInvoicesResponse = Result<Vec<invoice::Invoice>, ServerFnError>;
type ClientProjectsResponse = Result<Vec<project::Project>, ServerFnError>;
/// The projects one status change touched, and the status it set.
type ProjectStatusChange = (Vec<Uuid>, bool);
type ProjectSpendResponse = Result<Vec<server_fns::ProjectSpend>, ServerFnError>;

#[derive(Clone, Default)]
struct Probe {
    member: bool,
    /// A member who reads invoices but may not prepare them.
    invoice_reader: bool,
    /// The own-permissions read fails.
    permissions_fail: bool,
    /// Reads clients without managing them or their invoices.
    reader: bool,
    /// Opt-in for tests that refresh Clients through a status change; every
    /// other navigation mutation stays fail-fast.
    allow_client_activity: bool,
    /// Opt-in for tests that archive or restore from the project list; each
    /// change is recorded and applied to `overview`.
    allow_project_activity: bool,
    project_status_changes: Rc<RefCell<Vec<ProjectStatusChange>>>,
    client_overview_requests: Rc<RefCell<Vec<Option<permission_editor::PermissionRequester>>>>,
    client_overview_response: DeferredResponse<client::ClientOverview>,
    client_view_requests: Rc<RefCell<Vec<Option<permission_editor::PermissionRequester>>>>,
    client_view_response: DeferredResponse<client::ClientDetailView>,
    client_status_changes: Rc<RefCell<Vec<(Uuid, bool)>>>,
    client_requests: Rc<RefCell<Vec<Uuid>>>,
    client_invoice_requests: Rc<RefCell<Vec<Uuid>>>,
    client_response: Rc<RefCell<Option<oneshot::Receiver<ClientDetailsResponse>>>>,
    client_invoice_response: Rc<RefCell<Option<oneshot::Receiver<ClientInvoicesResponse>>>>,
    client_projects_response: Rc<RefCell<Option<oneshot::Receiver<ClientProjectsResponse>>>>,
    project_spend_response: Rc<RefCell<Option<oneshot::Receiver<ProjectSpendResponse>>>>,
    initial_path: Option<String>,
    requests: Rc<RefCell<Vec<Uuid>>>,
    assignment_requests: Rc<RefCell<Vec<Uuid>>>,
    detail_requests: Rc<RefCell<Vec<Uuid>>>,
    task_requests: Rc<RefCell<Vec<Uuid>>>,
    navigator: Rc<RefCell<Option<Navigator>>>,
    scope: Rc<RefCell<Option<ScopeId>>>,
    response: Rc<RefCell<Option<oneshot::Receiver<InvoiceResponse>>>>,
    assignment_response: Rc<RefCell<Option<oneshot::Receiver<AssignmentResponse>>>>,
    detail_response: Rc<RefCell<Option<oneshot::Receiver<ProjectDetailsResponse>>>>,
    overview: Rc<RefCell<Option<project::ProjectOverview>>>,
    overview_requests: Rc<RefCell<Vec<Option<permission_editor::PermissionRequester>>>>,
    overview_response: DeferredResponse<project::ProjectOverview>,
    auxiliary_requesters: Rc<RefCell<Vec<Option<permission_editor::PermissionRequester>>>>,
    client_catalog_reads: Rc<RefCell<usize>>,
    detail_view: Rc<RefCell<Option<project::ProjectDetailView>>>,
    detail_view_requests: Rc<RefCell<Vec<Option<permission_editor::PermissionRequester>>>>,
    detail_view_response: DeferredResponse<project::ProjectDetailView>,
    tag_response: DeferredResponse<Vec<project::ProjectTagLink>>,
}

fn app(probe: Probe) -> Element {
    let initial_path = probe
        .initial_path
        .clone()
        .unwrap_or_else(|| format!("/invoices/{}", Uuid::from_u128(1)));
    use_context_provider(|| probe);
    // AppLayout provides the session above every page.
    session::use_session_provider()?;
    rsx! {
        HistoryProvider {
            history: move |_| Rc::new(MemoryHistory::with_initial_path(initial_path.clone())) as Rc<dyn History>,
            Router::<route::Route> {}
        }
    }
}

mod route {
    pub use super::clients::ClientFilter;
    pub use super::edit_return::EditReturn;
    pub use super::invoices::InvoiceFilter;
    pub use super::projects::ProjectFilter;
    use super::*;
    use clients::{ClientDetail, ClientList};
    use invoices::{
        DuplicateInvoice, EditInvoice, InvoiceDetail, InvoiceList, InvoiceSettings, NewInvoice,
        NewInvoiceForClient,
    };
    use projects::{ProjectDetail, ProjectList, ProjectsForClient};

    #[derive(Clone, PartialEq, Routable)]
    pub enum Route {
        #[layout(Layout)]
        #[route("/clients?:..filter")]
        ClientList { filter: ClientFilter },
        #[route("/clients/:id")]
        ClientDetail { id: Uuid },
        #[route("/invoices?:..filter")]
        InvoiceList { filter: InvoiceFilter },
        #[route("/invoices/new")]
        NewInvoice {},
        #[route("/invoices/new/client/:client")]
        NewInvoiceForClient { client: String },
        #[route("/invoices/new/client/:client/from/:source")]
        DuplicateInvoice { client: String, source: Uuid },
        #[route("/invoices/settings")]
        InvoiceSettings {},
        #[route("/invoices/:id/edit")]
        EditInvoice { id: Uuid },
        #[route("/invoices/:id")]
        InvoiceDetail { id: Uuid },
        #[route("/projects?:..filter")]
        ProjectList { filter: ProjectFilter },
        #[route("/projects/client/:client")]
        ProjectsForClient { client: String },
        #[route("/projects/new")]
        NewProject {},
        #[route("/projects/new/client/:client")]
        NewProjectForClient { client: String },
        #[route("/projects/:id/edit?:..return_to")]
        EditProject { id: Uuid, return_to: EditReturn },
        #[route("/projects/:id")]
        ProjectDetail { id: Uuid },
        #[route("/admin/importers")]
        ImporterIndex {},
        #[route("/approvals?:week")]
        Approvals { week: String },
    }

    #[component]
    fn Approvals(week: String) -> Element {
        rsx! { h1 { "Approvals {week}" } }
    }

    #[component]
    fn NewProject() -> Element {
        rsx! { h1 { "New project" } }
    }

    #[component]
    fn NewProjectForClient(client: String) -> Element {
        rsx! { h1 { "New project for {client}" } }
    }

    #[component]
    fn EditProject(id: Uuid, return_to: EditReturn) -> Element {
        let _ = return_to;
        rsx! { h1 { "Edit project {id}" } }
    }

    #[component]
    fn ImporterIndex() -> Element {
        rsx! { h1 { "Importers" } }
    }

    #[component]
    fn Layout() -> Element {
        let probe = use_context::<Probe>();
        *probe.navigator.borrow_mut() = Some(use_navigator());
        *probe.scope.borrow_mut() = Some(dioxus::core::current_scope_id());
        rsx! { Outlet::<Route> {} }
    }
}

fn settle(dom: &mut VirtualDom) {
    for _ in 0..20 {
        if dom.wait_for_work().now_or_never().is_none() {
            return;
        }
        dom.render_immediate_to_vec();
    }
    panic!("detail navigation did not settle");
}

#[tokio::test]
async fn client_detail_navigation_loads_current_identity_billing_and_work() {
    let first = Uuid::from_u128(1);
    let second = Uuid::from_u128(2);
    let probe = Probe {
        initial_path: Some(format!("/clients/{first}")),
        ..Probe::default()
    };
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    for expected in [
        "Client-1",
        "Address-1",
        "Client-project-1",
        "INV-1",
        "EUR 0.00 / h",
    ] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    let navigator = probe.navigator.borrow().unwrap();
    dom.in_scope(probe.scope.borrow().unwrap(), || {
        navigator.push(route::Route::ClientDetail { id: second })
    });
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    for expected in ["Client-2", "Address-2", "Client-project-2", "INV-2"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    for stale in ["Client-1", "Address-1", "Client-project-1", "INV-1"] {
        assert!(!html.contains(stale), "stale {stale}: {html}");
    }
    assert_eq!(*probe.client_requests.borrow(), [first, second]);
    assert_eq!(*probe.client_invoice_requests.borrow(), [first, second]);
    dom.in_scope(probe.scope.borrow().unwrap(), || navigator.go_back());
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("Client-1"));
    assert_eq!(*probe.client_requests.borrow(), [first, second, first]);
}

#[tokio::test]
async fn client_detail_links_use_current_client_and_preserve_member_boundaries() {
    let id = Uuid::from_u128(1);
    for member in [false, true] {
        let probe = Probe {
            member,
            initial_path: Some(format!("/clients/{id}")),
            ..Probe::default()
        };
        let mut dom = VirtualDom::new_with_props(app, probe);
        dom.rebuild_in_place();
        settle(&mut dom);
        let html = dioxus::ssr::render(&dom);
        assert!(
            html.contains(&format!("href=\"/projects/client/{id}\"")),
            "{html}"
        );
        for prefix in ["/projects/new/client/", "/invoices/new/client/"] {
            assert_eq!(
                html.contains(&format!("href=\"{prefix}{id}\"")),
                !member,
                "{html}"
            );
        }
    }
}

#[tokio::test]
async fn pending_or_failed_client_navigation_never_shows_previous_identity_or_work() {
    let first = Uuid::from_u128(1);
    let probe = Probe {
        initial_path: Some(format!("/clients/{first}")),
        ..Probe::default()
    };
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("Client-1"));
    let (send, receive) = oneshot::channel();
    *probe.client_response.borrow_mut() = Some(receive);
    let navigator = probe.navigator.borrow().unwrap();
    dom.in_scope(probe.scope.borrow().unwrap(), || {
        navigator.push(route::Route::ClientDetail {
            id: Uuid::from_u128(2),
        })
    });
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Loading client"), "{html}");
    for stale in ["Client-1", "Address-1", "Client-project-1", "INV-1"] {
        assert!(!html.contains(stale), "stale {stale}: {html}");
    }
    send.send(Err(ServerFnError::new("Client unavailable")))
        .unwrap();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Try again"), "{html}");
    assert!(!html.contains("No projects"), "{html}");
    // The second client's invoices start beside its view (the session holds
    // the grant) and show only once the view admits them.
    assert_eq!(
        *probe.client_invoice_requests.borrow(),
        [first, Uuid::from_u128(2)]
    );
}

#[tokio::test]
async fn member_client_detail_never_requests_invoices_or_displays_default_rates() {
    let probe = Probe {
        member: true,
        initial_path: Some(format!("/clients/{}", Uuid::from_u128(1))),
        ..Probe::default()
    };
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(
        html.contains("Address-1") && html.contains("Client-project-1"),
        "{html}"
    );
    assert!(
        !html.contains("Default rate") && !html.contains("Invoices"),
        "{html}"
    );
    assert!(probe.client_invoice_requests.borrow().is_empty());
}

#[tokio::test]
async fn client_project_failure_preserves_billing_and_invoices() {
    let probe = Probe {
        initial_path: Some(format!("/clients/{}", Uuid::from_u128(1))),
        ..Probe::default()
    };
    let (send, receive) = oneshot::channel();
    *probe.client_projects_response.borrow_mut() = Some(receive);
    let mut dom = VirtualDom::new_with_props(app, probe);
    dom.rebuild_in_place();
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("Loading projects"));
    send.send(Err(ServerFnError::new("Projects unavailable")))
        .unwrap();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    for expected in ["Address-1", "INV-1", "Could not load projects", "Try again"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    assert!(!html.contains("No projects to show"), "{html}");
}

#[tokio::test]
async fn client_project_totals_failure_does_not_invent_zero_or_hide_project_links() {
    let id = Uuid::from_u128(1);
    let probe = Probe {
        initial_path: Some(format!("/clients/{id}")),
        ..Probe::default()
    };
    let (send, receive) = oneshot::channel();
    *probe.project_spend_response.borrow_mut() = Some(receive);
    let mut dom = VirtualDom::new_with_props(app, probe);
    dom.rebuild_in_place();
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("Loading project totals"));
    send.send(Err(ServerFnError::new("Totals unavailable")))
        .unwrap();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    for expected in [
        "Client-project-1",
        "Could not load project totals",
        "Try again",
        &format!("href=\"/projects/{id}\""),
        &format!("href=\"/invoices/{id}\""),
    ] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    assert!(html.contains('—'), "{html}");
    assert!(!html.contains("USD 0.00"), "{html}");
}

#[tokio::test]
async fn client_detail_distinguishes_unset_rate_from_known_zero_project_totals() {
    let id = Uuid::from_u128(1);
    let probe = Probe {
        initial_path: Some(format!("/clients/{id}")),
        ..Probe::default()
    };
    let (send, receive) = oneshot::channel();
    *probe.client_response.borrow_mut() = Some(receive);
    let (send_spend, receive_spend) = oneshot::channel();
    *probe.project_spend_response.borrow_mut() = Some(receive_spend);
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    let mut detail = dom.in_scope(probe.scope.borrow().unwrap(), || {
        server_fns::get_client_details(id.to_string())
            .now_or_never()
            .unwrap()
            .unwrap()
    });
    detail.billing.as_mut().unwrap().default_rate_cents = None;
    send.send(Ok(detail)).unwrap();
    send_spend
        .send(Ok(vec![server_fns::ProjectSpend {
            project_id: id,
            spent_minutes: 0,
            spent_cents: Some(0),
        }]))
        .unwrap();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("USD 0.00"), "{html}");
    assert!(html.contains("Not set"), "{html}");
    assert!(!html.contains("EUR 0.00 / h"), "{html}");
    assert!(!html.contains('—'), "{html}");
}

#[tokio::test]
async fn client_navigation_cancels_previous_pending_invoice_panel() {
    let first = Uuid::from_u128(1);
    let second = Uuid::from_u128(2);
    let probe = Probe {
        initial_path: Some(format!("/clients/{first}")),
        ..Probe::default()
    };
    let (send, receive) = oneshot::channel();
    *probe.client_invoice_response.borrow_mut() = Some(receive);
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("Loading invoices"));
    let navigator = probe.navigator.borrow().unwrap();
    dom.in_scope(probe.scope.borrow().unwrap(), || {
        navigator.push(route::Route::ClientDetail { id: second })
    });
    settle(&mut dom);
    assert!(
        send.is_closed(),
        "the previous client's request must be cancelled"
    );
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("INV-2"), "{html}");
    assert!(
        !html.contains("INV-1") && !html.contains("Loading invoices"),
        "{html}"
    );
}

#[tokio::test]
async fn failed_client_invoices_keep_identity_and_projects_without_claiming_empty_results() {
    let probe = Probe {
        initial_path: Some(format!("/clients/{}", Uuid::from_u128(1))),
        ..Probe::default()
    };
    let (send, receive) = oneshot::channel();
    *probe.client_invoice_response.borrow_mut() = Some(receive);
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("Loading invoices"));
    send.send(Err(ServerFnError::new("Invoice list unavailable")))
        .unwrap();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    for expected in [
        "Client-1",
        "Client-project-1",
        "Could not load invoices",
        "Try again",
    ] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    assert!(!html.contains("No invoices"), "{html}");
}

#[tokio::test]
async fn project_creation_links_use_the_static_new_project_route() {
    let probe = Probe {
        initial_path: Some("/projects".into()),
        ..Probe::default()
    };
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    assert_eq!(
        dioxus::ssr::render(&dom)
            .matches("href=\"/projects/new\"")
            .count(),
        2
    );

    let navigator = probe.navigator.borrow().unwrap();
    dom.in_scope(probe.scope.borrow().unwrap(), || {
        navigator.push(route::Route::NewProject {})
    });
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("New project"));
    assert!(probe.assignment_requests.borrow().is_empty());
    dom.in_scope(probe.scope.borrow().unwrap(), || navigator.go_back());
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("No projects yet"));
}

#[tokio::test]
async fn empty_project_list_links_to_the_importer_route() {
    let probe = Probe {
        initial_path: Some("/projects".into()),
        ..Probe::default()
    };
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("No projects yet"), "rendered: {html}");
    assert_eq!(html.matches("href=\"/admin/importers\"").count(), 2);

    let navigator = probe.navigator.borrow().unwrap();
    dom.in_scope(probe.scope.borrow().unwrap(), || {
        navigator.push(route::Route::ImporterIndex {})
    });
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("Importers"));

    dom.in_scope(probe.scope.borrow().unwrap(), || navigator.go_back());
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("No projects yet"));
}

#[tokio::test]
async fn invoice_detail_uses_authorized_name_without_reading_the_client_catalog() {
    let probe = Probe::default();
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);

    assert!(dioxus::ssr::render(&dom).contains("Historical client"));
    assert_eq!(*probe.client_catalog_reads.borrow(), 0);
}

#[tokio::test]
async fn invoice_detail_shows_saved_adjustments_and_payment_metadata() {
    let probe = Probe::default();
    let (send, receive) = oneshot::channel();
    *probe.response.borrow_mut() = Some(receive);
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    let mut response = dom.in_scope(probe.scope.borrow().unwrap(), || {
        server_fns::get_invoice(Uuid::from_u128(1).to_string())
            .now_or_never()
            .unwrap()
            .unwrap()
    });
    let inv = &mut response.invoice;
    inv.subtotal_cents = 10001;
    inv.discount_bps = 1250;
    inv.discount_cents = 1250;
    inv.tax1_bps = 2100;
    inv.tax1_cents = 1838;
    inv.tax2_name = Some("Local <tax>".into());
    inv.tax2_bps = Some(150);
    inv.tax2_cents = 131;
    inv.total_cents = 10720;
    inv.terms_days = 21;
    inv.po_number = "PO <123>".into();
    send.send(Ok(response)).unwrap();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    for expected in [
        "Subtotal",
        "100.01",
        "Discount (12.50%)",
        "-12.50",
        "Tax (21.00%)",
        "18.38",
        "Local &#60;tax&#62; (1.50%)",
        "1.31",
        "107.20",
        "21 days",
        "PO &#60;123&#62;",
    ] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
}

/// `/invoices/new` typed directly, rendered once the session has answered.
fn new_invoice_screen(probe: Probe) -> String {
    let probe = Probe {
        initial_path: Some("/invoices/new".into()),
        ..probe
    };
    let mut dom = VirtualDom::new_with_props(app, probe);
    dom.rebuild_in_place();
    settle(&mut dom);
    dioxus::ssr::render(&dom)
}

#[tokio::test]
async fn new_invoice_visited_without_prepare_rights_shows_no_access() {
    let html = new_invoice_screen(Probe {
        member: true,
        invoice_reader: true,
        ..Probe::default()
    });
    assert!(
        html.contains("New invoice") && html.contains("Access unavailable"),
        "{html}"
    );
    for hidden in ["Create draft", "Continue", "inv-client"] {
        assert!(!html.contains(hidden), "shown {hidden}: {html}");
    }
}

#[tokio::test]
async fn new_invoice_with_a_failed_permissions_read_offers_a_retry_not_no_access() {
    let html = new_invoice_screen(Probe {
        permissions_fail: true,
        ..Probe::default()
    });
    assert!(
        html.contains("Could not check your invoice access"),
        "{html}"
    );
    assert!(html.contains(">Try again<"), "{html}");
    assert!(
        !html.contains("Access unavailable") && !html.contains("Continue"),
        "{html}"
    );
}

#[tokio::test]
async fn navigating_between_invoice_ids_loads_the_current_invoice() {
    let probe = Probe::default();
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    let first = Uuid::from_u128(1);
    let second = Uuid::from_u128(2);
    assert_eq!(*probe.requests.borrow(), [first]);
    assert!(dioxus::ssr::render(&dom).contains("Invoice INV-1"));
    let html = dioxus::ssr::render(&dom);
    assert!(
        !html.contains("Mark as sent"),
        "SSR must wait for browser recovery before exposing mutations"
    );
    assert!(!html.contains("Edit draft"));

    let navigator = probe.navigator.borrow().unwrap();
    dom.in_scope(probe.scope.borrow().unwrap(), || {
        navigator.push(route::Route::InvoiceDetail { id: second })
    });
    assert_eq!(
        dom.in_scope(probe.scope.borrow().unwrap(), || dioxus::history::history()
            .current_route()),
        format!("/invoices/{second}")
    );
    settle(&mut dom);

    let html = dioxus::ssr::render(&dom);
    assert_eq!(
        *probe.requests.borrow(),
        [first, second],
        "rendered: {html}"
    );
    assert!(html.contains("Invoice INV-2"), "rendered: {html}");
    assert!(!html.contains("Invoice INV-1"), "rendered: {html}");

    dom.in_scope(probe.scope.borrow().unwrap(), || navigator.go_back());
    settle(&mut dom);
    assert_eq!(*probe.requests.borrow(), [first, second, first]);
    assert!(dioxus::ssr::render(&dom).contains("Invoice INV-1"));
}

#[tokio::test]
async fn pending_or_failed_navigation_never_shows_the_previous_invoice() {
    let probe = Probe::default();
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("Invoice INV-1"));

    let (send, receive) = oneshot::channel();
    *probe.response.borrow_mut() = Some(receive);
    let navigator = probe.navigator.borrow().unwrap();
    let next = route::Route::InvoiceDetail {
        id: Uuid::from_u128(2),
    };
    dom.in_scope(probe.scope.borrow().unwrap(), || navigator.push(next));
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Loading"), "rendered: {html}");
    assert!(!html.contains("Invoice INV-1"), "rendered: {html}");
    assert!(!html.contains("Download PDF"), "rendered: {html}");
    assert!(!html.contains("Mark Sent"), "rendered: {html}");

    send.send(Err(ServerFnError::new("Invoice unavailable")))
        .unwrap();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Invoice unavailable"), "rendered: {html}");
    assert!(!html.contains("Invoice INV-1"), "rendered: {html}");

    dom.in_scope(probe.scope.borrow().unwrap(), || navigator.go_back());
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Invoice INV-1"), "rendered: {html}");
    assert!(!html.contains("Invoice unavailable"), "rendered: {html}");
}

#[tokio::test]
async fn navigating_between_project_ids_loads_current_assignments_and_tasks() {
    let first = Uuid::from_u128(1);
    let second = Uuid::from_u128(2);
    let probe = Probe {
        initial_path: Some(format!("/projects/{first}")),
        ..Probe::default()
    };
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("User-101"), "rendered: {html}");
    assert!(html.contains("Task-1"), "rendered: {html}");
    assert_eq!(*probe.assignment_requests.borrow(), [first]);
    assert_eq!(*probe.task_requests.borrow(), [first]);

    let navigator = probe.navigator.borrow().unwrap();
    dom.in_scope(probe.scope.borrow().unwrap(), || {
        navigator.push(route::Route::ProjectDetail { id: second })
    });
    assert_eq!(
        dom.in_scope(probe.scope.borrow().unwrap(), || dioxus::history::history()
            .current_route()),
        format!("/projects/{second}")
    );
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(
        html.contains("Project-2") && html.contains("CODE-2") && html.contains("Tag-2"),
        "rendered: {html}"
    );
    assert_eq!(
        *probe.assignment_requests.borrow(),
        [first, second],
        "rendered: {html}"
    );
    assert_eq!(
        *probe.task_requests.borrow(),
        [first, second],
        "rendered: {html}"
    );
    assert!(html.contains("User-102"), "rendered: {html}");
    assert!(html.contains("Task-2"), "rendered: {html}");
    assert!(!html.contains("User-101"), "rendered: {html}");
    assert!(!html.contains("Task-1"), "rendered: {html}");
    assert!(!html.contains("CODE-1"), "rendered: {html}");
    assert!(!html.contains("Tag-1"), "rendered: {html}");
    assert_eq!(*probe.detail_requests.borrow(), [first, second]);

    dom.in_scope(probe.scope.borrow().unwrap(), || navigator.go_back());
    settle(&mut dom);
    assert_eq!(*probe.assignment_requests.borrow(), [first, second, first]);
    assert_eq!(*probe.task_requests.borrow(), [first, second, first]);
}

#[tokio::test]
async fn pending_or_failed_project_details_never_show_previous_metadata() {
    let first = Uuid::from_u128(1);
    let second = Uuid::from_u128(2);
    let probe = Probe {
        initial_path: Some(format!("/projects/{first}")),
        ..Probe::default()
    };
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("CODE-1"));
    assert!(dioxus::ssr::render(&dom).contains("Edit project"));
    let (send, receive) = oneshot::channel();
    *probe.detail_response.borrow_mut() = Some(receive);
    let navigator = probe.navigator.borrow().unwrap();
    dom.in_scope(probe.scope.borrow().unwrap(), || {
        navigator.push(route::Route::ProjectDetail { id: second })
    });
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Loading project details"), "{html}");
    assert!(!html.contains("project-task-rate"), "{html}");
    assert!(!html.contains("Enable task"), "{html}");
    assert!(
        !html.contains("CODE-1") && !html.contains("Tag-1"),
        "{html}"
    );
    send.send(Err(ServerFnError::new("Metadata unavailable")))
        .unwrap();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(
        html.contains("Project details are unavailable") && html.contains("Try again"),
        "{html}"
    );
    assert!(!html.contains("Metadata unavailable"), "{html}");
    assert!(!html.contains("project-task-rate"), "{html}");
    assert!(!html.contains("Enable task"), "{html}");
    assert!(
        !html.contains("CODE-1") && !html.contains("Tag-1"),
        "{html}"
    );
}

#[tokio::test]
async fn pending_or_failed_project_assignments_never_show_previous_assignments() {
    let first = Uuid::from_u128(1);
    let second = Uuid::from_u128(2);
    let probe = Probe {
        initial_path: Some(format!("/projects/{first}")),
        ..Probe::default()
    };
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("User-101"));

    let (send, receive) = oneshot::channel();
    *probe.assignment_response.borrow_mut() = Some(receive);
    let navigator = probe.navigator.borrow().unwrap();
    dom.in_scope(probe.scope.borrow().unwrap(), || {
        navigator.push(route::Route::ProjectDetail { id: second })
    });
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Loading"), "rendered: {html}");
    assert!(!html.contains("User-101"), "rendered: {html}");
    assert!(!html.contains("Remove"), "rendered: {html}");
    send.send(Err(ServerFnError::new("Assignments unavailable")))
        .unwrap();
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(
        html.contains("Project details are unavailable"),
        "rendered: {html}"
    );
    assert!(
        !html.contains("Assignments unavailable"),
        "rendered: {html}"
    );
    assert!(!html.contains("User-101"), "rendered: {html}");

    dom.in_scope(probe.scope.borrow().unwrap(), || navigator.go_back());
    settle(&mut dom);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("User-101"), "rendered: {html}");
    assert!(
        !html.contains("Assignments unavailable"),
        "rendered: {html}"
    );
}

// Dependency doubles for page helpers and endpoints. The component, data
// models, form/table components, router and resource implementation are real.
fn is_administrator(own: &Result<own_permissions::OwnPermissions, ServerFnError>) -> bool {
    matches!(own, Ok(own) if own.is_administrator)
}

// Mirrors the production helper only for tests that opt into client or project activity.
fn run_action<O: 'static, T: 'static>(
    future: impl std::future::Future<Output = Result<O, ServerFnError>> + 'static,
    mut resource: Resource<T>,
    mut error: Signal<Option<String>>,
    on_ok: impl FnOnce() + 'static,
) {
    let probe = consume_context::<Probe>();
    assert!(
        probe.allow_client_activity || probe.allow_project_activity,
        "navigation must not trigger a mutation"
    );
    spawn(async move {
        match future.await {
            Ok(_) => {
                error.set(None);
                on_ok();
                resource.restart();
            }
            Err(problem) => error.set(Some(problem.to_string())),
        }
    });
}

mod server_fns {
    use super::*;
    use assignment::Assignment;

    /// The Harvest mirror is off in these tests.
    pub mod mirror {
        use dioxus::prelude::ServerFnError;

        pub async fn harvest_mirror_read_only() -> Result<bool, ServerFnError> {
            Ok(false)
        }
    }
    use client::Client;
    use invoice::{Invoice, InvoiceDetailView, InvoiceListItem, InvoiceWithLines};
    use organization::OrgBranding;
    use project::Project;
    use task::Task;
    use user::CurrentUser;

    #[derive(Debug)]
    pub struct ProjectSpend {
        pub project_id: Uuid,
        pub spent_minutes: i64,
        pub spent_cents: Option<i64>,
    }

    fn user(id: u128) -> CurrentUser {
        CurrentUser {
            id: Uuid::from_u128(id),
            org_id: Uuid::nil(),
            email: format!("user-{id}@example.test"),
            name: format!("User-{id}"),
            timezone: None,
            workspace_timezone: "UTC".into(),
            utc_offset_seconds: 0,
        }
    }

    /// No grants: the pages here decide from their own readers. Only the
    /// Administrator identity, which offers the Harvest importer, varies.
    pub async fn get_my_permissions()
    -> Result<super::own_permissions::OwnPermissions, ServerFnError> {
        let probe = consume_context::<Probe>();
        if probe.permissions_fail {
            return Err(ServerFnError::new("permissions unavailable"));
        }
        let administrator = !probe.member;
        Ok(super::own_permissions::OwnPermissions {
            catalog_version: horae_core::permissions::catalog::PERMISSION_CATALOG_VERSION,
            // An Administrator's stored state holds every grant, as the server's does.
            grants: if administrator {
                horae_core::permissions::catalog::Permission::ALL.to_vec()
            } else if probe.invoice_reader {
                horae_core::permissions::invoices::READ.to_vec()
            } else {
                Vec::new()
            },
            is_administrator: administrator,
            profile: None,
            access_revision: 1,
            person_revision: 1,
            managed_person_ids: Vec::new(),
            managed_project_ids: Vec::new(),
        })
    }

    pub async fn get_org_branding() -> Result<OrgBranding, ServerFnError> {
        unreachable!("detail navigation never opens invoice settings")
    }

    pub async fn update_org_branding(
        _branding: OrgBranding,
        _expected: OrgBranding,
    ) -> Result<OrgBranding, ServerFnError> {
        unreachable!("detail navigation never opens invoice settings")
    }

    pub async fn get_invoice_rounding() -> Result<horae_core::types::RoundingMethod, ServerFnError>
    {
        unreachable!("detail navigation never opens invoice settings")
    }

    pub async fn set_invoice_rounding(
        _method: horae_core::types::RoundingMethod,
    ) -> Result<horae_core::types::RoundingMethod, ServerFnError> {
        unreachable!("detail navigation never opens invoice settings")
    }

    pub async fn get_week_start() -> Result<chrono::Weekday, ServerFnError> {
        Ok(chrono::Weekday::Mon)
    }

    pub async fn get_org_name() -> Result<String, ServerFnError> {
        Ok("Test workspace".into())
    }

    pub async fn get_me() -> Result<CurrentUser, ServerFnError> {
        Ok(user(300))
    }

    pub async fn get_client_details(id: String) -> ClientDetailsResponse {
        let id = Uuid::parse_str(&id).unwrap();
        let probe = consume_context::<Probe>();
        probe.client_requests.borrow_mut().push(id);
        let response = probe.client_response.borrow_mut().take();
        if let Some(response) = response {
            return response.await.unwrap();
        }
        Ok(client::ClientDetails {
            client: Client {
                id,
                org_id: Uuid::nil(),
                name: format!("Client-{}", id.as_u128()),
                currency: "EUR".into(),
                address: Some(format!("Address-{}", id.as_u128())),
                tax_id: None,
                active: true,
                created_at: chrono::DateTime::UNIX_EPOCH,
            },
            billing: (!probe.member).then_some(client::ClientBilling {
                default_rate_cents: Some(0),
            }),
        })
    }

    pub async fn list_client_invoices(id: String) -> ClientInvoicesResponse {
        let id = Uuid::parse_str(&id).unwrap();
        let probe = consume_context::<Probe>();
        assert!(!probe.member, "member must not request invoices");
        probe.client_invoice_requests.borrow_mut().push(id);
        let response = probe.client_invoice_response.borrow_mut().take();
        if let Some(response) = response {
            return response.await.unwrap();
        }
        let mut invoice = get_invoice(id.to_string()).await?.invoice;
        invoice.client_id = id;
        Ok(vec![invoice])
    }

    pub async fn client_overview(
        expected: Option<permission_editor::PermissionRequester>,
    ) -> Result<client::ClientOverview, ServerFnError> {
        let probe = consume_context::<Probe>();
        probe.client_overview_requests.borrow_mut().push(expected);
        let response = probe.client_overview_response.borrow_mut().take();
        if let Some(response) = response {
            return response.await.unwrap();
        }
        Ok(super::client_tests::overview(&probe))
    }

    pub async fn client_detail_view(
        id: String,
        expected: Option<permission_editor::PermissionRequester>,
    ) -> Result<client::ClientDetailView, ServerFnError> {
        let probe = consume_context::<Probe>();
        probe.client_view_requests.borrow_mut().push(expected);
        let response = probe.client_view_response.borrow_mut().take();
        if let Some(response) = response {
            return response.await.unwrap();
        }
        Ok(client::ClientDetailView {
            requester: super::client_tests::requester(),
            can_manage: !probe.member && !probe.reader,
            can_read_invoices: !probe.member && !probe.reader,
            details: get_client_details(id).await?,
            synced_from_harvest: false,
        })
    }
    pub async fn create_client_profile(
        _profile: client::ClientProfile,
        _rate: String,
    ) -> ClientDetailsResponse {
        panic!("navigation must not create clients");
    }
    pub async fn update_client_profile(
        _id: String,
        _edit: client::ClientProfileEdit,
    ) -> ClientDetailsResponse {
        panic!("navigation must not edit clients");
    }
    pub async fn set_client_active(id: String, active: bool) -> Result<Client, ServerFnError> {
        let id = Uuid::parse_str(&id).unwrap();
        let probe = consume_context::<Probe>();
        assert!(
            probe.allow_client_activity,
            "navigation must not change client status"
        );
        assert!(
            !probe.member && !probe.reader,
            "only client managers may change client status"
        );
        probe.client_status_changes.borrow_mut().push((id, active));
        Ok(super::client_tests::client_record(id))
    }

    pub async fn list_assignments(
        id: String,
        _expected_requester: Option<permission_editor::PermissionRequester>,
    ) -> AssignmentResponse {
        let id = Uuid::parse_str(&id).unwrap();
        let probe = consume_context::<Probe>();
        probe.assignment_requests.borrow_mut().push(id);
        let response = probe.assignment_response.borrow_mut().take();
        if let Some(response) = response {
            return response.await.expect("controlled response was dropped");
        }
        Ok(vec![Assignment {
            id,
            project_id: id,
            user_id: Uuid::from_u128(100 + id.as_u128()),
            role: ProjectRole::Freelancer,
            rate_cents: None,
            created_at: chrono::DateTime::UNIX_EPOCH,
        }])
    }

    pub async fn list_project_tasks(id: String) -> Result<Vec<Task>, ServerFnError> {
        let id = Uuid::parse_str(&id).unwrap();
        consume_context::<Probe>()
            .task_requests
            .borrow_mut()
            .push(id);
        Ok(vec![Task {
            id,
            org_id: Uuid::nil(),
            name: format!("Task-{}", id.as_u128()),
            billable_default: true,
            default_rate_cents: None,
            active: true,
        }])
    }

    pub async fn list_projects(
        client: Option<String>,
        _archived: bool,
    ) -> Result<Vec<Project>, ServerFnError> {
        let Some(client) = client else {
            return Ok(Vec::new());
        };
        let response = consume_context::<Probe>()
            .client_projects_response
            .borrow_mut()
            .take();
        if let Some(response) = response {
            return response.await.unwrap();
        }
        let id = Uuid::parse_str(&client).unwrap();
        Ok(vec![Project {
            id,
            org_id: Uuid::nil(),
            client_id: id,
            code: None,
            name: format!("Client-project-{}", id.as_u128()),
            project_type: horae_core::types::ProjectType::TimeAndMaterials,
            currency: "USD".into(),
            rate_cents: None,
            starts_on: None,
            ends_on: None,
            budget_kind: horae_core::types::BudgetKind::None,
            budget_amount_cents: None,
            budget_minutes: None,
            active: true,
            created_at: chrono::DateTime::UNIX_EPOCH,
        }])
    }
    pub async fn get_project_overview(
        expected: Option<permission_editor::PermissionRequester>,
    ) -> Result<project::ProjectOverview, ServerFnError> {
        let probe = consume_context::<Probe>();
        probe.overview_requests.borrow_mut().push(expected);
        let response = probe.overview_response.borrow_mut().take();
        if let Some(response) = response {
            return response.await.unwrap();
        }
        Ok(probe
            .overview
            .borrow()
            .clone()
            .unwrap_or(project::ProjectOverview {
                requester: permission_editor::PermissionRequester {
                    org_id: Uuid::nil(),
                    user_id: Uuid::from_u128(300),
                },
                can_create: true,
                can_import: true,
                can_change_status: true,
                can_open_clients: true,
                projects: Vec::new(),
            }))
    }
    pub async fn list_project_tags(
        _expected: Option<permission_editor::PermissionRequester>,
    ) -> Result<Vec<project::ProjectTagLink>, ServerFnError> {
        let probe = consume_context::<Probe>();
        probe.auxiliary_requesters.borrow_mut().push(_expected);
        let response = probe.tag_response.borrow_mut().take();
        if let Some(response) = response {
            return response.await.unwrap();
        }
        Ok(Vec::new())
    }
    pub async fn get_project_details(
        id: String,
        _expected: Option<permission_editor::PermissionRequester>,
    ) -> ProjectDetailsResponse {
        let id = Uuid::parse_str(&id).unwrap();
        let probe = consume_context::<Probe>();
        probe.detail_requests.borrow_mut().push(id);
        let response = probe.detail_response.borrow_mut().take();
        if let Some(response) = response {
            return response.await.unwrap();
        }
        Ok(project::ProjectDetails {
            id,
            name: format!("Project-{}", id.as_u128()),
            code: Some(format!("CODE-{}", id.as_u128())),
            client_name: "Client".into(),
            currency: "EUR".into(),
            task_rate_currency: Some("EUR".into()),
            starts_on: None,
            ends_on: None,
            tags: vec![format!("Tag-{}", id.as_u128())],
            admin_notes: None,
        })
    }
    pub async fn get_project_detail_view(
        id: String,
        expected: Option<permission_editor::PermissionRequester>,
    ) -> Result<project::ProjectDetailView, ServerFnError> {
        let probe = consume_context::<Probe>();
        probe.detail_view_requests.borrow_mut().push(expected);
        let response = probe.detail_view_response.borrow_mut().take();
        if let Some(response) = response {
            return response.await.unwrap();
        }
        if let Some(view) = probe.detail_view.borrow().clone() {
            return Ok(view);
        }
        let project = get_project_details(id.clone(), expected).await?;
        let team = list_assignments(id.clone(), expected)
            .await?
            .into_iter()
            .map(|row| project::ProjectDetailIdentity {
                id: row.user_id,
                name: format!("User-{}", row.user_id.as_u128()),
            })
            .collect();
        let tasks = list_project_tasks(id)
            .await?
            .into_iter()
            .map(|row| project::ProjectDetailIdentity {
                id: row.id,
                name: row.name,
            })
            .collect();
        Ok(project::ProjectDetailView {
            requester: permission_editor::PermissionRequester {
                org_id: Uuid::nil(),
                user_id: Uuid::from_u128(300),
            },
            project,
            client_id: Uuid::nil(),
            project_type: horae_core::types::ProjectType::TimeAndMaterials,
            active: true,
            can_edit: true,
            can_open_client: true,
            can_change_status: false,
            team,
            tasks,
            budget: None,
            synced_from_harvest: false,
        })
    }
    pub async fn list_project_spend(
        _expected: Option<permission_editor::PermissionRequester>,
    ) -> Result<Vec<ProjectSpend>, ServerFnError> {
        consume_context::<Probe>()
            .auxiliary_requesters
            .borrow_mut()
            .push(_expected);
        let response = consume_context::<Probe>()
            .project_spend_response
            .borrow_mut()
            .take();
        if let Some(response) = response {
            return response.await.unwrap();
        }
        Ok(Vec::new())
    }
    pub async fn list_project_budget_progress(
        _expected: Option<permission_editor::PermissionRequester>,
    ) -> Result<Vec<crate::models::ProjectBudgetOverview>, ServerFnError> {
        consume_context::<Probe>()
            .auxiliary_requesters
            .borrow_mut()
            .push(_expected);
        Ok(Vec::new())
    }
    fn change_project_status(ids: Vec<String>, active: bool) -> Vec<Project> {
        let probe = consume_context::<Probe>();
        assert!(probe.allow_project_activity, "unexpected mutation");
        let ids: Vec<Uuid> = ids.iter().map(|id| Uuid::parse_str(id).unwrap()).collect();
        probe
            .project_status_changes
            .borrow_mut()
            .push((ids.clone(), active));
        let mut overview = probe.overview.borrow_mut();
        let rows = &mut overview.as_mut().expect("a loaded overview").projects;
        rows.iter_mut()
            .filter(|row| ids.contains(&row.project.id))
            .map(|row| {
                row.project.active = active;
                row.project.clone()
            })
            .collect()
    }
    pub async fn set_project_active(
        id: String,
        active: bool,
        _expected: Option<permission_editor::PermissionRequester>,
    ) -> Result<(), ServerFnError> {
        change_project_status(vec![id], active);
        Ok(())
    }
    pub async fn set_projects_active(
        ids: Vec<String>,
        active: bool,
        _expected: Option<permission_editor::PermissionRequester>,
    ) -> Result<Vec<Project>, ServerFnError> {
        Ok(change_project_status(ids, active))
    }
    pub async fn get_invoice(id: String) -> Result<InvoiceDetailView, ServerFnError> {
        let id = Uuid::parse_str(&id).unwrap();
        let probe = consume_context::<Probe>();
        probe.requests.borrow_mut().push(id);
        let response = probe.response.borrow_mut().take();
        if let Some(response) = response {
            return response.await.expect("controlled response was dropped");
        }
        Ok(InvoiceDetailView {
            invoice: Invoice {
                id,
                org_id: Uuid::nil(),
                client_id: Uuid::nil(),
                number: format!("INV-{}", id.as_u128()),
                status: InvoiceStatus::Draft,
                issued_on: chrono::NaiveDate::from_ymd_opt(2026, 9, 1).unwrap(),
                due_on: chrono::NaiveDate::from_ymd_opt(2026, 9, 30).unwrap(),
                currency: "EUR".into(),
                total_cents: 0,
                terms_days: 29,
                po_number: String::new(),
                discount_bps: 0,
                tax1_bps: 0,
                tax2_name: None,
                tax2_bps: None,
                subtotal_cents: 0,
                discount_cents: 0,
                tax1_cents: 0,
                tax2_cents: 0,
                notes: None,
                subject: String::new(),
                created_at: chrono::DateTime::UNIX_EPOCH,
            },
            lines: Vec::new(),
            client_name: "Historical client".into(),
            overdue: false,
            imported: None,
            imported_lines: Vec::new(),
        })
    }

    pub async fn list_clients(_archived: bool) -> Result<Vec<Client>, ServerFnError> {
        *consume_context::<Probe>().client_catalog_reads.borrow_mut() += 1;
        Ok(Vec::new())
    }

    pub async fn list_invoices(
        _status: Option<String>,
    ) -> Result<Vec<InvoiceListItem>, ServerFnError> {
        Ok(Vec::new())
    }

    pub async fn list_uninvoiced_clients()
    -> Result<Vec<crate::invoice::UninvoicedClient>, ServerFnError> {
        Ok(Vec::new())
    }

    pub async fn get_last_client_invoice(
        _client: String,
    ) -> Result<Option<crate::invoice::LastInvoice>, ServerFnError> {
        Ok(None)
    }

    pub async fn get_invoice_duplicate(
        _id: String,
    ) -> Result<crate::invoice::InvoiceDuplicate, ServerFnError> {
        panic!("navigation must not duplicate invoices");
    }

    pub async fn generate_invoice(
        _client: String,
        _from: String,
        _to: String,
        _projects: Option<Vec<String>>,
        _overrides: Option<crate::invoice::InvoiceDefaults>,
        _request: crate::invoice::InvoiceGenerationRequest,
    ) -> Result<InvoiceWithLines, ServerFnError> {
        panic!("navigation must not generate invoices");
    }

    pub async fn prepare_invoice(
        _client: String,
        _from: String,
        _to: String,
        _projects: Option<Vec<String>>,
        _overrides: Option<crate::invoice::InvoiceDefaults>,
        _fees: Option<Vec<crate::invoice::InvoiceFeeSelection>>,
    ) -> Result<crate::invoice::InvoicePreparation, ServerFnError> {
        panic!("navigation must not prepare invoices");
    }

    pub async fn get_invoice_editor(
        _id: String,
    ) -> Result<crate::invoice::InvoiceEditor, ServerFnError> {
        panic!("navigation must not load the invoice editor");
    }
    pub async fn review_invoice_edit(
        _id: String,
        _edit: crate::invoice::InvoiceDraftEdit,
    ) -> Result<crate::invoice::InvoiceEditReview, ServerFnError> {
        panic!("navigation must not review invoice edits");
    }
    pub async fn save_invoice_draft(
        _id: String,
        _request: crate::invoice::InvoiceDraftSave,
    ) -> Result<InvoiceWithLines, ServerFnError> {
        panic!("navigation must not save invoice edits");
    }

    pub async fn update_invoice_status(
        _id: String,
        _status: String,
    ) -> Result<Invoice, ServerFnError> {
        panic!("navigation must not change invoice status");
    }
}
