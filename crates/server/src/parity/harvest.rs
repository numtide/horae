//! Harvest's side of a parity run, read on a blocking thread with the
//! importer's HTTP client.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use horae_core::parity::{month_end, report_wait};
use horae_harvest::http::ApiHttp;
use horae_harvest::v2::{
    ApiClient, ApiCompany, ApiInvoice, ApiProject, ApiTask, ApiTaskAssignment, ApiTimeEntry,
    ApiTimeReportRow, ApiUninvoicedRow, ApiUser, ApiUserAssignment,
};

/// Every record layer 1 and layer 3 compare.
#[derive(Default)]
pub(super) struct Records {
    pub company: ApiCompany,
    pub users: Vec<ApiUser>,
    pub clients: Vec<ApiClient>,
    pub projects: Vec<ApiProject>,
    pub tasks: Vec<ApiTask>,
    pub task_assignments: Vec<ApiTaskAssignment>,
    pub user_assignments: Vec<ApiUserAssignment>,
    pub entries: Vec<ApiTimeEntry>,
    /// Empty when the account does not use Harvest's invoices.
    pub invoices: Vec<ApiInvoice>,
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
}

/// What the blocking reads need: the client, the credentials and a flag the
/// job sets when it stops.
pub(super) struct Reader {
    pub http: ApiHttp,
    pub access: String,
    pub account: String,
    pub stopped: Arc<AtomicBool>,
    /// When each report request was sent, to keep under the Reports API limit.
    report_clock: (Instant, Vec<Duration>),
}

impl Reader {
    pub fn new(http: ApiHttp, access: String, account: String, stopped: Arc<AtomicBool>) -> Self {
        Self {
            http,
            access,
            account,
            stopped,
            report_clock: (Instant::now(), Vec::new()),
        }
    }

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
            users: self.list("users", &[])?,
            clients: self.list("clients", &[])?,
            projects: self.list("projects", &[])?,
            tasks: self.list("tasks", &[])?,
            task_assignments: self.list("task_assignments", &[])?,
            user_assignments: self.list("user_assignments", &[])?,
            entries: self.list("time_entries", &[])?,
            invoices,
            company,
        })
    }

    /// One report request, waiting first if the window is full.
    fn report<T: serde::de::DeserializeOwned>(
        &mut self,
        collection: &str,
        filters: &[(&str, String)],
    ) -> anyhow::Result<Vec<T>> {
        let (origin, sent) = &self.report_clock;
        let wait = report_wait(sent, origin.elapsed());
        let until = Instant::now() + wait;
        while Instant::now() < until {
            anyhow::ensure!(!self.stopped.load(Ordering::Relaxed), "parity run stopped");
            std::thread::sleep((until - Instant::now()).min(Duration::from_millis(200)));
        }
        let now = self.report_clock.0.elapsed();
        self.report_clock.1.push(now);
        self.list(collection, filters)
    }

    pub fn reports(
        &mut self,
        months: &[NaiveDate],
        weeks: &[(NaiveDate, NaiveDate)],
        windows: &[(NaiveDate, NaiveDate)],
    ) -> anyhow::Result<Reports> {
        let range = |from: NaiveDate, to: NaiveDate| {
            vec![
                ("from", from.format("%Y%m%d").to_string()),
                ("to", to.format("%Y%m%d").to_string()),
                // Fixed fees are compared in the invoice layer (research R-8).
                ("include_fixed_fee", "false".to_owned()),
            ]
        };
        let mut month_reports = Vec::with_capacity(months.len());
        for &month in months {
            let filters = range(month, month_end(month));
            month_reports.push(MonthReports {
                month,
                clients: self.report("reports/time/clients", &filters)?,
                projects: self.report("reports/time/projects", &filters)?,
                tasks: self.report("reports/time/tasks", &filters)?,
                team: self.report("reports/time/team", &filters)?,
            });
        }
        let mut week_reports = Vec::with_capacity(weeks.len());
        for &(first, last) in weeks {
            week_reports.push((
                first,
                self.report("reports/time/team", &range(first, last))?,
            ));
        }
        let mut uninvoiced = Vec::with_capacity(windows.len());
        for &(from, to) in windows {
            uninvoiced.push((
                (from, to),
                self.report("reports/uninvoiced", &range(from, to))?,
            ));
        }
        Ok(Reports {
            months: month_reports,
            weeks: week_reports,
            uninvoiced,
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
