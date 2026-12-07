# Contract: Harvest REST API (consumed) + inverse-of-exporter mapping

This feature **consumes Harvest's real REST API** (Harvest → Horae) as its primary source. Do not confuse it with Horae's own read-only Harvest-**compatible** exporter in `crates/horae/src/harvest/` (Horae → Harvest); that exporter is the **inverse reference** the importer inverts, not a surface this feature adds. This contract pins (A) the real Harvest API surface the importer calls, and (B) the field mapping, taken by inverting the exporter.

## A. Real Harvest API consumed (primary source)

### Authorization — OAuth2 authorization-code flow

- **Authorize** (browser redirect): Harvest's identity host authorization endpoint (`id.getharvest.com`), with the configured client id, redirect URL, and `response_type=code`. The admin signs in to Harvest and authorizes; Harvest redirects back to Horae's callback with a `code`.
- **Token exchange** (server-side): POST the `code` to Harvest's identity-host token endpoint with client id/secret and redirect URL; receive `access_token`, `refresh_token`, and `expires_in`.
- **Account id**: resolve the Harvest **account id** (identity host accounts endpoint) — required on every data call.
- **Refresh**: when `access_token` is expired, POST the stored `refresh_token` (`grant_type=refresh_token`) to the token endpoint for a fresh pair. A failed refresh (revoked/expired) → reject the run with a "reconnect Harvest" message (FR-024).
- **Refused access**: an HTTP 403 on a collection fails the run with that collection's error kind (`<collection>_forbidden`, for example `user_assignments_forbidden`). The kind appears in the job's errors, and the run page says the connected Harvest user can't read that collection and that a Harvest administrator should connect Horae. Invoices keep `invoices_forbidden` (spec 025 Q12). A 403 outside any one collection stays `forbidden`.
- **Connection role**: each run reads the connected user's `access_roles` (`GET /users/me`). A user who is not a Harvest `administrator` sees only the user and task assignments of projects they manage, with no 403 for the rest. The run goes on, and its report (and the mirror's status) says that memberships and rates may be incomplete (`limited_access`).
- **Storage**: `access_token`, `refresh_token`, `expires_at`, and `harvest_account_id` are stored **encrypted at rest** in `harvest_credentials` (data-model.md), never returned to the browser or logged (FR-022).

### Required request headers (every data call)

- `Authorization: Bearer <access_token>`
- `Harvest-Account-Id: <harvest_account_id>`
- `User-Agent: <Horae identifier + contact>` (Harvest requires a meaningful user agent)
- `Accept: application/json`

Data base host: Harvest's API v2 data host (`api.harvestapp.com/v2`).

### Endpoints pulled (in FK-safe order)

| Order | Harvest endpoint | Feeds Horae |
|---|---|---|
| 1 | `GET /clients` | `clients` |
| 2 | `GET /projects` | `projects` (references `client`) |
| 3 | `GET /tasks` and `GET /task_assignments` | `tasks` + `project_tasks`: on a project the import created, each assignment, active or not, sets the link's `billable` and `rate_cents` (`hourly_rate`); a new link is active when the assignment and the task are |
| 4 | `GET /users` | match or create each person (FR-010, superseded by spec 019); a created person takes `default_hourly_rate` (`billable_rate_cents`), `cost_rate` (`cost_rate_cents`) and `timezone` (below), each when Harvest changes it (harvest-parity D-024); a matched account keeps its own |
| 5 | `GET /user_assignments` | `assignments` with `rate_cents`: the assignment's `hourly_rate` when `use_default_rates` is false; else, on a project billed by person, the person's `default_hourly_rate`; else none. Active assignments only, except on a project billed by person (below); an inactive assignment removes nothing. On a project and a person the import created, `is_project_manager` (on an active assignment) designates an active person and adds managed project read and write and managed time read and approve, when Harvest's flag changes; an assignment the import no longer sees ends it (harvest-parity D-023; 027 research R-3) |
| 6 | `GET /time_entries` | `time_entries` (references user/client/project/task by id) |

### Project billing

On a project the import created, a project's `bill_by` and `hourly_rate` set its rate mode
(`project_settings.rate_mode`) and, when it bills by project, its rate (`projects.rate_cents`).
Every import does this, so Harvest's billing wins on re-import:

| Harvest `bill_by` | `rate_mode` | `projects.rate_cents` |
|---|---|---|
| `Project` | `project` | `hourly_rate` (0 when Harvest has none) |
| `Tasks` | `task` | unchanged |
| `People` | `person` | unchanged |
| `none` | `project` | 0 |

