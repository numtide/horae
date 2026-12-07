//! Harvest corrections: time entries with negative hours.
//!
//! Harvest cannot edit an entry once it is locked or billed, so hours are
//! taken off it with a later entry of negative hours. Harvest accepts one
//! whenever the person's total for its project, task and day stays at zero or
//! above; the notes need not match. Horae stores no negative time: the import
//! nets the correction into its original's entry and maps the correction's
//! Harvest id to that entry with its own minutes and notes
//! (`harvest_import_map.correction_minutes`, `correction_notes`), so a later
//! change to either Harvest entry recomputes the net from both.
//!
//! The original is the one imported entry with the same person, project,
//! task, date and billable flag that Harvest bills the same way (both
//! unbilled, or both billed) and, when billable, at the same rate, so no
//! pending credit or billed hour moves between Harvest's states. Among several,
//! identical notes pick one; otherwise the correction is ambiguous. The entry
//! takes the net only while the import could write it anyway: open, or billed
//! by the import alone, and unedited in Horae since. A billed entry keeps its
//! invoice and state, and its frozen rounding follows the net. Anything else
//! changes nothing and is reported; a correction left unnetted is parity's
//! `negative_hours` known difference.

use chrono::{DateTime, Utc};
use horae_core::importers::harvest::convert;
use horae_core::importers::harvest::types::{EntityType, EntryErrorKind, RowOutcome, SourceRow};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{EntryApplied, RowFailure, remember_version};

/// A correction's minutes (zero or less), or `None` when the hours are not
/// negative.
pub(super) fn minutes(hours: &str) -> Option<Result<i32, RowFailure>> {
    let magnitude = hours.trim().strip_prefix('-')?;
    Some(
        convert::hours_to_minutes(magnitude)
            .map_err(RowFailure::from)
            .and_then(|minutes| {
                i32::try_from(minutes)
                    .map(|minutes| -minutes)
                    .map_err(|_| RowFailure::new(format!("duration {hours} hours out of range")))
            }),
    )
}

/// Whether the row is a Harvest correction, which a run applies after the
/// other rows of its page.
pub fn is_correction(row: &SourceRow) -> bool {
    row.harvest_time_entry_id.is_some() && minutes(&row.hours).is_some()
}

/// Harvest's billable rate of the row, in cents, when it has a readable one.
pub(super) fn rate_cents(row: &SourceRow) -> Option<i64> {
    convert::money_to_cents(row.billable_rate.as_deref()?).ok()
}

/// An original's minutes with the corrections mapped to its entry.
pub(super) fn net(minutes: i32, corrections: Option<i64>) -> Result<i32, RowFailure> {
    i32::try_from(i64::from(minutes) + corrections.unwrap_or(0))
        .ok()
        .filter(|net| *net >= 0)
        .ok_or_else(|| {
            RowFailure::entry(
                EntryErrorKind::NegativeHours,
                format!(
                    "Harvest's corrections to this entry take off more than its {minutes} \
                     minutes; not updated from Harvest"
                ),
            )
        })
}

