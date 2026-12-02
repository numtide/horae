//! Harvest's side of a parity run, read on a blocking thread with the
//! importer's HTTP client.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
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
}

/// Offsets from the clock's origin of each report page sent, per account.
type PagesSent = HashMap<String, Vec<Duration>>;

/// When each report page was requested, per Harvest account, since the
/// process started: shared by every run, so an on-demand run right after
/// the nightly one still keeps under the Reports API limit.
// shortcut: one process's clock; adopt the mirror's shared limiter (#496) once it lands.
static REPORT_PAGES: LazyLock<(Instant, Mutex<PagesSent>)> =
    LazyLock::new(|| (Instant::now(), Mutex::new(HashMap::new())));

/// Waits until a report page may be requested for `account`, then records
/// it.
fn pace(account: &str, stopped: &AtomicBool) -> anyhow::Result<()> {
    let (origin, pages) = &*REPORT_PAGES;
    loop {
        let wait = {
            let mut pages = pages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let sent = pages.entry(account.to_owned()).or_default();
            let now = origin.elapsed();
            sent.retain(|at| now.saturating_sub(*at) < horae_core::parity::REPORT_WINDOW);
            let wait = report_wait(sent, now);
            if wait.is_zero() {
                sent.push(now);
                return Ok(());
            }
            wait
        };
        anyhow::ensure!(!stopped.load(Ordering::Relaxed), "parity run stopped");
        std::thread::sleep(wait.min(Duration::from_millis(200)));
    }
}

/// Forgets `account`'s report pages, so a test can run many nights
/// without waiting out the real window.
#[cfg(test)]
pub(super) fn forget_report_pages(account: &str) {
    let (_, pages) = &*REPORT_PAGES;
    pages
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(account);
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

    /// Every page of a collection; a report's pages are paced, each one
    /// counted against the Reports API limit.
    fn list<T: serde::de::DeserializeOwned>(
        &mut self,
        collection: &str,
        filters: &[(&str, String)],
        report: bool,
    ) -> anyhow::Result<Vec<T>> {
        let stopped = self.stopped.clone();
        let paced = self.stopped.clone();
        let account = self.account.clone();
        if report {
            pace(&account, &paced)?;
        }
        let mut all = Vec::new();
        self.http.list(
            &self.access,
            &self.account,
            collection,
            filters,
            move || stopped.load(Ordering::Relaxed),
            |records| {
                // A full page may have a next one: wait for its slot.
                let full = records.len() >= horae_harvest::http::MAX_PAGE_RECORDS;
                all.extend(records);
                if report && full {
                    pace(&account, &paced)?;
                }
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
            self.list("invoices", &[], false)?
        } else {
            Vec::new()
        };
        Ok(Records {
            users: self.list("users", &[], false)?,
            clients: self.list("clients", &[], false)?,
            projects: self.list("projects", &[], false)?,
            tasks: self.list("tasks", &[], false)?,
            task_assignments: self.list("task_assignments", &[], false)?,
            user_assignments: self.list("user_assignments", &[], false)?,
            entries: self.list("time_entries", &[], false)?,
            invoices,
            company,
        })
    }

    fn report<T: serde::de::DeserializeOwned>(
        &mut self,
        collection: &str,
        filters: &[(&str, String)],
    ) -> anyhow::Result<Vec<T>> {
        self.list(collection, filters, true)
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
