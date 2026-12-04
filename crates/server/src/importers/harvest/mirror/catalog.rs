//! The catalog steps: people, clients, projects and tasks. A record Horae
//! does not have yet is created by the importer's resolve code; one it has is
//! compared field by field and written only when Harvest's differs.

use chrono::Utc;
use horae_core::importers::harvest::keys;
use horae_core::importers::harvest::types::RowOutcome;
use sqlx::{Acquire, PgConnection};
use uuid::Uuid;

use crate::models::harvest_mirror::{DifferenceKind, MirrorEntity, MirrorEntityCounts};

use super::super::api_source::{ApiClient, ApiProject, ApiTask, ApiUser, decimal};
use super::super::billing::{self, Skipped};
use super::super::resolve::fields::{ClientFields, ProjectFields, TaskFields};
use super::super::resolve::{self, OrgDefaults, PersonFields, RowFailure, RunCache};
use super::{Applied, Billing, Pass, Seen, cents, count, differences, known, remember};
use crate::importers::harvest::ApiImportError;

impl Pass<'_> {
    pub(super) async fn people(&mut self) -> Result<(), ApiImportError> {
        let entity = MirrorEntity::Person;
        let started = Utc::now();
        let mut counts = MirrorEntityCounts::new(entity);
        let mut fetch = self.harvest.fetch::<ApiUser>("users", self.since(entity))?;
        while let Some(page) = fetch.pages.recv().await {
            let mut tx = super::super::begin_import_transaction(self.conn, self.org_id).await?;
            for user in &page {
                self.default_rates
                    .insert(user.id, user.default_hourly_rate.clone());
                let mut sp = tx.begin().await.map_err(anyhow::Error::from)?;
                let result = person(&mut sp, self.org_id, user).await;
                finish_record(sp, &result).await?;
                let result = result.map(|(applied, skipped)| {
                    for Skipped { field, reason } in skipped {
                        let location = format!("person {} {field}", user.id);
                        super::error(&mut self.report, entity, location, reason);
                    }
                    applied
                });
                let seen = Seen {
                    marks: &self.marks,
                    updated_at: user.updated_at,
                };
                count(
                    &mut self.report,
                    &mut counts,
                    &mut self.floor,
                    seen,
                    result,
                    || format!("person {}", user.id),
                );
            }
            tx.commit().await.map_err(anyhow::Error::from)?;
        }
        self.harvest.finish(fetch).await?;
        self.finish_step(counts, started).await?;
        Ok(())
    }

    pub(super) async fn clients(&mut self) -> Result<(), ApiImportError> {
        let entity = MirrorEntity::Client;
        let started = Utc::now();
        let mut counts = MirrorEntityCounts::new(entity);
        let org = OrgDefaults {
            org_id: self.org_id,
            default_currency: &self.currency,
        };
        let mut fetch = self
            .harvest
            .fetch::<ApiClient>("clients", self.since(entity))?;
        while let Some(page) = fetch.pages.recv().await {
            let mut tx = super::super::begin_import_transaction(self.conn, self.org_id).await?;
            for source in &page {
                let mut sp = tx.begin().await.map_err(anyhow::Error::from)?;
                let result = client(&mut sp, org, source).await;
                finish_record(sp, &result).await?;
                let seen = Seen {
                    marks: &self.marks,
                    updated_at: source.updated_at,
                };
                count(
                    &mut self.report,
                    &mut counts,
                    &mut self.floor,
                    seen,
                    result,
                    || format!("client {}", source.id),
                );
            }
            tx.commit().await.map_err(anyhow::Error::from)?;
        }
        self.harvest.finish(fetch).await?;
        self.finish_step(counts, started).await?;
        Ok(())
    }

    pub(super) async fn projects(&mut self) -> Result<(), ApiImportError> {
        let entity = MirrorEntity::Project;
        let started = Utc::now();
        let mut counts = MirrorEntityCounts::new(entity);
        let org = OrgDefaults {
            org_id: self.org_id,
            default_currency: &self.currency,
        };
        let mut fetch = self
            .harvest
            .fetch::<ApiProject>("projects", self.since(entity))?;
        while let Some(page) = fetch.pages.recv().await {
            let mut tx = super::super::begin_import_transaction(self.conn, self.org_id).await?;
            for source in &page {
                self.projects.insert(source.id, Billing::of(source));
                let mut sp = tx.begin().await.map_err(anyhow::Error::from)?;
                let result = project(&mut sp, org, source).await;
                finish_record(sp, &result).await?;
                let result = result.map(|(applied, skipped)| {
                    for Skipped { field, reason } in skipped {
                        let location = format!("project {} {field}", source.id);
                        super::error(&mut self.report, entity, location, reason);
                    }
                    applied
                });
                let seen = Seen {
                    marks: &self.marks,
                    updated_at: source.updated_at,
                };
                count(
                    &mut self.report,
                    &mut counts,
                    &mut self.floor,
                    seen,
                    result,
                    || format!("project {}", source.id),
                );
            }
            tx.commit().await.map_err(anyhow::Error::from)?;
        }
        self.harvest.finish(fetch).await?;
        self.finish_step(counts, started).await?;
        Ok(())
    }

    pub(super) async fn tasks(&mut self) -> Result<(), ApiImportError> {
        let entity = MirrorEntity::Task;
        let started = Utc::now();
        let mut counts = MirrorEntityCounts::new(entity);
        let org = OrgDefaults {
            org_id: self.org_id,
            default_currency: &self.currency,
        };
        let mut fetch = self.harvest.fetch::<ApiTask>("tasks", self.since(entity))?;
        while let Some(page) = fetch.pages.recv().await {
            let mut tx = super::super::begin_import_transaction(self.conn, self.org_id).await?;
            for source in &page {
                let mut sp = tx.begin().await.map_err(anyhow::Error::from)?;
                let result = task(&mut sp, org, source).await;
                finish_record(sp, &result).await?;
                let seen = Seen {
                    marks: &self.marks,
                    updated_at: source.updated_at,
                };
                count(
                    &mut self.report,
                    &mut counts,
                    &mut self.floor,
                    seen,
                    result,
                    || format!("task {}", source.id),
                );
            }
            tx.commit().await.map_err(anyhow::Error::from)?;
        }
        self.harvest.finish(fetch).await?;
        self.finish_step(counts, started).await?;
        Ok(())
    }
}