/// Net the correction `hid` of `minutes` into the entry it corrects, or take
/// back and net again a correction Harvest changed. The correction drives no
/// billing (its original does), so the result names no entry to link.
pub(super) async fn apply(
    sp: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    key: (Uuid, Uuid, Uuid),
    row: &SourceRow,
    (hid, minutes): (i64, i32),
    notes: Option<&str>,
) -> Result<EntryApplied, RowFailure> {
    let mapped = sqlx::query!(
        r#"SELECT m.horae_id, m.correction_minutes,
                  m.harvest_updated_at AS "harvest_updated_at: DateTime<Utc>",
                  EXISTS (SELECT 1 FROM time_entries AS te WHERE te.id = m.horae_id)
                    AS "entry_exists!"
             FROM harvest_import_map AS m
            WHERE m.org_id = $1 AND m.harvest_entity_type = 'time_entry'::harvest_entity_type
              AND m.harvest_import_id = $2"#,
        org_id,
        hid,
    )
    .fetch_optional(&mut **sp)
    .await?;
    crate::db::lock_time_entry_write(sp, key.2).await?;
    if let Some(mapped) = mapped {
        let Some(old) = mapped.correction_minutes else {
            return Err(refused(
                row,
                "imported earlier with positive hours; not updated from Harvest",
            ));
        };
        let changed = matches!(
            (row.harvest_updated_at, mapped.harvest_updated_at),
            (Some(new), Some(old)) if new > old
        );
        let corrected = entry(sp, mapped.horae_id).await?;
        let Some(corrected) = corrected.filter(|_| changed) else {
            if changed && mapped.entry_exists {
                // The entry holds the correction but is no longer its
                // original's: nothing can take it back, so the change waits
                // here, reported, rather than recorded as applied.
                return Err(refused(
                    row,
                    "the entry it corrected is no longer imported from Harvest; not updated",
                ));
            }
            // Unchanged, or its entry was deleted in Horae: as for an original.
            super::super::provenance::upsert(
                &mut **sp,
                org_id,
                EntityType::TimeEntry,
                hid,
                mapped.horae_id,
                row.harvest_updated_at,
            )
            .await?;
            // What the migration filled from the original becomes the
            // correction's own; the original's next write acts on a change.
            sqlx::query!(
                "UPDATE harvest_import_map
                    SET correction_notes = $3, correction_user_id = $4, correction_project_id = $5,
                        correction_task_id = $6, correction_spent_date = $7
                  WHERE org_id = $1 AND harvest_entity_type = 'time_entry'::harvest_entity_type
                    AND harvest_import_id = $2",
                org_id,
                hid,
                notes,
                key.2,
                key.0,
                key.1,
                row.spent_date as chrono::NaiveDate,
            )
            .execute(&mut **sp)
            .await?;
            return Ok(EntryApplied::new(RowOutcome::Skipped, None, None));
        };
        // Taken back out first: Harvest may have moved it to another entry,
        // maybe another person's.
        crate::db::lock_time_entry_write(sp, corrected.user_id).await?;
        write(sp, mapped.horae_id, writable(corrected)? - old).await?;
        remember_version(sp, org_id, mapped.horae_id).await?;
        sqlx::query!(
            "DELETE FROM harvest_import_map
              WHERE org_id = $1 AND harvest_entity_type = 'time_entry'::harvest_entity_type
                AND harvest_import_id = $2",
            org_id,
            hid,
        )
        .execute(&mut **sp)
        .await?;
        // Netted nowhere now, the take-back stands and the row says why.
        return match correct(sp, org_id, key, row, (hid, minutes), notes).await {
            Ok(applied) => Ok(applied),
            Err(failure) => Ok(EntryApplied::new(
                RowOutcome::Errored {
                    source_location: row.source_location.clone(),
                    reason: failure.reason,
                    person: None,
                    entry_kind: failure.entry_kind,
                },
                None,
                None,
            )),
        };
    }
    correct(sp, org_id, key, row, (hid, minutes), notes).await
}

/// Net a correction no entry holds yet into its original.
async fn correct(
    sp: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    (project_id, task_id, user_id): (Uuid, Uuid, Uuid),
    row: &SourceRow,
    (hid, minutes): (i64, i32),
    notes: Option<&str>,
) -> Result<EntryApplied, RowFailure> {
    let rate = rate_cents(row);
    let terms = Terms {
        billable: row.billable,
        invoiced: row.invoiced,
        rate_cents: rate,
        notes,
    };
    let found = candidates(
        sp,
        org_id,
        (project_id, task_id, user_id),
        row.spent_date,
        row.billable,
    )
    .await?;
    // A later page may still bring the original, or the one its notes pick:
    // the run retries it and reports it at the end.
    let id = choose(&found, &terms).map_err(|why| RowFailure {
        uncorrected: true,
        ..refused(row, why.reason())
    })?;
    let corrected = entry(sp, id)
        .await?
        .ok_or_else(|| refused(row, "the entry it corrects is gone"))?;
    let net = net(writable(corrected)?, Some(minutes.into()))?;
    write(sp, id, net).await?;
    sqlx::query!(
        "INSERT INTO harvest_import_map
           (org_id, harvest_entity_type, harvest_import_id, horae_id, harvest_updated_at,
            correction_minutes, correction_notes, correction_user_id, correction_project_id,
            correction_task_id, correction_spent_date, harvest_billable, harvest_invoiced,
            harvest_rate_cents)
         VALUES ($1, 'time_entry'::harvest_entity_type, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
                 $12, $13)",
        org_id,
        hid,
        id,
        row.harvest_updated_at as Option<DateTime<Utc>>,
        minutes,
        notes,
        user_id,
        project_id,
        task_id,
        row.spent_date as chrono::NaiveDate,
        row.billable,
        row.invoiced,
        rate,
    )
    .execute(&mut **sp)
    .await?;
    // The import's own write: Harvest's next edit to either entry still applies.
    remember_version(sp, org_id, id).await?;
    Ok(EntryApplied::new(RowOutcome::Updated, None, None))
}

