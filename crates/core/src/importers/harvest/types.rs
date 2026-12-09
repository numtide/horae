//! Source-agnostic types shared by both import adapters and the engine.
//!
//! A [`SourceRow`] is the single normalized record both the API adapter and the
//! CSV adapter produce; the engine never learns which adapter made it. Decimal
//! values (hours, money) travel as their original *string* form so the exact
//! [`super::convert`] helpers turn them into integers with no `f64` in between.
//! [`RowOutcome`], [`EntityCounts`], and [`ImportSummary`] are the raw material
//! of the run report; [`ImportMode`] and [`SyncScope`] are the two-state mode
//! flags (named enums, never `Option<bool>`, per repo convention).

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

/// The Harvest/Horae entity levels the importer creates, in FK-safe order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityType {
    Client,
    Project,
    Task,
    Person,
    Invoice,
    TimeEntry,
}

impl EntityType {
    pub const ALL: [EntityType; 6] = [
        EntityType::Client,
        EntityType::Project,
        EntityType::Task,
        EntityType::Person,
        EntityType::Invoice,
        EntityType::TimeEntry,
    ];

    /// The lowercase token used in the `harvest_import_map.harvest_entity_type`
    /// enum column (`client|project|task|person|invoice|time_entry`).
    pub fn as_str(self) -> &'static str {
        match self {
            EntityType::Client => "client",
            EntityType::Project => "project",
            EntityType::Task => "task",
            EntityType::Person => "person",
            EntityType::Invoice => "invoice",
            EntityType::TimeEntry => "time_entry",
        }
    }
}

/// Whether a run writes (`Commit`) or only previews (`DryRun`). A dry-run resolves
/// and plans against live data but persists nothing — no rows, no provenance, no
/// watermark (FR-014).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportMode {
    DryRun,
    Commit,
}

impl std::fmt::Display for ImportMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::DryRun => "DryRun",
            Self::Commit => "Commit",
        })
    }
}

/// Whether an API pull fetches everything (`Full`) or only records changed since
/// the stored watermark (`Incremental`, FR-025).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncScope {
    Full,
    Incremental,
}

/// Which source produced a run's rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    HarvestApi,
    Csv,
}

/// The normalized record both adapters produce (data-model.md).
///
/// Harvest ids are `Some` for the API source (they drive provenance matching)
/// and `None` for the CSV source. Decimal fields are the source's original text
/// so [`super::convert`] can turn them into exact integers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRow {
    // Provenance ids — API source only; `None` for CSV.
    pub harvest_client_id: Option<i64>,
    pub harvest_project_id: Option<i64>,
    pub harvest_task_id: Option<i64>,
    pub harvest_time_entry_id: Option<i64>,
    pub harvest_user_id: Option<i64>,

    // Client
    pub client_name: String,
    pub client_address: Option<String>,
    pub client_active: bool,

    // Project
    pub project_name: String,
    pub project_code: Option<String>,
    pub project_active: bool,
    pub project_starts_on: Option<NaiveDate>,
    pub project_ends_on: Option<NaiveDate>,

    // Task
    pub task_name: String,
    pub task_billable_default: bool,

    // Person — resolved by unique email; CSV alone permits a unique full-name
    // fallback when email is absent. Only an email can create an account.
    pub user_email: Option<String>,
    pub user_name: Option<String>,

    // Entry
    pub spent_date: NaiveDate,
    /// Decimal hours as text (e.g. "1.5"); converted via `hours_to_minutes`.
    pub hours: String,
    pub notes: Option<String>,
    pub billable: bool,
    /// Harvest's billed flag ("Invoiced?" in the CSV). A billed entry whose
    /// invoice Horae does not have is invoiced with no invoice (spec 025).
    pub invoiced: bool,
    /// The Harvest invoice that billed the entry (API source only).
    pub harvest_invoice_id: Option<i64>,
    /// A Harvest timer still running: its hours are partial, so it is reported
    /// and left for a later sync instead of imported (API source only).
    pub running: bool,

    // Money — decimal amounts as text; converted via `money_to_cents`.
    pub billable_rate: Option<String>,
    pub billable_amount: Option<String>,
    pub cost_rate: Option<String>,
    pub cost_amount: Option<String>,
    /// ISO 4217 currency code.
    pub currency: Option<String>,

    /// Harvest's `updated_at` for the time entry — stored on provenance to drive
    /// the incremental `updated_since` watermark (API source only).
    pub harvest_updated_at: Option<DateTime<Utc>>,

    /// Where this row came from, for the error report: a Harvest id (API) or a
    /// CSV line number.
    pub source_location: String,
}

