#![cfg(feature = "server")]

//! Render the production Profile card and workspace time zone field with
//! controlled server responses. No database or HTTP server is needed.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use dioxus::core::{AttributeValue, DynamicNode, ElementId, TemplateAttribute, TemplateNode};
use dioxus::prelude::*;
use dioxus_html::{SerializedFormData, SerializedHtmlEventConverter, SerializedMouseData};
use futures_util::FutureExt;
use horae_core::permissions::catalog::PERMISSION_CATALOG_VERSION;

#[path = "../src/components/badge.rs"]
pub mod badge;
#[allow(dead_code)]
#[path = "../src/components/button.rs"]
pub mod button;
#[allow(dead_code)]
#[path = "../src/components/debounce.rs"]
pub mod debounce;
#[allow(dead_code)]
#[path = "../src/components/form.rs"]
pub mod form;
#[allow(dead_code)]
#[path = "../src/i18n.rs"]
mod i18n;
#[path = "../src/components/icons.rs"]
pub mod icons;
#[path = "../src/components/page_header.rs"]
pub mod page_header;
#[allow(dead_code)]
#[path = "../src/components/screen_state.rs"]
pub mod screen_state;
#[path = "../src/components/select_field.rs"]
pub mod select_field;
#[allow(dead_code)]
#[path = "../src/components/session.rs"]
pub mod session;
#[path = "../src/components/table.rs"]
pub mod table;
#[allow(dead_code)]
#[path = "../src/components/toast.rs"]
pub mod toast;
mod components {
    pub use super::{
        badge, button, debounce, form, icons, page_header, screen_state, select_field, session,
        table, toast,
    };
}
pub use horae_types::{own_permissions as own_permissions_model, user as user_model};
mod models {
    pub use super::{own_permissions_model as own_permissions, user_model as user};
}
#[path = "../src/pages/admin/plugins.rs"]
mod plugins;
#[path = "../src/pages/settings/profile.rs"]
mod profile;
#[path = "../src/pages/admin/workspace.rs"]
mod workspace;

use own_permissions_model::OwnPermissions;
use user_model::{CurrentUser, ProfileOptions};

/// Each profile save's name and personal zone, in order.
type ProfileSaves = Vec<(String, Option<String>)>;

#[derive(Clone)]
struct Probe {
    me: Rc<RefCell<CurrentUser>>,
    me_reads: Rc<Cell<usize>>,
    /// `None` is a failed permission read.
    permissions: Option<OwnPermissions>,
    sign_in: Option<String>,
    profile_saves: Rc<RefCell<ProfileSaves>>,
    workspace_saves: Rc<RefCell<Vec<String>>>,
    /// The next save's refusal, if any.
    refusal: Rc<RefCell<Option<ServerFnError>>>,
    plugins: Vec<server_fns::PluginInfo>,
}

impl Probe {
    fn new() -> Self {
        Self {
            me: Rc::new(RefCell::new(CurrentUser {
                id: uuid::Uuid::nil(),
                org_id: uuid::Uuid::nil(),
                email: "mia@example.test".into(),
                name: "Mia Member".into(),
                timezone: None,
                workspace_timezone: "Europe/Madrid".into(),
                utc_offset_seconds: 3600,
            })),
            me_reads: Rc::default(),
            permissions: Some(OwnPermissions {
                catalog_version: PERMISSION_CATALOG_VERSION,
                grants: Vec::new(),
                is_administrator: false,
                profile: Some("Member".into()),
                access_revision: 1,
                person_revision: 1,
                managed_person_ids: Vec::new(),
                managed_project_ids: Vec::new(),
            }),
            sign_in: Some("sso.example.test".into()),
            profile_saves: Rc::default(),
            workspace_saves: Rc::default(),
            refusal: Rc::default(),
            plugins: Vec::new(),
        }
    }

    fn refuse_next(&self, code: u16, message: &str) {
        *self.refusal.borrow_mut() = Some(ServerFnError::ServerError {
            message: message.into(),
            code,
            details: None,
        });
    }
}

