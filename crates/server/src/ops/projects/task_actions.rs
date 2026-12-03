//! What the task catalog does to tasks beyond editing them: deleting a task
//! that has no time ([`delete`]), adding a task to every active project
//! ([`add_to_all_projects`]) and, for a selection, archiving the tasks with
//! time and deleting the others as confirmed ([`archive_or_delete`]).
//!
//! Each needs `TaskWriteAll`, as the other task writes do (adding to all
//! projects also needs `ProjectWriteAll`, since it writes them), is bound to the
//! requester the catalog was loaded for, and leaves an `audit_log` row per
//! task. Run them in `ops::begin_gated` with the `AccessChange` gate: they
//! change which tasks people can track, as [`super::task_writes::set_active`]
//! does.

use horae_core::permissions::catalog::Permission;
use uuid::Uuid;

use super::task_writes;
use crate::models::permission_editor::PermissionRequester;
use crate::models::task::{PROJECT_WRITE_REQUIRED, TaskLinksAdded, TaskRemoval};
use crate::ops::upstream::{self, Entity};
use crate::ops::{Actor, Done, OpError, Tx};

const PROJECTS_REQUIRED: &str =
    "Adding a task to every project needs permission to edit all projects.";
const HAS_TIME: &str = "This task has tracked time. Archive it instead.";
const ARCHIVED: &str = "Restore this task before adding it to projects.";
const TIME_ADDED: &str =
    "A task to be deleted has tracked time now. Nothing was changed: check the list and try again.";
/// The most tasks one "archive or delete" takes.
const SELECTION_LIMIT: usize = 500;

/// Deletes a task without time, with its links to projects. A task with time
/// is refused: archiving keeps that time attributed.
pub async fn delete(
    tx: &mut Tx,
    actor: &Actor,
    expected: PermissionRequester,
    task_id: Uuid,
) -> Result<Done<()>, OpError> {
    task_writes::authorize_write(actor, expected)?;
    upstream::gate(tx, actor, Entity::Task, Some(task_id))
        .await?
        .require()?;
    lock_projects(tx, actor.org_id(), task_id).await?;
    let task = task_writes::lock(tx, actor.org_id(), task_id).await?;
    if has_time(tx, actor.org_id(), task_id).await? {
        return Err(OpError::conflict(HAS_TIME));
    }
    remove(tx, actor.org_id(), task_id).await?;
    audit(tx, actor, "task_deleted", task_id, &task.name, None).await?;
    Ok(Done::new(()))
}

