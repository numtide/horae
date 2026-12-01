//! The catalog's task actions as an administrator, a task reader and a
//! stale page run them.

use horae_core::permissions::catalog::{BuiltInProfile, Permission};
use sqlx::PgPool;

use super::*;
use crate::db::OrganizationLock;
use crate::ops::testing::{Recorder, provision};
use crate::ops::{Caller, WriteIsolation, begin_gated};
use crate::plugin::AppEvent;
use crate::testing::{SeedIds, seed};

fn requester(ids: &SeedIds) -> PermissionRequester {
    PermissionRequester {
        org_id: ids.org_id,
        user_id: ids.user_id,
    }
}

/// Runs `op` in the write the adapters open, and commits it.
async fn run<T>(
    pool: &PgPool,
    ids: &SeedIds,
    op: impl AsyncFnOnce(&mut Tx, &Actor) -> Result<Done<T>, OpError>,
) -> (Result<T, OpError>, Vec<AppEvent>) {
    let recorder = Recorder::default();
    let mut write = begin_gated(
        pool,
        Caller::session(ids.org_id, ids.user_id),
        OrganizationLock::AccessChange,
        WriteIsolation::ReadCommitted,
    )
    .await
    .unwrap();
    let result = op(&mut write.tx, &write.actor).await;
    (write.commit(result, &recorder).await, recorder.take())
}

async fn add_task(pool: &PgPool, ids: &SeedIds, name: &str, rate: Option<i64>) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO tasks (id, org_id, name, billable_default, default_rate_cents)
         VALUES ($1, $2, $3, true, $4)",
        id,
        ids.org_id,
        name,
        rate,
    )
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn add_project(pool: &PgPool, ids: &SeedIds, active: bool) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO projects (id, org_id, client_id, name, currency, active)
         VALUES ($1, $2, $3, 'Other', 'EUR', $4)",
        id,
        ids.org_id,
        ids.client_id,
        active,
    )
    .execute(pool)
    .await
    .unwrap();
    id
}

