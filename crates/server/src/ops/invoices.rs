//! Invoices: reading, preparing, generating, editing drafts and moving them
//! between statuses.
//!
//! Invoices are read with `InvoiceReadAll` and generated, edited and moved
//! between statuses with `InvoiceWriteAll`. The managed grants
//! (`InvoiceReadManaged`, `InvoiceDraftWriteManaged`, `InvoiceWriteManaged`)
//! authorize nothing yet: which invoices a person manages is still open (T006,
//! `specs/015-scoped-permissions/contracts/invoice-scope-evidence.md`), and a
//! guessed rule could expose a whole invoice through one of its projects.
//!
//! Preparing, generating and editing a draft also require
//! `BillableRateReadAll`: they price uninvoiced work from the current billable
//! rates, or show each project's invoice defaults, agreed fees and what other
//! invoices billed against them. An issued invoice carries the rates and
//! amounts it recorded, which its invoice grants alone disclose. No invoice
//! payload carries a cost rate.
//!
//! Reads run on [`super::begin_read_snapshot`] with
//! [`super::SnapshotLimits::LockWait`], so every statement sees the snapshot
//! the actor's authority was taken in. Writes run on [`super::begin_gated`]
//! with the `Shared` organization gate and then serialize on the
//! organization's invoice lock ([`balances::lock_invoices`]).

use futures_util::{Stream, TryStreamExt};
use horae_core::invoice::is_overdue;
use horae_core::permissions::catalog::Permission;
use horae_core::permissions::invoices;
use horae_core::types::InvoiceStatus;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{Actor, Done, OpError, Tx};
use crate::models::invoice::{
    ImportedInvoice, ImportedInvoiceLine, InvoiceDefaults, InvoiceDetailView, InvoiceDuplicate,
    InvoiceLine, InvoiceListItem,
};
use crate::models::{Invoice, InvoiceWithLines};
use crate::plugin::AppEvent;
use crate::plugin::event::invoice_payload;

pub mod balances;
pub mod defaults;
pub mod editing;
mod entries;
mod fees;
mod generate;
pub mod preview;
#[cfg(test)]
mod rounding_tests;
pub mod uninvoiced;

pub use generate::{Generation, generate};

pub use horae_core::permissions::invoices::{PREPARE, READ, WRITE};

const ACCESS_REQUIRED: &str = "Current access is required";
const WRITE_REQUIRED: &str = "Permission to manage all invoices is required";
const PREPARE_REQUIRED: &str = "Preparing or editing an invoice requires permission to manage all invoices and view everyone's billable rates";

/// Whether the actor holds every `required` grant.
fn holds(actor: &Actor, required: &[Permission]) -> bool {
    invoices::holds(|permission| actor.has(permission), required)
}

/// Refuses a read unless the actor holds every `required` grant: [`READ`]
/// for issued invoices, [`PREPARE`] for previews and the draft editor.
pub fn authorize_read(actor: &Actor, required: &[Permission]) -> Result<(), OpError> {
    if holds(actor, required) {
        Ok(())
    } else {
        Err(OpError::forbidden(ACCESS_REQUIRED))
    }
}

/// Refuses an actor who may not manage every invoice.
pub(crate) fn authorize_write(actor: &Actor) -> Result<(), OpError> {
    if holds(actor, WRITE) {
        Ok(())
    } else {
        Err(OpError::forbidden(WRITE_REQUIRED))
    }
}

/// Refuses an actor who may not price work into a new invoice or a draft.
/// The write grant is checked first, so its refusal names what is missing.
fn authorize_prepare(actor: &Actor) -> Result<(), OpError> {
    authorize_write(actor)?;
    if holds(actor, PREPARE) {
        Ok(())
    } else {
        Err(OpError::forbidden(PREPARE_REQUIRED))
    }
}

/// Previews read billable sources as they are; generation locks them.
#[derive(Clone, Copy)]
enum SourceRead {
    Preview,
    Generate,
}

