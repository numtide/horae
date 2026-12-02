//! The Tasks screen: the whole catalog, and the actions on it beyond editing
//! a task (delete, add to all projects, archive or delete a selection).

use super::*;
use crate::models::task::{TaskCatalogPage, TaskLinksAdded, TaskRemoval};
#[cfg(feature = "server")]
use crate::ops::projects::task_actions;

#[server]
pub async fn load_task_catalog(
    expected_requester: Option<PermissionRequester>,
) -> Result<TaskCatalogPage, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let viewer = PermissionRequester {
        org_id: caller.org_id,
        user_id: caller.user_id,
    };
    fetch_task_catalog(&state.db, viewer, expected_requester).await
}

#[cfg(feature = "server")]
pub(super) async fn fetch_task_catalog(
    pool: &sqlx::PgPool,
    viewer: PermissionRequester,
    expected_requester: Option<PermissionRequester>,
) -> Result<TaskCatalogPage, ServerFnError> {
    let mut read = ops::begin_read(pool, Caller::session(viewer.org_id, viewer.user_id))
        .await
        .map_err(op_error)?;
    let result = ops::projects::task_catalog(&mut read.tx, &read.actor, expected_requester).await;
    read.finish(result).await.map_err(op_error)
}

/// Deletes a task that has no tracked time.
#[server]
pub async fn delete_task(
    task_id: String,
    expected_requester: PermissionRequester,
) -> Result<(), ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let task_id = parse_uuid(&task_id, "task_id")?;
    let mut write = begin_task_write(&state.db, caller, OrganizationLock::AccessChange)
        .await
        .map_err(op_error)?;
    let result =
        task_actions::delete(&mut write.tx, &write.actor, expected_requester, task_id).await;
    write
        .commit(result, &*state.plugins)
        .await
        .map_err(op_error)
}

/// Adds a task to every active project; answers how many links were added
/// and how many turned back on.
#[server]
pub async fn add_task_to_all_projects(
    task_id: String,
    expected_requester: PermissionRequester,
) -> Result<TaskLinksAdded, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let task_id = parse_uuid(&task_id, "task_id")?;
    let mut write = begin_task_write(&state.db, caller, OrganizationLock::AccessChange)
        .await
        .map_err(op_error)?;
    let result =
        task_actions::add_to_all_projects(&mut write.tx, &write.actor, expected_requester, task_id)
            .await;
    write
        .commit(result, &*state.plugins)
        .await
        .map_err(op_error)
}

