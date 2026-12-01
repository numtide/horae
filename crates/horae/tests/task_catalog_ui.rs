#![cfg(feature = "server")]

use dioxus::prelude::*;
use dioxus_html::SerializedHtmlEventConverter;
use futures_util::FutureExt;
use std::{any::Any, cell::RefCell, collections::VecDeque, rc::Rc};
use tokio::sync::oneshot;
use uuid::Uuid;

#[path = "../src/components/badge.rs"]
pub mod badge;
#[allow(dead_code)]
#[path = "../src/components/button.rs"]
pub mod button;
#[path = "../src/components/confirm_dialog.rs"]
pub mod confirm_dialog;
#[path = "../src/components/controls.rs"]
pub mod controls;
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
#[allow(dead_code)]
#[path = "../src/components/synced.rs"]
pub mod synced;
mod components {
    pub use super::{
        badge, confirm_dialog, controls, filter_bar, form, icons, menu, modal, page_header,
        screen_state, select_field, synced,
    };
}
pub use horae_types::{permission_editor, task};
mod models {
    pub use super::{permission_editor, task};
    pub use task::Task;
}
#[path = "../src/pages/tasks.rs"]
mod page;

use permission_editor::PermissionRequester;
use task::*;
type Response = Result<TaskCatalogPage, ServerFnError>;
type TaskResponse = Result<Task, ServerFnError>;
type Request = (
    TaskActivity,
    Option<TaskCursor>,
    Option<PermissionRequester>,
);
type Creation = (String, bool, bool, TaskRateEdit, PermissionRequester);
#[derive(Clone, Default)]
struct Probe {
    replies: Rc<RefCell<VecDeque<oneshot::Receiver<Response>>>>,
    requests: Rc<RefCell<Vec<Request>>>,
    updates: Rc<RefCell<Vec<(String, TaskRateEdit, PermissionRequester)>>>,
    activity: Rc<RefCell<Vec<(String, bool, PermissionRequester)>>>,
    mutation_error: Rc<RefCell<Option<ServerFnError>>>,
    creations: Rc<RefCell<Vec<Creation>>>,
    creation_reply: Rc<RefCell<Option<oneshot::Receiver<TaskResponse>>>>,
}
impl Probe {
    fn reply(&self) -> oneshot::Sender<Response> {
        let (send, receive) = oneshot::channel();
        self.replies.borrow_mut().push_back(receive);
        send
    }
}
fn app(probe: Probe) -> Element {
    use_context_provider(|| probe);
    rsx! { page::TaskCatalog {} }
}
struct Harness {
    dom: VirtualDom,
}
impl Harness {
    fn new(probe: &Probe) -> Self {
        set_event_converter(Box::new(SerializedHtmlEventConverter));
        let mut dom = VirtualDom::new_with_props(app, probe.clone());
        dom.rebuild_in_place();
        let mut harness = Self { dom };
        harness.settle();
        harness
    }
    fn settle(&mut self) {
        for _ in 0..30 {
            if self.dom.wait_for_work().now_or_never().is_none() {
                return;
            }
            self.dom.render_immediate_to_vec();
        }
        panic!("task catalog did not settle");
    }
    fn click(&mut self, id: &str) {
        let event = Event::new(
            Rc::new(PlatformEventData::new(Box::<SerializedMouseData>::default())) as Rc<dyn Any>,
            true,
        );
        self.dom
            .runtime()
            .handle_event("click", event, self.target(id));
        self.settle();
    }
    fn html(&self) -> String {
        dioxus::ssr::render(&self.dom)
    }

    fn form_event(&mut self, id: &str, kind: &str, value: &str) {
        let event = Event::new(
            Rc::new(PlatformEventData::new(Box::new(SerializedFormData::new(
                value.into(),
                vec![],
            )))) as Rc<dyn Any>,
            true,
        );
        self.dom
            .runtime()
            .handle_event(kind, event, self.target(id));
        self.settle();
    }

    fn target(&self, name: &str) -> dioxus::core::ElementId {
        target(&self.dom, self.dom.base_scope().root_node(), name)
            .unwrap_or_else(|| panic!("missing {name}: {}", self.html()))
    }
}

