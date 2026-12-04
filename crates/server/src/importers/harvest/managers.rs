//! Harvest project managers (decided by the user on 2026-12-03; spec 027
//! research R-3, spec 015). On a project and a person the import or the
//! mirror created, an active user assignment flagged `is_project_manager`
//! makes the person a manager of the project in Horae
//! (`project_management_assignments`) and gives them managed project read
//! and write and managed time read and approve, what Harvest's project
//! manager role lets them do on their projects, if they lack them. Nothing
//! else about their permissions changes.
//!
//! The flag follows Harvest only when Harvest changes it, so a designation an
//! administrator removes stays removed until Harvest changes the assignment.
//! When the flag goes, the designation it made goes; a designation an
//! administrator made stays. Once the person manages no project, the grants
//! Harvest added go too, unless an administrator has saved the person's
//! permissions since: then the grants are the administrator's.
//!
//! Only an active person manages: a flag on an inactive one waits, and a
//! person who stops being active loses what Harvest gave until they are
//! active again. Reactivation gives back only what Harvest took at
//! deactivation: a grant an administrator removed stays removed until
//! Harvest sets a manager flag again. A run that reads every user assignment ends the management
//! of each assignment it no longer sees, which Harvest deleted
//! ([`end_unseen`]).
//!
//! A run records the flags in its own transaction ([`record`]) and applies
//! them after it commits ([`apply`]), under the organization's access gate:
//! designations and grants change who may see what, and the import's
//! transaction holds the gate shared for its whole length.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use horae_core::permissions::catalog::Permission;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use crate::ops::permissions::{PermissionStorageError, PersonPermissions, load_person_permissions};

/// What a Harvest project manager is given: their projects, and their
/// projects' time to see and approve. Each grant comes before its
/// prerequisite, so removing them in order never leaves a grant without one.
/// The catalog has no project-only time grant, so the time grants also cover
/// people an administrator made the person manager of (accepted, D-023).
const GRANTS: [Permission; 4] = [
    Permission::ProjectWriteManaged,
    Permission::ProjectReadManaged,
    Permission::TimeApproveManaged,
    Permission::TimeReadManaged,
];

/// Whether Harvest's flags reach this project and person: both created by
/// the import or the mirror. Otherwise the flag stays a recorded difference.
pub async fn follows(
    conn: &mut PgConnection,
    org_id: Uuid,
    project_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS(
             SELECT 1 FROM harvest_import_map m JOIN projects p ON p.id = m.horae_id
              WHERE m.org_id = $1 AND m.harvest_entity_type = 'project' AND m.horae_id = $2
                AND m.created_at = p.created_at)
           AND EXISTS(
             SELECT 1 FROM harvest_import_map m JOIN users u ON u.id = m.horae_id
              WHERE m.org_id = $1 AND m.harvest_entity_type = 'person' AND m.horae_id = $3
                AND m.created_at = u.created_at) AS "follows!""#,
        org_id,
        project_id,
        user_id,
    )
    .fetch_one(conn)
    .await
}

