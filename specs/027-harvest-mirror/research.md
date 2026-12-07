# Research: Harvest mirror mode, parity checks and the durable jobs crate

Sources: Harvest's public API v2 documentation (read 2026-11-25), the `underway` 0.2.0 crate source
(MIT or Apache-2.0, read for ideas; nothing is copied), and Horae at `f4e142bd`.

## R-1. Harvest API limits

Read from the public docs:

| Fact | Source |
| --- | --- |
| General requests: 100 per 15 seconds | `api-v2/introduction/overview/general/` |
| Reports API requests: 100 per 15 minutes | same page |
| Over the limit: HTTP 429, with the seconds to wait in `Retry-After` | same page |
| A request without `User-Agent` gets 400 | same page |
| `per_page` defaults to and tops out at 2000 (invoices default to 100); a larger value is 422 | `overview/pagination/`, `invoices/invoices/` |
| Follow the `links.next` URL instead of building page URLs; `cursor` beats `page` | `overview/pagination/` |
| Time reports (`/v2/reports/time/clients`, `projects`, `tasks`, `team`) need `from` and `to`, at most 365 days apart | `reports-api/reports/time-reports/` |
| They return `total_hours`, `billable_hours`, `currency`, `billable_amount`; the amounts only for administrators and managers who can see billable rates | same page |
| `include_fixed_fee=true` adds billable amounts for fixed-fee projects | same page |
| `/v2/reports/uninvoiced` needs `from` and `to` (365 days at most); returns per project `total_hours`, `uninvoiced_hours`, `uninvoiced_expenses`, `uninvoiced_amount`, `currency` | `reports-api/reports/uninvoiced-report/` |
| `/v2/invoices` needs an administrator, or a manager who can create and edit invoices | `invoices-api/invoices/invoices/` |
| Payments are listed per invoice only (`/v2/invoices/{id}/payments`) | `invoices-api/invoices/invoice-payments/` |

Decision: one limiter per Harvest account in the server process with two buckets, general (90 per
15 s, leaving room for a person browsing Harvest's own API tools) and reports (90 per 15 min). Every
job that calls Harvest takes tokens from it. The existing HTTP client already retries 429, 502, 503
and 504 with `Retry-After` (`crates/harvest/src/http.rs`), so the limiter only needs to keep a pass
from tripping the limit, not to recover from it.

Rationale: the docs do not say whether the two limits share a counter. Two buckets are right if they
do not, and the general bucket's margin covers the reports calls if they do.

Alternatives considered: a limiter in the database, shared across server instances. Shipyard runs one
instance; if a second appears, the 429 handling still holds and the margin halves. Not worth a table.

## R-2. `updated_since` semantics and the watermark

Every list the mirror needs takes `updated_since`: users, clients, projects, tasks, user assignments,
task assignments, time entries, invoices, and payments per invoice. The docs give the type as an ISO
8601 UTC date and time and do not say whether the bound is inclusive. They mention no deletion feed
and no webhooks for v2.

Decision:

- A step's watermark is the time the step started (Horae's clock) minus a margin of 5 minutes. The
  margin covers the unknown inclusivity, clock skew up to a few minutes, and records committed in
  Harvest while the step paged through. Re-reading a record costs a skip (FR-014).
- The watermark is stored per entity in `harvest_credentials.synced_watermark`, the store the
  importer already uses for time entries and invoices. The mirror writes the other six keys.
- A step that ends with failed or deferred records stores its watermark one second before the
  oldest of them, when that is earlier than its start minus the margin, so the next pass reads those
  records again and nothing newer. A record that fails on every pass then costs one re-read, and
  never pins the watermark or forces full time-entry reads. A step that received fewer records
  than Harvest listed keeps its old watermark. Running timers hold nothing: stopping one changes
  its `updated_at`.
- Horae compares Harvest's `Date` response header with its own clock. Above 2 minutes of skew no
  watermark moves and the pass fails with that reason; the status shows the skew.

Rationale: the importer already advances its watermark to its capture start; the mirror keeps that
rule and adds the margin.

Alternatives considered: the greatest `updated_at` seen in a step. It uses Harvest's clock, but a
record committed late with an earlier `updated_at` than one already seen would be skipped forever.

Confirmed on 2026-12-01 by probes on the Harvest test account (fixtures created and deleted; the
fixture project archived for the probe and reactivated):

- P1: `updated_since` is exclusive. A record whose `updated_at` equals the bound is not returned,
  so the 5-minute margin is required, not only a safeguard.
- P2: renaming a task moves only the task.
- P3: changing a task assignment's `hourly_rate` moves the task assignment, the user assignment and
  every unbilled time entry of that task on the project, whose `billable_rate` becomes the new rate.
  Harvest re-rates existing entries, so parity compares each entry's rate, and an entry re-rated
  after an import is in flight until the next one.