/// Archives and deletes the selected tasks as the confirmation split them:
/// `archive` the tasks with time, `delete` the others. A task with time is
/// never deleted.
#[server]
pub async fn archive_or_delete_tasks(
    archive: Vec<uuid::Uuid>,
    delete: Vec<uuid::Uuid>,
    expected_requester: PermissionRequester,
) -> Result<TaskRemoval, ServerFnError> {
    let caller = unchecked_session_caller().await?;
    let state = crate::state::global_state().await;
    let mut write = begin_task_write(&state.db, caller, OrganizationLock::AccessChange)
        .await
        .map_err(op_error)?;
    let result = task_actions::archive_or_delete(
        &mut write.tx,
        &write.actor,
        expected_requester,
        &archive,
        &delete,
    )
    .await;
    write
        .commit(result, &*state.plugins)
        .await
        .map_err(op_error)
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::super::canonical_read_tests::fixture;
    use super::*;
    use crate::testing::{seed, wait_for_blocked};
    use horae_core::permissions::catalog::{BuiltInProfile, PermissionSelection};
    use sqlx::PgPool;
    use uuid::Uuid;

    /// The whole catalog in one answer: active and archived, duplicate names
    /// in id order, whether each has time, and nothing of another
    /// organization.
    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    #[serial_test::serial]
    async fn catalog_lists_every_task_once_with_its_time_and_no_foreign_rows(pool: PgPool) {
        let (ids, _) = fixture(
            &pool,
            BuiltInProfile::Member,
            PermissionSelection::new(&[Permission::TaskReadAll]),
        )
        .await;
        let foreign = seed(&pool, BuiltInProfile::Administrator).await;
        let requester = PermissionRequester {
            org_id: ids.org_id,
            user_id: ids.user_id,
        };
        sqlx::query!("UPDATE tasks SET active=false WHERE id=$1", ids.task_id)
            .execute(&pool)
            .await
            .unwrap();
        let mut expected = Vec::new();
        for _ in 0..103 {
            let id = Uuid::now_v7();
            sqlx::query!("INSERT INTO tasks (id,org_id,name,billable_default) VALUES ($1,$2,'Same name',true)", id, ids.org_id)
                .execute(&pool).await.unwrap();
            expected.push(id);
        }
        expected.sort();
        let tracked = expected[0];
        sqlx::query!(
            "INSERT INTO time_entries (id,org_id,user_id,project_id,task_id,spent_date,minutes,billable)
             VALUES ($1,$2,$3,$4,$5,'2026-11-02',30,true)",
            Uuid::now_v7(),
            ids.org_id,
            ids.user_id,
            ids.project_id,
            tracked,
        )
        .execute(&pool)
        .await
        .unwrap();
        let catalog = fetch_task_catalog(&pool, requester, None).await.unwrap();
        let (archived, active): (Vec<_>, Vec<_>) =
            catalog.tasks.iter().partition(|task| !task.active);
        assert_eq!(
            active.iter().map(|task| task.id).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            archived.iter().map(|task| task.id).collect::<Vec<_>>(),
            [ids.task_id]
        );
        assert!(!catalog.tasks.iter().any(|task| task.id == foreign.task_id));
        let with_time: Vec<_> = catalog
            .tasks
            .iter()
            .filter(|task| task.has_time)
            .map(|task| task.id)
            .collect();
        assert!(with_time.contains(&tracked));
        assert!(!with_time.contains(&expected[1]));
    }

    /// The built-in profiles: Administrator edits tasks and their rates,
    /// Executive Manager edits tasks and reads rates, Member has no catalog.
    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    #[serial_test::serial]
    async fn built_in_profiles_open_the_catalog_by_their_grants(pool: PgPool) {
        for (profile, allowed, edits_rates, adds_to_projects) in [
            (BuiltInProfile::Administrator, true, true, true),
            (BuiltInProfile::ExecutiveManager, true, false, true),
            (BuiltInProfile::ProjectManager, true, false, false),
            (BuiltInProfile::Member, false, false, false),
        ] {
            let ids = seed(&pool, profile).await;
            let requester = PermissionRequester {
                org_id: ids.org_id,
                user_id: ids.user_id,
            };
            let page = fetch_task_catalog(&pool, requester, None).await;
            if !allowed {
                assert!(
                    matches!(
                        page,
                        Err(ServerFnError::ServerError {
                            code: FORBIDDEN,
                            ..
                        })
                    ),
                    "{profile:?}"
                );
                continue;
            }
            let page = page.unwrap();
            assert_eq!(
                page.tasks.iter().map(|task| task.id).collect::<Vec<_>>(),
                [ids.task_id],
                "{profile:?}"
            );
            assert!(page.can_edit, "{profile:?}");
            assert_eq!(page.can_edit_rates, edits_rates, "{profile:?}");
            assert_eq!(page.can_add_to_projects, adds_to_projects, "{profile:?}");
        }
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    #[serial_test::serial]
    async fn catalog_observes_revocation_after_waiting_for_current_authority(pool: PgPool) {
        let (ids, _) = fixture(
            &pool,
            BuiltInProfile::Administrator,
            PermissionSelection::new(&[Permission::TaskReadAll]),
        )
        .await;
        let requester = PermissionRequester {
            org_id: ids.org_id,
            user_id: ids.user_id,
        };
        let mut hold = pool.begin().await.unwrap();
        sqlx::query!(
            "UPDATE organizations SET access_revision=access_revision+1 WHERE id=$1",
            ids.org_id
        )
        .execute(&mut *hold)
        .await
        .unwrap();
        let holder = sqlx::query_scalar!("SELECT pg_backend_pid()")
            .fetch_one(&mut *hold)
            .await
            .unwrap()
            .unwrap();
        let pending_pool = pool.clone();
        let pending =
            tokio::spawn(async move { fetch_task_catalog(&pending_pool, requester, None).await });
        wait_for_blocked(&pool, holder).await;
        let floor: Vec<String> =
            serde_json::from_value(serde_json::json!(PermissionSelection::new(&[]))).unwrap();
        sqlx::query!(
            "UPDATE person_permission_states SET grants=$2 WHERE user_id=$1",
            ids.user_id,
            &floor
        )
        .execute(&mut *hold)
        .await
        .unwrap();
        hold.commit().await.unwrap();
        assert!(matches!(
            pending.await.unwrap(),
            Err(ServerFnError::ServerError {
                code: FORBIDDEN,
                ..
            })
        ));
    }
}