/// An imported original a correction may net into.
struct Candidate {
    id: Uuid,
    invoiced: bool,
    rate_cents: Option<i64>,
    notes: Option<String>,
}

/// What a correction is matched by, past its person, project, task and date.
struct Terms<'a> {
    billable: bool,
    invoiced: bool,
    rate_cents: Option<i64>,
    notes: Option<&'a str>,
}

/// Why a correction has no original.
#[derive(Debug, PartialEq, Eq)]
enum Unmatched {
    Nothing,
    /// The correction is billed, the entries it could correct are not.
    Billed,
    /// The entries it could correct are billed, the correction is not.
    Unbilled,
    Rate,
    Ambiguous,
}

impl Unmatched {
    fn reason(&self) -> &'static str {
        match self {
            Self::Nothing => {
                "no imported entry with the same person, project, task, date and billable flag \
                 to correct"
            }
            Self::Billed => {
                "Harvest bills it but not the entry it corrects; netting it would take billed \
                 time off unbilled time"
            }
            Self::Unbilled => {
                "Harvest bills the entry it corrects but not the correction, a credit still to \
                 invoice; netting it would lose that credit"
            }
            Self::Rate => {
                "its billable rate differs from the entry it corrects, so the net would be \
                 priced at the wrong rate"
            }
            Self::Ambiguous => {
                "more than one imported entry with the same person, project, task, date and \
                 billing could be the one it corrects, and its notes match not exactly one"
            }
        }
    }
}

/// The imported originals with the person, project, task, date and billable
/// flag of a correction.
async fn candidates(
    sp: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    (project_id, task_id, user_id): (Uuid, Uuid, Uuid),
    spent_date: chrono::NaiveDate,
    billable: bool,
) -> sqlx::Result<Vec<Candidate>> {
    let found = sqlx::query!(
        r#"SELECT te.id, te.notes,
                  COALESCE(m.harvest_invoiced, te.state = 'invoiced') AS "invoiced!",
                  m.harvest_rate_cents
             FROM time_entries AS te
             JOIN harvest_import_map AS m
               ON m.org_id = te.org_id AND m.harvest_entity_type = 'time_entry'::harvest_entity_type
              AND m.horae_id = te.id AND m.correction_minutes IS NULL
            WHERE te.org_id = $1 AND te.user_id = $2 AND te.project_id = $3 AND te.task_id = $4
              AND te.spent_date = $5 AND COALESCE(m.harvest_billable, te.billable) = $6
            ORDER BY te.id"#,
        org_id,
        user_id,
        project_id,
        task_id,
        spent_date as chrono::NaiveDate,
        billable,
    )
    .fetch_all(&mut **sp)
    .await?;
    Ok(found
        .into_iter()
        .map(|row| Candidate {
            id: row.id,
            invoiced: row.invoiced,
            rate_cents: row.harvest_rate_cents,
            notes: row.notes,
        })
        .collect())
}

/// The original among `candidates`: the one Harvest bills like the
/// correction, or the one of those with its notes. Depends only on the set,
/// not on the order entries arrived in.
fn choose(candidates: &[Candidate], terms: &Terms<'_>) -> Result<Uuid, Unmatched> {
    let agrees = |c: &&Candidate| {
        c.invoiced == terms.invoiced
            && !(terms.billable
                && matches!((c.rate_cents, terms.rate_cents), (Some(a), Some(b)) if a != b))
    };
    let agreeing: Vec<_> = candidates.iter().filter(agrees).collect();
    match agreeing[..] {
        [original] => Ok(original.id),
        [] if candidates.is_empty() => Err(Unmatched::Nothing),
        [] if candidates.iter().all(|c| c.invoiced == terms.invoiced) => Err(Unmatched::Rate),
        [] if terms.invoiced => Err(Unmatched::Billed),
        [] => Err(Unmatched::Unbilled),
        _ => {
            let notes = terms.notes.unwrap_or("");
            match agreeing
                .iter()
                .filter(|c| c.notes.as_deref().unwrap_or("") == notes)
                .collect::<Vec<_>>()[..]
            {
                [original] => Ok(original.id),
                _ => Err(Unmatched::Ambiguous),
            }
        }
    }
}