/// The organization's invoices, newest first, optionally of one status or one
/// client. It does not authorize: callers hold the actor's [`READ`] grants in
/// the same transaction first.
pub async fn list(
    connection: &mut PgConnection,
    org_id: Uuid,
    status: Option<InvoiceStatus>,
    client_id: Option<Uuid>,
) -> Result<Vec<Invoice>, sqlx::Error> {
    sqlx::query_as!(
        Invoice,
        r#"SELECT id, org_id, client_id, number,
                  status as "status: InvoiceStatus",
                  issued_on as "issued_on: chrono::NaiveDate",
                  due_on as "due_on: chrono::NaiveDate",
                  currency, total_cents, notes, terms_days, po_number,
                  discount_bps, tax1_bps, tax2_name, tax2_bps,
                  subtotal_cents, discount_cents, tax1_cents, tax2_cents, subject,
                  created_at as "created_at: chrono::DateTime<chrono::Utc>"
           FROM invoices
           WHERE org_id = $1
             AND ($2::invoice_status IS NULL OR status = $2)
             AND ($3::uuid IS NULL OR client_id = $3)
           ORDER BY created_at DESC, id DESC"#,
        org_id,
        status as Option<InvoiceStatus>,
        client_id,
    )
    .fetch_all(connection)
    .await
}

/// The invoice list page: every invoice, optionally of one status, with its
/// client's name.
pub async fn list_items(
    tx: &mut Tx,
    actor: &Actor,
    status: Option<InvoiceStatus>,
) -> Result<Vec<InvoiceListItem>, OpError> {
    authorize_read(actor, READ)?;
    let org_id = actor.org_id();
    let invoices = list(tx, org_id, status, None).await?;
    let client_ids: Vec<_> = invoices.iter().map(|invoice| invoice.client_id).collect();
    let names = client_names(tx, org_id, &client_ids).await?;
    let ids: Vec<_> = invoices.iter().map(|invoice| invoice.id).collect();
    let mut imported = imported(tx, org_id, &ids).await?;
    let today = actor.organization()?.today();
    invoices
        .into_iter()
        .map(|invoice| {
            let client_name = names
                .get(&invoice.client_id)
                .cloned()
                .ok_or_else(|| OpError::not_found("Invoice client not found"))?;
            Ok(InvoiceListItem {
                overdue: is_overdue(invoice.status, invoice.due_on, today),
                imported: imported.remove(&invoice.id),
                invoice,
                client_name,
            })
        })
        .collect()
}

/// The Harvest values of the invoices among `ids` that were imported.
async fn imported(
    connection: &mut PgConnection,
    org_id: Uuid,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, ImportedInvoice>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT invoice_id, due_cents, paid_on AS "paid_on: chrono::NaiveDate",
                  discount_rate::text AS "discount_rate?",
                  tax1_rate::text AS "tax1_rate?", tax2_rate::text AS "tax2_rate?",
                  period_start AS "period_start: chrono::NaiveDate",
                  period_end AS "period_end: chrono::NaiveDate"
           FROM harvest_invoices WHERE org_id = $1 AND invoice_id = ANY($2)"#,
        org_id,
        ids,
    )
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.invoice_id,
                ImportedInvoice {
                    due_cents: row.due_cents,
                    paid_on: row.paid_on,
                    discount_rate: row.discount_rate,
                    tax1_rate: row.tax1_rate,
                    tax2_rate: row.tax2_rate,
                    period_start: row.period_start,
                    period_end: row.period_end,
                },
            )
        })
        .collect())
}

/// The Harvest values and lines of an imported invoice; `None` for an
/// invoice made in Horae. Callers authorize, as for [`fetch_invoice_from`].
pub async fn fetch_imported(
    connection: &mut PgConnection,
    org_id: Uuid,
    invoice_id: Uuid,
) -> Result<Option<(ImportedInvoice, Vec<ImportedInvoiceLine>)>, sqlx::Error> {
    let Some(invoice) = imported(connection, org_id, &[invoice_id])
        .await?
        .remove(&invoice_id)
    else {
        return Ok(None);
    };
    Ok(Some((
        invoice,
        imported_lines(connection, invoice_id).await?,
    )))
}

