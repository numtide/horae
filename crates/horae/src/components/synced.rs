//! The marking of records the Harvest mirror owns (spec 027, FR-022): a
//! badge on each, and one reason for every action the mirror disables.

use dioxus::prelude::*;

/// "Synced from Harvest", with why the record is read only as its tooltip.
#[component]
pub fn SyncedBadge() -> Element {
    let tr = crate::i18n::use_tr();
    rsx! {
        span { class: "badge badge-neutral", title: tr.harvest_mirror_read_only(), {tr.harvest_mirror_synced()} }
    }
}

/// The reason in a line of its own, beside the New and Start timer actions
/// the mirror disables.
#[component]
pub fn MirrorNotice() -> Element {
    let tr = crate::i18n::use_tr();
    rsx! {
        p { class: "mirror-notice text-muted text-sm", role: "note", {tr.harvest_mirror_read_only()} }
    }
}

/// A New action the mirror makes unavailable. `aria-disabled` rather than
/// `disabled`, so it keeps its focus and its tooltip says why.
#[component]
pub fn UnavailableNew(label: String) -> Element {
    let tr = crate::i18n::use_tr();
    rsx! {
        button { r#type: "button", class: "btn btn-primary is-disabled", aria_disabled: "true",
            title: tr.harvest_mirror_read_only(), "data-testid": "mirror-unavailable", "{label}" }
    }
}

/// Whether the mirror refuses new records; `false` until the answer arrives,
/// since the server refuses them either way.
pub fn use_mirror_read_only() -> Memo<bool> {
    let answer = use_resource(|| async {
        crate::server_fns::mirror::harvest_mirror_read_only()
            .await
            .unwrap_or(false)
    });
    use_memo(move || answer().unwrap_or(false))
}