/// The per-record result of a run (data-model.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RowOutcome {
    Created,
    Updated,
    /// Matched an existing record and left unchanged.
    Skipped,
    /// Could not be applied; carries its source location and a human reason.
    Errored {
        source_location: String,
        reason: String,
        /// Set when the failure concerns a person, so reports can group it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        person: Option<PersonError>,
        /// Set for a time entry problem the report groups by kind.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry_kind: Option<EntryErrorKind>,
    },
}

/// Why a time entry was not imported, for problems that recur across many
/// entries. The row's reason keeps its own detail (the hours, the refusal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryErrorKind {
    /// The timer is still running in Harvest; a later sync brings it.
    TimerRunning,
    /// Harvest has negative hours, which Horae does not store.
    NegativeHours,
    /// The entry changed in Horae (edited, submitted, approved) after import,
    /// so the Harvest edit was not applied.
    ChangedInHorae,
}

/// Why a record failed because of its person, and who that person is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonError {
    pub kind: PersonErrorKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonErrorKind {
    /// No Horae account has the email.
    UnmatchedEmail,
    /// No single Horae account has the name (CSV rows without an email).
    UnmatchedName,
    /// More than one Horae account matches.
    AmbiguousPerson,
    /// The Harvest person has no email.
    MissingEmail,
    /// Another Harvest person in the same account has the same email.
    DuplicateEmail,
    /// The entry's Harvest person failed to import earlier in the run.
    PersonNotImported,
    /// An account the import cannot use, such as one in another workspace,
    /// already has the email.
    EmailInUse,
}

/// A Harvest person the run linked to a Horae account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportPerson {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harvest_id: Option<i64>,
    pub horae_id: uuid::Uuid,
    /// Absent only for a CSV person matched by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub name: String,
    pub outcome: PersonOutcome,
    /// Harvest's own active flag, for the administrator; never applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harvest_active: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonOutcome {
    Created,
    Matched,
}

/// Per-entity-type counts. Invariant: `processed = created + updated + skipped +
/// errored` (FR-021).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityCounts {
    pub created: u64,
    pub updated: u64,
    pub skipped: u64,
    pub errored: u64,
}

impl EntityCounts {
    pub fn processed(&self) -> u64 {
        self.created + self.updated + self.skipped + self.errored
    }

    /// Fold one outcome for one entity type into the counts.
    pub fn record(&mut self, outcome: &RowOutcome) {
        match outcome {
            RowOutcome::Created => self.created += 1,
            RowOutcome::Updated => self.updated += 1,
            RowOutcome::Skipped => self.skipped += 1,
            RowOutcome::Errored { .. } => self.errored += 1,
        }
    }
}

/// What the run did to entries' billing (spec 025).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkCounts {
    /// Newly linked or relinked to an imported invoice.
    pub linked: u64,
    /// Reopened because Harvest no longer bills them.
    pub unlinked: u64,
    /// Invoiced with no invoice: billed in Harvest on an invoice Horae does
    /// not have, or "Invoiced?" yes in a CSV.
    pub billed_without_invoice: u64,
    /// Billed in Harvest but already on a Horae invoice or submitted in Horae.
    pub conflicts: u64,
}

/// Counts for each entity type.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSummary {
    pub clients: EntityCounts,
    pub projects: EntityCounts,
    pub tasks: EntityCounts,
    /// Absent from reports written before people were imported.
    #[serde(default)]
    pub people: EntityCounts,
    /// Absent from reports written before invoices were imported.
    #[serde(default)]
    pub invoices: EntityCounts,
    pub time_entries: EntityCounts,
    #[serde(default)]
    pub links: LinkCounts,
}

impl ImportSummary {
    /// Mutable access to the counts for one entity type.
    pub fn counts_mut(&mut self, entity: EntityType) -> &mut EntityCounts {
        match entity {
            EntityType::Client => &mut self.clients,
            EntityType::Project => &mut self.projects,
            EntityType::Task => &mut self.tasks,
            EntityType::Person => &mut self.people,
            EntityType::Invoice => &mut self.invoices,
            EntityType::TimeEntry => &mut self.time_entries,
        }
    }

