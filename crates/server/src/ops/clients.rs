//! Client operations (OP17/OP18, FR-035/036 of `specs/015-scoped-permissions`).
//!
//! Every decision goes through [`Actor::has`], on the actor's stored grants.

use horae_core::client::{optional_text, parse_default_rate, validate_profile};
use horae_core::permissions::catalog::Permission;
use uuid::Uuid;

use super::{Actor, Done, OpError, Tx, harvest_mirror};
use crate::importers::harvest::mirror;
use crate::models::harvest_mirror::MirrorEntity;
use crate::models::client::{
    ClientBilling, ClientDetailView, ClientDetails, ClientOverview, ClientProfile,
    ClientProfileEdit, ClientRateChange, ClientSummary,
};
use crate::models::permission_editor::PermissionRequester;
use crate::models::{Client, Invoice};
use crate::plugin::AppEvent;
use crate::plugin::event::{ActiveTransition, active_transition, client_payload};

const NOT_FOUND: &str = "Client not found";
const WRITE_REQUIRED: &str = "Client management access required";
const RATE_WRITE_REQUIRED: &str =
    "Changing a client's default rate requires permission to edit billable rates for everyone";
const INVOICES_REQUIRED: &str = "Invoice access required";
const CURRENCY_NEEDS_RATE_WRITE: &str =
    "Changing a client's currency requires permission to edit billable rates";
const ARCHIVE_PROJECTS_FIRST: &str = "Archive this client's projects before archiving the client.";

/// Whether the actor may read the client catalog, and so open the Clients page.
pub(crate) fn reads_catalog(actor: &Actor) -> bool {
    horae_core::permissions::clients::reads_catalog(|permission| actor.has(permission))
}

/// FR-035: the client default is a global rate. Reading it needs the client
/// catalog plus everyone's billable rates; managed-rate grants never apply.
fn reads_default_rate(actor: &Actor) -> bool {
    reads_catalog(actor) && actor.has(Permission::BillableRateReadAll)
}

fn writes_default_rate(actor: &Actor) -> bool {
    actor.has(Permission::ClientWriteAll) && actor.has(Permission::BillableRateWriteAll)
}

fn authorize_write(actor: &Actor) -> Result<(), OpError> {
    if actor.has(Permission::ClientWriteAll) {
        Ok(())
    } else {
        Err(OpError::forbidden(WRITE_REQUIRED))
    }
}

fn authorize_rate_write(actor: &Actor) -> Result<(), OpError> {
    if writes_default_rate(actor) {
        Ok(())
    } else {
        Err(OpError::forbidden(RATE_WRITE_REQUIRED))
    }
}

fn validate(profile: &ClientProfile) -> Result<(), OpError> {
    use horae_core::client::ClientValidationError as E;
    validate_profile(
        &profile.name,
        &profile.currency,
        profile.address.as_deref(),
        profile.tax_id.as_deref(),
    )
    .map_err(|error| {
        let field = match error {
            E::Name => "name",
            E::Currency => "currency",
            E::Address => "address",
            E::TaxId => "tax_id",
            E::DefaultRate => "default_rate",
        };
        OpError::invalid(field, error)
    })
}

fn parse_rate(value: &str) -> Result<Option<i64>, OpError> {
    parse_default_rate(value).map_err(|error| OpError::invalid("default_rate", error))
}

fn billing(actor: &Actor, default_rate_cents: Option<i64>) -> Option<ClientBilling> {
    reads_default_rate(actor).then_some(ClientBilling { default_rate_cents })
}

const REQUESTER_CHANGED: &str = "Client requester has changed";