// Resolve mounted controls, including static IDs stored only in templates.
fn target(dom: &VirtualDom, vnode: &VNode, name: &str) -> Option<dioxus::core::ElementId> {
    use dioxus::core::{AttributeValue, DynamicNode, TemplateAttribute, TemplateNode};
    for (index, path) in vnode.template.attr_paths.iter().enumerate() {
        let mut node = &vnode.template.roots[usize::from(path[0])];
        for child in &path[1..] {
            let TemplateNode::Element { children, .. } = node else {
                return None;
            };
            node = &children[usize::from(*child)];
        }
        let static_id = matches!(node, TemplateNode::Element { attrs, .. }
            if attrs.iter().any(|attr| matches!(attr, TemplateAttribute::Static { name: "id", value, .. } if *value == name)));
        let dynamic_id = vnode.dynamic_attrs[index].iter().any(|attr| {
            attr.name == "id" && matches!(&attr.value, AttributeValue::Text(value) if value == name)
        });
        if static_id || dynamic_id {
            return vnode.mounted_dynamic_attribute(index, dom);
        }
    }
    for (index, node) in vnode.dynamic_nodes.iter().enumerate() {
        let found = match node {
            DynamicNode::Component(component) => component
                .mounted_scope(index, vnode, dom)
                .and_then(|scope| scope.try_root_node())
                .and_then(|node| target(dom, node, name)),
            DynamicNode::Fragment(nodes) => nodes.iter().find_map(|node| target(dom, node, name)),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}
fn catalog(edit: bool, rates: bool) -> TaskCatalogPage {
    TaskCatalogPage {
        requester: PermissionRequester {
            org_id: Uuid::now_v7(),
            user_id: Uuid::now_v7(),
        },
        can_edit: edit,
        can_read_rates: rates,
        can_edit_rates: edit && rates,
        tasks: vec![TaskCatalogEntry {
            id: Uuid::now_v7(),
            name: "A private task".into(),
            billable_default: true,
            is_default: false,
            active: true,
            default_rate_cents: rates.then_some(8000),
            synced_from_harvest: false,
        }],
        next_after: None,
    }
}

/// The opening tag and text of the element with this `id`.
fn element<'a>(html: &'a str, id: &str) -> &'a str {
    let start = html
        .find(&format!("id=\"{id}\""))
        .unwrap_or_else(|| panic!("missing {id}: {html}"));
    let start = html[..start].rfind('<').unwrap();
    let end = start + html[start..].find("</").unwrap();
    &html[start..end]
}

#[tokio::test]
async fn an_editor_gets_one_actions_menu_per_row_with_edit_then_archive() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let page = catalog(true, false);
    let id = page.tasks[0].id;
    reply.send(Ok(page)).unwrap();
    ui.settle();
    let html = ui.html();
    let trigger = element(&html, &format!("task-actions-{id}-trigger"));
    assert!(
        trigger.contains("aria-label=\"Actions for A private task\"")
            && trigger.contains("aria-haspopup=\"menu\""),
        "{trigger}"
    );
    let edit = element(&html, &format!("tasks-edit-{id}"));
    let archive = element(&html, &format!("task-activity-{id}"));
    assert!(
        edit.contains("role=\"menuitem\"") && edit.ends_with(">Edit"),
        "{edit}"
    );
    assert!(
        archive.contains("role=\"menuitem\"") && archive.ends_with(">Archive"),
        "{archive}"
    );
    assert!(html.find(edit).unwrap() < html.find(archive).unwrap());
    // Status is a badge, not plain text.
    assert!(
        html.contains("class=\"badge badge-success\">Active</span>"),
        "{html}"
    );
}

#[tokio::test]
async fn an_archived_task_offers_restore_and_shows_an_archived_badge() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let mut page = catalog(true, false);
    page.tasks[0].active = false;
    let id = page.tasks[0].id;
    reply.send(Ok(page)).unwrap();
    ui.settle();
    let html = ui.html();
    assert!(
        element(&html, &format!("task-activity-{id}")).ends_with(">Restore"),
        "{html}"
    );
    assert!(
        html.contains("class=\"badge badge-neutral\">Archived</span>"),
        "{html}"
    );
    ui.click(&format!("task-activity-{id}"));
    assert!(ui.html().contains("Restore this task?"));
    assert!(
        probe.activity.borrow().is_empty(),
        "restoring still asks first"
    );
}

