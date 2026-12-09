//! The Harvest mirror's pass (spec 027, US2): every entity read with
//! `updated_since` from its own watermark, in dependency order, through the
//! importer's resolve and apply code (research R-3).
//!
//! The pass differs from an incremental import in that every step reads only
//! what changed, catalog records are updated (an import only creates them),
//! task and user assignments are steps of their own, and each step stores its
//! watermark when it finishes. A step's watermark is its start minus
//! [`MARGIN`], or one second before its oldest failed or deferred record
//! when that is earlier ([`Floor`]), so a failing record is read again
//! without pinning the mark, and an interrupted pass resumes from the stored
//! marks (FR-013).
//!
//! Invoices are read before time entries, as the import reads them: an entry
//! is linked to its invoice through the run's cache, which the invoice step
//! fills. FR-012 lists time entries first; this order is the one the linking
//! needs.
//!
//! Each page commits in its own transaction under the import lock, so a pass
//! and an import never run together. Harvest wins: the records a pass writes
//! are read only while the mirror is on (PR 6), so there are no Horae edits to
//! keep, except for the time entries the import already protects.

mod assignments;
mod catalog;
pub(crate) mod differences;
mod entries;
mod guard;
pub mod job;
mod replay;
#[cfg(test)]
mod tests;
mod upstream;

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use horae_core::importers::harvest::types::{EntityType, ImportMode, SourceKind};
use serde::de::DeserializeOwned;
use sqlx::{PgConnection, PgPool};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::models::harvest_mirror::{
    MirrorEntity, MirrorEntityCounts, MirrorPassReport, MirrorRecordError, MirrorState,
    MirrorWatermark, PassScope, PauseReason,
};

use super::api_source::http::ApiHttp;
use super::api_source::{ApiInvoice, HarvestData};
use super::report::ImportReport;
use super::resolve::{ParentKind, RunCache};
use super::{ApiImportError, credentials, oauth};

#[cfg(test)]
pub(crate) use guard::guard;
pub use guard::{READ_ONLY, begin_replay_in};
pub use upstream::HarvestMirror;

/// Subtracted from a step's start to give its watermark: it covers records
/// Harvest committed while the step paged, and clock skew (research R-2).
/// Harvest's `updated_since` is exclusive, so a record at the bound itself is
/// read again by the margin, not lost.
pub const MARGIN: Duration = Duration::minutes(5);

/// The organization's mirror row, if it was ever turned on.
pub(crate) struct Mirror {
    pub state: MirrorState,
    pub authority_id: Uuid,
}

pub(crate) async fn load(conn: &mut PgConnection, org_id: Uuid) -> sqlx::Result<Option<Mirror>> {
    let row = sqlx::query!(
        "SELECT state, authority_id FROM harvest_mirrors WHERE org_id = $1",
        org_id
    )
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|row| Mirror {
        state: state_of(&row.state),
        authority_id: row.authority_id,
    }))
}

pub(crate) fn state_of(state: &str) -> MirrorState {
    match state {
        "on" => MirrorState::On,
        "paused" => MirrorState::Paused,
        _ => MirrorState::Off,
    }
}

pub(crate) fn reason_text(reason: PauseReason) -> &'static str {
    match reason {
        PauseReason::Administrator => "administrator",
        PauseReason::ConnectionRefused => "connection_refused",
        PauseReason::AuthorityLost => "authority_lost",
    }
}

/// Imports and account changes wait while the mirror is on or paused
/// (FR-018): both would write the records the mirror owns.
pub(crate) async fn mirrored(conn: &mut PgConnection, org_id: Uuid) -> sqlx::Result<bool> {
    Ok(load(conn, org_id)
        .await?
        .is_some_and(|mirror| mirror.state != MirrorState::Off))
}