- P4: changing a task's default rate moves only the task; projects keep the rate they copied.
- P5: moving a project to another client moves only the project. The entries' `updated_at` does not
  change, but reading an entry returns the new client. Harvest refuses the move when the project
  has invoices ("Client does not match linked invoices"). Parity therefore marks as stale the
  client aggregates (Harvest's and Horae's client) of the entries of a project changed after the
  snapshot.
- P7: changing a user assignment's `hourly_rate` on a project billed by task moved nothing
  observable.
- P8: marking an invoice sent and recording a payment both move the invoice's `updated_at`, and
  `updated_since` lists the invoice after the payment.
- P9: archiving a project moves only the project, not its assignments or entries.

A client rename was not measured reliably.

## R-3. The importer's current shape and what the mirror reuses

- `run_api_import_with_http` takes the import lock (an advisory lock per organization), refreshes the
  token, reads every catalog list in full on every run, streams time entries (with `updated_since` on
  incremental runs) and invoices, and advances the time-entry and invoice watermarks on an
  error-free commit.
- Mapping and resolution live in `importers/harvest/{resolve,apply,parents,invoices}.rs`; project task
  links are derived during resolution (`resolve.rs` inserts `project_tasks`), not read from Harvest's
  task assignments.
- Provenance is `harvest_import_map` (entity type, Harvest id, Horae id, Harvest `updated_at`, Horae
  `updated_at`), which is how an unchanged record is skipped.

Decision: the mirror pass is a new driver over the same resolve and apply code. It differs from an
incremental import in three ways: every catalog step uses `updated_since`; task and user assignments
become steps of their own, with `harvest_entity_type` gaining `task_assignment` and
`user_assignment`; and each step saves its watermark when it finishes instead of once at the end.

A task assignment maps onto `project_tasks` (billable, rate, active). A user assignment is project
membership, which Horae has: `assignments` (project, person, `rate_cents`) decides who may track time
on a project, and `project_member_budgets` needs it. Decided on 2026-12-01 (PR 4): the pass creates
the assignment when Harvest has it active, removes it when Harvest makes it inactive, and copies its
hourly rate into `rate_cents` (null when it uses the default rates); the budget follows. While
mirrored, Horae is read only, so membership only lets people see the projects Harvest already gives
them. Each batch of membership changes is audited (`harvest_mirror.assignments_changed`). Deleted
assignments are the reconciliation's (FR-019, PR 5). `is_project_manager` is a designation, access
beyond the project, so it is never applied: it is counted as unsupported and recorded in
`harvest_mirror_differences` for an administrator, as are a person's email and active flag (spec
015: imported people never bring Harvest privileges). *Update 2026-12-02 (harvest-parity D-022):*
changes to the active flag are applied to people the import or the mirror created (compared with
the last value read, `harvest_import_map.harvest_active`), and the flag stays a recorded
difference only for accounts matched by email. *Update 2026-12-03 (user decision):* project
manager flags now follow Harvest on a project and a person the import or the mirror created,
including the access they imply. The parity audit found 344 manager assignments (278 active, 22
people) with no designation in Horae, so after the cutover those managers could not see or
approve their projects' time. The user chose to give each such person the designation,
managed project read and write and managed time read and approve (`ProjectReadManaged`,
`ProjectWriteManaged`, `TimeReadManaged`, `TimeApproveManaged`): they see and approve their
projects' time, as in Harvest. Nothing else: no profile change, no time write or expense grants.
The flag follows Harvest only when it changes (as D-022 does for the active flag), the
change is applied after the run commits under the access gate, and each designation and grant
change is audited (`harvest.*` in `audit_log`). Only an active person is designated: a flag on an
inactive one waits, and a person who stops being active (in Harvest or in Horae) loses the
designations and grants Harvest gave at the next run, and gets them back once active again.
Reactivation gives back only what Harvest took at deactivation, and nothing once an administrator
has saved the person's permissions: a grant an administrator removed stays removed until Harvest
sets a manager flag again (the change-only rule; user decision 2026-12-04). The same holds for a
designation an administrator removed: deactivation and reactivation do not bring it back. The catalog has no project-only time
grant: `TimeReadManaged` and `TimeApproveManaged` also cover the time of people the person
manages (`person_management_assignments`). Those relationships exist only when an administrator
creates them, and the user accepted the wider reach (2026-12-03); when Harvest's last management
ends and the time grants go, such relationships stay but no longer give access to that time.
When Harvest takes the flag away, the designation it made goes; an administrator's designation
stays. Harvest deletes the assignment when a person is taken off a project, and no later run reads
it, so a run that reads every assignment (every import, and a full mirror pass; never under
`limited_access`, which sees only some) ends each management it did not see, as if the flag had
gone. Membership is left as before (deleted assignments stay the reconciliation's, PR 5). Once the
person manages no project, the grants Harvest added go, but not grants the person had before, nor
any once an administrator has saved the person's permissions. A person whose stored permissions do
not read is reported in the run's errors and left pending for the next run; the run itself
succeeds. Accounts matched by email, and projects made in Horae, keep their own
(019 FR-003); there the flag stays a recorded difference (`importers::harvest::managers`). The last active administrator and the mirror's
authority stay active. A pass whose connection is not a Harvest administrator still runs, and
its report and the status say `limited_access`. The import lock stays, so a pass and a manual
import can never run together.

*Update 2026-12-03:* Harvest answers 403 to `/invoices` whoever asks when the account's invoices
feature is off. An import run, a pass and a parity run read `/v2/company` first; with
`invoice_feature` false they read no invoices, link no entries to Harvest invoices, and say so
(`invoices_off` on the import and pass reports, a `not_applicable` invoices layer in parity). The
pass still stores its invoice mark, since parity's snapshot is the oldest mark. With the feature
on, a 403 stays `invoices_forbidden`.

*Update 2026-12-03 (spec 025 Q15):* the invoice step reads every invoice on every pass, over all
pages, and applies only those changed since its mark (`updated_at` at or after it). The full
listing is what shows which invoices Harvest deleted. An imported draft it no longer lists is
removed and its time reopened (`drafts_removed` on the import and pass reports). Harvest is not
trusted to move the entries' versions when a draft goes. The "not listed" checks (the count, and
freeing a number a deleted invoice held) use the whole listing, not one page. Harvest has no
ids-only listing, so this costs one full read of `/invoices` per pass, a page per 2,000
invoices. With `limited_access` the listing holds only what that user can see, so the pass removes
no draft, frees no number, and sets `drafts_unchecked` on its report.