/// An imported invoice's lines, in Harvest's order. Unit prices are padded to
/// the places of the amounts beside them, never cut.
pub async fn imported_lines(
    connection: &mut PgConnection,
    invoice_id: Uuid,
) -> Result<Vec<ImportedInvoiceLine>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT l.kind, l.description, l.quantity::text AS "quantity!",
                  l.unit_price::text AS "unit_price!", l.amount_cents, l.taxed, l.taxed2,
                  l.project_id, i.currency
           FROM harvest_invoice_lines AS l JOIN invoices AS i ON i.id = l.invoice_id
           WHERE l.invoice_id = $1 ORDER BY l.position"#,
        invoice_id,
    )
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| ImportedInvoiceLine {
            unit_price: horae_core::money::pad_to_currency(&row.unit_price, &row.currency),
            kind: row.kind,
            description: row.description,
            quantity: row.quantity,
            amount_cents: row.amount_cents,
            taxed: row.taxed,
            taxed2: row.taxed2,
            project_id: row.project_id,
        })
        .collect())
}

/// One invoice with its lines and client name.
pub async fn detail(
    tx: &mut Tx,
    actor: &Actor,
    invoice_id: Uuid,
) -> Result<InvoiceDetailView, OpError> {
    authorize_read(actor, READ)?;
    let org_id = actor.org_id();
    let (invoice, lines) = fetch_invoice_from(tx, invoice_id, org_id)
        .await?
        .ok_or_else(|| OpError::not_found("Invoice not found"))?;
    let client_name = client_names(tx, org_id, &[invoice.client_id])
        .await?
        .remove(&invoice.client_id)
        .ok_or_else(|| OpError::not_found("Invoice client not found"))?;
    let today = actor.organization()?.today();
    let (imported, imported_lines) = match fetch_imported(tx, org_id, invoice_id).await? {
        Some((imported, lines)) => (Some(imported), lines),
        None => (None, Vec::new()),
    };
    Ok(InvoiceDetailView {
        overdue: is_overdue(invoice.status, invoice.due_on, today),
        invoice,
        lines,
        client_name,
        imported,
        imported_lines,
    })
}

/// What Duplicate copies from an invoice: its client, the projects its lines
/// billed and its values, for preparing a new draft. It reads the source
/// invoice and prices nothing, but leads only to preparation, so it asks for
/// both the read and the preparation grants.
pub async fn duplicate(
    tx: &mut Tx,
    actor: &Actor,
    invoice_id: Uuid,
) -> Result<InvoiceDuplicate, OpError> {
    authorize_read(actor, READ)?;
    authorize_read(actor, PREPARE)?;
    let org_id = actor.org_id();
    refuse_imported(tx, org_id, invoice_id).await?;
    let invoice = fetch_invoice_metadata(&mut **tx, invoice_id, org_id)
        .await?
        .ok_or_else(|| OpError::not_found("Invoice not found"))?;
    // Projects of the client only: a project moved to another client since
    // could not be prepared with this one.
    let project_ids = sqlx::query_scalar!(
        r#"SELECT DISTINCT p.id AS "id!"
           FROM invoice_line_items l
           LEFT JOIN time_entries te ON te.id = l.time_entry_id
           LEFT JOIN project_fee_occurrences f ON f.id = l.fee_occurrence_id
           JOIN projects p ON p.id = COALESCE(te.project_id, f.project_id)
           WHERE l.invoice_id = $1 AND p.org_id = $2 AND p.client_id = $3
           ORDER BY 1"#,
        invoice_id,
        org_id,
        invoice.client_id,
    )
    .fetch_all(&mut **tx)
    .await?;
    Ok(InvoiceDuplicate {
        source_id: invoice.id,
        source_number: invoice.number,
        client_id: invoice.client_id,
        project_ids,
        defaults: InvoiceDefaults {
            terms_days: i16::try_from(invoice.terms_days)
                .map_err(|_| OpError::conflict("Invoice payment terms are out of range"))?,
            po_number: invoice.po_number,
            discount_bps: invoice.discount_bps,
            tax1_bps: invoice.tax1_bps,
            tax2_name: invoice.tax2_name,
            tax2_bps: invoice.tax2_bps,
        },
    })
}

pub(crate) const IMPORTED_READ_ONLY: &str = "Invoices imported from Harvest cannot be edited";

