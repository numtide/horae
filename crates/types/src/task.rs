use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::permission_editor::PermissionRequester;

/// Why "add to all projects" was refused to someone who edits tasks: it also
/// writes every active project, which needs `ProjectWriteAll`.
pub const PROJECT_WRITE_REQUIRED: &str = "project_write_required";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskCatalogEntry {
    pub id: Uuid,
    pub name: String,
    pub billable_default: bool,
    /// A common task: the new-project form adds it to the task list.
    pub is_default: bool,
    pub active: bool,
    /// The rate template: hundredths with no currency, which a project applies
    /// in its own currency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_rate_cents: Option<i64>,
    /// Time was tracked on it: it can be archived, never deleted.
    pub has_time: bool,
    /// From Harvest while its mirror runs: read only.
    #[serde(default)]
    pub synced_from_harvest: bool,
}

/// The whole catalog, active and archived, with what the viewer may do.
/// Rows and affordances share the same current authorization transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskCatalogPage {
    pub requester: PermissionRequester,
    pub can_edit: bool,
    pub can_read_rates: bool,
    pub can_edit_rates: bool,
    /// Adding a task to every project also writes those projects.
    pub can_add_to_projects: bool,
    pub tasks: Vec<TaskCatalogEntry>,
}

/// What "archive or delete" did to the selected tasks: the ones with time
/// were archived, the others deleted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskRemoval {
    pub archived: u32,
    pub deleted: u32,
}

/// What "add to all projects" changed: projects that gained the task, and
/// projects where its archived link was turned back on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskLinksAdded {
    pub added: u32,
    pub reactivated: u32,
}

/// Explicit intent for a task's global default, independent of project overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TaskRateEdit {
    Preserve {},
    Clear {},
    /// A rate template in hundredths, with no currency.
    Set {
        amount_cents: i64,
    },
}

/// An org-level task (global catalog entry). Tasks are enabled per project via
/// `project_tasks`; a task row here does NOT belong to a specific project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: Uuid,
    pub org_id: Uuid,
    pub name: String,
    pub billable_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_rate_cents: Option<i64>,
    pub active: bool,
}

#[cfg(test)]
mod tests {
    use super::TaskRateEdit;
    use serde_json::json;

    #[test]
    fn rate_transport_distinguishes_preserve_clear_and_zero() {
        for (value, expected) in [
            (json!({"action":"preserve"}), TaskRateEdit::Preserve {}),
            (json!({"action":"clear"}), TaskRateEdit::Clear {}),
            (
                json!({"action":"set","amount_cents":8000}),
                TaskRateEdit::Set { amount_cents: 8000 },
            ),
        ] {
            assert_eq!(
                serde_json::from_value::<TaskRateEdit>(value.clone()).unwrap(),
                expected
            );
            assert_eq!(serde_json::to_value(expected).unwrap(), value);
        }
    }

    #[test]
    fn rate_transport_rejects_ambiguous_or_imprecise_intent() {
        for value in [
            json!(null),
            json!({}),
            json!({"action":"unknown"}),
            json!({"action":"preserve","amount_cents":8000}),
            json!({"action":"set","amount_cents":8000,"currency":"EUR"}),
            json!({"action":"set"}),
            json!({"action":"set","amount_cents":1.5}),
        ] {
            assert!(
                serde_json::from_value::<TaskRateEdit>(value.clone()).is_err(),
                "{value}"
            );
        }
    }
}