    pub fn counts(&self, entity: EntityType) -> &EntityCounts {
        match entity {
            EntityType::Client => &self.clients,
            EntityType::Project => &self.projects,
            EntityType::Task => &self.tasks,
            EntityType::Person => &self.people,
            EntityType::Invoice => &self.invoices,
            EntityType::TimeEntry => &self.time_entries,
        }
    }
}

/// Whether the org has a usable Harvest connection, for the admin screen. Never
/// carries the tokens themselves (FR-022).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionStatus {
    /// Whether the Harvest API source is configured on this deployment (OAuth
    /// credentials present). When false the admin screen offers only CSV import.
    pub configured: bool,
    pub connected: bool,
    pub account_id: Option<String>,
    /// True when the stored access token is known to be past expiry (a re-sync
    /// will refresh it transparently, or ask to reconnect if refresh fails).
    pub token_expired: bool,
    #[serde(default)]
    pub account_generation: i64,
    #[serde(default)]
    pub connection_revision: i64,
    #[serde(default)]
    pub has_provenance: bool,
    #[serde(default)]
    pub active_imports: i64,
    /// Who the connection acts as, once Harvest has said.
    #[serde(default)]
    pub identity: Option<HarvestIdentity>,
}

/// The Harvest user a connection acts as, as Harvest last said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarvestIdentity {
    pub user: String,
    /// `None` when Harvest named no role Horae knows.
    pub role: Option<HarvestRole>,
    pub company: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarvestRole {
    Administrator,
    Manager,
    Member,
}

impl HarvestRole {
    const ALL: [Self; 3] = [Self::Administrator, Self::Manager, Self::Member];

    /// Harvest's own name for it, also the stored one.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Administrator => "administrator",
            Self::Manager => "manager",
            Self::Member => "member",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == name)
    }

    /// The widest of a Harvest user's `access_roles`, which also list finer
    /// manager permissions.
    pub fn of(access_roles: &[String]) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|role| access_roles.iter().any(|name| name == role.as_str()))
    }
}

/// What Harvest answered when asked whether it still accepts a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionCheck {
    Accepted,
    Refused,
}

impl ConnectionStatus {
    /// Whether the connection is known to act as someone who sees only part of
    /// the account.
    pub fn limited_access(&self) -> bool {
        self.identity
            .as_ref()
            .and_then(|identity| identity.role)
            .is_some_and(|role| role != HarvestRole::Administrator)
    }

    /// A snapshot for presentation; the server rechecks it at confirmation.
    pub fn change_account_blocker(&self) -> Option<&'static str> {
        if self.account_id.is_none() {
            Some("No Harvest account is bound. Use Connect Harvest.")
        } else if self.has_provenance {
            Some(
                "Harvest data has already been imported. Changing accounts requires a separate data migration.",
            )
        } else if self.active_imports > 0 {
            Some(
                "Finish or explicitly cancel queued and running Harvest imports before changing account.",
            )
        } else {
            None
        }
    }

    /// Why Disconnect is unavailable, for presentation. The server refuses
    /// only while a run holds the import session; a queued or retrying run
    /// would fail later without the credentials, so the page waits for both.
    pub fn disconnect_blocker(&self) -> Option<&'static str> {
        (self.active_imports > 0).then_some(
            "Finish or explicitly cancel queued and running Harvest imports before disconnecting.",
        )
    }
}

#[cfg(test)]
mod account_switch_tests {
    use super::{ConnectionStatus, HarvestIdentity, HarvestRole};

    #[test]
    fn account_switch_requires_binding_and_no_imports_or_active_work() {
        let mut status = ConnectionStatus::default();
        assert!(status.change_account_blocker().is_some());
        status.account_id = Some("original".into());
        assert!(status.change_account_blocker().is_none());
        status.has_provenance = true;
        assert!(
            status
                .change_account_blocker()
                .unwrap()
                .contains("migration")
        );
        status.has_provenance = false;
        status.active_imports = 1;
        assert!(status.change_account_blocker().unwrap().contains("cancel"));
        status.active_imports = 0;
        status.connected = true;
        status.token_expired = true;
        assert!(status.change_account_blocker().is_none());
    }

