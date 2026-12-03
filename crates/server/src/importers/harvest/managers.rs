//! Harvest project managers (decided by the user on 2026-12-03; spec 027
//! research R-3, spec 015). On a project and a person the import or the
//! mirror created, an active user assignment flagged `is_project_manager`
//! makes the person a manager of the project in Horae
//! (`project_management_assignments`) and gives them managed project read
//! and write, the grants Harvest's project manager role implies there, if
//! they lack them. Nothing else about their permissions changes.
//!
//! The flag follows Harvest only when Harvest changes it, so a designation an
//! administrator removes stays removed until Harvest changes the assignment.
//! When the flag goes, the designation it made goes; a designation an
//! administrator made stays. Once the person manages no project, the grants
//! Harvest added go too, unless an administrator has saved the person's
//! permissions since: then the grants are the administrator's.
//!
//! A run records the flags in its own transaction ([`record`]) and applies
//! them after it commits ([`apply`]), under the organization's access gate:
//! designations and grants change who may see what, and the import's
//! transaction holds the gate shared for its whole length.

use horae_core::permissions::catalog::Permission;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use crate::ops::permissions::{PersonPermissions, load_person_permissions};

/// What a Harvest project manager is given, write before read so removing
/// them never leaves a grant without its prerequisite.
const GRANTS: [Permission; 2] = [
    Permission::ProjectWriteManaged,
    Permission::ProjectReadManaged,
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
           SET manager = EXCLUDED.manager, applied = false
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

/// Applies the recorded changes in a transaction of its own under the
/// access gate, then gives or takes the grants: given to every person a
/// Harvest flag designates, taken from every person Harvest gave them who
/// manages no project any more. Each change is audited.
pub async fn apply(conn: &mut PgConnection, org_id: Uuid) -> anyhow::Result<()> {
    let mut tx = conn.begin().await?;
    crate::db::lock_organization(&mut tx, org_id, crate::db::OrganizationLock::AccessChange)
        .await?;
    let mut changed = false;
    let mut designated = Vec::new();
    let pending = sqlx::query!(
        "SELECT harvest_assignment_id, project_id, user_id, manager, designation_id
           FROM harvest_project_managers WHERE org_id = $1 AND NOT applied
          ORDER BY harvest_assignment_id FOR UPDATE",
        org_id,
    )
    .fetch_all(&mut *tx)
    .await?;
    for flag in pending {
        let designation = if flag.manager {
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
            designated.push(flag.user_id);
            added.or(flag.designation_id)
        } else {
            let removed = sqlx::query!(
                "DELETE FROM project_management_assignments WHERE org_id = $1 AND id = $2",
                org_id,
                flag.designation_id,
            )
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if removed > 0 {
                changed = true;
                audit(
                    &mut tx,
                    org_id,
                    "harvest.project_manager_removed",
                    flag.user_id,
                    flag.project_id,
                )
                .await?;
            }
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
    designated.sort_unstable();
    designated.dedup();
    changed |= grant(&mut tx, org_id, &designated).await?;
    changed |= revoke(&mut tx, org_id).await?;
    if changed {
        sqlx::query!(
            "UPDATE organizations SET access_revision = access_revision + 1 WHERE id = $1",
            org_id
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Gives managed project read and write to each person a flag Harvest just
/// set designates, if they lack them, and records what it added. Only a
/// change in Harvest gives them, so a grant an administrator later takes
/// away stays away.
async fn grant(conn: &mut PgConnection, org_id: Uuid, people: &[Uuid]) -> anyhow::Result<bool> {
    let mut changed = false;
    for &user_id in people {
        let Some(mut permissions) = load(conn, org_id, user_id).await? else {
            continue;
        };
        let added: Vec<Permission> = GRANTS
            .into_iter()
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
/// project any more. A grant another of the person's grants requires stays.
async fn revoke(conn: &mut PgConnection, org_id: Uuid) -> anyhow::Result<bool> {
    let given = sqlx::query!(
        "SELECT g.user_id, g.grants FROM harvest_permission_grants g
          WHERE g.org_id = $1 AND NOT EXISTS (
            SELECT 1 FROM project_management_assignments d
             WHERE d.org_id = g.org_id AND d.manager_id = g.user_id)
          ORDER BY g.user_id",
        org_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut changed = false;
    for row in given {
        sqlx::query!(
            "DELETE FROM harvest_permission_grants WHERE org_id = $1 AND user_id = $2",
            org_id,
            row.user_id,
        )
        .execute(&mut *conn)
        .await?;
        let Some(mut permissions) = load(conn, org_id, row.user_id).await? else {
            continue;
        };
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

async fn load(
    conn: &mut PgConnection,
    org_id: Uuid,
    user_id: Uuid,
) -> anyhow::Result<Option<PersonPermissions>> {
    Ok(load_person_permissions(conn, org_id, user_id).await?)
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