#[tokio::test]
async fn a_rate_is_a_template_without_a_currency() {
    for (cents, shown) in [
        (Some(8050), "80.50 / h"),
        (Some(123_456), "1234.56 / h"),
        (None, "No rate"),
    ] {
        let probe = Probe::default();
        let reply = probe.reply();
        let mut ui = Harness::new(&probe);
        let mut page = catalog(false, true);
        page.tasks[0].default_rate_cents = cents;
        reply.send(Ok(page)).unwrap();
        ui.settle();
        let html = ui.html();
        assert!(html.contains(&format!(">{shown}</td>")), "{html}");
        assert!(
            html.contains("each project uses them in its own currency"),
            "{html}"
        );
    }
}

#[tokio::test]
async fn a_reader_gets_no_row_menu() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let page = catalog(false, false);
    let id = page.tasks[0].id;
    reply.send(Ok(page)).unwrap();
    ui.settle();
    assert!(
        !ui.html().contains(&format!("task-actions-{id}")),
        "{}",
        ui.html()
    );
}

#[tokio::test]
async fn pending_denied_and_read_only_catalogs_do_not_offer_mutations_or_hidden_rates() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    assert!(ui.html().contains("Loading tasks"));
    assert!(!ui.html().contains("tasks-new"));
    assert!(!ui.html().contains("Task catalog</"));
    reply.send(Ok(catalog(false, false))).unwrap();
    ui.settle();
    let html = ui.html();
    assert!(html.contains("A private task") && html.contains("read-only"));
    assert!(!html.contains("tasks-edit-") && !html.contains("Default hourly rate"));
    assert!(!html.contains("tasks-new"));
    let reply = probe.reply();
    ui.click("tasks-refresh");
    assert!(!ui.html().contains("A private task"));
    // The pinned read and the unpinned one are both refused: a real refusal.
    let unpinned = probe.reply();
    for reply in [reply, unpinned] {
        reply
            .send(Err(ServerFnError::ServerError {
                code: 403,
                message: "private SQL detail".into(),
                details: None,
            }))
            .unwrap();
        ui.settle();
    }
    assert_eq!(probe.requests.borrow().last().unwrap().2, None);
    let html = ui.html();
    assert!(html.contains("Access unavailable"));
    assert!(!html.contains("private SQL detail"));
    // Only the header and the state: no filter, refresh or pager around it.
    for control in [
        "tasks-activity",
        "tasks-refresh",
        "tasks-previous",
        "tasks-next",
    ] {
        assert!(!html.contains(control), "{control}: {html}");
    }
}

#[tokio::test]
async fn creation_without_rates_keeps_validation_input_and_refreshes_after_success() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let mut page = catalog(true, false);
    page.tasks.clear();
    let requester = page.requester;
    reply.send(Ok(page.clone())).unwrap();
    ui.settle();
    let archived = probe.reply();
    ui.click("tasks-activity-archived");
    archived.send(Ok(page.clone())).unwrap();
    ui.settle();
    ui.click("tasks-new");
    assert!(ui.html().contains("New task"));
    assert!(!ui.html().contains("task-rate") && !ui.html().contains(">Archive<"));
    ui.form_event("task-edit-form", "submit", "");
    assert!(probe.creations.borrow().is_empty());
    assert!(ui.html().contains("Enter a task name"));
    ui.form_event("task-name", "input", "New consulting task");
    *probe.mutation_error.borrow_mut() = Some(ServerFnError::ServerError {
        code: 409,
        message: "Reload and retry".into(),
        details: None,
    });
    ui.form_event("task-edit-form", "submit", "");
    assert_eq!(
        probe.creations.borrow()[0],
        (
            "New consulting task".into(),
            true,
            false,
            TaskRateEdit::Preserve {},
            requester,
        )
    );
    assert!(ui.html().contains("Reload and retry") && ui.html().contains("New consulting task"));
    let (send, receive) = oneshot::channel();
    *probe.creation_reply.borrow_mut() = Some(receive);
    let reload = probe.reply();
    ui.form_event("task-edit-form", "submit", "");
    send.send(Ok(Task {
        id: Uuid::now_v7(),
        org_id: requester.org_id,
        name: "New consulting task".into(),
        billable_default: true,
        default_rate_cents: None,
        active: true,
    }))
    .unwrap();
    ui.settle();
    assert!(!ui.html().contains("task-name"));
    assert!(ui.html().contains("Task created."));
    assert_eq!(
        probe.requests.borrow().last().unwrap(),
        &(TaskActivity::Active, None, Some(requester))
    );
    reload.send(Ok(page)).unwrap();
    ui.settle();
}

