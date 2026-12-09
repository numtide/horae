use chrono::Utc;
use horae_core::permissions::catalog::BuiltInProfile;
use sqlx::PgPool;
use uuid::Uuid;

use super::*;
use crate::config::JobPolicy;
use crate::jobs::{self, JobPayload};
use crate::models::harvest_mirror::{MirrorEntityCounts, MirrorPassReport};
use crate::ops::{Caller, NoEvents, OpError, begin};
use horae_core::importers::harvest::types::{HarvestIdentity, HarvestRole, ImportMode, SyncScope};

const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

struct Org {
    id: Uuid,
    admin: Uuid,
}

async fn connected(pool: &PgPool) -> Org {
    let ids = crate::testing::seed(pool, BuiltInProfile::Administrator).await;
    let org = Org {
        id: ids.org_id,
        admin: ids.user_id,
    };
    connect(pool, &org).await;
    org
}

/// Connects Harvest as an administrator of it, or connects it again.
async fn connect(pool: &PgPool, org: &Org) {
    connect_unidentified(pool, org).await;
    identify(pool, org, Some(HarvestRole::Administrator)).await;
}

/// Harvest says who the connection acts as.
async fn identify(pool: &PgPool, org: &Org, role: Option<HarvestRole>) {
    let identity = HarvestIdentity {
        user: "Ana Sanz".into(),
        role,
        company: None,
    };
    crate::importers::harvest::credentials::save_identity(pool, org.id, &identity, None)
        .await
        .unwrap();
}

async fn connect_unidentified(pool: &PgPool, org: &Org) {
    crate::importers::harvest::credentials::store(
        pool,
        org.id,
        org.admin,
        KEY,
        "mirror-account",
        "access",
        "refresh",
        Some(Utc::now() + chrono::Duration::days(30)),
        None,
    )
    .await
    .unwrap();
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

/// A finished parity check of every month, on the last import's data, as who
/// is connected.
async fn checked(pool: &PgPool, org: &Org, unexplained: i32, new: i32) {
    sqlx::query!(
        "INSERT INTO harvest_parity_runs (id, org_id, job_id, import_job_id, months_mode, status,
                                          finished_at, unexplained, pending,
                                          harvest_account_id, harvest_role)
         SELECT $1, $2, $3, j.id, 'all', 'succeeded', now(), $4, $5,
                c.harvest_account_id, c.harvest_role
           FROM horae_jobs j
           JOIN harvest_credentials c ON c.org_id = j.org_id
          WHERE j.org_id = $2 AND j.kind = 'harvest_api_import' AND j.status = 'succeeded'
            AND j.payload -> 'payload' -> 'value' ->> 'mode' = 'Commit'
          ORDER BY j.finished_at DESC LIMIT 1",
        Uuid::now_v7(),
        org.id,
        Uuid::now_v7(),
        unexplained,
        new,
    )
    .execute(pool)
    .await
    .unwrap();
}

/// A finished nightly check, which skips months.
async fn checked_at_night(pool: &PgPool, org: &Org, new: i32) {
    checked(pool, org, 0, new).await;
    sqlx::query!(
        "UPDATE harvest_parity_runs SET months_mode = 'nightly'
          WHERE id = (SELECT id FROM harvest_parity_runs WHERE org_id = $1
                       ORDER BY started_at DESC, id DESC LIMIT 1)",
        org.id,
    )
    .execute(pool)
    .await
    .unwrap();
}