/// Creates a client, standalone or inline from the project form. A default
/// rate needs [`writes_default_rate`]; an empty one leaves it unset.
pub async fn create(
    tx: &mut Tx,
    actor: &Actor,
    profile: &ClientProfile,
    default_rate: &str,
) -> Result<Done<ClientDetails>, OpError> {
    authorize_write(actor)?;
    harvest_mirror::guard(tx, actor, MirrorEntity::Client, None).await?;
    validate(profile)?;
    let rate = parse_rate(default_rate)?;
    if rate.is_some() {
        authorize_rate_write(actor)?;
    }
    let client = sqlx::query_as!(
        Client,
        r#"INSERT INTO clients (id, org_id, name, currency, address, tax_id, default_rate_cents)
           VALUES ($1,$2,$3,$4,$5,$6,$7)
           RETURNING id, org_id, name, currency, address, tax_id, active,
                     created_at as "created_at: chrono::DateTime<chrono::Utc>""#,
        Uuid::now_v7(),
        actor.org_id(),
        profile.name.trim(),
        profile.currency,
        profile.address.as_deref().and_then(optional_text),
        profile.tax_id.as_deref().and_then(optional_text),
        rate,
    )
    .fetch_one(&mut **tx)
    .await?;
    let event = AppEvent::ClientCreated {
        occurred_at: chrono::Utc::now(),
        org_id: actor.org_id(),
        client: client_payload(&client),
    };
    Ok(Done::new(ClientDetails {
        billing: billing(actor, rate),
        client,
    })
    .with(event))
}

/// Edits a client's profile. Keeping the rate preserves it even when the
/// actor cannot see it; replacing or clearing it needs [`writes_default_rate`].
pub async fn update(
    tx: &mut Tx,
    actor: &Actor,
    client_id: Uuid,
    edit: &ClientProfileEdit,
) -> Result<Done<ClientDetails>, OpError> {
    authorize_write(actor)?;
    harvest_mirror::guard(tx, actor, MirrorEntity::Client, Some(client_id)).await?;
    let profile = &edit.profile;
    validate(profile)?;
    let replacement = match &edit.rate_change {
        ClientRateChange::Keep => None,
        ClientRateChange::Replace(amount) => Some(parse_rate(amount)?.ok_or_else(|| {
            OpError::invalid(
                "default_rate",
                "Enter a replacement rate or explicitly clear the default rate",
            )
        })?),
        ClientRateChange::Clear => None,
    };
    if edit.rate_change != ClientRateChange::Keep {
        authorize_rate_write(actor)?;
    }
    let org_id = actor.org_id();
    let before = lock(tx, org_id, client_id).await?;
    let current_rate = sqlx::query_scalar!(
        "SELECT default_rate_cents FROM clients WHERE id = $1 AND org_id = $2",
        client_id,
        org_id,
    )
    .fetch_one(&mut **tx)
    .await?;
    // An actor who cannot read the rate submits no snapshot of it.
    let rate_changed =
        reads_default_rate(actor) && edit.original.default_rate_cents != current_rate;
    if edit.original.currency != before.currency || rate_changed {
        return Err(OpError::conflict(
            "Client currency or default rate changed. Reload the client before saving.",
        ));
    }
    // FR-035: whether a rate exists is as hidden as its amount, so someone who
    // cannot read it is refused any currency change, rate or no rate.
    if profile.currency != before.currency && !reads_default_rate(actor) {
        return Err(OpError::forbidden(CURRENCY_NEEDS_RATE_WRITE));
    }
    let rate = match edit.rate_change {
        ClientRateChange::Keep => {
            // The kept rate would silently change currency.
            if profile.currency != before.currency && current_rate.is_some() {
                return Err(OpError::conflict(if writes_default_rate(actor) {
                    "Changing currency requires explicitly replacing or clearing the default rate."
                } else {
                    "This client has a default rate in its current currency. Someone who can edit billable rates must replace or clear it before the currency changes."
                }));
            }
            current_rate
        }
        ClientRateChange::Replace(_) => replacement,
        ClientRateChange::Clear => None,
    };
    let updated = sqlx::query_as!(
        Client,
        r#"UPDATE clients SET name = $3, currency = $4, address = $5, tax_id = $6, default_rate_cents = $7
           WHERE id = $1 AND org_id = $2
             AND (name, currency, address, tax_id, default_rate_cents)
                 IS DISTINCT FROM ($3, $4, $5, $6, $7)
           RETURNING id, org_id, name, currency, address, tax_id, active,
                     created_at as "created_at: chrono::DateTime<chrono::Utc>""#,
        client_id, org_id, profile.name.trim(), profile.currency,
        profile.address.as_deref().and_then(optional_text),
        profile.tax_id.as_deref().and_then(optional_text), rate,
    )
    .fetch_optional(&mut **tx)
    .await?;
    let event = updated.as_ref().map(|client| AppEvent::ClientUpdated {
        occurred_at: chrono::Utc::now(),
        org_id,
        client: client_payload(client),
    });
    let done = Done::new(ClientDetails {
        client: updated.unwrap_or(before),
        billing: billing(actor, rate),
    });
    Ok(match event {
        Some(event) => done.with(event),
        None => done,
    })
}