fn profile_app(probe: Probe) -> Element {
    use_context_provider(|| probe);
    session::use_session_provider()?;
    toast::use_toast_provider();
    rsx! {
        profile::SettingsProfile {}
        toast::ToastStack {}
    }
}

fn workspace_app(probe: Probe) -> Element {
    use_context_provider(|| probe);
    session::use_session_provider()?;
    rsx! { workspace::WorkspaceSettings {} }
}

fn plugins_app(probe: Probe) -> Element {
    use_context_provider(|| probe);
    rsx! { plugins::WorkspacePlugins {} }
}

fn mount(app: fn(Probe) -> Element, probe: &Probe) -> VirtualDom {
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let mut dom = VirtualDom::new_with_props(app, probe.clone());
    dom.rebuild_in_place();
    settle(&mut dom);
    dom
}

fn settle(dom: &mut VirtualDom) {
    for _ in 0..20 {
        if dom.wait_for_work().now_or_never().is_none() {
            return;
        }
        dom.render_immediate_to_vec();
    }
    panic!("settings did not settle");
}

/// Which of a template's dynamic attributes marks the element to act on.
type Hit<'a> = &'a dyn Fn(&VNode) -> Option<usize>;

/// The first mounted element, depth first, that `hit` picks out.
fn find(dom: &VirtualDom, vnode: &VNode, hit: Hit) -> Option<ElementId> {
    if let Some(index) = hit(vnode) {
        return vnode.mounted_dynamic_attribute(index, dom);
    }
    vnode
        .dynamic_nodes
        .iter()
        .enumerate()
        .find_map(|(index, node)| match node {
            DynamicNode::Component(component) => component
                .mounted_scope(index, vnode, dom)
                .and_then(|scope| scope.try_root_node())
                .and_then(|node| find(dom, node, hit)),
            DynamicNode::Fragment(nodes) => nodes.iter().find_map(|node| find(dom, node, hit)),
            _ => None,
        })
}

/// The element whose `id` is `id`, written statically or computed (an element
/// with only a static id must also carry some dynamic attribute).
fn by_id(vnode: &VNode, id: &str) -> Option<usize> {
    let template = &vnode.template;
    template.attr_paths.iter().enumerate().position(|(index, path)| {
        let dynamic = vnode.dynamic_attrs[index]
            .iter()
            .any(|a| a.name == "id" && matches!(&a.value, AttributeValue::Text(v) if v == id));
        let mut node = &template.roots[usize::from(path[0])];
        for child in &path[1..] {
            let TemplateNode::Element { children, .. } = node else {
                return dynamic;
            };
            node = &children[usize::from(*child)];
        }
        dynamic
            || matches!(node, TemplateNode::Element { attrs, .. }
                if attrs.iter().any(|a| matches!(a, TemplateAttribute::Static { name: "id", value, .. } if *value == id)))
    })
}

/// A `SelectField` option's button (its template root), found by the label's title.
fn option_button(vnode: &VNode, label: &str) -> Option<usize> {
    let labelled = vnode
        .dynamic_attrs
        .iter()
        .flat_map(|attrs| attrs.iter())
        .any(|a| a.name == "title" && matches!(&a.value, AttributeValue::Text(v) if v == label));
    labelled
        .then(|| {
            vnode
                .template
                .attr_paths
                .iter()
                .position(|path| path.len() == 1)
        })
        .flatten()
}

fn fire(dom: &mut VirtualDom, hit: Hit, kind: &str, data: Box<dyn std::any::Any>) {
    let id = find(dom, dom.base_scope().root_node(), hit).expect("event target rendered");
    let event = Event::new(
        Rc::new(PlatformEventData::new(data)) as Rc<dyn std::any::Any>,
        true,
    );
    dom.runtime().handle_event(kind, event, id);
    settle(dom);
}