/// Keeps a record's writes, or none of them when it failed.
pub(super) async fn finish_record<T>(
    sp: sqlx::Transaction<'_, sqlx::Postgres>,
    result: &Result<T, RowFailure>,
) -> anyhow::Result<()> {
    match result {
        Ok(_) => sp.commit().await?,
        Err(_) => sp.rollback().await?,
    }
    Ok(())
}

impl Billing {
    pub(super) fn of(project: &ApiProject) -> Self {
        Self {
            bill_by: project.bill_by.clone(),
        }
    }
}

fn outcome(resolved: &resolve::Resolved) -> bool {
    matches!(resolved.outcome, Some(RowOutcome::Created))
}

/// The person's name follows Harvest, and so do the zone and the default and
/// cost rates of a person the import or the mirror created, when Harvest
/// changes them. Email and active change who can sign in, so they never
/// follow it: a difference is recorded for an administrator instead (spec
/// 015). Returns, too, the values left out.
async fn person(
    conn: &mut PgConnection,
    org_id: Uuid,
    user: &ApiUser,
) -> Result<(Applied, Vec<Skipped>), RowFailure> {
    let email = user.email.as_deref().map(keys::trim_ws).unwrap_or_default();
    let full_name = user.full_name();
    let name = keys::trim_ws(&full_name);
    let mapped = match known(conn, org_id, MirrorEntity::Person, user.id).await? {
        Some(known) => {
            sqlx::query_scalar!(
                "SELECT id FROM users WHERE id = $1 AND org_id = $2",
                known.horae_id,
                org_id
            )
            .fetch_optional(&mut *conn)
            .await?
        }
        None => None,
    };
    let (id, created) = match mapped {
        Some(id) => (id, false),
        None => {
            if email.is_empty() {
                return Err(RowFailure::new(
                    "Harvest person has no email; add one in Harvest, or add the person in Horae",
                ));
            }
            let fields = PersonFields {
                harvest_id: Some(user.id),
                email,
                name,
            };
            let (_, id, outcome, _) = resolve::resolve_person(conn, org_id, &fields).await?;
            (
                id,
                outcome == horae_core::importers::harvest::types::PersonOutcome::Created,
            )
        }
    };
    // A person the import or the mirror created follows Harvest's active
    // flag; an account they matched keeps its own, recorded as a difference.
    let active_changed = resolve::follow_harvest_active(conn, org_id, id, user.is_active).await?;
    let (zone_changed, left_out) =
        resolve::follow_harvest_timezone(conn, org_id, id, user.timezone.as_deref()).await?;
    let (rates_changed, mut skipped) =
        resolve::follow_harvest_rates(conn, org_id, id, user).await?;
    skipped.extend(left_out.map(|reason| Skipped {
        field: "timezone",
        reason,
    }));
    let current = sqlx::query!("SELECT name, email, active FROM users WHERE id = $1", id)
        .fetch_one(&mut *conn)
        .await?;
    let renamed = !created && !name.is_empty() && current.name != name;
    if renamed {
        sqlx::query!("UPDATE users SET name = $2 WHERE id = $1", id, name)
            .execute(&mut *conn)
            .await?;
    }
    let email_differs =
        !email.is_empty() && keys::normalize(email) != keys::normalize(&current.email);
    differences::note(
        conn,
        org_id,
        (DifferenceKind::Email, user.id),
        (Some(id), None),
        email_differs.then(|| (email.to_owned(), current.email.clone())),
    )
    .await?;
    differences::note(
        conn,
        org_id,
        (DifferenceKind::Active, user.id),
        (Some(id), None),
        (user.is_active != current.active)
            .then(|| (user.is_active.to_string(), current.active.to_string())),
    )
    .await?;
    remember(
        conn,
        org_id,
        MirrorEntity::Person,
        user.id,
        id,
        user.updated_at,
    )
    .await?;
    let applied = match (
        created,
        renamed || active_changed || zone_changed || rates_changed,
    ) {
        (true, _) => Applied::Created,
        (false, true) => Applied::Updated,
        (false, false) => Applied::Skipped,
    };
    Ok((applied, skipped))
}

