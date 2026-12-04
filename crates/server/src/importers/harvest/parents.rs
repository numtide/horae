//! Import API catalog records independently of time entries, in FK order:
//! clients, projects, tasks, the tasks of each project, people, then people's
//! project assignments, so entries find all of them.

use std::collections::{HashMap, HashSet};

use horae_core::importers::harvest::keys;
use horae_core::importers::harvest::types::{
    EntityType, IdNotice, PersonErrorKind, PersonOutcome, ReportPerson, RowOutcome, SourceKind,
};
use sqlx::{Acquire, Postgres, Transaction};

use super::api_source::{
    ApiClient, ApiProject, ApiTask, ApiTaskAssignment, ApiUser, ApiUserAssignment, HarvestData,
};
use super::billing::{self, RateWrite, Skipped};
use super::report::ImportReport;
use super::resolve::fields::{ClientFields, ProjectFields, TaskFields};
use super::resolve::{
    self, OrgDefaults, PendingCache, PersonFields, Resolved, RowFailure, RunCache,
};

enum Parent<'a> {
    Client(&'a ApiClient),
    Project(&'a ApiProject, Option<&'a ApiClient>),
    Task(&'a ApiTask),
    /// Task links and memberships have no entity of their own in the report;
    /// a failure is reported with the project's.
    TaskAssignment(&'a ApiTaskAssignment),
    Person(&'a ApiUser),
    Assignment(&'a ApiUserAssignment),
}

impl Parent<'_> {
    fn identity(&self) -> (EntityType, i64) {
        match self {
            Self::Client(c) => (EntityType::Client, c.id),
            Self::Project(p, _) => (EntityType::Project, p.id),
            Self::Task(t) => (EntityType::Task, t.id),
            Self::TaskAssignment(a) => (EntityType::Project, a.project.id),
            Self::Person(u) => (EntityType::Person, u.id),
            Self::Assignment(a) => (EntityType::Project, a.project.id),
        }
    }

    /// Whether a failure leaves the record's dependents without it.
    fn is_record(&self) -> bool {
        !matches!(self, Self::TaskAssignment(_) | Self::Assignment(_))
    }

    fn source_location(&self) -> String {
        match self {
            Self::TaskAssignment(a) => format!("task_assignment {}", a.id),
            Self::Assignment(a) => format!("user_assignment {}", a.id),
            _ => {
                let (entity, id) = self.identity();
                format!("{} {id}", entity.as_str())
            }
        }
    }
}

/// What a resolved catalog record contributes once its savepoint commits.
enum Applied {
    Parents(Vec<(EntityType, Resolved)>),
    Person(resolve::UserKey, ReportPerson, Option<IdNotice>),
    /// A task link or membership, or one left out.
    Assignment,
    /// A membership that waits for the person's time on the project.
    MemberOnTime(uuid::Uuid, uuid::Uuid, Option<i64>),
}

/// What catalog records look up in the rest of the catalog.
struct Catalog<'a> {
    /// See [`shared_emails`].
    shared: HashSet<String>,
    projects: HashMap<i64, &'a ApiProject>,
    users: HashMap<i64, &'a ApiUser>,
}

/// Normalized emails that more than one Harvest person uses. Matching either
/// person would be a guess, so all of them are reported instead.
fn shared_emails(users: &[ApiUser]) -> HashSet<String> {
    let mut seen = HashSet::new();
    users
        .iter()
        .filter_map(|u| u.email.as_deref().map(keys::normalize))
        .filter(|email| !email.is_empty() && !seen.insert(email.clone()))
        .collect()
}

fn client_fields(client: &ApiClient) -> ClientFields<'_> {
    ClientFields {
        harvest_client_id: Some(client.id),
        client_name: &client.name,
        client_address: client.address.as_deref(),
        client_active: client.is_active,
        currency: client.currency.as_deref(),
        harvest_updated_at: client.updated_at,
    }
}

/// Each catalog record has its own savepoint. Failed records never populate the
/// cache; their dependents are reported as errors instead of inventing parents.
pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    cache: &mut RunCache,
    org: OrgDefaults<'_>,
    data: &HarvestData,
    report: &mut ImportReport,
) -> anyhow::Result<()> {
    apply_batch(tx, cache, org, data, report, 0..usize::MAX).await
}

