//! The Harvest mirror's status and pass reports (spec 027, contracts/mirror.md).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// What a pass reads from Harvest, in the order it reads them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorEntity {
    Person,
    Client,
    Project,
    Task,
    TaskAssignment,
    UserAssignment,
    Invoice,
    TimeEntry,
    /// Read and counted as unsupported until spec 016.
    Expense,
    /// Read and counted as unsupported.
    Estimate,
}

impl MirrorEntity {
    pub const PASS_ORDER: [Self; 10] = [
        Self::Person,
        Self::Client,
        Self::Project,
        Self::Task,
        Self::TaskAssignment,
        Self::UserAssignment,
        Self::Invoice,
        Self::TimeEntry,
        Self::Expense,
        Self::Estimate,
    ];

    /// The entity's key in `harvest_credentials.synced_watermark`, and its
    /// `harvest_entity_type` for those Horae keeps provenance of.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Client => "client",
            Self::Project => "project",
            Self::Task => "task",
            Self::TaskAssignment => "task_assignment",
            Self::UserAssignment => "user_assignment",
            Self::Invoice => "invoice",
            Self::TimeEntry => "time_entry",
            Self::Expense => "expense",
            Self::Estimate => "estimate",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorState {
    On,
    Paused,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    Administrator,
    ConnectionRefused,
    AuthorityLost,
}

/// An incremental pass reads what changed since each entity's watermark; a
/// full pass reads everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PassScope {
    Incremental,
    Full,
}

/// One entity's step in a pass. `deferred` records wait for a parent Harvest
/// created after the pass read that parent's step: the watermark stays
/// before them, as before an error, without their being errors. `running` timers are left for the pass after
/// they stop, which moves them in Harvest, so they hold nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorEntityCounts {
    pub entity: MirrorEntity,
    pub created: u64,
    pub updated: u64,
    pub skipped: u64,
    pub unsupported: u64,
    pub deferred: u64,
    #[serde(default)]
    pub running: u64,
    pub errored: u64,
}