async fn client(
    conn: &mut PgConnection,
    org: OrgDefaults<'_>,
    source: &ApiClient,
) -> Result<Applied, RowFailure> {
    let fields = ClientFields {
        harvest_client_id: Some(source.id),
        client_name: &source.name,
        client_address: source.address.as_deref(),
        client_active: source.is_active,
        currency: source.currency.as_deref(),
        harvest_updated_at: source.updated_at,
    };
    let (id, created) = match known(conn, org.org_id, MirrorEntity::Client, source.id).await? {
        Some(known) => (known.horae_id, false),
        None => {
            let resolved =
                resolve::resolve_client(conn, &RunCache::default(), org, &fields).await?;
            (resolved.id, outcome(&resolved))
        }
    };
    let name = keys::trim_ws(&source.name);
    if name.is_empty() {
        return Err(RowFailure::new("client name is empty"));
    }
    let currency = source
        .currency
        .as_deref()
        .map(str::trim)
        .filter(|currency| currency.len() == 3)
        .map(str::to_uppercase);
    let updated = !created
        && sqlx::query!(
            "UPDATE clients SET name = $3, address = $4, active = $5, currency = COALESCE($6, currency)
              WHERE id = $1 AND org_id = $2
                AND (name, address, active, currency) IS DISTINCT FROM ($3, $4, $5, COALESCE($6, currency))",
            id,
            org.org_id,
            name,
            source.address,
            source.is_active,
            currency,
        )
        .execute(&mut *conn)
        .await?
        .rows_affected()
            == 1;
    remember(
        conn,
        org.org_id,
        MirrorEntity::Client,
        source.id,
        id,
        source.updated_at,
    )
    .await?;
    Ok(applied(created, updated))
}

fn applied(created: bool, updated: bool) -> Applied {
    match (created, updated) {
        (true, _) => Applied::Created,
        (false, true) => Applied::Updated,
        (false, false) => Applied::Skipped,
    }
}

