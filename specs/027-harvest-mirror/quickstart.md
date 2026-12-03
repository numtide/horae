# Quickstart: validating the mirror, parity and the jobs crate

Commands assume the dev shell and a database from `process-compose up postgres migrate`. Set
`DATABASE_URL` inside `nix develop -c env …` (the shell re-exports its own).

## 1. Jobs crate (PRs 1 to 3)

```sh
cargo test -p horae-jobs
DATABASE_URL=… cargo test -p horae-server jobs
DATABASE_URL=… cargo test -p horae --features server --test cli_imports
```

Expected: every existing job, importer and CLI test passes unchanged (US1). The crate's tests cover a
concurrency-key conflict returning the existing job, a stale heartbeat reclaimed after the stale
limit and a live one never reclaimed, the retry delays of a policy, a delayed job not claimed early,
priorities, and a daily schedule across both daylight-saving changes in `Europe/Madrid` (US9).

Build times for PR 1 (warm, after `touch crates/server/src/jobs.rs`, then `crates/jobs/src/lib.rs`):

```sh
time cargo build -p horae --features server
time cargo test -p horae-server --no-run
```

## 2. Mirror against the Harvest test double (PRs 4 to 6)

```sh
DATABASE_URL=… cargo test -p horae-server mirror
DATABASE_URL=… cargo test -p horae-api read_only
DATABASE_URL=… cargo test -p horae-harvest-api read_only
```

Expected: a pass applies changes of every entity in dependency order; a pass with no changes writes
nothing; an interrupted pass resumes from its watermarks; 429 waits for `Retry-After`; deleted
records are removed or archived by the reconciliation; every edit surface refuses a mirrored record
with `harvest_mirror_read_only` (contracts/mirror.md).

In the app: `HORAE_HARVEST_MIRROR=1 process-compose up`, connect Harvest (the test account only),
run a full import, open the Harvest section, turn the mirror on with a 1-minute interval, and watch a
pass appear on the status page. `horae mirror status --json` prints the same figures.

## 3. Parity (PRs 7 and 8)

```sh
cargo test -p horae-core parity
DATABASE_URL=… cargo test -p horae-server parity
```

Expected: every planted difference is found in its class and layer (FR-036), a first sighting is
pending and a second is unexplained, a rounding difference within the bound is `known/rounding`, and
an untouched import reports zero unexplained findings (SC-003).

### Parity on shipyard, after a full import (no mirror)

Parity compares the data the last import brought in with Harvest as it is now. It needs the Harvest
connection and a committed full import; the mirror can stay off.

1. Sign in to shipyard as an administrator and save a CLI session file (spec 006's quickstart).

1. Run a full import if the last one is old: `horae import harvest-api --full --wait`. A record
   changed in Harvest after the import started is reported as in flight, not as a difference, so a
   fresh import gives the cleanest run.

1. Start a check of every month and wait for it:

   ```sh
   horae --session-file ~/.config/horae/shipyard.json parity run --all-months --wait
   ```

   It prints the job id. A run over a three-year history sends about 150 report requests, so with
   `--all-months` it waits for Harvest's Reports API window (90 requests per 15 minutes) and takes
   about 20 minutes; the nightly window (16 months) fits in one.

1. Read the summary: `horae jobs report <job id>` prints the run's `ParityRunSummary`. Look at
   `harvest_rounding` against `horae_rounding`, the per-field `not_imported` list (fields the import
   does not carry yet, and whether they change amounts), `expenses_excluded`, and the counts per
   layer. The Harvest section of the web app shows the same panel, with a download link.

1. Download the findings: `horae jobs findings <job id> --output parity.csv`. One row per differing
   field:

   ```text
   layer,entity,harvest_id,horae_id,aggregate_key,bound,class,rule,confirmed,field,harvest_value,horae_value,first_seen_run_id
   ```

   Sort by `class` and `rule`. Rows with `class = known` are explained (`rounding`, `unsupported`
   for draft invoices, `not_imported` and
   `created_in_horae`, one row per field or entity with the number of records) or not compared yet
   (`in_flight`, `stale`). The others are the differences to look at: `missing_in_horae`,
   `extra_in_horae` (with the mirror off this includes records deleted in Harvest since the import)
   and `different`; for an aggregate, `bound` holds what Horae should hold from Harvest's entries.
   A first run shows them as pending (`confirmed = false`); run again to confirm them. An older
   month is compared every few nights, and confirmed when the next run that compares it finds the
   same difference.

   Before turning the mirror on, run `--all-months` once and read its findings. A nightly run
   compares the recent months and only twelve older ones, so a difference in an older month can
   stay out of sight for days. The full run compares the totals of every month from Harvest's
   first entry to the current month. Horae time dated outside that range is still compared entry by
   entry.

1. To keep checking every night: `horae parity schedule --at 02:30` (organization time zone);
   `horae parity schedule --off` stops it.

## 4. Rehearsal on the Harvest test account (T071 to T074)

Before starting, record the authorization and the fixture plan in `specs/harvest-parity.md`. Create
disposable fixtures there (an entry with odd minutes, an invoice with rounding, a deleted entry, a
moved project), run a pass and a parity run, check each expected class, confirm the open points of
research R-2, R-3 and R-8, then delete the fixtures and record their ids and cleanup.

## 5. Cutover (PR 9)

On a test database: `horae mirror cutover --wait` after a clean parity run. Expected: the mirror is
off, no schedules remain, mirrored records are editable, and the audit log has the cutover with its
parity run. With unexplained findings the command exits with the conflict code until
`--override-unexplained COUNT` matches.