*Update 2026-12-01:* the import now brings how each project bills
(`importers/harvest/billing.rs`, shared with the mirror). `bill_by` becomes the project's rate mode
(`Project` → `project` with `hourly_rate` as the project rate, `Tasks` → `task`, `People` → `person`,
`none` → `project` at a zero rate), each task assignment sets its project task's billability and
rate, and the project follows its client's currency while none of its time is invoiced. All of
this applies only to projects the import created; a Horae project matched by code or name keeps
its own. Each active user assignment becomes an `assignments` row whose rate is the assignment's
`hourly_rate` when it does not use the default rates. People's own rates stay off their accounts
(019 FR-011; *since 2026-12-03, harvest-parity D-024, an account the import or the mirror created
takes them when Harvest changes them*). On a project billed by person, an assignment that uses the default rates instead
carries the person's `default_hourly_rate`, and a person whose assignment is inactive but who has
time on the project keeps the membership at the assignment's rate (harvest-parity D-021). The
mirror reuses this on every pass, so a changed default rate moves to those assignments. A pass that
read people reads every user assignment once more, because Harvest does not mark an assignment
changed when its person's default rate changes.

*Update 2026-12-02:* on a person-billed project, the 2026-12-01 rule (an inactive assignment removes
the membership) gives way to D-021 for a person with time on the project: the membership stays,
re-rated. A person without time is removed as before, and if the same pass's entries then bring
their time, it is added back. The mirror applies billing only to projects the import or the mirror
created. On a Horae project they matched, Harvest's billing is recorded as a `billing` difference
(project, no person: `harvest_mirror_differences.user_id` became nullable for it) instead of
applied, and its task rates are left alone. With that,
the person's rate on a project has a Horae column (`assignments.rate_cents`), and people-billed
projects price as Harvest prices them, in any currency. A project billed by project no longer
needs its rate copied into its task rates. A rate Horae cannot keep exactly is reported and left
out without failing its record.

Rationale: FR-012 asks for the importer's mapping, and the provenance table already makes upserts
idempotent.

Alternatives considered: running the existing incremental import on a schedule. It reads every
catalog in full and has no assignment step; at 5-minute intervals the full catalog reads would be
the bulk of all requests.

## R-4. Inventory of background work

What Horae runs in the background today, and what the backlog and the roadmap need. It justifies the
crate's mechanisms; this feature implements only the mirror and parity kinds.

