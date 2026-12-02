# Contract: parity runs, classes, rules, CSV and alerts

Tables are in [data-model.md](../data-model.md#parity-owned-by-horae-server).

## When a run can start, and what it compares against

Parity does not need the mirror. A run can start once the organization has a Harvest connection
and a committed full API import has succeeded. With the mirror off, Horae's data is the last
committed import's snapshot: `snapshot_at` is the start of that import's last attempt, and the run
stores it so a reader sees how old the data is. With the mirror on (PR 4), the pass watermarks
play the same part. Only the mirror's own status fields depend on PR 4 and PR 6.

The run takes the import session lock while it reads, so no import or pass writes Harvest data
meanwhile. It reads Horae under the authority of the administrator who started it, or who turned
the nightly schedule on, and refuses when that person is no longer an active administrator.

## What is compared

| Layer | Entity | Harvest source | Horae source | Fields |
| --- | --- | --- | --- | --- |
| records | person | `/v2/users` | `users` with provenance | name, email (case-insensitive), active; not imported yet: timezone, default rate, cost rate |
| records | client | `/v2/clients` | `clients` | name, currency, active, address |
| records | project | `/v2/projects` | `projects`, `project_settings` | client, name, code, active; not imported yet: billable, fixed fee, fee, budget kind, budget hours |
| records | task | `/v2/tasks` | `tasks` | name, billable by default, default rate (template), active |
| records | task_assignment | `/v2/task_assignments` | `project_tasks` | billable, active, the rate Harvest bills the task at (see below); an assignment with no time entry is not imported yet |
| records | user_assignment | `/v2/user_assignments` | `project_management_assignments`, `project_member_budgets` | not imported yet: project manager, budget |
| records | time_entry | `/v2/time_entries` | `time_entries` | date, person, project, task, minutes, billable, rate, notes, invoiced, invoice; approval (not imported yet) only when the account uses approvals |
| totals | report_client, report_project, report_task, report_person | `/v2/reports/time/{clients,projects,tasks,team}` per month, `include_fixed_fee=false` | `ops::reports::time` grouped the same way | hours, billable hours, billable amount per currency |
| totals | person_week | `/v2/reports/time/team` per week, the current week and the four before | `ops::reports::time` by person for the week | hours, billable hours; the week's approval when the account uses approvals |
| totals | uninvoiced | `/v2/reports/uninvoiced` in 365-day windows from the first entry to today, `include_fixed_fee=false` | the uninvoiced view behind Invoices (`ops::invoices::uninvoiced::list`) | uninvoiced minutes per client, uninvoiced amount per client and currency |
| totals | billing_mode | `/v2/projects` with `bill_by = People` | none | once per run per project: its billable amounts over the compared months |
| totals | rounding_setting | `rounded_hours` against `hours` on the entries | `organizations.round_minutes`, `round_dir` | the rule, when the two differ |
| invoices | invoice | `/v2/invoices`, only when the account's `invoice_feature` is on | `invoices` with `source = 'harvest'` | number, client, state, issue and due dates, subtotal, discount, taxes, total, due amount, line count, linked entries |

Values are normalized with the importer's conversions before comparing: decimal hours to minutes
(half up, as Constitution I's wire rule), decimal amounts to minor units, names trimmed, ids mapped
through provenance. References (person, project, client, task, invoice) are compared as Harvest
ids: Horae's side is the Harvest id its record was imported from, or `horae:<uuid>` for a record
without provenance.

An entry's minutes match its hours when they are within half a minute of them, which is the
importer's half-up conversion; anything more is a difference.

The task rate is the rate Harvest bills a task on a project at, by the project's `bill_by`:
`Project` is the project's `hourly_rate`, `Tasks` the task assignment's, `none` no rate. Horae's
side is what `resolve_project_rate` gives for the link without a per-person rate. An entry's rate
is its `billable_rate` against the rate Horae's reports resolve for it, compared for billable
entries. Harvest re-rates an unbilled entry when its task assignment's rate changes and moves the
entry's `updated_at` (research R-2), so such an entry is in flight until the next import.

Report hours are decimals that may not be whole minutes, so they are compared at Harvest's
precision: Horae's minute total is written as decimal hours with as many decimals as Harvest's
value has, half up, with integer arithmetic, and the two texts are compared.

### Expenses

Horae has no expenses yet. The time reports never include them. The uninvoiced report's
`uninvoiced_amount` includes `uninvoiced_expenses`, so the run subtracts the expense amount from
each row and records the amount it left out per window and currency (`expenses_excluded`).

### Time rounding

Harvest's API does not expose the account's time rounding, but every entry has `hours` and
`rounded_hours`. The run infers the rule: the largest of 60, 30, 15, 10, 6 and 5 minutes that
divides every rounded value, and the direction (up, down, nearest) that reproduces every entry.
It records `off`, `ambiguous` (rounding changes no entry and every entry is already a multiple of
5 minutes), `unknown` (no entry, or no single rule fits) or the rule, beside Horae's own setting.

When Harvest's rule is known and differs from Horae's, the run adds one `rounding_setting`
finding and computes Horae's totals under Harvest's rule inside a transaction that it rolls back,
so a configuration difference is one finding, not one per aggregate.

### Projects billed by person

Horae cannot represent per-person rates yet. Each project with `bill_by = People` is one known
`billing_mode` finding per run (`unsupported`) with its billable amounts, and an aggregate that
includes its entries and differs only in its amount is known (`unsupported`) too. Its entries'
rates are not compared.

## Classes and rules

- `equal`: counted only.
- `missing_in_horae`: Harvest has it, Horae does not.
- `extra_in_horae`: Horae has it (with provenance, or of a compared kind), Harvest does not. With
  the mirror off this includes records deleted in Harvest after the import: the import never
  removes anything.
- `different`: both have it; `fields` lists every differing field.
- `refused` (operations layer only): Horae's operation refused a change Harvest accepted.
- `known` with a rule:
  - `rounding`: an amount differs by at most half a minor unit per line or entry, and Horae's value
    is the sum of its rounded lines (FR-031); report hours differ by at most half a minute per
    entry plus half of the report's last decimal: `2 × |hours × 60 − minutes × 10^d| ≤ entries × 10^d + 60`, in integers, for Harvest's `d` decimals. The aggregate key keeps the entry counts
    and `decimals` so the bound can be checked;
  - `unsupported`: the difference comes from something Horae does not model (projects billed by
    person, Harvest's draft invoices, which the importer leaves out by design);
  - `not_imported`: a field the importer does not carry yet. Each such field is its own finding, and
    the run's `not_imported` summary lists each field with the records it affects and whether it
    can change an amount. Amounts it changes still show in the totals layer, where this rule never
    applies;
  - `deletion_pending`: missing in Harvest, and the last reconciliation ran before the record's
    disappearance could have been seen. Only with the mirror's reconciliation (PR 5);
  - `in_flight`: Harvest changed or created the record after the snapshot (the import's capture
    start with the mirror off, the watermark with it on), or the entry is a running timer;
  - `stale`: an aggregate whose period contains a day touched by a record in flight, by a record
    deleted after the snapshot, or by a project, client, task or person changed after it (moving
    a project to another client moves only the project);
  - `approval_lock` (operations layer only): see Operations layer.

Rules are applied in that order; the first that matches wins. A finding is `confirmed` when its
fingerprint was in the previous completed run, or, in the operations layer, from its first run.
Unexplained = confirmed and not `known`; pending = first seen and not `known`.

## Operations layer (PR 11)

The fourth layer holds the mirror's replays of time entries through Horae's own operations
(research R-12). It is empty while the mirror is off.

Each pass replays every time entry it is about to create or update (at most 500 replays that run
the operation per pass; skips do not count) through
`ops::time::apply` as the entry's person, in a `ReplayTx` that always rolls back, and stores one
`harvest_operation_replays` row per replay. A parity run claims every row no run has taken yet, in
the same transaction that stores its findings, so a failed run leaves them for the next one.

Outcomes, by replay:

| Outcome | When | Counted as |
| --- | --- | --- |
| `equal` | Accepted, and the saved entry has Harvest's project, task, date, minutes, billable and notes | `equal` |
| `different` | Accepted, and one of those fields differs; `fields` names each with both values | `different` |
| `refused` | The operation returned an `OpError` other than a transient one; `code` is its kind and message | `refused` |
| `skipped` | No Horae person for the entry, the person is inactive in Horae (deactivated, or created inactive there) or in Harvest, the account stopped being active before the replay (`Unauthenticated`), or only fields the operation does not edit changed | `skipped` |

A transient failure (`Internal`, from a lost connection or a timeout, or the lost-race conflict
from a serialization failure or deadlock) is retried once. If it fails again, the pass counts it as
`errored` and stores no row, so it never becomes a finding.

A person the import created and nobody has activated yet replays as active, with their stored
profile, inside the replay only (FR-049). The replay records `treated_as_active`, and the pattern
includes it, so those findings group apart and their key says so.

Minutes are Harvest's `hours` converted as the importer converts them, compared with what the
operation stored after its own normalization (the clamp at midnight). Notes are compared trimmed.
Rates are not compared: the operation never sets one (research R-12).

Known classes (`known`, with the rule), decided by reading `ops::time`:

- `approval_lock`: the conflict "Approval or billing coverage requires the approval editing
  integration". Horae refuses any edit while an approval covers the day or the entry is submitted,
  approved or invoiced; Harvest lets approvers edit submitted time, and unlocks an entry when its
  approval or invoice goes.

Deliberately unexplained: "cannot currently track this project/task" (archived project, client or
task, an inactive task on the project, no assignment, a restricted task), the daily limit, a
`billable` stored differently, minutes clamped at midnight, and anything else. Harvest has the same
rules for the first two, and the mirror copies what decides the third, so each points at something
to look at. A `Forbidden` as the owner stays unexplained too: every valid profile grants writing
one's own time (`MEMBER_FLOOR`), so it means broken permission state, which would stop the person
tracking any time after the cutover. What a manager may do and the owner may not comes back as
the "cannot currently track" conflict.

Findings: one per pattern per run. The pattern is the SHA-256 of action, outcome, rule, code,
`treated_as_active` and the names of the differing fields, and it is the finding's fingerprint. The
finding carries no ids; `aggregate_key` holds `action`, `outcome`, `code`, `treated_as_active`,
`fields` (names), `replays` (how many in this
run), `first_seen` and `last_seen` (the earliest replay with this pattern still kept, and the latest
in this run) and `sample` (up to five replays with their ids and fields); `fields` is the first
sample's. `first_seen_run_id` is the earliest kept run with the pattern.

Confirmation differs from the other layers: an `operations` finding that is not `known` is
`confirmed`, and counts as unexplained, in the first run that has it. FR-032's two-run rule filters
data a snapshot caught in flux; a replay is one deterministic observation of Horae's rules against a
change Harvest accepted, and it cannot be observed again once Harvest's version is applied
(decided with the maintainer, 2026-12-01).

The layer's counts are per replay (`equal`, `different`, `refused`, `skipped`, and `known` by
rule); the run's `unexplained` and `pending` count findings, so a pattern counts once.

In the CSV, an `operations` finding becomes one row per replay of its pattern in the run (one per
differing field), with that replay's `harvest_id` and `horae_id`, the pattern's `aggregate_key`
without its sample, and the finding's class, rule and confirmation. Each skipped replay is one more
row with class `skipped`, no rule, `confirmed` false, no field columns and `aggregate_key`
`{"action", "outcome": "skipped", "code": reason}`. Equal replays are counted only.

The panel shows the skipped count as a line under the run's table ("N changes were skipped instead
of replayed"), not as a column, so the table keeps its width on phones.

## Months compared

A nightly run compares the current month, the three before it, and the twelve older months
compared longest ago, oldest first, so a three-year history is covered in three nights. `--all-months`
compares every month since the first entry. Report requests per run: four per month, one per week,
one per 365-day uninvoiced window (about 75 for a three-year history). The job keeps to 90 report
requests in any 15 minutes and waits when a run would pass that (research R-1).

## `ParityRunSummary`

```text
id, job_id, started_at, finished_at, status: running | succeeded | partial | failed
snapshot_at, months: [date], weeks: [date]
harvest_rounding, horae_rounding
counts: { records|totals|invoices|operations: { equal, missing_in_horae, extra_in_horae, different, refused, skipped, known: { rule: n } } }
not_imported: [{ entity, field, records, changes_amount }]
expenses_excluded: [{ from, to, currency, cents }]
pending, unexplained, error
```

The parity job stores the summary as its report, so `horae jobs report` prints it.

## Operations and server functions

`crates/server/src/ops/harvest_parity.rs`, administrators only, each wrapped by a server function
beside the import ones:

| Operation | Server function | Path | Effect |
| --- | --- | --- | --- |
| `overview` | `harvest_parity_overview` | `/api/import/harvest/parity/overview` | schedule, the last ten runs, days since an unexplained difference, whether a run can start |
| `runs` | `list_harvest_parity_runs` | `/api/import/harvest/parity/runs` | a page of runs, newest first |
| `run` | `run_harvest_parity` | `/api/import/harvest/parity/run` | queues a `harvest_parity_check` job (one attempt, concurrency key `harvest:<org>:parity`); refused with 409 until a run can start |
| `set_schedule` | `set_harvest_parity_schedule` | `/api/import/harvest/parity/schedule` | the nightly schedule on at a local time in the organization's zone, on the caller's authority, or off; off by default |
| `findings` | (CSV route) | | a run's findings, by run id or job id |

## CSV download

`GET /api/import/harvest/parity/{id}/findings.csv`, session-authenticated, administrators only,
in `horae-api` beside the import error download. `id` is the run's id or its job's. Columns:

```text
layer,entity,harvest_id,horae_id,aggregate_key,class,rule,confirmed,field,harvest_value,horae_value,first_seen_run_id
```

One row per differing field (a finding with three fields is three rows; a finding without fields is
one row with empty field columns). UTF-8, RFC 4180 quoting, values as exact text. The response is
built in memory (a run holds tens of thousands of rows at most); no size limit beyond the 90-day
retention.

## Retention

Findings are deleted 90 days after their run, runs after a year, by the parity kind's cleanup.

## Alerts (PR 8)

- A completed run with `unexplained > 0` sets `harvest_mirrors.alert_run_id`. A later completed run
  with `unexplained = 0` clears it.
- While set: a banner on the status page, and a dot on the Harvest navigation entry for
  administrators.
- When `MailConfig` is present: one email per run that sets or keeps the alert with a different
  unexplained count, to every active administrator, with the counts and a link to the status page.
  No email when mail is not configured.
