//! Toasts: the one way a screen confirms that an action succeeded.
//!
//! `AppLayout` owns the stack (`use_toast_provider` + `ToastStack`), so a toast
//! outlives the page that raised it and every screen shows it in the same
//! place. Pages raise and change toasts through `use_toast()`.

use std::time::Duration;

use dioxus::prelude::*;

use crate::components::debounce::sleep;
use crate::components::icons::NavIcon;
use crate::i18n::use_tr;

/// How long a toast stays when nobody hovers or focuses it.
const LIFETIME: Duration = Duration::from_secs(5);
/// A toast with an action ("Undo") stays longer, so there is time to reach it.
const ACTION_LIFETIME: Duration = Duration::from_secs(10);
const TICK: Duration = Duration::from_millis(100);
/// Older toasts give way when more than this many are raised at once.
const MAX_SHOWN: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastKind {
    #[default]
    Success,
    Info,
    Warning,
    /// Only for an action raised from a toast (a failed Undo); other errors
    /// stay inline on the page. It is announced as an alert and stays until
    /// closed.
    Error,
}

impl ToastKind {
    fn icon(self) -> &'static str {
        match self {
            Self::Success => "check",
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "x-circle",
        }
    }

    fn class(self) -> &'static str {
        match self {
            Self::Success => "toast-success",
            Self::Info => "toast-info",
            Self::Warning => "toast-warning",
            Self::Error => "toast-error",
        }
    }
}

/// An inline action beside the message, such as Undo.
#[derive(Clone, PartialEq)]
pub struct ToastAction {
    pub label: String,
    /// Marks the action unavailable while it runs; the toast then stays.
    pub busy: bool,
    /// Called with the toast's id, so one callback can serve every toast a
    /// page raises and change the toast it came from.
    pub on: Callback<ToastId>,
}

#[derive(Clone, PartialEq)]
pub struct ToastSpec {
    pub message: String,
    pub kind: ToastKind,
    pub action: Option<ToastAction>,
}

