//! How Harvest prices time, carried into Horae: a project's billing mode,
//! rate and currency, the rate and billability of each task on a project,
//! and the rate of each person's assignment to a project. Shared by the
//! import and the mirror.
//!
//! | Harvest `bill_by` | `project_settings.rate_mode` | `projects.rate_cents` |
//! |-------------------|------------------------------|-----------------------|
//! | `Project`         | `project`                    | `hourly_rate`, or 0   |
//! | `Tasks`           | `task`                       | unchanged             |
//! | `People`          | `person`                     | unchanged             |
//! | `none`            | `project`                    | 0                     |
//!
//! `none` is Harvest's "no billable rate": the hours stay billable and carry
//! no amount. Horae's project mode at a zero rate prices them at zero; the task
//! and person modes would fall back to the client's default rate. Zero rather
//! than no rate, because the project editor requires a rate in project mode.
//!
//! Billing belongs to Harvest only on the projects the import created. A
//! Horae project the import matched by code or name keeps its own.
//!
//! A project Harvest does not bill (`is_billable` false) is `non_billable`, a
//! billable one with `is_fixed_fee` `fixed_fee` with a single fee of Harvest's
//! `fee`, and any other `time_and_materials`. The type and the fee follow
//! Harvest only when Harvest's change from the last ones a run read, so a type
//! or fee set in Horae stays. For a non-billable project only the type
//! changes: Harvest reports it with `bill_by` `none` and non-billable task
//! assignments (and sometimes a stale `hourly_rate`), which the rate mode and
//! task links above already carry.
//!
//! On a project billed by person, an assignment that uses the person's
//! default rates carries that rate, and a person whose assignment Harvest
//! made inactive stays a member, at the assignment's rate, once they have
//! time on the project: Harvest still prices that time.
//!
//! A rate Horae cannot keep exactly is left out on its own: the record it
//! belongs to imports, and the rate is reported.

use horae_core::importers::harvest::convert;
use horae_core::importers::harvest::types::EntityType;
use sqlx::PgConnection;
use uuid::Uuid;

use super::api_source::{ApiProject, ApiTaskAssignment, ApiUserAssignment, decimal};

/// A Harvest rate in hundredths, exactly, or why Horae cannot keep it.
pub fn rate(value: Option<&serde_json::Number>) -> Result<Option<i64>, String> {
    value
        .map(|value| convert::rate_exact(&decimal(value)))
        .transpose()
        .map_err(|error| error.to_string())
}

/// A rate to write, or the one already there when Harvest's could not be
/// taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateWrite {
    Set(Option<i64>),
    Keep,
}

/// A Harvest value the import leaves out while its record imports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub field: &'static str,
    pub reason: String,
}

impl RateWrite {
    /// The rate to write for a Harvest rate field; a rate Horae cannot keep
    /// is kept out and noted in `skipped`.
    pub fn of(
        field: &'static str,
        value: Option<&serde_json::Number>,
        skipped: &mut Vec<Skipped>,
    ) -> Self {
        match rate(value) {
            Ok(cents) => Self::Set(cents),
            Err(reason) => {
                skipped.push(Skipped { field, reason });
                Self::Keep
            }
        }
    }
}

/// A project's rate mode and, in project mode, its rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectBilling {
    pub rate_mode: &'static str,
    /// Written only in project mode.
    pub rate: RateWrite,
}

impl ProjectBilling {
    /// What a Harvest project's `bill_by` and `hourly_rate` mean in Horae, or
    /// `None` when the record does not say how it bills or says it in a way
    /// Horae does not know (noted in `skipped`).
    pub fn of(
        bill_by: Option<&str>,
        hourly_rate: Option<&serde_json::Number>,
        skipped: &mut Vec<Skipped>,
    ) -> Option<Self> {
        Some(match bill_by? {
            "Project" => Self {
                rate_mode: "project",
                rate: match RateWrite::of("hourly_rate", hourly_rate, skipped) {
                    RateWrite::Set(cents) => RateWrite::Set(Some(cents.unwrap_or(0))),
                    RateWrite::Keep => RateWrite::Keep,
                },
            },
            "Tasks" => Self {
                rate_mode: "task",
                rate: RateWrite::Keep,
            },
            "People" => Self {
                rate_mode: "person",
                rate: RateWrite::Keep,
            },
            "none" => Self {
                rate_mode: "project",
                rate: RateWrite::Set(Some(0)),
            },
            other => {
                skipped.push(Skipped {
                    field: "bill_by",
                    reason: format!("unknown Harvest billing method {other:?}"),
                });
                return None;
            }
        })
    }
}