/// After the import wrote Harvest's version of an original to entry `id`.
/// Its corrections of another person, project, task or day (Harvest moved the
/// original) stay with their own and are matched again among those entries.
/// The ones Harvest no longer bills like it are unmapped. The minutes of both
/// are already out of the net the import wrote. Then every correction netted
/// into an entry with this version's person, project, task, date and billable
/// flag is chosen for again, since this version may be the one it corrects
/// now, or make which one unclear. What can no longer be netted is left to
/// parity's `negative_hours` until Harvest lists the correction again.
pub(super) async fn settle(
    sp: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    id: Uuid,
    row: &SourceRow,
) -> sqlx::Result<()> {
    // Left behind by a move: `apply_time_entry` sums only this key's.
    let behind = sqlx::query!(
        r#"SELECT c.harvest_import_id, c.correction_minutes AS "minutes!",
                  COALESCE(c.harvest_billable, n.billable) AS "billable!",
                  COALESCE(c.harvest_invoiced, n.state = 'invoiced') AS "invoiced!",
                  c.harvest_rate_cents, c.correction_notes,
                  c.correction_user_id AS "user_id!", c.correction_project_id AS "project_id!",
                  c.correction_task_id AS "task_id!",
                  c.correction_spent_date AS "spent_date!: chrono::NaiveDate"
             FROM time_entries AS n
             JOIN harvest_import_map AS c
               ON c.org_id = n.org_id AND c.harvest_entity_type = 'time_entry'::harvest_entity_type
              AND c.horae_id = n.id AND c.correction_minutes IS NOT NULL
            WHERE n.id = $1 AND c.correction_spent_date IS NOT NULL
              AND (c.correction_user_id, c.correction_project_id, c.correction_task_id,
                   c.correction_spent_date)
                  IS DISTINCT FROM (n.user_id, n.project_id, n.task_id, n.spent_date)
            ORDER BY c.harvest_import_id"#,
        id,
    )
    .fetch_all(&mut **sp)
    .await?;
    for correction in &behind {
        let found = candidates(
            sp,
            org_id,
            (
                correction.project_id,
                correction.task_id,
                correction.user_id,
            ),
            correction.spent_date,
            correction.billable,
        )
        .await?;
        let terms = Terms {
            billable: correction.billable,
            invoiced: correction.invoiced,
            rate_cents: correction.harvest_rate_cents,
            notes: correction.correction_notes.as_deref(),
        };
        let choice = choose(&found, &terms).ok();
        rehome(
            sp,
            org_id,
            (correction.harvest_import_id, correction.minutes),
            None,
            choice,
        )
        .await?;
    }
    // The negation of the agreement the original's net sums (`apply_time_entry`).
    sqlx::query!(
        "DELETE FROM harvest_import_map AS c
          WHERE c.org_id = $1 AND c.harvest_entity_type = 'time_entry'::harvest_entity_type
            AND c.horae_id = $2 AND c.correction_minutes IS NOT NULL
            AND NOT (c.harvest_billable = $3 AND c.harvest_invoiced = $4
                     AND (NOT $3 OR c.harvest_rate_cents IS NULL OR $5::bigint IS NULL
                          OR c.harvest_rate_cents = $5))",
        org_id,
        id,
        row.billable,
        row.invoiced,
        rate_cents(row),
    )
    .execute(&mut **sp)
    .await?;
    // The netted corrections this version may compete for, its own included
    // (its notes may have changed).
    let netted = sqlx::query!(
        r#"SELECT c.harvest_import_id, c.horae_id, c.correction_minutes AS "minutes!",
                  COALESCE(c.harvest_invoiced, o.state = 'invoiced') AS "invoiced!",
                  c.harvest_rate_cents, c.correction_notes,
                  n.project_id, n.task_id, n.user_id,
                  n.spent_date AS "spent_date: chrono::NaiveDate"
             FROM time_entries AS n
             JOIN time_entries AS o
               ON o.org_id = n.org_id AND o.user_id = n.user_id AND o.spent_date = n.spent_date
              AND o.project_id = n.project_id AND o.task_id = n.task_id
             JOIN harvest_import_map AS mo
               ON mo.org_id = o.org_id AND mo.harvest_entity_type = 'time_entry'::harvest_entity_type
              AND mo.horae_id = o.id AND mo.correction_minutes IS NULL
             JOIN harvest_import_map AS c
               ON c.org_id = o.org_id AND c.harvest_entity_type = 'time_entry'::harvest_entity_type
              AND c.horae_id = o.id AND c.correction_minutes IS NOT NULL
              AND (c.correction_spent_date IS NULL
                   OR (c.correction_user_id = n.user_id AND c.correction_project_id = n.project_id
                       AND c.correction_task_id = n.task_id
                       AND c.correction_spent_date = n.spent_date))
            WHERE n.id = $1 AND COALESCE(mo.harvest_billable, o.billable) = $2
            ORDER BY c.harvest_import_id"#,
        id,
        row.billable,
    )
    .fetch_all(&mut **sp)
    .await?;
    let Some(first) = netted.first() else {
        return Ok(());
    };
    let found = candidates(
        sp,
        org_id,
        (first.project_id, first.task_id, first.user_id),
        first.spent_date,
        row.billable,
    )
    .await?;
    for correction in &netted {
        let terms = Terms {
            billable: row.billable,
            invoiced: correction.invoiced,
            rate_cents: correction.harvest_rate_cents,
            notes: correction.correction_notes.as_deref(),
        };
        let choice = choose(&found, &terms).ok();
        if choice != Some(correction.horae_id) {
            rehome(
                sp,
                org_id,
                (correction.harvest_import_id, correction.minutes),
                Some(correction.horae_id),
                choice,
            )
            .await?;
        }
    }
    Ok(())
}