/// Pauses an organization's mirror with `reason` and stops its schedule.
/// `actor` is `None` when the pass pauses it itself.
pub(crate) async fn pause_in(
    conn: &mut PgConnection,
    org_id: Uuid,
    reason: PauseReason,
    actor: Option<Uuid>,
) -> anyhow::Result<bool> {
    let paused = sqlx::query!(
        "UPDATE harvest_mirrors m SET state = 'paused', pause_reason = $2, updated_at = now(),
                refused_revision = CASE WHEN $3 THEN COALESCE(
                    (SELECT g.connection_revision FROM harvest_connection_generations g
                      WHERE g.org_id = m.org_id), 0) END
          WHERE m.org_id = $1 AND m.state = 'on'",
        org_id,
        reason_text(reason),
        reason == PauseReason::ConnectionRefused,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1;
    if paused {
        horae_jobs::set_schedule_enabled(conn, org_id, job::PASS_KIND, false).await?;
        audit(
            conn,
            org_id,
            actor,
            "harvest_mirror.paused",
            serde_json::json!({"reason": reason}),
        )
        .await?;
    }
    Ok(paused)
}

pub(crate) async fn audit(
    conn: &mut PgConnection,
    org_id: Uuid,
    actor: Option<Uuid>,
    action: &str,
    data: serde_json::Value,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO audit_log (id, org_id, actor_user_id, action, entity_type, entity_id, data)
         SELECT $1, $2, $3, $4, 'harvest_mirror', m.id, $5 FROM harvest_mirrors m WHERE m.org_id = $2",
        Uuid::now_v7(),
        org_id,
        actor,
        action,
        data,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Runs one pass for the organization, under the import lock. A mirror that
/// is off or paused makes the pass a no-op; a refused connection or a lost
/// authority pauses it (FR-017) and returns the refusal.
pub(crate) async fn run_pass(
    pool: &PgPool,
    org_id: Uuid,
    cfg: &crate::config::HarvestConfig,
    http: ApiHttp,
    scope: PassScope,
    job: Option<&horae_jobs::JobContext>,
) -> Result<MirrorPassReport, ApiImportError> {
    let mut connection = super::lock_import(pool, org_id).await?;
    let replay = Replay {
        pool,
        pass_job_id: job.map(horae_jobs::JobContext::id),
    };
    let work = in_session(&mut connection, replay, org_id, cfg, http, scope);
    // A cancelled or lost attempt stops between statements; what it committed
    // is complete pages, which the next pass reads again as unchanged.
    let result = match job {
        Some(job) => job
            .run(async { Ok(work.await) })
            .await
            .map_err(ApiImportError::from)
            .and_then(|result| result),
        None => work.await,
    };
    let result = match result {
        Err(
            ApiImportError::ReconnectRequired
            | ApiImportError::Forbidden
            | ApiImportError::CollectionForbidden(_)
            | ApiImportError::InvoicesForbidden,
        ) => {
            // The refusal itself is what the job reports; the pause makes the
            // schedule stop asking until an administrator renews the connection.
            pause_in(
                &mut connection,
                org_id,
                PauseReason::ConnectionRefused,
                None,
            )
            .await?;
            result
        }
        other => other,
    };
    // Project manager flags the pass committed, applied under the access gate.
    let mut result = result;
    if let Ok(report) = &mut result {
        let unapplied = match super::managers::apply(&mut connection, org_id).await {
            Ok(unapplied) => unapplied,
            Err(error) => {
                super::release_import(connection).await?;
                return Err(error.into());
            }
        };
        for problem in unapplied {
            let location = format!("person {} permissions", problem.user_id);
            error(report, MirrorEntity::Person, location, problem.reason);
        }
    }
    super::release_import(connection).await?;
    result
}

/// What the time entry step needs to replay entries (research R-12): its own
/// connections, apart from the pass's, and the pass's job.
#[derive(Clone, Copy)]
struct Replay<'p> {
    pool: &'p PgPool,
    pass_job_id: Option<Uuid>,
}

async fn in_session(
    conn: &mut PgConnection,
    replay: Replay<'_>,
    org_id: Uuid,
    cfg: &crate::config::HarvestConfig,
    http: ApiHttp,
    scope: PassScope,
) -> Result<MirrorPassReport, ApiImportError> {
    let mut report = MirrorPassReport::new(scope);
    let Some(mirror) = load(conn, org_id).await.map_err(anyhow::Error::from)? else {
        report.idle = Some(MirrorState::Off);
        return Ok(report);
    };
    if mirror.state != MirrorState::On {
        report.idle = Some(mirror.state);
        return Ok(report);
    }
    let authority = crate::ops::Actor::load_unlocked(
        conn,
        crate::ops::Caller::session(org_id, mirror.authority_id),
    )
    .await
    .map_err(|error| anyhow::anyhow!("loading the mirror's authority: {error}"))?;
    if !authority.administrator() {
        pause_in(conn, org_id, PauseReason::AuthorityLost, None).await?;
        report.idle = Some(MirrorState::Paused);
        return Ok(report);
    }
    let Some(mut connection) =
        credentials::load(&mut *conn, org_id, &cfg.encryption_key_hex).await?
    else {
        return Err(ApiImportError::ReconnectRequired);
    };
    if oauth::needs_refresh(connection.token_expires_at, Utc::now()) {
        let cfg_owned = cfg.clone();
        let refresh_token = connection.refresh_token.clone();
        let refreshed =
            tokio::task::spawn_blocking(move || oauth::refresh(&cfg_owned, &refresh_token))
                .await
                .map_err(|e| anyhow::anyhow!("Harvest HTTP task failed: {e}"))??;
        credentials::update_tokens(
            &mut *conn,
            org_id,
            &cfg.encryption_key_hex,
            &refreshed.access_token,
            &refreshed.refresh_token,
            refreshed.expires_at,
        )
        .await?;
        connection.access_token = refreshed.access_token;
    }
    // A manager sees only some assignments, with no 403 for the rest: the
    // pass goes on and its report says so. So does an account with its
    // invoices feature off, whose `/invoices` answers 403 to everyone.
    let (access, account) = (
        connection.access_token.clone(),
        connection.account_id.clone(),
    );
    let (http, facts) = tokio::task::spawn_blocking(move || {
        let mut http = http;
        let facts = http.access_roles(&access, &account).and_then(|roles| {
            let company = http.company(&access, &account, || false)?;
            Ok((super::limited(&roles), !company.invoice_feature))
        });
        (http, facts)
    })
    .await
    .map_err(|e| anyhow::anyhow!("Harvest HTTP task failed: {e}"))?;
    (report.limited_access, report.invoices_off) = facts?;
    let currency = sqlx::query_scalar!(
        "SELECT default_currency FROM organizations WHERE id = $1",
        org_id
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(anyhow::Error::from)?;
    let mut pass = Pass {
        conn,
        replay,
        org_id,
        currency,
        harvest: Harvest {
            http: Some(http),
            access: connection.access_token,
            account: connection.account_id,
            short: None,
        },
        marks: connection.watermark,
        scope,
        cache: RunCache::default(),
        report,
        projects: HashMap::new(),
        default_rates: HashMap::new(),
        floor: Floor::default(),
    };
    pass.cache.invoices_off = pass.report.invoices_off;
    pass.run().await?;
    Ok(pass.report)
}

/// The blocking HTTP client and what every request needs.
struct Harvest {
    /// Lent to the producer thread of the running fetch.
    http: Option<ApiHttp>,
    access: String,
    account: String,
    /// Set when the last fetch received fewer records than Harvest said it
    /// had: a page may have shifted under a deletion, so its step holds its
    /// mark.
    short: Option<String>,
}

/// One collection's pages, read on a blocking thread one page ahead of the
/// step applying them.
struct Fetch<T> {
    collection: &'static str,
    pages: mpsc::Receiver<Vec<T>>,
    producer: tokio::task::JoinHandle<(ApiHttp, anyhow::Result<Option<String>>)>,
}

/// How far Harvest's clock may be from Horae's before marks stop moving: the
/// margin covers less than its 5 minutes beyond it (research R-2).
const MAX_SKEW_SECS: i64 = 120;

/// Changed invoices applied per transaction: one of Harvest's pages.
const INVOICE_BATCH: usize = 2000;

impl Harvest {
    fn fetch<T: DeserializeOwned + Send + 'static>(
        &mut self,
        collection: &'static str,
        since: Option<DateTime<Utc>>,
    ) -> anyhow::Result<Fetch<T>> {
        let mut http = self
            .http
            .take()
            .ok_or_else(|| anyhow::anyhow!("Harvest client lost by an earlier step"))?;
        let (send, pages) = mpsc::channel(1);
        let (access, account) = (self.access.clone(), self.account.clone());
        let producer = tokio::task::spawn_blocking(move || {
            let mut received = 0u64;
            let result = http.cursor(collection, since).and_then(|mut cursor| {
                http.pages_from::<T>(
                    &access,
                    &account,
                    collection,
                    &mut cursor,
                    || send.is_closed(),
                    |page, _| {
                        received += page.len() as u64;
                        send.blocking_send(page)
                            .map_err(|_| anyhow::anyhow!("Harvest mirror pass cancelled"))
                    },
                )?;
                Ok(cursor
                    .total()
                    .filter(|&total| received < total)
                    .map(|total| {
                        format!("received {received} of the {total} {collection} Harvest listed")
                    }))
            });
            (http, result)
        });
        Ok(Fetch {
            collection,
            pages,
            producer,
        })
    }

    /// Takes the client back once the fetch's pages are all consumed.
    async fn finish<T>(&mut self, fetch: Fetch<T>) -> anyhow::Result<()> {
        drop(fetch.pages);
        let (http, result) = fetch
            .producer
            .await
            .map_err(|e| anyhow::anyhow!("Harvest HTTP task failed: {e}"))?;
        self.http = Some(http);
        // A step may read twice (task assignments, then projects): keep the
        // first shortfall for the step to report.
        if let Some(short) = result.map_err(ApiImportError::reading(fetch.collection))? {
            self.short.get_or_insert(short);
        }
        Ok(())
    }

    /// Harvest's clock minus ours, from the last response.
    fn skew_secs(&self) -> Option<i64> {
        self.http.as_ref()?.clock_skew_secs(&self.account)
    }

    /// Every page of a collection, for the small ones a step needs whole.
    async fn all<T: DeserializeOwned + Send + 'static>(
        &mut self,
        collection: &'static str,
        since: Option<DateTime<Utc>>,
    ) -> anyhow::Result<Vec<T>> {
        let mut fetch = self.fetch(collection, since)?;
        let mut records = Vec::new();
        while let Some(page) = fetch.pages.recv().await {
            records.extend(page);
        }
        self.finish(fetch).await?;
        Ok(records)
    }
}

