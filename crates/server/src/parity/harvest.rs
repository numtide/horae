//! Harvest's side of a parity run, read on a blocking thread with the
//! importer's HTTP client.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, NaiveDate, SubsecRound, Utc};
use horae_core::importers::harvest::types::HarvestRole;
use horae_core::parity::month_end;
use horae_harvest::http::ApiHttp;
use horae_harvest::v2::{
    ApiClient, ApiCompany, ApiInvoice, ApiProject, ApiTask, ApiTaskAssignment, ApiTimeEntry,
    ApiTimeReportRow, ApiUninvoicedRow, ApiUser, ApiUserAssignment,
};
use tokio::sync::watch;

/// Every record layer 1 and layer 3 compare.
#[derive(Default)]
pub(super) struct Records {
    /// The account they were read from, and the role of who read them.
    pub account: String,
    pub role: Option<HarvestRole>,
    pub company: ApiCompany,
    pub users: Vec<ApiUser>,
    pub clients: Vec<ApiClient>,
    pub projects: Vec<ApiProject>,
    pub tasks: Vec<ApiTask>,
    pub task_assignments: Vec<ApiTaskAssignment>,
    pub user_assignments: Vec<ApiUserAssignment>,
    pub entries: Vec<ApiTimeEntry>,
    /// The entries Harvest changed or created while the run read it: each
    /// as listed again after the reports, and as first listed when it was.
    /// Some reports were read before the change and some after.
    pub changed_during: Vec<ApiTimeEntry>,
    /// Empty when the account does not use Harvest's invoices.
    pub invoices: Vec<ApiInvoice>,
}

impl Records {
    /// Takes the entries listed again after the reports: `entries` holds
    /// each as it is now.
    pub fn list_again(&mut self, entries: Vec<ApiTimeEntry>) {
        for entry in entries {
            match self.entries.iter_mut().find(|first| first.id == entry.id) {
                Some(first) => {
                    let first = std::mem::replace(first, entry.clone());
                    self.changed_during.push(first);
                }
                None => self.entries.push(entry.clone()),
            }
            self.changed_during.push(entry);
        }
    }
}

/// The four time reports of one month, by dimension.
pub(super) struct MonthReports {
    pub month: NaiveDate,
    pub clients: Vec<ApiTimeReportRow>,
    pub projects: Vec<ApiTimeReportRow>,
    pub tasks: Vec<ApiTimeReportRow>,
    pub team: Vec<ApiTimeReportRow>,
}

pub(super) struct Reports {
    pub months: Vec<MonthReports>,
    /// The team report of each week, by its first day.
    pub weeks: Vec<(NaiveDate, Vec<ApiTimeReportRow>)>,
    /// The uninvoiced report of each window.
    pub uninvoiced: Vec<((NaiveDate, NaiveDate), Vec<ApiUninvoicedRow>)>,
    /// The uninvoiced report of the last window with fixed fees: each
    /// fixed-fee project's row holds what is left of its fee. Every window
    /// repeats it, so one is read.
    pub fees: Vec<ApiUninvoicedRow>,
}

/// What the blocking reads need: the client, the credentials and a flag the
/// job sets when it stops.
pub(super) struct Reader {
    pub http: ApiHttp,
    pub access: String,
    pub account: String,
    pub stopped: Arc<AtomicBool>,
}

impl Reader {
    pub fn new(http: ApiHttp, access: String, account: String, stopped: Arc<AtomicBool>) -> Self {
        Self {
            http,
            access,
            account,
            stopped,
        }
    }

    /// Every page of a collection. The client's per-account limiter, shared
    /// with the importer and the mirror, paces the pages; those under
    /// `reports/` count against the Reports API limit.
    fn list<T: serde::de::DeserializeOwned>(
        &mut self,
        collection: &str,
        filters: &[(&str, String)],
    ) -> anyhow::Result<Vec<T>> {
        let stopped = self.stopped.clone();
        let mut all = Vec::new();
        self.http.list(
            &self.access,
            &self.account,
            collection,
            filters,
            move || stopped.load(Ordering::Relaxed),
            |records| {
                all.extend(records);
                Ok(())
            },
        )?;
        Ok(all)
    }