/// Archives or restores a client (FR-036). Archiving needs every linked
/// project archived first; restoring changes only the client. Archived
/// clients are hidden from new-entry pickers but stay linked to existing
/// projects and entries.
///
/// Runs at READ COMMITTED ([`super::begin`]): the linked-project check must
/// see projects committed while this waited for the client lock.
pub async fn set_active(
    tx: &mut Tx,
    actor: &Actor,
    client_id: Uuid,
    active: bool,
) -> Result<Done<Client>, OpError> {
    authorize_write(actor)?;
    harvest_mirror::guard(tx, actor, MirrorEntity::Client, Some(client_id)).await?;
    let org_id = actor.org_id();
    let before = lock(tx, org_id, client_id).await?;
    // Project writers share-lock this client before making a project active, so
    // a separate statement after the lock sees any that committed meanwhile.
    if !active
        && before.active
        && sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM projects WHERE org_id = $1 AND client_id = $2 AND active) AS "exists!""#,
            org_id,
            client_id,
        )
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(OpError::conflict(ARCHIVE_PROJECTS_FIRST));
    }
    let updated = sqlx::query_as!(
        Client,
        r#"UPDATE clients SET active = $3
         WHERE id = $1 AND org_id = $2 AND active IS DISTINCT FROM $3
         RETURNING id, org_id, name, currency, address, tax_id, active,
                   created_at as "created_at: chrono::DateTime<chrono::Utc>""#,
        client_id,
        org_id,
        active,
    )
    .fetch_optional(&mut **tx)
    .await?;
    let event = updated.as_ref().and_then(|client| {
        let occurred_at = chrono::Utc::now();
        let payload = client_payload(client);
        Some(
            match active_transition(Some(before.active), client.active)? {
                ActiveTransition::Reactivated => AppEvent::ClientReactivated {
                    occurred_at,
                    org_id,
                    client: payload,
                },
                ActiveTransition::Deactivated => AppEvent::ClientDeactivated {
                    occurred_at,
                    org_id,
                    client: payload,
                },
            },
        )
    });
    let done = Done::new(updated.unwrap_or(before));
    Ok(match event {
        Some(event) => done.with(event),
        None => done,
    })
}

/// Locks the latest client row, so both mutations compare against it even
/// when the request matched an older version before a competing edit.
async fn lock(tx: &mut Tx, org_id: Uuid, client_id: Uuid) -> Result<Client, OpError> {
    sqlx::query_as!(
        Client,
        r#"SELECT id, org_id, name, currency, address, tax_id, active,
                  created_at as "created_at: chrono::DateTime<chrono::Utc>"
           FROM clients WHERE id = $1 AND org_id = $2 FOR UPDATE"#,
        client_id,
        org_id,
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| OpError::not_found(NOT_FOUND))
}

