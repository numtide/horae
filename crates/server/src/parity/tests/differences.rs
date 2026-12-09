//! What the parity page reads of a run: its findings by cause with the hours
//! and money at stake, a group's records, and whether the mirror can be
//! turned on.

use super::*;
use crate::models::harvest_parity::{
    ParityAmount, ParityCause, ParityGroup, ParityLink, ParityRecords, ParityValueKind,
};
use crate::ops::{Caller, OpError, harvest_parity};

fn usd(cents: i64) -> Vec<ParityAmount> {
    vec![ParityAmount {
        currency: "USD".into(),
        cents,
    }]
}

fn cause(layer: &str, entity: &str, class: &str, cause: &str) -> ParityCause {
    ParityCause {
        layer: layer.into(),
        entity: entity.into(),
        class: class.into(),
        cause: cause.into(),
    }
}

async fn groups(
    harness: &Harness,
    run: &ParityRunSummary,
) -> crate::models::harvest_parity::ParityDifferences {
    let mut conn = harness.pool.acquire().await.unwrap();
    crate::parity::differences::by_cause(&mut conn, harness.org, run)
        .await
        .unwrap()
}

async fn records(harness: &Harness, run: Uuid, group: &ParityCause) -> ParityRecords {
    let mut conn = harness.pool.acquire().await.unwrap();
    crate::parity::differences::records(&mut conn, harness.org, run, group, 0)
        .await
        .unwrap()
}