/// Billing of a project as the assignment steps need it.
#[derive(Clone)]
struct Billing {
    bill_by: Option<String>,
}

struct Pass<'c> {
    conn: &'c mut PgConnection,
    replay: Replay<'c>,
    org_id: Uuid,
    currency: String,
    harvest: Harvest,
    /// The watermarks as loaded; steps advance the stored ones.
    marks: serde_json::Value,
    scope: PassScope,
    report: MirrorPassReport,
    cache: RunCache,
    /// The billing of every project this pass read, by Harvest id.
    projects: HashMap<i64, Billing>,
    /// The default billable rate of every person this pass read, by Harvest
    /// id: an assignment that uses it carries it on a project billed by
    /// person.
    default_rates: HashMap<i64, Option<serde_json::Number>>,
    /// The current step's failed and deferred records.
    floor: Floor,
}

/// The oldest record a step failed or deferred: its mark stays before it, so
/// the next pass reads it again, while everything newer moves on.
#[derive(Default)]
pub(super) struct Floor {
    oldest: Option<DateTime<Utc>>,
    /// A failure with no version to stay before (a short read, a record
    /// without `updated_at`): the step keeps its old mark.
    unknown: bool,
}

impl Floor {
    pub(super) fn hold(&mut self, version: Option<DateTime<Utc>>) {
        match version {
            Some(at) => self.oldest = Some(self.oldest.map_or(at, |oldest| oldest.min(at))),
            None => self.unknown = true,
        }
    }