| Work | Kind of job | Exists? | Needs |
| --- | --- | --- | --- |
| Forgotten timers | periodic per organization | yes, `scheduler.rs` | schedule, single leader |
| Budget alerts | periodic | yes, `notifications::budgets::sweep` | schedule, single leader |
| Expired OAuth codes and tokens | maintenance | yes, `ops::oauth::delete_expired` | schedule |
| Missing-time and submit-week reminders | per person at a local time | no | person time zone schedules, idempotency per person and week |
| Overdue invoice reminders | per organization daily | no | organization time zone, idempotency per invoice and day |
| Recurring invoices | per schedule | out of scope | time zone schedules, idempotency per occurrence |
| Mirror passes, reconciliation, parity | per organization | this feature | concurrency key, heartbeat, rate limit per service |
| Email delivery | reliable delivery | budget email only | retries per kind, idempotency key |
| Plugin events and webhooks | reliable delivery | yes, the outbox | retries per kind |
| Push notifications (Android app) | reliable delivery | no | retries, idempotency |
| Harvest API and CSV imports | heavy, on demand | yes | progress, cancel, checkpoints |
| Large CSV, XLSX and PDF exports, invoice PDFs | heavy, on demand | synchronous today | progress, cancel, retention of the result |
| Account data export and deletion | heavy, on demand | no | progress, retention |
| Calendar and accounting syncs | external sync | no | concurrency key, rate limit per service |
| Expired sessions, import error files, finished jobs, audit log retention | maintenance | partly (`jobs::cleanup`) | schedule, retention per kind |

Requirements it implies: schedules in an organization's or person's time zone; concurrency keys;
idempotency keys (exist); retry policy per kind; delayed jobs and priorities; a rate limit per
external service; progress, cancel and retention per kind.

## R-5. What to take from `underway` 0.2.0

Read: `migrations/*.sql`, `src/queue.rs`, `src/worker.rs`, `src/scheduler.rs`.

| Idea | How underway does it | Horae's version |
| --- | --- | --- |
| Concurrency key | A partial unique index on `(queue, concurrency_key)` where the state is pending or in progress; the worker takes a transaction-scoped advisory lock on the key (or the task id) for the whole run | The same partial unique index on `(org_id, kind, concurrency_key)` for `queued` and `running`; enqueue inserts with `ON CONFLICT DO NOTHING` and returns the existing job found by a bounded lookup. No advisory lock: the index already admits one queued or running job per key, so a claim cannot start a second one. Underway holds its lock for the run because it runs a task inside one transaction; Horae's handlers commit in batches, so the claim token and the heartbeat fence the run instead |
| Heartbeat | Columns `heartbeat` (interval, default 30 s) and `last_heartbeat_at`; a spawned task writes the heartbeat; dequeue also takes in-progress tasks whose heartbeat is older than the interval | Horae already renews a 300 s lease every 100 s (`jobs/lease.rs`). The change: a `heartbeat_at` column written every 15 s by the existing monitor, a stale limit of 60 s per kind (written at claim from the handler), claims look at the heartbeat, and the fixed lease goes. A long pass is never reclaimed while it beats; a dead one is reclaimed after a minute instead of up to five |
| Retry policy and attempts | A composite type (max attempts, initial interval, max interval, coefficient) per task, and a `task_attempt` table | A `RetryPolicy` per kind in code (not per row), a `horae_job_attempts` table, and the existing `max_attempts` column kept for the import kinds' configured value (`HORAE_JOB_MAX_ATTEMPTS`) |
| Delay and priority | `delay` interval and `priority` integer columns | `available_at` exists; enqueue gains `run_at`. A `priority` smallint, claimed in descending order |
| Scheduler | One schedule per queue (cron expression and IANA zone, via `jiff` and `jiff-cron`); singleton by a session advisory lock keyed on the queue name; sleeps until the next firing | Many schedules in a table, each enqueuing a kind; cadences limited to every N seconds, daily at a time, weekly on a day at a time; zones from `chrono-tz` (already a dependency), resolved from UTC, the organization or a person; singleton by `pg_try_advisory_lock` on a dedicated connection; each firing enqueued with the idempotency key `schedule:<id>:<due time>` |
| LISTEN/NOTIFY | A trigger notifies `task_change` on pending rows; workers listen and also poll | Optional (T029). The 2-second poll is fine for the mirror's cadence |
| Dead-letter queue | A second queue per queue | Not taken. Failed jobs stay listed and retryable (`horae jobs retry`) |
| Multi-step jobs | Steps chained through queue rows | Not taken. The mirror resumes from watermarks |
| Task timeout | Per task, default 15 minutes | Not taken as a hard limit: a full pass can take longer. Cancellation already exists |

Decision: write these in `horae-jobs` (Rust 2024, sqlx macros), no dependency on underway, jiff or a
cron parser.

Rationale: the maintainer ruled out an external queue (Clarifications). A cron parser would serve
three cadences; `chrono-tz` already resolves zones for `timezone.rs`.

## R-6. Crate boundary

Decision: `crates/jobs` (`horae-jobs`) depends on sqlx, tokio, serde, serde_json, uuid, chrono,
chrono-tz, anyhow, thiserror and tracing. It owns the generic columns of `horae_jobs`,
`horae_job_attempts`, `horae_job_schedules` and `horae_outbox`, the worker loop, claim, heartbeat,
cancel, retry, status, list and the scheduler loop. It exposes:

