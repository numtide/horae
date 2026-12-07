//! Shadow operations (spec 027, US10, research R-12): before the time entry
//! step applies a page, each entry is replayed through the Timesheet's own
//! operation as the entry's person, in a [`ReplayTx`](crate::ops::ReplayTx)
//! that always rolls back. What Horae would have done is compared with what
//! Harvest stored and kept in `harvest_operation_replays`, for the next
//! parity run's operations layer. Harvest's version is then applied as
//! before.

use chrono::NaiveDate;
use horae_core::parity::{FieldDiff, OperationPattern, Rule, diff_fields};
use sqlx::PgPool;
use uuid::Uuid;

use crate::models::harvest_mirror::ReplayCounts;
use crate::models::scoped_time::{TimesheetCommand, TimesheetEntryInput, TimesheetWriteContext};
use crate::ops::{self, Caller, OpError, ReplayAccount};

use super::super::api_source::ApiTimeEntry;

/// Replays per pass; the rest of the pass's entries are counted, not
/// replayed, so a full pass costs what an incremental one does.
pub(super) const CAP: u64 = 500;

/// One replay's result.
#[derive(Debug, PartialEq)]
enum Outcome {
    Equal,
    Different(Vec<FieldDiff>),
    Refused { rule: Option<Rule>, code: String },
    Skipped(&'static str),
}

/// The Horae records an entry maps to.
struct Mapped {
    person: Option<Uuid>,
    project: Option<Uuid>,
    task: Option<Uuid>,
    entry: Option<Uuid>,
    account: Account,
}

/// The person's account, as the replay treats it (research R-12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Account {
    Active,
    /// Created by the import, never activated, and active in Harvest: active
    /// for the replay only.
    NeverActivated,
    /// Deactivated in Horae, or created there inactive.
    InactiveInHorae,
    /// Never activated, and Harvest does not have them active either: the
    /// mirror records Harvest's flag only where it differs from Horae's.
    InactiveInHarvest,
}

impl Account {
    fn of(
        active: bool,
        ever_activated: bool,
        import_created: bool,
        active_in_harvest: bool,
    ) -> Self {
        match (active, ever_activated, import_created, active_in_harvest) {
            (true, ..) => Self::Active,
            (false, true, ..) | (false, false, false, _) => Self::InactiveInHorae,
            (false, false, true, true) => Self::NeverActivated,
            (false, false, true, false) => Self::InactiveInHarvest,
        }
    }
}

/// An entry's fields the time operation edits.
struct Editable {
    project: Uuid,
    task: Uuid,
    date: NaiveDate,
    minutes: i32,
    billable: bool,
    notes: Option<String>,
}

impl Editable {
    fn diff(&self, horae: &Self) -> Vec<FieldDiff> {
        diff_fields([
            (
                "project",
                self.project.to_string(),
                horae.project.to_string(),
            ),
            ("task", self.task.to_string(), horae.task.to_string()),
            ("date", self.date.to_string(), horae.date.to_string()),
            (
                "minutes",
                self.minutes.to_string(),
                horae.minutes.to_string(),
            ),
            (
                "billable",
                self.billable.to_string(),
                horae.billable.to_string(),
            ),
            ("notes", trimmed(&self.notes), trimmed(&horae.notes)),
        ])
    }
}

fn trimmed(notes: &Option<String>) -> String {
    notes.as_deref().unwrap_or_default().trim().to_owned()
}

/// Replays `entries`, the page the step is about to apply, and stores each
/// outcome. `counts` carries the pass's tally, and with it the cap.
pub(super) async fn page(
    pool: &PgPool,
    org_id: Uuid,
    pass_job_id: Option<Uuid>,
    entries: &[&ApiTimeEntry],
    counts: &mut ReplayCounts,
) -> anyhow::Result<()> {
    for entry in entries {
        // Skips cost a read or two, so only replays that ran count.
        if counts.ran() >= CAP {
            counts.not_replayed += 1;
            continue;
        }
        // The replay only observes: its failure must not stop the pass that
        // applies Harvest's data, and it raises no finding.
        if let Err(error) = replay_one(pool, org_id, pass_job_id, entry, counts).await {
            tracing::warn!(%error, harvest_id = entry.id, "Replaying a Harvest time entry failed");
            counts.errored += 1;
        }
    }
    Ok(())
}