    /// Where the step's mark goes instead of `at`, and whether a record
    /// held it there; `None` keeps the old mark.
    fn mark(&self, at: DateTime<Utc>) -> Option<(DateTime<Utc>, bool)> {
        if self.unknown {
            return None;
        }
        Some(match self.oldest {
            Some(oldest) => (at.min(oldest - Duration::seconds(1)), true),
            None => (at, false),
        })
    }
}

/// What a record's step did to it.
pub(super) enum Applied {
    Created,
    Updated,
    Skipped,
    /// Waits for this parent, which Horae does not have: see [`count`].
    Deferred(MirrorEntity, i64),
}

impl<'c> Pass<'c> {
    async fn run(&mut self) -> Result<(), ApiImportError> {
        self.people().await?;
        self.clients().await?;
        self.projects().await?;
        self.tasks().await?;
        self.task_assignments().await?;
        self.user_assignments().await?;
        let read = self.invoices().await?;
        self.time_entries(read).await?;
        self.unsupported(MirrorEntity::Expense, "expenses").await?;
        self.unsupported(MirrorEntity::Estimate, "estimates")
            .await?;
        sqlx::query!(
            "UPDATE harvest_mirrors SET last_success_at = now() WHERE org_id = $1",
            self.org_id
        )
        .execute(&mut *self.conn)
        .await
        .map_err(anyhow::Error::from)?;
        Ok(())
    }