fn click(dom: &mut VirtualDom, id: &str) {
    let mouse = Box::<SerializedMouseData>::default();
    fire(dom, &|vnode| by_id(vnode, id), "click", mouse);
}

fn type_into(dom: &mut VirtualDom, id: &str, text: &str) {
    let data = Box::new(SerializedFormData::new(text.into(), vec![]));
    fire(dom, &|vnode| by_id(vnode, id), "input", data);
}

/// Pick a `SelectField` option by its label.
fn pick(dom: &mut VirtualDom, label: &str) {
    let mouse = Box::<SerializedMouseData>::default();
    fire(dom, &|vnode| option_button(vnode, label), "click", mouse);
}

fn html(dom: &VirtualDom) -> String {
    dioxus::ssr::render(dom)
}

/// Whether the rendered `<button id=…>` is disabled.
fn disabled(html: &str, id: &str) -> bool {
    let start = html.find(&format!("id=\"{id}\"")).expect("button rendered");
    html[start..start + html[start..].find('>').unwrap()].contains("disabled=true")
}

/// Whether an input shows `value` and cannot be edited.
fn read_only(html: &str, value: &str) -> bool {
    html.contains(&format!("value=\"{value}\" placeholder=\"\" readonly=true"))
}

#[tokio::test]
async fn profile_shows_identity_and_the_permission_profile_read_only() {
    let probe = Probe::new();
    let dom = mount(profile_app, &probe);
    let html = html(&dom);
    assert!(
        html.contains("value=\"Mia Member\" placeholder=\"\"/>"),
        "{html}"
    );
    for value in ["mia@example.test", "sso.example.test"] {
        assert!(read_only(&html, value), "{value} must be read-only: {html}");
    }
    assert!(html.contains("Workspace default (Europe/Madrid)"), "{html}");
    assert!(disabled(&html, "profile-save"), "{html}");
}

/// The person's access is shown once, on Your access.
#[tokio::test]
async fn the_profile_does_not_repeat_the_persons_access() {
    let html = html(&mount(profile_app, &Probe::new()));
    assert!(!html.contains("profile-access"), "{html}");
    for access in [
        "value=\"Member\"",
        "Individual configuration",
        "permissions",
    ] {
        assert!(!html.contains(access), "{access}: {html}");
    }
}

#[tokio::test]
async fn a_missing_sign_in_provider_is_named_as_development_sign_in() {
    let mut probe = Probe::new();
    probe.sign_in = None;
    let html = html(&mount(profile_app, &probe));
    assert!(read_only(&html, "Development sign-in"), "{html}");
}

#[tokio::test]
async fn the_plugins_page_has_an_empty_state_for_people() {
    let html = html(&mount(plugins_app, &Probe::new()));
    assert!(html.contains("Plugins"), "{html}");
    assert!(html.contains("No plugins installed"), "{html}");
    assert!(html.contains("Plugins add features to Horae."), "{html}");
    for operator_copy in [".wasm", "plugins/", "HORAE_"] {
        assert!(!html.contains(operator_copy), "{operator_copy}: {html}");
    }
    assert!(!html.contains("<table"), "{html}");
}

#[tokio::test]
async fn the_plugins_page_lists_each_loaded_plugin_in_a_table() {
    let mut probe = Probe::new();
    probe.plugins = vec![server_fns::PluginInfo {
        name: "audit-mirror".into(),
        version: "1.2.0".into(),
        hooks: "on_time_entry_saved, on_invoice_sent".into(),
    }];
    let html = html(&mount(plugins_app, &probe));
    assert!(html.contains("aria-label=\"Installed plugins\""), "{html}");
    for cell in [
        "audit-mirror",
        "v1.2.0",
        "Loaded",
        "on_time_entry_saved, on_invoice_sent",
    ] {
        assert!(html.contains(cell), "{cell}: {html}");
    }
    assert!(!html.contains("No plugins installed"), "{html}");
}

