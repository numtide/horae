# Data model: Harvest mirror mode, parity checks and the durable jobs crate

Every new table has a UUID v7 `id` and an `org_id` referencing `organizations` (Constitution III).
Column types follow the baseline's conventions. Migration numbers are taken when each PR is written.

## Jobs (owned by `horae-jobs`)

### `horae_jobs` (existing; PR 2 adds columns)

| Column | Type | Notes |
| --- | --- | --- |
| `concurrency_key` | text, null | At most one queued or running job per `(org_id, kind, concurrency_key)` |
| `priority` | smallint, default 0 | Claimed highest first, then `available_at`, then `created_at` |
| `heartbeat_at` | timestamptz, null | Written every 15 s while running |
| `stale_after_secs` | integer, default 60 | Set at each claim from the claiming worker's handler, clamped to 15..3600; `CHECK (stale_after_secs BETWEEN 15 AND 3600)` |

New index: `UNIQUE (org_id, kind, concurrency_key) WHERE concurrency_key IS NOT NULL AND status IN ('queued', 'running') AND NOT cancellation_requested`. A cancelling job gives the key up because its attempt can no longer write.

`lease_until` stays and is renewed with each heartbeat to `heartbeat_at + stale_after_secs`, so every
fence that checks it today keeps working. The claim's recovery condition becomes `status = 'running' AND lease_until < now()`, which is now at most a minute after the last heartbeat.

Columns the server owns and the crate does not interpret: `account_generation`,
`original_requester_id`, `error_kind`, `report`, `checkpoint`, `phase`, `processed_count`,
`total_count`. `available_at`, `attempts`, `max_attempts`, `idempotency_key` keep their meaning.

State transitions are unchanged: `queued → running → succeeded | failed | cancelled`, and `running → queued` on a retryable failure. A retry's `available_at` comes from the kind's policy (below) instead
of the fixed `2^attempts` seconds capped at 300.

### `horae_job_attempts` (PR 2)

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | v7 |
| `org_id` | uuid | FK with `job_id` to `horae_jobs (id, org_id)` ON DELETE CASCADE |
| `job_id` | uuid | |
| `attempt` | integer | `CHECK (attempt >= 1)`, `UNIQUE (job_id, attempt)` |
| `worker_id` | text | |
| `started_at` | timestamptz | |
| `finished_at` | timestamptz, null | Null while running or when the worker died |
| `outcome` | text, null | `succeeded`, `failed`, `retrying`, `cancelled`, `interrupted` |
| `error` | text, null | Bounded to 4 KiB |

Deleted with their job by the existing 30-day cleanup. The same cleanup closes, as `interrupted`,
any open attempt of a finished job. At most one attempt per job is open (a partial unique index on
`job_id WHERE outcome IS NULL`).

### `horae_job_schedules` (PR 3)

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | v7 |
| `org_id` | uuid | |
| `name` | text | Unique per organization, for example `harvest_mirror_pass` |
| `kind` | text | The job kind it enqueues |
| `payload` | jsonb | Versioned payload, as for jobs |
| `cadence` | text | `every`, `daily`, `weekly` |
| `every_secs` | integer, null | For `every`: 60 to 86400 |
| `local_time` | time, null | For `daily` and `weekly` |
| `weekday` | smallint, null | For `weekly`: 1 (Monday) to 7 |
| `zone_source` | text | `utc`, `organization`, `person` |
| `person_id` | uuid, null | Required when `zone_source = 'person'`; FK `(org_id, person_id)` to `users` |
| `concurrency_key` | text, null | Passed to each job |
| `priority` | smallint | Passed to each job, from the kind's table below |
| `max_attempts` | integer | Passed to each job, from the kind's policy |
| `enabled` | boolean | |
| `next_due_at` | timestamptz, null | The next firing, in UTC; null until the scheduler plans it |
| `last_fired_at` | timestamptz, null | |