    fn since(&self, entity: MirrorEntity) -> Option<DateTime<Utc>> {
        if self.scope == PassScope::Full {
            return None;
        }
        mark(&self.marks, entity)
    }

    /// Ends a step: stores its counts and its watermark, kept before its
    /// oldest failed or deferred record. A short read keeps the old mark.
    async fn finish_step(
        &mut self,
        mut counts: MirrorEntityCounts,
        started: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        if let Some((at, held)) = self.end_step(&mut counts).mark(started - MARGIN) {
            self.save_mark(counts.entity, at, held).await?;
        }
        self.report.entities.push(counts);
        Ok(())
    }

    /// Takes the step's floor, counting a short read as an error that keeps
    /// the old mark.
    fn end_step(&mut self, counts: &mut MirrorEntityCounts) -> Floor {
        let mut floor = std::mem::take(&mut self.floor);
        if let Some(reason) = self.harvest.short.take() {
            counts.errored += 1;
            error(
                &mut self.report,
                counts.entity,
                counts.entity.as_str().into(),
                reason,
            );
            floor.hold(None);
        }
        floor
    }

    /// Stores a watermark, unless Harvest's clock is too far from Horae's for
    /// the margin to cover: then the pass fails and the marks stay. `held`
    /// says a failed or deferred record kept it back.
    async fn save_mark(
        &mut self,
        entity: MirrorEntity,
        at: DateTime<Utc>,
        held: bool,
    ) -> anyhow::Result<()> {
        if let Some(skew) = self
            .harvest
            .skew_secs()
            .filter(|skew| skew.abs() > MAX_SKEW_SECS)
        {
            anyhow::bail!(
                "Harvest's clock is {skew} s from Horae's; watermarks stay where they are until \
                 the two agree within {MAX_SKEW_SECS} s"
            );
        }
        if let Some(marks) = self.marks.as_object_mut() {
            marks.insert(entity.as_str().into(), at.to_rfc3339().into());
        }
        sqlx::query!(
            "UPDATE harvest_credentials
                SET synced_watermark = synced_watermark || jsonb_build_object($2::text, $3::text)
              WHERE org_id = $1",
            self.org_id,
            entity.as_str(),
            at.to_rfc3339(),
        )
        .execute(&mut *self.conn)
        .await?;
        self.report.watermarks.push(MirrorWatermark {
            entity,
            at,
            age_secs: None,
            held,
        });
        Ok(())
    }

    /// Entities Horae does not model are read and counted, never applied
    /// (FR-016). A connection that may not read them counts none.
    async fn unsupported(
        &mut self,
        entity: MirrorEntity,
        collection: &'static str,
    ) -> Result<(), ApiImportError> {
        let started = Utc::now();
        let mut counts = MirrorEntityCounts::new(entity);
        match self
            .harvest
            .all::<serde_json::Value>(collection, self.since(entity))
            .await
        {
            Ok(records) => counts.unsupported = records.len() as u64,
            Err(error) if matches!(error.downcast_ref(), Some(horae_harvest::Error::Forbidden)) => {
            }
            Err(error) => return Err(error.into()),
        }
        self.finish_step(counts, started).await?;
        Ok(())
    }