/// An import with an entry missing in Horae (16), one shorter there (11),
/// one at another rate (12) and one Harvest deleted (15).
async fn planted(pool: PgPool) -> Harness {
    let mut world = World::new();
    let missing = world.entries.iter_mut().find(|e| e["id"] == 16).unwrap();
    missing["user"]["name"] = json!("Sync User");
    missing["project"]["name"] = json!("Project");
    missing["task"]["name"] = json!("Task");
    let harness = Harness::import(pool, world).await;
    let pool = &harness.pool;
    let (missing, shorter, rated) = (
        harness.horae_entry(16).await,
        harness.horae_entry(11).await,
        harness.horae_entry(12).await,
    );
    sqlx::query!("DELETE FROM time_entries WHERE id = $1", missing)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE time_entries SET minutes = 75 WHERE id = $1",
        shorter
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE project_tasks SET rate_cents = 12000
          WHERE project_id = (SELECT project_id FROM time_entries WHERE id = $1)",
        rated
    )
    .execute(pool)
    .await
    .unwrap();
    harness.world().entries.retain(|e| e["id"] != 15);
    harness
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn differences_are_grouped_by_cause_and_ranked_by_what_is_at_stake(pool: PgPool) {
    let harness = planted(pool).await;
    let (first, _) = harness.run(ParityMonths::Nightly).await;
    let (run, _) = harness.run(ParityMonths::Nightly).await;
    let found = groups(&harness, &run).await;

    let summary: Vec<_> = found
        .groups
        .iter()
        .filter(|group| group.cause.layer == "records" && group.cause.entity == "time_entry")
        .map(|group| {
            (
                group.cause.class.as_str(),
                group.cause.cause.as_str(),
                group.records,
                group.impact.minutes,
                group.impact.amounts.clone(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("extra_in_horae", "", 1, 60, usd(10_000)),
            ("different", "minutes", 1, 15, usd(2_500)),
            ("missing_in_horae", "", 1, 15, usd(2_500)),
            // Half an hour at 100.00 against 120.00.
            ("different", "rate", 1, 0, usd(1_000)),
        ],
    );
    let layers: Vec<_> = found
        .groups
        .iter()
        .map(|g| g.cause.layer.as_str())
        .collect();
    assert!(
        layers
            .windows(2)
            .all(|pair| pair[0] == pair[1] || pair == ["records", "totals"]),
        "{layers:?}"
    );
    // The reports repeat the same hours and money: they are not added.
    assert_eq!(found.impact.minutes, 90);
    assert_eq!(found.impact.amounts, usd(16_000));
    let by_project: &ParityGroup = found
        .groups
        .iter()
        .find(|group| group.cause.entity == "report_project" && group.cause.class == "different")
        .unwrap();
    assert_eq!(by_project.cause.cause, "");
    assert!(by_project.impact.minutes > 0);
    // Seen twice, and since the first run.
    assert!(
        found
            .groups
            .iter()
            .all(|g| g.pending == 0 && g.confirmed > 0)
    );
    assert_eq!(by_project.since, first.started_at);
    assert_eq!(
        found.groups.iter().map(|g| g.confirmed).sum::<i64>(),
        i64::from(run.unexplained)
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_groups_records_have_names_values_and_links(pool: PgPool) {
    let harness = planted(pool).await;
    let (run, _) = harness.run(ParityMonths::Nightly).await;

    let shorter = cause("records", "time_entry", "different", "minutes");
    let page = records(&harness, run.id, &shorter).await;
    assert!(!page.more);
    let record = &page.records[0];
    assert_eq!(record.harvest_id, Some(11));
    assert_eq!(record.subject.person.as_deref(), Some("Sync User"));
    assert_eq!(record.subject.project.as_deref(), Some("Project"));
    assert_eq!(record.subject.date, Some(today()));
    assert_eq!(
        record.link,
        Some(ParityLink::TimeEntry {
            user_id: harness.org,
            date: today()
        })
    );
    let minutes = &record.fields[0];
    assert_eq!(minutes.kind, ParityValueKind::Minutes);
    assert_eq!(
        (minutes.harvest.as_str(), minutes.horae.as_str()),
        ("90", "75")
    );
    assert!(!record.confirmed);

    // A record Horae lacks keeps Harvest's names, and links nowhere.
    let missing = cause("records", "time_entry", "missing_in_horae", "");
    let record = &records(&harness, run.id, &missing).await.records[0];
    assert_eq!(record.subject.person.as_deref(), Some("Sync User"));
    assert_eq!(record.subject.task.as_deref(), Some("Task"));
    assert_eq!(record.subject.date, Some(today()));
    assert_eq!((record.link, record.minutes), (None, 15));

    // A report row names its group, links to it, and shows Harvest's sum of
    // its own entries, in minutes.
    let reports = cause("totals", "report_project", "different", "");
    let page = records(&harness, run.id, &reports).await;
    let record = page
        .records
        .iter()
        .find(|r| r.subject.project.as_deref() == Some("Project") && r.subject.month.is_some())
        .unwrap();
    assert!(matches!(record.link, Some(ParityLink::Project(_))));
    let hours = record.fields.iter().find(|f| f.field == "hours").unwrap();
    assert_eq!(hours.kind, ParityValueKind::Minutes);
    assert_eq!(hours.expected.as_deref(), Some(hours.harvest.as_str()));
    assert_ne!(hours.expected.as_deref(), Some(hours.horae.as_str()));
}

/// An entry moved to another project in Horae shows both projects by name.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn references_to_other_records_are_shown_by_name(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let (moved, target) = (harness.horae_entry(11).await, harness.horae_entry(12).await);
    sqlx::query!(
        "UPDATE time_entries SET project_id = (SELECT project_id FROM time_entries WHERE id = $2)
          WHERE id = $1",
        moved,
        target,
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    let (run, _) = harness.run(ParityMonths::Nightly).await;
    let group = cause("records", "time_entry", "different", "project");
    let record = &records(&harness, run.id, &group).await.records[0];
    let field = record.fields.iter().find(|f| f.field == "project").unwrap();
    assert_eq!(
        (field.harvest.as_str(), field.horae.as_str()),
        ("Project", "Second")
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_rule_explains_its_count_and_its_impact(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    {
        let mut world = harness.world();
        let rounded = world.invoices.iter_mut().find(|i| i["id"] == 901).unwrap();
        rounded["amount"] = num("100.01");
        rounded["due_amount"] = num("100.01");
        let late = world.entries.iter_mut().find(|e| e["id"] == 14).unwrap();
        late["hours"] = num("3");
        late["rounded_hours"] = num("3");
        late["updated_at"] = json!((Utc::now() + Duration::seconds(5)).to_rfc3339());
    }
    let (run, _) = harness.run(ParityMonths::Nightly).await;
    let found = groups(&harness, &run).await;
    assert!(found.groups.is_empty(), "{:#?}", found.groups);
    assert_eq!(found.impact, Default::default());
    let rule = |name: &str| found.explained.iter().find(|e| e.rule == name).unwrap();
    let rounding = rule("rounding");
    assert_eq!((rounding.records, rounding.not_compared), (1, false));
    let in_flight = rule("in_flight");
    assert_eq!((in_flight.records, in_flight.not_compared), (1, true));
    assert_eq!(in_flight.impact.minutes, 120);
    // Several reports show the changed entry; its time counts once.
    let stale = rule("stale");
    assert!(stale.records > 1);
    assert_eq!(stale.impact.minutes, 120);
    assert_eq!(stale.impact.amounts, usd(20_000));
    // What was not compared comes last.
    assert!(found.explained.is_sorted_by_key(|e| e.not_compared));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn replays_are_grouped_by_action_and_listed_one_by_one(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let refusal = [FieldDiff::new("outcome", "accepted", "refused")];
    for id in [11, 12] {
        stage(
            &harness.pool,
            harness.org,
            id,
            "refused",
            None,
            Some("conflict: no"),
            &refusal,
        )
        .await;
    }
    let (run, _) = harness.run(ParityMonths::Nightly).await;
    let found = groups(&harness, &run).await;
    let group = &found.groups[0];
    assert_eq!(
        group.cause,
        cause("operations", "time_entry", "refused", "update")
    );
    assert_eq!((group.records, group.confirmed), (2, 1));
    let page = records(&harness, run.id, &group.cause).await;
    let mut ids: Vec<_> = page.records.iter().map(|r| r.harvest_id).collect();
    ids.sort();
    assert_eq!(ids, [Some(11), Some(12)]);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_run_records_its_months_and_its_progress(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let (nightly, _) = harness.run(ParityMonths::Nightly).await;
    assert_eq!(nightly.months_mode, ParityMonths::Nightly);
    let (all, _) = harness.run(ParityMonths::All).await;
    assert_eq!(all.months_mode, ParityMonths::All);
    // Four reports a month, one a week, the uninvoiced one and the fees.
    let total = i32::try_from(all.months.len() * 4 + all.weeks.len() + 2).unwrap();
    assert_eq!((all.reports_read, all.reports_total), (total, Some(total)));
}

async fn mirror_ready(harness: &Harness) -> bool {
    let mut read = ops::begin_read(&harness.pool, Caller::session(harness.org, harness.org))
        .await
        .unwrap();
    harvest_parity::overview(&mut read.tx, &read.actor)
        .await
        .unwrap()
        .mirror_ready
}

async fn set_minutes(harness: &Harness, entry: Uuid, minutes: i32) {
    sqlx::query!(
        "UPDATE time_entries SET minutes = $2 WHERE id = $1",
        entry,
        minutes
    )
    .execute(&harness.pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn the_mirror_is_ready_after_a_clean_check_of_every_month(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    assert!(!mirror_ready(&harness).await);
    harness.run(ParityMonths::Nightly).await;
    assert!(!mirror_ready(&harness).await);
    harness.run(ParityMonths::All).await;
    assert!(mirror_ready(&harness).await);
    harness.run(ParityMonths::Nightly).await;
    assert!(mirror_ready(&harness).await);

    // Another import needs every month checked again.
    sqlx::query!(
        r#"INSERT INTO horae_jobs (id, org_id, kind, payload, status, started_at, finished_at)
           VALUES ($1, $2, 'harvest_api_import',
                   '{"version":1,"payload":{"kind":"HarvestApi","value":{"mode":"Commit","sync":"Incremental"}}}',
                   'succeeded', now(), now())"#,
        Uuid::now_v7(),
        harness.org,
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    assert!(!mirror_ready(&harness).await);
}

/// Time logged in Harvest while every month is checked is not compared, so
/// it does not hold the mirror back.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn time_logged_during_the_check_of_every_month_leaves_the_mirror_ready(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let after = json!((Utc::now() + Duration::seconds(5)).to_rfc3339());
    let mut late = entry(50, today(), "2", 6, "100");
    late["created_at"] = after.clone();
    late["updated_at"] = after;
    harness.world().during_run.push(late);
    let (all, findings) = harness.run(ParityMonths::All).await;
    assert!(findings.iter().any(|f| f.rule.as_deref() == Some("stale")));
    assert_eq!((all.unexplained, all.pending), (0, 0));
    assert!(mirror_ready(&harness).await);
}

/// A file import, even one that stopped halfway, changes Horae's side.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_file_import_that_ends_during_the_run_fails_it(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    // It ends after the run starts.
    sqlx::query!(
        r#"INSERT INTO horae_jobs (id, org_id, kind, payload, status, started_at, finished_at)
           VALUES ($1, $2, 'harvest_csv_import',
                   '{"version":1,"payload":{"kind":"HarvestCsv","value":{"mode":"Commit"}}}',
                   'cancelled', now(), now() + interval '1 hour')"#,
        Uuid::now_v7(),
        harness.org,
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    let error = run_at(&harness, harness.server.base.clone())
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("during the parity run"),
        "{error}"
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_run_harvest_refuses_marks_the_connection(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let refused = || Response {
        status: 401,
        headers: vec![],
        body: vec![],
    };
    let server = Server::start_with_me(refused(), move |_| refused());
    run_at(&harness, server.base.clone()).await.unwrap_err();
    let marked = sqlx::query_scalar!(
        r#"SELECT refused_at IS NOT NULL AS "marked!" FROM harvest_credentials WHERE org_id = $1"#,
        harness.org,
    )
    .fetch_one(&harness.pool)
    .await
    .unwrap();
    assert!(marked);
}

async fn run_at(harness: &Harness, base: url::Url) -> anyhow::Result<Uuid> {
    let payload = Payload {
        authority_id: harness.org,
        months: ParityMonths::All,
    };
    let http = ApiHttp::local(base);
    let job = Uuid::now_v7();
    run(&harness.pool, &config(), harness.org, job, payload, http).await
}

/// The run asks Harvest who it reads as, whatever the connection was said to be.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_run_as_a_manager_does_not_make_the_mirror_ready(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let world = harness.world.clone();
    let manager = Server::start_as(&["manager"], move |url| world.lock().unwrap().answer(url));
    let run_id = run_at(&harness, manager.base.clone()).await.unwrap();
    let run = store::runs(&harness.pool, harness.org, Some(run_id), None, 1)
        .await
        .unwrap()
        .remove(0);
    assert_eq!((run.unexplained, run.pending), (0, 0));
    assert!(!mirror_ready(&harness).await);
    harness.run(ParityMonths::All).await;
    assert!(mirror_ready(&harness).await);
}

/// A nightly run skips months, so a clean one says nothing about what a check
/// of every month found, nor about a difference an earlier night found.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_clean_night_does_not_make_the_mirror_ready(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let entry = harness.horae_entry(11).await;
    // The check of every month finds a first sighting.
    set_minutes(&harness, entry, 75).await;
    let (all, _) = harness.run(ParityMonths::All).await;
    assert_eq!(all.unexplained, 0);
    assert!(all.pending > 0);
    assert!(!mirror_ready(&harness).await);
    set_minutes(&harness, entry, 90).await;
    let (night, _) = harness.run(ParityMonths::Nightly).await;
    assert_eq!((night.unexplained, night.pending), (0, 0));
    assert!(!mirror_ready(&harness).await);
    harness.run(ParityMonths::All).await;
    assert!(mirror_ready(&harness).await);

    // A night that finds one stops it until every month is checked again.
    set_minutes(&harness, entry, 75).await;
    harness.run(ParityMonths::Nightly).await;
    assert!(!mirror_ready(&harness).await);
    set_minutes(&harness, entry, 90).await;
    harness.run(ParityMonths::Nightly).await;
    assert!(!mirror_ready(&harness).await);
}

/// An entry whose notes differed and whose hours now do too is a new
/// difference; one that stays is confirmed.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_difference_in_another_field_is_new(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    let entry = harness.horae_entry(11).await;
    sqlx::query!(
        "UPDATE time_entries SET notes = 'changed' WHERE id = $1",
        entry
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    harness.run(ParityMonths::Nightly).await;
    set_minutes(&harness, entry, 75).await;
    let hours = cause("records", "time_entry", "different", "minutes");
    let state = async || {
        let (run, _) = harness.run(ParityMonths::Nightly).await;
        let found = groups(&harness, &run).await;
        let group = found.groups.into_iter().find(|g| g.cause == hours).unwrap();
        (
            group.confirmed,
            group.pending,
            group.since == run.started_at,
        )
    };
    assert_eq!(state().await, (0, 1, true));
    assert_eq!(state().await, (1, 0, false));
    // The notes were there all along: without the hours they stay confirmed.
    set_minutes(&harness, entry, 90).await;
    let (run, _) = harness.run(ParityMonths::Nightly).await;
    assert_eq!((run.unexplained, run.pending), (1, 0));
}

/// With time rounded up to a quarter, 84 minutes in Harvest and 80 in Horae
/// both bill 90: the hours differ and the money does not. A missing entry is
/// worth what Harvest bills for it.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn amounts_are_compared_after_rounding_on_both_sides(pool: PgPool) {
    let mut world = World::new();
    for (id, hours, rounded) in [(11, "1.4", "1.5"), (16, "0.2", "0.25")] {
        let entry = world.entries.iter_mut().find(|e| e["id"] == id).unwrap();
        entry["hours"] = num(hours);
        entry["rounded_hours"] = num(rounded);
    }
    let harness = Harness::import(pool, world).await;
    sqlx::query!(
        "UPDATE organizations SET round_minutes = 15, round_dir = 'up' WHERE id = $1",
        harness.org
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    set_minutes(&harness, harness.horae_entry(11).await, 80).await;
    let missing = harness.horae_entry(16).await;
    sqlx::query!("DELETE FROM time_entries WHERE id = $1", missing)
        .execute(&harness.pool)
        .await
        .unwrap();
    let (run, _) = harness.run(ParityMonths::Nightly).await;
    let found = groups(&harness, &run).await;
    let impact = |class: &str, name: &str| {
        let wanted = cause("records", "time_entry", class, name);
        let group = found.groups.iter().find(|g| g.cause == wanted).unwrap();
        (group.impact.minutes, group.impact.amounts.clone())
    };
    assert_eq!(impact("different", "minutes"), (4, Vec::new()));
    assert_eq!(impact("missing_in_horae", ""), (12, usd(2_500)));
}

/// A fee counts the gap between the fees, and amounts in two currencies are
/// kept apart.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_fee_counts_whole_and_currencies_are_kept_apart(pool: PgPool) {
    let harness = planted(pool).await;
    fixed_fee(&mut harness.world(), 8, "500");
    let (run, _) = harness.run(ParityMonths::Nightly).await;
    let found = groups(&harness, &run).await;
    let fee = cause("records", "project", "different", "fixed_fee");
    let group = found.groups.iter().find(|g| g.cause == fee).unwrap();
    assert_eq!(group.impact.amounts, usd(50_000));
    sqlx::query!(
        "UPDATE harvest_parity_findings SET currency = 'EUR' WHERE run_id = $1 AND cause = 'fixed_fee'",
        run.id
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    let found = groups(&harness, &run).await;
    let eur = ParityAmount {
        currency: "EUR".into(),
        cents: 50_000,
    };
    assert_eq!(found.impact.amounts, [vec![eur], usd(16_000)].concat());
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_large_group_is_read_a_page_at_a_time(pool: PgPool) {
    let mut world = World::new();
    for id in 100..160 {
        world.entries.push(entry(id, today(), "0.25", 2, "100"));
    }
    let harness = Harness::import(pool, world).await;
    sqlx::query!(
        "DELETE FROM time_entries WHERE id IN (SELECT horae_id FROM harvest_import_map
          WHERE org_id = $1 AND harvest_entity_type = 'time_entry' AND harvest_import_id >= 100)",
        harness.org
    )
    .execute(&harness.pool)
    .await
    .unwrap();
    let (run, _) = harness.run(ParityMonths::Nightly).await;
    let missing = cause("records", "time_entry", "missing_in_horae", "");
    let mut conn = harness.pool.acquire().await.unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for (offset, length, more) in [(0, 50, true), (50, 10, false)] {
        let page =
            crate::parity::differences::records(&mut conn, harness.org, run.id, &missing, offset)
                .await
                .unwrap();
        assert_eq!((page.records.len(), page.more), (length, more));
        seen.extend(page.records.into_iter().map(|record| record.harvest_id));
    }
    assert_eq!(seen.len(), 60);
}

/// A client Horae does not have still has a name in the totals it lacks, and
/// its uninvoiced hours and amount are counted once each.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn totals_horae_lacks_are_named_by_harvest(pool: PgPool) {
    let harness = Harness::import(pool, World::new()).await;
    {
        let mut world = harness.world();
        let mut client = world.clients[0].clone();
        client["id"] = json!(70);
        client["name"] = json!("Newcomer");
        world.clients.push(client);
        let mut added = project(71, "Launch", "Tasks");
        added["client"] = json!({"id": 70});
        world.projects.push(added);
        let mut worked = entry(300, today(), "2", 71, "100");
        worked["client"] = json!({"id": 70});
        world.entries.push(worked);
    }
    let (run, _) = harness.run(ParityMonths::Nightly).await;
    let totals = cause("totals", "report_client", "missing_in_horae", "");
    let record = &records(&harness, run.id, &totals).await.records[0];
    assert_eq!(record.subject.client.as_deref(), Some("Newcomer"));
    let found = groups(&harness, &run).await;
    let mut uninvoiced: Vec<_> = found
        .groups
        .iter()
        .filter(|g| g.cause.entity == "uninvoiced" && g.cause.class == "missing_in_horae")
        .map(|g| (g.cause.cause.as_str(), g.records))
        .collect();
    uninvoiced.sort();
    assert_eq!(
        uninvoiced,
        [("uninvoiced_amount", 1), ("uninvoiced_minutes", 1)]
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn only_administrators_read_differences(pool: PgPool) {
    use horae_core::permissions::catalog::BuiltInProfile;
    let admin = crate::testing::seed(&pool, BuiltInProfile::Administrator).await;
    let member = crate::testing::add_person(&pool, &admin, BuiltInProfile::Member).await;
    let mut read = ops::begin_read(&pool, Caller::session(member.org_id, member.user_id))
        .await
        .unwrap();
    let group = cause("records", "time_entry", "different", "minutes");
    let run = Uuid::now_v7();
    assert!(matches!(
        harvest_parity::differences(&mut read.tx, &read.actor, run).await,
        Err(OpError::Forbidden(_))
    ));
    assert!(matches!(
        harvest_parity::records(&mut read.tx, &read.actor, run, &group, 0).await,
        Err(OpError::Forbidden(_))
    ));
    let mut read = ops::begin_read(&pool, Caller::session(admin.org_id, admin.user_id))
        .await
        .unwrap();
    assert!(matches!(
        harvest_parity::differences(&mut read.tx, &read.actor, run).await,
        Err(OpError::NotFound(_))
    ));
    assert!(matches!(
        harvest_parity::records(&mut read.tx, &read.actor, run, &group, 0).await,
        Err(OpError::NotFound(_))
    ));
}
