use super::super::api_source::http::{
    ApiHttp,
    test_server::{Response, Server},
};
use super::*;
use crate::jobs;

pub(super) fn config() -> HarvestConfig {
    HarvestConfig::for_tests(KEY)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FirstEntry {
    Valid,
    InvalidUser,
    MissingTimestamp,
}

pub(super) fn fixture_page(url: &openidconnect::url::Url, first: FirstEntry) -> Response {
    let collection = url.path().rsplit('/').next().unwrap();
    let second = url
        .query_pairs()
        .any(|(key, value)| key == "cursor" && value == "two");
    let items = match collection {
        "clients" => {
            json!([{"id":if second {6} else {1}, "name":if second {"Second client"} else {"Client"}}])
        }
        "projects" => json!([{"id":2,"name":"Project","client":{"id":1}}]),
        "tasks" => {
            json!([{"id":3,"name":"Task","default_hourly_rate":serde_json::from_str::<serde_json::Value>("1.004999999999999999").unwrap()}])
        }
        "users" => json!([{"id":4,"email":"known@example.com"}]),
        "task_assignments" | "user_assignments" | "invoices" => json!([]),
        "time_entries" => json!([{
            "id":if second {11} else {10}, "spent_date":"2026-01-01", "hours":1,
            "project":{"id":2}, "task":{"id":3},
            "user":{"id":if !second && first == FirstEntry::InvalidUser {99} else {4}},
            "updated_at":if !second && first == FirstEntry::MissingTimestamp {None} else {Some(if second {day(2)} else {day(3)})}
        }]),
        _ => panic!("unexpected collection"),
    };
    let next = if matches!(collection, "clients" | "time_entries") && !second {
        let mut next = url.clone();
        next.query_pairs_mut().clear().append_pair("cursor", "two");
        Some(next.to_string())
    } else {
        None
    };
    Response::json(json!({collection:items,"links":{"next":next}}))
}

async fn resumed_api(
    pool: PgPool,
    interrupted_collection: &'static str,
    first: FirstEntry,
    mode: ImportMode,
) {
    let org = setup(&pool).await;
    let id = jobs::enqueue(
        &pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode,
            sync: SyncScope::Incremental,
        },
        "resume-api",
        Default::default(),
    )
    .await
    .unwrap();
    let mut failed = false;
    let server = Server::start(move |url| {
        let collection = url.path().rsplit('/').next().unwrap();
        let second = url
            .query_pairs()
            .any(|(key, value)| key == "cursor" && value == "two");
        if collection == interrupted_collection && second && !failed {
            failed = true;
            return Response {
                status: 500,
                headers: vec![],
                body: vec![],
            };
        }
        fixture_page(url, first)
    });
    let (lease, _stop) = jobs::claim_lease_for_test(&pool).await;
    let error = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        mode,
        SyncScope::Incremental,
        ApiHttp::local(server.base.clone()),
        Some(&lease),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("HTTP 500"), "{error}");
    let mut connection = pool.acquire().await.unwrap();
    let saved = lease.load_checkpoint(&mut connection).await.unwrap();
    drop(connection);
    assert!(
        saved.is_some(),
        "completed API pages must have a durable checkpoint"
    );
    let before = jobs::status(&pool, org, id).await.unwrap().unwrap();
    if interrupted_collection == "time_entries" {
        // Two clients, a project, a task, a person and the first entry.
        assert_eq!(before.processed_count, 6);
        assert_eq!(
            sqlx::query_scalar!("SELECT count(*) FROM time_entries WHERE org_id = $1", org)
                .fetch_one(&pool)
                .await
                .unwrap(),
            Some(
                if mode == ImportMode::DryRun || first == FirstEntry::InvalidUser {
                    0
                } else {
                    1
                }
            )
        );
    }
    assert_eq!(watermark(&pool, org).await, json!({}));
    let prior_requests = server.requests.lock().unwrap().len();
    sqlx::query!(
        "UPDATE horae_jobs SET lease_until = clock_timestamp() WHERE id = $1",
        id
    )
    .execute(&pool)
    .await
    .unwrap();
    let (replacement, _replacement_stop) = jobs::claim_lease_for_test(&pool).await;
    let report = run_api_import_with_http(
        &pool,
        org,
        "EUR",
        &config(),
        mode,
        SyncScope::Incremental,
        ApiHttp::local(server.base.clone()),
        Some(&replacement),
    )
    .await
    .unwrap();
    assert!(report.reconciles());
    assert_eq!(
        report.error_count(),
        u64::from(first == FirstEntry::InvalidUser)
    );
    assert_eq!(report.summary.clients.created, 2);
    assert_eq!(report.summary.projects.created, 1);
    assert_eq!(report.summary.tasks.created, 1);
    let expected = if first == FirstEntry::InvalidUser {
        1
    } else {
        2
    };
    assert_eq!(report.summary.time_entries.created, expected as u64);
    assert_eq!(report.summary.time_entries.skipped, 0);
    let status = jobs::status(&pool, org, id).await.unwrap().unwrap();
    assert_eq!(status.status, "succeeded");
    assert_eq!(status.processed_count, 7);
    assert_eq!(status.total_count, Some(7));
    assert_eq!(status.report, Some(serde_json::to_value(&report).unwrap()));
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM time_entries WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(if mode == ImportMode::Commit {
            expected
        } else {
            0
        })
    );
    let connection = credentials::load(&pool, org, KEY).await.unwrap().unwrap();
    assert_eq!(
        connection.watermark_for(EntityType::TimeEntry),
        if mode == ImportMode::Commit && first == FirstEntry::Valid {
            Some(day(3) - chrono::Duration::seconds(1))
        } else {
            None
        }
    );
    let clients = sqlx::query!("SELECT name, currency FROM clients WHERE org_id = $1", org)
        .fetch_all(&pool)
        .await
        .unwrap();
    if mode == ImportMode::DryRun {
        assert!(clients.is_empty());
        assert_eq!(
            sqlx::query_scalar!(
                "SELECT count(*) FROM harvest_import_map WHERE org_id = $1",
                org
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            Some(0)
        );
    }
    assert!(
        clients.iter().all(|client| client.currency == "USD"),
        "retry must preserve the original currency fallback"
    );
    let requests = server.requests.lock().unwrap();
    let resumed = &requests[prior_requests..];
    assert!(resumed[0].starts_with(&format!("GET /v2/{interrupted_collection}?cursor=two ")));
    assert!(
        !resumed
            .iter()
            .any(|request| request.starts_with("GET /v2/clients?per_page="))
    );
    if interrupted_collection == "time_entries" {
        assert_eq!(
            resumed.len(),
            1,
            "confirmed catalog and entry pages must not be downloaded again"
        );
    }
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_resumes_committed_pages_and_preserves_the_high_watermark(pool: PgPool) {
    resumed_api(pool, "time_entries", FirstEntry::Valid, ImportMode::Commit).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_resumes_a_partially_downloaded_catalog(pool: PgPool) {
    resumed_api(pool, "clients", FirstEntry::Valid, ImportMode::Commit).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_resume_keeps_earlier_errors_and_does_not_advance_watermark(pool: PgPool) {
    resumed_api(
        pool,
        "time_entries",
        FirstEntry::InvalidUser,
        ImportMode::Commit,
    )
    .await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_resume_remembers_an_earlier_missing_timestamp(pool: PgPool) {
    resumed_api(
        pool,
        "time_entries",
        FirstEntry::MissingTimestamp,
        ImportMode::Commit,
    )
    .await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_preview_resumes_pages_without_publishing_domain_data(pool: PgPool) {
    resumed_api(pool, "time_entries", FirstEntry::Valid, ImportMode::DryRun).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_preview_resumes_catalog_download(pool: PgPool) {
    resumed_api(pool, "clients", FirstEntry::Valid, ImportMode::DryRun).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_preview_resume_preserves_row_errors(pool: PgPool) {
    resumed_api(
        pool,
        "time_entries",
        FirstEntry::InvalidUser,
        ImportMode::DryRun,
    )
    .await;
}

#[derive(Clone)]
struct Committed {
    remaining: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ready: std::sync::Arc<tokio::sync::Notify>,
}

async fn failed_api_report(pool: PgPool, mode: ImportMode) {
    let org = setup(&pool).await;
    let id = jobs::enqueue(
        &pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode,
            sync: SyncScope::Full,
        },
        "failed-page-report",
        crate::config::JobPolicy { max_attempts: 1 },
    )
    .await
    .unwrap();
    let server = Server::start(|url| {
        if url.path().ends_with("/time_entries")
            && url.query_pairs().any(|(key, _)| key == "cursor")
        {
            return Response {
                status: 500,
                headers: vec![],
                body: vec![],
            };
        }
        fixture_page(url, FirstEntry::Valid)
    });
    let (lease, stop) = jobs::claim_lease_for_test(&pool).await;
    jobs::run_claimed(&pool, &lease, stop, async {
        let report = run_api_import_with_http(
            &pool,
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
    let failed = jobs::status(&pool, org, id).await.unwrap().unwrap();
    assert_eq!(failed.status, "failed");
    assert!(failed.last_error.as_deref().unwrap().contains("HTTP 500"));
    assert_eq!(failed.processed_count, 6);
    let partial: ImportReport = serde_json::from_value(failed.report.clone().unwrap()).unwrap();
    assert_eq!(partial.mode, mode);
    assert_eq!(partial.summary.clients.created, 2);
    assert_eq!(partial.summary.time_entries.created, 1);
    assert_eq!(partial.error_count(), 0);
    assert_eq!(jobs::list(&pool, org, 20, None).await.unwrap()[0], failed);
    assert_eq!(watermark(&pool, org).await, json!({}));
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM time_entries WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(if mode == ImportMode::Commit { 1 } else { 0 })
    );
}

/// Stops a preview at the first time entries page (`cursor` absent) or the
/// second, and returns the job as its last checkpoint left it.
async fn interrupted_preview(
    pool: &PgPool,
    failing_page: Option<&'static str>,
) -> crate::models::JobStatus {
    let org = setup(pool).await;
    let id = jobs::enqueue(
        pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode: ImportMode::DryRun,
            sync: SyncScope::Full,
        },
        "phase-total",
        crate::config::JobPolicy { max_attempts: 5 },
    )
    .await
    .unwrap();
    let server = Server::start(move |url| {
        let entries = url.path().ends_with("/time_entries");
        let cursor = url
            .query_pairs()
            .find(|(key, _)| key == "cursor")
            .map(|(_, value)| value.into_owned());
        if entries && cursor.as_deref() == failing_page {
            return Response {
                status: 500,
                headers: vec![],
                body: vec![],
            };
        }
        let mut page = fixture_page(url, FirstEntry::Valid);
        // Only the first page carries the total, as a cursor page may not.
        if entries && cursor.is_none() {
            let mut body: serde_json::Value = serde_json::from_slice(&page.body).unwrap();
            body["total_entries"] = json!(2);
            page.body = serde_json::to_vec(&body).unwrap();
        }
        page
    });
    let (lease, stop) = jobs::claim_lease_for_test(pool).await;
    jobs::run_claimed(pool, &lease, stop, async {
        let report = run_api_import_with_http(
            pool,
            org,
            "USD",
            &config(),
            ImportMode::DryRun,
            SyncScope::Full,
            ApiHttp::local(server.base.clone()),
            Some(&lease),
        )
        .await?;
        job_report(&report)
    })
    .await
    .unwrap();
    jobs::status(pool, org, id).await.unwrap().unwrap()
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_running_job_saves_the_time_entry_total_from_the_first_page(pool: PgPool) {
    let job = interrupted_preview(&pool, Some("two")).await;
    assert_eq!(job.status, "queued");
    assert_eq!(job.phase.as_deref(), Some("time_entries"));
    assert_eq!(job.total_count, Some(2));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_resumed_job_keeps_the_time_entry_total_it_read_before(pool: PgPool) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let org = setup(&pool).await;
    let id = jobs::enqueue(
        &pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode: ImportMode::DryRun,
            sync: SyncScope::Full,
        },
        "resumed-total",
        crate::config::JobPolicy { max_attempts: 5 },
    )
    .await
    .unwrap();
    // Three entry pages; only the first carries the total. Attempt n fails
    // on page n + 1, so the second attempt resumes past the first page.
    let attempt = Arc::new(AtomicUsize::new(1));
    let failing = attempt.clone();
    let server = Server::start(move |url| {
        if !url.path().ends_with("/time_entries") {
            return fixture_page(url, FirstEntry::Valid);
        }
        let page: usize = url
            .query_pairs()
            .find(|(key, _)| key == "cursor")
            .map_or(1, |(_, value)| value.parse().unwrap());
        if page == failing.load(Ordering::SeqCst) + 1 {
            return Response {
                status: 500,
                headers: vec![],
                body: vec![],
            };
        }
        let next = (page < 3).then(|| {
            let mut next = url.clone();
            next.query_pairs_mut()
                .clear()
                .append_pair("cursor", &(page + 1).to_string());
            next.to_string()
        });
        let mut body = json!({
            "time_entries": [{
                "id": 10 + page, "spent_date": "2026-01-01", "hours": 1,
                "project": {"id": 2}, "task": {"id": 3}, "user": {"id": 4},
                "updated_at": day(3)
            }],
            "links": {"next": next}
        });
        if page == 1 {
            body["total_entries"] = json!(3);
        }
        Response::json(body)
    });
    for run in 1..=2 {
        attempt.store(run, Ordering::SeqCst);
        // A failed attempt waits out its backoff; let the next one start now.
        sqlx::query!(
            "UPDATE horae_jobs SET available_at = now() WHERE id = $1",
            id
        )
        .execute(&pool)
        .await
        .unwrap();
        let (lease, stop) = jobs::claim_lease_for_test(&pool).await;
        jobs::run_claimed(&pool, &lease, stop, async {
            let report = run_api_import_with_http(
                &pool,
                org,
                "USD",
                &config(),
                ImportMode::DryRun,
                SyncScope::Full,
                ApiHttp::local(server.base.clone()),
                Some(&lease),
            )
            .await?;
            job_report(&report)
        })
        .await
        .unwrap();
        let job = jobs::status(&pool, org, id).await.unwrap().unwrap();
        assert_eq!(job.status, "queued", "attempt {run}");
        assert_eq!(job.phase.as_deref(), Some("time_entries"), "attempt {run}");
        assert_eq!(job.total_count, Some(3), "attempt {run}");
        let report: ImportReport = serde_json::from_value(job.report.unwrap()).unwrap();
        // The second attempt did confirm page two, which has no total.
        assert_eq!(
            report.summary.time_entries.processed(),
            run as u64,
            "attempt {run}"
        );
    }
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_running_job_saves_the_catalog_total_once_downloaded(pool: PgPool) {
    let job = interrupted_preview(&pool, None).await;
    assert_eq!(job.status, "queued");
    assert_eq!(job.phase.as_deref(), Some("catalog"));
    // Two clients, a project, a task and a person.
    assert_eq!(job.total_count, Some(5));
    assert_eq!(job.processed_count, 5);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn rejected_credentials_finish_the_job_while_server_errors_retry(pool: PgPool) {
    let org = setup(&pool).await;
    use crate::models::{HarvestCollection, JobErrorKind};
    for (path, status, outcome, message, kind) in [
        (
            "/users",
            401,
            "failed",
            "reconnect Harvest",
            Some(JobErrorKind::ReconnectRequired),
        ),
        (
            "/users",
            403,
            "failed",
            "refused access to people (HTTP 403)",
            Some(JobErrorKind::CollectionForbidden(HarvestCollection::Users)),
        ),
        (
            "/user_assignments",
            403,
            "failed",
            "refused access to people's project assignments (HTTP 403)",
            Some(JobErrorKind::CollectionForbidden(
                HarvestCollection::UserAssignments,
            )),
        ),
        (
            "/invoices",
            403,
            "failed",
            "manager who can create and edit invoices",
            Some(JobErrorKind::InvoicesForbidden),
        ),
        (
            "/users",
            500,
            "queued",
            "HTTP 500",
            Some(JobErrorKind::Unavailable),
        ),
        ("/users", 404, "queued", "HTTP 404", None),
    ] {
        let id = jobs::enqueue(
            &pool,
            org,
            &jobs::JobPayload::HarvestApi {
                mode: ImportMode::Commit,
                sync: SyncScope::Full,
            },
            &format!("rejected-{status}{path}"),
            crate::config::JobPolicy { max_attempts: 5 },
        )
        .await
        .unwrap();
        let server = Server::start(move |url| {
            if url.path().ends_with(path) {
                return Response {
                    status,
                    headers: vec![],
                    body: vec![],
                };
            }
            fixture_page(url, FirstEntry::Valid)
        });
        let (lease, stop) = jobs::claim_lease_for_test(&pool).await;
        jobs::run_claimed(&pool, &lease, stop, async {
            let report = run_api_import_with_http(
                &pool,
                org,
                "USD",
                &config(),
                ImportMode::Commit,
                SyncScope::Full,
                ApiHttp::local(server.base.clone()),
                Some(&lease),
            )
            .await?;
            job_report(&report)
        })
        .await
        .unwrap();
        let job = jobs::status(&pool, org, id).await.unwrap().unwrap();
        assert_eq!(job.status, outcome, "HTTP {status}");
        assert_eq!(job.error_kind, kind, "HTTP {status}");
        let error = job.last_error.unwrap();
        assert!(error.contains(message), "HTTP {status}: {error}");
        // Clear the requeued job so the next case claims its own.
        sqlx::query!("UPDATE horae_jobs SET status = 'failed' WHERE id = $1", id)
            .execute(&pool)
            .await
            .unwrap();
    }
}

/// An account with its invoices feature off answers 403 to `/invoices`
/// whoever asks: the job reads no invoices, succeeds and says so.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_job_skips_invoices_when_the_account_has_them_off(pool: PgPool) {
    let org = setup(&pool).await;
    let id = jobs::enqueue(
        &pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode: ImportMode::Commit,
            sync: SyncScope::Full,
        },
        "invoices-off",
        crate::config::JobPolicy { max_attempts: 5 },
    )
    .await
    .unwrap();
    let server = Server::start_with_company(json!({"invoice_feature": false}), |url| {
        if url.path().ends_with("/invoices") {
            return Response {
                status: 403,
                headers: vec![],
                body: vec![],
            };
        }
        fixture_page(url, FirstEntry::Valid)
    });
    let (lease, stop) = jobs::claim_lease_for_test(&pool).await;
    jobs::run_claimed(&pool, &lease, stop, async {
        let report = run_api_import_with_http(
            &pool,
            org,
            "USD",
            &config(),
            ImportMode::Commit,
            SyncScope::Full,
            ApiHttp::local(server.base.clone()),
            Some(&lease),
        )
        .await?;
        job_report(&report)
    })
    .await
    .unwrap();
    let job = jobs::status(&pool, org, id).await.unwrap().unwrap();
    assert_eq!(job.status, "succeeded", "{:?}", job.last_error);
    let report: ImportReport = serde_json::from_value(job.report.unwrap()).unwrap();
    assert!(report.invoices_off);
    assert_eq!(report.summary.time_entries.created, 2);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn failed_api_commit_publishes_its_last_confirmed_page_report(pool: PgPool) {
    failed_api_report(pool, ImportMode::Commit).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn failed_api_preview_publishes_its_last_confirmed_page_report(pool: PgPool) {
    failed_api_report(pool, ImportMode::DryRun).await;
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Committed {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Statement(bool);
        impl tracing::field::Visit for Statement {
            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                if matches!(field.name(), "summary" | "db.statement") && value.trim() == "COMMIT" {
                    self.0 = true;
                }
            }
            fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
        }
        let mut statement = Statement(false);
        event.record(&mut statement);
        if event.metadata().target() == "sqlx::query"
            && statement.0
            && self
                .remaining
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst)
                == 1
        {
            self.ready.notify_one();
        }
    }
}

async fn interrupted_api_batch(pool: PgPool, cancel: bool, mode: ImportMode) {
    use std::sync::{Arc, atomic::AtomicUsize};
    use std::time::Duration;
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::prelude::*;

    let org = setup(&pool).await;
    let id = jobs::enqueue(
        &pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode,
            sync: SyncScope::Full,
        },
        "interrupt-api",
        Default::default(),
    )
    .await
    .unwrap();
    let (lease, stop) = jobs::claim_lease_for_test(&pool).await;
    let (release, wait) = std::sync::mpsc::channel();
    let mut blocked = false;
    let server = Server::start(move |url| {
        if url.path().ends_with("/time_entries")
            && url.query_pairs().any(|(key, _)| key == "cursor")
            && !blocked
        {
            blocked = true;
            wait.recv_timeout(Duration::from_secs(15)).unwrap();
        }
        fixture_page(url, FirstEntry::Valid)
    });
    // Eight downloaded catalog pages (the last is the invoices), one parent
    // batch, then the first entry page.
    let committed = Committed {
        remaining: Arc::new(AtomicUsize::new(10)),
        ready: Arc::new(tokio::sync::Notify::new()),
    };
    let subscriber = tracing_subscriber::registry().with(committed.clone());
    let worker_pool = pool.clone();
    let http = ApiHttp::local(server.base.clone());
    let worker = tokio::spawn(async move {
        let work = async {
            let report = run_api_import_with_http(
                &worker_pool,
                org,
                "USD",
                &config(),
                mode,
                SyncScope::Full,
                http,
                Some(&lease),
            )
            .await?;
            job_report(&report)
        };
        if cancel {
            jobs::run_claimed(&worker_pool, &lease, stop, work)
                .with_subscriber(subscriber)
                .await
        } else {
            // No heartbeat monitor: the database fence must reject the obsolete batch.
            work.with_subscriber(subscriber).await.map(|_| ())
        }
    });
    tokio::time::timeout(Duration::from_secs(10), committed.ready.notified())
        .await
        .unwrap();
    assert_eq!(
        jobs::status(&pool, org, id)
            .await
            .unwrap()
            .unwrap()
            .processed_count,
        6
    );
    let replacement = if cancel {
        assert!(jobs::cancel(&pool, org, id).await.unwrap());
        assert!(!jobs::retry(&pool, org, id).await.unwrap());
        assert_eq!(
            jobs::status(&pool, org, id).await.unwrap().unwrap().status,
            "running"
        );
        None
    } else {
        sqlx::query!(
            "UPDATE horae_jobs SET lease_until = clock_timestamp() WHERE id = $1",
            id
        )
        .execute(&pool)
        .await
        .unwrap();
        Some(jobs::claim_lease_for_test(&pool).await)
    };
    release.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), worker)
        .await
        .unwrap()
        .unwrap();
    if cancel {
        result.unwrap();
        assert_eq!(
            jobs::status(&pool, org, id).await.unwrap().unwrap().status,
            "cancelled"
        );
        assert!(jobs::retry(&pool, org, id).await.unwrap());
    } else {
        assert!(result.unwrap_err().to_string().contains("lease lost"));
    }
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM time_entries WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(if mode == ImportMode::Commit { 1 } else { 0 })
    );
    assert_eq!(watermark(&pool, org).await, json!({}));
    let (replacement, _replacement_stop) = match replacement {
        Some(value) => value,
        None => jobs::claim_lease_for_test(&pool).await,
    };
    let report = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        mode,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        Some(&replacement),
    )
    .await
    .unwrap();
    assert_eq!(report.summary.time_entries.created, 2);
    assert_eq!(report.summary.time_entries.skipped, 0);
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM time_entries WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(if mode == ImportMode::Commit { 2 } else { 0 })
    );
    if mode == ImportMode::DryRun {
        assert_eq!(watermark(&pool, org).await, json!({}));
    }
    assert_eq!(
        jobs::status(&pool, org, id).await.unwrap().unwrap().status,
        "succeeded"
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_reclaimed_worker_cannot_commit_its_next_page(pool: PgPool) {
    interrupted_api_batch(pool, false, ImportMode::Commit).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_cancellation_preserves_confirmed_pages_for_manual_retry(pool: PgPool) {
    interrupted_api_batch(pool, true, ImportMode::Commit).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_preview_reclaimed_worker_cannot_checkpoint_its_next_page(pool: PgPool) {
    interrupted_api_batch(pool, false, ImportMode::DryRun).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_preview_cancellation_preserves_confirmed_pages_for_manual_retry(pool: PgPool) {
    interrupted_api_batch(pool, true, ImportMode::DryRun).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_finalization_retry_does_not_repeat_completed_downloads(pool: PgPool) {
    let org = setup(&pool).await;
    let id = jobs::enqueue(
        &pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode: ImportMode::Commit,
            sync: SyncScope::Full,
        },
        "finalize-api",
        Default::default(),
    )
    .await
    .unwrap();
    sqlx::query!("ALTER TABLE harvest_credentials ADD CONSTRAINT reject_sync_marker CHECK (synced_watermark = '{}'::jsonb)")
        .execute(&pool).await.unwrap();
    let server = Server::start(|url| fixture_page(url, FirstEntry::Valid));
    let (lease, _stop) = jobs::claim_lease_for_test(&pool).await;
    let error = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        ImportMode::Commit,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        Some(&lease),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("reject_sync_marker"));
    assert_eq!(
        jobs::status(&pool, org, id)
            .await
            .unwrap()
            .unwrap()
            .processed_count,
        7
    );
    assert_eq!(watermark(&pool, org).await, json!({}));
    let before = server.count.load(std::sync::atomic::Ordering::Acquire);
    sqlx::query!("ALTER TABLE harvest_credentials DROP CONSTRAINT reject_sync_marker")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE horae_jobs SET lease_until = clock_timestamp() WHERE id = $1",
        id
    )
    .execute(&pool)
    .await
    .unwrap();
    let (replacement, _replacement_stop) = jobs::claim_lease_for_test(&pool).await;
    let report = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        ImportMode::Commit,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        Some(&replacement),
    )
    .await
    .unwrap();
    assert_eq!(report.summary.time_entries.created, 2);
    assert_eq!(report.summary.time_entries.skipped, 0);
    assert_eq!(
        server.count.load(std::sync::atomic::Ordering::Acquire),
        before
    );
    assert_eq!(
        jobs::status(&pool, org, id).await.unwrap().unwrap().status,
        "succeeded"
    );
}

async fn resumed_parent_batch(pool: PgPool, mode: ImportMode) {
    let org = setup(&pool).await;
    let id = jobs::enqueue(
        &pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode,
            sync: SyncScope::Full,
        },
        "parent-batch-api",
        Default::default(),
    )
    .await
    .unwrap();
    sqlx::query!(
        "ALTER TABLE horae_jobs ADD CONSTRAINT reject_second_batch CHECK (processed_count <= 500)"
    )
    .execute(&pool)
    .await
    .unwrap();
    let server = Server::start(|url| {
        let mut response = fixture_page(url, FirstEntry::Valid);
        if url.path().ends_with("/clients") && !url.query_pairs().any(|(key, _)| key == "cursor") {
            let mut body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            body["clients"]
                .as_array_mut()
                .unwrap()
                .extend((100..600).map(|id| json!({"id":id,"name":format!("Client {id}")})));
            response = Response::json(body);
        }
        response
    });
    let (lease, _stop) = jobs::claim_lease_for_test(&pool).await;
    let error = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        mode,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        Some(&lease),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("reject_second_batch"));
    assert_eq!(
        jobs::status(&pool, org, id)
            .await
            .unwrap()
            .unwrap()
            .processed_count,
        500
    );
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM clients WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(if mode == ImportMode::Commit { 500 } else { 0 })
    );
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM time_entries WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(0)
    );
    sqlx::query!("ALTER TABLE horae_jobs DROP CONSTRAINT reject_second_batch")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE horae_jobs SET lease_until = clock_timestamp() WHERE id = $1",
        id
    )
    .execute(&pool)
    .await
    .unwrap();
    let requests_before = server.requests.lock().unwrap().len();
    let (replacement, _replacement_stop) = jobs::claim_lease_for_test(&pool).await;
    let report = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        mode,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        Some(&replacement),
    )
    .await
    .unwrap();
    assert_eq!(report.error_count(), 0);
    assert_eq!(report.summary.clients.created, 502);
    assert_eq!(report.summary.clients.skipped, 0);
    assert_eq!(report.summary.projects.created, 1);
    assert_eq!(report.summary.tasks.created, 1);
    assert_eq!(report.summary.time_entries.created, 2);
    let task = sqlx::query!("SELECT default_rate_cents, billable_default, active FROM tasks WHERE org_id = $1 AND name = 'Task'", org)
        .fetch_optional(&pool).await.unwrap();
    if mode == ImportMode::Commit {
        assert_eq!(
            task.unwrap().default_rate_cents,
            Some(100),
            "checkpoint JSON must preserve the exact source decimal"
        );
    } else {
        assert!(task.is_none());
        assert_eq!(watermark(&pool, org).await, json!({}));
    }
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM clients WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(if mode == ImportMode::Commit { 502 } else { 0 })
    );
    let requests = server.requests.lock().unwrap();
    assert!(
        requests[requests_before..]
            .iter()
            .all(|request| request.starts_with("GET /v2/time_entries?"))
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_resumes_after_a_confirmed_parent_batch(pool: PgPool) {
    resumed_parent_batch(pool, ImportMode::Commit).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_preview_resumes_after_a_confirmed_parent_batch(pool: PgPool) {
    resumed_parent_batch(pool, ImportMode::DryRun).await;
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_preview_preserves_adoptions_and_repeated_ids_across_recovery(pool: PgPool) {
    let org = setup(&pool).await;
    csv_source::import_csv(
        &pool,
        org,
        "USD",
        b"Date,Client,Project,Task,Hours,Email\n2026-01-01,Client,Project,Task,1,known@example.com\n",
        ImportMode::Commit,
    )
    .await
    .unwrap();
    let id = jobs::enqueue(
        &pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode: ImportMode::DryRun,
            sync: SyncScope::Full,
        },
        "preview-adoption",
        Default::default(),
    )
    .await
    .unwrap();
    let mut failed = false;
    let server = Server::start(move |url| {
        let response = fixture_page(url, FirstEntry::Valid);
        if !url.path().ends_with("/time_entries") {
            return response;
        }
        let mut body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        if url
            .query_pairs()
            .any(|(key, value)| key == "cursor" && value == "three")
        {
            if !failed {
                failed = true;
                return Response {
                    status: 500,
                    headers: vec![],
                    body: vec![],
                };
            }
            let row = body["time_entries"][0].clone();
            body["time_entries"] = json!([10, 11, 12].map(|id| {
                let mut entry = row.clone();
                entry["id"] = json!(id);
                entry
            }));
            body["links"]["next"] = serde_json::Value::Null;
        } else if url
            .query_pairs()
            .any(|(key, value)| key == "cursor" && value == "two")
        {
            let mut next = url.clone();
            next.query_pairs_mut()
                .clear()
                .append_pair("cursor", "three");
            body["links"]["next"] = json!(next.as_str());
        }
        Response::json(body)
    });
    let (lease, _stop) = jobs::claim_lease_for_test(&pool).await;
    let error = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        ImportMode::DryRun,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        Some(&lease),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("HTTP 500"), "{error}");
    assert_eq!(
        jobs::status(&pool, org, id)
            .await
            .unwrap()
            .unwrap()
            .processed_count,
        7
    );
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM time_entries WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        sqlx::query_scalar!(
            "SELECT count(*) FROM harvest_import_map WHERE org_id = $1",
            org
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        Some(0)
    );
    let before = server.count.load(std::sync::atomic::Ordering::Acquire);
    sqlx::query!(
        "UPDATE horae_jobs SET lease_until = clock_timestamp() WHERE id = $1",
        id
    )
    .execute(&pool)
    .await
    .unwrap();
    let (replacement, _replacement_stop) = jobs::claim_lease_for_test(&pool).await;
    let report = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        ImportMode::DryRun,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        Some(&replacement),
    )
    .await
    .unwrap();
    assert_eq!(
        server.count.load(std::sync::atomic::Ordering::Acquire),
        before + 1
    );
    assert_eq!(report.error_count(), 0);
    assert_eq!(report.summary.time_entries.created, 2);
    // Entry 11 comes back on the last page with a newer `updated_at`.
    assert_eq!(report.summary.time_entries.updated, 1);
    assert_eq!(report.summary.time_entries.skipped, 2);
    let inline = run_api_import_with_http(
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
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        serde_json::to_value(&inline).unwrap()
    );
    assert_eq!(watermark(&pool, org).await, json!({}));
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM time_entries WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        sqlx::query_scalar!(
            "SELECT count(*) FROM harvest_import_map WHERE org_id = $1",
            org
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        Some(0)
    );
    let commit = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        ImportMode::Commit,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::to_value(commit.summary).unwrap(),
        serde_json::to_value(report.summary).unwrap()
    );
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM time_entries WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(3)
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn durable_api_preview_finalization_retry_does_not_repeat_completed_downloads(pool: PgPool) {
    let org = setup(&pool).await;
    let id = jobs::enqueue(
        &pool,
        org,
        &jobs::JobPayload::HarvestApi {
            mode: ImportMode::DryRun,
            sync: SyncScope::Full,
        },
        "finalize-preview",
        Default::default(),
    )
    .await
    .unwrap();
    sqlx::query!(
        "ALTER TABLE horae_jobs ADD CONSTRAINT reject_job_completion CHECK (status <> 'succeeded')"
    )
    .execute(&pool)
    .await
    .unwrap();
    let server = Server::start(|url| fixture_page(url, FirstEntry::Valid));
    let (lease, _stop) = jobs::claim_lease_for_test(&pool).await;
    let error = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        ImportMode::DryRun,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        Some(&lease),
    )
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("reject_job_completion"),
        "{error}"
    );
    assert_eq!(
        jobs::status(&pool, org, id)
            .await
            .unwrap()
            .unwrap()
            .processed_count,
        7
    );
    assert_eq!(watermark(&pool, org).await, json!({}));
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM clients WHERE org_id = $1", org)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(0)
    );
    let before = server.count.load(std::sync::atomic::Ordering::Acquire);
    sqlx::query!("ALTER TABLE horae_jobs DROP CONSTRAINT reject_job_completion")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE horae_jobs SET lease_until = clock_timestamp() WHERE id = $1",
        id
    )
    .execute(&pool)
    .await
    .unwrap();
    let (replacement, _replacement_stop) = jobs::claim_lease_for_test(&pool).await;
    let report = run_api_import_with_http(
        &pool,
        org,
        "USD",
        &config(),
        ImportMode::DryRun,
        SyncScope::Full,
        ApiHttp::local(server.base.clone()),
        Some(&replacement),
    )
    .await
    .unwrap();
    assert_eq!(report.summary.time_entries.created, 2);
    assert_eq!(
        server.count.load(std::sync::atomic::Ordering::Acquire),
        before
    );
    let status = jobs::status(&pool, org, id).await.unwrap().unwrap();
    assert_eq!(status.status, "succeeded");
    assert_eq!(status.report, Some(serde_json::to_value(report).unwrap()));
    assert_eq!(status.total_count, Some(7));
    assert_eq!(watermark(&pool, org).await, json!({}));
}
