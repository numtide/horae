# Contract: parity runs, classes, rules, CSV and alerts

Tables are in [data-model.md](../data-model.md#parity-owned-by-horae-server).

## When a run can start, and what it compares against

Parity does not need the mirror. A run can start once the organization has a Harvest connection
and a committed full API import has succeeded. With the mirror off, Horae's data is the last
committed import's snapshot: `snapshot_at` is the start of that import's last attempt, and the run
stores it so a reader sees how old the data is. With the mirror on or paused (PR 4), imports are
refused, so the pass watermarks play the same part: once a pass has succeeded, `snapshot_at` is
the oldest stored watermark of the entities parity compares (people, clients, projects, tasks,
both assignments, invoices, time entries), read again under the import lock when Horae is read,
since a pass may have moved it while Harvest was read. It is never earlier than the import's
start: a mirror turned off, imported over and turned on again keeps its old marks until its next
pass. Parity itself is never refused while
mirrored: the nightly check is how the shadow mode is watched. Only the mirror's own status fields depend on PR 4 and PR 6.

The run takes the import session lock while it reads Horae, so no import or pass writes Harvest
data meanwhile (see Months compared for when it holds it). It reads Horae under the authority of the administrator who started it, or who turned
the nightly schedule on, and refuses when that person is no longer an active administrator.

## What is compared

| Layer | Entity | Harvest source | Horae source | Fields |
| --- | --- | --- | --- | --- |
| records | person | `/v2/users` | `users` with provenance | name, email (case-insensitive; a different one is known as `sign_in_email`), active; on a person the import created, also timezone (Harvest's Rails zone name as the IANA zone the importer stores), default rate and cost rate (D-024); an account it matched keeps its own, so there those three are listed as not imported |
| records | client | `/v2/clients` | `clients` | name, currency, active, address |
| records | project | `/v2/projects` | `projects`, `project_settings` | client, name, code, active, start and end dates, currency (the one Horae prices the time in), billable (against the `non_billable` type), fixed fee (a billable project with `is_fixed_fee`, against the `fixed_fee` type) and fee (Horae's only on a `fixed_fee` project), rate mode and (in project mode) rate as the importer maps `bill_by` and `hourly_rate` (`billing::ProjectBilling`); not imported yet: budget kind, budget hours, budget amount (`cost_budget`), monthly budget (`budget_is_monthly` against `monthly_reset`) |
| records | task | `/v2/tasks` | `tasks` | name, billable by default, default rate (template), active |
| records | task_assignment | `/v2/task_assignments` | `project_tasks` | billable, active, the rate Harvest bills the task at (see below); an assignment with no time entry is not imported yet |
| records | user_assignment | `/v2/user_assignments` | `assignments`, `project_management_assignments`, `project_member_budgets` | membership, as the importer and the mirror keep it: an active assignment is one, and an inactive one only on a project billed by person where the person has time (an entry the importer takes); for a membership, its rate (its own, or with default rates the person's default rate on a project billed by person); a membership between a Harvest project and person with no assignment is `extra_in_horae`; project manager (active and flagged, against a designation) where the import created both the project and the person; not imported yet: budget, and the project manager elsewhere |
| records | time_entry | `/v2/time_entries` | `time_entries` | date, person, project, task, minutes, billable, rate, notes, invoiced, invoice; not imported yet: `is_locked` (Horae's entry is locked while submitted, approved or invoiced, as `/harvest/v2` reports it; an entry Harvest locks for another `locked_reason`, an archived item or a locked period, has no Horae counterpart and its lock is not compared), and approval only when the account uses approvals |
| totals | report_client, report_project, report_task, report_person | `/v2/reports/time/{clients,projects,tasks,team}` per month, `include_fixed_fee=false` | `ops::reports::time` grouped the same way | hours, billable hours, billable amount per currency |
| totals | person_week | `/v2/reports/time/team` per week, the current week and the four before | `ops::reports::time` by person for the week | hours, billable hours; the week's approval when the account uses approvals |
| totals | uninvoiced | `/v2/reports/uninvoiced` in 365-day windows from the first entry to today, `include_fixed_fee=false` | the uninvoiced view behind Invoices (`ops::invoices::uninvoiced::list`) | uninvoiced minutes per client, uninvoiced amount per client and currency |
| totals | uninvoiced_fee | `/v2/reports/uninvoiced` over the last window, `include_fixed_fee=true`, the rows of fixed-fee projects | the single fee's balance in the invoice preview (`ops::invoices::preview::prepare`) | fee left to invoice per project and currency |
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
entry's `updated_at` (research R-2), so such an entry is in flight until the next import. On a
project Harvest bills by project or by nothing (Horae's project mode), the importer stores a rate
Harvest leaves out as 0, so a missing Harvest rate and Horae's 0.00 compare equal there, for task
rates and entry rates alike.

Report hours are decimals that may not be whole minutes, so they are compared at Harvest's
precision: Horae's minute total is written as decimal hours with as many decimals as Harvest's
value has (at least two, since JSON drops trailing zeros), half up, with integer arithmetic, and
the two texts are compared.

A report amount one side has and the other withholds (Harvest leaves `billable_amount` out for a
user who cannot see rates) is a difference, never a skipped comparison.

Every aggregate is also summed from its own Harvest entries, exactly: their hours × 60, their
whole minutes, their rate × hours, and each entry's Horae line
(spec 026, FR-023). Horae's entries are summed the same way, with the rate, rounded minutes,
billable flag and line amount the reports and the uninvoiced view use. These sums are what the
`rounding` rule checks against, and they are stored with a differing aggregate (`bound`). Horae
must hold its sums even when Harvest prints the same figure: a Horae value off them is a
difference whose fields show equal printed values and whose `bound` shows the expected one.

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

The import carries `bill_by = People` as the person rate mode and each person's rate as their
membership's (#499), so these projects are compared like any other: the project's rate mode,
each active membership's rate, the entries' rates and every total they are in. A wrong person
rate is a difference on the membership, on its entries and on their totals.

### Fixed-fee projects

The importer carries `is_fixed_fee` and `fee` (`billing::follow_project_type`): a fixed-fee project
the import created is a Horae `fixed_fee` project with a single fee of Harvest's amount.

The reports are read with `include_fixed_fee=false`, so Harvest's amounts leave out the time of
projects with `is_fixed_fee`, and its uninvoiced report leaves out their hours as well. The
expected sums do the same. Horae leaves that time out too for a project whose fee it carries
(`project_type = 'fixed_fee'`); while it does not (a project the import matched rather than created,
or one Harvest made fixed fee that a run has not followed yet), it prices the time hourly. Such a
project is `different` on its `fixed_fee` and `fee` fields, and its fee is `missing_in_horae` below.
In an aggregate that includes its entries, Horae's share (its lines' amounts, and for uninvoiced
hours their minutes) is taken out of its side, and the rest is compared under the normal rules: the
aggregate is `not_imported` only when the rest agrees. A client whose only open time is fixed fee
gets no row in the uninvoiced report; that is compared as zero hours and 0.00 under the same rule,
and it is `extra_in_horae` only when Horae's share does not explain it. The time reports' hours keep
fixed-fee time on both sides and are compared as usual.

The fee is compared on its own (`uninvoiced_fee`, per project and currency): the project's row of
Harvest's uninvoiced report over the last window read with `include_fixed_fee=true` (every window
repeats it), less its expenses, against the balance of the project's single fee in Horae's invoice
preview for the project alone, which the uninvoiced view lists too: the fee less Horae's invoices and
the lines of issued imported Harvest invoices that name the project and that Harvest still lists
(harvest-parity D-025). One preview per project, so a client whose fees are in several currencies
in Horae is still compared: each fee under its own currency. A fee Horae shows as due that Harvest
has invoiced is `different`; a fee on a project the import left hourly, or one Horae holds in
another currency, is `missing_in_horae` (and `extra_in_horae` under Horae's currency). Both zero is
not an aggregate.

## Classes and rules

- `equal`: counted only.
- `missing_in_horae`: Harvest has it, Horae does not.
- `extra_in_horae`: Horae has a record imported from Harvest that Harvest no longer has. With the
  mirror off this includes records deleted in Harvest after the import: the import never removes
  anything, and nothing tells whether the deletion came before or after the snapshot, so such a
  record makes no aggregate stale.
- `different`: both have it; `fields` lists every differing field.
- `refused` (operations layer only): Horae's operation refused a change Harvest accepted.
- `known` with a rule:
  - `rounding`: the difference is no larger than what rounding the aggregate's own entries
    produced (FR-031). Each side is checked on its own against the aggregate's Harvest entries.
    Hours: Horae's minutes equal `Σ whole minutes` of the entries, and `|printed hours × 60 − Σ hours × 60| ≤ half the last printed digit of each row`
    (0.005 h a row at two decimals): Harvest's reports are the exact sums of the hours its listing
    gives. The two sides can then differ by that printing plus what converting each entry to whole
    minutes moved it, and no more.
    Amounts: Horae's value is the sum of its own lines and equals `Σ Horae lines` of the entries
    (each entry's whole minutes at its rate), and Harvest's is `Σ rate × hours` to within half a
    step per row (half a cent). A missing or extra entry changes Horae's side, so it is never
    rounding. All in integers;
  - `unsupported`: the difference comes from something Horae does not model. Harvest's draft
    invoices are imported (spec 025 Q15) and compared like issued ones: record, linked entries and
    uninvoiced time;
  - `not_imported`: a record that differs only in fields the importer does not carry yet. Counted
    per record, stored as one finding per entity and field with the number of records, and listed
    in the run's `not_imported` summary with whether the field can change an amount. Amounts it
    changes still show in the totals layer, where this rule applies only to the share of
    fixed-fee projects Horae prices hourly (above) and to entries with negative hours the importer
    could not net into the entry they correct (research R-14). Those have no Horae entry, so each
    is counted here under the field `negative_hours` instead of `missing_in_horae`, and in an
    aggregate they are counted on Harvest's side only: one they explain is `not_imported`. A
    correction the importer netted is no finding of its own: its original's entry is compared with
    the sum of both entries' whole minutes, and in totals it counts like any other entry;
  - `deletion_pending`: missing in Harvest, and the last reconciliation ran before the record's
    disappearance could have been seen. Only with the mirror's reconciliation (PR 5);
  - `created_in_horae`: a Horae record without Harvest provenance (an administrator from `horae init`, a person provisioned at sign-in, an entry tracked in Horae). Counted, and stored as one
    finding per entity with the number of records; what it adds still shows in the totals layer;
  - `sign_in_email`: a paired person's email differs. Horae keeps its own once the account exists,
    because it is the one the person signs in with (D-028). One finding per person, with both
    emails, apart from the person's other fields: a person who also differs in one of those is
    counted there too;
  - `in_flight`: Harvest changed or created the record after the snapshot (the import's capture
    start with the mirror off, the watermark with it on), or the entry is a running timer. The
    run lists the time entries once, before the reports, and reading the reports of every month
    takes long (about 45 minutes on a large account). So after the reports it lists again the
    entries changed or created since it began reading (`updated_since`, less the mirror's five
    minutes of margin). Each one replaces what the first listing held of it, or joins the
    listing if it was created meanwhile, and is compared like any other entry: with the mirror
    off it is after the snapshot, so it is in flight;
  - `stale`: an aggregate a record in flight belongs to, before or after its change, on a day of
    the aggregate's period; and the client aggregates of a project changed after the snapshot
    (moving a project to another client moves only the project). This holds for every aggregate
    alike: the reports by client, project, task and person, the person weeks and the uninvoiced
    view. An entry listed again after the reports makes its aggregates stale whatever the
    snapshot, both those of what the first listing held and those of what the second holds: some
    of the reports were read before the change and some after. An entry deleted during the run
    is not in the second listing, so it makes nothing stale, like any deletion. A changed person, client or task
    makes nothing stale: an entry Harvest re-rates moves its own `updated_at`. For the uninvoiced
    layer, which spans the whole history, a client is stale when any of its groups was touched.
    An aggregate that holds no such entry is compared, and its difference stands;
  - `approval_lock` (operations layer only): see Operations layer.

Rules are applied in that order; the first that matches wins. `in_flight`, `stale` and
`deletion_pending` mean the pair was not compared yet; the parity page counts them apart from the rules
that explain a difference.

A finding's fingerprint covers its layer, entity, ids or aggregate key and class, not its
differing fields or their values, so a difference whose value moves between runs (a growing
total, an entry edited again) or that another field joins is still the same finding. It is
`confirmed` when the latest earlier completed run that compared its scope had it too: for a month
or a week of the totals layer, the latest run whose `months` or `weeks` include it; for anything
else, the previous run; in the operations layer, from its first run. A record that differed in other
fields only, not in the one that now names it (Differences, below), is seen for the first time. Unexplained = confirmed and
not `known`; pending = first seen and not `known`.

A not-compared finding (`in_flight`, `stale`, `deletion_pending`) is fingerprinted with the class it
would have had, and carries the `first_seen_run_id` of the sighting before it without counting as
one. So a difference seen, then stale for a night, then seen again is confirmed on the third
night; one first seen while stale is pending when it is next compared.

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

The parity page counts the skipped replays under its explained results, among those not compared.

## Months compared

A nightly run compares the current month, the three before it, and the twelve older months
compared longest ago, oldest first, so a three-year history is covered in three nights. `--all-months`
compares every month from Harvest's first entry to the current month; Horae time outside that
range is still compared entry by entry in the records layer. Turning the mirror on needs
one (`mirror_ready`, below). Report requests per run: four per month, one per week,
one per 365-day uninvoiced window (about 75 for a three-year history). The job keeps to 90 report
pages in any 15 minutes per Harvest account, on a clock all runs in the process share, and waits
when a run would pass that (research R-1). Harvest is read without the import's lock; the lock is
taken only to load the connection and while Horae is read, and a run fails if an import
committed in between.

A run whose job ends without it (cancelled, its lease lost, the process restarted) reads as
`failed` at once and is closed by the job's cleanup and by the next run's start.

## `ParityRunSummary`

```text
id, job_id, started_at, finished_at, status: running | succeeded | partial | failed
snapshot_at, months: [date], weeks: [date]
harvest_rounding, horae_rounding
counts: { records|totals|invoices|operations: { equal, missing_in_horae, extra_in_horae, different, refused, skipped, known: { rule: n } } }
not_imported: [{ entity, field, records, changes_amount }]
expenses_excluded: [{ from, to, currency, cents }]
pending, unexplained, error
months_mode: nightly | all
reports_read, reports_total
```

`reports_read` of `reports_total` is a running check's progress: Harvest's reports take most of
the run. The total is null until Harvest's records are read.

The parity job stores the summary as its report, so `horae jobs report` prints it.

## Operations and server functions

`crates/server/src/ops/harvest_parity.rs`, administrators only, each wrapped by a server function
beside the import ones:

| Operation | Server function | Path | Effect |
| --- | --- | --- | --- |
| `overview` | `harvest_parity_overview` | `/api/import/harvest/parity/overview` | schedule, the last ten runs, days since an unexplained difference, whether a run can start, whether one is queued or running, and whether the mirror can be turned on (below) |
| `runs` | `list_harvest_parity_runs` | `/api/import/harvest/parity/runs` | a page of runs, newest first |
| `run` | `run_harvest_parity` | `/api/import/harvest/parity/run` | queues a `harvest_parity_check` job (one attempt, concurrency key `harvest:<org>:parity`); refused with 409 until a run can start |
| `set_schedule` | `set_harvest_parity_schedule` | `/api/import/harvest/parity/schedule` | the nightly schedule on at a local time in the organization's zone, on the caller's authority, or off; off by default |
| `differences` | `harvest_parity_differences` | `/api/import/harvest/parity/differences` | a run's findings by cause (below) |
| `records` | `harvest_parity_records` | `/api/import/harvest/parity/records` | 50 records of one cause, from an offset |
| `findings` | (CSV route) | | a run's findings, by run id or job id |

The mirror can be turned on (`mirror_ready`) when the latest run over every month since the last
import has no unexplained and no new differences, and no run after it has any. A nightly run skips
months, so a clean one never makes the mirror ready; after a run finds a difference, it takes
another clean run over every month. Each run asks Harvest for the role it reads with and stores it
with the account (`harvest_role`, `harvest_account_id`): only a run over every month as an
administrator of the connected account counts, since anyone else sees part of it. Runs from before
the role was stored don't count. `mirror enable` refuses until then.

## Differences

A cause is a layer, an entity, a class and one more word: the field that names a difference (the
one that moves hours or money most directly when several differ), a replay's action, or nothing
for a missing or extra record and for a report's row. Each cause has its records, how many of its
findings are confirmed and new, when the oldest was first seen, and its impact. Causes are listed by
layer, then by amount, hours and records. Explained results are counted by rule; their impact adds up
records and the clients' monthly totals only, since the other reports repeat the same time.

The impact is how far apart the sides are, as absolute minutes and hundredths per currency. It is
computed when the run compares, because afterwards nothing holds Harvest's side of a missing
record:

- a missing or extra time entry counts whole: its minutes, and what it bills;
- an entry that differs in minutes, rate or billable counts the gap in minutes and in what each
  side bills, both after time rounding;
- a fixed fee counts the gap between the fees;
- an invoice or an aggregate counts its widest gap in hours and in an amount, or whole when one
  side lacks it.

The run's own impact adds up the records layer only: invoices and totals repeat the same hours and
money.

A record comes with its names, where Horae shows it, and its differing fields. Report hours are
given in minutes, references to other records by name, and an aggregate's values beside what
Harvest's own entries add up to (`bound`), which tells which side is off. A record Horae lacks
keeps the names Harvest gave it.

## CSV download

`GET /api/import/harvest/parity/{id}/findings.csv`, session-authenticated, administrators only,
in `horae-api` beside the import error download. `id` is the run's id or its job's. Columns:

```text
layer,entity,harvest_id,horae_id,aggregate_key,bound,class,rule,confirmed,field,harvest_value,horae_value,first_seen_run_id
```

`bound` is a differing aggregate's sums from its Harvest entries as JSON: `entries`,
`billable_entries`, `expected_minutes`, `expected_billable_minutes`, `expected_amount` (what
Horae's lines should add up to), `fixed_fee_entries` and `negative_hours_entries`.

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