async fn replay_one(
    pool: &PgPool,
    org_id: Uuid,
    pass_job_id: Option<Uuid>,
    entry: &ApiTimeEntry,
    counts: &mut ReplayCounts,
) -> anyhow::Result<()> {
    let mapped = mapped(pool, org_id, entry).await?;
    let action = if mapped.entry.is_some() {
        "update"
    } else {
        "create"
    };
    let outcome = replay(pool, org_id, entry, &mapped).await?;
    let tally = match &outcome {
        Outcome::Equal => &mut counts.equal,
        Outcome::Different(_) => &mut counts.different,
        Outcome::Refused { .. } => &mut counts.refused,
        Outcome::Skipped(_) => &mut counts.skipped,
    };
    let treated_as_active =
        mapped.account == Account::NeverActivated && !matches!(outcome, Outcome::Skipped(_));
    let replayed = Replayed {
        harvest_id: entry.id,
        action,
        treated_as_active,
    };
    store(pool, org_id, pass_job_id, &mapped, replayed, outcome).await?;
    *tally += 1;
    Ok(())
}

async fn mapped(pool: &PgPool, org_id: Uuid, entry: &ApiTimeEntry) -> sqlx::Result<Mapped> {
    let row = sqlx::query!(
        r#"SELECT
             (SELECT horae_id FROM harvest_import_map WHERE org_id = $1
                 AND harvest_entity_type = 'person' AND harvest_import_id = $2) AS "person?",
             (SELECT horae_id FROM harvest_import_map WHERE org_id = $1
                 AND harvest_entity_type = 'project' AND harvest_import_id = $3) AS "project?",
             (SELECT horae_id FROM harvest_import_map WHERE org_id = $1
                 AND harvest_entity_type = 'task' AND harvest_import_id = $4) AS "task?",
             (SELECT m.horae_id FROM harvest_import_map m
                 JOIN time_entries te ON te.id = m.horae_id AND te.org_id = m.org_id
               WHERE m.org_id = $1 AND m.harvest_entity_type = 'time_entry'
                 AND m.harvest_import_id = $5) AS "entry?",
             u.active AS "active?", u.activated_at IS NOT NULL AS "ever_activated?",
             -- The import inserts the person and the map row at one now().
             pm.created_at = u.created_at AS "import_created?",
             -- Harvest's flag as a run last read it; before any run recorded
             -- it, the difference the mirror keeps where it disagrees.
             COALESCE(pm.harvest_active,
                      EXISTS (SELECT 1 FROM harvest_mirror_differences d
                               WHERE d.org_id = $1 AND d.kind = 'active' AND d.harvest_id = $2
                                 AND d.harvest_value = 'true')) AS "active_in_harvest!"
           FROM (SELECT 1) one
           LEFT JOIN harvest_import_map pm ON pm.org_id = $1
                AND pm.harvest_entity_type = 'person' AND pm.harvest_import_id = $2
           LEFT JOIN users u ON u.id = pm.horae_id AND u.org_id = $1"#,
        org_id,
        entry.user.id,
        entry.project.id,
        entry.task.id,
        entry.id,
    )
    .fetch_one(pool)
    .await?;
    Ok(Mapped {
        // A person whose Horae account is gone has no one to replay as.
        person: row.person.filter(|_| row.active.is_some()),
        project: row.project,
        task: row.task,
        entry: row.entry,
        account: Account::of(
            row.active.unwrap_or(false),
            row.ever_activated.unwrap_or(false),
            row.import_created.unwrap_or(false),
            row.active_in_harvest,
        ),
    })
}