/// One client's catalog fields, plus its default rate when the actor may read
/// it. A missing, foreign or unreadable client is not found.
pub async fn details(
    tx: &mut Tx,
    actor: &Actor,
    client_id: Uuid,
) -> Result<ClientDetails, OpError> {
    if !reads_catalog(actor) {
        return Err(OpError::not_found(NOT_FOUND));
    }
    let row = sqlx::query!(
        r#"SELECT id, org_id, name, currency, address, tax_id, active, default_rate_cents,
                  created_at as "created_at: chrono::DateTime<chrono::Utc>"
           FROM clients WHERE org_id = $1 AND id = $2"#,
        actor.org_id(),
        client_id,
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| OpError::not_found(NOT_FOUND))?;
    Ok(ClientDetails {
        client: Client {
            id: row.id,
            org_id: row.org_id,
            name: row.name,
            currency: row.currency,
            address: row.address,
            tax_id: row.tax_id,
            active: row.active,
            created_at: row.created_at,
        },
        billing: billing(actor, row.default_rate_cents),
    })
}

/// The client detail page: [`details`] plus what the actor may do there.
pub async fn detail_view(
    tx: &mut Tx,
    actor: &Actor,
    client_id: Uuid,
    expected: Option<PermissionRequester>,
) -> Result<ClientDetailView, OpError> {
    let requester = actor.expect_requester(expected, REQUESTER_CHANGED)?;
    let details = details(tx, actor, client_id).await?;
    let synced_from_harvest =
        !mirror::mirrored_ids(tx, actor.org_id(), MirrorEntity::Client, &[client_id])
            .await?
            .is_empty();
    Ok(ClientDetailView {
        requester,
        can_manage: actor.has(Permission::ClientWriteAll),
        can_read_invoices: super::invoices::authorize_read(actor, super::invoices::READ).is_ok(),
        details,
        synced_from_harvest,
    })
}

/// The Clients page. Without catalog access it reports `can_read: false`
/// rather than an empty catalog.
pub async fn overview(
    tx: &mut Tx,
    actor: &Actor,
    expected: Option<PermissionRequester>,
) -> Result<ClientOverview, OpError> {
    let requester = actor.expect_requester(expected, REQUESTER_CHANGED)?;
    if !actor.is_active() {
        return Err(OpError::forbidden("Current client access is required"));
    }
    let scope = ClientReadScope::of(actor);
    let clients = summaries(&mut **tx, actor.org_id(), actor.id(), scope).await?;
    Ok(ClientOverview {
        requester,
        can_read: scope.catalog,
        can_manage: actor.has(Permission::ClientWriteAll),
        clients,
    })
}

/// A client's invoices. Whole-invoice authority is organization-wide invoice
/// read; managed invoice scope belongs to the invoices domain. It is checked
/// before the client, so the refusal says nothing about the client.
pub async fn invoices(
    tx: &mut Tx,
    actor: &Actor,
    client_id: Uuid,
) -> Result<Vec<Invoice>, OpError> {
    super::invoices::authorize_read(actor, super::invoices::READ)
        .map_err(|_| OpError::forbidden(INVOICES_REQUIRED))?;
    details(tx, actor, client_id).await?;
    Ok(super::invoices::list(tx, actor.org_id(), None, Some(client_id)).await?)
}

