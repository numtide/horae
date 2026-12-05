//! A single-page queue backpressures blocking HTTP while SQL stays async.

use std::sync::Arc;

use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use horae_core::importers::harvest::types::{
    EntityType, EntryScan, ImportMode, RowOutcome, SourceKind,
};
use sqlx::{PgConnection, Postgres, Transaction, pool::PoolConnection};
use tokio::sync::{Mutex, mpsc};
use uuid::Uuid;

use super::api_source::http::ApiHttp;
use super::api_source::{
    ApiClient, ApiInvoice, ApiProject, ApiSource, ApiTask, ApiTaskAssignment, ApiTimeEntry,
    ApiUser, ApiUserAssignment, HarvestData, RowLookup,
};
use super::report::ImportReport;
use super::resolve::{OrgDefaults, RunCache};
use super::{ApiImportError, apply_rows, credentials, parents};

pub(super) mod durable;

pub(super) enum Page {
    Catalog(HarvestData),
    Entries(Vec<ApiTimeEntry>),
    Complete,
    Batch(Box<durable::Batch>),
    CatalogReady(Box<durable::Download>, EntryScan),
}

enum Settings<'a> {
    Inline {
        currency: &'a str,
        mode: ImportMode,
        captured_at: DateTime<Utc>,
        limited_access: bool,
        invoices_off: bool,
    },
    Durable(Box<durable::Checkpoint>),
}

#[derive(Debug, thiserror::Error)]
#[error("Harvest download ended before completion")]
struct IncompleteDownload;

/// Why an invoice listing proves no deletion: it received fewer invoices
/// than Harvest's `total_entries`, as when a page shifts under a deletion.
fn short_listing(received: usize, total: Option<u64>) -> Option<String> {
    total
        .filter(|&total| (received as u64) < total)
        .map(|total| format!("received {received} of the {total} invoices Harvest listed"))
}

pub(super) fn fetch(
    mut http: ApiHttp,
    access: &str,
    account: &str,
    mut window: super::api_source::EntryWindow,
    invoices_off: bool,
    pages: &mpsc::Sender<Page>,
) -> anyhow::Result<()> {
    let mut catalog = HarvestData::default();
    http.pages::<ApiClient>(
        access,
        account,
        "clients",
        None,
        || pages.is_closed(),
        |page| {
            catalog.clients.extend(page);
            Ok(())
        },
    )
    .map_err(ApiImportError::reading("clients"))?;
    http.pages::<ApiProject>(
        access,
        account,
        "projects",
        None,
        || pages.is_closed(),
        |page| {
            catalog.projects.extend(page);
            Ok(())
        },
    )
    .map_err(ApiImportError::reading("projects"))?;
    http.pages::<ApiTask>(
        access,
        account,
        "tasks",
        None,
        || pages.is_closed(),
        |page| {
            catalog.tasks.extend(page);
            Ok(())
        },
    )
    .map_err(ApiImportError::reading("tasks"))?;
    http.pages::<ApiTaskAssignment>(
        access,
        account,
        "task_assignments",
        None,
        || pages.is_closed(),
        |page| {
            catalog.task_assignments.extend(page);
            Ok(())
        },
    )
    .map_err(ApiImportError::reading("task_assignments"))?;
    http.pages::<ApiUser>(
        access,
        account,
        "users",
        None,
        || pages.is_closed(),
        |page| {
            catalog.users.extend(page);
            Ok(())
        },
    )
    .map_err(ApiImportError::reading("users"))?;
    http.pages::<ApiUserAssignment>(
        access,
        account,
        "user_assignments",
        None,
        || pages.is_closed(),
        |page| {
            catalog.user_assignments.extend(page);
            Ok(())
        },
    )
    .map_err(ApiImportError::reading("user_assignments"))?;
    // Every state, every run: drafts tell which billed time stays open, and an
    // unchanged invoice costs a comparison, not a write.
    if !invoices_off {
        let mut total = None;
        http.cursor("invoices", None)
            .and_then(|mut cursor| {
                http.pages_from::<ApiInvoice>(
                    access,
                    account,
                    "invoices",
                    &mut cursor,
                    || pages.is_closed(),
                    |page, cursor| {
                        catalog.invoices.extend(page);
                        total = cursor.total();
                        Ok(())
                    },
                )
            })
            .map_err(ApiImportError::reading("invoices"))?;
        catalog.invoices_short = short_listing(catalog.invoices.len(), total);
    }
    window.see(&catalog.invoices);
    let (scan, since) = window.scan();
    catalog.entry_scan = Some(scan);
    pages
        .blocking_send(Page::Catalog(catalog))
        .context("Harvest import cancelled")?;
    http.pages(
        access,
        account,
        "time_entries",
        since,
        || pages.is_closed(),
        |page| {
            pages
                .blocking_send(Page::Entries(page))
                .context("Harvest import cancelled")
        },
    )
    .map_err(ApiImportError::reading("time_entries"))?;
    Ok(())
}