`none` is Harvest's "no billable rate": hours stay billable and carry no amount. Project mode at a
zero rate prices them at zero, and the project editor, which requires a rate in project mode, still
saves the project; the task and person modes would fall back to the client's default rate. A
project without settings gets them with the values that keep what it showed before (members see its
reports, an hours budget counts non-billable time, Net 30), owned by the organization's first
administrator. A project with settings keeps all of them except the rate mode. The CSV source has
no billing method, so its projects keep the legacy precedence.

**Type.** A project Harvest does not bill (`is_billable` false) is `non_billable`; a billable one is
`time_and_materials`. Unlike the rate mode, the type follows Harvest only when Harvest's changes from
the last one a run read (kept in `harvest_import_map.harvest_seen`, as D-022 does for people's
active flag), so a type an administrator sets in Horae stays until Harvest changes the project. The
first run after this shipped reads every project, so each created project takes Harvest's type
once.

A Horae project the import matched by code or name, rather than created, keeps its own type, rate
mode, project rate, task rates and currency. A project counts as created by the import when its
provenance was recorded in the transaction that inserted it.

**People.** An account the import created carries Harvest's default and cost rates, followed when
Harvest changes them (harvest-parity D-024; an account it matched keeps its own). On a project
the import created that bills by person ([harvest-parity D-021](../../harvest-parity.md)):

- An assignment that uses the person's default rates gets the person's `default_hourly_rate` as
  its rate, and every import updates it. Harvest applies that rate as a plain number in the
  project's currency, and so does the assignment.
- A person whose assignment is inactive but who has time on the project keeps the membership, or
  gets it, at the assignment's rate, because Harvest still prices that time. "Has time" means
  Horae already holds some of the person's time on the project, or an entry being imported brings
  it. A person with an inactive assignment and no time is not added.

On other projects, an assignment that uses the default rates has no rate, and an inactive one adds
nobody.

**Currency.** Harvest projects have no currency: a project bills in its client's. On every import,
a project the import created moves to its Harvest client's currency while none of its time is
invoiced. Otherwise, and for a matched Horae project with settings (which prices in its own
currency), a differing currency is reported once per project as a `currency` error on the project,
and entries whose task link they create get the link without the entry's rate, which is in the
other currency. The entries themselves import. The CSV source has no project record to report
the difference on, so a CSV row whose rate would create such a link still fails.

**Rates.** Rates convert exactly to hundredths in every currency. A rate with a third non-zero
decimal (or an unknown `bill_by`) is left out and reported as a not-imported value of its record,
for example `project 20 hourly_rate` or `user_assignment 31 default_hourly_rate` (the person's
default rate that the assignment would carry). The record and its entries import, and the column
keeps what it had (none on a new record). Currencies with three decimals (KWD, BHD, JOD, OMR, TND)
have no rates finer than hundredths in Horae; a production account has none.

**Time zones.** Harvest names a person's zone as Ruby on Rails does ("Berlin", "Mountain Time (US &
Canada)"); Horae stores the IANA zone (`Europe/Berlin`, `America/Denver`), looked up in a short
table of the Rails names that are not their zone's city and otherwise by city
(`importers::harvest::zones`). A person the import or the mirror created takes it when Harvest's
value changes from the last one a run read, so a zone set in Horae stays until Harvest changes it;
an account they matched keeps its own (019 FR-003). A name with no known zone is reported as
`person N timezone` and changes nothing.

Each object carries a stable numeric `id` (→ provenance) and an `updated_at` (→ incremental watermark).

### Pagination

- Responses are paginated; follow `links.next` to completion, including cursor URLs whose numeric `next_page` is null. The importer requests 100 records and rejects responses exceeding 2,000 records or 10 MiB of decompressed JSON. Next links must retain the authenticated origin and collection path; redirects, cycles, user information and fragments are rejected. See Harvest's [pagination documentation](https://help.getharvest.com/api-v2/introduction/overview/pagination/).
- Time-entry pages use a capacity-one queue between blocking HTTP and async SQL. Catalog metadata is retained for reference resolution; it is not constant-memory storage. A later fetch failure rolls back the data transaction. See [performance and remaining limits](../performance.md).

### Rate limiting & backoff

- Harvest's [general-endpoint limit](https://help.getharvest.com/api-v2/introduction/overview/general/) is 100 requests per 15 seconds. The importer spaces requests by at least 160 ms and retries an HTTP `429` according to the full `Retry-After` delay. It permits six attempts per page; delays above five minutes fail for a later retry, rather than being shortened. Other consumers of the same account can still cause throttling. Data-page connect/request deadlines are 10/30 seconds, but the existing client's non-interruptible system DNS lookup can exceed the request deadline.

### Incremental sync