/// Move the netted correction `hid` of `minutes` out of entry `from` (`None`:
/// its minutes are out already) and into `to`, or unmap it when it has no
/// original now or `to` cannot take it. An entry Horae changed since keeps
/// it: nothing may write it.
async fn rehome(
    sp: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    (hid, minutes): (i64, i32),
    from: Option<Uuid>,
    to: Option<Uuid>,
) -> sqlx::Result<()> {
    if let Some(from) = from {
        let Some(held) = entry(sp, from).await? else {
            return Ok(());
        };
        crate::db::lock_time_entry_write(sp, held.user_id).await?;
        let Ok(held) = writable(held) else {
            return Ok(());
        };
        write(sp, from, held.saturating_sub(minutes)).await?;
        remember_version(sp, org_id, from).await?;
    }
    let target = match to {
        Some(to) => entry(sp, to).await?,
        None => None,
    };
    if let Some(target) = target {
        // Left behind by a move, it may be another person's.
        crate::db::lock_time_entry_write(sp, target.user_id).await?;
    }
    if let Some(to) = to
        && let Some(Ok(target)) = target.map(writable)
        && let Ok(net) = net(target, Some(minutes.into()))
    {
        write(sp, to, net).await?;
        remember_version(sp, org_id, to).await?;
        sqlx::query!(
            "UPDATE harvest_import_map SET horae_id = $3
              WHERE org_id = $1 AND harvest_entity_type = 'time_entry'::harvest_entity_type
                AND harvest_import_id = $2",
            org_id,
            hid,
            to,
        )
        .execute(&mut **sp)
        .await?;
        return Ok(());
    }
    sqlx::query!(
        "DELETE FROM harvest_import_map
          WHERE org_id = $1 AND harvest_entity_type = 'time_entry'::harvest_entity_type
            AND harvest_import_id = $2",
        org_id,
        hid,
    )
    .execute(&mut **sp)
    .await?;
    Ok(())
}

/// What forgetting a Harvest entry Harvest deleted did to corrections.
#[derive(Debug, PartialEq, Eq)]
pub enum Forgotten {
    /// Not a correction, nor an original with corrections.
    Nothing,
    /// A netted correction: its minutes are back on the entry it corrected.
    Restored,
    /// A netted correction whose entry Horae changed since: nothing written.
    Kept,
    /// An original: these corrections of it are unmapped, to report. The
    /// original's entry is the caller's to remove.
    Original(Vec<i64>),
}