/// The worker keeps shared ownership of the close-on-drop session without
/// locking it. Cancelling SQL drops its transaction and receiver, but cannot
/// release the advisory lock until the in-flight blocking HTTP request exits.
/// This still needs only one pool connection, even when the pool maximum is one.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run(
    connection: PoolConnection<Postgres>,
    org_id: Uuid,
    currency: &str,
    mode: ImportMode,
    captured_at: DateTime<Utc>,
    (limited_access, invoices_off): (bool, bool),
    fetch: impl FnOnce(&mpsc::Sender<Page>) -> anyhow::Result<()> + Send + 'static,
    lease: Option<&crate::jobs::JobLease>,
) -> anyhow::Result<ImportReport> {
    run_inner(
        connection,
        org_id,
        Settings::Inline {
            currency,
            mode,
            captured_at,
            limited_access,
            invoices_off,
        },
        fetch,
        lease,
    )
    .await
}

async fn run_inner(
    connection: PoolConnection<Postgres>,
    org_id: Uuid,
    settings: Settings<'_>,
    fetch: impl FnOnce(&mpsc::Sender<Page>) -> anyhow::Result<()> + Send + 'static,
    lease: Option<&crate::jobs::JobLease>,
) -> anyhow::Result<ImportReport> {
    let session = Arc::new(Mutex::new(connection));
    let worker_session = session.clone();
    let (send, mut receive) = mpsc::channel(1);
    let worker = tokio::task::spawn_blocking(move || {
        let _keep_session = worker_session;
        fetch(&send)?;
        send.blocking_send(Page::Complete)
            .context("Harvest import cancelled")
    });
    let result = {
        let mut guard = session.lock().await;
        let work = async {
            match settings {
                Settings::Inline {
                    currency,
                    mode,
                    captured_at,
                    limited_access,
                    invoices_off,
                } => {
                    apply(
                        &mut guard,
                        org_id,
                        currency,
                        mode,
                        (captured_at, limited_access, invoices_off),
                        &mut receive,
                        lease,
                    )
                    .await
                }
                Settings::Durable(checkpoint) => {
                    durable::apply(
                        &mut guard,
                        org_id,
                        *checkpoint,
                        &mut receive,
                        lease.context("durable API import requires a lease")?,
                    )
                    .await
                }
            }
        };
        match lease {
            Some(lease) => lease.run(work).await,
            None => work.await,
        }
    };
    // Wake a backpressured producer on every SQL/error path before joining it.
    drop(receive);
    let fetched = worker.await.context("Harvest HTTP task failed");
    let mut connection = Arc::try_unwrap(session)
        .map_err(|_| anyhow::anyhow!("Harvest session is still in use"))?
        .into_inner();
    // Project manager flags the run committed, applied under the access gate.
    // A preview changes nothing, not even flags an earlier run left pending.
    let mut result = result;
    if let Ok(report) = &mut result
        && report.mode == ImportMode::Commit
        && matches!(fetched, Ok(Ok(())))
    {
        let applied = super::managers::apply(&mut connection, org_id).await;
        let unapplied = match applied {
            Ok(unapplied) => unapplied,
            Err(error) => {
                super::release_import(connection).await?;
                return Err(error);
            }
        };
        // A durable job has stored its report already; it logs these.
        for problem in unapplied {
            report.record(
                EntityType::Person,
                &RowOutcome::Errored {
                    source_location: format!("person {} permissions", problem.user_id),
                    reason: problem.reason,
                    person: None,
                    entry_kind: None,
                },
            );
        }
    }
    super::release_import(connection).await?;
    // Preserve the download failure rather than the consumer's missing-complete
    // error. A producer cancelled by a SQL failure must not hide that SQL error.
    match (result, fetched) {
        (Ok(report), Ok(Ok(()))) => Ok(report),
        (Err(error), Ok(Ok(()))) => Err(error),
        (Err(error), Ok(Err(fetch_error))) if error.is::<IncompleteDownload>() => Err(fetch_error),
        (Err(error), Err(fetch_error)) if error.is::<IncompleteDownload>() => Err(fetch_error),
        (Err(error), _) => Err(error),
        (_, Ok(Err(error))) | (_, Err(error)) => Err(error),
    }
}