    pub fn records(&mut self) -> anyhow::Result<Records> {
        // Before the records: a promotion during the run must not count for it.
        let me = self.http.me(&self.access, &self.account)?;
        let stopped = self.stopped.clone();
        let company = self.http.company(&self.access, &self.account, move || {
            stopped.load(Ordering::Relaxed)
        })?;
        let invoices = if company.invoice_feature {
            self.list("invoices", &[])?
        } else {
            Vec::new()
        };
        Ok(Records {
            account: self.account.clone(),
            role: HarvestRole::of(&me.access_roles),
            users: self.list("users", &[])?,
            clients: self.list("clients", &[])?,
            projects: self.list("projects", &[])?,
            tasks: self.list("tasks", &[])?,
            task_assignments: self.list("task_assignments", &[])?,
            user_assignments: self.list("user_assignments", &[])?,
            entries: self.list("time_entries", &[])?,
            changed_during: Vec::new(),
            invoices,
            company,
        })
    }

    /// The time entries changed or created after `since`.
    pub fn entries_since(&mut self, since: DateTime<Utc>) -> anyhow::Result<Vec<ApiTimeEntry>> {
        // Whole seconds, as Harvest writes its own times.
        let since = since.trunc_subsecs(0).to_rfc3339();
        self.list("time_entries", &[("updated_since", since)])
    }

    /// One report, counted in `read` once it is.
    fn report<T: serde::de::DeserializeOwned>(
        &mut self,
        report: &str,
        filters: &[(&str, String)],
        read: &watch::Sender<i32>,
    ) -> anyhow::Result<Vec<T>> {
        let rows = self.list(report, filters)?;
        read.send_modify(|read| *read += 1);
        Ok(rows)
    }

    pub fn reports(
        &mut self,
        months: &[NaiveDate],
        weeks: &[(NaiveDate, NaiveDate)],
        windows: &[(NaiveDate, NaiveDate)],
        read: &watch::Sender<i32>,
    ) -> anyhow::Result<Reports> {
        let with_fees = |from: NaiveDate, to: NaiveDate, fees: bool| {
            vec![
                ("from", from.format("%Y%m%d").to_string()),
                ("to", to.format("%Y%m%d").to_string()),
                ("include_fixed_fee", fees.to_string()),
            ]
        };
        // Time is compared without fixed fees, the fees on their own.
        let range = |from, to| with_fees(from, to, false);
        let mut month_reports = Vec::with_capacity(months.len());
        for &month in months {
            let filters = range(month, month_end(month));
            month_reports.push(MonthReports {
                month,
                clients: self.report("reports/time/clients", &filters, read)?,
                projects: self.report("reports/time/projects", &filters, read)?,
                tasks: self.report("reports/time/tasks", &filters, read)?,
                team: self.report("reports/time/team", &filters, read)?,
            });
        }
        let mut week_reports = Vec::with_capacity(weeks.len());
        for &(first, last) in weeks {
            let rows = self.report("reports/time/team", &range(first, last), read)?;
            week_reports.push((first, rows));
        }
        let mut uninvoiced = Vec::with_capacity(windows.len());
        for &(from, to) in windows {
            let rows = self.report("reports/uninvoiced", &range(from, to), read)?;
            uninvoiced.push(((from, to), rows));
        }
        let fees = match windows.last() {
            Some(&(from, to)) => {
                self.report("reports/uninvoiced", &with_fees(from, to, true), read)?
            }
            None => Vec::new(),
        };
        Ok(Reports {
            months: month_reports,
            weeks: week_reports,
            uninvoiced,
            fees,
        })
    }
}

/// Windows of at most 365 days from `earliest` to `today` (the Reports API
/// refuses longer ranges).
pub(super) fn windows(earliest: NaiveDate, today: NaiveDate) -> Vec<(NaiveDate, NaiveDate)> {
    let mut windows = Vec::new();
    let mut from = earliest.min(today);
    loop {
        let to = (from + chrono::Duration::days(364)).min(today);
        windows.push((from, to));
        if to >= today {
            return windows;
        }
        from = to + chrono::Duration::days(1);
    }
}
