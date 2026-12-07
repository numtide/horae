//! Read only while mirrored (FR-020, FR-021, FR-023): every guarded operation
//! refuses a record that came from Harvest and a new record of a mirrored
//! kind while the mirror is on or paused, and nothing else.

use chrono::NaiveDate;
use horae_core::permissions::catalog::BuiltInProfile;
use horae_core::permissions::rates::RateEdit;
use horae_core::types::{EntryState, InvoiceStatus};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use super::*;
use crate::importers::harvest::mirror::READ_ONLY;
use crate::models::client::{
    ClientBillingSnapshot, ClientProfile, ClientProfileEdit, ClientRateChange,
};
use crate::models::invoice::InvoiceDraftSave;
use crate::models::project_creation::{ProjectEditRequest, ProjectTaskInput, TaskSource};
use crate::models::scoped_time::{TimesheetCommand, TimesheetEntryInput, TimesheetWriteContext};
use crate::models::task::TaskRateEdit;
use crate::models::user::{Activation, NewPerson};
use crate::ops::projects::task_actions;
use crate::ops::projects::task_writes::{self, TaskDetails};
use crate::ops::{self, Caller, begin, clients, invoices, people, projects};
use crate::testing::{SeedIds, seed};

struct Fixture {
    ids: SeedIds,
    entry: Uuid,
    invoice: Uuid,
}

async fn fixture(pool: &PgPool) -> Fixture {
    let ids = seed(pool, BuiltInProfile::Administrator).await;
    // The administrator tracks the seeded pair, so time writes reach the guard
    // rather than stopping at tracking.
    sqlx::query!(
        "INSERT INTO project_tasks (project_id, task_id, billable) VALUES ($1, $2, true)",
        ids.project_id,
        ids.task_id
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO assignments (id, project_id, user_id) VALUES ($1, $2, $3)",
        Uuid::now_v7(),
        ids.project_id,
        ids.user_id
    )
    .execute(pool)
    .await
    .unwrap();
    let entry = crate::testing::time_entry(pool, &ids, EntryState::Open).await;
    let invoice = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO invoices (id, org_id, client_id, number, status, issued_on, due_on, currency,
                               total_cents, discount_cents, tax1_cents, tax2_cents, subject)
         VALUES ($1, $2, $3, 'I-1', 'draft', '2026-09-07', '2026-09-07', 'EUR', 0, 0, 0, 0, '')",
        invoice,
        ids.org_id,
        ids.client_id,
    )
    .execute(pool)
    .await
    .unwrap();
    Fixture {
        ids,
        entry,
        invoice,
    }
}

async fn set_mirror(pool: &PgPool, fixture: &Fixture, state: &str) {
    let reason = (state == "paused").then_some("administrator");
    sqlx::query!(
        "INSERT INTO harvest_mirrors (id, org_id, state, pause_reason, authority_id, enabled_at)
         VALUES ($1, $2, $3, $4, $5, now())
         ON CONFLICT (org_id) DO UPDATE SET state = $3, pause_reason = $4",
        Uuid::now_v7(),
        fixture.ids.org_id,
        state,
        reason,
        fixture.ids.user_id,
    )
    .execute(pool)
    .await
    .unwrap();
}

/// Gives every seeded record Harvest provenance, as an import does.
async fn from_harvest(pool: &PgPool, fixture: &Fixture) {
    let ids = &fixture.ids;
    let records = [
        ("client", ids.client_id),
        ("project", ids.project_id),
        ("task", ids.task_id),
        ("person", ids.user_id),
        ("time_entry", fixture.entry),
        ("invoice", fixture.invoice),
    ];
    for (harvest_id, (entity, id)) in (1_i64..).zip(records) {
        sqlx::query!(
            "INSERT INTO harvest_import_map (org_id, harvest_entity_type, harvest_import_id, horae_id)
             VALUES ($1, $2::text::harvest_entity_type, $3, $4)",
            ids.org_id,
            entity,
            harvest_id,
            id,
        )
        .execute(pool)
        .await
        .unwrap();
    }
}

fn read_only<T>(result: &Result<T, OpError>) -> bool {
    matches!(result, Err(error) if error.detail().and_then(|detail| detail.reason) == Some(READ_ONLY))
}

/// Runs `op` as the seeded administrator and rolls it back, so each
/// operation sees the fixture as it was.
async fn refused<T>(
    pool: &PgPool,
    ids: &SeedIds,
    op: impl AsyncFnOnce(&mut Tx, &Actor) -> Result<T, OpError>,
) -> bool {
    let mut write = begin(pool, Caller::session(ids.org_id, ids.user_id))
        .await
        .unwrap();
    let result = op(&mut write.tx, &write.actor).await;
    read_only(&result)
}

