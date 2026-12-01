//! How Harvest prices time, carried into Horae: a project's billing mode and
//! rate, people's default and cost rates, and the rate of each person's
//! assignment to a project. Shared by the import and the mirror.
//!
//! | Harvest `bill_by` | `project_settings.rate_mode` | `projects.rate_cents` |
//! |-------------------|------------------------------|-----------------------|
//! | `Project`         | `project`                    | `hourly_rate`         |
//! | `Tasks`           | `task`                       | unchanged             |
//! | `People`          | `person`                     | unchanged             |
//! | `none`            | `project`                    | none                  |
//!
//! `none` is Harvest's "no billable rate": the hours stay billable and carry
//! no amount. Horae's project mode with no project rate prices them at zero;
//! the task and person modes would fall back to the client's default rate.

use horae_core::importers::harvest::convert;
use sqlx::PgConnection;
use uuid::Uuid;

use super::api_source::{ApiUserAssignment, decimal};
use super::resolve::RowFailure;

/// A project's rate mode and, in project mode, its rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectBilling {
    pub rate_mode: &'static str,
    /// Written only in project mode, where it is the rate (or none).
    pub rate_cents: Option<i64>,
}

impl ProjectBilling {
    /// What a Harvest project's `bill_by` and `hourly_rate` mean in Horae, or
    /// `None` when the record does not say how it bills.
    pub fn of(
        bill_by: Option<&str>,
        hourly_rate: Option<&serde_json::Number>,
    ) -> Result<Option<Self>, RowFailure> {
        let Some(bill_by) = bill_by else {
            return Ok(None);
        };
        Ok(Some(match bill_by {
            "Project" => Self {
                rate_mode: "project",
                rate_cents: rate(hourly_rate)?,
            },
            "Tasks" => Self {
                rate_mode: "task",
                rate_cents: None,
            },
            "People" => Self {
                rate_mode: "person",
                rate_cents: None,
            },
            "none" => Self {
                rate_mode: "project",
                rate_cents: None,
            },
            other => {
                return Err(RowFailure::new(format!(
                    "unknown Harvest billing method {other:?}"
                )));
            }
        }))
    }
}

/// An optional Harvest rate in hundredths, exactly.
pub fn rate(value: Option<&serde_json::Number>) -> Result<Option<i64>, RowFailure> {
    Ok(value
        .map(|value| convert::rate_exact(&decimal(value)))
        .transpose()?)
}

/// Gives the project the rate mode (and, in project mode, the rate) Harvest
/// bills it with. A project without settings gets them, owned by the
/// organization's first administrator, with the defaults that keep what a
/// project without settings shows: members see its reports, and an hours
/// budget counts non-billable time. A project with settings keeps all of them
/// but the rate mode.
pub async fn apply_project_billing(
    conn: &mut PgConnection,
    org_id: Uuid,
    project_id: Uuid,
    billing: ProjectBilling,
) -> Result<(), RowFailure> {
    let written = sqlx::query!(
        "WITH owner AS (
           SELECT u.id FROM users u
           JOIN person_permission_states s ON s.org_id = u.org_id AND s.user_id = u.id
           WHERE u.org_id = $1 AND s.is_administrator
           ORDER BY u.active DESC, u.created_at, u.id LIMIT 1
         )
         INSERT INTO project_settings
           (id, org_id, project_id, creator_id, rate_mode, report_visibility, include_nonbillable)
         SELECT $2, $1, $3, owner.id, $4, 'project_members', true FROM owner
         ON CONFLICT (project_id) DO UPDATE SET rate_mode = EXCLUDED.rate_mode
           WHERE project_settings.rate_mode IS DISTINCT FROM EXCLUDED.rate_mode",
        org_id,
        Uuid::now_v7(),
        project_id,
        billing.rate_mode,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if written == 0
        && !sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM project_settings WHERE project_id = $1) AS "exists!""#,
            project_id
        )
        .fetch_one(&mut *conn)
        .await?
    {
        return Err(RowFailure::new(
            "the organization has no administrator to own the project's billing settings",
        ));
    }
    if billing.rate_mode == "project" {
        sqlx::query!(
            "UPDATE projects SET rate_cents = $2
             WHERE id = $1 AND rate_cents IS DISTINCT FROM $2",
            project_id,
            billing.rate_cents,
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Sets the person's billable and cost rates to Harvest's, each only when
/// Harvest has one.
pub async fn apply_person_rates(
    conn: &mut PgConnection,
    user_id: Uuid,
    billable: Option<&serde_json::Number>,
    cost: Option<&serde_json::Number>,
) -> Result<(), RowFailure> {
    let (billable, cost) = (rate(billable)?, rate(cost)?);
    if billable.is_none() && cost.is_none() {
        return Ok(());
    }
    sqlx::query!(
        "UPDATE users SET billable_rate_cents = COALESCE($2, billable_rate_cents),
                          cost_rate_cents = COALESCE($3, cost_rate_cents)
         WHERE id = $1 AND (billable_rate_cents IS DISTINCT FROM COALESCE($2, billable_rate_cents)
                         OR cost_rate_cents IS DISTINCT FROM COALESCE($3, cost_rate_cents))",
        user_id,
        billable,
        cost,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The rate of a person's assignment: its own when it does not use the
/// person's default rates, else none, so the person's rate applies.
pub fn assignment_rate(assignment: &ApiUserAssignment) -> Result<Option<i64>, RowFailure> {
    if assignment.use_default_rates {
        Ok(None)
    } else {
        rate(assignment.hourly_rate.as_ref())
    }
}

/// What [`add_member`] did to the person's membership of the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Membership {
    Added,
    Rerated,
}

/// Makes the person a member of the project at `rate`, or sets the rate of
/// the membership they have. `None` when nothing changed.
pub async fn add_member(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
    rate: Option<i64>,
) -> sqlx::Result<Option<Membership>> {
    let current = sqlx::query_scalar!(
        r#"SELECT rate_cents FROM assignments WHERE project_id = $1 AND user_id = $2"#,
        project_id,
        user_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(match current {
        None => {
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
        Some(current) if current != rate => {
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
        Some(_) => None,
    })
}