#[tokio::test]
async fn creation_validates_exact_rate_blocks_duplicate_submit_and_discards_revoked_form() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let page = catalog(true, true);
    let requester = page.requester;
    reply.send(Ok(page.clone())).unwrap();
    ui.settle();
    ui.click("tasks-new");
    assert!(!ui.html().contains("Current default") && !ui.html().contains("task-rate-action"));
    ui.form_event("task-name", "input", "Exact initial rate");
    ui.form_event("task-edit-form", "submit", "");
    assert_eq!(
        probe.creations.borrow_mut().pop().unwrap().3,
        TaskRateEdit::Preserve {},
        "A financial editor may leave the initial rate blank without setting zero"
    );
    for invalid in ["1.234", "-1", "NaN"] {
        ui.form_event("task-rate", "input", invalid);
        ui.form_event("task-edit-form", "submit", "");
        assert!(probe.creations.borrow().is_empty(), "{invalid}");
    }
    ui.form_event("task-rate", "input", "80.5");
    let (send, receive) = oneshot::channel();
    *probe.creation_reply.borrow_mut() = Some(receive);
    ui.form_event("task-edit-form", "submit", "");
    ui.form_event("task-edit-form", "submit", "");
    assert_eq!(
        &*probe.creations.borrow(),
        &[(
            "Exact initial rate".into(),
            true,
            false,
            TaskRateEdit::Set { amount_cents: 8050 },
            requester,
        )]
    );
    assert!(ui.html().contains("Saving…"));
    let reload = probe.reply();
    send.send(Err(ServerFnError::ServerError {
        code: 403,
        message: "Revoked".into(),
        details: None,
    }))
    .unwrap();
    ui.settle();
    assert!(!ui.html().contains("task-name"));
    assert!(!ui.html().contains("Task created."));
    let mut read_only = page;
    read_only.can_edit = false;
    read_only.can_edit_rates = false;
    reload.send(Ok(read_only)).unwrap();
    ui.settle();
    assert!(!ui.html().contains("tasks-new"));
}

#[tokio::test]
async fn refresh_discards_new_form_and_re_pins_another_account() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let first = catalog(true, true);
    reply.send(Ok(first.clone())).unwrap();
    ui.settle();
    ui.click("tasks-new");
    ui.form_event("task-name", "input", "Unsaved task");
    let reload = probe.reply();
    ui.click("tasks-refresh");
    assert!(!ui.html().contains("task-name"));
    // Another account answers: the page reads again unpinned and keeps the
    // new account's catalog, not a refusal.
    let unpinned = probe.reply();
    let other = catalog(true, true);
    reload.send(Ok(other.clone())).unwrap();
    ui.settle();
    assert!(!ui.html().contains("A private task"), "{}", ui.html());
    unpinned.send(Ok(other.clone())).unwrap();
    ui.settle();
    let html = ui.html();
    assert!(!html.contains("Access unavailable"), "{html}");
    assert!(
        html.contains("A private task") && html.contains("tasks-new"),
        "{html}"
    );
    assert!(!html.contains("task-name"), "{html}");
    assert!(probe.creations.borrow().is_empty());
    let requests = probe.requests.borrow();
    assert_eq!(requests[1].2, Some(first.requester));
    assert_eq!(requests[2].2, None);
    drop(requests);

    // Later reads are pinned to the new account.
    let reply = probe.reply();
    ui.click("tasks-refresh");
    assert_eq!(
        probe.requests.borrow().last().unwrap().2,
        Some(other.requester)
    );
    reply.send(Ok(other)).unwrap();
    ui.settle();
}