    #[test]
    fn a_users_widest_role_decides_whether_access_is_limited() {
        for (roles, role, limited) in [
            (
                &["member", "administrator"][..],
                Some(HarvestRole::Administrator),
                false,
            ),
            (
                &["invoices_manager", "manager"],
                Some(HarvestRole::Manager),
                true,
            ),
            (&["member"], Some(HarvestRole::Member), true),
            (&["something_new"], None, false),
        ] {
            let roles: Vec<String> = roles.iter().map(|&role| role.to_owned()).collect();
            assert_eq!(HarvestRole::of(&roles), role);
            let status = ConnectionStatus {
                identity: Some(HarvestIdentity {
                    user: "Ana".into(),
                    role,
                    company: None,
                }),
                ..ConnectionStatus::default()
            };
            assert_eq!(status.limited_access(), limited, "{roles:?}");
        }
        assert!(!ConnectionStatus::default().limited_access());
    }

    #[test]
    fn disconnecting_waits_for_queued_and_running_imports() {
        let mut status = ConnectionStatus {
            connected: true,
            account_id: Some("original".into()),
            has_provenance: true,
            ..ConnectionStatus::default()
        };
        assert_eq!(status.disconnect_blocker(), None);
        status.active_imports = 1;
        assert!(
            status
                .disconnect_blocker()
                .unwrap()
                .contains("disconnecting")
        );
    }
}

/// A single per-record error for the report (FR-019).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowError {
    pub source_location: String,
    pub entity: EntityType,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<PersonError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_kind: Option<EntryErrorKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_kind: Option<InvoiceErrorKind>,
}

/// Why a Harvest invoice was not imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceErrorKind {
    /// An invoice made in Horae already has the number (Q8).
    NumberTaken,
    /// The lines, discount and taxes do not give the total exactly.
    AmountsMismatch,
    /// An amount has more decimals than the currency, or Horae, keeps.
    AmountPrecision,
    UnknownCurrency,
    NegativeTotal,
    /// The invoice's client was not imported.
    ClientMissing,
    UnknownState,
}

/// An entry Harvest billed that keeps what Horae made of it (FR-010).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkConflict {
    /// Where the entry came from: a Harvest id, or a CSV record.
    pub source_location: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harvest_time_entry_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harvest_invoice_id: Option<i64>,
    pub kind: LinkConflictKind,
    /// The Horae invoice the entry is on, for `billed_in_horae`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horae_invoice_number: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkConflictKind {
    BilledInHorae,
    SubmittedInHorae,
}

/// How the run read time entries: in full, or only those changed since the
/// last run. The first run with invoices reads in full whatever was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryScan {
    Full,
    Incremental,
}

/// Conflicts a report keeps, as for [`ID_NOTICES_KEPT`]; the rest are counted.
pub const LINK_CONFLICTS_KEPT: usize = 20;

/// A record created from Harvest that could not take its Harvest id as its id
/// in the Harvest-compatible API (because another record has it, or a native
/// insert could reach it), so it got `api_id` instead (FR-016).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdNotice {
    pub entity: EntityType,
    pub harvest_id: i64,
    /// `None` in a preview: the number it would get is only known on import.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_id: Option<i64>,
}

/// Notices a report keeps; the rest are only counted. Notices are never
/// archived, so they count against the report's 16 KiB budget for good: 20
/// take about 1.4 KB.
pub const ID_NOTICES_KEPT: usize = 20;

/// The result of an import run, returned by every surface (server fn + CLI). A
/// pure data type so it crosses the `#[server]` boundary and compiles on the web
/// target as well as the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ImportReportWire")]
pub struct ImportReport {
    version: u16,
    pub source: SourceKind,
    pub mode: ImportMode,
    pub summary: ImportSummary,
    pub row_errors: Vec<RowError>,
    /// One row per Harvest person the run resolved; bounded by the people in
    /// the source, not by its entries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<ReportPerson>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub id_notices: Vec<IdNotice>,
    /// Notices past [`ID_NOTICES_KEPT`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub omitted_id_notices: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_conflicts: Vec<LinkConflict>,
    /// Conflicts past [`LINK_CONFLICTS_KEPT`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub omitted_link_conflicts: u64,
    /// Imported invoices Harvest no longer lists, left as they are (FR-014).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub invoices_no_longer_listed: u64,
    /// Numbers of imported invoices Harvest deleted, removed because a new
    /// Harvest invoice took their number. Each removal frees a number, so
    /// there are never more than the invoices the run lists.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invoices_removed: Vec<String>,
    /// Numbers of imported drafts Harvest no longer lists, removed with their
    /// time reopened: a deleted draft billed nothing (Q15).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drafts_removed: Vec<String>,
    /// Drafts Harvest no longer lists were not looked for: the connection is
    /// not an administrator's, and Harvest lists only the invoices it may see.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drafts_unchecked: bool,
    /// API runs only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_scan: Option<EntryScan>,
    /// The connected Harvest user is not an administrator. Harvest then
    /// lists only some project and task assignments, so memberships and
    /// rates may be incomplete. API runs only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub limited_access: bool,
    /// The Harvest account has its invoices feature off, so the run read no
    /// invoices. API runs only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invoices_off: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_archive: Option<ErrorArchive>,
}