/// Forget Harvest's deleted time entry `hid` as far as corrections go: for
/// the reconciliation that finds Harvest's deletions (spec 027 FR-019).
pub async fn forget(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    hid: i64,
) -> sqlx::Result<Forgotten> {
    let Some(mapped) = sqlx::query!(
        "SELECT horae_id, correction_minutes FROM harvest_import_map
          WHERE org_id = $1 AND harvest_entity_type = 'time_entry'::harvest_entity_type
            AND harvest_import_id = $2",
        org_id,
        hid,
    )
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(Forgotten::Nothing);
    };
    let Some(old) = mapped.correction_minutes else {
        let mut unmapped = sqlx::query_scalar!(
            "DELETE FROM harvest_import_map
              WHERE org_id = $1 AND harvest_entity_type = 'time_entry'::harvest_entity_type
                AND horae_id = $2 AND correction_minutes IS NOT NULL
              RETURNING harvest_import_id",
            org_id,
            mapped.horae_id,
        )
        .fetch_all(&mut **tx)
        .await?;
        if unmapped.is_empty() {
            return Ok(Forgotten::Nothing);
        }
        unmapped.sort_unstable();
        return Ok(Forgotten::Original(unmapped));
    };
    // Gone in Horae too, there is nothing to restore.
    if let Some(corrected) = entry(tx, mapped.horae_id).await? {
        crate::db::lock_time_entry_write(tx, corrected.user_id).await?;
        let Ok(minutes) = writable(corrected) else {
            return Ok(Forgotten::Kept);
        };
        write(tx, mapped.horae_id, minutes - old).await?;
        remember_version(tx, org_id, mapped.horae_id).await?;
    }
    sqlx::query!(
        "DELETE FROM harvest_import_map
          WHERE org_id = $1 AND harvest_entity_type = 'time_entry'::harvest_entity_type
            AND harvest_import_id = $2",
        org_id,
        hid,
    )
    .execute(&mut **tx)
    .await?;
    Ok(Forgotten::Restored)
}

/// The corrected entry as its original's provenance last saw it.
#[derive(Clone, Copy)]
struct Corrected {
    user_id: Uuid,
    minutes: i32,
    /// Open, or billed by the import alone (no invoice, or an imported one).
    import_owned: bool,
    unedited: bool,
    /// In a period submitted or approved in Horae.
    in_approval: bool,
}

async fn entry(sp: &mut Transaction<'_, Postgres>, id: Uuid) -> sqlx::Result<Option<Corrected>> {
    let found = sqlx::query!(
        r#"SELECT te.user_id, te.minutes,
                  (te.state = 'open' OR (te.state = 'invoiced' AND (te.invoice_id IS NULL
                    OR EXISTS (SELECT 1 FROM invoices AS i
                                WHERE i.id = te.invoice_id AND i.source = 'harvest'))))
                    AS "import_owned!",
                  te.updated_at IS NOT DISTINCT FROM COALESCE(m.horae_updated_at, te.created_at)
                    AS "unedited!",
                  EXISTS (SELECT 1 FROM approvals AS a
                           WHERE a.org_id = te.org_id AND a.user_id = te.user_id
                             AND te.spent_date BETWEEN a.period_start AND a.period_end)
                    AS "in_approval!"
             FROM time_entries AS te
             JOIN harvest_import_map AS m
               ON m.org_id = te.org_id AND m.harvest_entity_type = 'time_entry'::harvest_entity_type
              AND m.horae_id = te.id AND m.correction_minutes IS NULL
            WHERE te.id = $1
            FOR UPDATE OF te"#,
        id,
    )
    .fetch_optional(&mut **sp)
    .await?;
    Ok(found.map(|row| Corrected {
        user_id: row.user_id,
        minutes: row.minutes,
        import_owned: row.import_owned,
        unedited: row.unedited,
        in_approval: row.in_approval,
    }))
}

/// The entry's minutes, when the import may still write them.
fn writable(entry: Corrected) -> Result<i32, RowFailure> {
    if entry.import_owned && entry.unedited && !entry.in_approval {
        Ok(entry.minutes)
    } else {
        Err(RowFailure::entry(
            EntryErrorKind::ChangedInHorae,
            "the entry this correction applies to was changed, submitted or approved in Horae, \
             or billed on a Horae invoice; not corrected from Harvest",
        ))
    }
}