    /// Fills the run cache with every parent earlier runs imported, so the
    /// importer's invoice and entry code resolves them by Harvest id.
    async fn seed_cache(&mut self) -> anyhow::Result<()> {
        let rows = sqlx::query!(
            r#"SELECT m.harvest_entity_type::text AS "kind!", m.harvest_import_id, m.horae_id,
                      u.email AS "email?"
                 FROM harvest_import_map m
                 LEFT JOIN users u ON u.id = m.horae_id AND u.org_id = m.org_id
                     AND m.harvest_entity_type = 'person'
                WHERE m.org_id = $1
                  AND m.harvest_entity_type IN ('client', 'project', 'task', 'person')"#,
            self.org_id,
        )
        .fetch_all(&mut *self.conn)
        .await?;
        for row in rows {
            let kind = match row.kind.as_str() {
                "client" => ParentKind::Client,
                "project" => ParentKind::Project,
                "task" => ParentKind::Task,
                _ => {
                    if let Some(email) = row.email {
                        self.cache.seed_user(&email, row.horae_id);
                    }
                    continue;
                }
            };
            self.cache
                .seed_parent(kind, row.harvest_import_id, row.horae_id);
        }
        Ok(())
    }

    /// Without an invoice mark, the entries are read in full, as an import
    /// reads them (`api_source::entry_scan`): the invoice code drops the mark
    /// when an invoice voided in Horae comes back, and only a full read links
    /// its time again. The entry step then stores the invoice mark, once it
    /// has paged through every entry, before the oldest errored invoice: that
    /// invoice is read again, and the entries are not read in full again.
    async fn invoices(&mut self) -> Result<EntryRead, ApiImportError> {
        let entity = MirrorEntity::Invoice;
        let started = Utc::now();
        self.seed_cache().await?;
        let mut counts = MirrorEntityCounts::new(entity);
        if self.report.invoices_off {
            // Nothing to read. Without a mark, the pass that finds the
            // feature back on reads every invoice and links their time, and
            // parity's snapshot (the oldest mark) does not wait on this one.
            super::invoices::forget_invoice_mark(&mut *self.conn, self.org_id)
                .await
                .map_err(anyhow::Error::from)?;
            if let Some(marks) = self.marks.as_object_mut() {
                marks.remove(entity.as_str());
            }
            self.report.entities.push(counts);
            return Ok(EntryRead {
                in_full: false,
                invoice_mark: None,
            });
        }
        // Every invoice, every pass: only the full listing shows which ones
        // Harvest deleted, and only the changed ones are applied.
        let since = self.since(entity);
        let mut listed = HashSet::new();
        let mut changed = Vec::new();
        let mut fetch = self.harvest.fetch::<ApiInvoice>("invoices", None)?;
        while let Some(page) = fetch.pages.recv().await {
            for invoice in page {
                listed.insert(invoice.id);
                if since.is_none_or(|since| invoice.updated_at >= since) {
                    changed.push(invoice);
                }
            }
        }
        self.harvest.finish(fetch).await?;
        let versions: HashMap<i64, DateTime<Utc>> = changed
            .iter()
            .map(|invoice| (invoice.id, invoice.updated_at))
            .collect();
        let data = HarvestData {
            invoices: changed,
            // The invoice code reports a short read with its skipped
            // deletion check, and that error keeps the old mark.
            invoices_short: self.harvest.short.take(),
            ..HarvestData::default()
        };
        // One transaction per batch, as per page before; the last one, empty
        // when nothing changed, removes the drafts Harvest deleted.
        let mut start = 0;
        loop {
            let end = (start + INVOICE_BATCH).min(data.invoices.len());
            let mut imported = ImportReport::new(SourceKind::HarvestApi, ImportMode::Commit);
            imported.limited_access = self.report.limited_access;
            let mut tx = super::begin_import_transaction(self.conn, self.org_id).await?;
            super::invoices::apply_batch(
                &mut tx,
                &mut self.cache,
                self.org_id,
                (&data, &listed),
                &mut imported,
                start..end,
            )
            .await?;
            tx.commit().await.map_err(anyhow::Error::from)?;
            fold(
                &mut self.report,
                &mut counts,
                &mut self.floor,
                &imported,
                EntityType::Invoice,
                |id| versions.get(&id).copied(),
            );
            self.report.drafts_removed.extend(imported.drafts_removed);
            self.report.drafts_unchecked |= imported.drafts_unchecked;
            if end == data.invoices.len() {
                break;
            }
            start = end;
        }
        // The invoice code drops the mark when a voided invoice comes back.
        let stored = sqlx::query_scalar!(
            "SELECT synced_watermark FROM harvest_credentials WHERE org_id = $1",
            self.org_id
        )
        .fetch_one(&mut *self.conn)
        .await
        .map_err(anyhow::Error::from)?;
        if stored.get(entity.as_str()).is_some() {
            self.finish_step(counts, started).await?;
            return Ok(EntryRead {
                in_full: false,
                invoice_mark: None,
            });
        }
        let floor = self.end_step(&mut counts);
        self.report.entities.push(counts);
        Ok(EntryRead {
            in_full: true,
            invoice_mark: floor.mark(started - MARGIN),
        })
    }
}

