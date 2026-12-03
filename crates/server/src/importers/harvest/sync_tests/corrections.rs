//! Harvest corrections (negative hours) netted into the entry they correct.

use super::super::api_source::http::{
    ApiHttp,
    test_server::{Response, Server},
};
use super::invoices::{invoice, num};
use super::*;
use crate::jobs;
use horae_core::importers::harvest::types::EntryErrorKind;
use horae_core::types::EntryState;

/// A Harvest entry on 2026-01-01 of the catalog's project, task and person.
fn entry(id: i64, hours: &str, notes: &str, updated: u32) -> serde_json::Value {
    json!({"id": id, "spent_date": "2026-01-01", "hours": num(hours), "notes": notes,
           "project": {"id": 2}, "task": {"id": 3}, "user": {"id": 4},
           "updated_at": day(updated)})
}

fn billed(mut entry: serde_json::Value) -> serde_json::Value {
    entry["is_billed"] = json!(true);
    entry["invoice"] = json!({"id": 100, "number": "1001"});
    entry
}

fn world(entries: &[serde_json::Value]) -> HarvestData {
    let mut data = valid_data();
    data.time_entries = serde_json::from_value(json!(entries)).unwrap();
    data
}

/// An inline run, Harvest's entries in pages of `per_page`.
async fn inline(
    pool: &PgPool,
    org: Uuid,
    mode: ImportMode,
    data: &HarvestData,
    per_page: usize,
) -> ImportReport {
    let connection = lock_import(pool, org).await.unwrap();
    let mut catalog = data.clone();
    let entries = std::mem::take(&mut catalog.time_entries);
    streaming::run(
        connection,
        org,
        "USD",
        mode,
        day(20),
        (false, false),
        move |pages| {
            pages.blocking_send(streaming::Page::Catalog(catalog))?;
            for page in entries.chunks(per_page) {
                pages.blocking_send(streaming::Page::Entries(page.to_vec()))?;
            }
            Ok(())
        },
        None,
    )
    .await
    .unwrap()
}

/// A durable job, Harvest listing one entry per page.
async fn durable(pool: &PgPool, org: Uuid, entries: Vec<serde_json::Value>) -> ImportReport {
    jobs::enqueue(
        pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode: ImportMode::Commit,
            sync: SyncScope::Full,
        },
        &Uuid::now_v7().to_string(),
        crate::config::JobPolicy { max_attempts: 1 },
    )
    .await
    .unwrap();
    let server = Server::start(move |url| {
        let collection = url.path().rsplit('/').next().unwrap();
        let mut next = None;
        let items = match collection {
            "clients" => json!([{"id":1,"name":"Client","currency":"USD"}]),
            "projects" => json!([{"id":2,"name":"Project","client":{"id":1}}]),
            "tasks" => json!([{"id":3,"name":"Task"}]),
            "users" => json!([{"id":4,"email":"known@example.com"}]),
            "task_assignments" | "user_assignments" | "invoices" => json!([]),
            "time_entries" => {
                let page: usize = url
                    .query_pairs()
                    .find(|(key, _)| key == "cursor")
                    .map_or(0, |(_, value)| value.parse().unwrap());
                if page + 1 < entries.len() {
                    let mut url = url.clone();
                    url.query_pairs_mut()
                        .clear()
                        .append_pair("cursor", &(page + 1).to_string());
                    next = Some(url.to_string());
                }
                json!([entries[page]])
            }
            _ => panic!("unexpected collection {collection}"),
        };
        Response::json(json!({collection:items,"links":{"next":next}}))
    });
    let mut report = None;
    let (lease, stop) = jobs::claim_lease_for_test(pool).await;
    jobs::run_claimed(pool, &lease, stop, async {
        let imported = run_api_import_with_http(
            pool,
            org,
            "USD",
            &HarvestConfig::for_tests(KEY),
            ImportMode::Commit,
            SyncScope::Full,
            ApiHttp::local(server.base.clone()),
            Some(&lease),
        )
        .await?;
        let result = job_report(&imported);
        report = Some(imported);
        result
    })
    .await
    .unwrap();
    report.expect("the job ran")
}

