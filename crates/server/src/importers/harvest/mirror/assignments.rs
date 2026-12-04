//! Task and user assignments. A task assignment maps onto the project's task
//! (`project_tasks`) on a project the import or the mirror created. A user
//! assignment is project membership (`assignments`, with its own rate, or
//! the person's default rate on a project billed by person; see
//! `billing.rs`) and the person's budget on the project. An inactive one
//! removes both (except, on a project billed by person, for a person with
//! time on it: harvest-parity D-021), and the audit entry
//! lists what went with them, unless the membership holds cost rates or task
//! memberships only Horae has: then it stays, recorded as a `member`
//! difference for an administrator. Membership follows
//! Harvest because, while mirrored, Horae is read only: it only lets people
//! see the projects Harvest already gives them (decided 2026-12-01). The
//! project manager flag follows Harvest on a project and a person the import
//! or the mirror created, designation and grants included (`managers.rs`,
//! decided 2026-12-03); elsewhere a difference is recorded for an
//! administrator.

use chrono::Utc;
use horae_core::importers::harvest::convert;
use sqlx::{Acquire, PgConnection};
use uuid::Uuid;

use crate::importers::harvest::ApiImportError;
use crate::models::harvest_mirror::{
    DifferenceKind, MirrorEntity, MirrorEntityCounts, MirrorPassReport,
};

use super::super::api_source::{
    ApiProject, ApiTaskAssignment, ApiUser, ApiUserAssignment, decimal,
};
use super::super::billing::{self, RateWrite, Skipped};
use super::super::managers;
use super::super::resolve::RowFailure;
use super::catalog::finish_record;
use super::{Applied, Billing, Pass, Seen, count, differences, known, remember};

/// How many assignments one transaction applies.
const BATCH: usize = 200;