- Only time entries use `updated_since`; catalogs are fetched in full. An error-free committing run with source timestamps advances the time-entry watermark atomically with data/provenance, capped at the start of capture with a one-second overlap. Empty responses, missing timestamps, row errors and preview leave it unchanged. A full re-sync remains available. Provenance keeps repeated boundary records duplicate-free.
- **Deletions are not reported (known limitation)**: `updated_since` returns only changed or new records — Harvest never lists deletions this way. Re-sync is therefore **additive/updating only, not a mirror**: a record deleted in Harvest after import stays in Horae. A future "mirror-delete" mode (diffing Harvest's full id set against `harvest_import_map` to remove upstream-deleted records) is deferred (spec.md Out-of-Scope).

## B. Field mapping — invert the existing `/harvest/v2` exporter

Horae's exporter (`crates/horae/src/harvest/` — `mod.rs`, `types.rs`, `auth.rs`) already encodes the Horae↔Harvest correspondence when it emits Harvest JSON. The importer performs the **opposite** transform, reusing those field semantics so import and export stay symmetric (research.md §2).

### What the exporter already encodes

- **Time entry** (`HarvestTimeEntry`): `hours = minutes / 60`, `rounded_hours` from org rounding config, `spent_date`, `notes`, `billable`, `billable_rate = cents / 100`, `cost_rate = cents / 100`, refs to `user` / `client` / `project` / `task`.
- **Project** (`HarvestProject`): `code`, `name`, `is_active`, `is_billable`, `bill_by`, `budget_by`, `budget` (from `budget_minutes / 60` or `budget_amount_cents / 100`), `client` ref.
- **Client** (`HarvestClient`): `name`, `is_active`, `address`, `currency`.
- **Task** (`HarvestTask`): `name`, `is_active`, `billable_by_default`, `default_hourly_rate = cents / 100`.
- **User** (`HarvestUser`): `first_name`, `last_name`, `email`, rates — the importer reads this shape (via `GET /users`) to match or create people and to set their default billable and cost rates.

### Inverse transforms the importer performs

| Export (existing, Horae → Harvest) | Import (this feature, Harvest → Horae) |
|---|---|
| `hours = minutes / 60` | `minutes = round(hours * 60)` |
| `rate = cents / 100` | `cents = round(rate * 100)` |
| `budget = budget_minutes / 60` or `budget_amount_cents / 100` | `budget_minutes` / `budget_amount_cents` from Harvest `budget` + `budget_by` |
| `client.currency` passthrough | `clients.currency` from the Harvest client `currency` (API) / `Currency` column (CSV) |
| enabled task → `billable_by_default` | `tasks.billable_default` + `project_tasks.billable` (from Harvest `task_assignments`) |

**Precision caveat**: `minutes = round(hours * 60)` recovers the exact original minutes only when the source supplies sufficient-precision `hours` (Harvest's API `hours` and a well-formed CSV decimal both do — `0.25` → 15, `1.5` → 90). The zero-drift reconciliation (SC-003/SC-007) assumes this; a source that pre-rounded hours to too few decimals could differ by a minute. This is a property of the source data, not the conversion.

**JSON decoding**: the server enables `serde_json/arbitrary_precision` and retains `hours`, `billable_rate`, `cost_rate` and task `default_hourly_rate` as exact JSON numbers through both the page `Value` and typed-record stages. Neither stage converts them to `f64` or rounds them to a fixed number of decimal places. This is necessary because [Harvest defines entry hours and rates as decimals](https://help.getharvest.com/api-v2/timesheets-api/timesheets/time-entries/).

JSON exponents from −38 through +38 are expanded by moving the decimal point, adding at most 38 zeros. Larger exponents remain unexpanded and fail the checked minute/rate conversion as a record error; they are never expanded into unbounded allocations. The existing core limits (38 fractional digits, an unscaled numerator at most `i128::MAX`, and a scaled result within `i64`) still apply. Invalid/out-of-range converted values retain their source record location, do not prevent later valid rows from importing, and suppress watermark advancement. User-entered duration syntax and the CSV adapter are unchanged.

This preserves numeric input precision; it does **not** solve historical per-entry monetary fidelity. The current engine still stores a shared project-task billing rate, does not persist entry-specific cost rates/amounts, and does not reconcile every imported monetary field. Those mapping limitations remain separate from decimal decoding.

## Boundary

- The importer **reads** `crates/horae/src/harvest/` only as a mapping reference; it does not modify it and does not route writes through it (that module is read-only by design — Constitution IV).
- The real Harvest API is reached over outbound HTTPS from the server; the OAuth **callback** is a plain Axum route beside the existing `auth::router()` (a browser redirect target, so it cannot be a `#[server]` fn) and persists only the connection credentials, not domain data (plan.md, Constitution Check).