async fn apply(
    connection: &mut PgConnection,
    org_id: Uuid,
    currency: &str,
    mode: ImportMode,
    (captured_at, limited_access, invoices_off): (DateTime<Utc>, bool, bool),
    pages: &mut mpsc::Receiver<Page>,
    lease: Option<&crate::jobs::JobLease>,
) -> anyhow::Result<ImportReport> {
    let Some(Page::Catalog(catalog)) = pages.recv().await else {
        return Err(IncompleteDownload.into());
    };
    let mut tx = begin_transaction(connection, org_id).await?;
    let org = OrgDefaults {
        org_id,
        default_currency: currency,
    };
    let mut cache = RunCache::default();
    cache.invoices_off = invoices_off;
    let mut report = ImportReport::new(SourceKind::HarvestApi, mode);
    report.invoice_scan = catalog.entry_scan;
    report.limited_access = limited_access;
    report.invoices_off = invoices_off;
    parents::apply(&mut tx, &mut cache, org, &catalog, &mut report).await?;
    let lookup = RowLookup::new(&catalog);
    let mut high_water = None;
    let mut missing_timestamp = false;
    loop {
        match pages.recv().await.ok_or(IncompleteDownload)? {
            Page::Entries(entries) => {
                for entry in &entries {
                    if let Some(timestamp) = entry.updated_at {
                        high_water = Some(
                            high_water.map_or(timestamp, |old: DateTime<Utc>| old.max(timestamp)),
                        );
                    } else {
                        missing_timestamp = true;
                    }
                }
                apply_rows(
                    &mut tx,
                    &mut cache,
                    &mut report,
                    org,
                    ApiSource::new(&lookup, &entries),
                )
                .await?;
            }
            Page::Complete => break,
            Page::Catalog(_) | Page::Batch(_) | Page::CatalogReady(..) => {
                bail!("unexpected Harvest catalog message")
            }
        }
    }
    super::finish_corrections(&mut tx, &mut cache, &mut report, org).await;
    advance_watermarks(
        &mut tx,
        org_id,
        &report,
        (high_water, missing_timestamp),
        super::api_source::invoice_mark(&catalog.invoices, captured_at),
        captured_at,
    )
    .await?;
    super::finish_import(tx, &mut report, lease).await?;
    Ok(report)
}

/// After an error-free commit: the entry watermark from the newest entry read,
/// and the invoice watermark that lets later runs read entries incrementally.
async fn advance_watermarks(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    report: &ImportReport,
    (high_water, missing_timestamp): (Option<DateTime<Utc>>, bool),
    invoice_mark: Option<DateTime<Utc>>,
    captured_at: DateTime<Utc>,
) -> anyhow::Result<()> {
    if report.mode != ImportMode::Commit {
        return Ok(());
    }
    if report.invoices_off {
        super::invoices::forget_invoice_mark(tx, org_id).await?;
    }
    // Errors, entry or invoice (Q10), hold the watermarks back so the next
    // run reads them again (`ImportReport::watermarks_held` says so).
    if report.error_count() != 0 {
        return Ok(());
    }
    let mut marks = Vec::new();
    if !missing_timestamp
        && let Some(high_water) = high_water
        && let Some(mark) = high_water
            .min(captured_at)
            .checked_sub_signed(chrono::Duration::seconds(1))
    {
        marks.push((EntityType::TimeEntry, mark));
    }
    if let Some(mark) = invoice_mark.filter(|_| !report.invoices_off) {
        marks.push((EntityType::Invoice, mark));
    }
    credentials::advance_watermark(&mut **tx, org_id, &marks).await
}