impl Pass<'_> {
    pub(super) async fn task_assignments(&mut self) -> Result<(), ApiImportError> {
        let entity = MirrorEntity::TaskAssignment;
        let started = Utc::now();
        let mut counts = MirrorEntityCounts::new(entity);
        let records: Vec<ApiTaskAssignment> = self
            .harvest
            .all("task_assignments", self.since(entity))
            .await?;
        for batch in records.chunks(BATCH) {
            let mut tx = super::super::begin_import_transaction(self.conn, self.org_id).await?;
            for assignment in batch {
                let mut sp = tx.begin().await.map_err(anyhow::Error::from)?;
                let result = task_assignment(&mut sp, self.org_id, assignment).await;
                finish_record(sp, &result).await?;
                let result = result.map(|(applied, skipped)| {
                    let location = format!("task_assignment {}", assignment.id);
                    left_out(&mut self.report, entity, &location, skipped);
                    applied
                });
                let seen = Seen {
                    marks: &self.marks,
                    updated_at: assignment.updated_at,
                };
                count(
                    &mut self.report,
                    &mut counts,
                    &mut self.floor,
                    seen,
                    result,
                    || format!("task_assignment {}", assignment.id),
                );
            }
            tx.commit().await.map_err(anyhow::Error::from)?;
        }
        self.finish_step(counts, started).await?;
        Ok(())
    }

    pub(super) async fn user_assignments(&mut self) -> Result<(), ApiImportError> {
        let entity = MirrorEntity::UserAssignment;
        let started = Utc::now();
        let mut counts = MirrorEntityCounts::new(entity);
        let since = self.since(entity);
        let mut records: Vec<ApiUserAssignment> =
            self.harvest.all("user_assignments", since).await?;
        // A person's new default rate moves to the assignments that use it,
        // which Harvest does not mark as changed: a pass that read people
        // reads every assignment once more for theirs.
        let read_people: Vec<i64> = self.default_rates.keys().copied().collect();
        if since.is_some() && !read_people.is_empty() {
            let listed: std::collections::HashSet<i64> = records.iter().map(|a| a.id).collect();
            let all: Vec<ApiUserAssignment> = self.harvest.all("user_assignments", None).await?;
            records.extend(all.into_iter().filter(|assignment| {
                assignment.use_default_rates
                    && read_people.contains(&assignment.user.id)
                    && !listed.contains(&assignment.id)
            }));
        }
        self.know_billing(&records).await?;
        for batch in records.chunks(BATCH) {
            let mut tx = super::super::begin_import_transaction(self.conn, self.org_id).await?;
            let mut changes = Vec::new();
            for assignment in batch {
                let by_person = self
                    .projects
                    .get(&assignment.project.id)
                    .is_some_and(|billing| billing.bill_by.as_deref() == Some("People"));
                let default_rate = self
                    .default_rates
                    .get(&assignment.user.id)
                    .and_then(Option::as_ref);
                let mut sp = tx.begin().await.map_err(anyhow::Error::from)?;
                let result = user_assignment(
                    &mut sp,
                    self.org_id,
                    assignment,
                    by_person.then_some(default_rate),
                )
                .await;
                finish_record(sp, &result).await?;
                let result = result.map(|done| {
                    counts.unsupported += done.unsupported;
                    changes.extend(done.change);
                    let location = format!("user_assignment {}", assignment.id);
                    left_out(&mut self.report, entity, &location, done.skipped);
                    if let Some((project_id, user_id, rate)) = done.member_on_time {
                        self.cache.add_member_on_time(project_id, user_id, rate);
                    }
                    done.applied
                });
                let seen = Seen {
                    marks: &self.marks,
                    updated_at: assignment.updated_at,
                };
                count(
                    &mut self.report,
                    &mut counts,
                    &mut self.floor,
                    seen,
                    result,
                    || format!("user_assignment {}", assignment.id),
                );
            }
            // Membership is who may see a project: every change is audited,
            // with the batch that made it.
            if !changes.is_empty() {
                super::audit(
                    &mut tx,
                    self.org_id,
                    None,
                    "harvest_mirror.assignments_changed",
                    serde_json::json!({ "changes": changes }),
                )
                .await
                .map_err(anyhow::Error::from)?;
            }
            tx.commit().await.map_err(anyhow::Error::from)?;
        }
        // A full pass reads every assignment: a manager flag it does not see
        // belongs to one Harvest deleted, so that management ends. A
        // connection that sees only some assignments cannot tell.
        if since.is_none() && !self.report.limited_access {
            let seen: Vec<i64> = records.iter().map(|assignment| assignment.id).collect();
            let mut tx = super::super::begin_import_transaction(self.conn, self.org_id).await?;
            managers::end_unseen(&mut tx, self.org_id, &seen)
                .await
                .map_err(anyhow::Error::from)?;
            tx.commit().await.map_err(anyhow::Error::from)?;
        }
        self.finish_step(counts, started).await?;
        Ok(())
    }

    /// How each assignment's project bills and, where it bills by person,
    /// the default rate of each person whose assignment uses it. Projects
    /// and people this pass did not read are listed once, only when needed.
    async fn know_billing(
        &mut self,
        assignments: &[ApiUserAssignment],
    ) -> Result<(), ApiImportError> {
        if assignments
            .iter()
            .any(|assignment| !self.projects.contains_key(&assignment.project.id))
        {
            for project in self.harvest.all::<ApiProject>("projects", None).await? {
                self.projects
                    .entry(project.id)
                    .or_insert_with(|| Billing::of(&project));
            }
        }
        let needs_rate = |assignment: &&ApiUserAssignment| {
            assignment.use_default_rates
                && self
                    .projects
                    .get(&assignment.project.id)
                    .is_some_and(|billing| billing.bill_by.as_deref() == Some("People"))
                && !self.default_rates.contains_key(&assignment.user.id)
        };
        if assignments.iter().any(|assignment| needs_rate(&assignment)) {
            for user in self.harvest.all::<ApiUser>("users", None).await? {
                self.default_rates
                    .entry(user.id)
                    .or_insert(user.default_hourly_rate);
            }
        }
        Ok(())
    }
}

/// Reports the values a record left out, as the import does, without
/// failing the record.
fn left_out(
    report: &mut MirrorPassReport,
    entity: MirrorEntity,
    location: &str,
    skipped: Vec<Skipped>,
) {
    for Skipped { field, reason } in skipped {
        super::error(report, entity, format!("{location} {field}"), reason);
    }
}