/// Workspace settings is one form with one primary action, and the plugins
/// are on their own page.
#[tokio::test]
async fn workspace_settings_is_one_form_without_the_plugins() {
    let html = html(&mount(workspace_app, &Probe::new()));
    assert_eq!(html.matches("btn-primary").count(), 1, "{html}");
    assert_eq!(html.matches("class=\"card").count(), 1, "{html}");
    assert!(html.contains("max-w-form"), "{html}");
    assert!(!html.contains("Plugins"), "{html}");
}

#[tokio::test]
async fn saving_sends_the_name_and_zone_and_rereads_the_session() {
    let probe = Probe::new();
    let mut dom = mount(profile_app, &probe);
    type_into(&mut dom, "profile-name", "Ana Ruiz");
    pick(&mut dom, "Asia/Tokyo");
    assert!(!disabled(&html(&dom), "profile-save"));
    click(&mut dom, "profile-save");
    assert_eq!(
        *probe.profile_saves.borrow(),
        [("Ana Ruiz".to_owned(), Some("Asia/Tokyo".to_owned()))]
    );
    assert_eq!(probe.me_reads.get(), 2, "the session must be re-read");
    let html = html(&dom);
    // The toast lands in the polite live region.
    let region = html
        .split("aria-live=\"polite\"")
        .nth(1)
        .expect("the toast region");
    assert!(region.contains("Profile saved"), "{html}");
    assert!(disabled(&html, "profile-save"), "{html}");
}

#[tokio::test]
async fn a_name_saved_with_stray_spaces_counts_as_saved() {
    let probe = Probe::new();
    let mut dom = mount(profile_app, &probe);
    type_into(&mut dom, "profile-name", "  Ana Ruiz ");
    click(&mut dom, "profile-save");
    let html = html(&dom);
    assert!(html.contains("Profile saved"), "{html}");
    assert!(disabled(&html, "profile-save"), "{html}");
    assert!(disabled(&html, "profile-cancel"), "{html}");
}

/// The opening tag of the element whose id is `id`.
fn tag<'a>(html: &'a str, id: &str) -> &'a str {
    let at = html
        .find(&format!("id=\"{id}\""))
        .expect("element rendered");
    let start = html[..at].rfind('<').unwrap();
    &html[start..at + html[at..].find('>').unwrap()]
}

#[tokio::test]
async fn a_refused_zone_is_described_on_the_zone_field() {
    let probe = Probe::new();
    probe.refuse_next(400, "Choose a time zone from the list");
    let mut dom = mount(profile_app, &probe);
    pick(&mut dom, "Asia/Tokyo");
    click(&mut dom, "profile-save");
    let html = html(&dom);
    let described = "aria-describedby=\"profile-error\"";
    assert!(tag(&html, "profile-timezone").contains(described), "{html}");
    assert!(!tag(&html, "profile-name").contains(described), "{html}");
}

#[tokio::test]
async fn the_workspace_default_is_saved_as_no_zone_of_ones_own() {
    let probe = Probe::new();
    probe.me.borrow_mut().timezone = Some("Asia/Tokyo".into());
    let mut dom = mount(profile_app, &probe);
    pick(&mut dom, "Workspace default (Europe/Madrid)");
    click(&mut dom, "profile-save");
    assert_eq!(
        *probe.profile_saves.borrow(),
        [("Mia Member".to_owned(), None)]
    );
}

#[tokio::test]
async fn a_refused_save_keeps_what_was_typed_and_says_why() {
    let probe = Probe::new();
    probe.refuse_next(400, "Enter a name of 1 to 200 characters");
    let mut dom = mount(profile_app, &probe);
    type_into(&mut dom, "profile-name", "   ");
    click(&mut dom, "profile-save");
    let html = html(&dom);
    assert!(
        html.contains("Enter a name of 1 to 200 characters"),
        "{html}"
    );
    assert!(html.contains("value=\"   \""), "{html}");
    assert_eq!(probe.me_reads.get(), 1, "nothing changed, so no re-read");
}