/// Adds an active task to every active project that does not have it, and
/// turns an archived link back on. A new link follows the rule of adding a
/// task in the project editor: billable when the task is billable by default
/// and the project bills, and the task's rate template as the project's rate
/// when the project bills by task rate. Links that exist keep their settings.
/// Returns how many links were added and how many turned back on, so a
/// repeat returns zeros.
pub async fn add_to_all_projects(
    tx: &mut Tx,
    actor: &Actor,
    expected: PermissionRequester,
    task_id: Uuid,
) -> Result<Done<TaskLinksAdded>, OpError> {
    task_writes::authorize_write(actor, expected)?;
    if !actor.has(Permission::ProjectWriteAll) {
        return Err(OpError::forbidden(PROJECTS_REQUIRED).with_reason(PROJECT_WRITE_REQUIRED));
    }
    upstream::gate(tx, actor, Entity::Task, Some(task_id))
        .await?
        .require()?;
    let org_id = actor.org_id();
    // Link writes invalidate each project's editor through its row: take the
    // projects before the task, in id order, as archiving does.
    let projects = sqlx::query_scalar!(
        "SELECT id FROM projects WHERE org_id=$1 AND active ORDER BY id FOR NO KEY UPDATE",
        org_id,
    )
    .fetch_all(&mut **tx)
    .await?;
    // A new link changes the project, so one from Harvest refuses them all.
    for project in projects {
        upstream::gate(tx, actor, Entity::Project, Some(project))
            .await?
            .require()?;
    }
    let task = task_writes::lock(tx, org_id, task_id).await?;
    if !task.active {
        return Err(OpError::conflict(ARCHIVED));
    }
    // `RateTemplate::apply` is the identity: a template is stored in the
    // project's currency as it is.
    let changed = sqlx::query!(
        r#"INSERT INTO project_tasks (project_id, task_id, billable, rate_cents)
           SELECT p.id, t.id, t.billable_default AND p.project_type <> 'non_billable',
                  CASE WHEN s.rate_mode = 'task' AND p.project_type = 'time_and_materials'
                       THEN t.default_rate_cents END
           FROM projects p
           JOIN tasks t ON t.id = $2 AND t.org_id = p.org_id
           LEFT JOIN project_settings s ON s.project_id = p.id AND s.org_id = p.org_id
           WHERE p.org_id = $1 AND p.active
           ON CONFLICT (project_id, task_id) DO UPDATE SET active = true
             WHERE NOT project_tasks.active
           RETURNING project_id, (xmax = 0) AS "inserted!",
                     EXISTS(SELECT 1 FROM project_settings s
                            WHERE s.project_id = project_tasks.project_id) AS "configured!""#,
        org_id,
        task_id,
    )
    .fetch_all(&mut **tx)
    .await?;
    // A project with settings keeps a settings row per task, as its editor
    // writes one.
    for link in changed
        .iter()
        .filter(|link| link.inserted && link.configured)
    {
        sqlx::query!(
            "INSERT INTO project_task_settings (id, org_id, project_id, task_id)
             VALUES ($1, $2, $3, $4) ON CONFLICT (project_id, task_id) DO NOTHING",
            Uuid::now_v7(),
            org_id,
            link.project_id,
            task_id,
        )
        .execute(&mut **tx)
        .await?;
    }
    let count = |inserted: bool| {
        let links = changed.iter().filter(|link| link.inserted == inserted);
        u32::try_from(links.count()).unwrap_or(u32::MAX)
    };
    let links = TaskLinksAdded {
        added: count(true),
        reactivated: count(false),
    };
    let total = links.added.saturating_add(links.reactivated);
    if total > 0 {
        audit(
            tx,
            actor,
            "task_added_to_projects",
            task_id,
            &task.name,
            Some(total),
        )
        .await?;
    }
    Ok(Done::new(links))
}

/// Archives the tasks with time and deletes the others, as the person
/// confirmed it: `archive` and `delete` are the split the confirmation showed.
/// The server checks each task's time again under its lock and never deletes
/// one that has time. A task confirmed for archiving is archived whatever its
/// time, which is always safe; a task confirmed for deletion that has time
/// now refuses the whole selection, so the list can be loaded again.
///
/// All or nothing: a refusal (a running timer, a task gone, time added)
/// leaves every task as it was. Events: `task_deactivated` for each task
/// archived here.
pub async fn archive_or_delete(
    tx: &mut Tx,
    actor: &Actor,
    expected: PermissionRequester,
    archive: &[Uuid],
    delete: &[Uuid],
) -> Result<Done<TaskRemoval>, OpError> {
    task_writes::authorize_write(actor, expected)?;
    let mut selection: Vec<(Uuid, bool)> = archive
        .iter()
        .map(|&id| (id, false))
        .chain(delete.iter().map(|&id| (id, true)))
        .collect();
    selection.sort_unstable();
    selection.dedup();
    if selection.is_empty() || selection.len() > SELECTION_LIMIT {
        return Err(OpError::invalid(
            "task_ids",
            format!("Select between 1 and {SELECTION_LIMIT} tasks"),
        ));
    }
    if selection.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(OpError::invalid(
            "task_ids",
            "A task is either archived or deleted, not both",
        ));
    }
    let org_id = actor.org_id();
    let mut removal = TaskRemoval::default();
    let mut events = Vec::new();
    for (task_id, confirmed_delete) in selection {
        // Archiving is guarded by `set_active`.
        if confirmed_delete {
            upstream::gate(tx, actor, Entity::Task, Some(task_id))
                .await?
                .require()?;
        }
        lock_projects(tx, org_id, task_id).await?;
        let task = task_writes::lock(tx, org_id, task_id).await?;
        let tracked = has_time(tx, org_id, task_id).await?;
        if confirmed_delete && tracked {
            return Err(OpError::conflict(TIME_ADDED));
        }
        if !confirmed_delete {
            let archived = task_writes::set_active(tx, actor, expected, task_id, false).await?;
            events.extend(archived.events);
            if task.active {
                audit(tx, actor, "task_archived", task_id, &task.name, None).await?;
            }
            removal.archived += 1;
        } else {
            remove(tx, org_id, task_id).await?;
            audit(tx, actor, "task_deleted", task_id, &task.name, None).await?;
            removal.deleted += 1;
        }
    }
    let mut outcome = Done::new(removal);
    outcome.events = events;
    Ok(outcome)
}