impl ToastSpec {
    pub fn success(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: ToastKind::Success,
            action: None,
        }
    }

    pub fn with_action(mut self, label: impl Into<String>, on: Callback<ToastId>) -> Self {
        self.action = Some(ToastAction {
            label: label.into(),
            busy: false,
            on,
        });
        self
    }

    fn busy(&self) -> bool {
        self.action.as_ref().is_some_and(|action| action.busy)
    }

    /// `None` stays until closed. A warning reports a partly failed action and
    /// usually a next step, so like an error it waits to be read.
    fn lifetime(&self) -> Option<Duration> {
        match (self.kind, &self.action) {
            (ToastKind::Error | ToastKind::Warning, _) => None,
            (_, Some(_)) => Some(ACTION_LIFETIME),
            _ => Some(LIFETIME),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ToastId(u64);

#[derive(Clone, PartialEq)]
struct Entry {
    id: ToastId,
    spec: ToastSpec,
    /// Raised by every update, so a changed toast gets its full time again.
    revision: u64,
    /// The scope that raised it; its actions die with that scope.
    owner: ScopeId,
}

#[derive(Clone, Copy, PartialEq)]
struct Stack {
    entries: Signal<Vec<Entry>>,
    next: Signal<u64>,
}

/// A page's handle on the stack. `Copy`, so it goes into closures and
/// `use_callback` captures as is.
#[derive(Clone, Copy, PartialEq)]
pub struct Toasts {
    stack: Stack,
    owner: ScopeId,
}

impl Toasts {
    pub fn show(self, spec: ToastSpec) -> ToastId {
        let Stack {
            mut entries,
            mut next,
        } = self.stack;
        let id = ToastId(*next.peek());
        next += 1;
        let mut entries = entries.write();
        entries.push(Entry {
            id,
            spec,
            revision: 0,
            owner: self.owner,
        });
        // Older toasts give way, but not one whose action is running.
        while entries.len() > MAX_SHOWN {
            let oldest = entries
                .iter()
                .position(|entry| !entry.spec.busy())
                .unwrap_or(0);
            entries.remove(oldest);
        }
        id
    }

    pub fn success(self, message: impl Into<String>) -> ToastId {
        self.show(ToastSpec::success(message))
    }

    /// Changes a toast in place, or raises it again when it has already gone
    /// (closed, timed out), so an outcome is never lost. Returns its id.
    pub fn update(self, id: ToastId, spec: ToastSpec) -> ToastId {
        let mut entries = self.stack.entries;
        let shown = entries.peek().iter().position(|entry| entry.id == id);
        match shown {
            Some(index) => {
                let entry = &mut entries.write()[index];
                entry.spec = spec;
                entry.revision += 1;
                id
            }
            None => self.show(spec),
        }
    }

    pub fn dismiss(self, id: ToastId) {
        let mut entries = self.stack.entries;
        if entries.peek().iter().any(|entry| entry.id == id) {
            entries.write().retain(|entry| entry.id != id);
        }
    }

    /// Changes part of a toast that is still shown, keeping the rest (its
    /// action, say); a toast that has gone stays gone.
    pub fn edit(self, id: ToastId, change: impl FnOnce(&mut ToastSpec)) {
        let mut entries = self.stack.entries;
        if let Some(entry) = entries.write().iter_mut().find(|entry| entry.id == id) {
            change(&mut entry.spec);
            entry.revision += 1;
        }
    }

    /// Starts a toast's action: marks it running, so it can't be pressed twice
    /// and the toast stays, and returns the toast as it was for `fail`.
    pub fn begin(self, id: ToastId) -> Option<ToastSpec> {
        let before = self
            .stack
            .entries
            .peek()
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.spec.clone());
        self.edit(id, |spec| {
            if let Some(action) = &mut spec.action {
                action.busy = true;
            }
        });
        before
    }

    /// The one way a failed toast action (a failed Undo) is reported: its toast
    /// turns into an error that keeps the action to retry, and comes back if it
    /// was closed meanwhile. `before` is what `begin` returned. Returns its id.
    pub fn fail(
        self,
        id: ToastId,
        before: Option<ToastSpec>,
        message: impl Into<String>,
    ) -> ToastId {
        let action = before
            .and_then(|spec| spec.action)
            .map(|action| ToastAction {
                busy: false,
                ..action
            });
        self.update(
            id,
            ToastSpec {
                message: message.into(),
                kind: ToastKind::Error,
                action,
            },
        )
    }

    /// Takes the actions off every toast this component raised, for when the
    /// screen loses the authority they need.
    pub fn drop_actions(self) {
        let mut entries = self.stack.entries;
        let owner = self.owner;
        let mine = |entry: &Entry| entry.owner == owner && entry.spec.action.is_some();
        if entries.peek().iter().any(mine) {
            for entry in entries.write().iter_mut().filter(|entry| mine(entry)) {
                entry.spec.action = None;
                entry.revision += 1;
            }
        }
    }
}

/// Sends focus to the element `id` (the row or control an action changed)
/// once it is on the page, after a toast's action removed the focused button;
/// to `fallback` when it does not appear (the row left the current filter).
/// Leaves focus alone when the user has already moved it elsewhere.
pub fn return_focus(id: &str, fallback: &str) {
    let id = serde_json::json!(id);
    let fallback = serde_json::json!(fallback);
    document::eval(&format!(
        "(() => {{
            let tries = 40;
            const go = () => {{
                const active = document.activeElement;
                if (active && active !== document.body) return;
                const target = document.getElementById({id});
                if (target) target.focus();
                else if (--tries > 0) setTimeout(go, 50);
                else document.getElementById({fallback})?.focus();
            }};
            requestAnimationFrame(go);
        }})()"
    ));
}

/// Owns the stack; `AppLayout` calls it once, and `ToastStack` renders it.
pub fn use_toast_provider() {
    use_context_provider(|| Stack {
        entries: Signal::new(Vec::new()),
        next: Signal::new(0),
    });
}

/// Raises toasts on the shared stack. A toast with an action (or an error
/// about one) calls back into this component, so it leaves with the
/// component; plain messages stay and finish their time on the next screen.
///
/// Outside `AppLayout` (component tests, the sign-in screens) there is no
/// stack, and toasts go to one of this component's own that nothing shows.
pub fn use_toast() -> Toasts {
    let owner = dioxus::core::current_scope_id();
    let toasts = use_hook(|| Toasts {
        stack: try_consume_context::<Stack>().unwrap_or_else(|| Stack {
            entries: Signal::new(Vec::new()),
            next: Signal::new(0),
        }),
        owner,
    });
    use_drop(move || {
        let tied = |entry: &Entry| {
            entry.owner == owner
                && (entry.spec.action.is_some() || entry.spec.kind == ToastKind::Error)
        };
        let mut entries = toasts.stack.entries;
        // The stack may be dropping with this page (the layout unmounting).
        let Ok(current) = entries.try_peek() else {
            return;
        };
        if current.iter().any(tied) {
            drop(current);
            entries.write().retain(|entry| !tied(entry));
        }
    });
    toasts
}

/// The fixed stack at the bottom centre of the viewport, newest at the bottom.
#[component]
pub fn ToastStack() -> Element {
    let stack = use_context::<Stack>();
    let tr = use_tr();
    // The region is on the page from the first paint, so screen readers
    // announce each toast inserted into it (or changed in place) politely,
    // without reading the whole stack again. `aria-live` rather than
    // `role=status` keeps it the named "Notifications" region.
    rsx! {
        section { class: "toast-container", aria_label: tr.toast_region_label(),
            aria_live: "polite", aria_atomic: "false",
            for entry in stack.entries.read().iter() {
                ToastEntry { key: "{entry.id.0}", stack, id: entry.id, spec: entry.spec.clone() }
            }
        }
    }
}

