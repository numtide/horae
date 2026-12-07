//! Simulation identity across API pages, without publishing domain mutations.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use super::super::super::resolve::{
    RunCache,
    preview::{LostPerson, ParentSnapshot},
};

#[derive(Default, Serialize, Deserialize)]
pub(super) struct ApiPreview {
    parents: Option<ParentSnapshot>,
    entries: BTreeMap<i64, Uuid>,
    /// Harvest `updated_at` per previewed entry, so an entry listed again with
    /// a newer version counts as updated, as the committing run would count it.
    #[serde(default)]
    versions: BTreeMap<i64, DateTime<Utc>>,
    /// What corrections are matched and netted by, per previewed entry that
    /// has any, so a later page sees an earlier page's netting.
    #[serde(default)]
    terms: BTreeMap<i64, Terms>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Terms {
    correction_minutes: Option<i32>,
    #[serde(default)]
    correction_notes: Option<String>,
    /// The correction's own person, project, task and day.
    #[serde(default)]
    correction_key: Option<(Uuid, Uuid, Uuid, chrono::NaiveDate)>,
    billable: Option<bool>,
    invoiced: Option<bool>,
    rate_cents: Option<i64>,
}

impl ApiPreview {
    pub(super) async fn capture(
        &mut self,
        conn: &mut PgConnection,
        org_id: Uuid,
        cache: &RunCache,
        page_ids: &[i64],
    ) -> anyhow::Result<()> {
        self.parents = Some(ParentSnapshot::capture(conn, org_id, cache).await?);
        // Read after row savepoints finish: failed rows must not acquire a
        // simulated mapping that could turn a later retry into a false skip.
        let mappings = sqlx::query!(
            r#"SELECT harvest_import_id, horae_id,
                      harvest_updated_at AS "harvest_updated_at: DateTime<Utc>",
                      correction_minutes, correction_notes, correction_user_id,
                      correction_project_id, correction_task_id,
                      correction_spent_date AS "correction_spent_date: chrono::NaiveDate",
                      harvest_billable, harvest_invoiced, harvest_rate_cents
               FROM harvest_import_map
               WHERE org_id = $1 AND harvest_entity_type = 'time_entry'
                 AND harvest_import_id = ANY($2)"#,
            org_id,
            page_ids,
        )
        .fetch_all(&mut *conn)
        .await?;
        for row in mappings {
            self.entries.insert(row.harvest_import_id, row.horae_id);
            if let Some(version) = row.harvest_updated_at {
                self.versions.insert(row.harvest_import_id, version);
            }
            let terms = Terms {
                correction_minutes: row.correction_minutes,
                correction_notes: row.correction_notes,
                correction_key: row
                    .correction_user_id
                    .zip(row.correction_project_id)
                    .zip(row.correction_task_id.zip(row.correction_spent_date))
                    .map(|((user, project), (task, date))| (user, project, task, date)),
                billable: row.harvest_billable,
                invoiced: row.harvest_invoiced,
                rate_cents: row.harvest_rate_cents,
            };
            if terms != Terms::default() {
                self.terms.insert(row.harvest_import_id, terms);
            }
        }
        Ok(())
    }

    /// The versions of this page's entries that earlier pages simulated.
    pub(super) fn versions(&self, page_ids: &[i64]) -> HashMap<i64, DateTime<Utc>> {
        page_ids
            .iter()
            .filter_map(|id| Some((*id, *self.versions.get(id)?)))
            .collect()
    }

