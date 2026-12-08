//! Layer 3: each Harvest invoice, drafts included, against its imported copy
//! (FR-030).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use horae_core::importers::harvest::invoice::map_state;
use horae_core::money::amount_step;
use horae_core::parity::{Facts, Impact, Layer, Outcome, rounding_explains};
use uuid::Uuid;

use super::harvest::Records;
use super::{Comparison, Ids, Provenance, Scope, cents, money_text};
use crate::models::harvest_parity::ParitySubject;
use crate::ops::Tx;

/// Amount fields, whose differences the rounding rule may explain.
const AMOUNTS: [&str; 5] = ["subtotal", "discount", "taxes", "total", "due_amount"];

pub(super) async fn compare(
    tx: &mut Tx,
    org_id: Uuid,
    scope: &Scope,
    records: &Records,
    provenance: &Provenance,
    out: &mut Comparison,
) -> anyhow::Result<()> {
    if !scope.invoices {
        out.counts
            .entry(Layer::Invoices)
            .or_default()
            .not_applicable = true;
        return Ok(());
    }
    let rows = sqlx::query!(
        r#"SELECT i.id, hi.harvest_invoice_id, i.number, i.client_id, i.status::text AS "status!",
                  i.issued_on AS "issued_on: chrono::NaiveDate", i.due_on AS "due_on: chrono::NaiveDate",
                  i.currency, i.subtotal_cents AS "subtotal_cents!",
                  i.discount_cents, i.tax1_cents + i.tax2_cents AS "taxes!", i.total_cents,
                  hi.due_cents,
                  (SELECT count(*) FROM harvest_invoice_lines l WHERE l.invoice_id = i.id) AS "lines!",
                  (SELECT COALESCE(sum(l.amount_cents), 0) FROM harvest_invoice_lines l
                    WHERE l.invoice_id = i.id)::bigint AS "line_sum!"
             FROM invoices i JOIN harvest_invoices hi ON hi.invoice_id = i.id
            WHERE i.org_id = $1 AND i.source = 'harvest'"#,
        org_id
    )
    .fetch_all(&mut **tx)
    .await?;
    let ours: HashMap<i64, _> = rows
        .into_iter()
        .map(|row| (row.harvest_invoice_id, row))
        .collect();
    let mut linked_ours: BTreeMap<Uuid, BTreeSet<String>> = BTreeMap::new();
    for row in sqlx::query!(
        "SELECT invoice_id AS \"invoice_id!\", id FROM time_entries
          WHERE org_id = $1 AND invoice_id IS NOT NULL",
        org_id
    )
    .fetch_all(&mut **tx)
    .await?
    {
        linked_ours
            .entry(row.invoice_id)
            .or_default()
            .insert(provenance.reference(Some(row.id)));
    }
    let mut linked_theirs: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    for entry in &records.entries {
        // A netted correction has no Horae entry of its own: its original's
        // entry, and billing, stand for both.
        if let Some(invoice) = entry.invoice.as_ref()
            && !provenance.is_correction(entry.id)
        {
            linked_theirs
                .entry(invoice.id)
                .or_default()
                .insert(entry.id.to_string());
        }
    }

    let mut paired = BTreeSet::new();
    for invoice in &records.invoices {
        let in_flight = scope.changed_after_snapshot(Some(invoice.updated_at));
        let mut ids = Ids {
            harvest_id: Some(invoice.id),
            ..Ids::default()
        };
        let Some(row) = ours.get(&invoice.id) else {
            ids.impact = Impact {
                minutes: 0,
                cents: cents(&invoice.amount).unwrap_or_default().abs(),
                currency: invoice.currency.trim().to_uppercase(),
            };
            ids.subject = Some(ParitySubject {
                name: Some(invoice.number.clone()),
                client: invoice.client.name.clone(),
                date: Some(invoice.issue_date),
                ..ParitySubject::default()
            });
            out.add(
                Layer::Invoices,
                "invoice",
                ids,
                Outcome::MissingInHorae,
                Facts {
                    in_flight,
                    ..Facts::default()
                },
            );
            continue;
        };
        paired.insert(invoice.id);
        ids.horae_id = Some(row.id);
        ids.impact.currency = row.currency.trim().to_uppercase();
        let amount = |value: Option<&serde_json::Number>| value.and_then(cents).unwrap_or(0);
        let subtotal: i64 = invoice
            .line_items
            .iter()
            .map(|line| cents(&line.amount).unwrap_or(0))
            .sum();
        let state = map_state(&invoice.state)
            .map_or_else(|_| invoice.state.clone(), |status| status.to_string());
        let join = |set: Option<&BTreeSet<String>>| {
            set.map(|ids| ids.iter().cloned().collect::<Vec<_>>().join(" "))
                .unwrap_or_default()
        };
        let fields = horae_core::parity::diff_fields([
            (
                "number",
                invoice.number.trim().to_owned(),
                row.number.trim().to_owned(),
            ),
            (
                "client",
                invoice.client.id.to_string(),
                provenance.reference(Some(row.client_id)),
            ),
            ("state", state, row.status.clone()),
            (
                "issue_date",
                invoice.issue_date.to_string(),
                row.issued_on.to_string(),
            ),
            (
                "due_date",
                invoice
                    .due_date
                    .map(|day| day.to_string())
                    .unwrap_or_default(),
                row.due_on.to_string(),
            ),
            (
                "subtotal",
                money_text(subtotal),
                money_text(row.subtotal_cents),
            ),
            (
                "discount",
                money_text(amount(invoice.discount_amount.as_ref())),
                money_text(row.discount_cents),
            ),
            (
                "taxes",
                money_text(
                    amount(invoice.tax_amount.as_ref()) + amount(invoice.tax2_amount.as_ref()),
                ),
                money_text(row.taxes),
            ),
            (
                "total",
                money_text(amount(Some(&invoice.amount))),
                money_text(row.total_cents),
            ),
            (
                "due_amount",
                money_text(amount(Some(&invoice.due_amount))),
                money_text(row.due_cents),
            ),
            (
                "lines",
                invoice.line_items.len().to_string(),
                row.lines.to_string(),
            ),
            (
                "linked_entries",
                join(linked_theirs.get(&invoice.id)),
                join(linked_ours.get(&row.id)),
            ),
        ]);
        let lines = u32::try_from(invoice.line_items.len()).unwrap_or(u32::MAX);
        let step = amount_step(&row.currency);
        let rounding = !fields.is_empty()
            && fields.iter().all(|field| {
                AMOUNTS.contains(&field.field.as_str())
                    && rounding_explains(
                        parse_money(&field.harvest),
                        parse_money(&field.horae),
                        // Horae's subtotal must be the sum of its own lines.
                        if field.field == "subtotal" {
                            row.line_sum
                        } else {
                            parse_money(&field.horae)
                        },
                        lines,
                        step,
                    )
            });
        out.add(
            Layer::Invoices,
            "invoice",
            ids,
            if fields.is_empty() {
                Outcome::Equal
            } else {
                Outcome::Different(fields)
            },
            Facts {
                rounding,
                in_flight,
                ..Facts::default()
            },
        );
    }
    for (harvest_id, row) in &ours {
        if !paired.contains(harvest_id) {
            out.add(
                Layer::Invoices,
                "invoice",
                Ids {
                    harvest_id: Some(*harvest_id),
                    horae_id: Some(row.id),
                    impact: Impact {
                        minutes: 0,
                        cents: row.total_cents.abs(),
                        currency: row.currency.trim().to_uppercase(),
                    },
                    ..Ids::default()
                },
                Outcome::ExtraInHorae,
                Facts::default(),
            );
        }
    }
    Ok(())
}

/// Plain decimal text back to hundredths; the texts come from `money_text`.
fn parse_money(text: &str) -> i64 {
    horae_core::money::parse_cents(text).unwrap_or(i64::MAX)
}