pub(super) async fn apply_batch(
    tx: &mut Transaction<'_, Postgres>,
    cache: &mut RunCache,
    org: OrgDefaults<'_>,
    data: &HarvestData,
    report: &mut ImportReport,
    range: std::ops::Range<usize>,
) -> anyhow::Result<()> {
    let clients: HashMap<_, _> = data.clients.iter().map(|c| (c.id, c)).collect();
    let parents = data
        .clients
        .iter()
        .map(Parent::Client)
        .chain(
            data.projects
                .iter()
                .map(|p| Parent::Project(p, clients.get(&p.client.id).copied())),
        )
        .chain(data.tasks.iter().map(Parent::Task))
        .chain(data.task_assignments.iter().map(Parent::TaskAssignment))
        .chain(data.users.iter().map(Parent::Person))
        .chain(data.user_assignments.iter().map(Parent::Assignment));
    let catalog = Catalog {
        shared: shared_emails(&data.users),
        projects: data.projects.iter().map(|p| (p.id, p)).collect(),
        users: data.users.iter().map(|u| (u.id, u)).collect(),
    };
    for parent in parents.skip(range.start).take(range.len()) {
        let (entity, id) = parent.identity();
        let source_location = parent.source_location();
        let is_record = parent.is_record();
        let mut skipped = Vec::new();
        let mut sp = tx.begin().await?;
        let resolved = resolve_parent(&mut sp, cache, org, &catalog, parent, &mut skipped).await;
        // A value the record left out is reported as not imported, unless the
        // record itself failed.
        if resolved.is_ok() {
            for Skipped { field, reason } in skipped {
                report.record(
                    entity,
                    &RowOutcome::Errored {
                        source_location: format!("{source_location} {field}"),
                        reason,
                        person: None,
                        entry_kind: None,
                    },
                );
            }
        }
        match resolved {
            Ok(Applied::Parents(resolved)) => {
                sp.commit().await?;
                let mut outcomes = Vec::new();
                let mut pending = PendingCache::default();
                for (kind, resolved) in resolved {
                    super::apply::fold(&mut outcomes, &mut pending, kind, resolved);
                }
                for notice in std::mem::take(&mut pending.notices) {
                    report.note_id(notice);
                }
                cache.merge(pending);
                for (kind, outcome) in outcomes {
                    report.record(kind, &outcome);
                }
            }
            Ok(Applied::Person(key, person, notice)) => {
                sp.commit().await?;
                cache.merge(PendingCache {
                    user: Some((key, person.horae_id)),
                    ..Default::default()
                });
                report.record(
                    EntityType::Person,
                    &match person.outcome {
                        PersonOutcome::Created => RowOutcome::Created,
                        PersonOutcome::Matched => RowOutcome::Skipped,
                    },
                );
                report.people.push(person);
                if let Some(notice) = notice {
                    report.note_id(notice);
                }
            }
            Ok(Applied::Assignment) => sp.commit().await?,
            Ok(Applied::MemberOnTime(project_id, user_id, rate)) => {
                sp.commit().await?;
                cache.add_member_on_time(project_id, user_id, rate);
            }
            Err(failure) => {
                sp.rollback().await?;
                if is_record {
                    cache.mark_failed(entity, id);
                }
                report.record(
                    entity,
                    &RowOutcome::Errored {
                        source_location,
                        reason: failure.reason,
                        person: failure.person,
                        entry_kind: failure.entry_kind,
                    },
                );
            }
        }
    }
    // Invoices follow the catalog records they name, in the same positions.
    let catalog = data.clients.len()
        + data.projects.len()
        + data.tasks.len()
        + data.task_assignments.len()
        + data.users.len()
        + data.user_assignments.len();
    // The import reads every user assignment, so a manager flag it no longer
    // sees belongs to an assignment Harvest deleted: that management ends.
    // A connection that sees only some assignments cannot tell.
    if range.start <= catalog
        && range.end >= catalog
        && report.source == SourceKind::HarvestApi
        && !report.limited_access
    {
        let seen: Vec<i64> = data.user_assignments.iter().map(|a| a.id).collect();
        super::managers::end_unseen(&mut *tx, org.org_id, &seen).await?;
    }
    if range.end >= catalog {
        let invoices = range.start.saturating_sub(catalog)..range.end - catalog;
        // An import reads every invoice, so its catalog is the listing.
        let listed = data.invoices.iter().map(|invoice| invoice.id).collect();
        super::invoices::apply_batch(tx, cache, org.org_id, (data, &listed), report, invoices)
            .await?;
    }
    // The import lists every invoice too, so one it no longer lists was
    // deleted in Harvest. The guard on an empty listing also covers a job
    // batch after its invoices left the checkpoint.
    if range.end >= catalog + data.invoices.len()
        && !data.invoices.is_empty()
        && report.source == SourceKind::HarvestApi
        && !report.limited_access
        && !cache.invoices_off
    {
        super::invoices::mark_unlisted(&mut *tx, org.org_id, data).await?;
    }
    Ok(())
}