/// Whether the import created the project. Its provenance was recorded in the
/// transaction that inserted it, so both rows carry that transaction's
/// `now()`; a Horae project the import matched by code or name existed before
/// its provenance.
pub async fn created_by_import(
    conn: &mut PgConnection,
    org_id: Uuid,
    project_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS(
             SELECT 1 FROM harvest_import_map m JOIN projects p ON p.id = m.horae_id
             WHERE m.org_id = $1 AND m.harvest_entity_type = 'project' AND m.horae_id = $2
               AND m.created_at = p.created_at
           ) AS "created!""#,
        org_id,
        project_id,
    )
    .fetch_one(conn)
    .await
}

/// Gives the project the rate mode (and, in project mode, the rate) Harvest
/// bills it with. A project without settings gets them, owned by the
/// organization's first administrator, with the defaults that keep what a
/// project without settings shows: members see its reports, and an hours
/// budget counts non-billable time. A project with settings keeps all of them
/// but the rate mode. When the organization has no administrator to own new
/// settings, the billing is left out and returned.
pub async fn apply_project_billing(
    conn: &mut PgConnection,
    org_id: Uuid,
    project_id: Uuid,
    billing: ProjectBilling,
) -> sqlx::Result<Option<Skipped>> {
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
        return Ok(Some(Skipped {
            field: "bill_by",
            reason: "the organization has no administrator to own the project's billing settings"
                .into(),
        }));
    }
    if let ("project", RateWrite::Set(cents)) = (billing.rate_mode, billing.rate) {
        sqlx::query!(
            "UPDATE projects SET rate_cents = $2
             WHERE id = $1 AND rate_cents IS DISTINCT FROM $2",
            project_id,
            cents,
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(None)
}

/// A currency Harvest bills the project in that Horae does not take, and why.
pub fn currency_kept(kept: &str, currency: &str, why: &str) -> Skipped {
    Skipped {
        field: "currency",
        reason: format!("Harvest bills the project in {currency}; Horae keeps {kept} {why}"),
    }
}

/// Carries Harvest's billing and its client's `currency` onto a project the
/// import created: the currency while none of its time is invoiced, then the
/// rate mode and, in project mode, the rate. What it cannot take goes to
/// `skipped`.
pub async fn carry(
    conn: &mut PgConnection,
    org_id: Uuid,
    project: &ApiProject,
    currency: Option<&str>,
    project_id: Uuid,
    skipped: &mut Vec<Skipped>,
) -> sqlx::Result<()> {
    if let Some(currency) = currency
        && let Some(kept) = follow_client_currency(conn, project_id, currency).await?
    {
        skipped.push(currency_kept(
            &kept,
            currency,
            "because some of its time is invoiced",
        ));
    }
    if let Some(billing) = ProjectBilling::of(
        project.bill_by.as_deref(),
        project.hourly_rate.as_ref(),
        skipped,
    ) && let Some(left_out) = apply_project_billing(conn, org_id, project_id, billing).await?
    {
        skipped.push(left_out);
    }
    if let Some(left_out) = follow_project_type(conn, org_id, project, project_id).await? {
        skipped.push(left_out);
    }
    Ok(())
}

/// The Horae project type of a Harvest project.
pub fn project_type(project: &ApiProject) -> &'static str {
    if !project.is_billable {
        "non_billable"
    } else if project.is_fixed_fee {
        "fixed_fee"
    } else {
        "time_and_materials"
    }
}

/// Harvest's fee in hundredths of `currency`, exactly, or why Horae cannot
/// keep it.
pub fn fee(value: Option<&serde_json::Number>, currency: &str) -> Result<i64, String> {
    let value = value.ok_or("Harvest sends no fee for the fixed-fee project")?;
    match convert::money_exact(&decimal(value), currency) {
        Ok(cents) if cents < 0 => Err(format!("negative fee {value}")),
        Ok(cents) => Ok(cents),
        Err(error) => Err(error.to_string()),
    }
}

