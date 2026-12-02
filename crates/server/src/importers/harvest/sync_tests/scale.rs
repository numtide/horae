//! Explicit release-mode scale checks. Run one test per process so Linux's
//! process high-water RSS is not inherited from another benchmark scenario.
//! Includes loopback HTTP, production request pacing, joins and SQL. The
//! fixture generates one page at a time and retains only 16 request headers.

use std::time::Instant;

use super::super::api_source::http::{
    ApiHttp,
    test_server::{Response, Server},
};
use super::*;
use std::sync::atomic::Ordering;

const RECORDS: u64 = 100_000;
const INVALID: u64 = 100;

fn require_release() {
    #[cfg(debug_assertions)]
    panic!("scale measurements require --release");
}

fn config() -> HarvestConfig {
    HarvestConfig {
        client_id: "test".into(),
        client_secret: "test".into(),
        redirect_url: "http://localhost/auth/harvest/callback".into(),
        encryption_key_hex: KEY.into(),
    }
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn http_pages_preview_commit_and_reimport(pool: PgPool) {
    let org = setup(&pool).await;
    let server = scale_server(205);
    for mode in [ImportMode::DryRun, ImportMode::Commit, ImportMode::Commit] {
        let before = server.count.load(Ordering::Acquire);
        let report = run_api_import_with_http(
            &pool,
            org,
            "USD",
            &config(),
            mode,
            SyncScope::Full,
            ApiHttp::local(server.base.clone()),
            None,
        )
        .await
        .unwrap();
        assert!(report.reconciles());
        assert_eq!(report.summary.time_entries.processed(), 205);
        assert_eq!(report.summary.time_entries.errored, 1);
        // Seven catalog pages with the invoices, then three entry pages.
        assert_eq!(server.count.load(Ordering::Acquire) - before, 10);
        if before < 20 {
            assert_eq!(report.summary.time_entries.created, 204);
        } else {
            assert_eq!(report.summary.time_entries.skipped, 204);
        }
        assert_stored_rows(&pool, org, if mode == ImportMode::DryRun { 0 } else { 204 }).await;
    }
}

fn memory_status() -> String {
    std::fs::read_to_string("/proc/self/status")
        .map(|status| {
            status
                .lines()
                .filter(|line| line.starts_with("VmRSS:") || line.starts_with("VmHWM:"))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|_| "RSS unavailable on this platform".into())
}

fn scale_server(records: u64) -> Server {
    scale_server_with_error_interval(records, 1000)
}

fn scale_server_with_error_interval(records: u64, invalid_every: u64) -> Server {
    scale_server_with_invoices(records, invalid_every, 0)
}

/// Entries billed per invoice in the invoice scale fixture.
const BILLED_PER_INVOICE: u64 = 7;

/// `invoices` open invoices of 7.00 each, invoice `k` billing entries
/// `7k..7k+7`, paged by 100 like the entries.
fn scale_server_with_invoices(records: u64, invalid_every: u64, invoices: u64) -> Server {
    let start = chrono::NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
    Server::start(move |url| {
        let collection = url.path().rsplit('/').next().unwrap();
        let page: u64 = url
            .query_pairs()
            .find(|(key, _)| key == "cursor" || key == "page")
            .unwrap()
            .1
            .parse()
            .unwrap();
        let offset = (page - 1) * 100;
        let items = match collection {
            "clients" => json!([{"id":1,"name":"Client","currency":"USD"}]),
            "projects" => json!([{"id":2,"name":"Project","client":{"id":1}}]),
            "tasks" => json!([{"id":3,"name":"Task"}]),
            // Person 5 is not listed, so each of their entries is an error.
            "users" => json!([{"id":4,"email":"known@example.com"}]),
            "task_assignments" | "user_assignments" => json!([]),
            "invoices" => json!(
                (offset..(offset + 100).min(invoices))
                    .map(|k| {
                        json!({
                            "id": 500_000 + k, "client": {"id": 1}, "number": format!("S-{k}"),
                            "purchase_order": null, "amount": 7, "due_amount": 7,
                            "tax": null, "tax_amount": 0, "tax2": null, "tax2_amount": 0,
                            "discount": null, "discount_amount": 0, "subject": null, "notes": null,
                            "currency": "USD", "state": "open", "period_start": null,
                            "period_end": null, "issue_date": "2025-12-31", "due_date": null,
                            "paid_date": null, "updated_at": day(3),
                            "line_items": [{"id": k, "kind": "Service", "description": "Hours",
                                            "quantity": 7, "unit_price": 1, "amount": 7,
                                            "taxed": false, "taxed2": false, "project": {"id": 2}}]
                        })
                    })
                    .collect::<Vec<_>>()
            ),
            "time_entries" => json!(
                (offset..(offset + 100).min(records))
                    .map(|n| {
                        let invoice = n / BILLED_PER_INVOICE;
                        let billed = invoice < invoices;
                        json!({
                            "id": 1_000_000 + n,
                            "spent_date": start + chrono::Duration::days((n % 365) as i64),
                            "hours": 1,
                            "notes": format!("scale entry {n}"),
                            "project": {"id": 2},
                            "task": {"id": 3},
                            // An interval of 0 makes every entry valid.
                            "user": {"id": if invalid_every != 0 && n % invalid_every == 0 { 5 } else { 4 }},
                            "is_billed": billed,
                            "invoice": billed.then(|| json!({"id": 500_000 + invoice})),
                            "updated_at": day(3)
                        })
                    })
                    .collect::<Vec<_>>()
            ),
            _ => panic!("unexpected collection {collection}"),
        };
        let total = match collection {
            "time_entries" => records,
            "invoices" => invoices,
            _ => 0,
        };
        let next = if offset + 100 < total {
            let mut next = url.clone();
            next.query_pairs_mut()
                .clear()
                .append_pair("cursor", &(page + 1).to_string())
                .append_pair("per_page", "100");
            Some(next.to_string())
        } else {
            None
        };
        Response::json(json!({collection:items, "next_page":null, "links":{"next":next}}))
    })
}

async fn assert_stored_rows(pool: &PgPool, org: Uuid, expected: i64) {
    let stored = sqlx::query!(
        "SELECT count(*) AS entries, COALESCE(sum(minutes), 0)::bigint AS minutes FROM time_entries WHERE org_id = $1",
        org
    ).fetch_one(pool).await.unwrap();
    assert_eq!(stored.entries, Some(expected));
    assert_eq!(stored.minutes, Some(expected * 60));
    let provenance = sqlx::query_scalar!(
        "SELECT count(*) FROM harvest_import_map WHERE org_id = $1 AND harvest_entity_type = 'time_entry'::harvest_entity_type",
        org
    ).fetch_one(pool).await.unwrap();
    assert_eq!(provenance, Some(expected));
    assert_eq!(watermark(pool, org).await, json!({}));
}

async fn measured_apply(
    pool: &PgPool,
    org: Uuid,
    server: &Server,
    mode: ImportMode,
    durable: bool,
) -> ImportReport {
    let started = Instant::now();
    eprintln!(
        "apply_start mode={mode:?} durable={durable} {}",
        memory_status()
    );
    let cfg = config();
    let requests_before = server.count.load(Ordering::Acquire);
    let report = if durable {
        measured_job(pool, org, server, mode).await
    } else {
        run_api_import_with_http(
            pool,
            org,
            "USD",
            &cfg,
            mode,
            SyncScope::Full,
            ApiHttp::local(server.base.clone()),
            None,
        )
        .await
        .unwrap()
    };
    assert_eq!(
        server.count.load(Ordering::Acquire) - requests_before,
        // The entry pages, then clients, projects, tasks, people and invoices.
        RECORDS as usize / 100 + 5
    );
    eprintln!(
        "apply_complete mode={mode:?} durable={durable} elapsed_s={:.3} {}",
        started.elapsed().as_secs_f64(),
        memory_status()
    );
    assert!(report.reconciles());
    assert_eq!(report.summary.time_entries.processed(), RECORDS);
    assert_eq!(report.summary.time_entries.errored, INVALID);
    assert_eq!(report.error_count(), INVALID);
    assert!(
        report
            .row_errors
            .iter()
            .all(|e| e.reason.contains("no user email"))
    );
    report
}

async fn measured_job(pool: &PgPool, org: Uuid, server: &Server, mode: ImportMode) -> ImportReport {
    use crate::{config::JobPolicy, jobs};

    let id = jobs::enqueue(
        pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode,
            sync: SyncScope::Full,
        },
        &Uuid::now_v7().to_string(),
        JobPolicy { max_attempts: 1 },
    )
    .await
    .unwrap();
    // Keep the EOF checkpoint available for size measurements and exercise its
    // recovery. Prior completed jobs remain valid. The worker's heartbeat
    // remains active throughout the import.
    sqlx::query!(
        "ALTER TABLE horae_jobs ADD CONSTRAINT reject_job_completion CHECK (status <> 'succeeded') NOT VALID"
    )
    .execute(pool)
    .await
    .unwrap();
    let (lease, stop) = jobs::claim_lease_for_test(pool).await;
    let started = Instant::now();
    jobs::run_claimed(pool, &lease, stop, async {
        let report = run_api_import_with_http(
            pool,
            org,
            "USD",
            &config(),
            mode,
            SyncScope::Full,
            ApiHttp::local(server.base.clone()),
            Some(&lease),
        )
        .await?;
        job_report(&report)
    })
    .await
    .unwrap();
    let status = jobs::status(pool, org, id).await.unwrap().unwrap();
    assert_eq!(status.status, "failed");
    assert!(
        status
            .last_error
            .as_deref()
            .unwrap()
            .contains("reject_job_completion")
    );
    let checkpoint = sqlx::query!(
        "SELECT pg_column_size(checkpoint) AS stored_bytes, octet_length(checkpoint::text) AS json_bytes
         FROM horae_jobs WHERE id = $1",
        id,
    ).fetch_one(pool).await.unwrap();
    eprintln!(
        "checkpoint_eof mode={mode:?} elapsed_s={:.3} stored_bytes={} json_bytes={} {}",
        started.elapsed().as_secs_f64(),
        checkpoint.stored_bytes.unwrap(),
        checkpoint.json_bytes.unwrap(),
        memory_status()
    );
    assert!(checkpoint.json_bytes.unwrap() > 0);
    sqlx::query!("ALTER TABLE horae_jobs DROP CONSTRAINT reject_job_completion")
        .execute(pool)
        .await
        .unwrap();
    assert!(jobs::retry(pool, org, id).await.unwrap());
    let before = server.count.load(Ordering::Acquire);
    let (lease, stop) = jobs::claim_lease_for_test(pool).await;
    jobs::run_claimed(pool, &lease, stop, async {
        let report = run_api_import_with_http(
            pool,
            org,
            "USD",
            &config(),
            mode,
            SyncScope::Full,
            ApiHttp::local(server.base.clone()),
            Some(&lease),
        )
        .await?;
        job_report(&report)
    })
    .await
    .unwrap();
    assert_eq!(server.count.load(Ordering::Acquire), before);
    let complete = jobs::status(pool, org, id).await.unwrap().unwrap();
    assert_eq!(complete.status, "succeeded");
    assert_eq!(complete.report, status.report);
    serde_json::from_value(complete.report.unwrap()).unwrap()
}

/// One import job, run as production runs it: enqueued, claimed under a
/// lease, through the durable path with its per-page checkpoints.
async fn timed_job(
    pool: &PgPool,
    org: Uuid,
    server: &Server,
    sync: SyncScope,
) -> (f64, ImportReport) {
    use crate::{config::JobPolicy, jobs};
    jobs::enqueue(
        pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode: ImportMode::Commit,
            sync,
        },
        &Uuid::now_v7().to_string(),
        JobPolicy { max_attempts: 1 },
    )
    .await
    .unwrap();
    let (lease, stop) = jobs::claim_lease_for_test(pool).await;
    let started = Instant::now();
    let mut finished = None;
    jobs::run_claimed(pool, &lease, stop, async {
        let report = run_api_import_with_http(
            pool,
            org,
            "USD",
            &config(),
            ImportMode::Commit,
            sync,
            ApiHttp::local(server.base.clone()),
            Some(&lease),
        )
        .await?;
        let stored = job_report(&report);
        finished = Some(report);
        stored
    })
    .await
    .unwrap();
    (started.elapsed().as_secs_f64(), finished.unwrap())
}

