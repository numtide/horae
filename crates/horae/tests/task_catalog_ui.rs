#![cfg(feature = "server")]

use dioxus::prelude::*;
use dioxus_html::SerializedHtmlEventConverter;
use futures_util::FutureExt;
use std::{any::Any, cell::RefCell, collections::VecDeque, rc::Rc};
use tokio::sync::oneshot;
use uuid::Uuid;

#[allow(dead_code)]
#[path = "../src/components/button.rs"]
pub mod button;
#[path = "../src/components/confirm_dialog.rs"]
pub mod confirm_dialog;
#[path = "../src/components/controls.rs"]
pub mod controls;
#[allow(dead_code)]
#[path = "../src/components/debounce.rs"]
pub mod debounce;
#[path = "../src/components/export_dialog.rs"]
pub mod export_dialog;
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
#[allow(dead_code)]
#[path = "../src/components/table.rs"]
pub mod table;
#[allow(dead_code)]
#[path = "../src/components/toast.rs"]
pub mod toast;
mod components {
    pub use super::{
        button, confirm_dialog, controls, debounce, export_dialog, filter_bar, form, icons, menu,
        modal, page_header, screen_state, select_field, synced, table, toast,
    };
}
pub use horae_types::{permission_editor, task};
mod models {
    pub use super::{permission_editor, task};
}
#[path = "../src/pages/tasks.rs"]
mod page;

