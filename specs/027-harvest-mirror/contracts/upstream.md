# Contract: the upstream seam (`ops::upstream`)

Status: proposed 2026-12-03, for review. Research R-13 gives the reasons.

The shared operations ask one neutral question before they change a record: does another system own
it? They don't know which system that is. Harvest's mirror and write-through answer it from the
importer module, behind a trait the server registers at startup. With nothing registered, every
answer is "Horae owns it", which is the behaviour after cutover and for deployments that never
connect Harvest.

## Core types (`crates/server/src/ops/upstream.rs`, no Harvest names)

```rust
pub enum Entity { Client, Project, Task, Person, TimeEntry, Invoice }

/// What an operation may do with a record of `Entity`.
pub enum Gate {
    /// Horae owns it: the operation runs as it always has.
    Allow,
    /// Another system owns it and this actor may not change it here.
    ReadOnly(Refusal),
    /// Another system owns it, and this actor's change goes there first.
    WriteThrough,
}

/// A stable code and the owner's display name, for the conflict the surfaces map.
pub struct Refusal { pub code: &'static str, pub owner: &'static str }

/// The changes write-through supports (v1: time entries only).
pub enum Change {
    CreateEntry(TimeEntryInput),
    UpdateEntry { id: Uuid, input: TimeEntryInput },
    DeleteEntry { id: Uuid },
    StartTimer(TimeEntryInput),
    StopTimer { id: Uuid },
}

#[async_trait]
pub trait Upstream: Send + Sync {
    /// Whether `actor` may change `record` (or create one of `entity` when `record` is `None`).
    async fn gate(&self, tx: &mut Tx, actor: &Actor, entity: Entity, record: Option<Uuid>)
        -> Result<Gate, OpError>;

    /// Sends `change` to the owning system and brings the resulting record into Horae.
    /// Called outside any transaction. Returns the Horae id of the record it applied.
    async fn submit(&self, actor: &Actor, change: Change) -> Result<Uuid, UpstreamError>;
}
```

- `AppState` holds `Option<Arc<dyn Upstream>>`. `upstream::gate(tx, actor, entity, record)` returns
  `Allow` when it is `None`.
- Every mutating operation of the six kinds calls `upstream::gate` where it calls
  `harvest_mirror::guard` today (R-7's list). `ReadOnly` becomes `OpError::Conflict` with the
  refusal's code; the surfaces map it as they map `harvest_mirror_read_only` now.
- The screens ask `upstream::gate` with `record: None` per entity to decide which actions to show and
  whether to show the "Synced from …" mark.
- `UpstreamError` has three cases: `Refused(message)` (the owner said no), `Unavailable` (timeout or
  5xx) and `Internal`. Each maps to a named `OpError`.

## Write-through flow (`ops::upstream::write_through`)

An adapter calls this instead of the operation when the gate says `WriteThrough`:

1. Validate: run the operation in a `ReplayTx` (`ops::begin_replay`, PR 11), which always rolls back.
   If Horae refuses, return Horae's error and send nothing.
1. Submit: `upstream.submit(actor, change)` with no transaction open, bounded by the owner's timeout.
1. On success the owner's record is already in Horae (the implementation applied it), and the adapter
   returns it. On `Refused` or `Unavailable`, nothing changed in Horae.

Horae never writes the entry itself on this path. It arrives the way every mirrored record arrives,
with its provenance, so the next pass doesn't duplicate it and parity sees no difference.

## Harvest's implementation (`crates/server/src/importers/harvest/mirror/upstream.rs`)

- `gate`: mirror off → `Allow`. Mirror on or paused → `WriteThrough` when the deployment sets
  `HORAE_HARVEST_WRITE_THROUGH=1`, the actor has a `harvest_write_through` enrollment, and the record
  is the actor's own time entry (or a new one); otherwise `ReadOnly` with code
  `harvest_mirror_read_only`. The replay context of PR 11 still passes. This is today's
  `mirror::guard` plus enrollment.
- `submit`: the matching Harvest v2 call (`POST /time_entries` with `user_id`, `PATCH`, `DELETE`,
  `PATCH …/restart`, `PATCH …/stop`) through the shared client and limiter, then the mirror's
  single-record apply for the returned entry.
- Enrollment (`set_write_through`) and the `harvest_write_through` table stay as in
  `contracts/mirror.md` and `data-model.md`.

## Tests

- Core, with a fake `Upstream`: `Allow`, `ReadOnly` and `WriteThrough` on each guarded operation;
  `write_through` sends nothing when Horae's validation refuses, saves nothing when the fake refuses
  or times out, and returns the applied record when it accepts.
- No registered upstream: every guarded operation behaves as before the mirror.
- Harvest: the existing read-only tests of PR 6 pass unchanged after the move; write-through against
  a fake Harvest server; the end-to-end check on the test account (FR-041).

## Later: plugins

The same trait is the hook a plugin would implement to veto a change or write it elsewhere first.
Exposing it to WASM is a separate spec ("plugins v2"); this contract only keeps the shape usable for
that.