/// Gives the project Harvest's type when Harvest's changes from the last one
/// a run read, so a type set in Horae stays until Harvest changes it. A
/// fixed-fee project gets a single fee of Harvest's amount, in the project's
/// currency, when its type or its fee changes in Harvest; Horae then prices
/// its time at nothing and bills the fee, as Harvest does. A fee Horae cannot
/// keep, or a project without the settings that hold it, leaves the project
/// as it is and records nothing as read, so a later run tries again: a
/// fixed-fee project needs its fee.
async fn follow_project_type(
    conn: &mut PgConnection,
    org_id: Uuid,
    project: &ApiProject,
    project_id: Uuid,
) -> sqlx::Result<Option<Skipped>> {
    let project_type = project_type(project);
    let fee = if project_type == "fixed_fee" {
        let Some(currency) = configured_currency(conn, project_id).await? else {
            return Ok(Some(Skipped {
                field: "fee",
                reason: "the project has no billing settings to hold its fee".into(),
            }));
        };
        match fee(project.fee.as_ref(), currency.trim()) {
            Ok(cents) => Some(cents),
            Err(reason) => {
                return Ok(Some(Skipped {
                    field: "fee",
                    reason,
                }));
            }
        }
    } else {
        None
    };
    use super::provenance::harvest_changed;
    let entity = EntityType::Project;
    let type_changed = harvest_changed(
        &mut *conn,
        org_id,
        entity,
        project_id,
        "project_type",
        &project_type.into(),
    )
    .await?;
    let fee_changed =
        harvest_changed(&mut *conn, org_id, entity, project_id, "fee", &fee.into()).await?;
    if let Some(cents) = fee
        && (type_changed || fee_changed)
    {
        sqlx::query!(
            "UPDATE project_settings SET fee_mode = 'single', fee_amount_cents = $2, monthly_day = NULL
             WHERE project_id = $1
               AND (fee_mode IS DISTINCT FROM 'single' OR fee_amount_cents IS DISTINCT FROM $2)",
            project_id,
            cents,
        )
        .execute(&mut *conn)
        .await?;
    }
    if type_changed {
        sqlx::query!(
            "UPDATE projects SET project_type = $2::text::project_type
              WHERE id = $1 AND project_type::text <> $2",
            project_id,
            project_type,
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(None)
}

/// How Harvest bills a Horae project the import matched rather than created,
/// next to how Horae bills it, when the two differ in rate mode, project
/// rate (in project mode) or currency. A Horae project without settings
/// prices by the legacy precedence in its client's currency.
pub async fn difference(
    conn: &mut PgConnection,
    project: &ApiProject,
    currency: &str,
    project_id: Uuid,
) -> sqlx::Result<Option<(String, String)>> {
    let horae = sqlx::query!(
        r#"SELECT ps.rate_mode AS "rate_mode?", p.rate_cents,
                  CASE WHEN ps.project_id IS NULL THEN c.currency ELSE p.currency END AS "currency!"
             FROM projects p JOIN clients c ON c.id = p.client_id
             LEFT JOIN project_settings ps ON ps.project_id = p.id
            WHERE p.id = $1"#,
        project_id,
    )
    .fetch_one(conn)
    .await?;
    let Some(harvest) = ProjectBilling::of(
        project.bill_by.as_deref(),
        project.hourly_rate.as_ref(),
        &mut Vec::new(),
    ) else {
        return Ok(None);
    };
    let shown = |mode: &str, rate: Option<i64>, currency: &str| match (mode, rate) {
        ("project", Some(cents)) => {
            format!("project {}.{:02} {currency}", cents / 100, cents % 100)
        }
        (mode, _) => format!("{mode} {currency}"),
    };
    let harvest_rate = match harvest.rate {
        RateWrite::Set(cents) => cents,
        // A rate Horae cannot keep: compare the mode and currency only.
        RateWrite::Keep => horae.rate_cents,
    };
    let horae_mode = horae.rate_mode.as_deref().unwrap_or("legacy");
    let same = horae_mode == harvest.rate_mode
        && horae.currency.trim().eq_ignore_ascii_case(currency)
        && (harvest.rate_mode != "project" || horae.rate_cents == harvest_rate);
    Ok((!same).then(|| {
        (
            shown(harvest.rate_mode, harvest_rate, currency),
            shown(horae_mode, horae.rate_cents, horae.currency.trim()),
        )
    }))
}

/// Bills the project in its Harvest client's currency while none of its time
/// is invoiced. Returns the currency the project keeps when it differs.
pub async fn follow_client_currency(
    conn: &mut PgConnection,
    project_id: Uuid,
    currency: &str,
) -> sqlx::Result<Option<String>> {
    let kept = sqlx::query_scalar!(
        r#"WITH moved AS (
             UPDATE projects SET currency = $2
             WHERE id = $1 AND upper(currency) <> upper($2) AND NOT EXISTS (
               SELECT 1 FROM time_entries WHERE project_id = $1 AND invoice_id IS NOT NULL
             )
             RETURNING currency
           )
           SELECT COALESCE((SELECT currency FROM moved), p.currency) AS "currency!"
           FROM projects p WHERE p.id = $1"#,
        project_id,
        currency,
    )
    .fetch_one(conn)
    .await?;
    Ok((!kept.trim().eq_ignore_ascii_case(currency)).then_some(kept))
}

/// The currency a project with settings prices in; a project without them
/// prices in its client's.
pub async fn configured_currency(
    conn: &mut PgConnection,
    project_id: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar!(
        "SELECT p.currency FROM projects p JOIN project_settings ps ON ps.project_id = p.id
         WHERE p.id = $1",
        project_id,
    )
    .fetch_optional(conn)
    .await
}

/// Links the task to the project with Harvest's billability and rate. A new
/// link is active when the assignment and the task are; an existing one keeps
/// its state, as an entry's link does.
pub async fn link_task(
    conn: &mut PgConnection,
    project_id: Uuid,
    task_id: Uuid,
    assignment: &ApiTaskAssignment,
    rate: RateWrite,
) -> sqlx::Result<()> {
    let (keep_rate, cents) = match rate {
        RateWrite::Set(cents) => (false, cents),
        RateWrite::Keep => (true, None),
    };
    sqlx::query!(
        "INSERT INTO project_tasks (project_id, task_id, billable, rate_cents, active)
         SELECT $1, $2, $3, $4, $5 AND t.active FROM tasks t WHERE t.id = $2
         ON CONFLICT (project_id, task_id) DO UPDATE
           SET billable = EXCLUDED.billable,
               rate_cents = CASE WHEN $6 THEN project_tasks.rate_cents ELSE EXCLUDED.rate_cents END
           WHERE project_tasks.billable IS DISTINCT FROM EXCLUDED.billable
             OR (NOT $6 AND project_tasks.rate_cents IS DISTINCT FROM EXCLUDED.rate_cents)",
        project_id,
        task_id,
        assignment.billable,
        cents,
        assignment.is_active,
        keep_rate,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The rate of a person's assignment: its own when it does not use the
/// person's default rates. When it does, on a project billed by person, the
/// person's default billable rate, kept on the assignment (harvest-parity
/// D-021) whether or not the account also carries it (D-024). Otherwise
/// none.
pub fn assignment_rate(
    assignment: &ApiUserAssignment,
    default_rate: Option<&serde_json::Number>,
    bills_by_person: bool,
    skipped: &mut Vec<Skipped>,
) -> RateWrite {
    if !assignment.use_default_rates {
        RateWrite::of("hourly_rate", assignment.hourly_rate.as_ref(), skipped)
    } else if bills_by_person {
        RateWrite::of("default_hourly_rate", default_rate, skipped)
    } else {
        RateWrite::Set(None)
    }
}

/// Whether Horae holds some of the person's time on the project.
pub async fn has_time(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM time_entries WHERE project_id = $1 AND user_id = $2)
           AS "has_time!""#,
        project_id,
        user_id,
    )
    .fetch_one(conn)
    .await
}

/// Whether the person is a member of the project or has time on it.
pub async fn on_project(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM assignments WHERE project_id = $1 AND user_id = $2)
               OR EXISTS(SELECT 1 FROM time_entries WHERE project_id = $1 AND user_id = $2)
           AS "on_project!""#,
        project_id,
        user_id,
    )
    .fetch_one(conn)
    .await
}