async fn begin_transaction(
    connection: &mut PgConnection,
    org_id: Uuid,
) -> anyhow::Result<Transaction<'_, Postgres>> {
    let mut tx = super::begin_import_transaction(connection, org_id).await?;
    // Fresh imports grow tables inside one transaction, before autovacuum can
    // analyze those rows. A plan cached against the initial tiny table can scan every
    // provenance row for each lookup. Re-plan only inside this import transaction.
    sqlx::query!("SET LOCAL plan_cache_mode = force_custom_plan")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_short_of_harvest_s_total_is_short() {
        assert_eq!(
            short_listing(1, Some(3)).as_deref(),
            Some("received 1 of the 3 invoices Harvest listed")
        );
        assert_eq!(short_listing(3, Some(3)), None);
        assert_eq!(short_listing(0, None), None);
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn import_batches_join_the_access_gate_before_resource_locks(pool: sqlx::PgPool) {
        let ids = crate::testing::seed(
            &pool,
            horae_core::permissions::catalog::BuiltInProfile::Administrator,
        )
        .await;
        let mut connection = pool.acquire().await.unwrap();
        let tx = begin_transaction(&mut connection, ids.org_id)
            .await
            .unwrap();
        let mut access = pool.begin().await.unwrap();
        let error = sqlx::query!(
            "SELECT id FROM organizations WHERE id=$1 FOR NO KEY UPDATE NOWAIT",
            ids.org_id
        )
        .fetch_one(&mut *access)
        .await
        .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("55P03")
        );
        access.rollback().await.unwrap();
        tx.commit().await.unwrap();

        let mut access = pool.begin().await.unwrap();
        crate::db::lock_organization(
            &mut access,
            ids.org_id,
            crate::db::OrganizationLock::AccessChange,
        )
        .await
        .unwrap();
        let holder = sqlx::query_scalar!("SELECT pg_backend_pid()")
            .fetch_one(&mut *access)
            .await
            .unwrap()
            .unwrap();
        let pending_pool = pool.clone();
        let pending = tokio::spawn(async move {
            let mut connection = pending_pool.acquire().await.unwrap();
            let tx = begin_transaction(&mut connection, ids.org_id)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        });
        crate::testing::wait_for_blocked(&pool, holder).await;
        access.commit().await.unwrap();
        pending.await.unwrap();
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn api_planning_policy_ends_with_the_transaction(pool: sqlx::PgPool) {
        let ids = crate::testing::seed(
            &pool,
            horae_core::permissions::catalog::BuiltInProfile::Administrator,
        )
        .await;
        let mut connection = pool.acquire().await.unwrap();
        connection.close_on_drop();
        sqlx::query!("SET plan_cache_mode = force_generic_plan")
            .execute(&mut *connection)
            .await
            .unwrap();
        for mode in [ImportMode::Commit, ImportMode::DryRun] {
            let mut tx = begin_transaction(&mut connection, ids.org_id)
                .await
                .unwrap();
            let during =
                sqlx::query_scalar!(r#"SELECT current_setting('plan_cache_mode') AS "mode!""#)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert_eq!(during, "force_custom_plan");
            match mode {
                ImportMode::Commit => tx.commit().await.unwrap(),
                ImportMode::DryRun => tx.rollback().await.unwrap(),
            }
            let after =
                sqlx::query_scalar!(r#"SELECT current_setting('plan_cache_mode') AS "mode!""#)
                    .fetch_one(&mut *connection)
                    .await
                    .unwrap();
            assert_eq!(after, "force_generic_plan");
        }
        connection.close().await.unwrap();
    }
}
