//! Task and user assignments. A task assignment maps onto the project's task
//! (`project_tasks`). A user assignment is project membership, which in
//! Horae (`assignments`) decides who may track time on the project, and its
//! project manager flag is a designation: the mirror never grants or removes
//! access (spec 015), so both are compared and a difference is recorded for
//! an administrator, counted as unsupported. The assignment's budget is kept
//! for a person Horae assigns; its own rate is counted as unsupported.

use chrono::Utc;
use horae_core::importers::harvest::convert;
use sqlx::{Acquire, PgConnection};
use uuid::Uuid;

use crate::importers::harvest::ApiImportError;
use crate::models::harvest_mirror::{DifferenceKind, MirrorEntity, MirrorEntityCounts};

use super::super::api_source::{ApiProject, ApiTaskAssignment, ApiUserAssignment, decimal};
use super::super::resolve::RowFailure;
use super::catalog::finish_record;
use super::{Applied, Billing, Pass, cents, count, differences, known, remember};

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
                count(&mut self.report, &mut counts, result, || {
                    format!("task_assignment {}", assignment.id)
                });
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
            for assignment in batch {
                let mut sp = tx.begin().await.map_err(anyhow::Error::from)?;
                let result = user_assignment(&mut sp, self.org_id, assignment).await;
                finish_record(sp, &result).await?;
                let result = result.map(|(applied, unsupported)| {
                    counts.unsupported += unsupported;
                    applied
                });
                count(&mut self.report, &mut counts, result, || {
                    format!("user_assignment {}", assignment.id)
                });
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
    let (Some(project), Some(task)) = (
        known(conn, org_id, MirrorEntity::Project, assignment.project.id).await?,
        known(conn, org_id, MirrorEntity::Task, assignment.task.id).await?,
    ) else {
        return Ok(Applied::Deferred);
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
    let wanted = (assignment.billable, rate, assignment.is_active);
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
) -> Result<(Applied, u64), RowFailure> {
    let (Some(project), Some(person)) = (
        known(conn, org_id, MirrorEntity::Project, assignment.project.id).await?,
        known(conn, org_id, MirrorEntity::Person, assignment.user.id).await?,
    ) else {
        return Ok((Applied::Deferred, 0));
    };
    let (project_id, user_id) = (project.horae_id, person.horae_id);
    let state = sqlx::query!(
        r#"SELECT
             EXISTS(SELECT 1 FROM assignments WHERE project_id = $2 AND user_id = $3) AS "member!",
             EXISTS(SELECT 1 FROM project_management_assignments
                     WHERE org_id = $1 AND project_id = $2 AND manager_id = $3) AS "designated!",
             (SELECT budget_minutes FROM project_member_budgets
               WHERE project_id = $2 AND user_id = $3) AS budget"#,
        org_id,
        project_id,
        user_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    // Membership decides who may track time on the project, so it never
    // follows Harvest: a budget is kept only for a person Horae assigns.
    let budget = match (&assignment.budget, assignment.is_active && state.member) {
        (Some(hours), true) => Some(convert::hours_to_minutes(&decimal(hours))?),
        _ => None,
    };
    let current = state.budget;
    let applied = match (current, budget) {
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
    let mut unsupported = 0;
    let manager = assignment.is_active && assignment.is_project_manager;
    for (kind, harvest, horae) in [
        (DifferenceKind::Member, assignment.is_active, state.member),
        (DifferenceKind::Manager, manager, state.designated),
    ] {
        unsupported += u64::from(harvest != horae);
        differences::note(
            conn,
            org_id,
            (kind, assignment.id),
            (user_id, Some(project_id)),
            (harvest != horae).then(|| (harvest.to_string(), horae.to_string())),
        )
        .await?;
    }
    unsupported += u64::from(!assignment.use_default_rates && assignment.hourly_rate.is_some());
    remember(
        conn,
        org_id,
        MirrorEntity::UserAssignment,
        assignment.id,
        project_id,
        assignment.updated_at,
    )
    .await?;
    Ok((applied, unsupported))
}