async fn replay(
    pool: &PgPool,
    org_id: Uuid,
    entry: &ApiTimeEntry,
    mapped: &Mapped,
) -> anyhow::Result<Outcome> {
    let (Some(person), Some(project), Some(task)) = (mapped.person, mapped.project, mapped.task)
    else {
        return Ok(Outcome::Skipped("no Horae person, project or task"));
    };
    let decimal = crate::importers::harvest::decimal(&entry.hours);
    let Some(minutes) = horae_core::importers::harvest::convert::hours_to_minutes(&decimal)
        .ok()
        .and_then(|minutes| i32::try_from(minutes).ok())
    else {
        return Ok(Outcome::Skipped("hours unreadable"));
    };
    let harvest = Editable {
        project,
        task,
        date: entry.spent_date,
        minutes,
        billable: entry.billable,
        notes: entry.notes.clone(),
    };
    if let Some(id) = mapped.entry
        && current(pool, org_id, id)
            .await?
            .is_some_and(|current| harvest.diff(&current).is_empty())
    {
        return Ok(Outcome::Skipped("nothing the operation edits changed"));
    }
    let account = match mapped.account {
        Account::Active => ReplayAccount::AsStored,
        Account::NeverActivated => ReplayAccount::TreatNeverActivatedAsActive,
        Account::InactiveInHorae => return Ok(Outcome::Skipped("person inactive in Horae")),
        Account::InactiveInHarvest => return Ok(Outcome::Skipped("person inactive in Harvest")),
    };
    let caller = Caller::session(org_id, person);
    let mut saved = attempt(pool, caller, account, mapped.entry, &harvest).await?;
    if saved.as_ref().is_err_and(transient) {
        saved = attempt(pool, caller, account, mapped.entry, &harvest).await?;
    }
    Ok(match saved {
        Err(error) if transient(&error) => anyhow::bail!("failed twice: {error}"),
        Err(error) => outcome_of(&error),
        Ok(saved) => {
            let fields = harvest.diff(&saved);
            if fields.is_empty() {
                Outcome::Equal
            } else {
                Outcome::Different(fields)
            }
        }
    })
}

/// Runs the operation once in a [`ReplayTx`](ops::ReplayTx), and returns what
/// it saved or why it refused.
async fn attempt(
    pool: &PgPool,
    caller: Caller,
    account: ReplayAccount,
    entry: Option<Uuid>,
    harvest: &Editable,
) -> anyhow::Result<Result<Editable, OpError>> {
    let mut replay = match ops::begin_replay(pool, caller, account).await {
        Ok(replay) => replay,
        Err(error) => return Ok(Err(error)),
    };
    let (tx, actor) = replay.parts();
    let context = TimesheetWriteContext {
        expected_requester: actor.requester(),
        subject_id: caller.user_id,
    };
    let result = match entry {
        None => {
            let command = TimesheetCommand::Create {
                entry: TimesheetEntryInput {
                    project_id: harvest.project,
                    task_id: harvest.task,
                    spent_date: harvest.date,
                    minutes: harvest.minutes,
                    notes: harvest.notes.clone(),
                    billable: harvest.billable,
                    start_minute: None,
                },
            };
            ops::time::apply(tx, actor, &context, command).await
        }
        Some(id) => {
            let patch = ops::time::EntryPatch {
                project_id: Some(harvest.project),
                task_id: Some(harvest.task),
                spent_date: Some(harvest.date),
                minutes: Some(harvest.minutes),
                notes: Some(harvest.notes.clone()),
                billable: Some(harvest.billable),
                start_minute: None,
            };
            ops::time::patch(tx, actor, &context, id, patch).await
        }
    };
    // Never committed: the replay's rows and events go with it.
    replay.finish().await;
    let done = match result {
        Ok(done) => done,
        Err(error) => return Ok(Err(error)),
    };
    let Some(saved) = done.value.entry else {
        anyhow::bail!("the replayed operation returned no entry");
    };
    Ok(Ok(Editable {
        project: saved.project_id,
        task: saved.task_id,
        date: saved.spent_date,
        minutes: saved.minutes,
        billable: saved.billable,
        notes: saved.notes,
    }))
}

/// A lost connection, a timeout or a lost race: the same replay can succeed
/// again, so it says nothing about Horae's rules.
fn transient(error: &OpError) -> bool {
    match error.kind() {
        OpError::Internal(_) => true,
        OpError::Conflict(message) => message == ops::LOST_RACE,
        _ => false,
    }
}

async fn current(pool: &PgPool, org_id: Uuid, id: Uuid) -> sqlx::Result<Option<Editable>> {
    sqlx::query_as!(
        Editable,
        r#"SELECT project_id AS project, task_id AS task,
                  spent_date AS "date: NaiveDate", minutes, billable, notes
             FROM time_entries WHERE id = $1 AND org_id = $2"#,
        id,
        org_id,
    )
    .fetch_optional(pool)
    .await
}