#[tokio::test]
async fn a_refused_pin_reloads_as_the_account_now_signed_in() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let page = catalog(true, true);
    let requester = page.requester;
    let id = page.tasks[0].id;
    reply.send(Ok(page)).unwrap();
    ui.settle();
    ui.click(&format!("tasks-edit-{id}"));
    assert!(ui.html().contains("task-rate-action") && ui.html().contains("80.00 / h"));
    let reply = probe.reply();
    ui.click("tasks-refresh");
    assert!(!ui.html().contains("task-name") && !ui.html().contains("A private task"));
    assert_eq!(probe.requests.borrow().last().unwrap().2, Some(requester));
    // The server refuses the old pin (the requester changed); the unpinned
    // read admits the new account.
    let unpinned = probe.reply();
    reply
        .send(Err(ServerFnError::ServerError {
            code: 403,
            message: "Project requester has changed".into(),
            details: None,
        }))
        .unwrap();
    ui.settle();
    assert_eq!(probe.requests.borrow().last().unwrap().2, None);
    let mut other = catalog(false, false);
    other.tasks[0].name = "Task of the other account".into();
    unpinned.send(Ok(other)).unwrap();
    ui.settle();
    let html = ui.html();
    assert!(!html.contains("Access unavailable"), "{html}");
    assert!(html.contains("Task of the other account"), "{html}");
    assert!(
        !html.contains("task-name") && !html.contains("tasks-new"),
        "{html}"
    );
}

#[tokio::test]
async fn archive_requires_confirmation_uses_loaded_identity_and_invalidates_denied_editor() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let page = catalog(true, false);
    let requester = page.requester;
    let id = page.tasks[0].id;
    reply.send(Ok(page)).unwrap();
    ui.settle();
    // The row's menu archives; the editor no longer does.
    ui.click(&format!("tasks-edit-{id}"));
    assert!(!ui.html().contains("task-rate-action") && !ui.html().contains("Archive task"));
    ui.click(&format!("task-activity-{id}"));
    assert!(probe.activity.borrow().is_empty());
    assert!(ui.html().contains("every project"));
    *probe.mutation_error.borrow_mut() = Some(ServerFnError::ServerError {
        code: 403,
        message: "Access revoked".into(),
        details: None,
    });
    let reload = probe.reply();
    ui.click("task-activity-dialog-confirm");
    assert_eq!(
        &*probe.activity.borrow(),
        &[(id.to_string(), false, requester)]
    );
    assert!(!ui.html().contains("task-name"));
    reload.send(Err(ServerFnError::new("unavailable"))).unwrap();
    ui.settle();
    assert!(!ui.html().contains("Task archived."));
}

#[tokio::test]
async fn name_edit_preserves_rates_and_keeps_input_on_validation_failure() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let page = catalog(true, false);
    let requester = page.requester;
    let id = page.tasks[0].id;
    reply.send(Ok(page)).unwrap();
    ui.settle();
    ui.click(&format!("tasks-edit-{id}"));
    ui.form_event("task-name", "input", "Changed name");
    *probe.mutation_error.borrow_mut() = Some(ServerFnError::ServerError {
        code: 409,
        message: "Task name already exists".into(),
        details: None,
    });
    ui.form_event("task-edit-form", "submit", "");
    assert_eq!(
        &*probe.updates.borrow(),
        &[(id.to_string(), TaskRateEdit::Preserve {}, requester)]
    );
    assert!(ui.html().contains("Changed name") && ui.html().contains("Task name already exists"));
    assert!(!ui.html().contains("Task updated."));
}