async fn resolve_person(
    conn: &mut sqlx::PgConnection,
    org: OrgDefaults<'_>,
    shared: &HashSet<String>,
    user: &ApiUser,
    skipped: &mut Vec<Skipped>,
) -> Result<Applied, RowFailure> {
    let name = user.full_name();
    let email = user.email.as_deref().map(keys::trim_ws).unwrap_or_default();
    if email.is_empty() {
        return Err(RowFailure::person(
            "Harvest person has no email; add one in Harvest, or add the person in Horae",
            PersonErrorKind::MissingEmail,
            None,
            Some(&name),
        ));
    }
    if shared.contains(&keys::normalize(email)) {
        return Err(RowFailure::person(
            format!(
                "another Harvest person also uses the email {email:?}; give each a unique email"
            ),
            PersonErrorKind::DuplicateEmail,
            Some(email),
            Some(&name),
        ));
    }
    let fields = PersonFields {
        harvest_id: Some(user.id),
        email,
        name: &name,
    };
    let (key, horae_id, outcome, notice) =
        resolve::resolve_person(conn, org.org_id, &fields).await?;
    resolve::follow_harvest_active(conn, org.org_id, horae_id, user.is_active).await?;
    let (_, left_out) =
        resolve::follow_harvest_timezone(conn, org.org_id, horae_id, user.timezone.as_deref())
            .await?;
    skipped.extend(left_out.map(|reason| Skipped {
        field: "timezone",
        reason,
    }));
    let (_, left_out) = resolve::follow_harvest_rates(conn, org.org_id, horae_id, user).await?;
    skipped.extend(left_out);
    Ok(Applied::Person(
        key,
        ReportPerson {
            harvest_id: Some(user.id),
            horae_id,
            email: Some(email.to_owned()),
            name: if name.is_empty() {
                email.to_owned()
            } else {
                name
            },
            outcome,
            harvest_active: Some(user.is_active),
        },
        notice,
    ))
}