/// Locks the projects that link the task, in id order, before the task.
async fn lock_projects(tx: &mut Tx, org_id: Uuid, task_id: Uuid) -> Result<(), OpError> {
    sqlx::query_scalar!(
        "SELECT p.id FROM projects p JOIN project_tasks pt ON pt.project_id=p.id
         WHERE p.org_id=$1 AND pt.task_id=$2 ORDER BY p.id FOR NO KEY UPDATE OF p",
        org_id,
        task_id,
    )
    .fetch_all(&mut **tx)
    .await?;
    Ok(())
}

async fn has_time(tx: &mut Tx, org_id: Uuid, task_id: Uuid) -> Result<bool, OpError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM time_entries WHERE org_id=$1 AND task_id=$2) AS "has!""#,
        org_id,
        task_id,
    )
    .fetch_one(&mut **tx)
    .await?)
}

/// Deletes a locked task without time and everything that only describes it:
/// its project links and their settings, budget alerts sent for it, and the
/// Harvest import's record of it, so a later import creates it again.
async fn remove(tx: &mut Tx, org_id: Uuid, task_id: Uuid) -> Result<(), OpError> {
    sqlx::query!(
        "DELETE FROM project_task_members WHERE org_id=$1 AND task_id=$2",
        org_id,
        task_id
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query!(
        "DELETE FROM project_task_settings WHERE org_id=$1 AND task_id=$2",
        org_id,
        task_id
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query!(
        "DELETE FROM project_budget_notifications WHERE org_id=$1 AND task_id=$2",
        org_id,
        task_id
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query!(
        "DELETE FROM project_tasks pt USING projects p
         WHERE pt.project_id=p.id AND p.org_id=$1 AND pt.task_id=$2",
        org_id,
        task_id
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query!(
        "DELETE FROM harvest_import_map
         WHERE org_id=$1 AND harvest_entity_type='task'::harvest_entity_type AND horae_id=$2",
        org_id,
        task_id
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query!(
        "DELETE FROM tasks WHERE id=$1 AND org_id=$2",
        task_id,
        org_id
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// One `audit_log` row for a task: who, what, and the task's name, which a
/// deleted task no longer has anywhere else.
async fn audit(
    tx: &mut Tx,
    actor: &Actor,
    action: &str,
    task_id: Uuid,
    name: &str,
    projects: Option<u32>,
) -> Result<(), OpError> {
    let mut data = serde_json::json!({ "name": name });
    if let Some(projects) = projects {
        data["projects"] = projects.into();
    }
    sqlx::query!(
        "INSERT INTO audit_log (id, org_id, actor_user_id, action, entity_type, entity_id, data)
         VALUES ($1, $2, $3, $4, 'task', $5, $6)",
        Uuid::now_v7(),
        actor.org_id(),
        actor.id(),
        action,
        task_id,
        data,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
