//! API page and parent-batch checkpoints, committed under the job's lease fence.

use anyhow::{Context, bail, ensure};
use chrono::{DateTime, Utc};
use horae_core::importers::harvest::types::{ImportMode, SourceKind, SyncScope};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sqlx::{Acquire, PgConnection, Postgres, Transaction, pool::PoolConnection};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::super::api_source::http::{ApiHttp, PageCursor};
use super::super::api_source::{
    ApiClient, ApiInvoice, ApiProject, ApiSource, ApiTask, ApiTaskAssignment, ApiTimeEntry,
    ApiUser, ApiUserAssignment, EntryWindow, HarvestData, RowLookup, invoice_mark,
};
use super::super::report::ImportReport;
use super::super::resolve::{OrgDefaults, RunCache, preview::forget_lost_people};
use super::super::{apply_rows, parents};
use super::{IncompleteDownload, Page, Settings, begin_transaction};
use crate::jobs::JobLease;

const PARENT_BATCH: usize = 500;

mod preview;
use preview::ApiPreview;

#[derive(Serialize, Deserialize)]
pub(in crate::importers::harvest) struct Request {
    pub account_id: String,
    pub currency: String,
    pub sync: SyncScope,
    #[serde(deserialize_with = "Option::deserialize")]
    pub since: Option<DateTime<Utc>>,
    /// The invoice watermark when the run was requested; absent from
    /// requests saved before invoices were imported.
    #[serde(default)]
    pub invoice_mark: Option<DateTime<Utc>>,
    pub captured_at: DateTime<Utc>,
    /// The connected Harvest user is not an administrator (checked again on
    /// every attempt; a resumed report keeps it once set).
    #[serde(default)]
    pub limited_access: bool,
    /// The account's invoices feature was off when the run started; a
    /// resumed attempt keeps it, whatever Harvest says by then.
    #[serde(default)]
    pub invoices_off: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Collection {
    Clients,
    Projects,
    Tasks,
    TaskAssignments,
    Users,
    UserAssignments,
    Invoices,
    TimeEntries,
}

impl Collection {
    fn name(self) -> &'static str {
        match self {
            Self::Clients => "clients",
            Self::Projects => "projects",
            Self::Tasks => "tasks",
            Self::TaskAssignments => "task_assignments",
            Self::Users => "users",
            Self::UserAssignments => "user_assignments",
            Self::Invoices => "invoices",
            Self::TimeEntries => "time_entries",
        }
    }