#[tokio::test]
async fn cancel_restores_the_saved_values() {
    let probe = Probe::new();
    let mut dom = mount(profile_app, &probe);
    type_into(&mut dom, "profile-name", "Someone Else");
    click(&mut dom, "profile-cancel");
    let html = html(&dom);
    assert!(html.contains("value=\"Mia Member\""), "{html}");
    assert!(probe.profile_saves.borrow().is_empty());
}

#[tokio::test]
async fn the_workspace_zone_is_saved_and_the_session_re_read() {
    let probe = Probe::new();
    let mut dom = mount(workspace_app, &probe);
    assert!(disabled(&html(&dom), "workspace-timezone-save"));
    pick(&mut dom, "Asia/Tokyo");
    click(&mut dom, "workspace-timezone-save");
    assert_eq!(*probe.workspace_saves.borrow(), ["Asia/Tokyo"]);
    assert_eq!(probe.me_reads.get(), 2, "the session must be re-read");
    let html = html(&dom);
    assert!(
        html.contains("<span class=\"truncate\">Asia/Tokyo</span>"),
        "{html}"
    );
    assert!(disabled(&html, "workspace-timezone-save"), "{html}");
}

#[tokio::test]
async fn a_refused_workspace_change_is_reported() {
    let probe = Probe::new();
    let refusal = "Workspace settings need permission to manage the company";
    probe.refuse_next(403, refusal);
    let mut dom = mount(workspace_app, &probe);
    pick(&mut dom, "Asia/Tokyo");
    click(&mut dom, "workspace-timezone-save");
    let html = html(&dom);
    assert!(html.contains(refusal), "{html}");
    assert_eq!(probe.me_reads.get(), 1);
}

mod server_fns {
    use super::*;

    fn refusal(probe: &Probe) -> Result<(), ServerFnError> {
        probe.refusal.borrow_mut().take().map_or(Ok(()), Err)
    }

    pub async fn get_me() -> Result<CurrentUser, ServerFnError> {
        let probe = consume_context::<Probe>();
        probe.me_reads.set(probe.me_reads.get() + 1);
        Ok(probe.me.borrow().clone())
    }

    pub async fn get_my_permissions() -> Result<OwnPermissions, ServerFnError> {
        consume_context::<Probe>()
            .permissions
            .ok_or_else(|| ServerFnError::new("Permission state is unavailable"))
    }

    pub async fn get_week_start() -> Result<chrono::Weekday, ServerFnError> {
        Ok(chrono::Weekday::Mon)
    }

    pub async fn get_org_name() -> Result<String, ServerFnError> {
        Ok("Test workspace".into())
    }

    #[derive(Clone)]
    pub struct PluginInfo {
        pub name: String,
        pub version: String,
        pub hooks: String,
    }

    pub async fn list_plugins() -> Result<Vec<PluginInfo>, ServerFnError> {
        Ok(consume_context::<Probe>().plugins)
    }

    pub async fn get_profile_options() -> Result<ProfileOptions, ServerFnError> {
        Ok(ProfileOptions {
            sign_in: consume_context::<Probe>().sign_in,
            zones: ["Asia/Tokyo", "Europe/Madrid", "UTC"]
                .map(String::from)
                .to_vec(),
            name_synced: false,
        })
    }

    pub async fn update_own_profile(
        name: String,
        timezone: Option<String>,
    ) -> Result<(), ServerFnError> {
        let probe = consume_context::<Probe>();
        probe
            .profile_saves
            .borrow_mut()
            .push((name.clone(), timezone.clone()));
        refusal(&probe)?;
        let mut me = probe.me.borrow_mut();
        // As the server stores it.
        me.name = name.trim().to_owned();
        me.timezone = timezone;
        Ok(())
    }

    pub async fn set_workspace_timezone(timezone: String) -> Result<(), ServerFnError> {
        let probe = consume_context::<Probe>();
        probe.workspace_saves.borrow_mut().push(timezone.clone());
        refusal(&probe)?;
        probe.me.borrow_mut().workspace_timezone = timezone;
        Ok(())
    }
}