/// A project's task bills at its assignment's rate, whatever the project's
/// rate mode, as on import (`billing::link_task`): the mode decides which
/// rate applies. Only on a project the import or the mirror created; a Horae
/// project they matched keeps its own task rates and billability.
async fn task_assignment(
    conn: &mut PgConnection,
    org_id: Uuid,
    assignment: &ApiTaskAssignment,
) -> Result<(Applied, Vec<Skipped>), RowFailure> {
    let mut skipped = Vec::new();
    let Some(project) = known(conn, org_id, MirrorEntity::Project, assignment.project.id).await?
    else {
        let waits = Applied::Deferred(MirrorEntity::Project, assignment.project.id);
        return Ok((waits, skipped));
    };
    let Some(task) = known(conn, org_id, MirrorEntity::Task, assignment.task.id).await? else {
        let waits = Applied::Deferred(MirrorEntity::Task, assignment.task.id);
        return Ok((waits, skipped));
    };
    if !billing::created_by_import(conn, org_id, project.horae_id).await? {
        remember(
            conn,
            org_id,
            MirrorEntity::TaskAssignment,
            assignment.id,
            project.horae_id,
            assignment.updated_at,
        )
        .await?;
        return Ok((Applied::Skipped, skipped));
    }
    let current = sqlx::query!(
        "SELECT billable, rate_cents, active FROM project_tasks
          WHERE project_id = $1 AND task_id = $2",
        project.horae_id,
        task.horae_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    let rate = match RateWrite::of("hourly_rate", assignment.hourly_rate.as_ref(), &mut skipped) {
        RateWrite::Set(rate) => rate,
        RateWrite::Keep => current.as_ref().and_then(|current| current.rate_cents),
    };
    let wanted = (
        assignment.billable.unwrap_or(false),
        rate,
        assignment.is_active,
    );
    let applied = match &current {
        Some(current) if (current.billable, current.rate_cents, current.active) == wanted => {
            Applied::Skipped
        }
        _ => {
            sqlx::query!(
                "INSERT INTO project_tasks (project_id, task_id, billable, rate_cents, active)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (project_id, task_id) DO UPDATE
                    SET billable = EXCLUDED.billable, rate_cents = EXCLUDED.rate_cents,
                        active = EXCLUDED.active",
                project.horae_id,
                task.horae_id,
                assignment.billable,
                rate,
                assignment.is_active,
            )
            .execute(&mut *conn)
            .await?;
            if current.is_some() {
                Applied::Updated
            } else {
                Applied::Created
            }
        }
    };
    remember(
        conn,
        org_id,
        MirrorEntity::TaskAssignment,
        assignment.id,
        project.horae_id,
        assignment.updated_at,
    )
    .await?;
    Ok((applied, skipped))
}

/// Returns what the assignment did and how many of its fields Horae has no
/// place for. `by_person` is `Some` when Harvest bills the project by person,
/// with the person's default rate.
///
/// On a project billed by person that the import or the mirror created
/// (harvest-parity D-021), an assignment that uses the default rates carries
/// the person's default rate, and a person whose assignment Harvest made
/// inactive but who has time on the project keeps the membership at its
/// rate, since Harvest still prices that time. Without time the membership
/// goes, as anywhere else, and the run's entries add it back if they bring
/// the person's time.
async fn user_assignment(
    conn: &mut PgConnection,
    org_id: Uuid,
    assignment: &ApiUserAssignment,
    by_person: Option<Option<&serde_json::Number>>,
) -> Result<UserAssignment, RowFailure> {
    let waits = |parent, id| UserAssignment {
        applied: Applied::Deferred(parent, id),
        unsupported: 0,
        change: None,
        skipped: Vec::new(),
        member_on_time: None,
    };
    let Some(project) = known(conn, org_id, MirrorEntity::Project, assignment.project.id).await?
    else {
        return Ok(waits(MirrorEntity::Project, assignment.project.id));
    };
    let Some(person) = known(conn, org_id, MirrorEntity::Person, assignment.user.id).await? else {
        return Ok(waits(MirrorEntity::Person, assignment.user.id));
    };
    let (project_id, user_id) = (project.horae_id, person.horae_id);
    let state = sqlx::query!(
        r#"SELECT
             (SELECT jsonb_build_object('rate', rate_cents) FROM assignments
               WHERE project_id = $2 AND user_id = $3) AS member,
             EXISTS(SELECT 1 FROM project_management_assignments
                     WHERE org_id = $1 AND project_id = $2 AND manager_id = $3) AS "designated!",
             (SELECT budget_minutes FROM project_member_budgets
               WHERE project_id = $2 AND user_id = $3) AS budget,
             (SELECT count(*) FROM project_member_costs
               WHERE project_id = $2 AND user_id = $3) AS "costs!",
             (SELECT count(*) FROM project_task_members
               WHERE project_id = $2 AND user_id = $3) AS "task_members!""#,
        org_id,
        project_id,
        user_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    // Removing a membership deletes, with it, cost rates and task
    // memberships only Horae has: those stay until an administrator decides.
    let horae_only = state.costs + state.task_members > 0;
    let current_rate = state.member.as_ref().map(|member| member["rate"].as_i64());
    let by_person = match by_person {
        Some(default_rate) if billing::created_by_import(conn, org_id, project_id).await? => {
            Some(default_rate)
        }
        _ => None,
    };
    let mut skipped = Vec::new();
    let rate = match billing::assignment_rate(
        assignment,
        by_person.flatten(),
        by_person.is_some(),
        &mut skipped,
    ) {
        RateWrite::Set(rate) => rate,
        RateWrite::Keep => current_rate.flatten(),
    };
    let held_by_time = !assignment.is_active
        && by_person.is_some()
        && billing::has_time(conn, project_id, user_id).await?;
    let member_on_time = (!assignment.is_active && by_person.is_some() && !held_by_time)
        .then_some((project_id, user_id, rate));
    // Membership follows Harvest: while mirrored, Horae is read only, so it
    // only lets people see the projects Harvest already gives them.
    let active = assignment.is_active || held_by_time;
    let membership = match (current_rate, active) {
        (None, true) => {
            sqlx::query!(
                "INSERT INTO assignments (id, project_id, user_id, rate_cents) VALUES ($1, $2, $3, $4)",
                Uuid::now_v7(),
                project_id,
                user_id,
                rate,
            )
            .execute(&mut *conn)
            .await?;
            Some(Membership::Added)
        }
        (Some(current), true) if current != rate => {
            sqlx::query!(
                "UPDATE assignments SET rate_cents = $3 WHERE project_id = $1 AND user_id = $2",
                project_id,
                user_id,
                rate,
            )
            .execute(&mut *conn)
            .await?;
            Some(Membership::Rerated)
        }
        (Some(_), false) if !horae_only => {
            // The person's budget on the project goes with it.
            sqlx::query!(
                "DELETE FROM assignments WHERE project_id = $1 AND user_id = $2",
                project_id,
                user_id,
            )
            .execute(&mut *conn)
            .await?;
            Some(Membership::Removed)
        }
        _ => None,
    };
    let kept = state.member.is_some() && !active && horae_only;
    differences::note(
        conn,
        org_id,
        (DifferenceKind::Member, assignment.id),
        (Some(user_id), Some(project_id)),
        kept.then(|| {
            let held = format!(
                "true ({} cost rates, {} task memberships)",
                state.costs, state.task_members
            );
            ("false".to_owned(), held)
        }),
    )
    .await?;
    let budget = match (&assignment.budget, assignment.is_active) {
        (Some(hours), true) => Some(convert::hours_to_minutes(&decimal(hours))?),
        _ => None,
    };
    let current = match membership {
        Some(Membership::Removed) => None,
        _ => state.budget,
    };
    let budget_applied = match (current, budget) {
        (current, wanted) if current == wanted => Applied::Skipped,
        (_, None) => {
            sqlx::query!(
                "DELETE FROM project_member_budgets WHERE project_id = $1 AND user_id = $2",
                project_id,
                user_id,
            )
            .execute(&mut *conn)
            .await?;
            Applied::Updated
        }
        (current, Some(minutes)) => {
            sqlx::query!(
                "INSERT INTO project_member_budgets (id, org_id, project_id, user_id, budget_minutes)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (project_id, user_id) DO UPDATE SET budget_minutes = EXCLUDED.budget_minutes",
                Uuid::now_v7(),
                org_id,
                project_id,
                user_id,
                minutes,
            )
            .execute(&mut *conn)
            .await?;
            if current.is_some() {
                Applied::Updated
            } else {
                Applied::Created
            }
        }
    };
    // On a project and a person the import or the mirror created, the flag
    // follows Harvest (managers.rs); elsewhere it stays Horae's, recorded as
    // a difference.
    let manager = assignment.is_active && assignment.is_project_manager;
    let follows = managers::follows(conn, org_id, project_id, user_id).await?;
    if follows {
        managers::record(conn, org_id, assignment.id, (project_id, user_id), manager).await?;
    }
    let differs = !follows && manager != state.designated;
    differences::note(
        conn,
        org_id,
        (DifferenceKind::Manager, assignment.id),
        (Some(user_id), Some(project_id)),
        differs.then(|| (manager.to_string(), state.designated.to_string())),
    )
    .await?;
    let applied = match (membership, budget_applied) {
        (Some(Membership::Added), _) => Applied::Created,
        (Some(_), _) | (None, Applied::Updated | Applied::Created) => Applied::Updated,
        (None, applied) => applied,
    };
    remember(
        conn,
        org_id,
        MirrorEntity::UserAssignment,
        assignment.id,
        project_id,
        assignment.updated_at,
    )
    .await?;
    let change = membership.map(|change| {
        let mut entry = serde_json::json!({
            "change": change,
            "project_id": project_id,
            "user_id": user_id,
        });
        if matches!(change, Membership::Removed) {
            // What the removal took with it.
            entry["budget_minutes"] = state.budget.into();
        }
        entry
    });
    Ok(UserAssignment {
        applied,
        unsupported: u64::from(differs) + u64::from(kept),
        change,
        skipped,
        member_on_time,
    })
}

/// What a user assignment did to the person's membership of the project.
#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Membership {
    Added,
    Rerated,
    Removed,
}

struct UserAssignment {
    applied: Applied,
    /// Fields Horae has no place to write from Harvest, or does not write.
    unsupported: u64,
    /// The membership change, as the audit entry lists it.
    change: Option<serde_json::Value>,
    /// Rates Horae could not keep, reported without failing the record.
    skipped: Vec<Skipped>,
    /// The membership the run's entries add if they bring the person's time
    /// on the project: project, person and rate.
    member_on_time: Option<(Uuid, Uuid, Option<i64>)>,
}