Checks tie the nullable columns to `cadence` and `zone_source`. The leader picks the schedules due
within its next tick (15 s), enqueues each with idempotency key
`schedule:<id>:<next_due_at as RFC 3339>` and `run_at = next_due_at`, then sets `next_due_at` to the
first due time after the later of the firing and now, so slots missed while no instance led fire
once. A new `every` schedule is due at once; a new daily or weekly one, or one whose cadence or zone
changed or that was enabled again, has a null `next_due_at`, which the scheduler plans without firing,
since only it resolves zones. A daily time that does not exist on a spring-forward day fires at the
first instant after the gap; a repeated autumn time fires once, at its first occurrence.

### `horae_outbox` (existing; moves into the crate unchanged)

## Mirror (owned by `horae-server`)

### `harvest_mirrors` (PR 4)

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | v7 |
| `org_id` | uuid | `UNIQUE` |
| `state` | text | `on`, `paused`, `off`; `CHECK` |
| `pause_reason` | text, null | `administrator`, `connection_refused`, `authority_lost` |
| `interval_secs` | integer | 60 to 3600, default 300 |
| `reconcile_cadence` | text | `hourly` (default) or `daily` |
| `parity_local_time` | time | Default 02:30, organization time zone |
| `authority_id` | uuid | The administrator whose authority passes use; FK to `users` |
| `enabled_at` | timestamptz | |
| `last_pass_job_id` | uuid, null | |
| `last_success_at` | timestamptz, null | |
| `alert_run_id` | uuid, null | FK to `harvest_parity_runs`; set while an unexplained run is open |
| `cut_over_at` | timestamptz, null | Set with `state = 'off'` by the cutover |
| `cut_over_by` | uuid, null | |
| `cut_over_parity_run_id` | uuid, null | |
| `updated_at` | timestamptz | |