impl MirrorEntityCounts {
    pub fn new(entity: MirrorEntity) -> Self {
        Self {
            entity,
            created: 0,
            updated: 0,
            skipped: 0,
            unsupported: 0,
            deferred: 0,
            running: 0,
            errored: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorWatermark {
    pub entity: MirrorEntity,
    pub at: DateTime<Utc>,
    /// How old the mark is (status only), and whether the step stored it
    /// before a failed or deferred record, or kept the old one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_secs: Option<i64>,
    #[serde(default)]
    pub held: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorRecordError {
    pub entity: MirrorEntity,
    /// Where in Harvest, for example `time_entry 42`.
    pub location: String,
    pub reason: String,
}

/// A pass job's report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorPassReport {
    pub scope: PassScope,
    pub entities: Vec<MirrorEntityCounts>,
    /// The watermarks this pass advanced.
    pub watermarks: Vec<MirrorWatermark>,
    pub errors: Vec<MirrorRecordError>,
    /// Errors past the first [`MirrorPassReport::ERRORS_KEPT`].
    pub omitted_errors: u64,
    /// The records deferred, and why, as many as errors are kept.
    #[serde(default)]
    pub deferred: Vec<MirrorRecordError>,
    #[serde(default)]
    pub omitted_deferred: u64,
    /// Set when the pass found the mirror off or paused and did nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle: Option<MirrorState>,
    /// The connected Harvest user is not an administrator: Harvest lists only
    /// some assignments, so memberships and rates may be incomplete.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub limited_access: bool,
    /// The Harvest account has its invoices feature off: the pass read none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invoices_off: bool,
    /// Numbers of imported drafts Harvest no longer lists, removed by the
    /// pass with their time reopened.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drafts_removed: Vec<String>,
    /// Drafts Harvest no longer lists were not looked for, as the connection
    /// is not an administrator's (`limited_access`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drafts_unchecked: bool,
    /// The time entries the pass replayed through Horae's operations.
    #[serde(default)]
    pub operations: ReplayCounts,
}

/// Outcomes of a pass's replays (spec 027, research R-12).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReplayCounts {
    pub equal: u64,
    pub different: u64,
    pub refused: u64,
    pub skipped: u64,
    /// Replays that failed for a transient reason twice (a lost connection,
    /// a timeout, a serialization failure); they raise no finding.
    pub errored: u64,
    /// Entries past the pass's replay cap.
    pub not_replayed: u64,
}

impl ReplayCounts {
    /// The replays that ran the operation, which is what the cap limits.
    pub fn ran(&self) -> u64 {
        self.equal + self.different + self.refused + self.errored
    }
}

impl MirrorPassReport {
    /// Keeps a report inside the queue's 16 KiB budget.
    pub const ERRORS_KEPT: usize = 50;

    pub fn new(scope: PassScope) -> Self {
        Self {
            scope,
            entities: Vec::new(),
            watermarks: Vec::new(),
            errors: Vec::new(),
            omitted_errors: 0,
            deferred: Vec::new(),
            omitted_deferred: 0,
            idle: None,
            limited_access: false,
            invoices_off: false,
            drafts_removed: Vec::new(),
            drafts_unchecked: false,
            operations: ReplayCounts::default(),
        }
    }

    pub fn counts(&self, entity: MirrorEntity) -> Option<&MirrorEntityCounts> {
        self.entities.iter().find(|counts| counts.entity == entity)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorAuthority {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorLastPass {
    pub job_id: Uuid,
    pub status: String,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub report: Option<MirrorPassReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorJobError {
    pub job_id: Uuid,
    pub at: DateTime<Utc>,
    pub message: String,
}

/// What Harvest says that the mirror does not apply, because it changes who
/// can do what in Horae: an administrator settles it by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DifferenceKind {
    /// Harvest ended the person's membership of the project, but Horae holds
    /// cost rates or task memberships for it that removing it would delete.
    Member,
    /// Harvest's project manager flag differs from Horae's designation.
    Manager,
    Email,
    Active,
    /// How Harvest bills a Horae project the mirror matched rather than
    /// created: the mirror leaves its billing to Horae. Names no person.
    Billing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorDifference {
    pub kind: DifferenceKind,
    /// `None` for a [`DifferenceKind::Billing`] difference.
    pub person_id: Option<Uuid>,
    pub person_name: Option<String>,
    pub project_id: Option<Uuid>,
    pub project_name: Option<String>,
    pub harvest_value: String,
    pub horae_value: String,
    pub seen_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorStatus {
    pub state: MirrorState,
    pub pause_reason: Option<PauseReason>,
    /// Harvest refused the connection and nobody has reconnected since, so
    /// the mirror cannot resume yet.
    #[serde(default)]
    pub reconnect_required: bool,
    pub interval_secs: i32,
    pub authority: Option<MirrorAuthority>,
    pub enabled_at: Option<DateTime<Utc>>,
    pub last_pass: Option<MirrorLastPass>,
    pub last_success_at: Option<DateTime<Utc>>,
    /// Now minus the oldest entity watermark.
    pub lag_secs: Option<i64>,
    pub watermarks: Vec<MirrorWatermark>,
    /// Failed passes, the latest ten.
    pub recent_errors: Vec<MirrorJobError>,
    pub next_pass_at: Option<DateTime<Utc>>,
    pub rate_limit_wait_until: Option<DateTime<Utc>>,
    pub clock_skew_secs: Option<i64>,
    pub differences: Vec<MirrorDifference>,
    /// Whether this server runs the mirror (`HORAE_HARVEST_MIRROR`). Off with
    /// the mirror on, passes wait and records stay read only.
    #[serde(default)]
    pub server_switch: bool,
    /// The last pass found the connected Harvest user not an administrator:
    /// memberships and rates may be incomplete.
    pub limited_access: bool,
    /// When a pass last left time entries unreplayed because it hit its replay cap.
    #[serde(default)]
    pub replay_cap_reached_at: Option<DateTime<Utc>>,
    /// While the mirror is off, what has to happen before it can be turned on.
    #[serde(default)]
    pub needs: Option<MirrorNeed>,
}

/// What turning the mirror on waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MirrorNeed {
    Connection,
    /// Harvest refused the connection.
    Reconnection,
    /// A check of the connection: its user's role in Harvest is not known.
    ConnectionCheck,
    /// A connection of a Harvest administrator.
    Administrator,
    /// A finished full import of the connected account.
    Import,
    /// The queued and running imports to finish.
    ImportEnd,
    /// A parity check of every month since the last import.
    ParityCheck,
    /// What parity found: the differences nothing explains, and the new ones.
    Differences {
        unexplained: i32,
        new: i32,
    },
}