- `Registry` with `register(handler)`, and `Handler` (kind, retry policy, stale limit, `run(ctx, payload)`), see [contracts/jobs-crate.md](contracts/jobs-crate.md);
- `JobContext` with the lease operations that exist today (`load_checkpoint`, `save_checkpoint`,
  `run`, cancellation) and the pool;
- `enqueue_in(tx, Enqueue { org_id, kind, payload, idempotency_key, concurrency_key, run_at, priority, max_attempts })`.

What stays in `horae-server`: `JobPayload` for the import kinds and its handlers, account generations
(`check_account_generation`), uploads, report chunks, `error_kind`, retry availability and the import
start functions. The columns the server owns stay in `horae_jobs`; the crate leaves them alone, and
the handler's error carries an optional `error_kind` string that the crate writes as given (the
check constraint still validates it).

Migrations stay in `crates/server/migrations` (AGENTS.md: one migrator), so `horae-jobs`'s tests use
`#[sqlx::test(migrator = …)]` with the server's migrations through a small `test-support` path, as
`horae-server` does.

Rationale: the import kinds are where all the special cases live (account switch, previews, uploads);
keeping them in the server is what makes the crate small.

Build time: measured as the types/server/api split measured it, warm, after touching one file.
Commands: `cargo build -p horae --features server` after touching `crates/server/src/jobs.rs` (then
`crates/jobs/src/lib.rs`), and `cargo test -p horae-server --no-run` after the same touch. Record
before and after in PR 1 (FR-004).

## R-7. Read-only enforcement

