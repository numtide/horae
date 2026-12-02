//! Task and user assignments. A task assignment maps onto the project's task
//! (`project_tasks`). A user assignment is project membership (`assignments`,
//! with its own rate unless it uses the default rates) and the person's
//! budget on the project; an inactive one removes both, and the audit entry
//! lists what went with them, unless the membership holds cost rates or task
//! memberships only Horae has: then it stays, recorded as a `member`
//! difference for an administrator. Membership follows
//! Harvest because, while mirrored, Horae is read only: it only lets people
//! see the projects Harvest already gives them (decided 2026-12-01). The
//! project manager flag is a designation, access beyond the project, so it
//! never follows Harvest: a difference is recorded for an administrator and
//! counted as unsupported (spec 015).

use chrono::Utc;
use horae_core::importers::harvest::convert;
use sqlx::{Acquire, PgConnection};
use uuid::Uuid;

use crate::importers::harvest::ApiImportError;
use crate::models::harvest_mirror::{DifferenceKind, MirrorEntity, MirrorEntityCounts};

use super::super::api_source::{ApiProject, ApiTaskAssignment, ApiUserAssignment, decimal};
use super::super::resolve::RowFailure;
use super::catalog::finish_record;
use super::{Applied, Billing, Pass, Seen, cents, count, differences, known, remember};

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
        // A rate depends on how its project bills. Projects this pass did not
        // read are listed once, only when an assignment needs one.
        if records
            .iter()
            .any(|assignment| !self.projects.contains_key(&assignment.project.id))
        {
            for project in self.harvest.all::<ApiProject>("projects", None).await? {
                self.projects
                    .entry(project.id)
                    .or_insert_with(|| Billing::of(&project));
            }
        }
        for batch in records.chunks(BATCH) {
            let mut tx = super::super::begin_import_transaction(self.conn, self.org_id).await?;
            for assignment in batch {
                let billing = self.projects.get(&assignment.project.id);
                if billing.is_some_and(|billing| billing.bill_by.as_deref() == Some("People")) {
                    // Billed at each person's rate, which Horae has no column for.
                    counts.unsupported += 1;
                }
                let mut sp = tx.begin().await.map_err(anyhow::Error::from)?;
                let result = task_assignment(&mut sp, self.org_id, assignment, billing).await;
                finish_record(sp, &result).await?;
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
        let records: Vec<ApiUserAssignment> = self
            .harvest
            .all("user_assignments", self.since(entity))
            .await?;
        for batch in records.chunks(BATCH) {
            let mut tx = super::super::begin_import_transaction(self.conn, self.org_id).await?;
            let mut changes = Vec::new();
            for assignment in batch {
                let mut sp = tx.begin().await.map_err(anyhow::Error::from)?;
                let result = user_assignment(&mut sp, self.org_id, assignment).await;
                finish_record(sp, &result).await?;
                let result = result.map(|done| {
                    counts.unsupported += done.unsupported;
                    changes.extend(done.change);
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
        self.finish_step(counts, started).await?;
        Ok(())
    }
}

/// The rate a project's task bills at, as the import derives it: the
/// billable rate of the task's entries, which is the project's rate when the
/// project bills by project and the assignment's when it bills by task.
/// `None` keeps the rate Horae has: billing by person has no task rate, and
/// a project with no billing bills nothing.
///
/// shortcut: a project switched from project to task billing moves only the
/// project, so its tasks keep the project's rate until their assignments
/// change or a full pass reads them; read the project's task assignments in
/// the project step if parity (PR 7) finds it.
fn task_rate(
    billing: Option<&Billing>,
    assignment: &ApiTaskAssignment,
) -> Result<Option<Option<i64>>, RowFailure> {
    Ok(
        match billing.and_then(|billing| billing.bill_by.as_deref()) {
            Some("Project") => Some(cents(billing.and_then(|b| b.hourly_rate.as_ref()))?),
            Some("Tasks") => Some(cents(assignment.hourly_rate.as_ref())?),
            _ => None,
        },
    )
}

async fn task_assignment(
    conn: &mut PgConnection,
    org_id: Uuid,
    assignment: &ApiTaskAssignment,
    billing: Option<&Billing>,
) -> Result<Applied, RowFailure> {
    let Some(project) = known(conn, org_id, MirrorEntity::Project, assignment.project.id).await?
    else {
        return Ok(Applied::Deferred(
            MirrorEntity::Project,
            assignment.project.id,
        ));
    };
    let Some(task) = known(conn, org_id, MirrorEntity::Task, assignment.task.id).await? else {
        return Ok(Applied::Deferred(MirrorEntity::Task, assignment.task.id));
    };
    let current = sqlx::query!(
        "SELECT billable, rate_cents, active FROM project_tasks
          WHERE project_id = $1 AND task_id = $2",
        project.horae_id,
        task.horae_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    let rate = match task_rate(billing, assignment)? {
        Some(rate) => rate,
        None => current.as_ref().and_then(|current| current.rate_cents),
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
    Ok(applied)
}

/// Returns what the assignment did and how many of its fields Horae has no
/// place for.
async fn user_assignment(
    conn: &mut PgConnection,
    org_id: Uuid,
    assignment: &ApiUserAssignment,
) -> Result<UserAssignment, RowFailure> {
    let waits = |parent, id| UserAssignment {
        applied: Applied::Deferred(parent, id),
        unsupported: 0,
        change: None,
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
    let rate = if assignment.use_default_rates {
        None
    } else {
        cents(assignment.hourly_rate.as_ref())?
    };
    // Membership follows Harvest: while mirrored, Horae is read only, so it
    // only lets people see the projects Harvest already gives them.
    let membership = match (current_rate, assignment.is_active) {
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
    let kept = state.member.is_some() && !assignment.is_active && horae_only;
    differences::note(
        conn,
        org_id,
        (DifferenceKind::Member, assignment.id),
        (user_id, Some(project_id)),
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
    // A designation is access beyond the project: it stays Horae's.
    let manager = assignment.is_active && assignment.is_project_manager;
    let differs = manager != state.designated;
    differences::note(
        conn,
        org_id,
        (DifferenceKind::Manager, assignment.id),
        (user_id, Some(project_id)),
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
}