/// Records the assignment's flag when it differs from the last one read,
/// for [`apply`] to apply. A flag that was never set records nothing.
pub async fn record(
    conn: &mut PgConnection,
    org_id: Uuid,
    harvest_assignment_id: i64,
    (project_id, user_id): (Uuid, Uuid),
    manager: bool,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO harvest_project_managers
           (org_id, harvest_assignment_id, project_id, user_id, manager)
         SELECT $1, $2, $3, $4, $5
          WHERE $5 OR EXISTS (SELECT 1 FROM harvest_project_managers
                               WHERE org_id = $1 AND harvest_assignment_id = $2)
         ON CONFLICT (org_id, harvest_assignment_id) DO UPDATE
           SET manager = EXCLUDED.manager, applied = false, resumed = false
         WHERE harvest_project_managers.manager <> EXCLUDED.manager",
        org_id,
        harvest_assignment_id,
        project_id,
        user_id,
        manager,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Ends, in a run that read every user assignment, the management of each
/// flag it did not see: Harvest deleted the assignment, so the person no
/// longer manages the project there. [`apply`] then removes the designation
/// and the grants as for a flag Harvest turned off. A connection that sees
/// only some assignments (`limited_access`) must not call this.
pub async fn end_unseen(conn: &mut PgConnection, org_id: Uuid, seen: &[i64]) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE harvest_project_managers SET manager = false, applied = false, resumed = false
          WHERE org_id = $1 AND manager AND NOT (harvest_assignment_id = ANY($2))",
        org_id,
        seen,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// A person whose grants a run could not change, and why: their stored
/// permissions do not read. The run reports it and goes on; the change is
/// tried again on the next run.
#[derive(Debug)]
pub struct Unapplied {
    pub user_id: Uuid,
    pub reason: String,
}

/// Applies the recorded changes in a transaction of its own under the
/// access gate, then gives or takes the grants: given to every active person
/// a Harvest flag designates, taken from every person Harvest gave them who
/// manages no project any more or is no longer active. Each change is
/// audited. A person who is not active is never designated: their flags wait
/// until they are, and a person who stops being active loses the
/// designations Harvest made, which come back if they are activated again.
pub async fn apply(conn: &mut PgConnection, org_id: Uuid) -> anyhow::Result<Vec<Unapplied>> {
    let mut tx = conn.begin().await?;
    crate::db::lock_organization(&mut tx, org_id, crate::db::OrganizationLock::AccessChange)
        .await?;
    let mut changed = false;
    let suspended = sqlx::query!(
        "SELECT h.harvest_assignment_id, h.project_id, h.user_id, h.designation_id
           FROM harvest_project_managers h JOIN users u ON u.id = h.user_id
          WHERE h.org_id = $1 AND h.manager AND h.applied AND NOT u.active
            AND h.designation_id IS NOT NULL
          ORDER BY h.harvest_assignment_id FOR UPDATE OF h",
        org_id,
    )
    .fetch_all(&mut *tx)
    .await?;
    for flag in suspended {
        let removed = remove(
            &mut tx,
            org_id,
            flag.designation_id,
            flag.user_id,
            flag.project_id,
        )
        .await?;
        changed |= removed;
        // Only a designation this removed comes back on reactivation: one an
        // administrator already removed stays removed, its flag applied.
        sqlx::query!(
            "UPDATE harvest_project_managers
                SET applied = NOT $3, designation_id = NULL, resumed = $3
              WHERE org_id = $1 AND harvest_assignment_id = $2",
            org_id,
            flag.harvest_assignment_id,
            removed,
        )
        .execute(&mut *tx)
        .await?;
    }
    // The permissions of each person a pending flag designates, read before the
    // designation is made, so a person whose permissions do not read gets no
    // designation without its grants; their flags wait for the next run.
    let mut designated: BTreeMap<Uuid, Option<PersonPermissions>> = BTreeMap::new();
    // The people a flag Harvest changed designates; the others only resume.
    let mut fresh = BTreeSet::new();
    let mut unapplied = Vec::new();
    let pending = sqlx::query!(
        "SELECT h.harvest_assignment_id, h.project_id, h.user_id, h.manager, h.designation_id,
                h.resumed, u.active
           FROM harvest_project_managers h JOIN users u ON u.id = h.user_id
          WHERE h.org_id = $1 AND NOT h.applied
          ORDER BY h.harvest_assignment_id FOR UPDATE OF h",
        org_id,
    )
    .fetch_all(&mut *tx)
    .await?;
    for flag in pending {
        if flag.manager && !flag.active {
            continue;
        }
        let designation = if flag.manager {
            if let Entry::Vacant(entry) = designated.entry(flag.user_id) {
                entry.insert(load(&mut tx, org_id, flag.user_id, &mut unapplied).await?);
            }
            if designated[&flag.user_id].is_none() {
                continue;
            }
            if !flag.resumed {
                fresh.insert(flag.user_id);
            }
            let id = Uuid::now_v7();
            // A designation already there, Harvest's or an administrator's, stays as it is.
            let added = sqlx::query_scalar!(
                "INSERT INTO project_management_assignments (id, org_id, project_id, manager_id)
                 VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING RETURNING id",
                id,
                org_id,
                flag.project_id,
                flag.user_id,
            )
            .fetch_optional(&mut *tx)
            .await?;
            if added.is_some() {
                changed = true;
                audit(
                    &mut tx,
                    org_id,
                    "harvest.project_manager_added",
                    flag.user_id,
                    flag.project_id,
                )
                .await?;
            }
            added.or(flag.designation_id)
        } else {
            changed |= remove(
                &mut tx,
                org_id,
                flag.designation_id,
                flag.user_id,
                flag.project_id,
            )
            .await?;
            None
        };
        sqlx::query!(
            "UPDATE harvest_project_managers SET applied = true, designation_id = $3
              WHERE org_id = $1 AND harvest_assignment_id = $2",
            org_id,
            flag.harvest_assignment_id,
            designation,
        )
        .execute(&mut *tx)
        .await?;
    }
    // An active person whose Harvest flags rest on a designation an
    // administrator made had no flag to resume; their suspended grants
    // come back all the same.
    let resuming = sqlx::query_scalar!(
        "SELECT g.user_id FROM harvest_permission_grants g JOIN users u ON u.id = g.user_id
          WHERE g.org_id = $1 AND g.suspended AND u.active
            AND EXISTS (SELECT 1 FROM harvest_project_managers h
                          JOIN project_management_assignments d
                            ON d.org_id = h.org_id AND d.project_id = h.project_id
                           AND d.manager_id = h.user_id
                         WHERE h.org_id = g.org_id AND h.user_id = g.user_id
                           AND h.manager AND h.applied)
          ORDER BY g.user_id",
        org_id,
    )
    .fetch_all(&mut *tx)
    .await?;
    for user_id in resuming {
        if let Entry::Vacant(entry) = designated.entry(user_id) {
            entry.insert(load(&mut tx, org_id, user_id, &mut unapplied).await?);
        }
    }
    changed |= grant(&mut tx, org_id, designated, &fresh).await?;
    changed |= revoke(&mut tx, org_id, &mut unapplied).await?;
    if changed {
        sqlx::query!(
            "UPDATE organizations SET access_revision = access_revision + 1 WHERE id = $1",
            org_id
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    for problem in &unapplied {
        tracing::warn!(user_id = %problem.user_id, reason = %problem.reason,
            "Harvest project manager grants not changed");
    }
    Ok(unapplied)
}

/// Removes the designation a Harvest flag made, if it is still there.
async fn remove(
    conn: &mut PgConnection,
    org_id: Uuid,
    designation_id: Option<Uuid>,
    user_id: Uuid,
    project_id: Uuid,
) -> sqlx::Result<bool> {
    let removed = sqlx::query!(
        "DELETE FROM project_management_assignments WHERE org_id = $1 AND id = $2",
        org_id,
        designation_id,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if removed > 0 {
        audit(
            conn,
            org_id,
            "harvest.project_manager_removed",
            user_id,
            project_id,
        )
        .await?;
    }
    Ok(removed > 0)
}

/// Gives the [`GRANTS`] to each person a flag Harvest just set designates
/// (`fresh`), if they lack them, and records what it added. Only a change in
/// Harvest gives them, so a grant an administrator later takes away stays
/// away. A person whose management only resumed, because they are active
/// again, gets back just what Harvest took when they stopped being active,
/// and nothing once an administrator has saved their permissions since. A
/// person whose permissions did not read (`None`) was not designated.
async fn grant(
    conn: &mut PgConnection,
    org_id: Uuid,
    people: BTreeMap<Uuid, Option<PersonPermissions>>,
    fresh: &BTreeSet<Uuid>,
) -> anyhow::Result<bool> {
    let mut changed = false;
    for (user_id, permissions) in people {
        let Some(mut permissions) = permissions else {
            continue;
        };
        let taken = if fresh.contains(&user_id) {
            None
        } else {
            Some(
                sqlx::query_scalar!(
                    "SELECT grants FROM harvest_permission_grants
                      WHERE org_id = $1 AND user_id = $2 AND suspended",
                    org_id,
                    user_id,
                )
                .fetch_optional(&mut *conn)
                .await?
                .unwrap_or_default(),
            )
        };
        sqlx::query!(
            "UPDATE harvest_permission_grants SET suspended = false
              WHERE org_id = $1 AND user_id = $2",
            org_id,
            user_id,
        )
        .execute(&mut *conn)
        .await?;
        let added: Vec<Permission> = GRANTS
            .into_iter()
            .filter(|&grant| {
                taken
                    .as_ref()
                    .is_none_or(|taken| taken.contains(&id(grant)))
            })
            .filter(|&grant| !permissions.grants.contains(grant))
            .collect();
        if added.is_empty() {
            continue;
        }
        for &grant in &added {
            permissions.grants.add(grant);
        }
        save(conn, org_id, user_id, &permissions).await?;
        let added = ids(&added);
        sqlx::query!(
            "INSERT INTO harvest_permission_grants (org_id, user_id, grants) VALUES ($1, $2, $3)
             ON CONFLICT (org_id, user_id) DO UPDATE
               SET grants = ARRAY(SELECT DISTINCT unnest(harvest_permission_grants.grants || EXCLUDED.grants))",
            org_id,
            user_id,
            &added,
        )
        .execute(&mut *conn)
        .await?;
        audit_grants(conn, org_id, "harvest.permissions_granted", user_id, &added).await?;
        changed = true;
    }
    Ok(changed)
}

/// Takes back the grants Harvest added from each person who manages no
/// project any more, or is no longer active. A grant another of the
/// person's grants requires stays. For a person no longer active the record
/// stays, suspended, so [`grant`] can give back what was taken if they are
/// active again. A person whose permissions do not read keeps the record as
/// it was, so the next run tries again.
async fn revoke(
    conn: &mut PgConnection,
    org_id: Uuid,
    unapplied: &mut Vec<Unapplied>,
) -> anyhow::Result<bool> {
    let given = sqlx::query!(
        "SELECT g.user_id, g.grants, u.active FROM harvest_permission_grants g
           JOIN users u ON u.id = g.user_id
          WHERE g.org_id = $1
            AND ((NOT u.active AND NOT g.suspended) OR (u.active AND NOT EXISTS (
              SELECT 1 FROM project_management_assignments d
               WHERE d.org_id = g.org_id AND d.manager_id = g.user_id)))
          ORDER BY g.user_id",
        org_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut changed = false;
    for row in given {
        let Some(mut permissions) = load(conn, org_id, row.user_id, unapplied).await? else {
            continue;
        };
        if row.active {
            sqlx::query!(
                "DELETE FROM harvest_permission_grants WHERE org_id = $1 AND user_id = $2",
                org_id,
                row.user_id,
            )
            .execute(&mut *conn)
            .await?;
        } else {
            sqlx::query!(
                "UPDATE harvest_permission_grants SET suspended = true
                  WHERE org_id = $1 AND user_id = $2",
                org_id,
                row.user_id,
            )
            .execute(&mut *conn)
            .await?;
        }
        let mut removed = Vec::new();
        for grant in GRANTS {
            let required = permissions
                .grants
                .iter()
                .any(|held| held.prerequisites().contains(&grant));
            if row.grants.contains(&id(grant)) && permissions.grants.contains(grant) && !required {
                permissions.grants.remove(grant)?;
                removed.push(grant);
            }
        }
        if removed.is_empty() {
            continue;
        }
        save(conn, org_id, row.user_id, &permissions).await?;
        audit_grants(
            conn,
            org_id,
            "harvest.permissions_revoked",
            row.user_id,
            &ids(&removed),
        )
        .await?;
        changed = true;
    }
    Ok(changed)
}

/// The person's permissions, or `None` when they have none or they do not
/// read, which is added to `unapplied`. A database error stops the run.
async fn load(
    conn: &mut PgConnection,
    org_id: Uuid,
    user_id: Uuid,
    unapplied: &mut Vec<Unapplied>,
) -> anyhow::Result<Option<PersonPermissions>> {
    match load_person_permissions(conn, org_id, user_id).await {
        Ok(permissions) => Ok(permissions),
        Err(PermissionStorageError::Database(error)) => Err(error.into()),
        Err(error) => {
            unapplied.push(Unapplied {
                user_id,
                reason: format!("the person's stored permissions do not read: {error}"),
            });
            Ok(None)
        }
    }
}

/// Writes the person's new grants, with a new revision; their source and
/// administrator status stay.
async fn save(
    conn: &mut PgConnection,
    org_id: Uuid,
    user_id: Uuid,
    permissions: &PersonPermissions,
) -> anyhow::Result<()> {
    let grants = ids(&permissions.grants.iter().collect::<Vec<_>>());
    sqlx::query!(
        "UPDATE person_permission_states
            SET grants = $3, revision = revision + 1, updated_at = now()
          WHERE org_id = $1 AND user_id = $2",
        org_id,
        user_id,
        &grants,
    )
    .execute(conn)
    .await?;
    Ok(())
}

fn id(permission: Permission) -> String {
    serde_json::to_value(permission)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn ids(permissions: &[Permission]) -> Vec<String> {
    permissions.iter().copied().map(id).collect()
}

async fn audit(
    conn: &mut PgConnection,
    org_id: Uuid,
    action: &str,
    user_id: Uuid,
    project_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO audit_log (id, org_id, actor_user_id, action, entity_type, entity_id, data)
         VALUES ($1, $2, NULL, $3, 'project', $4, $5)",
        Uuid::now_v7(),
        org_id,
        action,
        project_id,
        serde_json::json!({ "source": "harvest", "user_id": user_id }),
    )
    .execute(conn)
    .await?;
    Ok(())
}

async fn audit_grants(
    conn: &mut PgConnection,
    org_id: Uuid,
    action: &str,
    user_id: Uuid,
    grants: &[String],
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO audit_log (id, org_id, actor_user_id, action, entity_type, entity_id, data)
         VALUES ($1, $2, NULL, $3, 'user', $4, $5)",
        Uuid::now_v7(),
        org_id,
        action,
        user_id,
        serde_json::json!({
            "source": "harvest",
            "reason": "Harvest project manager",
            "grants": grants,
        }),
    )
    .execute(conn)
    .await?;
    Ok(())
}
