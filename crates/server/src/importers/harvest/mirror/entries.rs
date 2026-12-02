//! The time entry step: the import's own row pipeline (`apply_rows`), fed the
//! pages changed since the step's watermark.
//!
//! An entry whose project, task, client or person has no provenance yet is
//! deferred, not created from the entry's embedded names as an import would:
//! Harvest created that parent after the pass read its step, and the next
//! pass reads both. A running timer is deferred too. Either holds the
//! watermark back, so the entry is read again (T030).

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use horae_core::importers::harvest::types::{EntityType, ImportMode, SourceKind};
use uuid::Uuid;

use crate::importers::harvest::ApiImportError;
use crate::models::harvest_mirror::{MirrorEntity, MirrorEntityCounts};

use super::super::api_source::{ApiSource, ApiTimeEntry, ApiUser, HarvestData, RowLookup};
use super::super::report::ImportReport;
use super::super::resolve::OrgDefaults;
use super::{MARGIN, Pass, fold};

impl Pass<'_> {
    /// `invoice_mark` is set when the invoice step left its mark to this
    /// step: every entry is then read, and the mark stored after them.
    pub(super) async fn time_entries(
        &mut self,
        invoice_mark: Option<DateTime<Utc>>,
    ) -> Result<(), ApiImportError> {
        let entity = MirrorEntity::TimeEntry;
        let started = Utc::now();
        let since = match invoice_mark {
            Some(_) => None,
            None => self.since(entity),
        };
        let mut counts = MirrorEntityCounts::new(entity);
        let mut fetch = self.harvest.fetch::<ApiTimeEntry>("time_entries", since)?;
        while let Some(page) = fetch.pages.recv().await {
            // Read outside the page's transaction: the import lock keeps any
            // other writer of Harvest data out meanwhile. Horae's own access
            // changes are not excluded, but these are id lookups that the
            // page's transaction checks again under its locks.
            let parents = parents(&mut *self.conn, self.org_id, &page)
                .await
                .map_err(anyhow::Error::from)?;
            let (ready, waiting): (Vec<ApiTimeEntry>, Vec<ApiTimeEntry>) = page
                .into_iter()
                .partition(|entry| !entry.is_running && parents.know(entry));
            counts.deferred += waiting.len() as u64;
            // Before the page's transaction, so the two never wait on each
            // other's locks.
            super::replay::page(
                self.replay.pool,
                self.org_id,
                self.replay.pass_job_id,
                &ready,
                &mut self.report.operations,
            )
            .await?;
            let mut tx = super::super::begin_import_transaction(self.conn, self.org_id).await?;
            let data = HarvestData {
                users: parents.users,
                ..HarvestData::default()
            };
            let lookup = RowLookup::new(&data);
            let mut imported = ImportReport::new(SourceKind::HarvestApi, ImportMode::Commit);
            let org = OrgDefaults {
                org_id: self.org_id,
                default_currency: &self.currency,
            };
            super::super::apply_rows(
                &mut tx,
                &mut self.cache,
                &mut imported,
                org,
                ApiSource::new(&lookup, &ready),
            )
            .await?;
            tx.commit().await.map_err(anyhow::Error::from)?;
            fold(
                &mut self.report,
                &mut counts,
                &imported,
                EntityType::TimeEntry,
            );
        }
        self.harvest.finish(fetch).await?;
        let complete = counts.errored == 0 && counts.deferred == 0;
        self.finish_step(counts, started).await?;
        if let Some(mark) = invoice_mark
            && complete
        {
            self.save_mark(MirrorEntity::Invoice, mark - MARGIN).await?;
        }
        Ok(())
    }
}

/// The page's parents Horae has, and its people as the entry rows name them:
/// by the Horae account's email, which is what the row code matches.
struct Parents {
    known: HashSet<(String, i64)>,
    users: Vec<ApiUser>,
}

impl Parents {
    fn know(&self, entry: &ApiTimeEntry) -> bool {
        let has = |kind: &str, id: i64| self.known.contains(&(kind.to_owned(), id));
        has("project", entry.project.id)
            && has("task", entry.task.id)
            && has("person", entry.user.id)
            && entry
                .client
                .as_ref()
                .is_none_or(|client| has("client", client.id))
    }
}

async fn parents(
    conn: &mut sqlx::PgConnection,
    org_id: Uuid,
    page: &[ApiTimeEntry],
) -> sqlx::Result<Parents> {
    let mut wanted = HashSet::new();
    for entry in page {
        wanted.insert(("project", entry.project.id));
        wanted.insert(("task", entry.task.id));
        wanted.insert(("person", entry.user.id));
        if let Some(client) = &entry.client {
            wanted.insert(("client", client.id));
        }
    }
    let (kinds, ids): (Vec<String>, Vec<i64>) = wanted
        .into_iter()
        .map(|(kind, id)| (kind.to_owned(), id))
        .unzip();
    let rows = sqlx::query!(
        r#"SELECT m.harvest_entity_type::text AS "kind!", m.harvest_import_id, u.email AS "email?"
             FROM unnest($2::text[], $3::bigint[]) AS w(kind, id)
             JOIN harvest_import_map m
               ON m.org_id = $1 AND m.harvest_entity_type::text = w.kind
              AND m.harvest_import_id = w.id
             LEFT JOIN users u ON m.harvest_entity_type = 'person'
              AND u.id = m.horae_id AND u.org_id = m.org_id"#,
        org_id,
        &kinds,
        &ids,
    )
    .fetch_all(conn)
    .await?;
    let mut parents = Parents {
        known: HashSet::new(),
        users: Vec::new(),
    };
    for row in rows {
        if row.kind == "person" {
            // A person whose account was deleted in Horae is not known.
            let Some(email) = row.email else { continue };
            parents.users.push(ApiUser {
                id: row.harvest_import_id,
                email: Some(email),
                first_name: String::new(),
                last_name: String::new(),
                is_active: true,
                timezone: None,
                default_hourly_rate: None,
                cost_rate: None,
                updated_at: None,
            });
        }
        parents.known.insert((row.kind, row.harvest_import_id));
    }
    Ok(parents)
}