/// How the entry step reads, as the invoice step leaves it.
pub(super) struct EntryRead {
    /// Every entry, whatever the entry mark.
    in_full: bool,
    /// Stored once that full read has paged through every entry, with
    /// whether an errored invoice held it.
    invoice_mark: Option<(DateTime<Utc>, bool)>,
}

/// What a record is checked against when it is counted.
#[derive(Clone, Copy)]
pub(super) struct Seen<'a> {
    /// The watermarks as this pass has advanced them.
    pub marks: &'a serde_json::Value,
    /// The record's Harvest version.
    pub updated_at: Option<DateTime<Utc>>,
}

/// Counts one record's outcome; a failure is reported with `location`.
///
/// A record waiting for a parent Horae does not have is deferred while the
/// parent may be newer than its step's mark: Harvest created it after the
/// step read. Once the parent's mark is past the record, the parent should
/// have been read before it, so it errored or was removed in Horae: the
/// record is an error, shown as one, rather than a wait that never ends.
/// Either way the step's mark stays before it (`floor`).
fn count(
    report: &mut MirrorPassReport,
    counts: &mut MirrorEntityCounts,
    floor: &mut Floor,
    seen: Seen<'_>,
    result: Result<Applied, super::resolve::RowFailure>,
    location: impl FnOnce() -> String,
) {
    if matches!(result, Ok(Applied::Deferred(..)) | Err(_)) {
        floor.hold(seen.updated_at);
    }
    match result {
        Ok(Applied::Created) => counts.created += 1,
        Ok(Applied::Updated) => counts.updated += 1,
        Ok(Applied::Skipped) => counts.skipped += 1,
        Ok(Applied::Deferred(parent, id)) => {
            let missing = format!("{} {id} is not in Horae", parent.as_str());
            let read_past = mark(seen.marks, parent)
                .zip(seen.updated_at)
                .is_some_and(|(mark, updated_at)| mark > updated_at);
            if read_past {
                counts.errored += 1;
                let reason = format!("{missing}: it failed or was removed there");
                error(report, counts.entity, location(), reason);
            } else {
                counts.deferred += 1;
                defer(report, counts.entity, location(), format!("{missing} yet"));
            }
        }
        Err(failure) => {
            counts.errored += 1;
            error(report, counts.entity, location(), failure.reason);
        }
    }
}

fn defer(report: &mut MirrorPassReport, entity: MirrorEntity, location: String, reason: String) {
    if report.deferred.len() < MirrorPassReport::ERRORS_KEPT {
        report.deferred.push(MirrorRecordError {
            entity,
            location,
            reason,
        });
    } else {
        report.omitted_deferred += 1;
    }
}

