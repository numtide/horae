use dioxus::prelude::*;
use uuid::Uuid;

use crate::route::Route;

/// The server refuses with this status while the client has active projects.
const CONFLICT: u16 = 409;

/// The client a row's Archive acts on.
#[derive(Clone, PartialEq)]
pub(super) struct ArchiveTarget {
    pub(super) id: Uuid,
    pub(super) name: String,
}

/// A failed status change of one client: its message, and whether it is the
/// refusal to archive a client that still has active projects.
#[derive(Clone, PartialEq)]
pub(super) struct StatusError {
    client: Uuid,
    message: String,
    refused: bool,
}

impl StatusError {
    pub(super) fn new(client: Uuid, error: ServerFnError) -> Self {
        let (message, refused) = match error {
            ServerFnError::ServerError { message, code, .. } => (message, code == CONFLICT),
            other => (other.to_string(), false),
        };
        Self {
            client,
            message,
            refused,
        }
    }
}

/// Archiving one client carries no other record, so it applies at once and
/// its toast offers Undo. A failure shows here on the page; the refusal while
/// the client still has active projects links to them.
#[component]
pub(super) fn StatusAlert(error: StatusError) -> Element {
    let tr = crate::i18n::use_tr();
    rsx! {
        div { class: "alert alert-danger mb-4", role: "alert",
            p { class: "m-0", {tr.clients_status_failed(error.message)} }
            if error.refused {
                Link { to: Route::ProjectsForClient { client: error.client.to_string() }, class: "font-semibold",
                    {tr.clients_view_projects()}
                }
            }
        }
    }
}