/// Clients for pickers and filters. Catalog readers get every client; anyone
/// else gets the names of clients whose projects they work on or may read,
/// without address or tax ID.
pub async fn list(
    tx: &mut Tx,
    actor: &Actor,
    include_inactive: bool,
) -> Result<Vec<Client>, OpError> {
    if !actor.is_active() {
        return Err(OpError::forbidden("Account is not active"));
    }
    let catalog = reads_catalog(actor);
    Ok(sqlx::query_as!(
        Client,
        r#"SELECT c.id, c.org_id, c.name, c.currency,
                  CASE WHEN $3 THEN c.address END AS address,
                  CASE WHEN $3 THEN c.tax_id END AS tax_id,
                  c.active, c.created_at as "created_at: chrono::DateTime<chrono::Utc>"
           FROM clients c
           WHERE c.org_id = $2 AND ($1::bool OR c.active)
             AND ($3 OR EXISTS (
               SELECT 1 FROM projects p
               WHERE p.org_id = c.org_id AND p.client_id = c.id
                 AND ($4 OR ($5 AND EXISTS (
                   SELECT 1 FROM project_management_assignments m
                   WHERE m.org_id = p.org_id AND m.project_id = p.id AND m.manager_id = $6
                 )) OR EXISTS (
                   SELECT 1 FROM assignments a WHERE a.project_id = p.id AND a.user_id = $6
                 ))
             ))
           ORDER BY c.name ASC"#,
        include_inactive,
        actor.org_id(),
        catalog,
        actor.has(Permission::ProjectReadAll),
        actor.has(Permission::ProjectReadManaged),
        actor.id(),
    )
    .fetch_all(&mut **tx)
    .await?)
}

/// A client as [`list`] shows it to the actor, and when it last changed.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientRecord {
    pub id: Uuid,
    pub name: String,
    pub currency: String,
    /// For catalog readers only.
    pub address: Option<String>,
    /// For catalog readers only.
    pub tax_id: Option<String>,
    pub active: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

/// Which clients [`page`] lists, and where its page starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClientQuery {
    /// Active clients, or archived ones.
    pub active: bool,
    /// Only clients whose `updated_at` is at or after it.
    pub updated_since: Option<chrono::DateTime<chrono::Utc>>,
    /// The last id of the previous page.
    pub after: Option<Uuid>,
    pub limit: u32,
}

/// The clients of [`list`] in `id` order: up to `limit + 1` rows, the extra
/// one saying that another page follows.
pub async fn page(
    tx: &mut Tx,
    actor: &Actor,
    query: &ClientQuery,
) -> Result<Vec<ClientRecord>, OpError> {
    records(tx, actor, None, Some(query)).await
}

/// One client of [`page`], whether active or archived. A client the actor may
/// not see is not found.
pub async fn get(tx: &mut Tx, actor: &Actor, client_id: Uuid) -> Result<ClientRecord, OpError> {
    records(tx, actor, Some(client_id), None)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| OpError::not_found(NOT_FOUND))
}

/// [`list`]'s rules, for one client or a page of them.
async fn records(
    tx: &mut Tx,
    actor: &Actor,
    client_id: Option<Uuid>,
    query: Option<&ClientQuery>,
) -> Result<Vec<ClientRecord>, OpError> {
    if !actor.is_active() {
        return Err(OpError::forbidden("Account is not active"));
    }
    Ok(sqlx::query_as!(
        ClientRecord,
        r#"SELECT c.id, c.name, c.currency,
                  CASE WHEN $3 THEN c.address END AS address,
                  CASE WHEN $3 THEN c.tax_id END AS tax_id,
                  c.active, c.created_at as "created_at: chrono::DateTime<chrono::Utc>",
                  c.updated_at as "updated_at: chrono::DateTime<chrono::Utc>"
           FROM clients c
           WHERE c.org_id = $1
             AND ($3 OR EXISTS (
               SELECT 1 FROM projects p
               WHERE p.org_id = c.org_id AND p.client_id = c.id
                 AND ($4 OR ($5 AND EXISTS (
                   SELECT 1 FROM project_management_assignments m
                   WHERE m.org_id = p.org_id AND m.project_id = p.id AND m.manager_id = $2
                 )) OR EXISTS (
                   SELECT 1 FROM assignments a WHERE a.project_id = p.id AND a.user_id = $2
                 ))
             ))
             AND ($6::uuid IS NULL OR c.id = $6) AND ($7::bool IS NULL OR c.active = $7)
             AND ($8::timestamptz IS NULL OR c.updated_at >= $8)
             AND c.id > $9
           ORDER BY c.id LIMIT $10"#,
        actor.org_id(),
        actor.id(),
        reads_catalog(actor),
        actor.has(Permission::ProjectReadAll),
        actor.has(Permission::ProjectReadManaged),
        client_id,
        query.map(|query| query.active),
        query.and_then(|query| query.updated_since) as Option<chrono::DateTime<chrono::Utc>>,
        query.and_then(|query| query.after).unwrap_or(Uuid::nil()),
        query.map_or(1, |query| i64::from(query.limit) + 1),
    )
    .fetch_all(&mut **tx)
    .await?)
}

