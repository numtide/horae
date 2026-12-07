use super::*;
use crate::ops::testing::{Recorder, assign_profile, revoke};
use crate::testing::{SeedIds, organization_lockable, seed, wait_for_blocked};
use horae_core::permissions::catalog::BuiltInProfile;
use std::time::Duration;

mod preview_commit;
mod requester;

const CSV: &[u8] = b"Date,Client,Project,Task,Hours,Email\n";

// The adapters as the tests call them: without a plugin host, and checking
// that no import command dispatches an in-memory event (its events go
// through the outbox when the job runs).

async fn no_events<T>(
    run: impl AsyncFnOnce(&Recorder) -> Result<T, ServerFnError>,
) -> Result<T, ServerFnError> {
    let events = Recorder::default();
    let result = run(&events).await;
    assert!(
        events.take().is_empty(),
        "import commands dispatch no events"
    );
    result
}

async fn start_api(
    pool: &PgPool,
    org_id: Uuid,
    actor_id: Uuid,
    payload: &jobs::JobPayload,
    key: &str,
    policy: JobPolicy,
    generation: i64,
) -> Result<JobStatus, ServerFnError> {
    no_events(async |events| {
        super::start_api(
            pool, org_id, actor_id, payload, key, policy, generation, events,
        )
        .await
    })
    .await
}

async fn start_csv(
    pool: &PgPool,
    org_id: Uuid,
    actor_id: Uuid,
    mode: ImportMode,
    body: Vec<u8>,
    key: &str,
    policy: JobPolicy,
) -> Result<JobStatus, ServerFnError> {
    no_events(async |events| {
        super::start_csv(pool, org_id, actor_id, mode, body, key, policy, events).await
    })
    .await
}

async fn cancel(
    pool: &PgPool,
    org_id: Uuid,
    actor_id: Uuid,
    id: Uuid,
) -> Result<JobStatus, ServerFnError> {
    no_events(async |events| super::cancel(pool, org_id, actor_id, id, events).await).await
}

async fn retry(
    pool: &PgPool,
    org_id: Uuid,
    actor_id: Uuid,
    id: Uuid,
) -> Result<JobStatus, ServerFnError> {
    no_events(async |events| super::retry(pool, org_id, actor_id, id, events).await).await
}

async fn commit_preview(
    pool: &PgPool,
    org_id: Uuid,
    actor_id: Uuid,
    preview_id: Uuid,
    policy: JobPolicy,
) -> Result<JobStatus, ServerFnError> {
    no_events(async |events| {
        super::commit_preview(pool, org_id, actor_id, preview_id, policy, events).await
    })
    .await
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Api,
    Csv,
    Cancel,
    Retry,
    Status,
    History,
}
const OPERATIONS: [Operation; 6] = [
    Operation::Api,
    Operation::Csv,
    Operation::Cancel,
    Operation::Retry,
    Operation::Status,
    Operation::History,
];

fn payload() -> jobs::JobPayload {
    jobs::JobPayload::HarvestApi {
        mode: ImportMode::DryRun,
        sync: SyncScope::Full,
    }
}

async fn fixture(pool: &PgPool) -> (SeedIds, Uuid) {
    let ids = seed(pool, BuiltInProfile::Administrator).await;
    crate::importers::harvest::credentials::store(
        pool,
        ids.org_id,
        ids.user_id,
        &"11".repeat(32),
        "original",
        "access",
        "refresh",
        None,
        None,
    )
    .await
    .unwrap();
    let job = jobs::enqueue_csv(
        pool,
        ids.org_id,
        ImportMode::DryRun,
        CSV.to_vec(),
        "existing",
        JobPolicy::default(),
    )
    .await
    .unwrap();
    jobs::cancel(pool, ids.org_id, job).await.unwrap();
    (ids, job)
}

async fn run(
    pool: &PgPool,
    org: Uuid,
    actor: Uuid,
    job: Uuid,
    operation: Operation,
) -> Result<(), ServerFnError> {
    match operation {
        Operation::Api => start_api(pool, org, actor, &payload(), "new", JobPolicy::default(), 0)
            .await
            .map(|_| ()),
        Operation::Csv => start_csv(
            pool,
            org,
            actor,
            ImportMode::DryRun,
            CSV.to_vec(),
            "new",
            JobPolicy::default(),
        )
        .await
        .map(|_| ()),
        Operation::Cancel => cancel(pool, org, actor, job).await.map(|_| ()),
        Operation::Retry => retry(pool, org, actor, job).await.map(|_| ()),
        Operation::Status => status(pool, org, actor, job).await.map(|_| ()),
        Operation::History => history(pool, org, actor, 20, None, None).await.map(|_| ()),
    }
}

