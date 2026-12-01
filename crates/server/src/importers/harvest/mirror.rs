//! The Harvest mirror's pass (spec 027, US2): every entity read with
//! `updated_since` from its own watermark, in dependency order, through the
//! importer's resolve and apply code (research R-3).
//!
//! The pass differs from an incremental import in that every step reads only
//! what changed, catalog records are updated (an import only creates them),
//! task and user assignments are steps of their own, and each step stores its
//! watermark when it finishes. A step's watermark is its start minus
//! [`MARGIN`], and only a step without errors or deferred records advances
//! it, so an interrupted pass resumes from the stored marks (FR-013).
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
pub mod job;
mod replay;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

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
        "UPDATE harvest_mirrors SET state = 'paused', pause_reason = $2, updated_at = now()
          WHERE org_id = $1 AND state = 'on'",
        org_id,
        reason_text(reason),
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
        Err(ApiImportError::ReconnectRequired | ApiImportError::Forbidden) => {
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
        },
        marks: connection.watermark,
        scope,
        report,
        cache: RunCache::default(),
        projects: HashMap::new(),
    };
    pass.run().await?;
    Ok(pass.report)
}

/// The blocking HTTP client and what every request needs.
struct Harvest {
    /// Lent to the producer thread of the running fetch.
    http: Option<ApiHttp>,
    access: String,
    account: String,
}

/// One collection's pages, read on a blocking thread one page ahead of the
/// step applying them.
struct Fetch<T> {
    pages: mpsc::Receiver<Vec<T>>,
    producer: tokio::task::JoinHandle<(ApiHttp, anyhow::Result<()>)>,
}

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
            let result = http.pages::<T>(
                &access,
                &account,
                collection,
                since,
                || send.is_closed(),
                |page| {
                    send.blocking_send(page)
                        .map_err(|_| anyhow::anyhow!("Harvest mirror pass cancelled"))
                },
            );
            (http, result)
        });
        Ok(Fetch { pages, producer })
    }

    /// Takes the client back once the fetch's pages are all consumed.
    async fn finish<T>(&mut self, fetch: Fetch<T>) -> anyhow::Result<()> {
        drop(fetch.pages);
        let (http, result) = fetch
            .producer
            .await
            .map_err(|e| anyhow::anyhow!("Harvest HTTP task failed: {e}"))?;
        self.http = Some(http);
        result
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
    hourly_rate: Option<serde_json::Number>,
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
}

/// What a record's step did to it.
pub(super) enum Applied {
    Created,
    Updated,
    Skipped,
    /// Waits for a parent this pass has not seen: read again next pass.
    Deferred,
}

impl<'c> Pass<'c> {
    async fn run(&mut self) -> Result<(), ApiImportError> {
        self.people().await?;
        self.clients().await?;
        self.projects().await?;
        self.tasks().await?;
        self.task_assignments().await?;
        self.user_assignments().await?;
        let invoice_mark = self.invoices().await?;
        self.time_entries(invoice_mark).await?;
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

    /// Ends a step: stores its counts and, when nothing held it back, its
    /// watermark.
    async fn finish_step(
        &mut self,
        counts: MirrorEntityCounts,
        started: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        if counts.errored == 0 && counts.deferred == 0 {
            self.save_mark(counts.entity, started - MARGIN).await?;
        }
        self.report.entities.push(counts);
        Ok(())
    }

    async fn save_mark(&mut self, entity: MirrorEntity, at: DateTime<Utc>) -> anyhow::Result<()> {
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
        self.report.watermarks.push(MirrorWatermark { entity, at });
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
    /// its time again. Returns the invoice step's start in that case, for the
    /// entry step to store as the invoice mark once it has read everything.
    async fn invoices(&mut self) -> Result<Option<DateTime<Utc>>, ApiImportError> {
        let entity = MirrorEntity::Invoice;
        let started = Utc::now();
        self.seed_cache().await?;
        let mut counts = MirrorEntityCounts::new(entity);
        let mut fetch = self
            .harvest
            .fetch::<ApiInvoice>("invoices", self.since(entity))?;
        while let Some(page) = fetch.pages.recv().await {
            let data = HarvestData {
                invoices: page,
                ..HarvestData::default()
            };
            let mut imported = ImportReport::new(SourceKind::HarvestApi, ImportMode::Commit);
            let mut tx = super::begin_import_transaction(self.conn, self.org_id).await?;
            super::invoices::apply_batch(
                &mut tx,
                &mut self.cache,
                self.org_id,
                &data,
                &mut imported,
                0..data.invoices.len(),
            )
            .await?;
            tx.commit().await.map_err(anyhow::Error::from)?;
            counts.skipped += imported.invoices_skipped_drafts + imported.invoices_voided_drafts;
            fold(
                &mut self.report,
                &mut counts,
                &imported,
                EntityType::Invoice,
            );
        }
        self.harvest.finish(fetch).await?;
        // The invoice code drops the mark when a voided invoice comes back.
        let stored = sqlx::query_scalar!(
            "SELECT synced_watermark FROM harvest_credentials WHERE org_id = $1",
            self.org_id
        )
        .fetch_one(&mut *self.conn)
        .await
        .map_err(anyhow::Error::from)?;
        let entries_in_full = stored.get(entity.as_str()).is_none();
        if entries_in_full && counts.errored == 0 {
            // Stored by the entry step, once it has read every entry.
            self.report.entities.push(counts);
        } else {
            self.finish_step(counts, started).await?;
        }
        Ok(entries_in_full.then_some(started))
    }
}

/// Counts one record's outcome; a failure is reported with `location`.
fn count(
    report: &mut MirrorPassReport,
    counts: &mut MirrorEntityCounts,
    result: Result<Applied, super::resolve::RowFailure>,
    location: impl FnOnce() -> String,
) {
    match result {
        Ok(Applied::Created) => counts.created += 1,
        Ok(Applied::Updated) => counts.updated += 1,
        Ok(Applied::Skipped) => counts.skipped += 1,
        Ok(Applied::Deferred) => counts.deferred += 1,
        Err(failure) => {
            counts.errored += 1;
            error(report, counts.entity, location(), failure.reason);
        }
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

/// Folds what the importer's own report counted for one entity.
fn fold(
    report: &mut MirrorPassReport,
    counts: &mut MirrorEntityCounts,
    imported: &ImportReport,
    entity: EntityType,
) {
    let summary = imported.summary.counts(entity);
    counts.created += summary.created;
    counts.updated += summary.updated;
    counts.skipped += summary.skipped;
    counts.errored += summary.errored;
    for row in imported
        .row_errors
        .iter()
        .filter(|row| row.entity == entity)
    {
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
