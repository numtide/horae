use dioxus::prelude::*;

use super::modal::{Modal, ModalAction, ModalBody, ModalHeader};

/// The dialog a list's "Export" opens (`DESIGN.md`, *Overlays*): which records
/// (`scopes`, as `(value, label)`, the first chosen at first) and the format,
/// CSV or Excel. Its primary action is a link to the file, which `href` builds
/// from the chosen scope and format (`"csv"` or `"xlsx"`).
#[component]
pub fn ExportDialog(
    id: &'static str,
    /// The heading's id, which names the dialog.
    title_id: &'static str,
    #[props(into)] title: String,
    open: bool,
    /// Names the choice of records ("Which tasks?").
    #[props(into)]
    scope_label: String,
    scopes: Vec<(String, String)>,
    href: Callback<(String, String), String>,
    on_dismiss: Callback<()>,
) -> Element {
    let tr = crate::i18n::use_tr();
    let first = scopes
        .first()
        .map(|(value, _)| value.clone())
        .unwrap_or_default();
    let scope = use_signal(move || first);
    let format = use_signal(|| "csv".to_string());
    let url = href.call((scope(), format()));
    let formats = vec![
        ("csv".to_string(), tr.export_csv()),
        ("xlsx".to_string(), tr.export_excel()),
    ];
    rsx! {
        Modal { id, labelledby: title_id, open,
            primary: ModalAction::link(tr.export_download(), url, on_dismiss).id(format!("{id}-download")),
            on_dismiss,
            ModalHeader { id: title_id, title }
            ModalBody {
                Choice { id: "{id}-scope", label: scope_label, options: scopes, chosen: scope }
                Choice { id: "{id}-format", label: tr.export_format(), options: formats, chosen: format }
            }
        }
    }
}

/// One labelled row of mutually exclusive buttons.
#[component]
fn Choice(
    id: String,
    label: String,
    options: Vec<(String, String)>,
    chosen: Signal<String>,
) -> Element {
    rsx! {
        div { id: "{id}", class: "modal-label", "{label}" }
        div { class: "seg-row", role: "group", aria_labelledby: "{id}",
            for (value, text) in options {
                ChoiceButton { key: "{value}", id: format!("{id}-{value}"), value, text, chosen }
            }
        }
    }
}

#[component]
fn ChoiceButton(id: String, value: String, text: String, chosen: Signal<String>) -> Element {
    let mut chosen = chosen;
    let selected = chosen() == value;
    let pick = use_callback(move |_: MouseEvent| chosen.set(value.clone()));
    rsx! {
        button { id, r#type: "button", class: if selected { "seg-btn selected" } else { "seg-btn" },
            aria_pressed: selected, onclick: pick, "{text}"
        }
    }
}