async fn snapshot(pool: &PgPool) -> serde_json::Value {
    sqlx::query_scalar!(
        r#"SELECT jsonb_build_array(
        (SELECT jsonb_agg(to_jsonb(j) ORDER BY id) FROM horae_jobs j),
        (SELECT jsonb_agg(to_jsonb(u) ORDER BY job_id) FROM horae_job_uploads u),
        (SELECT jsonb_agg(to_jsonb(g) ORDER BY org_id) FROM harvest_connection_generations g)
    ) AS "snapshot!""#
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A session whose person is gone, foreign or deactivated is signed out.
#[track_caller]
fn assert_signed_out(result: Result<(), ServerFnError>, operation: Operation) {
    assert!(
        crate::server_fns::signed_out(&result),
        "{operation:?} must sign out an inactive session: {result:?}"
    );
}

#[track_caller]
fn assert_denied(result: Result<(), ServerFnError>, operation: Operation) {
    assert!(
        matches!(
            result,
            Err(ServerFnError::ServerError {
                code: FORBIDDEN,
                ..
            })
        ),
        "{operation:?} must deny stale authority: {result:?}"
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[serial_test::serial]
async fn commands_and_status_require_current_active_tenant_administrator(pool: PgPool) {
    for operation in OPERATIONS {
        let (ids, job) = fixture(&pool).await;
        let foreign = seed(&pool, BuiltInProfile::Administrator).await;
        let before = snapshot(&pool).await;
        for (profile, active) in [
            (BuiltInProfile::Member, true),
            (BuiltInProfile::ExecutiveManager, true),
            (BuiltInProfile::Administrator, false),
        ] {
            assign_profile(&pool, ids.org_id, ids.user_id, profile).await;
            sqlx::query!(
                "UPDATE users SET active = $2 WHERE id = $1",
                ids.user_id,
                active
            )
            .execute(&pool)
            .await
            .unwrap();
            let result = run(&pool, ids.org_id, ids.user_id, job, operation).await;
            if active {
                assert_denied(result, operation);
            } else {
                assert_signed_out(result, operation);
            }
            assert_eq!(snapshot(&pool).await, before);
        }
        for actor in [foreign.user_id, Uuid::now_v7()] {
            assert_signed_out(
                run(&pool, ids.org_id, actor, job, operation).await,
                operation,
            );
            assert_eq!(snapshot(&pool).await, before);
        }
    }
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[serial_test::serial]
async fn duplicate_submission_and_noop_cancellation_do_not_bypass_revocation(pool: PgPool) {
    let (ids, job) = fixture(&pool).await;
    assign_profile(&pool, ids.org_id, ids.user_id, BuiltInProfile::Member).await;
    let before = snapshot(&pool).await;
    assert_denied(
        start_csv(
            &pool,
            ids.org_id,
            ids.user_id,
            ImportMode::DryRun,
            CSV.to_vec(),
            "existing",
            JobPolicy::default(),
        )
        .await
        .map(|_| ()),
        Operation::Csv,
    );
    for key in ["existing", "missing"] {
        assert_denied(
            start_csv(
                &pool,
                ids.org_id,
                ids.user_id,
                ImportMode::DryRun,
                b"invalid headers".to_vec(),
                key,
                JobPolicy::default(),
            )
            .await
            .map(|_| ()),
            Operation::Csv,
        );
    }
    assert_denied(
        cancel(&pool, ids.org_id, ids.user_id, job)
            .await
            .map(|_| ()),
        Operation::Cancel,
    );
    assert_eq!(snapshot(&pool).await, before);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[serial_test::serial]
async fn import_access_rechecks_revocation_after_organization_and_actor_waits(pool: PgPool) {
    let run_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query!(
                    "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL REPEATABLE READ"
                )
                .execute(connection)
                .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    for operation in OPERATIONS {
        // A profile change moves the organization's access revision, so only a
        // deactivation can make the command wait on the actor lock alone.
        for (actor_only, deactivate) in [(false, false), (false, true), (true, true)] {
            let (ids, job) = fixture(&pool).await;
            let before = snapshot(&pool).await;
            let mut revoker = pool.begin().await.unwrap();
            let blocker = sqlx::query_scalar!("SELECT pg_backend_pid()")
                .fetch_one(&mut *revoker)
                .await
                .unwrap()
                .unwrap();
            if !actor_only {
                sqlx::query!(
                    "SELECT id FROM organizations WHERE id = $1 FOR UPDATE",
                    ids.org_id
                )
                .fetch_one(&mut *revoker)
                .await
                .unwrap();
            }
            revoke(&mut revoker, ids.org_id, ids.user_id, deactivate).await;
            let db = run_pool.clone();
            let mut pending = tokio::task::JoinSet::new();
            pending.spawn(async move { run(&db, ids.org_id, ids.user_id, job, operation).await });
            tokio::select! {
                result = pending.join_next() => panic!("{operation:?} bypassed revocation wait: {result:?}"),
                () = wait_for_blocked(&pool, blocker) => {},
            }
            revoker.commit().await.unwrap();
            let result = tokio::time::timeout(Duration::from_secs(5), pending.join_next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if deactivate {
                assert_signed_out(result, operation);
            } else {
                assert_denied(result, operation);
            }
            assert_eq!(snapshot(&pool).await, before);
        }
    }
    run_pool.close().await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[serial_test::serial]
async fn import_commands_and_results_hold_actor_authority_until_commit(pool: PgPool) {
    for operation in OPERATIONS {
        let (ids, job) = fixture(&pool).await;
        let mut barrier = pool.begin().await.unwrap();
        let blocker = sqlx::query_scalar!("SELECT pg_backend_pid()")
            .fetch_one(&mut *barrier)
            .await
            .unwrap()
            .unwrap();
        // All command/status paths reach the job table after authorization.
        sqlx::query!("LOCK TABLE horae_jobs IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *barrier)
            .await
            .unwrap();
        let db = pool.clone();
        let mut command = tokio::task::JoinSet::new();
        command.spawn(async move { run(&db, ids.org_id, ids.user_id, job, operation).await });
        wait_for_blocked(&pool, blocker).await;
        let writer = sqlx::query_scalar!(
            "SELECT pid AS \"pid!\" FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid))",
            blocker,
        ).fetch_one(&pool).await.unwrap();
        let db = pool.clone();
        let mut revoker = tokio::task::JoinSet::new();
        revoker.spawn(async move {
            let mut tx = db.begin().await.unwrap();
            revoke(&mut tx, ids.org_id, ids.user_id, false).await;
            tx.commit().await
        });
        tokio::select! {
            result = revoker.join_next() => panic!("{operation:?} released authority early: {result:?}"),
            () = wait_for_blocked(&pool, writer) => {},
        }
        barrier.commit().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), command.join_next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), revoker.join_next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .unwrap();
        let before = snapshot(&pool).await;
        assert_denied(
            run(&pool, ids.org_id, ids.user_id, job, operation).await,
            operation,
        );
        assert_eq!(snapshot(&pool).await, before);
    }
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[serial_test::serial]
async fn foreign_and_missing_jobs_never_reveal_or_change_another_tenant(pool: PgPool) {
    let (owner, job) = fixture(&pool).await;
    let foreign = seed(&pool, BuiltInProfile::Administrator).await;
    let before = snapshot(&pool).await;
    for id in [job, Uuid::now_v7()] {
        assert!(
            status(&pool, foreign.org_id, foreign.user_id, id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            history(&pool, foreign.org_id, foreign.user_id, 20, Some(id), None)
                .await
                .unwrap()
                .is_empty()
        );
        for result in [
            cancel(&pool, foreign.org_id, foreign.user_id, id).await,
            retry(&pool, foreign.org_id, foreign.user_id, id).await,
        ] {
            assert!(
                matches!(
                    result,
                    Err(ServerFnError::ServerError {
                        code: NOT_FOUND,
                        ..
                    })
                ),
                "{result:?}"
            );
        }
    }
    // A session naming an organization its person is not in is signed out.
    for operation in OPERATIONS {
        assert_signed_out(
            run(&pool, Uuid::now_v7(), owner.user_id, job, operation).await,
            operation,
        );
    }
    assert_eq!(snapshot(&pool).await, before);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[serial_test::serial]
async fn authorized_job_lifecycle_and_duplicate_retention_work_with_one_connection(pool: PgPool) {
    let (ids, existing) = fixture(&pool).await;
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let api = start_api(
            &single,
            ids.org_id,
            ids.user_id,
            &payload(),
            "api",
            JobPolicy::default(),
            0,
        )
        .await
        .unwrap();
        assert_eq!(api.status, "queued");
        let duplicate = start_api(
            &single,
            ids.org_id,
            ids.user_id,
            &payload(),
            "api",
            JobPolicy::default(),
            0,
        )
        .await
        .unwrap();
        assert_eq!(duplicate.id, api.id);
        let csv = start_csv(
            &single,
            ids.org_id,
            ids.user_id,
            ImportMode::DryRun,
            CSV.to_vec(),
            "csv",
            JobPolicy::default(),
        )
        .await
        .unwrap();
        assert_eq!(csv.status, "queued");
        assert_eq!(
            cancel(&single, ids.org_id, ids.user_id, csv.id)
                .await
                .unwrap()
                .status,
            "cancelled"
        );
        assert_eq!(
            cancel(&single, ids.org_id, ids.user_id, csv.id)
                .await
                .unwrap()
                .status,
            "cancelled"
        );
        assert_eq!(
            retry(&single, ids.org_id, ids.user_id, csv.id)
                .await
                .unwrap()
                .status,
            "queued"
        );
        assert!(matches!(
            retry(&single, ids.org_id, ids.user_id, csv.id).await,
            Err(ServerFnError::ServerError {
                code: NOT_FOUND,
                ..
            })
        ));
        assert_eq!(
            status(&single, ids.org_id, ids.user_id, csv.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "queued"
        );
        assert_eq!(
            history(&single, ids.org_id, ids.user_id, 100, None, None)
                .await
                .unwrap()
                .len(),
            3
        );
        sqlx::query!("DELETE FROM horae_job_uploads WHERE job_id = $1", existing)
            .execute(&single)
            .await
            .unwrap();
        let replay = start_csv(
            &single,
            ids.org_id,
            ids.user_id,
            ImportMode::DryRun,
            CSV.to_vec(),
            "existing",
            JobPolicy::default(),
        )
        .await
        .unwrap();
        assert_eq!(replay.id, existing);
        assert!(matches!(
            replay.retry_availability,
            crate::models::RetryAvailability::MissingUpload
        ));
        assert!(matches!(
            retry(&single, ids.org_id, ids.user_id, existing).await,
            Err(ServerFnError::ServerError {
                code: NOT_FOUND,
                ..
            })
        ));
    })
    .await
    .expect("authorized commands must not acquire a second connection");
    single.close().await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[serial_test::serial]
async fn failed_upload_insert_rolls_back_the_job_and_releases_authority(pool: PgPool) {
    let (ids, _) = fixture(&pool).await;
    let before = snapshot(&pool).await;
    sqlx::query!(
        "ALTER TABLE horae_job_uploads ADD CONSTRAINT reject_command_upload CHECK (false) NOT VALID"
    )
    .execute(&pool)
    .await
    .unwrap();
    let failed = start_csv(
        &pool,
        ids.org_id,
        ids.user_id,
        ImportMode::DryRun,
        CSV.to_vec(),
        "failed",
        JobPolicy::default(),
    )
    .await;
    assert!(
        matches!(
            failed,
            Err(ServerFnError::ServerError {
                code: INTERNAL_ERROR,
                ..
            })
        ),
        "{failed:?}"
    );
    assert_eq!(snapshot(&pool).await, before);
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut probe = pool.begin().await.unwrap();
        sqlx::query!(
            "SELECT id FROM organizations WHERE id = $1 FOR UPDATE",
            ids.org_id
        )
        .fetch_one(&mut *probe)
        .await
        .unwrap();
        sqlx::query!("SELECT id FROM users WHERE id = $1 FOR UPDATE", ids.user_id)
            .fetch_one(&mut *probe)
            .await
            .unwrap();
        probe.rollback().await.unwrap();
    })
    .await
    .expect("rollback must release authority locks");
    sqlx::query!("ALTER TABLE horae_job_uploads DROP CONSTRAINT reject_command_upload")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        start_csv(
            &pool,
            ids.org_id,
            ids.user_id,
            ImportMode::DryRun,
            CSV.to_vec(),
            "failed",
            JobPolicy::default()
        )
        .await
        .unwrap()
        .status,
        "queued"
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[serial_test::serial]
async fn conflicting_and_stale_commands_preserve_payload_policy_and_retained_state(pool: PgPool) {
    let (ids, csv) = fixture(&pool).await;
    let api = start_api(
        &pool,
        ids.org_id,
        ids.user_id,
        &payload(),
        "api",
        JobPolicy::default(),
        0,
    )
    .await
    .unwrap();
    cancel(&pool, ids.org_id, ids.user_id, api.id)
        .await
        .unwrap();
    let before = snapshot(&pool).await;
    let conflicting = jobs::JobPayload::HarvestApi {
        mode: ImportMode::Commit,
        sync: SyncScope::Full,
    };
    for result in [
        start_api(
            &pool,
            ids.org_id,
            ids.user_id,
            &conflicting,
            "api",
            JobPolicy::default(),
            0,
        )
        .await,
        start_csv(
            &pool,
            ids.org_id,
            ids.user_id,
            ImportMode::Commit,
            CSV.to_vec(),
            "existing",
            JobPolicy::default(),
        )
        .await,
    ] {
        assert!(
            matches!(
                result,
                Err(ServerFnError::ServerError { code: CONFLICT, .. })
            ),
            "{result:?}"
        );
    }
    assert_eq!(snapshot(&pool).await, before);
    sqlx::query!("UPDATE harvest_connection_generations SET account_generation = account_generation + 1 WHERE org_id = $1", ids.org_id)
        .execute(&pool).await.unwrap();
    let before = snapshot(&pool).await;
    for result in [
        start_api(
            &pool,
            ids.org_id,
            ids.user_id,
            &payload(),
            "api",
            JobPolicy::default(),
            0,
        )
        .await,
        retry(&pool, ids.org_id, ids.user_id, api.id).await,
    ] {
        assert!(
            matches!(
                result,
                Err(ServerFnError::ServerError { code: CONFLICT, .. })
            ),
            "{result:?}"
        );
    }
    assert_eq!(snapshot(&pool).await, before);
    assert_eq!(
        retry(&pool, ids.org_id, ids.user_id, csv)
            .await
            .unwrap()
            .status,
        "queued"
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[serial_test::serial]
async fn authorized_submissions_do_not_wait_for_the_running_import_reservation(pool: PgPool) {
    let (ids, _) = fixture(&pool).await;
    let mut reservation = pool.acquire().await.unwrap();
    reservation.close_on_drop();
    assert!(
        sqlx::query_scalar!(
            r#"SELECT pg_try_advisory_lock(hashtextextended($1, 0)) as "acquired!""#,
            format!("horae:harvest-import:{}", ids.org_id),
        )
        .fetch_one(&mut *reservation)
        .await
        .unwrap()
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        for operation in [Operation::Api, Operation::Csv] {
            run(&pool, ids.org_id, ids.user_id, Uuid::now_v7(), operation)
                .await
                .unwrap();
        }
    })
    .await
    .expect("job acceptance must not acquire the worker reservation");
    sqlx::query!("SELECT pg_advisory_unlock_all()")
        .execute(&mut *reservation)
        .await
        .unwrap();
    reservation.close().await.unwrap();
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[serial_test::serial]
async fn refused_commands_release_the_authority_locks_before_answering(pool: PgPool) {
    let (ids, _) = fixture(&pool).await;
    let missing = Uuid::now_v7();
    // Refused after authorization, with the actor's locks and the connection gate held.
    for refused in [
        retry(&pool, ids.org_id, ids.user_id, missing).await,
        commit_preview(
            &pool,
            ids.org_id,
            ids.user_id,
            missing,
            JobPolicy::default(),
        )
        .await,
    ] {
        assert!(
            matches!(
                refused,
                Err(ServerFnError::ServerError {
                    code: NOT_FOUND,
                    ..
                })
            ),
            "{refused:?}"
        );
        assert!(organization_lockable(&pool, ids.org_id));
    }
    // Refused by the authorization itself.
    assign_profile(&pool, ids.org_id, ids.user_id, BuiltInProfile::Member).await;
    for operation in OPERATIONS {
        assert_denied(
            run(&pool, ids.org_id, ids.user_id, missing, operation).await,
            operation,
        );
        assert!(organization_lockable(&pool, ids.org_id), "{operation:?}");
    }
}