/// Refuses an invoice imported from Harvest: it is read only, apart from the
/// status changes [`set_status`] allows (spec 025, Q3).
async fn refuse_imported(tx: &mut Tx, org_id: Uuid, id: Uuid) -> Result<(), OpError> {
    let imported = sqlx::query_scalar!(
        r#"SELECT source = 'harvest' AS "imported!" FROM invoices WHERE id = $1 AND org_id = $2"#,
        id,
        org_id,
    )
    .fetch_optional(&mut **tx)
    .await?;
    if imported == Some(true) {
        return Err(OpError::conflict(IMPORTED_READ_ONLY));
    }
    Ok(())
}

async fn client_names(
    tx: &mut Tx,
    org_id: Uuid,
    client_ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, String>, OpError> {
    // Only identities referenced by the already-authorized invoice read; never
    // the client catalog or its address, tax ID and rate fields.
    let clients = sqlx::query!(
        "SELECT id, name FROM clients WHERE org_id=$1 AND id=ANY($2)",
        org_id,
        client_ids,
    )
    .fetch_all(&mut **tx)
    .await?;
    Ok(clients
        .into_iter()
        .map(|client| (client.id, client.name))
        .collect())
}

/// Moves an invoice along draft → sent → paid, or voids a draft or sent
/// invoice, reopening its time. Sending, paying and voiding each raise their
/// plugin event.
pub async fn set_status(
    tx: &mut Tx,
    actor: &Actor,
    id: Uuid,
    target: InvoiceStatus,
) -> Result<Done<Invoice>, OpError> {
    authorize_write(actor)?;
    super::harvest_mirror::guard(
        tx,
        actor,
        crate::models::harvest_mirror::MirrorEntity::Invoice,
        Some(id),
    )
    .await?;
    let org_id = actor.org_id();
    balances::lock_invoices(tx, org_id).await?;

    // Validate under the same row lock as the transition: payment and void
    // must not both accept a previously observed 'sent' state.
    let current = sqlx::query!(
        r#"SELECT status as "status: InvoiceStatus", source = 'harvest' AS "imported!"
           FROM invoices WHERE id = $1 AND org_id = $2 FOR UPDATE"#,
        id,
        org_id,
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| OpError::not_found("Invoice not found"))?;
    let current_status = current.status;

    // Horae's own: draft->sent, sent->paid, draft|sent->void. An invoice
    // imported from Harvest was sent there, and can only be paid, written
    // off (closed) or voided here.
    let valid = if current.imported {
        matches!(
            (current_status, target),
            (
                InvoiceStatus::Sent,
                InvoiceStatus::Paid | InvoiceStatus::Closed | InvoiceStatus::Void
            )
        )
    } else {
        matches!(
            (current_status, target),
            (InvoiceStatus::Draft, InvoiceStatus::Sent)
                | (InvoiceStatus::Sent, InvoiceStatus::Paid)
                | (InvoiceStatus::Draft, InvoiceStatus::Void)
                | (InvoiceStatus::Sent, InvoiceStatus::Void)
        )
    };
    if !valid {
        return Err(OpError::conflict(format!(
            "Cannot transition invoice from {} to {}",
            current_status, target
        )));
    }

    // Reopened time is editable again, so its previously frozen rounding no
    // longer represents a locked duration. Invoice lines remain unchanged.
    if target == InvoiceStatus::Void {
        // An invoice made in Horae may bill entries that came from Harvest;
        // reopening them would change them under the mirror.
        let billed = sqlx::query_scalar!("SELECT id FROM time_entries WHERE invoice_id = $1", id)
            .fetch_all(&mut **tx)
            .await?;
        for entry in billed {
            super::harvest_mirror::guard(
                tx,
                actor,
                crate::models::harvest_mirror::MirrorEntity::TimeEntry,
                Some(entry),
            )
            .await?;
        }
        sqlx::query!(
            r#"UPDATE time_entries
               SET invoice_id = NULL, state = 'open', rounded_minutes = NULL
               WHERE invoice_id = $1"#,
            id,
        )
        .execute(&mut **tx)
        .await?;
    }
    if current.imported && target == InvoiceStatus::Paid {
        let today = actor.organization()?.today();
        sqlx::query!(
            "UPDATE harvest_invoices SET due_cents = 0, paid_on = $3
             WHERE invoice_id = $1 AND org_id = $2",
            id,
            org_id,
            today as chrono::NaiveDate,
        )
        .execute(&mut **tx)
        .await?;
    }

    let invoice = sqlx::query_as!(
        Invoice,
        r#"UPDATE invoices SET status = $3
           WHERE id = $1 AND org_id = $2
           RETURNING id, org_id, client_id, number,
                     status as "status: InvoiceStatus",
                     issued_on as "issued_on: chrono::NaiveDate",
                     due_on as "due_on: chrono::NaiveDate",
                     currency, total_cents, notes, terms_days, po_number,
                     discount_bps, tax1_bps, tax2_name, tax2_bps,
                     subtotal_cents, discount_cents, tax1_cents, tax2_cents, subject,
                     created_at as "created_at: chrono::DateTime<chrono::Utc>""#,
        id,
        org_id,
        target as InvoiceStatus,
    )
    .fetch_one(&mut **tx)
    .await?;

    let occurred_at = chrono::Utc::now();
    let payload = invoice_payload(&invoice);
    let event = match target {
        InvoiceStatus::Sent => Some(AppEvent::InvoiceSent {
            occurred_at,
            org_id,
            invoice: payload,
        }),
        InvoiceStatus::Paid => Some(AppEvent::InvoicePaid {
            occurred_at,
            org_id,
            invoice: payload,
        }),
        InvoiceStatus::Void => Some(AppEvent::InvoiceVoided {
            occurred_at,
            org_id,
            invoice: payload,
        }),
        // There is no closed event (spec 025, R-15).
        InvoiceStatus::Draft | InvoiceStatus::Closed => None,
    };
    Ok(match event {
        Some(event) => Done::new(invoice).with(event),
        None => Done::new(invoice),
    })
}

/// The invoice and its lines as they are now, after a write.
async fn with_lines(tx: &mut Tx, org_id: Uuid, id: Uuid) -> Result<InvoiceWithLines, OpError> {
    let (invoice, lines) = fetch_invoice_from(tx, id, org_id)
        .await?
        .ok_or_else(|| OpError::not_found("Invoice not found"))?;
    Ok(InvoiceWithLines { invoice, lines })
}

/// Shared org-scoped invoice projection. Callers authorize the actor and choose
/// the transaction so metadata and lines belong to the same snapshot.
pub async fn fetch_invoice_from(
    connection: &mut sqlx::PgConnection,
    invoice_id: uuid::Uuid,
    org_id: uuid::Uuid,
) -> Result<Option<(crate::models::Invoice, Vec<InvoiceLine>)>, sqlx::Error> {
    let Some(invoice) = fetch_invoice_metadata(&mut *connection, invoice_id, org_id).await? else {
        return Ok(None);
    };
    let lines = stream_invoice_lines(&mut *connection, invoice_id)
        .try_collect()
        .await?;
    Ok(Some((invoice, lines)))
}

pub async fn fetch_invoice_metadata(
    executor: impl sqlx::PgExecutor<'_>,
    invoice_id: uuid::Uuid,
    org_id: uuid::Uuid,
) -> Result<Option<crate::models::Invoice>, sqlx::Error> {
    sqlx::query_as!(
        crate::models::Invoice,
        r#"SELECT id, org_id, client_id, number,
                  status as "status: InvoiceStatus",
                  issued_on as "issued_on: chrono::NaiveDate",
                  due_on as "due_on: chrono::NaiveDate",
                  currency, total_cents, notes, terms_days, po_number,
                  discount_bps, tax1_bps, tax2_name, tax2_bps,
                  subtotal_cents, discount_cents, tax1_cents, tax2_cents, subject,
                  created_at as "created_at: chrono::DateTime<chrono::Utc>"
           FROM invoices
           WHERE id = $1 AND org_id = $2"#,
        invoice_id,
        org_id,
    )
    .fetch_optional(executor)
    .await
}

fn stream_invoice_lines<'e>(
    executor: impl sqlx::PgExecutor<'e> + 'e,
    invoice_id: uuid::Uuid,
) -> impl Stream<Item = Result<InvoiceLine, sqlx::Error>> + 'e {
    sqlx::query_as!(
        InvoiceLine,
        r#"SELECT id, invoice_id, time_entry_id, fee_occurrence_id, description,
                  minutes, rate_cents, amount_cents
           FROM invoice_line_items
           WHERE invoice_id = $1
           ORDER BY id"#,
        invoice_id,
    )
    .fetch(executor)
}