    fn next(self) -> Option<Self> {
        match self {
            Self::Clients => Some(Self::Projects),
            Self::Projects => Some(Self::Tasks),
            Self::Tasks => Some(Self::TaskAssignments),
            Self::TaskAssignments => Some(Self::Users),
            Self::Users => Some(Self::UserAssignments),
            Self::UserAssignments => Some(Self::Invoices),
            Self::Invoices => Some(Self::TimeEntries),
            Self::TimeEntries => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::importers::harvest) struct Download {
    collection: Collection,
    page: PageCursor,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Checkpoint {
    version: u8,
    request: Request,
    download: Download,
    catalog: HarvestData,
    parent_offset: usize,
    report: ImportReport,
    cache: RunCache,
    #[serde(deserialize_with = "Option::deserialize")]
    high_water: Option<DateTime<Utc>>,
    missing_timestamp: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preview: Option<ApiPreview>,
    /// The invoice watermark this run stores, kept once the invoices are
    /// applied and dropped from `catalog`.
    #[serde(default)]
    applied_invoice_mark: Option<DateTime<Utc>>,
}

impl Checkpoint {
    /// Once the last invoice is applied, entries need only the run cache's
    /// invoice slots. Every page saves the checkpoint, so keeping 2,000
    /// invoices and their lines in it made a job a fifth slower (SC-006).
    fn drop_applied_invoices(&mut self) {
        if self.parent_offset < self.parent_count() || self.catalog.invoices.is_empty() {
            return;
        }
        self.applied_invoice_mark = invoice_mark(&self.catalog.invoices, self.request.captured_at);
        self.parent_offset -= self.catalog.invoices.len();
        self.catalog.invoices = Vec::new();
    }

    fn parent_count(&self) -> usize {
        self.catalog.clients.len()
            + self.catalog.projects.len()
            + self.catalog.tasks.len()
            + self.catalog.task_assignments.len()
            + self.catalog.users.len()
            + self.catalog.user_assignments.len()
            + self.catalog.invoices.len()
    }

    async fn save(
        &self,
        connection: &mut PgConnection,
        lease: &JobLease,
        phase: &str,
    ) -> anyhow::Result<()> {
        let (report, count) = super::super::job_report(&self.report)?;
        let total = match phase {
            "catalog" => Some(u64::try_from(self.parent_count())?),
            "time_entries" => self.download.page.total(),
            _ => None,
        };
        lease
            .save_checkpoint(
                connection,
                &serde_json::to_value(self)?,
                &report,
                phase,
                count,
                total.map(i64::try_from).transpose()?,
            )
            .await
    }
}

async fn finish_simulation(
    preview: &mut Option<ApiPreview>,
    cache: &RunCache,
    mut batch: Transaction<'_, Postgres>,
    org_id: Uuid,
    page_ids: &[i64],
) -> anyhow::Result<()> {
    if let Some(preview) = preview {
        preview.capture(&mut batch, org_id, cache, page_ids).await?;
        batch.rollback().await?;
    } else {
        batch.commit().await?;
    }
    Ok(())
}

enum Rows {
    Clients(Vec<ApiClient>),
    Projects(Vec<ApiProject>),
    Tasks(Vec<ApiTask>),
    TaskAssignments(Vec<ApiTaskAssignment>),
    Users(Vec<ApiUser>),
    UserAssignments(Vec<ApiUserAssignment>),
    Invoices(Vec<ApiInvoice>),
    Entries(Vec<ApiTimeEntry>),
}

pub(in crate::importers::harvest) struct Batch {
    rows: Rows,
    next: Download,
}

pub(in crate::importers::harvest) async fn run(
    mut connection: PoolConnection<Postgres>,
    org_id: Uuid,
    request: Request,
    mode: ImportMode,
    access: String,
    http: ApiHttp,
    lease: &JobLease,
) -> anyhow::Result<ImportReport> {
    let limited_access = request.limited_access;
    let loaded = async {
        lease.check_organization(org_id)?;
        if let Some(saved) = lease.load_checkpoint(&mut connection).await? {
            let saved: Checkpoint =
                serde_json::from_value(saved).context("invalid API import checkpoint")?;
            ensure!(
                matches!(saved.version, 1 | 2)
                    && (saved.version == 2 || saved.report.archived_error_count() == 0),
                "unsupported API import checkpoint version"
            );
            ensure!(
                saved.request.account_id == request.account_id,
                "API checkpoint account mismatch"
            );
            ensure!(
                saved.request.sync == request.sync
                    && saved.report.mode == mode
                    && saved.preview.is_some() == (mode == ImportMode::DryRun)
                    && saved.report.source == SourceKind::HarvestApi,
                "API checkpoint request mismatch"
            );
            ensure!(
                saved.parent_offset <= saved.parent_count(),
                "invalid API parent checkpoint offset"
            );
            ensure!(
                saved.parent_offset == 0 || saved.download.collection == Collection::TimeEntries,
                "API parent checkpoint precedes catalog completion"
            );
            Ok(saved)
        } else {
            Ok(Checkpoint {
                version: 1,
                request,
                download: Download {
                    collection: Collection::Clients,
                    page: http.cursor("clients", None)?,
                },
                catalog: HarvestData::default(),
                parent_offset: 0,
                report: ImportReport::new(SourceKind::HarvestApi, mode),
                cache: RunCache::default(),
                high_water: None,
                missing_timestamp: false,
                preview: (mode == ImportMode::DryRun).then(ApiPreview::default),
                applied_invoice_mark: None,
            })
        }
    }
    .await;
    let mut checkpoint = match loaded {
        Ok(checkpoint) => checkpoint,
        Err(error) => {
            super::super::release_import(connection).await?;
            return Err(error);
        }
    };
    checkpoint.report.limited_access |= limited_access;
    // The attempt that started the run decides: its catalog, cursor and
    // invoice pages all follow that one read of the feature.
    let invoices_off = checkpoint.request.invoices_off;
    checkpoint.report.invoices_off = invoices_off;
    checkpoint.cache.invoices_off = invoices_off;
    let download = checkpoint.download.clone();
    let account = checkpoint.request.account_id.clone();
    let voided = match super::super::invoices::voided_versions(&mut connection, org_id).await {
        Ok(voided) => voided,
        Err(error) => {
            super::super::release_import(connection).await?;
            return Err(error.into());
        }
    };
    let mut window = EntryWindow::new(
        checkpoint.request.since,
        checkpoint.request.invoice_mark,
        voided,
    );
    // A resumed run has already received some invoice pages.
    window.see(&checkpoint.catalog.invoices);
    super::run_inner(
        connection,
        org_id,
        Settings::Durable(Box::new(checkpoint)),
        move |pages| {
            fetch(
                http,
                &access,
                &account,
                window,
                download,
                invoices_off,
                pages,
            )
        },
        Some(lease),
    )
    .await
}

fn fetch(
    mut http: ApiHttp,
    access: &str,
    account: &str,
    mut window: EntryWindow,
    mut download: Download,
    invoices_off: bool,
    pages: &mpsc::Sender<Page>,
) -> anyhow::Result<()> {
    loop {
        match download.collection {
            Collection::Clients => fetch_pages(
                &mut http,
                (access, account),
                &mut download,
                pages,
                Rows::Clients,
            )?,
            Collection::Projects => fetch_pages(
                &mut http,
                (access, account),
                &mut download,
                pages,
                Rows::Projects,
            )?,
            Collection::Tasks => fetch_pages(
                &mut http,
                (access, account),
                &mut download,
                pages,
                Rows::Tasks,
            )?,
            Collection::TaskAssignments => fetch_pages(
                &mut http,
                (access, account),
                &mut download,
                pages,
                Rows::TaskAssignments,
            )?,
            Collection::Users => fetch_pages(
                &mut http,
                (access, account),
                &mut download,
                pages,
                Rows::Users,
            )?,
            Collection::UserAssignments => fetch_pages(
                &mut http,
                (access, account),
                &mut download,
                pages,
                Rows::UserAssignments,
            )?,
            Collection::Invoices if invoices_off => {}
            Collection::Invoices => {
                fetch_pages(&mut http, (access, account), &mut download, pages, |page| {
                    window.see(&page);
                    Rows::Invoices(page)
                })?
            }
            Collection::TimeEntries => fetch_pages(
                &mut http,
                (access, account),
                &mut download,
                pages,
                Rows::Entries,
            )?,
        }
        let Some(collection) = download.collection.next() else {
            return Ok(());
        };
        if collection == Collection::TimeEntries {
            let (scan, since) = window.scan();
            download = Download {
                collection,
                page: http.cursor(collection.name(), since)?,
            };
            pages
                .blocking_send(Page::CatalogReady(Box::new(download.clone()), scan))
                .context("Harvest import cancelled")?;
        } else {
            download = Download {
                collection,
                page: http.cursor(collection.name(), None)?,
            };
        }
    }
}

fn fetch_pages<T: DeserializeOwned>(
    http: &mut ApiHttp,
    (access, account): (&str, &str),
    download: &mut Download,
    pages: &mpsc::Sender<Page>,
    mut rows: impl FnMut(Vec<T>) -> Rows,
) -> anyhow::Result<()> {
    let collection = download.collection;
    http.pages_from(
        access,
        account,
        collection.name(),
        &mut download.page,
        || pages.is_closed(),
        |page, cursor| {
            pages
                .blocking_send(Page::Batch(Box::new(Batch {
                    rows: rows(page),
                    next: Download {
                        collection,
                        page: cursor.clone(),
                    },
                })))
                .context("Harvest import cancelled")
        },
    )
    .map_err(super::super::ApiImportError::reading(collection.name()))
}

pub(super) async fn apply(
    connection: &mut PgConnection,
    org_id: Uuid,
    mut checkpoint: Checkpoint,
    pages: &mut mpsc::Receiver<Page>,
    lease: &JobLease,
) -> anyhow::Result<ImportReport> {
    while checkpoint.download.collection != Collection::TimeEntries {
        match pages.recv().await.ok_or(IncompleteDownload)? {
            Page::Batch(batch) => {
                match batch.rows {
                    Rows::Clients(rows) => checkpoint.catalog.clients.extend(rows),
                    Rows::Projects(rows) => checkpoint.catalog.projects.extend(rows),
                    Rows::Tasks(rows) => checkpoint.catalog.tasks.extend(rows),
                    Rows::TaskAssignments(rows) => checkpoint.catalog.task_assignments.extend(rows),
                    Rows::Users(rows) => checkpoint.catalog.users.extend(rows),
                    Rows::UserAssignments(rows) => checkpoint.catalog.user_assignments.extend(rows),
                    Rows::Invoices(rows) => {
                        checkpoint.catalog.invoices.extend(rows);
                        // The last page's count is the one that stands.
                        checkpoint.catalog.invoices_short = super::short_listing(
                            checkpoint.catalog.invoices.len(),
                            batch.next.page.total(),
                        );
                    }
                    Rows::Entries(_) => bail!("API entries preceded catalog completion"),
                }
                checkpoint.download = batch.next;
                let mut tx = begin_transaction(connection, org_id).await?;
                checkpoint
                    .save(
                        &mut tx,
                        lease,
                        &format!("download_{}", checkpoint.download.collection.name()),
                    )
                    .await?;
                tx.commit().await?;
            }
            Page::CatalogReady(next, scan) => {
                checkpoint.download = *next;
                checkpoint.report.invoice_scan = Some(scan);
            }
            _ => return Err(IncompleteDownload.into()),
        }
    }
    while checkpoint.parent_offset < checkpoint.parent_count() {
        let end = checkpoint
            .parent_offset
            .saturating_add(PARENT_BATCH)
            .min(checkpoint.parent_count());
        let mut tx = begin_transaction(connection, org_id).await?;
        let mut batch = tx.begin().await?;
        if let Some(preview) = &checkpoint.preview {
            let lost = preview.restore(&mut batch, org_id, &[]).await?;
            forget_lost_people(&mut checkpoint.cache, &mut checkpoint.report, lost);
        }
        parents::apply_batch(
            &mut batch,
            &mut checkpoint.cache,
            OrgDefaults {
                org_id,
                default_currency: &checkpoint.request.currency,
            },
            &checkpoint.catalog,
            &mut checkpoint.report,
            checkpoint.parent_offset..end,
        )
        .await?;
        checkpoint.parent_offset = end;
        checkpoint.drop_applied_invoices();
        finish_simulation(
            &mut checkpoint.preview,
            &checkpoint.cache,
            batch,
            org_id,
            &[],
        )
        .await?;
        lease
            .archive_report(&mut tx, &mut checkpoint.report)
            .await?;
        if checkpoint.report.archived_error_count() > 0 {
            checkpoint.version = 2;
        }
        checkpoint.save(&mut tx, lease, "catalog").await?;
        tx.commit().await?;
    }
    let lookup = RowLookup::new(&checkpoint.catalog);
    loop {
        match pages.recv().await.ok_or(IncompleteDownload)? {
            Page::Batch(batch) => {
                let Rows::Entries(entries) = batch.rows else {
                    bail!("unexpected repeated API catalog")
                };
                let page_ids = entries.iter().map(|entry| entry.id).collect::<Vec<_>>();
                for entry in &entries {
                    if let Some(timestamp) = entry.updated_at {
                        checkpoint.high_water = Some(
                            checkpoint
                                .high_water
                                .map_or(timestamp, |old| old.max(timestamp)),
                        );
                    } else {
                        checkpoint.missing_timestamp = true;
                    }
                }
                let mut tx = begin_transaction(connection, org_id).await?;
                let mut simulation = tx.begin().await?;
                if let Some(preview) = &checkpoint.preview {
                    let lost = preview.restore(&mut simulation, org_id, &page_ids).await?;
                    forget_lost_people(&mut checkpoint.cache, &mut checkpoint.report, lost);
                    checkpoint
                        .cache
                        .set_simulated_entries(preview.versions(&page_ids));
                }
                apply_rows(
                    &mut simulation,
                    &mut checkpoint.cache,
                    &mut checkpoint.report,
                    OrgDefaults {
                        org_id,
                        default_currency: &checkpoint.request.currency,
                    },
                    ApiSource::new(&lookup, &entries),
                )
                .await?;
                // A preview rolls each page back, so a later page has no
                // original to offer: report the page's leftovers with it.
                if checkpoint.preview.is_some() {
                    super::super::finish_corrections(
                        &mut simulation,
                        &mut checkpoint.cache,
                        &mut checkpoint.report,
                        OrgDefaults {
                            org_id,
                            default_currency: &checkpoint.request.currency,
                        },
                    )
                    .await;
                }
                checkpoint.download = batch.next;
                finish_simulation(
                    &mut checkpoint.preview,
                    &checkpoint.cache,
                    simulation,
                    org_id,
                    &page_ids,
                )
                .await?;
                lease
                    .archive_report(&mut tx, &mut checkpoint.report)
                    .await?;
                if checkpoint.report.archived_error_count() > 0 {
                    checkpoint.version = 2;
                }
                checkpoint.save(&mut tx, lease, "time_entries").await?;
                tx.commit().await?;
            }
            Page::Complete => break,
            _ => bail!("unexpected API checkpoint message"),
        }
    }
    let mut tx = begin_transaction(connection, org_id).await?;
    super::super::finish_corrections(
        &mut tx,
        &mut checkpoint.cache,
        &mut checkpoint.report,
        OrgDefaults {
            org_id,
            default_currency: &checkpoint.request.currency,
        },
    )
    .await;
    super::advance_watermarks(
        &mut tx,
        org_id,
        &checkpoint.report,
        (checkpoint.high_water, checkpoint.missing_timestamp),
        checkpoint
            .applied_invoice_mark
            .or_else(|| invoice_mark(&checkpoint.catalog.invoices, checkpoint.request.captured_at)),
        checkpoint.request.captured_at,
    )
    .await?;
    lease
        .archive_report(&mut tx, &mut checkpoint.report)
        .await?;
    let (report, processed) = super::super::job_report(&checkpoint.report)?;
    ensure!(
        lease.complete(&mut tx, &report, processed).await?,
        "job execution interrupted or lease lost"
    );
    tx.commit().await?;
    Ok(checkpoint.report)
}