/// Harvest already gives an active assignment's person the project, and the
/// person needs the membership to track time on it in Horae; its rate prices
/// the person's time where the project bills by person. An inactive one adds
/// nobody, except on a project the import created that bills by person: there
/// Harvest still prices the person's time by it, so a person with time on the
/// project stays (or becomes) a member at its rate. The import adds and rates,
/// it never removes.
async fn resolve_assignment(
    conn: &mut sqlx::PgConnection,
    cache: &RunCache,
    org: OrgDefaults<'_>,
    catalog: &Catalog<'_>,
    assignment: &ApiUserAssignment,
    skipped: &mut Vec<Skipped>,
) -> Result<Applied, RowFailure> {
    let (project, person) = (assignment.project.id, assignment.user.id);
    let by_person = catalog
        .projects
        .get(&project)
        .is_some_and(|p| p.bill_by.as_deref() == Some("People"));
    // The failed project or person is reported already.
    if cache.parent_failed(EntityType::Project, project)
        || cache.parent_failed(EntityType::Person, person)
    {
        return Ok(Applied::Assignment);
    }
    if !assignment.is_active && !by_person {
        // Adds nobody, but may end the person's management of the project.
        if let (Some(project_id), Some(user_id)) = (
            project_id(conn, cache, org, project).await?,
            super::provenance::lookup(&mut *conn, org.org_id, EntityType::Person, person).await?,
        ) {
            follow_manager(conn, org.org_id, assignment, project_id, user_id).await?;
        }
        return Ok(Applied::Assignment);
    }
    let project_id = project_id(conn, cache, org, project).await?;
    let user_id =
        super::provenance::lookup(&mut *conn, org.org_id, EntityType::Person, person).await?;
    let (Some(project_id), Some(user_id)) = (project_id, user_id) else {
        return Err(RowFailure::new(format!(
            "project {project} or person {person} of the assignment was not imported"
        )));
    };
    follow_manager(conn, org.org_id, assignment, project_id, user_id).await?;
    let by_person = by_person && billing::created_by_import(conn, org.org_id, project_id).await?;
    if !assignment.is_active && !by_person {
        return Ok(Applied::Assignment);
    }
    let default_rate = catalog
        .users
        .get(&person)
        .and_then(|user| user.default_hourly_rate.as_ref());
    let rate = billing::assignment_rate(assignment, default_rate, by_person, skipped);
    if !assignment.is_active && !billing::on_project(conn, project_id, user_id).await? {
        // The entries that bring the person's time add the membership.
        let rate = match rate {
            RateWrite::Set(cents) => cents,
            RateWrite::Keep => None,
        };
        return Ok(Applied::MemberOnTime(project_id, user_id, rate));
    }
    billing::add_member(conn, project_id, user_id, rate).await?;
    Ok(Applied::Assignment)
}

/// Records Harvest's project manager flag where it follows Harvest
/// (`managers.rs`); the run applies it once it commits.
async fn follow_manager(
    conn: &mut sqlx::PgConnection,
    org_id: uuid::Uuid,
    assignment: &ApiUserAssignment,
    project_id: uuid::Uuid,
    user_id: uuid::Uuid,
) -> sqlx::Result<()> {
    if super::managers::follows(conn, org_id, project_id, user_id).await? {
        let manager = assignment.is_active && assignment.is_project_manager;
        super::managers::record(conn, org_id, assignment.id, (project_id, user_id), manager)
            .await?;
    }
    Ok(())
}

async fn project_id(
    conn: &mut sqlx::PgConnection,
    cache: &RunCache,
    org: OrgDefaults<'_>,
    harvest_id: i64,
) -> sqlx::Result<Option<uuid::Uuid>> {
    match cache.project_by_harvest_id(harvest_id) {
        Some(id) => Ok(Some(id)),
        None => {
            super::provenance::lookup(&mut *conn, org.org_id, EntityType::Project, harvest_id).await
        }
    }
}

/// Harvest prices a project's task by its assignment, active or not: an
/// archived task still prices the time tracked on it. Only the projects the
/// import created take it; on a Horae project the import matched, entries
/// link their tasks as before.
async fn resolve_task_assignment(
    conn: &mut sqlx::PgConnection,
    cache: &RunCache,
    org: OrgDefaults<'_>,
    assignment: &ApiTaskAssignment,
    skipped: &mut Vec<Skipped>,
) -> Result<Applied, RowFailure> {
    let (project, task) = (assignment.project.id, assignment.task.id);
    // The failed project or task is reported already.
    if cache.parent_failed(EntityType::Project, project)
        || cache.parent_failed(EntityType::Task, task)
    {
        return Ok(Applied::Assignment);
    }
    let project_id = project_id(conn, cache, org, project).await?;
    let task_id = super::provenance::lookup(&mut *conn, org.org_id, EntityType::Task, task).await?;
    let (Some(project_id), Some(task_id)) = (project_id, task_id) else {
        return Err(RowFailure::new(format!(
            "project {project} or task {task} of the assignment was not imported"
        )));
    };
    if !billing::created_by_import(conn, org.org_id, project_id).await? {
        return Ok(Applied::Assignment);
    }
    let rate = RateWrite::of("hourly_rate", assignment.hourly_rate.as_ref(), skipped);
    billing::link_task(conn, project_id, task_id, assignment, rate).await?;
    Ok(Applied::Assignment)
}