Decision: the shared operations check a single predicate, `mirror::guard(tx, org_id, entity, id)`,
that refuses when the mirror is on and the record has Harvest provenance, or when a new record of a
mirrored kind is being created. It returns `OpError::Conflict` with a stable code
(`harvest_mirror_read_only`) that the server functions, `/api/v1` (problem type) and `/harvest/v2`
(422 with Harvest's error shape) map like other conflicts. The mirror's driver and write-through call
the importer's writers and their own operations, which do not call the guard.

Rationale: Principle IV puts every rule in the operations; one guard used by each mutating operation
of the six mirrored kinds keeps the surfaces honest.

The list of operations to guard is the mutating functions under `ops/{clients,projects,people,time, invoices}` that create or change Harvest-owned fields. Permissions, profiles, tokens and settings are
not guarded.

## R-8. Parity design

- Layer 1 lists every entity from Harvest in full (time entries in yearly `from`/`to` windows, 2000
  per page). For 100,000 entries that is about 50 requests plus the catalogs, well inside the general
  limit.
- Layer 2 needs 4 time reports and 1 uninvoiced report per month: 5 requests per month. The nightly
  window (current month and the 3 before) is 20 requests. Rotating older months at 12 per night (60
  requests) keeps one night under 100 and covers 3 years within a month (FR-035).
- Layer 3 reads invoices from the same lists as layer 1.
- Horae's side of layer 2 uses `ops::reports::time` and the uninvoiced view under the mirror
  administrator's actor, so the comparison runs the same code users see.
- Each finding has a fingerprint (hash of layer, entity, ids or aggregate key and class; the
  differing fields and their values change between runs without making it a new finding). A
  finding is unexplained when its fingerprint was also in the latest earlier completed run that
  compared its month or week, or the previous run for everything compared every night, passing
  over nights where it was in flight or stale (FR-032).
- Equal pairs are only counted; storing them would write a row per record per night.
- Fixed-fee projects: Harvest's report adds fixed-fee amounts only with `include_fixed_fee=true`.
  The checker requests `include_fixed_fee=false`. Confirmed by the shipyard audit (2026-12): the
  time reports then count fixed-fee time's hours with no amount, and the uninvoiced report leaves
  that time out entirely. The importer carries the fee, Horae prices a fixed-fee project's time at
  nothing, and both sides agree with no rule of their own; a project Horae still prices hourly
  differs on its `fixed_fee` and `fee` fields, and its hourly share of the totals is compared
  apart (`not_imported`). The fee left to invoice is compared on
  its own, from one more uninvoiced report read with `include_fixed_fee=true` (harvest-parity
  D-025).

Rounding rule (FR-031), for an invoice with `n` time lines in a currency with minor unit `u`: the
divergence is known when `|horae_total - harvest_total| <= n * u / 2` and `horae_total` equals the sum
of Horae's rounded lines. For a report aggregate over `n` entries, the same bound with entries. The
comparison is in integer minor units (Constitution I): `2 * |difference| <= n` in units.

## R-9. Alerts

Decision: an unexplained run sets `alert_run_id` on the mirror row. The app's navigation shows a dot
on the Harvest section to administrators while it is set, the status page a banner, and when
`MailConfig` is present one email per alerted run goes to the organization's administrators through
the existing mail transport. A clean run clears it.

Alternatives considered: a plugin event. Possible later through the outbox; no consumer needs it now.

## R-10. Write-through

- Harvest accepts `user_id` on `POST /v2/time_entries` for administrators and managers, and has
  `PATCH`, `DELETE`, `PATCH …/restart` and `PATCH …/stop`.
- The time operations, for an enrolled person, call Harvest inside the operation before their own
  SQL, then write with the returned id and `updated_at` into provenance, so the next pass skips it.
- If Horae's commit fails after Harvest accepted, the next pass brings the record in (Harvest wins).
  If Harvest times out without an answer, Horae refuses; the pass then shows whether Harvest applied
  it.
- The operation runs the HTTP call off the async runtime (`spawn_blocking`, as the importer does) with
  a 10-second timeout.

## R-11. Exit criterion (OQ-3)

Decided on 2026-11-26: four consecutive weeks with zero unexplained differences, one complete month close in that
period with reports and invoices reconciled, and zero unexplained mirror errors. "Unexplained mirror
error" means a pass error not caused by Harvest's availability (5xx, timeouts) or by a record Harvest
itself holds invalid. The status page counts days since the last unexplained difference and since the
last unexplained error, so the criterion can be read off it.

## R-12. Shadow operations

Decided on 2026-12-01 ("option 1"): while the mirror is on, a pass replays each time entry it is
about to create or update through Horae's own time operation, as the entry's person, and rolls the
replay back before applying Harvest's version. Parity's records and totals layers compare stored
data; neither runs Horae's validation or permission rules, which are what people use after the
cutover.

Decisions:

- The replay calls `ops::time::apply` with the Timesheet's `Create` (no provenance yet) or `Update`
  (the entry's provenance), with the project, task, date, minutes (the importer's half-up
  conversion of `hours`), notes and billable Harvest stored. The start time is the Horae entry's own:
  Harvest's API does not give one the importer keeps. The caller is `Caller::session(org, person)`,
  so the replay is refused exactly as that person's own Timesheet would be.
- The replay transaction comes from `ops::begin_replay`, which returns a `ReplayTx` with no commit:
  dropping or finishing it rolls back. It sets the transaction-local setting `horae.replay` to the
  transaction's id (`txid_current()`), and `ops::replaying(tx)` is true only when the two match. PR
  6's read-only guard skips its refusal on the same comparison, so a value that outlives the
  transaction never lets a later one through, and a transaction that has it can never commit.
- People the import created are inactive in Horae until someone activates them (spec 015), and
  `ops::time` refuses time for an inactive person whoever asks. Replaying as stored would refuse
  nearly every change during validation, when almost nobody is activated. Decided with the
  maintainer (2026-12-01): inside a replay, and only there, a person the import created who has
  never been activated (`users.activated_at` null) and whom Harvest has active is treated as
  active, with the
  permissions their stored profile gives them. The replay predicts how Horae's rules will treat
  them after the cutover, when they will be active; being active is an account state, not one of
  the rules observed. `ops::begin_replay(pool, caller, ReplayAccount::TreatNeverActivatedAsActive)`
  sets `active = true` on that person inside the replay's own transaction before loading the
  actor, so `Actor::load` and `ops::time` run unchanged and the rollback undoes it; a session or a
  pooled connection never sees it. Someone deactivated in Horae (`activated_at` set), created
  inactive in Horae and matched by the import, or inactive in Harvest (the mirror records Harvest's
  active flag in `harvest_mirror_differences` only where it differs from Horae's, so a
  never-activated person is active in Harvest exactly when that difference says `true`) is skipped
  with the reason. Each replay records `treated_as_active`, the pattern includes it, and so findings
  of treated people group apart and say so.
- Who the import created: it inserts the person (`resolve.rs`, inactive) and their
  `harvest_import_map` row in one transaction, so both carry the same `now()`; a person it matched
  by email was created earlier. `begin_replay` and the replay's account check both require
  `map.created_at = users.created_at`, so an error in that test lands on the safe side (skipped).
  Migration 0022 backfills `activated_at` from every trace of having been active (an OIDC binding,
  an API token, an OAuth grant, an audit entry or an approval of theirs) and for everyone the import
  did not create (reviewed 2026-12-02).
- Lock order: the replay takes the organization `FOR SHARE` before it activates the person, as
  `Actor::load` and every access change lock (organization, then person). Activating first
  deadlocked with an administrator changing the same person, and Postgres aborted the
  administrator's request (reviewed 2026-12-02).
- Transient failures (`OpError::Internal`, from a lost connection or a statement timeout, and the
  lost-race conflict from 40001 or 40P01) say nothing about Horae's rules. The replay retries once;
  a second failure is counted as `errored` in the pass report and stored nowhere, so it raises no
  finding. A storage error of the replay itself (its reads or its row) is counted the same way and
  never fails the pass, which goes on to apply Harvest's data.
- No side effects. The time operations return their plugin events in `Done` and never write the
  audit log or the outbox; budget notifications are the adapter's work after a commit. A replay
  never commits, so its events are dropped with it, and its rows go with the rollback. The tests
  count every table a write could touch before and after.
- Running the replay before the page's import transaction, on a connection of its own, keeps the
  two from waiting on each other's locks: the import transaction for the page begins only after the
  replay has rolled back.
- Cost: only entries the pass is about to apply, at most 500 replays that run the operation per
  pass. One replay is one transaction of about twenty statements; the rest are counted as not
  replayed. Skips cost a read or two and no transaction, so they do not count: after Harvest touches
  many entries without changing what the operation edits (a re-approval, an invoicing run), the
  real changes later in the pass are still replayed.
- An entry whose editable fields (project, task, date, minutes, notes, billable) equal Horae's
  current entry is skipped: Harvest changed only what the operation does not edit (approval,
  invoice, rate), or the margin re-read an unchanged record.
- Rates are not compared. The time operation never chooses a rate: Horae resolves it from the
  catalog when it reports, and the records layer already compares every entry's rate with
  Harvest's (contracts/parity.md). Comparing it here would report the same difference twice.

Known classes, read from `ops::time::write` and its helpers:

| Refusal or difference | Where | Class |
| --- | --- | --- |
| `Forbidden` as the owner (no `TimeWriteOwn`, or permission state `Actor::load` refuses) | `authorize`, `eligible`, `Actor::load` | unexplained: `MEMBER_FLOOR` puts `TimeWriteOwn` in every valid profile, so this means broken permission state, which would stop the person tracking any time after the cutover. What a manager may do and the owner may not comes back as the "cannot currently track" conflict below. (A first draft explained it as `owner_refused`; dropped after review, 2026-12-02.) |
| `Unauthenticated` (the account is not active, which after the account rule above means it was deactivated or removed during the pass) | `ops::begin_replay` | skipped, "person not active at replay" |
| "Approval or billing coverage requires the approval editing integration" (an approval covers the day, or the entry is submitted, approved or invoiced) | `write` | known `approval_lock`: a Horae boundary Harvest does not have; Harvest lets approvers edit submitted time and unlocks approved or invoiced entries when the approval or the invoice goes |
| "The selected person cannot currently track this project/task" (archived project, client or task, inactive task on the project, no assignment, restricted task) | `eligible` | unexplained: Harvest also refuses time on archived projects and for people not assigned, so a refusal here points at the mirror's mapping or at an ordering inside the pass, which needs looking at |
| Daily limit ("Daily hours cannot exceed 240") | `ensure_daily_limit`, `normalize_start` | unexplained: the same rule as Harvest's |
| Minutes stored differently (clamped at midnight) | `normalize_start` | unexplained: needs a start time Harvest does not give, so it should not occur |
| `billable` stored false where Harvest stored true | `write` (the pair's billability) | unexplained: Harvest derives billable from the same task assignment the mirror copies |
| Any other refusal or difference | | unexplained |

Rules Harvest has and Horae does not cannot be observed this way: the mirror only sees changes
Harvest accepted.

Confirmation: an operations finding counts as unexplained the first time it appears (decided with
the maintainer, 2026-12-01). The two-run rule (FR-032) filters data caught in flux by a snapshot
comparison; a replay is one deterministic observation of a change Harvest accepted, and it cannot
be repeated once Harvest's version is applied. Findings are grouped per pattern so a recurring
refusal reads as one finding with a count.

## R-13. The upstream seam

Proposed 2026-12-03, for review. It changes how R-7 and R-10 are built, not what they do.

Problem: R-7 puts `harvest_mirror::guard` inside every mutating operation, so `ops/time`,
`ops/projects`, `ops/invoices` and the rest import the Harvest mirror. R-10 as written would add
Harvest HTTP calls inside the time operations. Both tie the core to one temporary integration, and
both have to be undone after cutover.

Decision: the operations depend on a neutral trait, `ops::upstream::Upstream` (contracts/upstream.md),
with two methods: `gate` (may this actor change this record here?) and `submit` (send this change to
the owning system and bring the result back). Harvest's mirror implements it in the importer module;
the server registers it at startup. With nothing registered, every gate is `Allow`.

Consequences:

- `ops/*` stops importing `harvest_mirror`. The guard's logic (mirror state, provenance, the replay
  context) moves unchanged into Harvest's `gate`.
- Write-through no longer calls Harvest inside an operation's transaction (R-10's first bullet). The
  adapter validates in a rolled-back `ReplayTx` (R-12's mechanism), calls `submit` with no
  transaction open, and `submit` applies Harvest's record through the mirror's single-record path.
  Horae never writes the entry itself, so provenance, parity and the next pass agree without extra
  rules. If Harvest accepted and the apply then failed, the next pass brings the record in, as R-10
  already says.
- Cutover unregisters the implementation and changes no operation.
- A fake `Upstream` tests the operations without Harvest.
- The trait is also the hook a plugin would need to veto a change or write it elsewhere first.
  Exposing it to WASM plugins is out of scope here.

Alternatives considered:

- Write-through as a WASM plugin. Plugins run after commit and cannot veto, have only POST, and have
  no access to the Harvest connection or the shared limiter. Opening those up for a phase that ends
  at cutover costs more than the seam.
- Keep R-7's direct guard and add write-through next to it. That is the coupling this note removes.

## R-14. Corrections: entries with negative hours

Harvest locks an entry once it is approved or billed, so people take hours off it with a later entry
of negative hours. A probe of the test account on 2026-12-07 showed that Harvest's `POST /v2/time_entries` accepts negative hours whenever the person's total for that project, task and day
stays at zero or above (otherwise 422, a negative total on the day's timesheet), whatever the notes;
an update is not held to that. The import refused them (row error
`negative_hours`, parity known rule of the same name), so Horae kept the original's full hours. On
2026-12-03 the user decided they are corrections to net in (parity register D-026).

Decision: the import, the durable job and the mirror pass net a correction into the Horae entry of its
original and map the correction's Harvest id to that same entry, with its own minutes in
`harvest_import_map.correction_minutes` (`0031_harvest_corrections.sql`; NULL on every other row).
Horae still stores no negative time.

- The original is the one entry the import brought from Harvest (provenance, not a correction) with
  the same person, project, task, date and billable flag that Harvest bills like the correction (next
  bullet). The notes need not match (2026-12-07, from the probe above): among several such entries,
  the one with identical notes is the original; with none or more than one of those, it is
  ambiguous. None, ambiguous, or a net below zero: nothing changes and the row is a
  `negative_hours` error that says which. The choice depends only on the entries, not on the order
  they arrive in, so each netted correction keeps its notes and its own person, project, task and
  date (`correction_notes`, `correction_user_id`, …, `0032_harvest_correction_terms.sql`) to be
  weighed again against a later original.
- Billing must agree (user decision, 2026-12-04, after review): a correction nets only when Harvest
  bills it and its original the same way, both unbilled or both billed, and a billable one only at
  the same rate. An unbilled correction of billed time is a credit Harvest will still invoice;
  netting it would lose it. Otherwise nothing changes and the row is a `negative_hours` error naming
  why. Each imported time entry's provenance keeps Harvest's billable flag, billing state and rate
  (`harvest_billable`, `harvest_invoiced`, `harvest_rate_cents`) to compare them.
- When Harvest later bills an original unlike a correction netted into it (or changes its rate or
  billable flag), the original's new net leaves that correction out and its mapping is removed. When
  Harvest moves an original to another person, project, task or day, its corrections stay where
  they were entered: its new net leaves them out, and each is matched again among the entries of
  its own person, project, task and day, netting into the one it picks there or unmapped when there
  is none or more than one. When an original with the same person, project, task, date and billable
  flag arrives or changes, every correction netted into one of them is chosen for again: it moves to
  the entry with its notes, or, now ambiguous, is taken back out and unmapped. When the run lists
  every entry, the result is the one it would be had they all come at once. A correction left out
  this way is on the run's report only when Harvest lists it after the change (an import lists
  every entry, but one listed on an earlier page was already read); otherwise, and on the mirror,
  which reads only what changed, parity shows it as `negative_hours` until it is listed again.
- The entry takes the net only while the import could write it anyway: open, or billed by the import
  alone (no invoice, or an imported one) and unedited in Horae, outside an approval. Otherwise the row
  is a `changed_in_horae` error. A billed entry keeps its invoice and state; its frozen rounding is
  refrozen from the net. Imported invoices keep Harvest's lines and totals.
- Either entry changing recomputes the net. An original Harvest changed takes its new hours plus the
  mapped corrections. A changed correction is taken back out of its entry and matched again; one that
  no longer matches stays out, reported.
- Order: a run applies a page's corrections after its other rows, and one with no original yet waits
  in the run cache (the durable checkpoint keeps it) for later pages; the run reports what is left.
  The mirror reports it within its page, and the record's floor reads it again on the next pass.
- A correction drives no billing: its original's row does. The two may be on different Harvest
  invoices; Horae's entry follows the original's.
- Parity pairs a correction with its original's entry and compares that entry's minutes with the sum
  of both entries' whole minutes; in totals the correction counts like any other entry. The
  `negative_hours` known rule stays for corrections with no Horae entry.
- CSV rows carry no Harvest id, so their negative hours are still refused.

Deletions: the import never removes anything, so deleting either entry in Harvest waits for the
reconciliation (FR-019, T045). It must pass each deleted time entry id to
`importers::harvest::apply::forget` first: a deleted correction's minutes go back on its original's
entry (unless Horae changed the entry since), and a deleted original's corrections are unmapped and
returned for the report.