fn entry_input(ids: &SeedIds) -> TimesheetEntryInput {
    TimesheetEntryInput {
        project_id: ids.project_id,
        task_id: ids.task_id,
        spent_date: NaiveDate::from_ymd_opt(2026, 9, 8).unwrap(),
        minutes: 30,
        notes: None,
        billable: true,
        start_minute: None,
    }
}

fn context(actor: &Actor) -> TimesheetWriteContext {
    TimesheetWriteContext {
        expected_requester: actor.requester(),
        subject_id: actor.id(),
    }
}

fn task_details() -> TaskDetails {
    TaskDetails {
        name: "Review".into(),
        billable_default: true,
        is_default: false,
        rate: TaskRateEdit::Preserve {},
    }
}

/// Whether each guarded operation answered with the read-only refusal.
async fn refusals(pool: &PgPool, fixture: &Fixture) -> Vec<(&'static str, bool)> {
    let ids = &fixture.ids;
    let (client, project, task, person) = (ids.client_id, ids.project_id, ids.task_id, ids.user_id);
    let (entry, invoice) = (fixture.entry, fixture.invoice);
    let profile = ClientProfile {
        name: "Renamed".into(),
        currency: "EUR".into(),
        address: None,
        tax_id: None,
    };
    let edit = ClientProfileEdit {
        profile: profile.clone(),
        rate_change: ClientRateChange::Keep,
        original: ClientBillingSnapshot {
            currency: "EUR".into(),
            default_rate_cents: None,
        },
    };
    let command = |command: TimesheetCommand| {
        async move |tx: &mut Tx, actor: &Actor| {
            ops::time::apply(tx, actor, &context(actor), command).await
        }
    };
    vec![
        (
            "clients::create",
            refused(pool, ids, async |tx, actor| {
                clients::create(tx, actor, &profile, "").await
            })
            .await,
        ),
        (
            "clients::update",
            refused(pool, ids, async |tx, actor| {
                clients::update(tx, actor, client, &edit).await
            })
            .await,
        ),
        (
            "clients::set_active",
            refused(pool, ids, async |tx, actor| {
                clients::set_active(tx, actor, client, false).await
            })
            .await,
        ),
        (
            "projects::set_active",
            refused(pool, ids, async |tx, actor| {
                projects::set_active(tx, actor, &[project], false, None).await
            })
            .await,
        ),
        (
            "projects::editor::save",
            refused(pool, ids, async |tx, actor| {
                let before = projects::editor::load(tx, actor, project).await?;
                let request = ProjectEditRequest {
                    id: Uuid::now_v7(),
                    project_id: project,
                    expected_revision: before.revision,
                    expected_requester: Some(actor.requester()),
                    managers: None,
                    form: before.form,
                    unchanged: Vec::new(),
                    task_activity: Vec::new(),
                };
                projects::editor::save(tx, actor, &request, false).await
            })
            .await,
        ),
        (
            "projects::creation::finalize",
            refused(pool, ids, async |tx, actor| {
                let form = projects::editor::load(tx, actor, project).await?.form;
                projects::creation::finalize(tx, actor, Uuid::now_v7(), 1, &form, false).await
            })
            .await,
        ),
        (
            "task_writes::create",
            refused(pool, ids, async |tx, actor| {
                task_writes::create(tx, actor, actor.requester(), &task_details()).await
            })
            .await,
        ),
        (
            "task_writes::update",
            refused(pool, ids, async |tx, actor| {
                task_writes::update(tx, actor, actor.requester(), task, &task_details()).await
            })
            .await,
        ),
        (
            "task_writes::set_active",
            refused(pool, ids, async |tx, actor| {
                task_writes::set_active(tx, actor, actor.requester(), task, false).await
            })
            .await,
        ),
        (
            "task_actions::delete",
            refused(pool, ids, async |tx, actor| {
                task_actions::delete(tx, actor, actor.requester(), task).await
            })
            .await,
        ),
        (
            "task_actions::add_to_all_projects",
            refused(pool, ids, async |tx, actor| {
                task_actions::add_to_all_projects(tx, actor, actor.requester(), task).await
            })
            .await,
        ),
        (
            "task_actions::archive_or_delete",
            refused(pool, ids, async |tx, actor| {
                task_actions::archive_or_delete(tx, actor, actor.requester(), &[], &[task]).await
            })
            .await,
        ),
        (
            "people::add",
            refused(pool, ids, async |tx, actor| {
                let person = NewPerson {
                    email: "new@example.com".into(),
                    name: "New".into(),
                };
                people::add(
                    tx,
                    actor,
                    &[person],
                    BuiltInProfile::Member,
                    Activation::Active,
                    people::Existing::Refuse,
                )
                .await
            })
            .await,
        ),
        (
            "people::rates::update",
            refused(pool, ids, async |tx, actor| {
                people::rates::update(
                    tx,
                    actor,
                    person,
                    actor.requester(),
                    "EUR",
                    RateEdit::Set(100),
                    RateEdit::Unchanged,
                )
                .await
            })
            .await,
        ),
        (
            "time create",
            refused(
                pool,
                ids,
                command(TimesheetCommand::Create {
                    entry: entry_input(ids),
                }),
            )
            .await,
        ),
        (
            "time update",
            refused(
                pool,
                ids,
                command(TimesheetCommand::Update {
                    entry_id: entry,
                    entry: entry_input(ids),
                }),
            )
            .await,
        ),
        (
            "time delete",
            refused(
                pool,
                ids,
                command(TimesheetCommand::Delete {
                    entry_ids: vec![entry],
                }),
            )
            .await,
        ),
        (
            "time start",
            refused(
                pool,
                ids,
                command(TimesheetCommand::StartTimer {
                    project_id: project,
                    task_id: task,
                    notes: None,
                }),
            )
            .await,
        ),
        (
            "time restart",
            refused(
                pool,
                ids,
                command(TimesheetCommand::RestartTimer { entry_id: entry }),
            )
            .await,
        ),
        (
            "time reschedule",
            refused(
                pool,
                ids,
                command(TimesheetCommand::Reschedule {
                    entry_id: entry,
                    spent_date: NaiveDate::from_ymd_opt(2026, 9, 8).unwrap(),
                    start_minute: 540,
                    minutes: 60,
                }),
            )
            .await,
        ),
        (
            "time reorder",
            refused(
                pool,
                ids,
                command(TimesheetCommand::Reorder {
                    spent_date: NaiveDate::from_ymd_opt(2026, 9, 7).unwrap(),
                    entry_ids: vec![entry],
                }),
            )
            .await,
        ),
        (
            "profile::update",
            refused(pool, ids, async |tx, actor| {
                ops::profile::update(tx, actor, "Renamed Admin", None).await
            })
            .await,
        ),
        (
            "time::start_timer",
            refused(pool, ids, async |tx, actor| {
                ops::time::start_timer(tx, actor, project, task, None).await
            })
            .await,
        ),
        (
            "time::stop_timer",
            refused(pool, ids, async |tx, actor| {
                ops::time::stop_timer(tx, actor, entry).await
            })
            .await,
        ),
        (
            "approvals::submit_week",
            refused(pool, ids, async |tx, actor| {
                ops::approvals::submit_week(
                    tx,
                    actor,
                    NaiveDate::from_ymd_opt(2026, 9, 7).unwrap(),
                    &context(actor),
                )
                .await
            })
            .await,
        ),
        (
            "approvals::approve",
            refused(pool, ids, async |tx, actor| {
                ops::approvals::approve(tx, actor, &[Uuid::now_v7()]).await
            })
            .await,
        ),
        (
            "approvals::reopen",
            refused(pool, ids, async |tx, actor| {
                ops::approvals::reopen(tx, actor, Uuid::now_v7()).await
            })
            .await,
        ),
        (
            "invoices::set_status",
            refused(pool, ids, async |tx, actor| {
                invoices::set_status(tx, actor, invoice, InvoiceStatus::Sent).await
            })
            .await,
        ),
        (
            "invoices::editing::save",
            refused(pool, ids, async |tx, actor| {
                let editor = invoices::editing::load(tx, actor, invoice).await?;
                let request = InvoiceDraftSave {
                    request_id: Uuid::now_v7(),
                    edit: editor.edit,
                    review: editor.review,
                    confirmed_excess: Vec::new(),
                };
                invoices::editing::save(tx, actor, invoice, &request).await
            })
            .await,
        ),
        (
            "invoices::generate",
            refused(pool, ids, async |tx, actor| {
                let day = NaiveDate::from_ymd_opt(2026, 9, 7).unwrap();
                invoices::generate(
                    tx,
                    actor,
                    invoices::Generation {
                        client_id: client,
                        period: (day, day),
                        project_ids: None,
                        overrides: None,
                        request: None,
                    },
                )
                .await
            })
            .await,
        ),
    ]
}

