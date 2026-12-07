//! The time entry step: the import's own row pipeline (`apply_rows`), fed the
//! pages changed since the step's watermark.
//!
//! An entry whose project, task, client or person has no provenance yet is
//! deferred, not created from the entry's embedded names as an import would:
//! Harvest created that parent after the pass read its step, and the next
//! pass reads both, so the step's mark stays before the entry (T030). Once the
//! parent's step has read past the entry, the parent failed or was removed
//! in Horae and the entry is an error instead (`super::count`).
//!
//! A running timer is counted and left alone without holding anything:
//! stopping it changes its hours in Harvest, which moves it past the mark.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use horae_core::importers::harvest::types::{EntityType, ImportMode, SourceKind};
use uuid::Uuid;

use crate::importers::harvest::ApiImportError;
use crate::models::harvest_mirror::{MirrorEntity, MirrorEntityCounts};

use super::super::api_source::{ApiSource, ApiTimeEntry, ApiUser, HarvestData, RowLookup};
use super::super::report::ImportReport;
use super::super::resolve::OrgDefaults;
use super::{Applied, EntryRead, Pass, Seen, count, fold};

impl Pass<'_> {
    /// Reads every entry when the invoice step asks for it, and then stores
    /// the invoice mark it left once the read has paged through every entry,
    /// whatever its record errors: those stay behind the entry mark.
    pub(super) async fn time_entries(&mut self, read: EntryRead) -> Result<(), ApiImportError> {
        let entity = MirrorEntity::TimeEntry;
        let started = Utc::now();
        let since = if read.in_full {
            None
        } else {
            self.since(entity)
        };
        let mut counts = MirrorEntityCounts::new(entity);
        let mut fetch = self.harvest.fetch::<ApiTimeEntry>("time_entries", since)?;
        while let Some(page) = fetch.pages.recv().await {
            // Replayed before the page's transaction, so a replay never waits
            // behind a lock that transaction holds. The import lock keeps any
            // other writer of Harvest data out meanwhile; the page's
            // transaction reads the parents again under its locks.
            let known = parents(&mut *self.conn, self.org_id, &page)
                .await
                .map_err(anyhow::Error::from)?;
            let replayed: Vec<&ApiTimeEntry> = page
                .iter()
                .filter(|entry| !entry.is_running && known.missing(entry).is_none())
                .collect();
            super::replay::page(
                self.replay.pool,
                self.org_id,
                self.replay.pass_job_id,
                &replayed,
                &mut self.report.operations,
            )
            .await?;
            let mut tx = super::super::begin_import_transaction(self.conn, self.org_id).await?;
            let parents = parents(&mut tx, self.org_id, &page)
                .await
                .map_err(anyhow::Error::from)?;
            let versions: HashMap<i64, DateTime<Utc>> = page
                .iter()
                .filter_map(|entry| Some((entry.id, entry.updated_at?)))
                .collect();
            let mut ready = Vec::with_capacity(page.len());
            for entry in page {
                if entry.is_running {
                    counts.running += 1;
                } else if let Some((parent, id)) = parents.missing(&entry) {
                    let seen = Seen {
                        marks: &self.marks,
                        updated_at: entry.updated_at,
                    };
                    count(
                        &mut self.report,
                        &mut counts,
                        &mut self.floor,
                        seen,
                        Ok(Applied::Deferred(parent, id)),
                        || format!("time_entry {}", entry.id),
                    );
                } else {
                    ready.push(entry);
                }
            }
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
            // Within its page: a correction with no original yet is an error
            // that holds the mark, so the next pass reads it again.
            super::super::finish_corrections(&mut tx, &mut self.cache, &mut imported, org).await;
            tx.commit().await.map_err(anyhow::Error::from)?;
            fold(
                &mut self.report,
                &mut counts,
                &mut self.floor,
                &imported,
                EntityType::TimeEntry,
                |id| versions.get(&id).copied(),
            );
        }
        self.harvest.finish(fetch).await?;
        let paged_through = self.harvest.short.is_none();
        self.finish_step(counts, started).await?;
        if let Some((mark, held)) = read.invoice_mark
            && paged_through
        {
            self.save_mark(MirrorEntity::Invoice, mark, held).await?;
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
    /// The first parent of `entry` Horae does not have.
    fn missing(&self, entry: &ApiTimeEntry) -> Option<(MirrorEntity, i64)> {
        let client = entry
            .client
            .as_ref()
            .map(|client| (MirrorEntity::Client, client.id));
        client
            .into_iter()
            .chain([
                (MirrorEntity::Project, entry.project.id),
                (MirrorEntity::Task, entry.task.id),
                (MirrorEntity::Person, entry.user.id),
            ])
            .find(|(kind, id)| !self.known.contains(&(kind.as_str().to_owned(), *id)))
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