States: `off → on` (enable, needs a completed full import and spec 026's delivery 2 migration);
`on → paused` (administrator, or automatic with a reason); `paused → on` (administrator); `on | paused → off` (cutover). A row that reached `off` through a cutover may be turned on again only by a
new full import, which is outside this feature.

Turning the mirror on creates three schedules (`harvest_mirror_pass`, `harvest_mirror_reconcile`,
`harvest_parity_check`), each with concurrency key `harvest:<org_id>:<kind>`. Pausing disables them;
cutover deletes them.

PR 4 (migration `0019_harvest_mirror.sql`) creates the table with the columns a pass needs: `id`,
`org_id`, `state`, `pause_reason`, `interval_secs`, `authority_id`, `enabled_at`, `last_pass_job_id`,
`last_success_at`, `updated_at`. `reconcile_cadence` (PR 5), `parity_local_time` and
`alert_run_id` (PR 7) and the `cut_over_*` columns (PR 9) arrive with the work that reads them, and
so do their schedules: PR 4 creates only `harvest_mirror_pass`. A `CHECK` ties `pause_reason` to
`state = 'paused'`, and `(org_id, authority_id)` references `users`.

### `harvest_mirror_differences` (PR 4)

What Harvest says that the mirror never applies because it changes access (spec 015: imported
people never bring Harvest privileges): a user assignment's project manager flag where the import
did not create both the project and the person (see `harvest_project_managers` below), and a
person's email and active flag. The pass records each difference and deletes it once Horae and Harvest agree;
`ops::harvest_mirror::status` lists them for an administrator to settle by hand.

Project membership is not one of them. A user assignment becomes an `assignments` row (created when
Harvest has it active, removed when it is inactive, `rate_cents` from its hourly rate, null when it
uses the default rates) and the person's `project_member_budgets` row. While mirrored, Horae is read
only, so membership only lets people see the projects Harvest already gives them (decided
2026-12-01). Each batch that changes membership writes one `harvest_mirror.assignments_changed`
audit entry listing the changes. Deleted assignments are PR 5's reconciliation.

| Column | Type | Notes |
| --- | --- | --- |
| `org_id` | uuid | |
| `kind` | text | `member` (Harvest ended a membership that holds cost rates or task memberships only Horae has, so it is kept), `manager`, `email`, `active` |
| `harvest_id` | bigint | The user assignment for `member` and `manager`, the person otherwise; `PRIMARY KEY (org_id, kind, harvest_id)` |
| `user_id` | uuid | FK to `users` |
| `project_id` | uuid, null | Set for `member` and `manager` only (`CHECK`); FK to `projects` |
| `harvest_value`, `horae_value` | text | `true`/`false`, or the two emails |
| `seen_at` | timestamptz | When the values last changed |

### `harvest_project_managers` and `harvest_permission_grants` (decided 2026-12-03)

`harvest_project_managers` holds the last project manager flag (active and `is_project_manager`)
each user assignment gave, on a project and a person the import or the mirror created, keyed by
`(org_id, harvest_assignment_id)`. A run sets `applied = false` when the flag changes and, after it
commits, applies it under the access gate: it adds a designation (remembered in `designation_id`)
or removes the one the flag made. `harvest_permission_grants` lists, per person, the grants a flag
added (managed project read and write, managed time read and approve, those the person lacked);
they are taken back once the person manages no project or is no longer active, and an
administrator's save of the person's permissions deletes the row. For a person no longer active
the row stays with `suspended = true`, and each flag whose designation the run removed goes pending
again with `resumed = true` (a flag whose designation an administrator already removed stays
applied): when they are active again those designations come back, and the suspended grants are
given back if they still manage a project under an applied flag.
A flag Harvest changes clears `resumed`. A run that reads every assignment sets `manager = false`
on the rows it did not see.
Migration 0029; `importers::harvest::managers`.

`harvest_import_map.harvest_seen` (jsonb, migration 0028) holds the last value Harvest gave each
followed field of a record (`project_type`, `timezone`), so those follow Harvest only when it
changes them.

### Watermarks

No new table. `harvest_credentials.synced_watermark` (jsonb, per connection) gains the keys `person`,
`client`, `project`, `task`, `task_assignment`, `user_assignment` beside the existing `time_entry` and
`invoice`. Values are RFC 3339 strings, as today.

### Provenance

`harvest_import_map` is unchanged in shape. `harvest_entity_type` gains `task_assignment` and
`user_assignment`. Horae keeps no row per assignment (a task assignment is a `project_tasks` row, keyed
by project and task), so an assignment's `horae_id` is its project; the task or person is found
through the assignment's other provenance. A record is mirrored when it has a row here and the
organization's mirror is `on` or `paused`.

`0031_harvest_corrections.sql` adds `correction_minutes` (integer, null, zero or less, time entries
only): set on the row of a Harvest correction (negative hours) netted into its original's Horae entry,
so two Harvest ids map to one entry. NULL on every other row. The entry's minutes are its original's
plus the `correction_minutes` mapped to it (research R-14). It also adds `harvest_billable`,
`harvest_invoiced` and `harvest_rate_cents` (null where unknown): how Harvest bills each imported time
entry, as the import last read it, which a correction must share with its original to be netted.
`0032_harvest_correction_terms.sql` adds, on correction rows only, `correction_notes` (text) and
the correction's own `correction_user_id`, `correction_project_id`, `correction_task_id` and
`correction_spent_date`. The notes pick its original among several, so a later original can be
weighed against it without Harvest listing the correction again. The key keeps it with its own
person, project, task and day when Harvest moves its original elsewhere. The migration fills all
five from the original's entry for corrections netted before, since those were matched on the
original's key and identical notes. Where Harvest changed the original since, they are the
original's new values until Harvest lists the correction again, which refreshes them.

The watermark keys also include `expense` and `estimate`: the pass reads them to count unsupported
records (FR-016).

### `harvest_write_through` (PR 10)

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | v7 |
| `org_id` | uuid | |
| `person_id` | uuid | `UNIQUE (org_id, person_id)`; FK to `users` |
| `harvest_user_id` | bigint | From the person's provenance; required |
| `enabled_by` | uuid | |
| `enabled_at` | timestamptz | |

## Parity (owned by `horae-server`)

### `harvest_parity_runs` (PR 7)

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | v7; `UNIQUE (id, org_id)` for the findings' foreign key |
| `org_id` | uuid | |
| `job_id` | uuid | The parity job |
| `started_at`, `finished_at` | timestamptz | |
| `snapshot_at` | timestamptz, null | What Horae's data stands for: the last committed import's capture start with the mirror off (FR-027) |
| `import_job_id` | uuid, null | That import's job |
| `watermarks` | jsonb | The `synced_watermark` at the start of the run |
| `months` | date[] | First days of the months layer 2 covered |
| `weeks` | date[] | First days of the weeks the person-week layer covered |
| `harvest_rounding`, `horae_rounding` | text | Harvest's inferred time rounding (`off`, `ambiguous`, `unknown`, or `<direction> <minutes>`) and Horae's setting |
| `counts` | jsonb | Per layer and class: `{"records": {"equal": n, "missing_in_horae": n, …, "known": {"rounding": n, …}}, …}`. The invoices layer of an account with Harvest's invoices feature off is `{"not_applicable": true, …}` with zero counts |
| `not_imported` | jsonb | `[{"entity", "field", "records", "changes_amount"}]`: fields the importer does not carry yet |
| `expenses_excluded` | jsonb | `[{"from", "to", "currency", "cents"}]`: expense amounts left out of the uninvoiced comparison |
| `unexplained` | integer | Confirmed findings without a rule |
| `pending` | integer | First sightings without a rule |
| `status` | text | `running`, `succeeded`, `failed`, `partial` (a layer could not finish) |
| `error` | text, null | Why a failed run failed, at most 4 KiB |
| `months_mode` | text | `nightly` or `all`: which months the run was asked for. Added by `0033_harvest_parity_impact.sql`, with the next two |
| `reports_read`, `reports_total` | integer; null | Progress through Harvest's reports |

Kept for at least a year. Migration `0020_harvest_parity.sql`.

### `harvest_operation_replays` (PR 11)

One mirrored change replayed through Horae's operations (research R-12, FR-042 to FR-049). A pass
writes one row per replayed entry, equal ones included so the run can count them; the next parity
run claims every row without a run and turns them into `operations` findings. Kept as long as
findings (90 days).

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | v7 |
| `org_id` | uuid | FK to `organizations` |
| `pass_job_id` | uuid, null | The pass that replayed it |
| `run_id` | uuid, null | The parity run that took it; FK `(run_id, org_id)` ON DELETE CASCADE |
| `replayed_at` | timestamptz | |
| `action` | text | `create`, `update`, `delete`; `CHECK` |
| `outcome` | text | `equal`, `different`, `refused`, `skipped`; `CHECK` |
| `rule` | text, null | A known class: `approval_lock` |
| `code` | text, null | For a refusal, the `OpError` kind and message (`conflict: …`); for a skip, its reason |
| `harvest_id` | bigint | The Harvest time entry |
| `horae_id` | uuid, null | The Horae entry, for an update or a delete |
| `person_id` | uuid, null | The Horae person the replay ran as |
| `fields` | jsonb | `[{"field", "harvest", "horae"}]`: the differing fields, or for a refusal one `outcome` field |
| `pattern` | bytea | SHA-256 of action, outcome, rule, code, `treated_as_active` and the differing fields' names; the finding's fingerprint |
| `treated_as_active` | boolean | The person had never been activated and was active inside the replay only (FR-049) |

Index on `(org_id, run_id)` for claiming and on `(org_id, pattern, replayed_at)` for a pattern's
first sighting. Migration `0022_harvest_operation_replays.sql` (the next free number when written),
which also widens the findings' checks below and adds `users.activated_at`.

`users.activated_at` (timestamptz, null): when the person was first active. A trigger sets it
whenever `active` becomes true and it is still null. The import creates Harvest's people inactive,
so it stays null until someone activates them, which is how a replay tells a person never activated
from one deactivated in Horae (FR-049). No row records an activation, so the migration sets it to
`created_at` for everyone with a trace of having been active (active now, an OIDC binding, an API
token, an OAuth grant, an audit entry or an approval of theirs) and for everyone the import did not
create (no `harvest_import_map` person row with the same `created_at`, since the import inserts the
person and that row in one transaction). The one case it cannot see: a person the import created
whom an administrator activated and deactivated before the migration, and who never signed in,
made a token, approved or acted. A replay treats them as active.

### `harvest_parity_findings` (PR 7)

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | v7 |
| `org_id` | uuid | |
| `run_id` | uuid | FK `(run_id, org_id)` ON DELETE CASCADE |
| `layer` | text | `records`, `totals`, `invoices`, `operations` (PR 11) |
| `entity` | text | `person`, `client`, `project`, `task`, `task_assignment`, `user_assignment`, `time_entry`, `invoice`, or an aggregate (`report_client`, `report_project`, `report_task`, `report_person`, `person_week`, `uninvoiced`, `billing_mode`, `rounding_setting`) |
| `harvest_id` | bigint, null | Records and invoices |
| `horae_id` | uuid, null | |
| `aggregate_key` | jsonb, null | Names the aggregate and nothing it measures. Totals: `{"month": "2026-10", "client": 123, "currency": "EUR"}`. Task and user assignments: `{"project": …, "task" or "person": …}`. A per-field `not_imported` finding: `{"field": …}`; a `created_in_horae` count: `{"source": "horae"}` |
| `bound` | jsonb, null | A differing aggregate's sums from its Harvest entries, the rounding rule's inputs: `entries`, `billable_entries`, `expected_minutes`, `expected_billable_minutes`, `expected_amount`, `fixed_fee_entries`, `negative_hours_entries`. Outside the fingerprint. Added by `0026_harvest_parity_bounds.sql`, with the `created_in_horae` rule |
| `class` | text | `missing_in_horae`, `extra_in_horae`, `different`, `known` |
| `rule` | text, null | For `known`: `rounding`, `unsupported`, `not_imported`, `deletion_pending`, `in_flight`, `stale`, `created_in_horae`, `sign_in_email` (added by `0034_harvest_parity_sign_in_email.sql`) |
| `fields` | jsonb | `[{"field": "minutes", "harvest": "90", "horae": "75"}]`, values as exact text |
| `fingerprint` | bytea | SHA-256 of layer, entity, ids or key and class (not the differing fields or their values); a not-compared finding uses the class it would have had; for `operations`, the replays' pattern |
| `confirmed` | boolean | The fingerprint was in the latest earlier completed run that compared the finding's scope (its month or week for totals, else the previous run); an `operations` finding from its first run unless `known` |
| `first_seen_run_id` | uuid | |
| `cause` | text | What groups findings besides layer, entity and class (contracts/parity.md, Differences). Added by `0033_harvest_parity_impact.sql`, with the columns below |
| `minutes_off`, `cents_off`, `currency` | bigint, bigint, text | The finding's impact, never negative; zero in runs from before the migration |
| `subject` | jsonb, null | Harvest's names of a record Horae does not have |

PR 11 adds the layer `operations`, the class `refused` and the rule `approval_lock`. An `operations` finding is one pattern of a run: `entity` is `time_entry`, no ids,
and `aggregate_key` is:

```text
{"action", "outcome", "code", "treated_as_active", "fields": [names], "replays",
 "first_seen", "last_seen", "sample": [{"harvest_id", "horae_id", "fields"}]}
```

The sample holds five records at most, `fields` is the first sample's, and `confirmed` is true from
the first run that has it unless it is `known`.

Equal pairs are counted only, and so are records that differ only in fields the importer does not
carry and Horae records without provenance: each of those is stored once per run, per field or
per entity, with the number of records. Findings are deleted 90 days after their run.

Validation: a `known` finding has a `rule`; other classes have none. `different` has at least one
field.