/// One SC-006 scenario on the job runner: a first commit of 15,000 entries,
/// with `invoices` invoices billing 7 entries each, in the test's own fresh
/// database, then an unchanged incremental re-run (the steady state). Prints
/// both times; `job_15k_*` are run alternately and compared outside, since a
/// shared machine slows single runs by a fifth or more.
async fn scale_15k(pool: &PgPool, invoices: u64) {
    require_release();
    const ENTRIES: u64 = 15_000;
    let org = setup(pool).await;
    let server = scale_server_with_invoices(ENTRIES, 0, invoices);
    let (first, report) = timed_job(pool, org, &server, SyncScope::Full).await;
    assert_eq!(report.error_count(), 0, "{:?}", report.row_errors);
    assert_eq!(report.summary.time_entries.created, ENTRIES);
    assert_eq!(report.summary.invoices.created, invoices);
    assert_eq!(
        report.summary.links.linked,
        (invoices * BILLED_PER_INVOICE).min(ENTRIES)
    );
    let (rerun, report) = timed_job(pool, org, &server, SyncScope::Incremental).await;
    assert_eq!(report.summary.time_entries.skipped, ENTRIES);
    assert_eq!(report.summary.invoices.skipped, invoices);
    assert_eq!(report.summary.links, Default::default());
    eprintln!(
        "SC-006 invoices={invoices} first_s={first:.3} rerun_s={rerun:.3} {}",
        memory_status()
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[ignore = "invoice scale measurement (SC-006); run explicitly with --release --nocapture"]
async fn job_15k_entries_without_invoices(pool: PgPool) {
    scale_15k(&pool, 0).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[ignore = "invoice scale measurement (SC-006); run explicitly with --release --nocapture"]
async fn job_15k_entries_with_2k_invoices(pool: PgPool) {
    scale_15k(&pool, 2_000).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[ignore = "100,000-entry scale measurement; run explicitly with --release --nocapture"]
async fn api_100k_commit_and_reimport(pool: PgPool) {
    require_release();
    let org = setup(&pool).await;
    eprintln!("baseline {}", memory_status());
    let server = scale_server(RECORDS);
    let first = measured_apply(&pool, org, &server, ImportMode::Commit, false).await;
    assert_eq!(first.summary.time_entries.created, RECORDS - INVALID);
    assert_stored_rows(&pool, org, (RECORDS - INVALID) as i64).await;
    let repeated = measured_apply(&pool, org, &server, ImportMode::Commit, false).await;
    assert_eq!(repeated.summary.time_entries.created, 0);
    assert_eq!(repeated.summary.time_entries.skipped, RECORDS - INVALID);
    assert_stored_rows(&pool, org, (RECORDS - INVALID) as i64).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[ignore = "100,000-entry scale measurement; run explicitly with --release --nocapture"]
async fn api_100k_dry_run(pool: PgPool) {
    require_release();
    let org = setup(&pool).await;
    eprintln!("baseline {}", memory_status());
    let server = scale_server(RECORDS);
    let preview = measured_apply(&pool, org, &server, ImportMode::DryRun, false).await;
    assert_eq!(preview.summary.time_entries.created, RECORDS - INVALID);
    assert_stored_rows(&pool, org, 0).await;
    let parents = sqlx::query_scalar!("SELECT count(*) FROM clients WHERE org_id = $1", org)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(parents, Some(0));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[ignore = "100,000-entry durable API measurement; run explicitly with --release --nocapture"]
async fn api_durable_100k_commit_and_reimport(pool: PgPool) {
    require_release();
    let org = setup(&pool).await;
    eprintln!("baseline {}", memory_status());
    let server = scale_server(RECORDS);
    let first = measured_apply(&pool, org, &server, ImportMode::Commit, true).await;
    assert_eq!(first.summary.time_entries.created, RECORDS - INVALID);
    assert_stored_rows(&pool, org, (RECORDS - INVALID) as i64).await;
    let repeated = measured_apply(&pool, org, &server, ImportMode::Commit, true).await;
    assert_eq!(repeated.summary.time_entries.created, 0);
    assert_eq!(repeated.summary.time_entries.skipped, RECORDS - INVALID);
    assert_stored_rows(&pool, org, (RECORDS - INVALID) as i64).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
#[ignore = "100,000-entry durable API measurement; run explicitly with --release --nocapture"]
async fn api_durable_100k_dry_run(pool: PgPool) {
    require_release();
    let org = setup(&pool).await;
    eprintln!("baseline {}", memory_status());
    let server = scale_server(RECORDS);
    let preview = measured_apply(&pool, org, &server, ImportMode::DryRun, true).await;
    assert_eq!(preview.summary.time_entries.created, RECORDS - INVALID);
    assert_stored_rows(&pool, org, 0).await;
    let parents = sqlx::query_scalar!("SELECT count(*) FROM clients WHERE org_id = $1", org)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(parents, Some(0));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_measurement_finishes_from_its_eof_checkpoint(pool: PgPool) {
    let org = setup(&pool).await;
    let server = scale_server(205);
    for (index, mode) in [ImportMode::DryRun, ImportMode::Commit, ImportMode::Commit]
        .into_iter()
        .enumerate()
    {
        let report = measured_job(&pool, org, &server, mode).await;
        assert_eq!(report.summary.time_entries.processed(), 205);
        assert_eq!(
            report.summary.time_entries.created,
            if index < 2 { 204 } else { 0 }
        );
        assert_eq!(
            report.summary.time_entries.skipped,
            if index < 2 { 0 } else { 204 }
        );
        assert_eq!(report.summary.time_entries.errored, 1);
        assert_stored_rows(&pool, org, if mode == ImportMode::DryRun { 0 } else { 204 }).await;
    }
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_report_preserves_overflow_errors_after_recovery(pool: PgPool) {
    let org = setup(&pool).await;
    let server = scale_server_with_error_interval(1000, 2);
    let reference = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        ImportMode::DryRun,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        None,
    )
    .await
    .unwrap();
    assert_eq!(reference.row_errors.len(), 500);
    for (index, mode) in [ImportMode::DryRun, ImportMode::Commit, ImportMode::Commit]
        .into_iter()
        .enumerate()
    {
        // The helper rejects final success, then recovers from EOF without
        // additional HTTP requests and checks the persisted report is unchanged.
        let report = measured_job(&pool, org, &server, mode).await;
        assert!(report.reconciles());
        assert_eq!(report.error_count(), 500);
        assert_eq!(report.summary.time_entries.processed(), 1000);
        assert_eq!(
            report.summary.time_entries.created,
            if index < 2 { 500 } else { 0 }
        );
        assert_eq!(
            report.summary.time_entries.skipped,
            if index < 2 { 0 } else { 500 }
        );
        assert!(serde_json::to_vec(&report).unwrap().len() <= 16 * 1024);
        assert_stored_rows(&pool, org, if mode == ImportMode::DryRun { 0 } else { 500 }).await;

        let job = crate::jobs::list(&pool, org, 1, None)
            .await
            .unwrap()
            .remove(0);
        let end = i64::try_from(report.archived_error_chunks()).unwrap();
        assert!(end > 0, "the fixture must exercise archived errors");
        let mut next = 0;
        let mut bytes = Vec::new();
        while next < end {
            let chunks = crate::jobs::report::chunks(&pool, org, job.id, next, end)
                .await
                .unwrap();
            next += chunks.len() as i64;
            for chunk in chunks {
                assert!(chunk.len() <= 64 * 1024);
                bytes.extend(chunk);
            }
        }
        let mut errors = serde_json::Deserializer::from_slice(&bytes)
            .into_iter::<horae_core::importers::harvest::types::RowError>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        errors.extend(report.row_errors);
        assert_eq!(errors, reference.row_errors);
    }
}