#[component]
fn ToastEntry(stack: Stack, id: ToastId, spec: ToastSpec) -> Element {
    let mut hovered = use_signal(|| false);
    let mut focused = use_signal(|| false);
    // When an update takes the action away, its focused button goes with it.
    // Firefox fires no focusout for a removed element, so the toast would
    // wait forever; the page returns focus with `return_focus`.
    let has_action = spec.action.is_some();
    use_effect(use_reactive!(|has_action| {
        if !has_action {
            focused.set(false);
        }
    }));
    let dismiss = use_callback(move |()| {
        let mut entries = stack.entries;
        entries.write().retain(|entry| entry.id != id);
    });
    let close = use_callback(move |_: MouseEvent| dismiss.call(()));
    // The action as the stack holds it now, so an update is never missed.
    let act = use_callback(move |_: MouseEvent| {
        let on = stack
            .entries
            .peek()
            .iter()
            .find(|entry| entry.id == id)
            .and_then(|entry| entry.spec.action.as_ref().map(|action| action.on));
        if let Some(on) = on {
            on.call(id);
        }
    });
    // Counts down only while nobody is reading or using the toast. Each tick
    // reads the entry again, so an update (a busy Undo, a new message) is seen.
    use_future(move || async move {
        let mut seen = None;
        let mut left = Duration::ZERO;
        loop {
            sleep(TICK).await;
            let Some((revision, lifetime, busy)) = stack
                .entries
                .peek()
                .iter()
                .find(|entry| entry.id == id)
                .map(|entry| (entry.revision, entry.spec.lifetime(), entry.spec.busy()))
            else {
                return;
            };
            if seen != Some(revision) {
                seen = Some(revision);
                left = lifetime.unwrap_or(Duration::MAX);
            }
            if busy || *hovered.peek() || *focused.peek() {
                continue;
            }
            left = left.saturating_sub(TICK);
            if left.is_zero() {
                dismiss.call(());
                return;
            }
        }
    });
    let ToastSpec {
        message,
        kind,
        action,
    } = spec;
    let (action_label, action_busy) =
        action.map_or((String::new(), false), |action| (action.label, action.busy));
    rsx! {
        div {
            onmouseenter: move |_| hovered.set(true),
            onmouseleave: move |_| hovered.set(false),
            onfocusin: move |_| focused.set(true),
            onfocusout: move |_| focused.set(false),
            Toast { message, kind, action_label, action_busy, onaction: act, ondismiss: close }
        }
    }
}

/// One toast as `Toast.dc.html` draws it: a kind icon, the message (wrapping,
/// never truncated), an optional action and the close button. Pages raise
/// toasts with `use_toast()`; this is the drawing, also shown in the gallery.
#[component]
pub fn Toast(
    message: String,
    #[props(default)] kind: ToastKind,
    /// Label of an optional action beside the message, e.g. Undo; empty shows none.
    #[props(default)]
    action_label: String,
    /// Marks the action unavailable without disabling it, so it keeps focus
    /// while pending and after a retryable failure.
    #[props(default)]
    action_busy: bool,
    #[props(default)] onaction: EventHandler<MouseEvent>,
    #[props(default)] ondismiss: EventHandler<MouseEvent>,
) -> Element {
    let tr = use_tr();
    // Confirmations are announced by the stack's status region; an error
    // interrupts as an alert of its own.
    let role = (kind == ToastKind::Error).then_some("alert");
    rsx! {
        div { class: "toast {kind.class()}", role,
            span { class: "toast-icon", aria_hidden: "true", NavIcon { name: kind.icon() } }
            span { class: "toast-msg", "{message}" }
            if !action_label.is_empty() {
                button {
                    r#type: "button",
                    class: if action_busy { "toast-action is-disabled" } else { "toast-action" },
                    "aria-disabled": action_busy,
                    onclick: move |e| if !action_busy { onaction.call(e) },
                    "{action_label}"
                }
            }
            button {
                r#type: "button",
                class: "toast-close",
                aria_label: tr.toast_close(),
                onclick: move |e| ondismiss.call(e),
                NavIcon { name: "x" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(kind: ToastKind) -> ToastSpec {
        ToastSpec {
            kind,
            ..ToastSpec::success("Task created")
        }
    }

    #[test]
    fn confirmations_leave_and_problems_wait_to_be_closed() {
        assert_eq!(of(ToastKind::Success).lifetime(), Some(LIFETIME));
        assert_eq!(of(ToastKind::Info).lifetime(), Some(LIFETIME));
        assert_eq!(of(ToastKind::Warning).lifetime(), None);
        assert_eq!(of(ToastKind::Error).lifetime(), None);
    }
}
