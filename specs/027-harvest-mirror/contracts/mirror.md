# Contract: mirror operations, server functions, read-only error and configuration

## Operations (`crates/server/src/ops/harvest_mirror.rs`)

Each takes `(tx, actor, input)`, requires `actor.administrator()`, writes the audit log and returns
`Done<T>`. Each one is wrapped by a server function and reached by the CLI over HTTP.

| Operation | Input | Effect | Refusals |
| --- | --- | --- | --- |
| `status` (read) | none | `MirrorStatus` (below) | not administrator |
| `enable` | `interval_secs` | `state = on`, authority = actor, schedules created, a first pass enqueued | not connected, or not as a Harvest administrator; no completed full import; spec 026 delivery 2 not applied; a running import; parity not ready; already on |
| `pause` | none | `state = paused`, `pause_reason = administrator`, schedules disabled | not on |
| `resume` | none | `state = on`, authority = actor, schedules enabled, a pass enqueued | not paused; connection refused and not renewed |
| `run_pass` | `scope: incremental \| full` | enqueues a pass (or returns the existing one) | not on |
| `set_interval` | `interval_secs` (60..=3600) | updates the pass schedule | out of range |
| `run_parity` | `months: nightly \| all` | enqueues a parity job; lives in `ops::harvest_parity` and needs no mirror ([parity.md](parity.md#operations-and-server-functions)) | no connection or completed full import |
| `cut_over` | `override_unexplained: Option<u32>` | final pass, final parity, then `state = off`, schedules deleted, write-through enrollments removed | last parity has unexplained findings and `override_unexplained` is not that count |
| `set_write_through` (PR 10) | `person_id`, `enabled: bool` | enrollment row | `HORAE_HARVEST_WRITE_THROUGH` not set; person has no Harvest provenance |

As built in PR 4:

- `enable` takes the `HORAE_HARVEST_MIRROR` switch and refuses with 409 when it is off. "Completed full
  import" is a succeeded `harvest_api_import` job with `sync: Full` and `mode: Commit` for the current
  account generation. Spec 026's delivery 2 is migration 0013, part of every schema this code runs
  on, so it is not checked at run time. `enable` takes the import gate, so it serializes with import
  requests. It creates only the pass schedule; the reconcile and parity schedules come with their
  kinds (PR 5, PR 7). It refuses until parity is ready, by the rule of the parity overview's
  `mirror_ready`: a check of every month since the last import found nothing unexplained or new, and no
  later check did. Any import that can have written counts, from the API or a file, also one that
  failed or was cancelled; previews don't. A connection Harvest refused counts as none until someone
  reconnects or Harvest accepts it again. The connection has to be a Harvest administrator's: until
  Harvest has said whose it is, `enable` asks for a check of the connection, and for any other role to
  reconnect. While the mirror is off, `status` returns as `needs` the first thing `enable` would refuse
  for.
- `pause`, `resume`, `run_pass`, `set_interval` lock the mirror row. `resume` after
  `connection_refused` needs the credentials updated after the pause (a reconnect).
- Every change writes `audit_log` with `entity_type = 'harvest_mirror'`: `harvest_mirror.enabled`,
  `.paused` (with `reason`; no actor when a pass paused it), `.resumed`, `.pass_requested` (with
  `scope` and `job_id`), `.interval_changed`.
- Project membership follows Harvest: a user assignment creates or removes the person's
  `assignments` row and sets its rate (null with default rates); each batch of membership changes
  writes a `harvest_mirror.assignments_changed` audit entry, a removal listing the budget it took.
  While mirrored, Horae is read only, so membership only lets people see the projects Harvest already
  gives them (decided 2026-12-01). A membership Harvest ends that holds cost rates or task
  memberships only Horae has is kept and recorded as a `member` difference.
- `resume` after `connection_refused` needs renewed credentials; a pause because no OAuth client is
  configured is resumed the same way, once the client is configured and Harvest reconnected.
- Project managers (decided 2026-12-03, research R-3): on a project and a person the import or the
  mirror created, an active assignment flagged `is_project_manager` designates the person
  (`project_management_assignments`) and gives them managed project read and write and managed
  time read and approve if they lack them, when Harvest's flag changes from the last one read.
  Only an active person is designated; one who stops being active loses what Harvest gave until
  active again. When the flag goes, or a full pass no longer sees the assignment (not under
  `limited_access`), the designation it made goes; once the person manages no project, the grants
  Harvest added go too, unless an administrator has saved the person's permissions since. A person
  whose stored permissions do not read is reported in the pass's errors and retried next pass. The pass applies these after it commits,
  under the access gate, and audits each (`harvest.project_manager_added`/`_removed`,
  `harvest.permissions_granted`/`_revoked`). Elsewhere the flag is counted as unsupported and
  recorded as a `manager` difference.
- Access beyond that never follows Harvest: a person's email and active flag (except D-022) are
  counted as unsupported and recorded in `harvest_mirror_differences` (data-model.md), which
  `status` lists as `differences` for an administrator to settle by hand.
  People's names follow Harvest. A created person's time zone and default and cost rates
  (harvest-parity D-024), and a created project's type
  (`non_billable` when Harvest does not bill it), follow Harvest when Harvest changes them (004
  contract, "Time zones" and "Type").

Shadow operations (PR 11, research R-12): the time entry step replays each entry of a page that it
is about to apply, before the page's import transaction begins, through
`crate::importers::harvest::mirror::replay`. A replay opens
`ops::begin_replay(pool, Caller::session(org, person), account)`, where `account` is
`ReplayAccount::TreatNeverActivatedAsActive` for a person the import created, never activated in
Horae and active in Harvest (FR-049: set active inside the replay's transaction only, after taking
the organization `FOR SHARE`, the order every access change locks in) and `AsStored` otherwise,
calls `ops::time::apply`, compares, and rolls back; the outcome goes to `harvest_operation_replays`
(data-model.md) and to the pass report's `operations` counts. A pass replays at most 500 entries
(`replay::CAP`) and counts the rest as `not_replayed`; `MirrorStatus.replay_cap_reached_at` is when
a pass last did.

`ops::begin_replay` returns a `ReplayTx { tx, actor }` with no commit: `finish` and drop roll back.
It sets the transaction-local `horae.replay` to `txid_current()::text`, and `ops::replaying(tx)` is
true only while that equals the current transaction's id. The read-only guard of PR 6 MUST return
without refusing on the same comparison; nothing else opens a replay context.

`cut_over` runs as a job (`harvest_mirror_cutover`, one attempt, concurrency key
`harvest:<org>:cutover`) because it waits for a pass and a parity run; the server function returns
its job id.

## Server functions

POST paths beside the import ones (spec 006's convention), so the CLI can call them:

| Function | Path | JSON fields |
| --- | --- | --- |
| `harvest_mirror_status` | `/api/import/harvest/mirror/status` | none |
| `harvest_mirror_read_only` | `/api/harvest/mirror/read-only` | none (any signed-in person; a screen read, outside the import paths) |
| `enable_harvest_mirror` | `/api/import/harvest/mirror/enable` | `interval_secs` |
| `pause_harvest_mirror` | `/api/import/harvest/mirror/pause` | none |
| `resume_harvest_mirror` | `/api/import/harvest/mirror/resume` | none |
| `run_harvest_mirror_pass` | `/api/import/harvest/mirror/run` | `scope` |
| `set_harvest_mirror_interval` | `/api/import/harvest/mirror/interval` | `interval_secs` |
| `run_harvest_parity` | `/api/import/harvest/parity/run` | `months` |
| `list_harvest_parity_runs` | `/api/import/harvest/parity/runs` | `before`, `limit` |
| `cut_over_harvest_mirror` | `/api/import/harvest/mirror/cutover` | `override_unexplained` |
| `set_harvest_write_through` | `/api/import/harvest/mirror/write-through` | `person_id`, `enabled` |

Errors use named status codes: 403 not administrator, 409 for state refusals, 422 for invalid input.

### `MirrorStatus` (`crates/types/src/harvest_mirror.rs`)

```text
state: on | paused | off
pause_reason: Option<administrator | connection_refused | authority_lost>
needs: Option<connection | reconnection | connection_check | administrator | import | import_end | parity_check | differences { unexplained, new }>   # while off
interval_secs, reconcile_cadence, parity_local_time
authority: { id, name }
last_pass: Option<{ job_id, started_at, finished_at, status, per_entity: [{ entity, created, updated, skipped, unsupported, errored }] }>
lag_secs: Option<i64>                 # now − oldest entity watermark
watermarks: [{ entity, at }]
recent_errors: [{ job_id, at, message }]          # last 10 passes
next_pass_at, next_reconcile_at, next_parity_at
rate_limit_wait_until: Option<timestamp>
clock_skew_secs: Option<i64>
latest_parity: Option<ParityRunSummary>           # contracts/parity.md
days_since_unexplained_difference, days_since_unexplained_error
cut_over: Option<{ at, by, parity_run_id }>
```

PR 4 returns the fields it can fill (`crates/types/src/harvest_mirror.rs`): `state`, `pause_reason`,
`interval_secs`, `authority`, `enabled_at`, `last_pass` (with the pass report, below),
`last_success_at`, `lag_secs`, `watermarks` (each with `age_secs` and `held`, true when the last pass
ran the step and stored its mark before a failed or deferred record, or kept the old one after a
short read; the pass report says why), `recent_errors`, `next_pass_at`,
`rate_limit_wait_until`, `clock_skew_secs` and `differences: [{ kind: member | manager | email | active, person_id, person_name, project_id, project_name, harvest_value, horae_value, seen_at }]`. The
reconcile, parity and cutover fields arrive with their PRs. `rate_limit_wait_until` and
`clock_skew_secs` come from the server's limiter for the connected account
(`horae_harvest::http::limiter`), so they are empty until a request of this process reached Harvest.

## Status page

In the Harvest section (`pages/importers`), visible to administrators only. It shows `MirrorStatus`,
with Pause, Resume, Start a pass, Start a full pass, Change interval, Run parity, Download detail (per
parity run) and Cut over. Cut over opens a `ConfirmDialog` stating the last parity run's counts; with
unexplained findings it asks for the count to be typed. All text goes in `horae.ftl` under the
Harvest import section.

## Read-only refusal (FR-020)

`OpError::Conflict` with the reason `harvest_mirror_read_only` and the message "Synced from Harvest:
edit this in Harvest while the mirror is on." Mapped as:

- server functions: 409 with the message, and the reason in `details`;
- `/api/v1`: `application/problem+json`, status 409, `code` `harvest_mirror_read_only` (`type`
  stays `about:blank`, as for every other problem);
- `/harvest/v2`: 422 with `{"message": …}`, Harvest's error shape.

The guard (`importers::harvest::mirror::guard`, which the operations reach through
`ops::upstream::gate` and Harvest's registered `HarvestMirror`)
refuses while the mirror is on or paused: only turning it off hands the records back (FR-023). An
existing record is refused when it has Harvest provenance (`harvest_import_map`); a new record of a
mirrored kind is always refused. A replay of the shadow operations is let through: it marks its
transaction with `guard::begin_replay_in`, which sets `horae.replay` to the transaction's own
`txid_current()`, transaction-local, and the guard compares the two. A value left on the session
(`SET horae.replay`, or `set_config(…, false)`) matches no later transaction, so it cannot turn read
only off.

Guarded operations: create, update, archive, restore and delete of clients, projects (including
tasks, task settings, member budgets and rates on them, and a new catalog task typed in the project
editor), tasks (including the catalog's delete, bulk archive or delete, and adding a task to every
project, which a single project from Harvest refuses), a person's rates and name (the profile; the time zone stays the person's own),
adding people from the People page, time entries (including timers, reordering, submit, approve and
reopen) and invoices (generation, edits and status changes, and voiding an invoice that bills a
mirrored entry, which would reopen it). A reorder rewrites each entry's `sort_order` and
`spent_date`, which moves `updated_at` and would stop the mirror from updating that entry, so the
calendar does not offer to reorder a day's untimed entries when one of them is synced.

Not guarded: permissions, profiles, sign-in bindings, API tokens, OAuth, organization settings,
plugins, notification preferences, and what the mirror leaves for an administrator to settle in
Horae: project manager designations (those the mirror does not follow), a person's email and active flag (the status page's
`differences`). Adding people through sign-in provisioning or the operator CLI stays open too, as
that is how someone reaches Horae at all.

The UI shows a "Synced from Harvest" badge on mirrored records' rows and detail and removes or
disables their edit actions, with the same text as a tooltip; New buttons and the Start timer panel
say the same while the mirror is on or paused (`harvest_mirror_read_only`, any signed-in person).
The read DTOs gain `synced_from_harvest: bool`. Invoices from Harvest are already read only as
imported invoices.

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `HORAE_HARVEST_MIRROR` | `0` | `1` lets administrators turn the mirror on; `0` keeps every mirror kind unregistered and the page hidden |
| `HORAE_HARVEST_WRITE_THROUGH` | `0` | `1` lets administrators enroll pilot people (phase 3) |

Interval, reconciliation cadence and parity time are per organization, in `harvest_mirrors`.
Turning `HORAE_HARVEST_MIRROR` off on a server whose mirror is on leaves its jobs queued (no
handler) and the records read only. The status page says so without naming the variable: its state
reads "On, not running" and it offers no pass. That is the answering process's own switch, so with
several replicas the page can say "not running" while another replica runs passes.
