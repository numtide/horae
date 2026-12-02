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

### Watermarks

No new table. `harvest_credentials.synced_watermark` (jsonb, per connection) gains the keys `person`,
`client`, `project`, `task`, `task_assignment`, `user_assignment` beside the existing `time_entry` and
`invoice`. Values are RFC 3339 strings, as today.

### Provenance

`harvest_import_map` is unchanged in shape. `harvest_entity_type` gains `task_assignment` and
`user_assignment`. A record is mirrored when it has a row here and the organization's mirror is `on`
or `paused`.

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
| `counts` | jsonb | Per layer and class: `{"records": {"equal": n, "missing_in_horae": n, …, "known": {"rounding": n, …}}, …}` |
| `not_imported` | jsonb | `[{"entity", "field", "records", "changes_amount"}]`: fields the importer does not carry yet |
| `expenses_excluded` | jsonb | `[{"from", "to", "currency", "cents"}]`: expense amounts left out of the uninvoiced comparison |
| `unexplained` | integer | Confirmed findings without a rule |
| `pending` | integer | First sightings without a rule |
| `status` | text | `running`, `succeeded`, `failed`, `partial` (a layer could not finish) |
| `error` | text, null | Why a failed run failed, at most 4 KiB |

Kept for at least a year. Migration `0020_harvest_parity.sql`.

### `harvest_parity_findings` (PR 7)

| Column | Type | Notes |
| --- | --- | --- |
| `id` | uuid | v7 |
| `org_id` | uuid | |
| `run_id` | uuid | FK `(run_id, org_id)` ON DELETE CASCADE |
| `layer` | text | `records`, `totals`, `invoices` |
| `entity` | text | `person`, `client`, `project`, `task`, `task_assignment`, `user_assignment`, `time_entry`, `invoice`, or an aggregate (`report_client`, `report_project`, `report_task`, `report_person`, `person_week`, `uninvoiced`, `billing_mode`, `rounding_setting`) |
| `harvest_id` | bigint, null | Records and invoices |
| `horae_id` | uuid, null | |
| `aggregate_key` | jsonb, null | Names the aggregate and nothing it measures. Totals: `{"month": "2026-10", "client": 123, "currency": "EUR"}`. Task and user assignments: `{"project": …, "task" or "person": …}`. A per-field `not_imported` finding: `{"field": …}`; a `created_in_horae` count: `{"source": "horae"}` |
| `bound` | jsonb, null | A differing aggregate's sums from its Harvest entries, the rounding rule's inputs: `entries`, `billable_entries`, `expected_minutes`, `expected_billable_minutes`, `expected_amount`, `by_person_amount`. Outside the fingerprint |
| `class` | text | `missing_in_horae`, `extra_in_horae`, `different`, `known` |
| `rule` | text, null | For `known`: `rounding`, `unsupported`, `not_imported`, `deletion_pending`, `in_flight`, `stale`, `created_in_horae` |
| `fields` | jsonb | `[{"field": "minutes", "harvest": "90", "horae": "75"}]`, values as exact text |
| `fingerprint` | bytea | SHA-256 of layer, entity, ids or key and class (not the differing fields or their values); a not-compared finding uses the class it would have had |
| `confirmed` | boolean | The fingerprint was in the latest earlier completed run that compared the finding's scope (its month or week for totals, else the previous run) |
| `first_seen_run_id` | uuid | |

Equal pairs are counted only, and so are records that differ only in fields the importer does not
carry and Horae records without provenance: each of those is stored once per run, per field or
per entity, with the number of records. Findings are deleted 90 days after their run.

Validation: a `known` finding has a `rule`; other classes have none. `different` has at least one
field.
