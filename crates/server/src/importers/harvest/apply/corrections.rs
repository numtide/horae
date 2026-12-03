//! Harvest corrections: time entries with negative hours.
//!
//! Harvest cannot edit an entry once it is locked or billed, so hours are
//! taken off it with a later entry of negative hours, with the same person,
//! project, task, date and notes. Horae stores no negative time: the import
//! nets the correction into its original's entry and maps the correction's
//! Harvest id to that entry with its own minutes
//! (`harvest_import_map.correction_minutes`), so a later change to either
//! Harvest entry recomputes the net from both.
//!
//! The entry takes the net only while the import could write it anyway: open,
//! or billed by the import alone, and unedited in Horae since. A billed entry
//! keeps its invoice and state, and its frozen rounding follows the net.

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
        r#"SELECT horae_id, correction_minutes,
                  harvest_updated_at AS "harvest_updated_at: DateTime<Utc>"
             FROM harvest_import_map
            WHERE org_id = $1 AND harvest_entity_type = 'time_entry'::harvest_entity_type
              AND harvest_import_id = $2"#,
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
            return Ok(EntryApplied::new(RowOutcome::Skipped, None, None));
        };
        // Taken back out first: Harvest may have moved it to another entry.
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
    // The original: an entry the import brought from Harvest with the same
    // person, project, task, date and notes.
    let candidates = sqlx::query_scalar!(
        "SELECT te.id FROM time_entries AS te
          WHERE te.org_id = $1 AND te.user_id = $2 AND te.project_id = $3 AND te.task_id = $4
            AND te.spent_date = $5 AND COALESCE(te.notes, '') = COALESCE($6, '')
            AND EXISTS (
              SELECT 1 FROM harvest_import_map AS m
               WHERE m.org_id = $1 AND m.harvest_entity_type = 'time_entry'::harvest_entity_type
                 AND m.horae_id = te.id AND m.correction_minutes IS NULL)
          ORDER BY te.id
          LIMIT 2",
        org_id,
        user_id,
        project_id,
        task_id,
        row.spent_date as chrono::NaiveDate,
        notes,
    )
    .fetch_all(&mut **sp)
    .await?;
    let id = match candidates[..] {
        [id] => id,
        [] => {
            return Err(RowFailure {
                uncorrected: true,
                ..refused(
                    row,
                    "no imported entry with the same person, project, task, date and notes \
                     to correct",
                )
            });
        }
        _ => {
            return Err(refused(
                row,
                "more than one imported entry has the same person, project, task, date and \
                 notes, so which one it corrects is unclear",
            ));
        }
    };
    let corrected = entry(sp, id)
        .await?
        .ok_or_else(|| refused(row, "the entry it corrects is gone"))?;
    let net = net(writable(corrected)?, Some(minutes.into()))?;
    write(sp, id, net).await?;
    sqlx::query!(
        "INSERT INTO harvest_import_map
           (org_id, harvest_entity_type, harvest_import_id, horae_id, harvest_updated_at,
            correction_minutes)
         VALUES ($1, 'time_entry'::harvest_entity_type, $2, $3, $4, $5)",
        org_id,
        hid,
        id,
        row.harvest_updated_at as Option<DateTime<Utc>>,
        minutes,
    )
    .execute(&mut **sp)
    .await?;
    // The import's own write: Harvest's next edit to either entry still applies.
    remember_version(sp, org_id, id).await?;
    Ok(EntryApplied::new(RowOutcome::Updated, None, None))
}

/// The corrected entry as its original's provenance last saw it.
#[derive(Clone, Copy)]
struct Corrected {
    minutes: i32,
    /// Open, or billed by the import alone (no invoice, or an imported one).
    import_owned: bool,
    unedited: bool,
    /// In a period submitted or approved in Horae.
    in_approval: bool,
}

async fn entry(sp: &mut Transaction<'_, Postgres>, id: Uuid) -> sqlx::Result<Option<Corrected>> {
    let found = sqlx::query!(
        r#"SELECT te.minutes,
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

    #[test]
    fn net_refuses_to_go_below_zero() {
        assert_eq!(net(360, Some(-360)).unwrap(), 0);
        assert_eq!(net(360, None).unwrap(), 360);
        assert_eq!(net(120, Some(-30)).unwrap(), 90);
        assert!(net(60, Some(-90)).is_err());
    }
}