use permission_editor::PermissionRequester;
use task::*;
type Response = Result<TaskCatalogPage, ServerFnError>;
type TaskResponse = Result<Task, ServerFnError>;
type Creation = (String, bool, bool, TaskRateEdit, PermissionRequester);
/// A mutation the page sent: the server function's name, the task ids and
/// the requester.
type Call = (&'static str, Vec<String>, PermissionRequester);
#[derive(Clone, Default)]
struct Probe {
    replies: Rc<RefCell<VecDeque<oneshot::Receiver<Response>>>>,
    requests: Rc<RefCell<Vec<Option<PermissionRequester>>>>,
    updates: Rc<RefCell<Vec<(String, TaskRateEdit, PermissionRequester)>>>,
    calls: Rc<RefCell<Vec<Call>>>,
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
    fn fail_next(&self, code: u16, message: &str) {
        *self.mutation_error.borrow_mut() = Some(ServerFnError::ServerError {
            code,
            message: message.into(),
            details: None,
        });
    }
}
fn app(probe: Probe) -> Element {
    use_context_provider(|| probe);
    toast::use_toast_provider();
    rsx! {
        page::TaskCatalog {}
        toast::ToastStack {}
    }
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
    /// A harness showing `page`.
    fn loaded(probe: &Probe, page: TaskCatalogPage) -> Self {
        let reply = probe.reply();
        let mut ui = Self::new(probe);
        reply.send(Ok(page)).unwrap();
        ui.settle();
        ui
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

fn entry(
    name: &str,
    common: bool,
    active: bool,
    has_time: bool,
    rate: Option<i64>,
) -> TaskCatalogEntry {
    TaskCatalogEntry {
        id: Uuid::now_v7(),
        name: name.into(),
        billable_default: true,
        is_default: common,
        active,
        default_rate_cents: rate,
        has_time,
        synced_from_harvest: false,
    }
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
        can_add_to_projects: edit,
        tasks: vec![entry(
            "A private task",
            false,
            true,
            false,
            rates.then_some(8000),
        )],
    }
}

fn saved_task(page: &TaskCatalogPage, name: &str) -> Task {
    Task {
        id: Uuid::now_v7(),
        org_id: page.requester.org_id,
        name: name.into(),
        billable_default: true,
        default_rate_cents: None,
        active: true,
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
async fn an_editor_gets_one_actions_menu_per_row_in_order() {
    let probe = Probe::default();
    let page = catalog(true, false);
    let id = page.tasks[0].id;
    let ui = Harness::loaded(&probe, page);
    let html = ui.html();
    let trigger = element(&html, &format!("task-actions-{id}-trigger"));
    assert!(
        trigger.contains("aria-label=\"Actions for A private task\"")
            && trigger.contains("aria-haspopup=\"menu\""),
        "{trigger}"
    );
    let items = [
        (format!("task-edit-{id}"), ">Edit"),
        (format!("task-add-all-{id}"), ">Add to all projects…"),
        (format!("task-archive-{id}"), ">Archive"),
        (format!("task-delete-{id}"), ">Delete…"),
    ];
    let mut last = 0;
    for (item, text) in &items {
        let found = element(&html, item);
        assert!(
            found.contains("role=\"menuitem\"") && found.ends_with(text),
            "{found}"
        );
        let at = html.find(found).unwrap();
        assert!(at > last, "{item} out of order");
        last = at;
    }
    // A task without time can be deleted.
    assert!(!element(&html, &format!("task-delete-{id}")).contains("disabled"));
}

#[tokio::test]
async fn delete_is_disabled_with_its_reason_for_a_task_with_time() {
    let probe = Probe::default();
    let mut page = catalog(true, false);
    page.tasks[0].has_time = true;
    let id = page.tasks[0].id;
    let mut ui = Harness::loaded(&probe, page);
    let html = ui.html();
    let delete = &html[html.find(&format!("id=\"task-delete-{id}\"")).unwrap()..];
    let delete = &delete[..delete.find("</button>").unwrap()];
    // Focusable, so keyboard and screen readers reach the reason.
    assert!(
        delete.contains("aria-disabled=\"true\"") && !delete.contains(" disabled="),
        "{delete}"
    );
    assert!(
        delete.contains("It has tracked time: archive it instead."),
        "{delete}"
    );
    ui.click(&format!("task-delete-{id}"));
    assert!(!ui.html().contains("Delete this task?"));
}

#[tokio::test]
async fn a_synced_task_is_badged_without_selection_or_actions() {
    let probe = Probe::default();
    let mut page = catalog(true, false);
    page.tasks[0].synced_from_harvest = true;
    let id = page.tasks[0].id;
    let ui = Harness::loaded(&probe, page);
    let html = ui.html();
    assert!(html.contains("Synced from Harvest"), "{html}");
    assert!(!html.contains(&format!("task-select-{id}")), "{html}");
    assert!(!html.contains(&format!("task-delete-{id}")), "{html}");
}

#[tokio::test]
async fn the_archived_list_restores_at_once() {
    let probe = Probe::default();
    let mut page = catalog(true, false);
    page.tasks
        .push(entry("An old task", false, false, true, None));
    let requester = page.requester;
    let archived = page.tasks[1].id;
    let mut ui = Harness::loaded(&probe, page.clone());
    assert!(ui.html().contains("Active tasks (1)"));
    assert!(!ui.html().contains("An old task"));
    ui.click("tasks-status-archived");
    let html = ui.html();
    assert!(
        html.contains("An old task") && !html.contains("A private task"),
        "{html}"
    );
    let restore = element(&html, &format!("task-restore-{archived}"));
    assert!(
        restore.contains("aria-label=\"Restore An old task\""),
        "{restore}"
    );
    // Archived rows have no selection or menu.
    assert!(!html.contains(&format!("task-select-{archived}")));
    let reload = probe.reply();
    ui.click(&format!("task-restore-{archived}"));
    assert_eq!(
        &*probe.calls.borrow(),
        &[(
            "set_task_active:true",
            vec![archived.to_string()],
            requester
        )]
    );
    assert!(
        !ui.html().contains("Restore this task?"),
        "restoring asks nothing"
    );
    assert!(ui.html().contains(
        "Task restored to the catalog. Its project links stay archived: use Add to all projects"
    ));
    reload.send(Ok(page)).unwrap();
    ui.settle();
}

/// Someone who may not add to all projects is not pointed to it.
#[tokio::test]
async fn the_restore_notice_names_add_to_all_only_when_allowed() {
    let probe = Probe::default();
    let mut page = catalog(true, false);
    page.can_add_to_projects = false;
    page.tasks
        .push(entry("An old task", false, false, true, None));
    let archived = page.tasks[1].id;
    let mut ui = Harness::loaded(&probe, page.clone());
    ui.click("tasks-status-archived");
    let reload = probe.reply();
    ui.click(&format!("task-restore-{archived}"));
    let html = ui.html();
    assert!(
        html.contains("Task restored to the catalog. Its project links stay archived.")
            && !html.contains("Add to all projects"),
        "{html}"
    );
    reload.send(Ok(page)).unwrap();
    ui.settle();
}

#[tokio::test]
async fn a_rate_is_a_template_without_a_currency() {
    for (cents, shown) in [
        (Some(8050), "80.50 / h"),
        (Some(123_456), "1234.56 / h"),
        (None, "No rate"),
    ] {
        let probe = Probe::default();
        let mut page = catalog(false, true);
        page.tasks[0].default_rate_cents = cents;
        let ui = Harness::loaded(&probe, page);
        let html = ui.html();
        assert!(html.contains(&format!(">{shown}</td>")), "{html}");
        assert!(
            html.contains("each project uses them in its own currency"),
            "{html}"
        );
    }
}

#[tokio::test]
async fn a_reader_gets_no_row_menu_selection_or_new_task() {
    let probe = Probe::default();
    let page = catalog(false, false);
    let id = page.tasks[0].id;
    let ui = Harness::loaded(&probe, page);
    let html = ui.html();
    for absent in [
        format!("task-actions-{id}"),
        format!("task-select-{id}"),
        "tasks-other-select".into(),
        "tasks-new".into(),
        "Default hourly rate".into(),
    ] {
        assert!(!html.contains(&absent), "{absent}: {html}");
    }
    assert!(html.contains("read-only") && html.contains("id=\"tasks-export\""));
}

#[tokio::test]
async fn loading_shows_skeleton_rows_and_a_refusal_shows_only_the_header_and_state() {
    let probe = Probe::default();
    let reply = probe.reply();
    let mut ui = Harness::new(&probe);
    let html = ui.html();
    assert!(
        html.contains("Loading tasks") && html.contains("table-skeleton"),
        "{html}"
    );
    assert!(!html.contains("id=\"tasks-new\"") && !html.contains("id=\"tasks-export\""));
    reply
        .send(Err(ServerFnError::ServerError {
            code: 403,
            message: "private SQL detail".into(),
            details: None,
        }))
        .unwrap();
    ui.settle();
    let html = ui.html();
    assert!(html.contains("Access unavailable"));
    assert!(!html.contains("private SQL detail"));
    for control in [
        "id=\"tasks-status",
        "id=\"tasks-search\"",
        "id=\"tasks-export\"",
        "table-container",
    ] {
        assert!(!html.contains(control), "{control}: {html}");
    }
}

/// The whole catalog arrives at once: no pager and no refresh button.
#[tokio::test]
async fn the_list_has_no_pager_or_refresh() {
    let probe = Probe::default();
    let ui = Harness::loaded(&probe, catalog(true, true));
    let html = ui.html();
    for control in [
        "tasks-refresh",
        "tasks-previous",
        "tasks-next",
        "Refresh tasks",
    ] {
        assert!(!html.contains(control), "{control}: {html}");
    }
    assert_eq!(*probe.requests.borrow(), [None]);
}

#[tokio::test]
async fn search_narrows_both_groups_and_says_when_nothing_matches() {
    let probe = Probe::default();
    let mut page = catalog(true, false);
    page.tasks
        .insert(0, entry("Design review", true, true, false, None));
    let mut ui = Harness::loaded(&probe, page);
    ui.form_event("tasks-search", "input", "design");
    let html = ui.html();
    assert!(
        html.contains("Design review") && !html.contains("A private task"),
        "{html}"
    );
    assert!(
        html.contains("Common tasks") && !html.contains("Other tasks"),
        "{html}"
    );
    ui.form_event("tasks-search", "input", "nothing like it");
    let html = ui.html();
    assert!(html.contains("No tasks match “nothing like it”"), "{html}");
    ui.click_button_named("Clear search");
    assert!(ui.html().contains("A private task"));
}

impl Harness {
    /// Clicks the first button whose text is exactly `text`.
    fn click_button_named(&mut self, text: &str) {
        let html = self.html();
        let end = html
            .find(&format!(">{text}</button>"))
            .unwrap_or_else(|| panic!("no {text} button: {html}"));
        let start = html[..end].rfind("<button").unwrap();
        let tag = &html[start..end];
        let id = tag
            .split("id=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .map(str::to_owned);
        match id {
            Some(id) => self.click(&id),
            None => panic!("{text} has no id: {tag}"),
        }
    }
}

#[tokio::test]
async fn a_refused_selection_closes_and_loads_the_list_again() {
    let probe = Probe::default();
    let mut page = catalog(true, false);
    page.tasks
        .push(entry("Tracked task", false, true, true, None));
    let mut ui = Harness::loaded(&probe, page.clone());
    ui.click("tasks-other-select");
    ui.click("tasks-bulk-remove");
    probe.fail_next(409, "A task to be deleted has tracked time now.");
    let reload = probe.reply();
    ui.click("task-action-dialog-confirm");
    let html = ui.html();
    assert!(!html.contains("Archive or delete 2 tasks?"), "{html}");
    assert!(
        html.contains("A task to be deleted has tracked time now."),
        "{html}"
    );
    assert!(
        html.contains("aria-busy=\"true\""),
        "the list reloads: {html}"
    );
    assert!(html.contains("2 selected"), "the selection is kept: {html}");
    reload.send(Ok(page)).unwrap();
    ui.settle();
}

#[tokio::test]
async fn selecting_tasks_offers_archive_or_delete_with_the_rule() {
    let probe = Probe::default();
    let mut page = catalog(true, false);
    page.tasks
        .push(entry("Tracked task", false, true, true, None));
    page.tasks
        .insert(0, entry("Common task", true, true, false, None));
    let requester = page.requester;
    let (common, unused, tracked) = (page.tasks[0].id, page.tasks[1].id, page.tasks[2].id);
    let mut ui = Harness::loaded(&probe, page.clone());
    assert!(!ui.html().contains("bulk-bar"));
    // The group's box selects every task of that group, and only those.
    ui.click("tasks-other-select");
    let html = ui.html();
    assert!(html.contains("2 selected"), "{html}");
    assert!(element(&html, "tasks-common-select").contains("aria-checked=\"false\""));
    ui.click(&format!("task-select-{common}"));
    assert!(ui.html().contains("3 selected"));
    ui.click(&format!("task-select-{common}"));
    ui.click("tasks-bulk-remove");
    let html = ui.html();
    assert!(html.contains("Archive or delete 2 tasks?"), "{html}");
    assert!(
        html.contains("Tasks with tracked time are archived"),
        "{html}"
    );
    assert!(
        element(&html, "task-bulk-archived").ends_with("1 task has time and will be archived.")
    );
    assert!(
        element(&html, "task-bulk-deleted").ends_with("1 task has no time and will be deleted.")
    );
    let reload = probe.reply();
    ui.click("task-action-dialog-confirm");
    let calls = probe.calls.borrow().clone();
    let (name, ids, who) = calls[0].clone();
    // The split the dialog showed is the one sent.
    let expected = vec![format!("archive:{tracked}"), format!("delete:{unused}")];
    assert_eq!(
        (name, ids, who),
        ("archive_or_delete_tasks", expected, requester)
    );
    let html = ui.html();
    assert!(html.contains("1 archived, 1 deleted."), "{html}");
    assert!(
        !html.contains("bulk-bar"),
        "the selection is emptied: {html}"
    );
    // The reload keeps the rows on screen, dimmed.
    assert!(
        html.contains("aria-busy=\"true\"") && html.contains("Tracked task"),
        "{html}"
    );
    reload.send(Ok(page)).unwrap();
    ui.settle();
    assert!(!ui.html().contains("aria-busy=\"true\""));
}

#[tokio::test]
async fn add_to_all_projects_asks_first_and_reports_the_count() {
    let probe = Probe::default();
    let page = catalog(true, false);
    let requester = page.requester;
    let id = page.tasks[0].id;
    let mut ui = Harness::loaded(&probe, page.clone());
    ui.click(&format!("task-add-all-{id}"));
    let html = ui.html();
    assert!(html.contains("Add this task to all projects?"), "{html}");
    assert!(html.contains("every active project"), "{html}");
    assert!(probe.calls.borrow().is_empty());
    let reload = probe.reply();
    ui.click("task-action-dialog-confirm");
    assert_eq!(
        &*probe.calls.borrow(),
        &[("add_task_to_all_projects", vec![id.to_string()], requester)]
    );
    // Links turned back on are counted apart from new ones, in one sentence.
    assert!(
        ui.html()
            .contains("Task added to 3 projects and turned back on in 1 where it was archived.")
    );
    reload.send(Ok(page)).unwrap();
    ui.settle();
}

#[tokio::test]
async fn delete_asks_first_and_a_refusal_stays_in_the_dialog() {
    let probe = Probe::default();
    let page = catalog(true, false);
    let requester = page.requester;
    let id = page.tasks[0].id;
    let mut ui = Harness::loaded(&probe, page);
    ui.click(&format!("task-delete-{id}"));
    assert!(ui.html().contains("Delete this task?"));
    assert!(ui.html().contains("This cannot be undone."));
    probe.fail_next(409, "This task has tracked time. Archive it instead.");
    ui.click("task-action-dialog-confirm");
    assert_eq!(
        &*probe.calls.borrow(),
        &[("delete_task", vec![id.to_string()], requester)]
    );
    let html = ui.html();
    assert!(
        html.contains("Delete this task?") && html.contains("Archive it instead."),
        "{html}"
    );
    assert!(!html.contains("Task deleted."));
}

#[tokio::test]
async fn archive_asks_first_and_a_denied_write_closes_the_dialog() {
    let probe = Probe::default();
    let page = catalog(true, false);
    let requester = page.requester;
    let id = page.tasks[0].id;
    let mut ui = Harness::loaded(&probe, page);
    ui.click(&format!("task-archive-{id}"));
    assert!(probe.calls.borrow().is_empty());
    assert!(ui.html().contains("every project"));
    probe.fail_next(403, "Access revoked");
    let reload = probe.reply();
    ui.click("task-action-dialog-confirm");
    assert_eq!(
        &*probe.calls.borrow(),
        &[("set_task_active:false", vec![id.to_string()], requester)]
    );
    let html = ui.html();
    assert!(
        html.contains("Your session or task permissions changed"),
        "{html}"
    );
    reload.send(Err(ServerFnError::new("unavailable"))).unwrap();
    ui.settle();
    assert!(!ui.html().contains("Task archived."));
}

#[tokio::test]
async fn creation_validates_keeps_input_and_reloads_after_success() {
    let probe = Probe::default();
    let mut page = catalog(true, false);
    page.tasks.clear();
    let requester = page.requester;
    let mut ui = Harness::loaded(&probe, page.clone());
    assert!(ui.html().contains("No active tasks"));
    ui.click("tasks-new");
    assert!(ui.html().contains("New task"));
    assert!(!ui.html().contains("task-rate"));
    ui.form_event("task-edit-form", "submit", "");
    assert!(probe.creations.borrow().is_empty());
    assert!(ui.html().contains("Enter a task name"));
    ui.form_event("task-name", "input", "New consulting task");
    probe.fail_next(409, "Reload and retry");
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
    send.send(Ok(saved_task(&page, "New consulting task")))
        .unwrap();
    ui.settle();
    assert!(!ui.html().contains("id=\"task-name\""));
    assert!(ui.html().contains("Task created."));
    assert!(
        probe.calls.borrow().is_empty(),
        "not added to projects unless asked"
    );
    assert_eq!(probe.requests.borrow().last().unwrap(), &Some(requester));
    reload.send(Ok(page)).unwrap();
    ui.settle();
}

#[tokio::test]
async fn creation_can_add_the_task_to_all_existing_projects() {
    let probe = Probe::default();
    let page = catalog(true, false);
    let requester = page.requester;
    let mut ui = Harness::loaded(&probe, page.clone());
    ui.click("tasks-new");
    ui.form_event("task-name", "input", "Support");
    ui.click("task-add-all");
    let (send, receive) = oneshot::channel();
    *probe.creation_reply.borrow_mut() = Some(receive);
    let reload = probe.reply();
    ui.form_event("task-edit-form", "submit", "");
    let created = saved_task(&page, "Support");
    send.send(Ok(created.clone())).unwrap();
    ui.settle();
    assert_eq!(
        &*probe.calls.borrow(),
        &[(
            "add_task_to_all_projects",
            vec![created.id.to_string()],
            requester
        )]
    );
    assert!(ui.html().contains("Task created and added to 3 projects."));
    reload.send(Ok(page)).unwrap();
    ui.settle();
}

#[tokio::test]
async fn the_editor_offers_add_to_all_only_when_creating() {
    let probe = Probe::default();
    let page = catalog(true, false);
    let id = page.tasks[0].id;
    let mut ui = Harness::loaded(&probe, page);
    ui.click(&format!("task-edit-{id}"));
    assert!(ui.html().contains("Edit task") && !ui.html().contains("task-add-all\""));
}

/// Someone who edits tasks but not every project is not offered either way
/// to add a task to all projects.
#[tokio::test]
async fn add_to_all_is_hidden_without_project_writing() {
    let probe = Probe::default();
    let mut page = catalog(true, false);
    page.can_add_to_projects = false;
    let id = page.tasks[0].id;
    let mut ui = Harness::loaded(&probe, page);
    let html = ui.html();
    assert!(html.contains(&format!("id=\"task-edit-{id}\"")));
    assert!(!html.contains(&format!("id=\"task-add-all-{id}\"")));
    ui.click("tasks-new");
    let html = ui.html();
    assert!(html.contains("id=\"task-name\"") && !html.contains("id=\"task-add-all\""));
}

#[tokio::test]
async fn creation_validates_exact_rate_blocks_duplicate_submit_and_discards_revoked_form() {
    let probe = Probe::default();
    let page = catalog(true, true);
    let requester = page.requester;
    let mut ui = Harness::loaded(&probe, page.clone());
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
    assert!(!ui.html().contains("id=\"task-name\""));
    assert!(!ui.html().contains("Task created."));
    let mut read_only = page;
    read_only.can_edit = false;
    read_only.can_edit_rates = false;
    reload.send(Ok(read_only)).unwrap();
    ui.settle();
    assert!(!ui.html().contains("id=\"tasks-new\""));
}

/// After a change, the reload answers for another account: the page reads
/// again unpinned, shows that account's catalog and pins later reads to it.
#[tokio::test]
async fn a_reload_for_another_account_re_pins_the_catalog() {
    let probe = Probe::default();
    let first = catalog(true, true);
    let id = first.tasks[0].id;
    let mut ui = Harness::loaded(&probe, first.clone());
    let reload = probe.reply();
    ui.click(&format!("task-delete-{id}"));
    ui.click("task-action-dialog-confirm");
    let unpinned = probe.reply();
    let mut other = catalog(false, false);
    other.tasks[0].name = "Task of the other account".into();
    reload.send(Ok(other.clone())).unwrap();
    ui.settle();
    unpinned.send(Ok(other.clone())).unwrap();
    ui.settle();
    let html = ui.html();
    assert!(!html.contains("Access unavailable"), "{html}");
    assert!(html.contains("Task of the other account"), "{html}");
    assert!(!html.contains("id=\"tasks-new\""), "{html}");
    assert_eq!(
        *probe.requests.borrow(),
        [None, Some(first.requester), None]
    );
}

#[tokio::test]
async fn name_edit_preserves_rates_and_keeps_input_on_validation_failure() {
    let probe = Probe::default();
    let page = catalog(true, false);
    let requester = page.requester;
    let id = page.tasks[0].id;
    let mut ui = Harness::loaded(&probe, page);
    ui.click(&format!("task-edit-{id}"));
    ui.form_event("task-name", "input", "Changed name");
    probe.fail_next(409, "Task name already exists");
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
    let mut page = catalog(true, false);
    let requester = page.requester;
    let common = entry("A common task", true, true, false, None);
    page.tasks.insert(0, common.clone());
    let mut ui = Harness::loaded(&probe, page);
    let html = ui.html();
    let at = |text: &str| html.find(text).unwrap_or_else(|| panic!("{text}: {html}"));
    assert!(at("Common tasks") < at("A common task"));
    assert!(at("A common task") < at("Other tasks"));
    assert!(at("Other tasks") < at("A private task"));
    assert!(
        html.contains("Active common tasks are added to every new project."),
        "{html}"
    );

    ui.click(&format!("task-edit-{}", common.id));
    let html = ui.html();
    let checkbox = &html[html.find(r#"id="task-common""#).unwrap()..];
    let checkbox = &checkbox[..checkbox.find('>').unwrap()];
    assert!(checkbox.contains(r#"aria-checked="true""#));
    assert!(
        checkbox.contains(r#"aria-describedby="task-common-hint""#),
        "the hint is announced with the checkbox: {checkbox}"
    );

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
async fn financial_editor_sends_a_template_and_clears_for_zero_or_clear() {
    let probe = Probe::default();
    let page = catalog(true, true);
    let requester = page.requester;
    let id = page.tasks[0].id;
    let mut ui = Harness::loaded(&probe, page);
    ui.click(&format!("task-edit-{id}"));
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

#[tokio::test]
async fn export_links_to_the_chosen_status_and_format() {
    let probe = Probe::default();
    let page = catalog(true, false);
    let requester = page.requester;
    let mut ui = Harness::loaded(&probe, page);
    ui.click("tasks-export");
    let html = ui.html();
    let pin = format!(
        "expected_org_id={}&#38;expected_user_id={}",
        requester.org_id, requester.user_id
    );
    let link = element(&html, "tasks-export-dialog-download");
    assert!(
        link.contains(&format!(
            "href=\"/api/tasks/export/csv?status=active&#38;{pin}\""
        )),
        "{link}"
    );
    ui.click_button_named("Archived");
    ui.click_button_named("Excel");
    let html = ui.html();
    let link = element(&html, "tasks-export-dialog-download");
    assert!(
        link.contains("href=\"/api/tasks/export/xlsx?status=archived&#38;"),
        "{link}"
    );
    assert!(
        html.contains("the search does not apply"),
        "the dialog says what it exports: {html}"
    );
}

/// Each opening starts at the list on screen, not at the last choice.
#[tokio::test]
async fn export_starts_at_the_status_on_screen() {
    let probe = Probe::default();
    let mut ui = Harness::loaded(&probe, catalog(true, false));
    ui.click("tasks-status-archived");
    ui.click("tasks-export");
    let html = ui.html();
    let link = element(&html, "tasks-export-dialog-download");
    assert!(link.contains("?status=archived&#38;"), "{link}");
    ui.click("tasks-export-dialog-cancel");
    ui.click("tasks-status-active");
    ui.click("tasks-export");
    let html = ui.html();
    let link = element(&html, "tasks-export-dialog-download");
    assert!(link.contains("?status=active&#38;"), "{link}");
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

    /// Records the call and answers with the configured failure, or `ok`.
    fn mutation<T>(
        name: &'static str,
        ids: Vec<String>,
        who: PermissionRequester,
        ok: T,
    ) -> Result<T, ServerFnError> {
        let probe = consume_context::<Probe>();
        probe.calls.borrow_mut().push((name, ids, who));
        match probe.mutation_error.borrow_mut().take() {
            Some(error) => Err(error),
            None => Ok(ok),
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
    pub async fn load_task_catalog(requester: Option<PermissionRequester>) -> Response {
        let probe = consume_context::<Probe>();
        probe.requests.borrow_mut().push(requester);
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
        let name = if active {
            "set_task_active:true"
        } else {
            "set_task_active:false"
        };
        let task = Task {
            id: id.parse().unwrap(),
            org_id: requester.org_id,
            name: String::new(),
            billable_default: true,
            default_rate_cents: None,
            active,
        };
        mutation(name, vec![id], requester, task)
    }
    pub async fn delete_task(
        id: String,
        requester: PermissionRequester,
    ) -> Result<(), ServerFnError> {
        mutation("delete_task", vec![id], requester, ())
    }
    pub async fn add_task_to_all_projects(
        id: String,
        requester: PermissionRequester,
    ) -> Result<TaskLinksAdded, ServerFnError> {
        let links = TaskLinksAdded {
            added: 3,
            reactivated: 1,
        };
        mutation("add_task_to_all_projects", vec![id], requester, links)
    }
    /// Records the split as `archive:<id>` and `delete:<id>`.
    pub async fn archive_or_delete_tasks(
        archive: Vec<Uuid>,
        delete: Vec<Uuid>,
        requester: PermissionRequester,
    ) -> Result<TaskRemoval, ServerFnError> {
        let ids = archive
            .iter()
            .map(|id| format!("archive:{id}"))
            .chain(delete.iter().map(|id| format!("delete:{id}")))
            .collect();
        mutation(
            "archive_or_delete_tasks",
            ids,
            requester,
            TaskRemoval {
                archived: 1,
                deleted: 1,
            },
        )
    }
}
