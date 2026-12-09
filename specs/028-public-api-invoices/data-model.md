# Data Model: Invoices in the public API

## Storage (migration 0039)

`invoices.updated_at timestamptz NOT NULL DEFAULT clock_timestamp()`

- Backfill: `updated_at = created_at`.
- Trigger `invoices_set_updated_at`, BEFORE UPDATE, `set_updated_at()` (stamps
  `clock_timestamp()`, migration 0006) when any of these differ between `OLD` and `NEW`:
  `client_id, number, status, issued_on, due_on, currency, total_cents, notes, po_number, discount_bps, tax1_bps, tax2_name, tax2_bps, discount_cents, tax1_cents, tax2_cents, subject, source, rounding`. A new stored column of `invoices` joins this list.
- Function `touch_invoice()`, AFTER row trigger: `UPDATE invoices SET updated_at = clock_timestamp()` for the row's `invoice_id` (old and new, if an update moves the row), and
  nothing when an update leaves the row as it was. It runs on:
  - `invoice_line_items`, INSERT, UPDATE or DELETE (`invoice_line_items_touch_invoice`), in place
    of `invalidate_invoice_editor()`, which is dropped: the update of the invoice advances
    `edit_revision` through `invoices_edit_revision`, as that function did;
  - `harvest_invoice_lines`, INSERT, UPDATE or DELETE (`harvest_invoice_lines_touch_invoice`);
  - `harvest_invoices`, UPDATE, when `due_cents, paid_on, discount_rate, tax1_rate, tax2_rate, period_start, period_end` differ, the rates as written (`harvest_invoices_touch_invoice`).
    `harvest_updated_at` and `unlisted` are left out.
- It writes `updated_at` alone, which `invoices_set_updated_at` does not watch, so no trigger loops.
  The Harvest importer replaces only the lines that changed, so a re-import of the same lines
  stamps nothing.
- Index `invoices_org_id_updated_at_idx (org_id, updated_at)`.

## Shared reads (`ops::invoices::reads`)

| Name | Shape |
| --- | --- |
| `InvoiceQuery` | `status: Option<InvoiceStatus>`, `client_id: Option<Uuid>`, `updated_since: Option<DateTime<Utc>>`, `after: Option<Uuid>`, `limit: u32` |
| `Source` | `Horae`, `Harvest`: `invoices.source` |
| `InvoiceRecord` | `item: InvoiceListItem`, `source`, `updated_at` |
| `InvoiceDetailRecord` | `detail: InvoiceDetailView`, `source`, `updated_at` |
| `page(tx, actor, &InvoiceQuery)` | up to `limit + 1` records in `id` order |
| `get(tx, actor, id)` | `detail` plus `source` and `updated_at` |

## Public types (`v1::types`)

`Invoice`

| Field | Type | Notes |
| --- | --- | --- |
| `id` | uuid | |
| `number` | string | |
| `status` | `draft` | `sent` | `paid` | `closed` | `void` | `closed`: written off, imported only |
| `source` | `horae` | `harvest` | `invoices.source` |
| `client_id`, `client_name` | uuid, string | the client's name now |
| `subject` | string | empty when unset |
| `issued_on`, `due_on` | date | |
| `overdue` | bool | sent, unpaid, past due on the organization's today |
| `currency` | string | ISO 4217 |
| `subtotal`, `discount`, `tax`, `second_tax`, `total` | Money | ISO 4217 minor units |
| `second_tax_name` | string | null | |
| `po_number` | string | empty when unset |
| `notes` | string | null | |
| `created_at`, `updated_at` | date-time | |

`InvoiceDetail`: every field of `Invoice`, and `lines: InvoiceLine[]` in the invoice's order.

`InvoiceLine`: `description`, `time_entry_id` (uuid | null), `minutes` (int | null),
`hourly_rate` (Rate | null), `amount` (Money). Fees and imported lines have `null` time entry,
minutes and rate.