    pub(super) async fn restore(
        &self,
        conn: &mut PgConnection,
        org_id: Uuid,
        page_ids: &[i64],
    ) -> anyhow::Result<Vec<LostPerson>> {
        let lost = match &self.parents {
            Some(parents) => parents.restore(conn, org_id).await?,
            None => Vec::new(),
        };
        // Reserve every adopted real entry against other Harvest IDs. Virtual
        // entries have no remaining row to adopt after rollback, so only IDs
        // repeated on this page need their mapping restored. Replaying all old
        // virtual mappings would perform quadratic writes across fresh pages.
        let (harvest_ids, horae_ids): (Vec<_>, Vec<_>) = self
            .entries
            .iter()
            .map(|(&harvest_id, &horae_id)| (harvest_id, horae_id))
            .unzip();
        let terms: Vec<Terms> = harvest_ids
            .iter()
            .map(|id| self.terms.get(id).cloned().unwrap_or_default())
            .collect();
        let corrections: Vec<_> = terms.iter().map(|t| t.correction_minutes).collect();
        let notes: Vec<_> = terms.iter().map(|t| t.correction_notes.clone()).collect();
        let users: Vec<_> = terms
            .iter()
            .map(|t| t.correction_key.map(|k| k.0))
            .collect();
        let projects: Vec<_> = terms
            .iter()
            .map(|t| t.correction_key.map(|k| k.1))
            .collect();
        let tasks: Vec<_> = terms
            .iter()
            .map(|t| t.correction_key.map(|k| k.2))
            .collect();
        let days: Vec<_> = terms
            .iter()
            .map(|t| t.correction_key.map(|k| k.3))
            .collect();
        let billable: Vec<_> = terms.iter().map(|t| t.billable).collect();
        let invoiced: Vec<_> = terms.iter().map(|t| t.invoiced).collect();
        let rates: Vec<_> = terms.iter().map(|t| t.rate_cents).collect();
        sqlx::query!(
            "INSERT INTO harvest_import_map
               (org_id, harvest_entity_type, harvest_import_id, horae_id, correction_minutes,
                correction_notes, correction_user_id, correction_project_id, correction_task_id,
                correction_spent_date, harvest_billable, harvest_invoiced, harvest_rate_cents)
             SELECT $1, 'time_entry', ids.harvest_import_id, ids.horae_id, ids.correction_minutes,
                    ids.notes, ids.user_id, ids.project_id, ids.task_id, ids.spent_date,
                    ids.billable, ids.invoiced, ids.rate_cents
             FROM unnest($2::bigint[], $3::uuid[], $5::int[], $9::text[], $10::uuid[],
                         $11::uuid[], $12::uuid[], $13::date[], $6::bool[], $7::bool[],
                         $8::bigint[])
               AS ids(harvest_import_id, horae_id, correction_minutes, notes, user_id, project_id,
                      task_id, spent_date, billable, invoiced, rate_cents)
             LEFT JOIN time_entries te ON te.org_id = $1 AND te.id = ids.horae_id
             WHERE te.id IS NOT NULL OR ids.harvest_import_id = ANY($4)
             ON CONFLICT (org_id, harvest_entity_type, harvest_import_id) DO NOTHING",
            org_id,
            &harvest_ids,
            &horae_ids,
            page_ids,
            &corrections as &[Option<i32>],
            &billable as &[Option<bool>],
            &invoiced as &[Option<bool>],
            &rates as &[Option<i64>],
            &notes as &[Option<String>],
            &users as &[Option<Uuid>],
            &projects as &[Option<Uuid>],
            &tasks as &[Option<Uuid>],
            &days as &[Option<chrono::NaiveDate>],
        )
        .execute(&mut *conn)
        .await?;
        Ok(lost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn restoration_omits_unneeded_virtual_entries(pool: sqlx::PgPool) {
        let org = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO organizations (id, name, default_currency) VALUES ($1, 'Test Org', 'USD')",
            org,
        )
        .execute(&pool)
        .await
        .unwrap();
        let preview = ApiPreview {
            parents: None,
            entries: (0..10_000).map(|id| (id, Uuid::now_v7())).collect(),
            versions: BTreeMap::new(),
            terms: BTreeMap::new(),
        };
        let mut tx = pool.begin().await.unwrap();
        preview.restore(&mut tx, org, &[]).await.unwrap();
        let restored = sqlx::query_scalar!(
            "SELECT count(*) FROM harvest_import_map WHERE org_id = $1",
            org,
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            restored,
            Some(0),
            "unneeded virtual entries have no adoption target"
        );
        tx.rollback().await.unwrap();

        let mut tx = pool.begin().await.unwrap();
        preview
            .restore(&mut tx, org, &[7, 9_999, 7, 10_000])
            .await
            .unwrap();
        let restored = sqlx::query_scalar!(
            "SELECT harvest_import_id FROM harvest_import_map WHERE org_id = $1 ORDER BY harvest_import_id",
            org,
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(restored, vec![7, 9_999]);
        assert_eq!(
            preview.entries.len(),
            10_000,
            "later pages still need all identities"
        );
        tx.rollback().await.unwrap();
    }
}