/// A project the import or the mirror created bills as Harvest bills it, in
/// its client's currency (`billing::carry`); what it cannot take comes back
/// as not-imported values. A Horae project they matched keeps its own
/// billing, and a `billing` difference records where Harvest disagrees.
async fn project(
    conn: &mut PgConnection,
    org: OrgDefaults<'_>,
    source: &ApiProject,
) -> Result<(Applied, Vec<Skipped>), RowFailure> {
    let Some(client) = known(conn, org.org_id, MirrorEntity::Client, source.client.id).await?
    else {
        return Ok((
            Applied::Deferred(MirrorEntity::Client, source.client.id),
            Vec::new(),
        ));
    };
    let fields = ProjectFields {
        harvest_project_id: Some(source.id),
        client_name: source.client.name.as_deref().unwrap_or_default(),
        project_name: &source.name,
        project_code: source.code.as_deref(),
        project_active: source.is_active,
        project_starts_on: source.starts_on,
        project_ends_on: source.ends_on,
        harvest_updated_at: source.updated_at,
    };
    let (id, created) = match known(conn, org.org_id, MirrorEntity::Project, source.id).await? {
        Some(known) => (known.horae_id, false),
        None => {
            let resolved =
                resolve::resolve_project(conn, &RunCache::default(), org, client.horae_id, &fields)
                    .await?;
            (resolved.id, outcome(&resolved))
        }
    };
    let name = keys::trim_ws(&source.name);
    if name.is_empty() {
        return Err(RowFailure::new("project name is empty"));
    }
    let code = source
        .code
        .as_deref()
        .map(keys::trim_ws)
        .filter(|code| !code.is_empty());
    let updated = !created
        && sqlx::query!(
            "UPDATE projects SET name = $3, code = $4, client_id = $5, active = $6,
                                 starts_on = $7, ends_on = $8
              WHERE id = $1 AND org_id = $2
                AND (name, code, client_id, active, starts_on, ends_on)
                    IS DISTINCT FROM ($3, $4, $5, $6, $7, $8)",
            id,
            org.org_id,
            name,
            code,
            client.horae_id,
            source.is_active,
            source.starts_on as Option<chrono::NaiveDate>,
            source.ends_on as Option<chrono::NaiveDate>,
        )
        .execute(&mut *conn)
        .await?
        .rows_affected()
            == 1;
    // The client step has given the client Harvest's currency.
    let currency = sqlx::query_scalar!(
        "SELECT currency FROM clients WHERE id = $1",
        client.horae_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut skipped = Vec::new();
    if billing::created_by_import(conn, org.org_id, id).await? {
        billing::carry(conn, org.org_id, source, Some(&currency), id, &mut skipped).await?;
        differences::note(
            conn,
            org.org_id,
            (DifferenceKind::Billing, source.id),
            (None, Some(id)),
            None,
        )
        .await?;
    } else {
        let differs = billing::difference(conn, source, &currency, id).await?;
        differences::note(
            conn,
            org.org_id,
            (DifferenceKind::Billing, source.id),
            (None, Some(id)),
            differs,
        )
        .await?;
    }
    remember(
        conn,
        org.org_id,
        MirrorEntity::Project,
        source.id,
        id,
        source.updated_at,
    )
    .await?;
    Ok((applied(created, updated), skipped))
}

async fn task(
    conn: &mut PgConnection,
    org: OrgDefaults<'_>,
    source: &ApiTask,
) -> Result<Applied, RowFailure> {
    let default_rate = source.default_hourly_rate.as_ref().map(decimal);
    let fields = TaskFields {
        harvest_task_id: Some(source.id),
        task_name: &source.name,
        task_billable_default: source.billable_by_default,
        task_is_default: source.is_default,
        task_active: source.is_active,
        billable_rate: default_rate.as_deref(),
        harvest_updated_at: source.updated_at,
    };
    let (id, created) = match known(conn, org.org_id, MirrorEntity::Task, source.id).await? {
        Some(known) => (known.horae_id, false),
        None => {
            let resolved = resolve::resolve_task(conn, &RunCache::default(), org, &fields).await?;
            (resolved.id, outcome(&resolved))
        }
    };
    let name = keys::trim_ws(&source.name);
    if name.is_empty() {
        return Err(RowFailure::new("task name is empty"));
    }
    // A template rate of zero is no rate (spec 026).
    let cents = cents(source.default_hourly_rate.as_ref())?.filter(|&cents| cents != 0);
    let updated = !created
        && sqlx::query!(
            "UPDATE tasks SET name = $3, billable_default = $4, default_rate_cents = $5, active = $6,
                              is_default = $7
              WHERE id = $1 AND org_id = $2
                AND (name, billable_default, default_rate_cents, active, is_default)
                    IS DISTINCT FROM ($3, $4, $5, $6, $7)",
            id,
            org.org_id,
            name,
            source.billable_by_default,
            cents,
            source.is_active,
            source.is_default,
        )
        .execute(&mut *conn)
        .await?
        .rows_affected()
            == 1;
    remember(
        conn,
        org.org_id,
        MirrorEntity::Task,
        source.id,
        id,
        source.updated_at,
    )
    .await?;
    Ok(applied(created, updated))
}
