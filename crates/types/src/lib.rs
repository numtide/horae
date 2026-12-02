pub mod api_tokens;
pub mod approval;
pub mod assignment;
pub mod client;
pub mod harvest_mirror;
pub mod harvest_parity;
pub mod invoice;
pub mod jobs;
pub mod oauth;
pub mod oauth_apps;
pub mod organization;
pub mod own_permissions;
pub mod people;
pub mod permission_audit;
pub mod permission_editor;
pub mod project;
pub mod project_creation;
pub mod project_managers;
pub mod project_people;
pub mod scoped_time;
pub mod task;
pub mod time_entry;
pub mod time_report;
pub mod user;

pub use approval::{Approval, ApprovalSummary};
pub use assignment::Assignment;
pub use client::Client;
pub use invoice::{Invoice, InvoiceWithLines};
pub use jobs::{
    CommitAvailability, ErrorGroup, ErrorSummary, HarvestCollection, JobErrorKind, JobStatus,
    MissingPerson, RetryAvailability,
};
pub use organization::{OrgBranding, branding_value_error};
pub use project::{Project, ProjectBudgetOverview, ProjectDetails, ProjectTagLink};
pub use task::Task;
pub use time_entry::TimeEntry;

/// Per-project tracked totals: all logged minutes, and the billable amount in
/// cents (rates resolved via FR-024). Powers the Projects overview's Spent column.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectSpend {
    pub project_id: uuid::Uuid,
    pub spent_minutes: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spent_cents: Option<i64>,
}

// ── Report DTOs ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReportRow {
    /// ID of the project, task, client or person selected as the dimension.
    /// Together with `currency`, this identifies the row independently of its label.
    pub group_id: uuid::Uuid,
    pub label: String,
    pub total_minutes: i64,
    pub rounded_minutes: i64,
    pub billable_minutes: i64,
    /// Billing is partitioned by currency; cost has its own organization currency.
    /// Absent if the viewer may not read the rate of every entry in the group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billable_cents: Option<i64>,
    /// Absent unless the viewer may read every cost rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_cents: Option<i64>,
    pub currency: String,
    pub cost_currency: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DetailedReportRow {
    pub spent_date: chrono::NaiveDate,
    pub project_name: String,
    pub task_name: String,
    pub user_name: String,
    pub minutes: i32,
    pub rounded_minutes: Option<i32>,
    pub billable: bool,
    pub notes: Option<String>,
}