fn is_zero(count: &u64) -> bool {
    *count == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ErrorArchive {
    count: u64,
    chunks: u64,
}

#[derive(Deserialize)]
struct ImportReportWire {
    #[serde(default = "report_version")]
    version: u16,
    source: SourceKind,
    mode: ImportMode,
    summary: ImportSummary,
    row_errors: Vec<RowError>,
    #[serde(default)]
    people: Vec<ReportPerson>,
    #[serde(default)]
    id_notices: Vec<IdNotice>,
    #[serde(default)]
    omitted_id_notices: u64,
    #[serde(default)]
    link_conflicts: Vec<LinkConflict>,
    #[serde(default)]
    omitted_link_conflicts: u64,
    #[serde(default)]
    invoices_no_longer_listed: u64,
    #[serde(default)]
    invoices_removed: Vec<String>,
    #[serde(default)]
    drafts_removed: Vec<String>,
    #[serde(default)]
    drafts_unchecked: bool,
    #[serde(default)]
    invoice_scan: Option<EntryScan>,
    #[serde(default)]
    limited_access: bool,
    #[serde(default)]
    invoices_off: bool,
    error_archive: Option<ErrorArchive>,
}

fn report_version() -> u16 {
    1
}

impl TryFrom<ImportReportWire> for ImportReport {
    type Error = &'static str;

    fn try_from(wire: ImportReportWire) -> Result<Self, Self::Error> {
        if !matches!(wire.version, 1 | 2) {
            return Err("unsupported import report version");
        }
        if let Some(archive) = &wire.error_archive
            && (wire.version != 2 || archive.count == 0 || archive.chunks == 0)
        {
            return Err("invalid import report error archive");
        }
        let report = Self {
            version: wire.version,
            source: wire.source,
            mode: wire.mode,
            summary: wire.summary,
            row_errors: wire.row_errors,
            people: wire.people,
            id_notices: wire.id_notices,
            omitted_id_notices: wire.omitted_id_notices,
            link_conflicts: wire.link_conflicts,
            omitted_link_conflicts: wire.omitted_link_conflicts,
            invoices_no_longer_listed: wire.invoices_no_longer_listed,
            invoices_removed: wire.invoices_removed,
            drafts_removed: wire.drafts_removed,
            drafts_unchecked: wire.drafts_unchecked,
            invoice_scan: wire.invoice_scan,
            limited_access: wire.limited_access,
            invoices_off: wire.invoices_off,
            error_archive: wire.error_archive,
        };
        if !report.reconciles() {
            return Err("import report error counts do not reconcile");
        }
        Ok(report)
    }
}

impl ImportReport {
    pub fn new(source: SourceKind, mode: ImportMode) -> Self {
        Self {
            version: report_version(),
            source,
            mode,
            summary: ImportSummary::default(),
            row_errors: Vec::new(),
            people: Vec::new(),
            id_notices: Vec::new(),
            omitted_id_notices: 0,
            link_conflicts: Vec::new(),
            omitted_link_conflicts: 0,
            invoices_no_longer_listed: 0,
            invoices_removed: Vec::new(),
            drafts_removed: Vec::new(),
            drafts_unchecked: false,
            invoice_scan: None,
            limited_access: false,
            invoices_off: false,
            error_archive: None,
        }
    }

    /// Whether this run held back the watermarks: a committed API run with
    /// errors, entry or invoice (spec 025, Q10), does not advance them, so the
    /// next run reads every time entry again until the errors are fixed.
    pub fn watermarks_held(&self) -> bool {
        self.source == SourceKind::HarvestApi
            && self.mode == ImportMode::Commit
            && self.error_count() > 0
    }

    pub fn note_conflict(&mut self, conflict: LinkConflict) {
        self.summary.links.conflicts += 1;
        if self.link_conflicts.len() < LINK_CONFLICTS_KEPT {
            self.link_conflicts.push(conflict);
        } else {
            self.omitted_link_conflicts += 1;
        }
    }

    /// Count a Harvest invoice that was not imported, with its detail.
    pub fn record_invoice_error(
        &mut self,
        source_location: String,
        reason: String,
        kind: Option<InvoiceErrorKind>,
    ) {
        self.summary.invoices.errored += 1;
        self.row_errors.push(RowError {
            source_location,
            entity: EntityType::Invoice,
            reason,
            person: None,
            entry_kind: None,
            invoice_kind: kind,
        });
    }

    pub fn note_id(&mut self, mut notice: IdNotice) {
        if self.mode == ImportMode::DryRun {
            notice.api_id = None;
        }
        if self.id_notices.len() < ID_NOTICES_KEPT {
            self.id_notices.push(notice);
        } else {
            self.omitted_id_notices += 1;
        }
    }

    /// Fold one entity outcome into the summary, collecting the error detail when
    /// the outcome is `Errored`.
    pub fn record(&mut self, entity: EntityType, outcome: &RowOutcome) {
        self.summary.counts_mut(entity).record(outcome);
        if let RowOutcome::Errored {
            source_location,
            reason,
            person,
            entry_kind,
        } = outcome
        {
            self.row_errors.push(RowError {
                source_location: source_location.clone(),
                entity,
                reason: reason.clone(),
                person: person.clone(),
                entry_kind: *entry_kind,
                invoice_kind: None,
            });
        }
    }

    /// True when the report's two independent error tallies agree: the per-entity
    /// `errored` counts sum to the inline and archived [`RowError`] details.
    ///
    /// [`Self::record`] writes both from the same outcome — it bumps the entity's
    /// `errored` bucket and pushes a `RowError`. A mismatch therefore means a row
    /// was counted as errored without being reported, or reported without being
    /// counted, which would corrupt the run report (FR-019, FR-021, SC-005).
    pub fn reconciles(&self) -> bool {
        let errored = EntityType::ALL
            .iter()
            .map(|&e| self.summary.counts(e).errored)
            .try_fold(0_u64, u64::checked_add);
        errored.is_some()
            && errored
                == self
                    .archived_error_count()
                    .checked_add(self.row_errors.len() as u64)
    }

    /// Total records that errored across all entity types.
    pub fn error_count(&self) -> u64 {
        self.archived_error_count() + self.row_errors.len() as u64
    }

    pub fn archived_error_count(&self) -> u64 {
        self.error_archive
            .as_ref()
            .map_or(0, |archive| archive.count)
    }

    pub fn archived_error_chunks(&self) -> u64 {
        self.error_archive
            .as_ref()
            .map_or(0, |archive| archive.chunks)
    }

    /// Replace inline details only after the caller has persisted them with the
    /// report. The returned metadata describes all archived details, not a delta.
    pub fn archive_errors(&mut self, total_chunks: u64) -> Result<(), &'static str> {
        if !self.reconciles()
            || self.row_errors.is_empty()
            || total_chunks <= self.archived_error_chunks()
        {
            return Err("invalid import report archive progress");
        }
        self.error_archive = Some(ErrorArchive {
            count: self.error_count(),
            chunks: total_chunks,
        });
        self.row_errors.clear();
        self.version = 2;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archived_errors_and_new_inline_errors_reconcile_across_batches() {
        let mut report = ImportReport::new(SourceKind::Csv, ImportMode::Commit);
        let error = RowOutcome::Errored {
            source_location: "record 1".into(),
            reason: "invalid date".into(),
            person: None,
            entry_kind: None,
        };
        report.record(EntityType::TimeEntry, &error);
        let summary = report.summary;
        assert!(report.archive_errors(0).is_err());
        assert_eq!(report.row_errors.len(), 1);
        report.archive_errors(2).unwrap();
        assert_eq!(report.summary, summary);
        assert_eq!(report.archived_error_count(), 1);
        assert_eq!(report.archived_error_chunks(), 2);
        assert!(report.reconciles());
        report.record(EntityType::Client, &error);
        assert_eq!(report.error_count(), 2);
        assert!(report.reconciles());
        assert!(report.archive_errors(2).is_err());
        assert_eq!(report.row_errors.len(), 1);
        report.archive_errors(3).unwrap();
        assert_eq!(report.error_count(), 2);
        assert!(report.row_errors.is_empty());
        assert!(report.reconciles());
        report.summary.clients.errored += 1;
        assert!(!report.reconciles());
    }

    #[test]
    fn id_notices_are_kept_up_to_a_limit_and_the_rest_counted() {
        let mut report = ImportReport::new(SourceKind::HarvestApi, ImportMode::Commit);
        let notice = |harvest_id| IdNotice {
            entity: EntityType::Client,
            harvest_id,
            api_id: Some(harvest_id + 1),
        };
        for harvest_id in 0..ID_NOTICES_KEPT as i64 + 2 {
            report.note_id(notice(harvest_id));
        }

        assert_eq!(report.id_notices.len(), ID_NOTICES_KEPT);
        assert_eq!(report.id_notices[0], notice(0));
        assert_eq!(report.omitted_id_notices, 2);
    }

    #[test]
    fn a_report_stored_before_invoices_still_loads() {
        let count = r#"{"created":1,"updated":0,"skipped":0,"errored":0}"#;
        let stored = format!(
            r#"{{"version":1,"source":"harvest_api","mode":"Commit","row_errors":[],
                "summary":{{"clients":{count},"projects":{count},"tasks":{count},
                            "people":{count},"time_entries":{count}}}}}"#
        );
        let report: ImportReport = serde_json::from_str(&stored).unwrap();
        assert_eq!(report.summary.invoices, EntityCounts::default());
        assert_eq!(report.summary.links, LinkCounts::default());
        assert!(report.link_conflicts.is_empty());
        assert_eq!(report.invoice_scan, None);
    }

    #[test]
    fn invoice_errors_and_conflicts_are_counted_and_bounded() {
        let mut report = ImportReport::new(SourceKind::HarvestApi, ImportMode::Commit);
        report.record_invoice_error(
            "invoice 9 (1042)".into(),
            "number taken".into(),
            Some(InvoiceErrorKind::NumberTaken),
        );
        assert_eq!(report.summary.invoices.errored, 1);
        assert_eq!(
            report.row_errors[0].invoice_kind,
            Some(InvoiceErrorKind::NumberTaken)
        );
        assert!(report.reconciles());
        for id in 0..LINK_CONFLICTS_KEPT as i64 + 3 {
            report.note_conflict(LinkConflict {
                source_location: format!("time_entry {id}"),
                harvest_time_entry_id: Some(id),
                harvest_invoice_id: Some(9),
                kind: LinkConflictKind::BilledInHorae,
                horae_invoice_number: None,
            });
        }
        assert_eq!(report.link_conflicts.len(), LINK_CONFLICTS_KEPT);
        assert_eq!(report.omitted_link_conflicts, 3);
        assert_eq!(
            report.summary.links.conflicts,
            LINK_CONFLICTS_KEPT as u64 + 3
        );
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["row_errors"][0]["invoice_kind"], "number_taken");
        assert_eq!(json["link_conflicts"][0]["kind"], "billed_in_horae");
    }

    #[test]
    fn import_modes_display_their_wire_names() {
        assert_eq!(ImportMode::DryRun.to_string(), "DryRun");
        assert_eq!(ImportMode::Commit.to_string(), "Commit");
    }

    fn errored(entity: EntityType) -> (EntityType, RowOutcome) {
        (
            entity,
            RowOutcome::Errored {
                source_location: format!("{}:1", entity.as_str()),
                reason: "bad row".into(),
                person: None,
                entry_kind: None,
            },
        )
    }

    #[test]
    fn reconciles_when_errored_counts_match_collected_errors() {
        let mut report = ImportReport::new(SourceKind::Csv, ImportMode::Commit);
        report.record(EntityType::Client, &RowOutcome::Created);
        report.record(EntityType::Project, &RowOutcome::Skipped);
        let (e, o) = errored(EntityType::TimeEntry);
        report.record(e, &o);
        let (e, o) = errored(EntityType::Task);
        report.record(e, &o);

        assert!(report.reconciles());
        assert_eq!(report.error_count(), 2);
    }

    #[test]
    fn does_not_reconcile_when_an_errored_count_has_no_reported_error() {
        // A bucket incremented without a matching `RowError` (the drift the
        // invariant is meant to catch) must fail reconciliation.
        let mut report = ImportReport::new(SourceKind::Csv, ImportMode::Commit);
        report.summary.time_entries.errored = 1;

        assert!(!report.reconciles());
    }
}