/// Every entry's minutes, oldest first.
async fn minutes(pool: &PgPool, org: Uuid) -> Vec<i32> {
    sqlx::query_scalar!(
        "SELECT minutes FROM time_entries WHERE org_id = $1 ORDER BY id",
        org
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Each Harvest entry's Horae entry and correction minutes.
async fn mapped(pool: &PgPool, org: Uuid) -> Vec<(i64, Uuid, Option<i32>)> {
    sqlx::query!(
        "SELECT harvest_import_id, horae_id, correction_minutes FROM harvest_import_map
          WHERE org_id = $1 AND harvest_entity_type = 'time_entry' ORDER BY 1",
        org
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.harvest_import_id, row.horae_id, row.correction_minutes))
    .collect()
}

fn errors(report: &ImportReport) -> Vec<(&str, Option<EntryErrorKind>)> {
    report
        .row_errors
        .iter()
        .map(|error| (error.reason.as_str(), error.entry_kind))
        .collect()
}

fn counts(report: &ImportReport) -> (u64, u64, u64) {
    let entries = &report.summary.time_entries;
    (entries.created, entries.updated, entries.skipped)
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_correction_nets_into_its_original(pool: PgPool) {
    let org = setup(&pool).await;
    let data = world(&[entry(10, "3", "Work", 3), entry(11, "-1", "Work", 4)]);
    let preview = inline(&pool, org, ImportMode::DryRun, &data, 100).await;
    assert_eq!(errors(&preview), []);
    assert_eq!(counts(&preview), (1, 1, 0));
    assert_eq!(minutes(&pool, org).await, Vec::<i32>::new());

    let commit = inline(&pool, org, ImportMode::Commit, &data, 100).await;
    assert_eq!(errors(&commit), []);
    assert_eq!(counts(&commit), (1, 1, 0));
    assert_eq!(minutes(&pool, org).await, [120]);
    let map = mapped(&pool, org).await;
    assert_eq!(
        map.iter().map(|(id, _, c)| (*id, *c)).collect::<Vec<_>>(),
        [(10, None), (11, Some(-60))]
    );
    assert_eq!(map[0].1, map[1].1, "both map to one entry");

    let again = inline(&pool, org, ImportMode::Commit, &data, 100).await;
    assert_eq!(errors(&again), []);
    assert_eq!(counts(&again), (0, 0, 2));
    assert_eq!(minutes(&pool, org).await, [120]);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_duplicate_cancelled_in_full_keeps_its_entry_at_zero(pool: PgPool) {
    let org = setup(&pool).await;
    let data = world(&[entry(10, "6", "Review", 3), entry(11, "-6", "Review", 4)]);
    let report = inline(&pool, org, ImportMode::Commit, &data, 100).await;
    assert_eq!(errors(&report), []);
    assert_eq!(minutes(&pool, org).await, [0]);
}

/// Harvest may list the correction first, on an earlier page.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_correction_before_its_original_still_nets(pool: PgPool) {
    let org = setup(&pool).await;
    let data = world(&[entry(11, "-1", "Work", 4), entry(10, "3", "Work", 3)]);
    let report = inline(&pool, org, ImportMode::Commit, &data, 1).await;
    assert_eq!(errors(&report), []);
    assert_eq!(counts(&report), (1, 1, 0));
    assert_eq!(minutes(&pool, org).await, [120]);
}

/// The durable job keeps the waiting correction in its checkpoint between
/// pages.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_job_nets_a_correction_listed_before_its_original(pool: PgPool) {
    let org = setup(&pool).await;
    let report = durable(
        &pool,
        org,
        vec![entry(11, "-1", "Work", 4), entry(10, "3", "Work", 3)],
    )
    .await;
    assert_eq!(errors(&report), []);
    assert_eq!(counts(&report), (1, 1, 0));
    assert_eq!(minutes(&pool, org).await, [120]);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn later_changes_to_either_entry_recompute_the_net(pool: PgPool) {
    let org = setup(&pool).await;
    let run = |entries: Vec<serde_json::Value>| {
        let pool = pool.clone();
        async move { inline(&pool, org, ImportMode::Commit, &world(&entries), 100).await }
    };
    run(vec![entry(10, "3", "Work", 3), entry(11, "-1", "Work", 4)]).await;
    assert_eq!(minutes(&pool, org).await, [120]);

    let correction = run(vec![entry(10, "3", "Work", 3), entry(11, "-2", "Work", 5)]).await;
    assert_eq!(errors(&correction), []);
    assert_eq!(counts(&correction), (0, 1, 1));
    assert_eq!(minutes(&pool, org).await, [60]);

    let original = run(vec![entry(10, "4", "Work", 6), entry(11, "-2", "Work", 5)]).await;
    assert_eq!(errors(&original), []);
    assert_eq!(counts(&original), (0, 1, 1));
    assert_eq!(minutes(&pool, org).await, [120]);

    // Moved off its original in Harvest: taken back out and reported.
    let moved = run(vec![
        entry(10, "4", "Work", 6),
        entry(11, "-2", "Elsewhere", 7),
    ])
    .await;
    assert_eq!(
        errors(&moved),
        [(
            "negative hours: -2; no imported entry with the same person, project, task, date \
             and notes to correct",
            Some(EntryErrorKind::NegativeHours)
        )]
    );
    assert_eq!(minutes(&pool, org).await, [240]);
    assert_eq!(mapped(&pool, org).await.len(), 1);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn corrections_that_cannot_net_are_reported_and_change_nothing(pool: PgPool) {
    let org = setup(&pool).await;
    let data = world(&[
        // Nothing to correct.
        entry(20, "-1", "Alone", 3),
        // Two entries it could correct.
        entry(30, "2", "Twice", 3),
        entry(31, "2", "Twice", 3),
        entry(32, "-1", "Twice", 4),
        // More than the original has.
        entry(40, "1", "Short", 3),
        entry(41, "-2", "Short", 4),
    ]);
    let report = inline(&pool, org, ImportMode::Commit, &data, 100).await;
    let kinds: Vec<_> = errors(&report).into_iter().map(|(_, kind)| kind).collect();
    assert_eq!(kinds, [Some(EntryErrorKind::NegativeHours); 3]);
    let reasons: Vec<_> = errors(&report).into_iter().map(|(why, _)| why).collect();
    for why in [
        "no imported entry",
        "more than one",
        "take off more than its 60 minutes",
    ] {
        assert!(
            reasons.iter().any(|r| r.contains(why)),
            "{why}: {reasons:?}"
        );
    }
    assert_eq!(minutes(&pool, org).await, [120, 120, 60]);
    assert!(
        mapped(&pool, org)
            .await
            .iter()
            .all(|(_, _, correction)| correction.is_none())
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn an_entry_edited_in_horae_takes_no_correction(pool: PgPool) {
    let org = setup(&pool).await;
    inline(
        &pool,
        org,
        ImportMode::Commit,
        &world(&[entry(10, "3", "Work", 3)]),
        100,
    )
    .await;
    sqlx::query!(
        "UPDATE time_entries SET billable = NOT billable WHERE org_id = $1",
        org
    )
    .execute(&pool)
    .await
    .unwrap();
    let data = world(&[entry(10, "3", "Work", 3), entry(11, "-1", "Work", 4)]);
    let report = inline(&pool, org, ImportMode::Commit, &data, 100).await;
    let kinds: Vec<_> = errors(&report).into_iter().map(|(_, kind)| kind).collect();
    assert_eq!(kinds, [Some(EntryErrorKind::ChangedInHorae)]);
    assert_eq!(minutes(&pool, org).await, [180]);
}

/// Both entries billed on an imported invoice: the entry keeps its invoice
/// and takes the net, its frozen rounding with it.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_billed_original_takes_the_net_and_keeps_its_invoice(pool: PgPool) {
    let org = setup(&pool).await;
    sqlx::query!(
        "UPDATE organizations SET round_minutes = 15, round_dir = 'up' WHERE id = $1",
        org
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut data = world(&[
        billed(entry(10, "1.3", "Work", 3)),
        billed(entry(11, "-0.5", "Work", 4)),
    ]);
    data.invoices = serde_json::from_value(json!([invoice(
        100,
        "1001",
        "open",
        &["40.00"],
        "40.00",
        "40.00"
    )]))
    .unwrap();
    let report = inline(&pool, org, ImportMode::Commit, &data, 100).await;
    assert_eq!(errors(&report), []);
    let stored = sqlx::query!(
        r#"SELECT te.minutes, te.rounded_minutes, te.state AS "state: EntryState",
                  i.number AS "number?"
             FROM time_entries te LEFT JOIN invoices i ON i.id = te.invoice_id
            WHERE te.org_id = $1"#,
        org
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (
            stored.minutes,
            stored.rounded_minutes,
            stored.state,
            stored.number.as_deref()
        ),
        (48, Some(60), EntryState::Invoiced, Some("1001"))
    );

    let again = inline(&pool, org, ImportMode::Commit, &data, 100).await;
    assert_eq!(errors(&again), []);
    assert_eq!(minutes(&pool, org).await, [48]);
}