/// What the Clients page may show: the catalog itself and which projects
/// count toward each client's totals.
#[derive(Clone, Copy)]
pub(crate) struct ClientReadScope {
    pub catalog: bool,
    pub projects_all: bool,
    pub projects_managed: bool,
}

impl ClientReadScope {
    fn of(actor: &Actor) -> Self {
        Self {
            catalog: reads_catalog(actor),
            projects_all: actor.has(Permission::ProjectReadAll),
            projects_managed: actor.has(Permission::ProjectReadManaged),
        }
    }
}

/// Client summaries with project counts: the projects `list_projects` would
/// show the same viewer.
pub(crate) async fn summaries<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    org_id: Uuid,
    user_id: Uuid,
    scope: ClientReadScope,
) -> Result<Vec<ClientSummary>, OpError> {
    if !scope.catalog {
        return Ok(Vec::new());
    }
    let rows = sqlx::query!(
        r#"SELECT c.id, c.org_id, c.name, c.currency, c.address, c.tax_id, c.active,
                  c.created_at as "created_at: chrono::DateTime<chrono::Utc>",
                  COUNT(p.id) FILTER (WHERE p.active) as "active_projects!",
                  COUNT(p.id) as "total_projects!",
                  COALESCE(ARRAY_AGG(DISTINCT p.currency ORDER BY p.currency)
                      FILTER (WHERE p.id IS NOT NULL), ARRAY[]::text[]) as "project_currencies!",
                  EXISTS (SELECT 1 FROM harvest_import_map hm
                            JOIN harvest_mirrors mirror ON mirror.org_id = hm.org_id AND mirror.state <> 'off'
                           WHERE hm.org_id = c.org_id AND hm.harvest_entity_type = 'client'
                             AND hm.horae_id = c.id) as "synced_from_harvest!"
           FROM clients c
           JOIN users u ON u.org_id = c.org_id AND u.id = $2 AND u.active
           LEFT JOIN projects p ON p.client_id = c.id AND p.org_id = c.org_id
             AND ($3 OR ($4 AND EXISTS (
               SELECT 1 FROM project_management_assignments m
               WHERE m.org_id = p.org_id AND m.project_id = p.id AND m.manager_id = u.id
             )) OR (EXISTS (
               SELECT 1 FROM assignments member
               WHERE member.project_id = p.id AND member.user_id = u.id
             ) AND COALESCE((
               SELECT s.report_visibility FROM project_settings s
               WHERE s.project_id = p.id AND s.org_id = p.org_id
             ), 'project_members') = 'project_members'))
           WHERE c.org_id = $1
           GROUP BY c.id
           ORDER BY c.name, c.id"#,
        org_id,
        user_id,
        scope.projects_all,
        scope.projects_managed,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| ClientSummary {
            client: Client {
                id: row.id,
                org_id: row.org_id,
                name: row.name,
                currency: row.currency,
                address: row.address,
                tax_id: row.tax_id,
                active: row.active,
                created_at: row.created_at,
            },
            active_projects: row.active_projects,
            total_projects: row.total_projects,
            project_currencies: row.project_currencies,
            synced_from_harvest: row.synced_from_harvest,
        })
        .collect())
}

#[cfg(test)]
mod tests;