/// A refusal with its known class, if one explains it (contracts/parity.md,
/// Operations layer). The owner's `Forbidden` stays unexplained: every
/// profile grants writing one's own time, so it means broken permission state.
fn outcome_of(error: &OpError) -> Outcome {
    let (kind, rule) = match error.kind() {
        // Deactivated or gone between the read and the replay.
        OpError::Unauthenticated(_) => return Outcome::Skipped("person not active at replay"),
        OpError::Forbidden(_) => ("forbidden", None),
        OpError::Conflict(message) => (
            "conflict",
            (message == ops::time::APPROVAL_COVERAGE).then_some(Rule::ApprovalLock),
        ),
        OpError::NotFound(_) => ("not_found", None),
        OpError::Invalid { .. } => ("invalid", None),
        OpError::Internal(_) | OpError::Detailed { .. } => ("internal", None),
    };
    Outcome::Refused {
        rule,
        code: format!("{kind}: {}", error.kind()),
    }
}

/// Which replay a stored outcome belongs to.
struct Replayed {
    harvest_id: i64,
    action: &'static str,
    treated_as_active: bool,
}

async fn store(
    pool: &PgPool,
    org_id: Uuid,
    pass_job_id: Option<Uuid>,
    mapped: &Mapped,
    replayed: Replayed,
    outcome: Outcome,
) -> anyhow::Result<()> {
    let Replayed {
        harvest_id,
        action,
        treated_as_active,
    } = replayed;
    let (name, rule, code, fields) = match outcome {
        Outcome::Equal => ("equal", None, None, Vec::new()),
        Outcome::Different(fields) => ("different", None, None, fields),
        Outcome::Refused { rule, code } => {
            let fields = vec![FieldDiff::new("outcome", "accepted", &code)];
            ("refused", rule, Some(code), fields)
        }
        Outcome::Skipped(reason) => ("skipped", None, Some(reason.to_owned()), Vec::new()),
    };
    // A refusal's pattern is its code; its single field only repeats it.
    let pattern_fields: &[FieldDiff] = if name == "refused" { &[] } else { &fields };
    let pattern = OperationPattern {
        action,
        outcome: name,
        rule,
        code: code.as_deref(),
        fields: pattern_fields,
        treated_as_active,
    }
    .fingerprint();
    sqlx::query!(
        "INSERT INTO harvest_operation_replays
           (id, org_id, pass_job_id, action, outcome, rule, code, harvest_id, horae_id,
            person_id, fields, pattern, treated_as_active)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        Uuid::now_v7(),
        org_id,
        pass_job_id,
        action,
        name,
        rule.map(Rule::as_str),
        code,
        harvest_id,
        mapped.entry,
        mapped.person,
        serde_json::to_value(&fields)?,
        pattern.as_slice(),
        treated_as_active,
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_imported_never_activated_person_active_in_harvest_is_treated_as_active() {
        assert_eq!(Account::of(true, false, false, false), Account::Active);
        assert_eq!(
            Account::of(false, false, true, true),
            Account::NeverActivated
        );
        assert_eq!(
            Account::of(false, true, true, true),
            Account::InactiveInHorae
        );
        // Created inactive in Horae, then matched by the import.
        assert_eq!(
            Account::of(false, false, false, true),
            Account::InactiveInHorae
        );
        assert_eq!(
            Account::of(false, false, true, false),
            Account::InactiveInHarvest
        );
    }

    #[test]
    fn the_owners_permission_refusal_stays_unexplained() {
        assert_eq!(
            outcome_of(&OpError::forbidden("No")),
            Outcome::Refused {
                rule: None,
                code: "forbidden: No".into(),
            }
        );
        assert_eq!(
            outcome_of(&OpError::unauthenticated()),
            Outcome::Skipped("person not active at replay")
        );
    }

    #[test]
    fn only_lost_races_and_storage_failures_are_transient() {
        assert!(transient(&OpError::Internal("Down".into())));
        assert!(transient(&OpError::conflict(ops::LOST_RACE)));
        assert!(!transient(&OpError::conflict(ops::time::APPROVAL_COVERAGE)));
        assert!(!transient(&OpError::forbidden("No")));
    }

    #[test]
    fn only_the_coverage_conflict_is_an_approval_lock() {
        assert_eq!(
            outcome_of(&OpError::conflict(ops::time::APPROVAL_COVERAGE)),
            Outcome::Refused {
                rule: Some(Rule::ApprovalLock),
                code: format!("conflict: {}", ops::time::APPROVAL_COVERAGE),
            }
        );
        assert_eq!(
            outcome_of(&OpError::conflict("Daily hours cannot exceed 240.")),
            Outcome::Refused {
                rule: None,
                code: "conflict: Daily hours cannot exceed 240.".into(),
            }
        );
    }
}