#[tokio::test]
async fn catalog_groups_common_tasks_and_editor_sends_the_common_flag() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let mut page = catalog(true, false);
    let requester = page.requester;
    let mut common = page.tasks[0].clone();
    common.id = Uuid::now_v7();
    common.name = "A common task".into();
    common.is_default = true;
    page.tasks.insert(0, common.clone());
    reply.send(Ok(page)).unwrap();
    ui.settle();
    let html = ui.html();
    let at = |text: &str| html.find(text).unwrap_or_else(|| panic!("{text}: {html}"));
    assert!(at("Common tasks") < at("A common task"));
    assert!(at("A common task") < at("Other tasks"));
    assert!(at("Other tasks") < at("A private task"));

    ui.click(&format!("tasks-edit-{}", common.id));
    let html = ui.html();
    let checkbox = &html[html.find(r#"id="task-common""#).unwrap()..];
    let checkbox = &checkbox[..checkbox.find('>').unwrap()];
    assert!(checkbox.contains(r#"aria-checked="true""#));
    assert!(
        checkbox.contains(r#"aria-describedby="task-common-hint""#),
        "the hint is announced with the checkbox: {checkbox}"
    );
    assert!(!checkbox.contains("aria-invalid"), "{checkbox}");
    assert!(html.contains(r#"id="task-common-hint""#), "{html}");

    ui.click("tasks-new");
    ui.form_event("task-name", "input", "Meetings");
    ui.click("task-common");
    ui.form_event("task-edit-form", "submit", "");
    assert_eq!(
        probe.creations.borrow()[0],
        (
            "Meetings".into(),
            true,
            true,
            TaskRateEdit::Preserve {},
            requester
        )
    );
}

#[tokio::test]
async fn common_tasks_group_says_only_active_ones_join_new_projects() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let mut page = catalog(true, false);
    page.tasks[0].is_default = true;
    page.tasks[0].active = false;
    reply.send(Ok(page)).unwrap();
    ui.settle();
    let html = ui.html();
    assert!(
        html.contains("Active common tasks are added to every new project."),
        "{html}"
    );
    assert!(!html.contains(">Added to every new project."), "{html}");
}

#[tokio::test]
async fn financial_editor_sends_a_template_and_clears_for_zero_or_clear() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let page = catalog(true, true);
    let requester = page.requester;
    let id = page.tasks[0].id;
    reply.send(Ok(page)).unwrap();
    ui.settle();
    ui.click(&format!("tasks-edit-{id}"));
    assert!(ui.html().contains("Current default: 80.00 / h"));
    ui.click("task-rate-action-option-set");
    ui.form_event("task-rate", "input", "80.5");
    ui.form_event("task-edit-form", "submit", "");
    assert_eq!(
        probe.updates.borrow()[0],
        (
            id.to_string(),
            TaskRateEdit::Set { amount_cents: 8050 },
            requester
        )
    );
    // Zero is no rate.
    ui.form_event("task-rate", "input", "0");
    ui.form_event("task-edit-form", "submit", "");
    ui.click("task-rate-action-option-clear");
    ui.form_event("task-edit-form", "submit", "");
    assert_eq!(
        probe.updates.borrow()[1..],
        [
            (id.to_string(), TaskRateEdit::Clear {}, requester),
            (id.to_string(), TaskRateEdit::Clear {}, requester)
        ]
    );
}

mod server_fns {
    use super::*;

    /// The Harvest mirror is off in these tests.
    pub mod mirror {
        use dioxus::prelude::ServerFnError;

        pub async fn harvest_mirror_read_only() -> Result<bool, ServerFnError> {
            Ok(false)
        }
    }

    pub async fn create_task(
        name: String,
        billable: bool,
        common: bool,
        rate: TaskRateEdit,
        requester: PermissionRequester,
    ) -> Result<Task, ServerFnError> {
        let probe = consume_context::<Probe>();
        probe
            .creations
            .borrow_mut()
            .push((name, billable, common, rate, requester));
        let receive = probe.creation_reply.borrow_mut().take();
        if let Some(receive) = receive {
            return receive.await.unwrap();
        }
        Err(probe
            .mutation_error
            .borrow_mut()
            .take()
            .unwrap_or_else(|| ServerFnError::new("Unexpected creation")))
    }
    pub async fn load_task_catalog(
        activity: TaskActivity,
        cursor: Option<TaskCursor>,
        requester: Option<PermissionRequester>,
    ) -> Response {
        let probe = consume_context::<Probe>();
        probe
            .requests
            .borrow_mut()
            .push((activity, cursor, requester));
        let receive = probe
            .replies
            .borrow_mut()
            .pop_front()
            .expect("queued catalog response");
        receive.await.unwrap()
    }
    pub async fn update_task(
        id: String,
        _name: String,
        _billable: bool,
        _common: bool,
        rate: TaskRateEdit,
        requester: PermissionRequester,
    ) -> Result<Task, ServerFnError> {
        let probe = consume_context::<Probe>();
        probe.updates.borrow_mut().push((id, rate, requester));
        Err(probe
            .mutation_error
            .borrow_mut()
            .take()
            .unwrap_or_else(|| ServerFnError::new("Unexpected update")))
    }
    pub async fn set_task_active(
        id: String,
        active: bool,
        requester: PermissionRequester,
    ) -> Result<Task, ServerFnError> {
        let probe = consume_context::<Probe>();
        probe.activity.borrow_mut().push((id, active, requester));
        Err(probe
            .mutation_error
            .borrow_mut()
            .take()
            .expect("configured mutation failure"))
    }
}