fn error(report: &mut MirrorPassReport, entity: MirrorEntity, location: String, reason: String) {
    if report.errors.len() < MirrorPassReport::ERRORS_KEPT {
        report.errors.push(MirrorRecordError {
            entity,
            location,
            reason,
        });
    } else {
        report.omitted_errors += 1;
    }
}

/// Folds what the importer's own report counted for one entity, keeping the
/// step's mark before each errored record: `version` gives a record's
/// `updated_at` by the Harvest id its location names ("invoice 51 (1002)",
/// "time_entry 12").
fn fold(
    report: &mut MirrorPassReport,
    counts: &mut MirrorEntityCounts,
    floor: &mut Floor,
    imported: &ImportReport,
    entity: EntityType,
    version: impl Fn(i64) -> Option<DateTime<Utc>>,
) {
    let summary = imported.summary.counts(entity);
    counts.created += summary.created;
    counts.updated += summary.updated;
    counts.skipped += summary.skipped;
    counts.errored += summary.errored;
    let rows: Vec<_> = imported
        .row_errors
        .iter()
        .filter(|row| row.entity == entity)
        .collect();
    if (rows.len() as u64) < summary.errored {
        // An error with no row to place it: keep the old mark.
        floor.hold(None);
    }
    for row in rows {
        let id = row
            .source_location
            .split_whitespace()
            .nth(1)
            .and_then(|id| id.parse().ok());
        floor.hold(id.and_then(&version));
        error(
            report,
            counts.entity,
            row.source_location.clone(),
            row.reason.clone(),
        );
    }
}

/// A record's provenance: the Horae row it was written to.
pub(super) struct Known {
    pub horae_id: Uuid,
}

pub(super) async fn known(
    conn: &mut PgConnection,
    org_id: Uuid,
    entity: MirrorEntity,
    harvest_id: i64,
) -> sqlx::Result<Option<Known>> {
    let horae_id = sqlx::query_scalar!(
        "SELECT horae_id FROM harvest_import_map
          WHERE org_id = $1 AND harvest_entity_type = $2::text::harvest_entity_type
            AND harvest_import_id = $3",
        org_id,
        entity.as_str(),
        harvest_id,
    )
    .fetch_optional(conn)
    .await?;
    Ok(horae_id.map(|horae_id| Known { horae_id }))
}

/// Records the Harvest version a record was written from, unless provenance
/// already has it: an unchanged record writes nothing (FR-014).
pub(super) async fn remember(
    conn: &mut PgConnection,
    org_id: Uuid,
    entity: MirrorEntity,
    harvest_id: i64,
    horae_id: Uuid,
    version: Option<DateTime<Utc>>,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO harvest_import_map
           (org_id, harvest_entity_type, harvest_import_id, horae_id, harvest_updated_at)
         VALUES ($1, $2::text::harvest_entity_type, $3, $4, $5)
         ON CONFLICT (org_id, harvest_entity_type, harvest_import_id) DO UPDATE
            SET horae_id = EXCLUDED.horae_id, harvest_updated_at = EXCLUDED.harvest_updated_at
          WHERE (harvest_import_map.horae_id, harvest_import_map.harvest_updated_at)
                IS DISTINCT FROM (EXCLUDED.horae_id, EXCLUDED.harvest_updated_at)",
        org_id,
        entity.as_str(),
        harvest_id,
        horae_id,
        version as Option<DateTime<Utc>>,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Harvest's decimal money as minor units, converted as the import converts
/// it.
pub(super) fn cents(
    value: Option<&serde_json::Number>,
) -> Result<Option<i64>, super::resolve::RowFailure> {
    value
        .map(|value| {
            horae_core::importers::harvest::convert::money_to_cents(&super::api_source::decimal(
                value,
            ))
        })
        .transpose()
        .map_err(Into::into)
}

/// An entity's stored watermark.
fn mark(marks: &serde_json::Value, entity: MirrorEntity) -> Option<DateTime<Utc>> {
    marks
        .get(entity.as_str())
        .and_then(serde_json::Value::as_str)
        .and_then(|mark| DateTime::parse_from_rfc3339(mark).ok())
        .map(|mark| mark.with_timezone(&Utc))
}