/// An import of `kind` that ended.
async fn ended(pool: &PgPool, org: &Org, kind: &str, mode: &str, status: &str, started: bool) {
    sqlx::query!(
        "INSERT INTO horae_jobs (id, org_id, kind, payload, status, started_at, finished_at)
         VALUES ($1, $2, $3, $4, $5, CASE WHEN $6 THEN now() END, now())",
        Uuid::now_v7(),
        org.id,
        kind,
        serde_json::json!({"version": 1, "payload": {"value": {"mode": mode, "sync": "Incremental"}}}),
        status,
        started,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn needs(pool: &PgPool, org: &Org) -> Option<MirrorNeed> {
    let mut read = crate::ops::begin_read(pool, Caller::session(org.id, org.admin))
        .await
        .unwrap();
    let result = status(&mut read.tx, &read.actor).await;
    read.finish(result).await.unwrap().needs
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
    checked(pool, &org, 0, 0).await;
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
    checked(&pool, &org, 0, 0).await;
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
async fn the_mirror_stays_off_until_parity_is_ready(pool: PgPool) {
    let org = connected(&pool).await;
    let refusal = async || {
        let result = as_admin(&pool, &org, async |tx, actor| {
            enable(tx, actor, true, 300).await
        })
        .await;
        match result {
            Err(OpError::Conflict(message)) => message,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(needs(&pool, &org).await, Some(MirrorNeed::Import));
    imported(&pool, &org).await;
    assert_eq!(needs(&pool, &org).await, Some(MirrorNeed::ParityCheck));
    assert_eq!(refusal().await, NOT_CHECKED);

    for (unexplained, new) in [(12, 3), (0, 3)] {
        checked(&pool, &org, unexplained, new).await;
        let differences = MirrorNeed::Differences { unexplained, new };
        assert_eq!(needs(&pool, &org).await, Some(differences));
        assert_eq!(refusal().await, NOT_SETTLED);
    }
    assert!(pass_jobs(&pool, &org).await.is_empty());

    checked(&pool, &org, 0, 0).await;
    assert_eq!(needs(&pool, &org).await, None);
    // A later sync changes the data that check was of.
    let sync = JobPayload::HarvestApi {
        mode: ImportMode::Commit,
        sync: SyncScope::Incremental,
    };
    let id = jobs::enqueue_api(&pool, org.id, &sync, "sync", JobPolicy::default(), 0)
        .await
        .unwrap();
    assert_eq!(needs(&pool, &org).await, Some(MirrorNeed::ImportEnd));
    assert_eq!(refusal().await, IMPORT_RUNNING);
    sqlx::query!(
        "UPDATE horae_jobs SET status = 'succeeded', finished_at = now() WHERE id = $1",
        id
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(needs(&pool, &org).await, Some(MirrorNeed::ParityCheck));
    assert_eq!(refusal().await, NOT_CHECKED);

    checked(&pool, &org, 0, 0).await;
    as_admin(&pool, &org, async |tx, actor| {
        enable(tx, actor, true, 300).await
    })
    .await
    .unwrap();
    // On, it needs nothing, whatever a check finds.
    checked(&pool, &org, 1, 0).await;
    assert_eq!(needs(&pool, &org).await, None);
}

/// Any import that may have written changes the data the check was of.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_import_after_the_check_needs_another(pool: PgPool) {
    let org = connected(&pool).await;
    imported(&pool, &org).await;
    let (api, csv) = ("harvest_api_import", "harvest_csv_import");
    let check = Some(MirrorNeed::ParityCheck);
    for (kind, mode, status, started, expected) in [
        (csv, "Commit", "succeeded", true, check),
        (csv, "Commit", "failed", true, check),
        (csv, "Commit", "cancelled", true, check),
        (api, "Commit", "failed", true, check),
        (api, "Commit", "cancelled", true, check),
        // Cancelled in the queue.
        (api, "Commit", "cancelled", false, None),
        (api, "DryRun", "succeeded", true, None),
        (csv, "DryRun", "failed", true, None),
    ] {
        checked(&pool, &org, 0, 0).await;
        assert_eq!(needs(&pool, &org).await, None);
        ended(&pool, &org, kind, mode, status, started).await;
        assert_eq!(needs(&pool, &org).await, expected, "{kind} {mode} {status}");
    }
}

/// A clean night leaves nothing to settle on the page, only months to check.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_clean_night_after_differences_needs_every_month_checked(pool: PgPool) {
    let org = connected(&pool).await;
    imported(&pool, &org).await;
    checked(&pool, &org, 0, 0).await;
    checked_at_night(&pool, &org, 3).await;
    let differences = MirrorNeed::Differences {
        unexplained: 0,
        new: 3,
    };
    assert_eq!(needs(&pool, &org).await, Some(differences));
    checked_at_night(&pool, &org, 0).await;
    assert_eq!(needs(&pool, &org).await, Some(MirrorNeed::ParityCheck));
    checked(&pool, &org, 0, 0).await;
    assert_eq!(needs(&pool, &org).await, None);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_connection_harvest_refuses_does_not_count(pool: PgPool) {
    use crate::importers::harvest::credentials::mark_refused;
    let org = connected(&pool).await;
    imported(&pool, &org).await;
    checked(&pool, &org, 0, 0).await;
    assert_eq!(needs(&pool, &org).await, None);

    // Refused in a check of the connection.
    mark_refused(&pool, org.id, Utc::now()).await.unwrap();
    assert_eq!(needs(&pool, &org).await, Some(MirrorNeed::Reconnection));
    let result = as_admin(&pool, &org, async |tx, actor| {
        enable(tx, actor, true, 300).await
    })
    .await;
    assert!(
        matches!(result, Err(OpError::Conflict(ref m)) if m == NOT_CONNECTED),
        "{result:?}"
    );
    let before = Utc::now();
    connect(&pool, &org).await;
    assert_eq!(needs(&pool, &org).await, None);
    // An answer for the connection before it changes nothing.
    mark_refused(&pool, org.id, before - chrono::Duration::minutes(1))
        .await
        .unwrap();
    assert_eq!(needs(&pool, &org).await, None);

    // Refused in a preview, then accepted in another.
    ended(&pool, &org, "harvest_api_import", "DryRun", "failed", true).await;
    sqlx::query!(
        "UPDATE horae_jobs SET error_kind = 'reconnect_required' WHERE org_id = $1 AND status = 'failed'",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(needs(&pool, &org).await, Some(MirrorNeed::Reconnection));
    ended(
        &pool,
        &org,
        "harvest_api_import",
        "DryRun",
        "succeeded",
        true,
    )
    .await;
    assert_eq!(needs(&pool, &org).await, None);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn only_a_harvest_administrators_connection_turns_the_mirror_on(pool: PgPool) {
    let org = connected(&pool).await;
    imported(&pool, &org).await;
    checked(&pool, &org, 0, 0).await;
    let turn_on = async || {
        as_admin(&pool, &org, async |tx, actor| {
            enable(tx, actor, true, 300).await
        })
        .await
    };
    let refusal = async || match turn_on().await {
        Err(OpError::Conflict(message)) => message,
        other => panic!("{other:?}"),
    };

    // Someone connected, and Harvest has not said who.
    connect_unidentified(&pool, &org).await;
    assert_eq!(needs(&pool, &org).await, Some(MirrorNeed::ConnectionCheck));
    assert_eq!(refusal().await, UNKNOWN_ROLE);

    // With no role Horae knows, checking again would not help.
    for role in [Some(HarvestRole::Manager), Some(HarvestRole::Member), None] {
        identify(&pool, &org, role).await;
        assert_eq!(needs(&pool, &org).await, Some(MirrorNeed::Administrator));
        assert_eq!(refusal().await, NOT_ADMINISTRATOR);
    }
    assert!(pass_jobs(&pool, &org).await.is_empty());

    identify(&pool, &org, Some(HarvestRole::Administrator)).await;
    assert_eq!(needs(&pool, &org).await, None);
    assert_eq!(turn_on().await.unwrap().state, MirrorState::On);
}

/// A manager sees part of the account, so a check as one can be clean over
/// what is missing.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_check_as_a_manager_does_not_count_for_an_administrator(pool: PgPool) {
    let org = connected(&pool).await;
    let check = Some(MirrorNeed::ParityCheck);
    let turn_on = async || {
        as_admin(&pool, &org, async |tx, actor| {
            enable(tx, actor, true, 300).await
        })
        .await
    };
    let refusal = async || match turn_on().await {
        Err(OpError::Conflict(message)) => message,
        other => panic!("{other:?}"),
    };
    imported(&pool, &org).await;

    // Promoted in Harvest: the same connection, checked again.
    identify(&pool, &org, Some(HarvestRole::Manager)).await;
    checked(&pool, &org, 0, 0).await;
    identify(&pool, &org, Some(HarvestRole::Administrator)).await;
    assert_eq!(needs(&pool, &org).await, check);
    // Someone else connected.
    connect(&pool, &org).await;
    assert_eq!(needs(&pool, &org).await, check);
    assert_eq!(refusal().await, NOT_CHECKED);

    // A night as an administrator skips months.
    checked_at_night(&pool, &org, 0).await;
    assert_eq!(needs(&pool, &org).await, check);
    checked(&pool, &org, 0, 0).await;
    assert_eq!(needs(&pool, &org).await, None);

    // A check of another account says nothing of this one.
    sqlx::query!(
        "UPDATE harvest_parity_runs SET harvest_account_id = 'another' WHERE org_id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(needs(&pool, &org).await, check);
    // Nor does one from before the role was kept.
    sqlx::query!(
        "UPDATE harvest_parity_runs SET harvest_account_id = 'mirror-account', harvest_role = NULL
          WHERE org_id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(needs(&pool, &org).await, check);

    checked(&pool, &org, 0, 0).await;
    assert_eq!(turn_on().await.unwrap().state, MirrorState::On);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_mirror_without_a_connection_needs_one(pool: PgPool) {
    let org = connected(&pool).await;
    crate::importers::harvest::credentials::disconnect(&pool, org.id, org.admin)
        .await
        .unwrap();
    assert_eq!(needs(&pool, &org).await, Some(MirrorNeed::Connection));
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
    // A renewed token is not a new connection.
    sqlx::query!(
        "UPDATE harvest_credentials SET updated_at = now() + interval '1 second' WHERE org_id = $1",
        org.id
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(reconnect_required().await);
    // Nor is disconnecting.
    crate::importers::harvest::credentials::disconnect(&pool, org.id, org.admin)
        .await
        .unwrap();
    assert!(reconnect_required().await);

    connect(&pool, &org).await;
    assert!(!reconnect_required().await);
    // Changing the interval does not bring the refusal back.
    let status = as_admin(&pool, &org, async |tx, actor| {
        set_interval(tx, actor, 600).await
    })
    .await
    .unwrap();
    assert!(!status.reconnect_required);
    as_admin(&pool, &org, async |tx, actor| resume(tx, actor).await)
        .await
        .unwrap();

    // A second refusal waits for a second reconnection.
    mirror::pause_in(&mut conn, org.id, PauseReason::ConnectionRefused, None)
        .await
        .unwrap();
    assert!(reconnect_required().await);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn runs_say_when_the_mirror_keeps_them_from_being_imported(pool: PgPool) {
    use crate::models::{CommitAvailability, RetryAvailability};
    let org = connected(&pool).await;
    imported(&pool, &org).await;
    checked(&pool, &org, 0, 0).await;
    let preview = JobPayload::HarvestApi {
        mode: ImportMode::DryRun,
        sync: SyncScope::Full,
    };
    let mut ids = Vec::new();
    for (key, status) in [("stopped", "failed"), ("ready", "succeeded")] {
        let id = jobs::enqueue_api(&pool, org.id, &preview, key, JobPolicy::default(), 0)
            .await
            .unwrap();
        sqlx::query!(
            "UPDATE horae_jobs SET status = $2, finished_at = now() WHERE id = $1",
            id,
            status
        )
        .execute(&pool)
        .await
        .unwrap();
        ids.push(id);
    }
    let availability = async || {
        let listed = jobs::list(&pool, org.id, 10, None).await.unwrap();
        let mut found = Vec::new();
        for id in &ids {
            let run = jobs::status(&pool, org.id, *id).await.unwrap().unwrap();
            assert!(listed.contains(&run), "{run:?}");
            found.push(run);
        }
        (found[0].retry_availability, found[1].commit_availability)
    };
    assert_eq!(
        availability().await,
        (RetryAvailability::Available, CommitAvailability::Available)
    );
    as_admin(&pool, &org, async |tx, actor| {
        enable(tx, actor, true, 300).await
    })
    .await
    .unwrap();
    let mirrored = (RetryAvailability::Mirrored, CommitAvailability::Mirrored);
    assert_eq!(availability().await, mirrored);
    as_admin(&pool, &org, async |tx, actor| pause(tx, actor).await)
        .await
        .unwrap();
    assert_eq!(availability().await, mirrored);

    let mut tx = pool.begin().await.unwrap();
    let error = jobs::commit_preview_in(&mut tx, org.id, ids[1], JobPolicy::default(), org.admin)
        .await
        .unwrap_err();
    assert!(
        matches!(
            error.downcast_ref(),
            Some(account_switch::ChangeError::Mirrored)
        ),
        "{error}"
    );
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