/// What [`add_member`] did to the person's membership of the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Membership {
    Added,
    Rerated,
}

/// Makes the person a member of the project at `rate`, or sets the rate of
/// the membership they have. A new membership whose rate is kept has none.
/// `None` when nothing changed.
pub async fn add_member(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
    rate: RateWrite,
) -> sqlx::Result<Option<Membership>> {
    let current = sqlx::query_scalar!(
        r#"SELECT rate_cents FROM assignments WHERE project_id = $1 AND user_id = $2"#,
        project_id,
        user_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(match (current, rate) {
        (None, rate) => {
            let cents = match rate {
                RateWrite::Set(cents) => cents,
                RateWrite::Keep => None,
            };
            sqlx::query!(
                "INSERT INTO assignments (id, project_id, user_id, rate_cents) VALUES ($1, $2, $3, $4)",
                Uuid::now_v7(),
                project_id,
                user_id,
                cents,
            )
            .execute(&mut *conn)
            .await?;
            Some(Membership::Added)
        }
        (Some(current), RateWrite::Set(cents)) if current != cents => {
            sqlx::query!(
                "UPDATE assignments SET rate_cents = $3 WHERE project_id = $1 AND user_id = $2",
                project_id,
                user_id,
                cents,
            )
            .execute(&mut *conn)
            .await?;
            Some(Membership::Rerated)
        }
        (Some(_), _) => None,
    })
}