/// The operations that create a record rather than change one.
const CREATIONS: [&str; 10] = [
    "clients::create",
    "projects::creation::finalize",
    "task_writes::create",
    "people::add",
    "time create",
    "time start",
    "time restart",
    "time::start_timer",
    "approvals::submit_week",
    "invoices::generate",
];

fn not_refused(refusals: &[(&'static str, bool)]) -> Vec<&'static str> {
    refusals
        .iter()
        .filter(|(_, refused)| !refused)
        .map(|(name, _)| *name)
        .collect()
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn every_guarded_operation_refuses_a_mirrored_record(pool: PgPool) {
    let fixture = fixture(&pool).await;
    from_harvest(&pool, &fixture).await;
    for state in ["on", "paused"] {
        set_mirror(&pool, &fixture, state).await;
        let refusals = refusals(&pool, &fixture).await;
        assert_eq!(not_refused(&refusals), Vec::<&str>::new(), "mirror {state}");
    }
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn records_horae_made_stay_editable_but_new_ones_are_refused(pool: PgPool) {
    let fixture = fixture(&pool).await;
    set_mirror(&pool, &fixture, "on").await;
    let mut answered: Vec<_> = refusals(&pool, &fixture)
        .await
        .into_iter()
        .filter(|(_, refused)| *refused)
        .map(|(name, _)| name)
        .collect();
    // Approving and reopening change approval states, which follow Harvest's
    // entries whoever made them.
    let mut expected = CREATIONS.to_vec();
    expected.extend(["approvals::approve", "approvals::reopen"]);
    expected.sort_unstable();
    answered.sort_unstable();
    assert_eq!(answered, expected);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn nothing_is_refused_with_the_mirror_off(pool: PgPool) {
    let fixture = fixture(&pool).await;
    from_harvest(&pool, &fixture).await;
    let never_on = refusals(&pool, &fixture).await;
    assert_eq!(
        never_on.iter().filter(|(_, refused)| *refused).count(),
        0,
        "{never_on:?}"
    );
    set_mirror(&pool, &fixture, "off").await;
    let turned_off = refusals(&pool, &fixture).await;
    assert_eq!(
        turned_off.iter().filter(|(_, refused)| *refused).count(),
        0,
        "{turned_off:?}"
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn what_horae_owns_stays_editable(pool: PgPool) {
    let fixture = fixture(&pool).await;
    from_harvest(&pool, &fixture).await;
    set_mirror(&pool, &fixture, "on").await;
    let ids = &fixture.ids;
    let other = crate::testing::add_person(&pool, ids, BuiltInProfile::Member).await;
    sqlx::query!(
        "INSERT INTO harvest_import_map (org_id, harvest_entity_type, harvest_import_id, horae_id)
         VALUES ($1, 'person', 99, $2)",
        ids.org_id,
        other.user_id,
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut write = begin(&pool, Caller::session(ids.org_id, ids.user_id))
        .await
        .unwrap();
    // A person's active flag is settled in Horae (the status page lists it).
    people::set_active(&mut write.tx, &write.actor, other.user_id, false)
        .await
        .unwrap();
    // The name follows Harvest; the time zone is the person's own.
    let name = sqlx::query_scalar!("SELECT name FROM users WHERE id = $1", ids.user_id)
        .fetch_one(&mut *write.tx)
        .await
        .unwrap();
    ops::profile::update(&mut write.tx, &write.actor, &name, Some("Europe/Madrid"))
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn the_shadow_replay_runs_a_guarded_operation_and_leaves_nothing(pool: PgPool) {
    let fixture = fixture(&pool).await;
    from_harvest(&pool, &fixture).await;
    set_mirror(&pool, &fixture, "on").await;
    let ids = &fixture.ids;
    let caller = Caller::session(ids.org_id, ids.user_id);
    let mut replay = ops::begin_replay(&pool, caller, ops::ReplayAccount::AsStored)
        .await
        .unwrap();
    let (tx, actor) = replay.parts();
    task_writes::set_active(tx, actor, actor.requester(), ids.task_id, false)
        .await
        .unwrap();
    replay.finish().await;
    let active = sqlx::query_scalar!("SELECT active FROM tasks WHERE id = $1", ids.task_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(active, "the replay rolled back");
    let refused = refused(&pool, ids, async |tx, actor| {
        task_writes::set_active(tx, actor, actor.requester(), ids.task_id, false).await
    })
    .await;
    assert!(refused);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_horae_task_cannot_be_added_to_a_mirrored_project(pool: PgPool) {
    let fixture = fixture(&pool).await;
    let ids = &fixture.ids;
    sqlx::query!(
        "INSERT INTO harvest_import_map (org_id, harvest_entity_type, harvest_import_id, horae_id)
         VALUES ($1, 'project', 1, $2)",
        ids.org_id,
        ids.project_id,
    )
    .execute(&pool)
    .await
    .unwrap();
    set_mirror(&pool, &fixture, "on").await;
    let answer = refused(&pool, ids, async |tx, actor| {
        task_actions::add_to_all_projects(tx, actor, actor.requester(), ids.task_id).await
    })
    .await;
    assert!(answer);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn the_project_editor_cannot_add_a_new_catalog_task(pool: PgPool) {
    // The project is Horae's own, so only the new task is refused.
    let fixture = fixture(&pool).await;
    set_mirror(&pool, &fixture, "on").await;
    let project = fixture.ids.project_id;
    let ids = &fixture.ids;
    let mut write = begin(&pool, Caller::session(ids.org_id, ids.user_id))
        .await
        .unwrap();
    let save = async |tx: &mut Tx, actor: &Actor| {
        let before = projects::editor::load(tx, actor, project).await?;
        let mut form = before.form;
        form.tasks.push(ProjectTaskInput::added(
            TaskSource::New {
                name: "Brand new task".into(),
            },
            true,
        ));
        let request = ProjectEditRequest {
            id: Uuid::now_v7(),
            project_id: project,
            expected_revision: before.revision,
            expected_requester: Some(actor.requester()),
            managers: before
                .access
                .as_ref()
                .map(|access| (&access.managers).into()),
            form,
            unchanged: Vec::new(),
            task_activity: Vec::new(),
        };
        projects::editor::save(tx, actor, &request, false).await
    };
    let answer = save(&mut write.tx, &write.actor).await;
    assert!(read_only(&answer), "{:?}", answer.err());
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn voiding_a_horae_invoice_cannot_reopen_mirrored_entries(pool: PgPool) {
    let fixture = fixture(&pool).await;
    let ids = &fixture.ids;
    sqlx::query!(
        "INSERT INTO harvest_import_map (org_id, harvest_entity_type, harvest_import_id, horae_id)
         VALUES ($1, 'time_entry', 1, $2)",
        ids.org_id,
        fixture.entry,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE time_entries SET invoice_id = $2, state = 'invoiced' WHERE id = $1",
        fixture.entry,
        fixture.invoice,
    )
    .execute(&pool)
    .await
    .unwrap();
    set_mirror(&pool, &fixture, "on").await;
    let invoice = fixture.invoice;
    let answered = refused(&pool, ids, async |tx, actor| {
        invoices::set_status(tx, actor, invoice, InvoiceStatus::Void).await
    })
    .await;
    assert!(answered);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_session_level_replay_setting_does_not_disable_the_guard(pool: PgPool) {
    let fixture = fixture(&pool).await;
    set_mirror(&pool, &fixture, "on").await;
    let org = fixture.ids.org_id;
    let single = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    // Set for the session, as a stray `SET horae.replay` would: neither the
    // old flag nor a replay's own transaction id lets a later one through.
    for leak in [
        "SELECT set_config('horae.replay', 'on', false)",
        "SELECT set_config('horae.replay', txid_current()::text, false)",
    ] {
        let mut leaked = single.begin().await.unwrap();
        sqlx::raw_sql(leak).execute(&mut *leaked).await.unwrap();
        leaked.commit().await.unwrap();
        let mut next = single.begin().await.unwrap();
        let answer = mirror::guard(&mut next, org, MirrorEntity::Client, None).await;
        assert!(read_only(&answer), "{leak}: {answer:?}");
    }
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_replay_is_let_through_and_its_flag_ends_with_its_transaction(pool: PgPool) {
    let fixture = fixture(&pool).await;
    from_harvest(&pool, &fixture).await;
    set_mirror(&pool, &fixture, "on").await;
    let org = fixture.ids.org_id;
    // One connection, so the second transaction reuses the replay's.
    let single = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    // A replay rolls back; a commit must end the setting just the same.
    for commit in [false, true] {
        let mut replay = single.begin().await.unwrap();
        mirror::begin_replay_in(&mut replay).await.unwrap();
        mirror::guard(&mut replay, org, MirrorEntity::Client, None)
            .await
            .unwrap();
        if commit {
            replay.commit().await.unwrap();
        } else {
            replay.rollback().await.unwrap();
        }
        let mut next = single.begin().await.unwrap();
        let answer = mirror::guard(&mut next, org, MirrorEntity::Client, None).await;
        assert!(read_only(&answer), "commit {commit}: {answer:?}");
        next.rollback().await.unwrap();
    }
}
