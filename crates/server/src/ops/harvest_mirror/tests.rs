use chrono::Utc;
use horae_core::permissions::catalog::BuiltInProfile;
use sqlx::PgPool;
use uuid::Uuid;

use super::*;
use crate::config::JobPolicy;
use crate::jobs::{self, JobPayload};
use crate::models::harvest_mirror::{MirrorEntityCounts, MirrorPassReport};
use crate::ops::{Caller, NoEvents, OpError, begin};
use horae_core::importers::harvest::types::{ImportMode, SyncScope};

const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

struct Org {
    id: Uuid,
    admin: Uuid,
}

async fn connected(pool: &PgPool) -> Org {
    let ids = crate::testing::seed(pool, BuiltInProfile::Administrator).await;
    crate::importers::harvest::credentials::store(
        pool,
        ids.org_id,
        ids.user_id,
        KEY,
        "mirror-account",
        "access",
        "refresh",
        Some(Utc::now() + chrono::Duration::days(30)),
        None,
    )
    .await
    .unwrap();
    Org {
        id: ids.org_id,
        admin: ids.user_id,
    }
}

/// A full import of the connected account that finished.
async fn imported(pool: &PgPool, org: &Org) {
    let payload = JobPayload::HarvestApi {
        mode: ImportMode::Commit,
        sync: SyncScope::Full,
    };
    let id = jobs::enqueue_api(pool, org.id, &payload, "full", JobPolicy::default(), 0)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE horae_jobs SET status = 'succeeded', finished_at = now() WHERE id = $1",
        id
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn as_admin<T>(
    pool: &PgPool,
    org: &Org,
    op: impl AsyncFnOnce(&mut Tx, &Actor) -> Result<Done<T>, OpError>,
) -> Result<T, OpError> {
    let mut write = begin(pool, Caller::session(org.id, org.admin))
        .await
        .unwrap();
    let result = op(&mut write.tx, &write.actor).await;
    write.commit(result, &NoEvents).await
}

async fn enabled(pool: &PgPool) -> Org {
    let org = connected(pool).await;
    imported(pool, &org).await;
    as_admin(pool, &org, async |tx, actor| {
        enable(tx, actor, true, 300).await
    })
    .await
    .unwrap();
    org
}

async fn pass_jobs(pool: &PgPool, org: &Org) -> Vec<(Uuid, String)> {
    sqlx::query!(
        "SELECT id, payload FROM horae_jobs WHERE org_id = $1 AND kind = 'harvest_mirror_pass'
         ORDER BY created_at",
        org.id
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|job| (job.id, job.payload["payload"]["value"]["scope"].to_string()))
    .collect()
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn enable_needs_the_switch_a_connection_and_a_full_import(pool: PgPool) {
    let org = connected(&pool).await;
    let refused = |result: Result<MirrorStatus, OpError>| match result {
        Err(OpError::Conflict(message)) => message,
        other => panic!("{other:?}"),
    };
    let off = as_admin(&pool, &org, async |tx, actor| {
        enable(tx, actor, false, 300).await
    })
    .await;
    assert_eq!(refused(off), SWITCHED_OFF);
    let early = as_admin(&pool, &org, async |tx, actor| {
        enable(tx, actor, true, 300).await
    })
    .await;
    assert_eq!(refused(early), NO_FULL_IMPORT);
    let out_of_range = as_admin(&pool, &org, async |tx, actor| {
        enable(tx, actor, true, 59).await
    })
    .await;
    assert!(
        matches!(out_of_range, Err(OpError::Invalid { .. })),
        "{out_of_range:?}"
    );

    imported(&pool, &org).await;
    let status = as_admin(&pool, &org, async |tx, actor| {
        enable(tx, actor, true, 120).await
    })
    .await
    .unwrap();
    assert_eq!(status.state, MirrorState::On);
    assert_eq!(status.interval_secs, 120);
    assert_eq!(status.authority.unwrap().id, org.admin);
    assert!(status.next_pass_at.is_some());
    assert_eq!(pass_jobs(&pool, &org).await.len(), 1);
    let audit = sqlx::query_scalar!(
        "SELECT action FROM audit_log WHERE org_id = $1 AND entity_type = 'harvest_mirror'",
        org.id
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audit, ["harvest_mirror.enabled"]);
    let again = as_admin(&pool, &org, async |tx, actor| {
        enable(tx, actor, true, 300).await
    })
    .await;
    assert_eq!(refused(again), ALREADY_ON);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn only_administrators_reach_the_mirror(pool: PgPool) {
    let org = enabled(&pool).await;
    let member = crate::ops::testing::add_person(&pool, org.id, BuiltInProfile::Member).await;
    let member = Org {
        id: org.id,
        admin: member,
    };
    let forbidden = |result: &Result<_, OpError>| matches!(result, Err(OpError::Forbidden(_)));
    let refused = as_admin(&pool, &member, async |tx, actor| pause(tx, actor).await).await;
    assert!(forbidden(&refused), "{refused:?}");
    let refused = as_admin(&pool, &member, async |tx, actor| resume(tx, actor).await).await;
    assert!(forbidden(&refused), "{refused:?}");
    let refused = as_admin(&pool, &member, async |tx, actor| {
        enable(tx, actor, true, 300).await
    })
    .await;
    assert!(forbidden(&refused), "{refused:?}");
    let refused = as_admin(&pool, &member, async |tx, actor| {
        set_interval(tx, actor, 600).await
    })
    .await;
    assert!(forbidden(&refused), "{refused:?}");
    let refused = as_admin(&pool, &member, async |tx, actor| {
        run_pass(tx, actor, PassScope::Full).await
    })
    .await;
    assert!(matches!(refused, Err(OpError::Forbidden(_))), "{refused:?}");
    let mut read = crate::ops::begin_read(&pool, Caller::session(member.id, member.admin))
        .await
        .unwrap();
    assert!(matches!(
        status(&mut read.tx, &read.actor).await,
        Err(OpError::Forbidden(_))
    ));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn pause_resume_and_passes_on_demand(pool: PgPool) {
    let org = enabled(&pool).await;
    let first = pass_jobs(&pool, &org).await[0].0;
    // A queued pass is returned, not queued twice.
    let again = as_admin(&pool, &org, async |tx, actor| {
        run_pass(tx, actor, PassScope::Full).await
    })
    .await
    .unwrap();
    assert_eq!(again, first);

    let paused = as_admin(&pool, &org, async |tx, actor| pause(tx, actor).await)
        .await
        .unwrap();
    assert_eq!(
        (paused.state, paused.pause_reason),
        (MirrorState::Paused, Some(PauseReason::Administrator))
    );
    assert_eq!(paused.next_pass_at, None);
    let refused = as_admin(&pool, &org, async |tx, actor| {
        run_pass(tx, actor, PassScope::Incremental).await
    })
    .await;
    assert!(matches!(refused, Err(OpError::Conflict(_))));

    let resumed = as_admin(&pool, &org, async |tx, actor| resume(tx, actor).await)
        .await
        .unwrap();
    assert_eq!(resumed.state, MirrorState::On);

    let changed = as_admin(&pool, &org, async |tx, actor| {
        set_interval(tx, actor, 60).await
    })
    .await
    .unwrap();
    assert_eq!(changed.interval_secs, 60);
    let every = sqlx::query_scalar!(
        "SELECT every_secs FROM horae_job_schedules WHERE org_id = $1 AND name = 'harvest_mirror_pass'",
        org.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(every, Some(60));
    let too_long = as_admin(&pool, &org, async |tx, actor| {
        set_interval(tx, actor, 3601).await
    })
    .await;
    assert!(matches!(too_long, Err(OpError::Invalid { .. })));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn status_reports_the_last_pass_and_the_failed_ones(pool: PgPool) {
    let org = enabled(&pool).await;
    let pass = pass_jobs(&pool, &org).await[0].0;
    let mut report = MirrorPassReport::new(PassScope::Incremental);
    report.entities.push(MirrorEntityCounts {
        created: 2,
        updated: 3,
        ..MirrorEntityCounts::new(MirrorEntity::Client)
    });
    sqlx::query!(
        "UPDATE horae_jobs SET status = 'succeeded', started_at = now() - interval '70 seconds',
                finished_at = now() - interval '10 seconds', report = $2
          WHERE id = $1",
        pass,
        serde_json::to_value(&report).unwrap(),
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE harvest_mirrors SET last_pass_job_id = $2 WHERE org_id = $1",
        org.id,
        pass
    )
    .execute(&pool)
    .await
    .unwrap();
    // Twelve failed passes: the status keeps the latest ten.
    for minutes in 1..=12 {
        // A pass is queued once at a time, so each is failed before the next.
        let mut tx = pool.begin().await.unwrap();
        let failed = job::enqueue_pass(&mut tx, org.id, PassScope::Incremental)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        sqlx::query!(
            "UPDATE horae_jobs SET status = 'failed', last_error = $2,
                    finished_at = now() - make_interval(mins => $3)
              WHERE id = $1",
            failed,
            format!("failure {minutes}"),
            minutes,
        )
        .execute(&pool)
        .await
        .unwrap();
    }
    let mut read = crate::ops::begin_read(&pool, Caller::session(org.id, org.admin))
        .await
        .unwrap();
    let status = status(&mut read.tx, &read.actor).await.unwrap();
    let last = status.last_pass.unwrap();
    assert_eq!(last.job_id, pass);
    let counts = last.report.unwrap();
    let counts = counts.counts(MirrorEntity::Client).unwrap();
    assert_eq!((counts.created, counts.updated), (2, 3));
    let errors: Vec<_> = status
        .recent_errors
        .iter()
        .map(|error| error.message.as_str())
        .collect();
    assert_eq!(errors.len(), 10);
    assert_eq!(errors[0], "failure 1");
    assert_eq!(errors[9], "failure 10");
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn status_says_when_a_pass_last_hit_the_replay_cap(pool: PgPool) {
    let org = enabled(&pool).await;
    let read_status = async || {
        let mut read = crate::ops::begin_read(&pool, Caller::session(org.id, org.admin))
            .await
            .unwrap();
        status(&mut read.tx, &read.actor).await.unwrap()
    };
    assert_eq!(read_status().await.replay_cap_reached_at, None);

    let pass = pass_jobs(&pool, &org).await[0].0;
    let mut report = crate::models::harvest_mirror::MirrorPassReport::new(PassScope::Full);
    report.operations.not_replayed = 3;
    let finished = sqlx::query_scalar!(
        r#"UPDATE horae_jobs SET status = 'succeeded', finished_at = now(), report = $2
            WHERE id = $1 RETURNING finished_at AS "at!: chrono::DateTime<Utc>""#,
        pass,
        serde_json::to_value(&report).unwrap(),
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(read_status().await.replay_cap_reached_at, Some(finished));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_refused_connection_resumes_only_once_renewed(pool: PgPool) {
    let org = enabled(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    mirror::pause_in(&mut conn, org.id, PauseReason::ConnectionRefused, None)
        .await
        .unwrap();
    let reconnect_required = async || {
        let mut tx = pool.begin().await.unwrap();
        read(&mut tx, org.id).await.unwrap().reconnect_required
    };
    let refused = as_admin(&pool, &org, async |tx, actor| resume(tx, actor).await).await;
    assert!(
        matches!(refused, Err(OpError::Conflict(ref m)) if m == RECONNECT),
        "{refused:?}"
    );
    assert!(reconnect_required().await);
    sqlx::query!(
        "UPDATE harvest_credentials SET updated_at = now() + interval '1 second' WHERE org_id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(!reconnect_required().await);
    as_admin(&pool, &org, async |tx, actor| resume(tx, actor).await)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn imports_and_account_changes_wait_while_mirrored(pool: PgPool) {
    let org = enabled(&pool).await;
    let payload = JobPayload::HarvestApi {
        mode: ImportMode::Commit,
        sync: SyncScope::Incremental,
    };
    let error = jobs::enqueue_api(&pool, org.id, &payload, "later", JobPolicy::default(), 0)
        .await
        .unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(account_switch::ChangeError::Mirrored)
    ));
    let error = account_switch::change(&pool, org.id, org.admin, "mirror-account", 0, 0)
        .await
        .unwrap_err();
    assert!(
        matches!(
            error.downcast_ref(),
            Some(account_switch::ChangeError::Mirrored | account_switch::ChangeError::Stale)
        ),
        "{error}"
    );
}