/// Carries Harvest's billing and currency onto a project the import created.
/// A Horae project the import matched keeps both; a currency it prices in
/// that differs from Harvest's is reported once here, and its entries link
/// their tasks without Harvest's rates.
async fn project_billing(
    conn: &mut sqlx::PgConnection,
    org: OrgDefaults<'_>,
    project: &ApiProject,
    currency: Option<&str>,
    project_id: uuid::Uuid,
    skipped: &mut Vec<Skipped>,
) -> sqlx::Result<()> {
    if !billing::created_by_import(conn, org.org_id, project_id).await? {
        if let Some(currency) = currency
            && let Some(kept) = billing::configured_currency(conn, project_id).await?
            && !kept.trim().eq_ignore_ascii_case(currency)
        {
            skipped.push(billing::currency_kept(
                &kept,
                currency,
                "because the project was made in Horae",
            ));
        }
        return Ok(());
    }
    billing::carry(conn, org.org_id, project, currency, project_id, skipped).await
}

async fn resolve_parent(
    conn: &mut sqlx::PgConnection,
    cache: &RunCache,
    org: OrgDefaults<'_>,
    catalog: &Catalog<'_>,
    parent: Parent<'_>,
    skipped: &mut Vec<Skipped>,
) -> Result<Applied, RowFailure> {
    Ok(Applied::Parents(match parent {
        Parent::Person(user) => {
            return resolve_person(conn, org, &catalog.shared, user, skipped).await;
        }
        Parent::TaskAssignment(assignment) => {
            return resolve_task_assignment(conn, cache, org, assignment, skipped).await;
        }
        Parent::Assignment(assignment) => {
            return resolve_assignment(conn, cache, org, catalog, assignment, skipped).await;
        }
        Parent::Client(client) => vec![(
            EntityType::Client,
            resolve::resolve_client(conn, cache, org, &client_fields(client)).await?,
        )],
        Parent::Project(project, client) => {
            if cache.parent_failed(EntityType::Client, project.client.id) {
                return Err(RowFailure::new(format!(
                    "client {} failed to import",
                    project.client.id
                )));
            }
            // Harvest bills a project in its client's currency.
            let currency =
                client.map(|c| resolve::currency_or(c.currency.as_deref(), org.default_currency));
            // An embedded client name can recover a missing collection record,
            // but an ID alone must resolve existing provenance or fail visibly.
            let client = client.map(client_fields).unwrap_or(ClientFields {
                harvest_client_id: Some(project.client.id),
                client_name: project.client.name.as_deref().unwrap_or_default(),
                client_address: None,
                client_active: true,
                currency: None,
                harvest_updated_at: None,
            });
            let resolved_client = resolve::resolve_client(conn, cache, org, &client).await?;
            let fields = ProjectFields {
                harvest_project_id: Some(project.id),
                client_name: client.client_name,
                project_name: &project.name,
                project_code: project.code.as_deref(),
                project_active: project.is_active,
                project_starts_on: project.starts_on,
                project_ends_on: project.ends_on,
                harvest_updated_at: project.updated_at,
            };
            let resolved_project =
                resolve::resolve_project(conn, cache, org, resolved_client.id, &fields).await?;
            let project_id = resolved_project.id;
            project_billing(conn, org, project, currency.as_deref(), project_id, skipped).await?;
            vec![
                (EntityType::Client, resolved_client),
                (EntityType::Project, resolved_project),
            ]
        }
        Parent::Task(task) => {
            let rate = task
                .default_hourly_rate
                .as_ref()
                .map(super::api_source::decimal);
            let fields = TaskFields {
                harvest_task_id: Some(task.id),
                task_name: &task.name,
                task_billable_default: task.billable_by_default,
                task_is_default: task.is_default,
                task_active: task.is_active,
                billable_rate: rate.as_deref(),
                harvest_updated_at: task.updated_at,
            };
            vec![(
                EntityType::Task,
                resolve::resolve_task(conn, cache, org, &fields).await?,
            )]
        }
    }))
}