/// Gives the project settings that bill by task rate.
async fn bill_by_task(pool: &PgPool, ids: &SeedIds, project_id: Uuid) {
    sqlx::query!(
        "INSERT INTO project_settings (id, org_id, project_id, creator_id, rate_mode)
         VALUES ($1, $2, $3, $4, 'task')",
        Uuid::now_v7(),
        ids.org_id,
        project_id,
        ids.user_id,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn link(pool: &PgPool, project_id: Uuid, task_id: Uuid) {
    sqlx::query!(
        "INSERT INTO project_tasks (project_id, task_id, billable) VALUES ($1, $2, true)",
        project_id,
        task_id,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn track(pool: &PgPool, ids: &SeedIds, task_id: Uuid) {
    sqlx::query!(
        "INSERT INTO time_entries (id, org_id, user_id, project_id, task_id, spent_date, minutes, billable)
         VALUES ($1, $2, $3, $4, $5, '2026-11-02', 60, true)",
        Uuid::now_v7(),
        ids.org_id,
        ids.user_id,
        ids.project_id,
        task_id,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn exists(pool: &PgPool, task_id: Uuid) -> bool {
    sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM tasks WHERE id = $1) AS "exists!""#,
        task_id
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn active(pool: &PgPool, task_id: Uuid) -> bool {
    sqlx::query_scalar!("SELECT active FROM tasks WHERE id = $1", task_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The `audit_log` actions recorded for the task, oldest first.
async fn audited(pool: &PgPool, task_id: Uuid) -> Vec<String> {
    sqlx::query_scalar!(
        "SELECT action FROM audit_log WHERE entity_type = 'task' AND entity_id = $1 ORDER BY id",
        task_id
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn delete_removes_a_task_without_time_and_its_links(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    link(&pool, ids.project_id, ids.task_id).await;
    sqlx::query!(
        "INSERT INTO project_task_settings (id, org_id, project_id, task_id) VALUES ($1, $2, $3, $4)",
        Uuid::now_v7(),
        ids.org_id,
        ids.project_id,
        ids.task_id,
    )
    .execute(&pool)
    .await
    .unwrap();
    let expected = requester(&ids);

    let (result, _) = run(&pool, &ids, async |tx, actor| {
        delete(tx, actor, expected, ids.task_id).await
    })
    .await;

    result.unwrap();
    assert!(!exists(&pool, ids.task_id).await);
    let links = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM project_tasks WHERE task_id = $1"#,
        ids.task_id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(links, 0);
    assert_eq!(audited(&pool, ids.task_id).await, ["task_deleted"]);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn delete_refuses_a_task_with_time(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    link(&pool, ids.project_id, ids.task_id).await;
    track(&pool, &ids, ids.task_id).await;
    let expected = requester(&ids);

    let (result, _) = run(&pool, &ids, async |tx, actor| {
        delete(tx, actor, expected, ids.task_id).await
    })
    .await;

    assert_eq!(result, Err(OpError::conflict(HAS_TIME)));
    assert!(exists(&pool, ids.task_id).await);
    assert!(audited(&pool, ids.task_id).await.is_empty());
}

/// A task reader cannot run any of them, nor can a page loaded for someone
/// else; nothing changes.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn each_action_needs_task_editing_and_the_loaded_requester(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Member).await;
    provision(&pool, &ids, &[Permission::TaskReadAll], false).await;
    let expected = requester(&ids);
    let stranger = PermissionRequester {
        org_id: ids.org_id,
        user_id: Uuid::now_v7(),
    };
    let task = ids.task_id;

    let (deleted, _) = run(&pool, &ids, async |tx, actor| {
        delete(tx, actor, expected, task).await
    })
    .await;
    let (added, _) = run(&pool, &ids, async |tx, actor| {
        add_to_all_projects(tx, actor, expected, task).await
    })
    .await;
    let (removed, _) = run(&pool, &ids, async |tx, actor| {
        archive_or_delete(tx, actor, expected, &[task], &[]).await
    })
    .await;
    for refusal in [deleted.err(), added.err(), removed.err()] {
        assert!(
            matches!(refusal, Some(OpError::Forbidden(_))),
            "{refusal:?}"
        );
    }

    provision(
        &pool,
        &ids,
        &[Permission::TaskReadAll, Permission::TaskWriteAll],
        false,
    )
    .await;
    let (stale, _) = run(&pool, &ids, async |tx, actor| {
        delete(tx, actor, stranger, task).await
    })
    .await;
    assert!(stale.is_err());
    assert!(exists(&pool, task).await);
    assert!(audited(&pool, task).await.is_empty());
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn archive_or_delete_archives_tasks_with_time_and_deletes_the_rest(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    link(&pool, ids.project_id, ids.task_id).await;
    track(&pool, &ids, ids.task_id).await;
    let unused = add_task(&pool, &ids, "Unused", None).await;
    link(&pool, ids.project_id, unused).await;
    let expected = requester(&ids);

    let (result, events) = run(&pool, &ids, async |tx, actor| {
        archive_or_delete(tx, actor, expected, &[ids.task_id], &[unused, unused]).await
    })
    .await;

    assert_eq!(
        result.unwrap(),
        TaskRemoval {
            archived: 1,
            deleted: 1
        }
    );
    assert!(!active(&pool, ids.task_id).await);
    assert!(!exists(&pool, unused).await);
    let link_active = sqlx::query_scalar!(
        "SELECT active FROM project_tasks WHERE project_id = $1 AND task_id = $2",
        ids.project_id,
        ids.task_id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        !link_active,
        "archiving carries the task out of its projects"
    );
    assert!(
        matches!(&events[..], [AppEvent::TaskDeactivated { task, .. }] if task.id == ids.task_id)
    );
    assert_eq!(audited(&pool, ids.task_id).await, ["task_archived"]);
    assert_eq!(audited(&pool, unused).await, ["task_deleted"]);
}

/// A running timer refuses the archive, and with it the whole selection.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn archive_or_delete_is_all_or_nothing(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    track(&pool, &ids, ids.task_id).await;
    sqlx::query!(
        "UPDATE time_entries SET is_running = true WHERE task_id = $1",
        ids.task_id
    )
    .execute(&pool)
    .await
    .unwrap();
    let unused = add_task(&pool, &ids, "Unused", None).await;
    let expected = requester(&ids);

    let (result, events) = run(&pool, &ids, async |tx, actor| {
        archive_or_delete(tx, actor, expected, &[ids.task_id], &[unused]).await
    })
    .await;

    assert!(matches!(result, Err(OpError::Conflict(_))), "{result:?}");
    assert!(events.is_empty());
    assert!(exists(&pool, unused).await);
    assert!(active(&pool, ids.task_id).await);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn archive_or_delete_takes_between_one_and_the_limit(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    let expected = requester(&ids);
    let too_many: Vec<Uuid> = (0..=SELECTION_LIMIT).map(|_| Uuid::now_v7()).collect();
    for (archive, delete) in [
        (Vec::new(), Vec::new()),
        (too_many, Vec::new()),
        // One task in both lists.
        (vec![ids.task_id], vec![ids.task_id]),
    ] {
        let (result, _) = run(&pool, &ids, async |tx, actor| {
            archive_or_delete(tx, actor, expected, &archive, &delete).await
        })
        .await;
        assert!(matches!(result, Err(OpError::Invalid { .. })), "{result:?}");
    }
    assert!(active(&pool, ids.task_id).await);
}

/// The split the person confirmed holds when the time changed since the list
/// was loaded: a task confirmed for archiving whose time is gone is archived,
/// never deleted, and one confirmed for deletion that has time now refuses
/// the whole selection.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn archive_or_delete_never_deletes_beyond_what_was_confirmed(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    let expected = requester(&ids);
    // Confirmed for archiving with time, which was deleted since.
    let emptied = add_task(&pool, &ids, "Emptied", None).await;
    let (result, _) = run(&pool, &ids, async |tx, actor| {
        archive_or_delete(tx, actor, expected, &[emptied], &[]).await
    })
    .await;
    assert_eq!(
        result.unwrap(),
        TaskRemoval {
            archived: 1,
            deleted: 0
        }
    );
    assert!(exists(&pool, emptied).await);
    assert!(!active(&pool, emptied).await);

    // Confirmed for deletion without time, which was tracked since.
    let tracked = add_task(&pool, &ids, "Tracked since", None).await;
    track(&pool, &ids, tracked).await;
    let unused = add_task(&pool, &ids, "Unused", None).await;
    let (result, events) = run(&pool, &ids, async |tx, actor| {
        archive_or_delete(tx, actor, expected, &[], &[unused, tracked]).await
    })
    .await;
    assert_eq!(result, Err(OpError::conflict(TIME_ADDED)));
    assert!(events.is_empty());
    assert!(exists(&pool, unused).await && active(&pool, unused).await);
    assert!(exists(&pool, tracked).await && active(&pool, tracked).await);
    assert!(audited(&pool, unused).await.is_empty());
}

/// Every active project gets the task once, with the rate template only
/// where the project bills by task rate; archived projects are left alone,
/// and a repeat changes nothing.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn add_to_all_projects_follows_the_template_rule_and_is_idempotent(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    let task = add_task(&pool, &ids, "Design", Some(8050)).await;
    let by_task = add_project(&pool, &ids, true).await;
    bill_by_task(&pool, &ids, by_task).await;
    let archived = add_project(&pool, &ids, false).await;
    let expected = requester(&ids);

    let (first, _) = run(&pool, &ids, async |tx, actor| {
        add_to_all_projects(tx, actor, expected, task).await
    })
    .await;
    let (again, _) = run(&pool, &ids, async |tx, actor| {
        add_to_all_projects(tx, actor, expected, task).await
    })
    .await;

    assert_eq!(
        first.unwrap(),
        TaskLinksAdded {
            added: 2,
            reactivated: 0
        }
    );
    assert_eq!(again.unwrap(), TaskLinksAdded::default());
    let links = sqlx::query!(
        "SELECT project_id, billable, rate_cents, active FROM project_tasks
         WHERE task_id = $1 ORDER BY project_id",
        task
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let links: Vec<_> = links
        .into_iter()
        .map(|link| (link.project_id, link.billable, link.rate_cents, link.active))
        .collect();
    assert_eq!(
        links,
        [
            (ids.project_id, true, None, true),
            (by_task, true, Some(8050), true),
        ]
    );
    assert!(!links.iter().any(|link| link.0 == archived));
    let settings = sqlx::query_scalar!(
        "SELECT project_id FROM project_task_settings WHERE task_id = $1",
        task
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        settings,
        [by_task],
        "only a project with settings gets a settings row"
    );
    assert_eq!(audited(&pool, task).await, ["task_added_to_projects"]);
}

/// A link archived with the task comes back on; its settings stay.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn add_to_all_projects_turns_archived_links_back_on(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    sqlx::query!(
        "INSERT INTO project_tasks (project_id, task_id, billable, rate_cents, active)
         VALUES ($1, $2, false, 1200, false)",
        ids.project_id,
        ids.task_id,
    )
    .execute(&pool)
    .await
    .unwrap();
    let expected = requester(&ids);

    let (result, _) = run(&pool, &ids, async |tx, actor| {
        add_to_all_projects(tx, actor, expected, ids.task_id).await
    })
    .await;

    assert_eq!(
        result.unwrap(),
        TaskLinksAdded {
            added: 0,
            reactivated: 1
        }
    );
    let link = sqlx::query!(
        "SELECT billable, rate_cents, active FROM project_tasks WHERE task_id = $1",
        ids.task_id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (link.billable, link.rate_cents, link.active),
        (false, Some(1200), true)
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn add_to_all_projects_refuses_an_archived_task(pool: PgPool) {
    let ids = seed(&pool, BuiltInProfile::Administrator).await;
    sqlx::query!("UPDATE tasks SET active = false WHERE id = $1", ids.task_id)
        .execute(&pool)
        .await
        .unwrap();
    let expected = requester(&ids);

    let (result, _) = run(&pool, &ids, async |tx, actor| {
        add_to_all_projects(tx, actor, expected, ids.task_id).await
    })
    .await;

    assert_eq!(result, Err(OpError::conflict(ARCHIVED)));
    let links = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM project_tasks WHERE task_id = $1"#,
        ids.task_id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(links, 0);
}

/// Adding to all projects writes every project: a Project Manager edits tasks
/// but not every project, so is refused with the named reason and nothing is
/// linked; an administrator may.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn add_to_all_projects_needs_project_writing(pool: PgPool) {
    for (profile, allowed) in [
        (BuiltInProfile::ProjectManager, false),
        (BuiltInProfile::Administrator, true),
    ] {
        let ids = seed(&pool, profile).await;
        let task = add_task(&pool, &ids, "Design", None).await;
        let expected = requester(&ids);

        let (result, _) = run(&pool, &ids, async |tx, actor| {
            add_to_all_projects(tx, actor, expected, task).await
        })
        .await;

        let links = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM project_tasks WHERE task_id = $1"#,
            task
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if allowed {
            assert!(result.is_ok(), "{profile:?}: {result:?}");
            assert!(links > 0, "{profile:?}");
        } else {
            let refusal = result.unwrap_err();
            assert!(
                matches!(refusal.kind(), OpError::Forbidden(_)),
                "{refusal:?}"
            );
            assert_eq!(
                refusal.detail().and_then(|detail| detail.reason),
                Some(PROJECT_WRITE_REQUIRED)
            );
            assert_eq!(links, 0);
        }
    }
}