/// Set the entry's minutes, refreezing the rounding of a billed entry as
/// billing froze it.
async fn write(sp: &mut Transaction<'_, Postgres>, id: Uuid, minutes: i32) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE time_entries AS te
            SET minutes = $2,
                rounded_minutes = CASE WHEN te.state = 'invoiced'
                  THEN effective_minutes($2, NULL, o.round_minutes, o.round_dir) END
           FROM organizations AS o
          WHERE te.id = $1 AND o.id = te.org_id",
        id,
        minutes,
    )
    .execute(&mut **sp)
    .await?;
    Ok(())
}

fn refused(row: &SourceRow, why: &str) -> RowFailure {
    RowFailure::entry(
        EntryErrorKind::NegativeHours,
        format!("negative hours: {}; {why}", row.hours.trim()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_negative_hours_are_corrections() {
        assert_eq!(minutes("-1.5").map(Result::unwrap), Some(-90));
        assert_eq!(minutes(" -0.25").map(Result::unwrap), Some(-15));
        assert!(minutes("1.5").is_none());
        assert!(minutes("-x").is_some_and(|m| m.is_err()));
    }

    fn candidate(n: u128, invoiced: bool, rate: Option<i64>, notes: &str) -> Candidate {
        Candidate {
            id: Uuid::from_u128(n),
            invoiced,
            rate_cents: rate,
            notes: Some(notes.to_owned()).filter(|n| !n.is_empty()),
        }
    }

    fn terms(invoiced: bool, rate: Option<i64>, notes: &str) -> Terms<'_> {
        Terms {
            billable: true,
            invoiced,
            rate_cents: rate,
            notes: Some(notes),
        }
    }

    #[test]
    fn notes_only_break_ties() {
        let one = [candidate(1, false, None, "Work")];
        assert_eq!(
            choose(&one, &terms(false, None, "Oops")),
            Ok(Uuid::from_u128(1))
        );
        let two = [
            candidate(1, false, None, "Work"),
            candidate(2, false, None, "Other"),
        ];
        assert_eq!(
            choose(&two, &terms(false, None, "Other")),
            Ok(Uuid::from_u128(2))
        );
        assert_eq!(
            choose(&two, &terms(false, None, "Oops")),
            Err(Unmatched::Ambiguous)
        );
        let same = [candidate(1, false, None, ""), candidate(2, false, None, "")];
        assert_eq!(
            choose(&same, &terms(false, None, "")),
            Err(Unmatched::Ambiguous)
        );
    }

    #[test]
    fn billing_and_rate_decide_before_notes() {
        let mixed = [
            candidate(1, true, None, "Work"),
            candidate(2, false, Some(100), "Other"),
            candidate(3, false, Some(120), "Work"),
        ];
        assert_eq!(
            choose(&mixed, &terms(true, None, "x")),
            Ok(Uuid::from_u128(1))
        );
        assert_eq!(
            choose(&mixed, &terms(false, Some(100), "Work")),
            Ok(Uuid::from_u128(2))
        );
        // An unknown rate agrees with any.
        assert_eq!(
            choose(&mixed, &terms(false, None, "Work")),
            Ok(Uuid::from_u128(3))
        );
        assert_eq!(
            choose(&[], &terms(false, None, "")),
            Err(Unmatched::Nothing)
        );
        let billed = [candidate(1, true, None, "")];
        assert_eq!(
            choose(&billed, &terms(false, None, "")),
            Err(Unmatched::Unbilled)
        );
        let open = [candidate(1, false, Some(100), "")];
        assert_eq!(
            choose(&open, &terms(true, None, "")),
            Err(Unmatched::Billed)
        );
        assert_eq!(
            choose(&open, &terms(false, Some(90), "")),
            Err(Unmatched::Rate)
        );
    }

    #[test]
    fn net_refuses_to_go_below_zero() {
        assert_eq!(net(360, Some(-360)).unwrap(), 0);
        assert_eq!(net(360, None).unwrap(), 360);
        assert_eq!(net(120, Some(-30)).unwrap(), 90);
        assert!(net(60, Some(-90)).is_err());
    }
}
