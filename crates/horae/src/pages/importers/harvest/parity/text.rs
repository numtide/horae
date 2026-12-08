//! What the parity page says of a run: its verdict, its figures, and the
//! names of causes, records and values.

use dioxus::prelude::ServerFnError;
use horae_core::money::{format_cents, parse_cents};

use crate::i18n::Tr;
use crate::models::harvest_parity::{
    ParityAmount, ParityCause, ParityDifferences, ParityExplained, ParityField, ParityGroup,
    ParityImpact, ParityLink, ParityMonths, ParityOverview, ParityRunSummary, ParitySubject,
    ParityValueKind,
};
use uuid::Uuid;

pub(super) const WHEN: &str = "%d %b %Y, %H:%M";
pub(super) const DAY_TIME: &str = "%d %b, %H:%M";
pub(super) const DAY: &str = "%d %b";
const DATE: &str = "%d %b %Y";
/// A figure there is none of.
pub(super) const NONE: &str = "–";

/// Whether the mirror can be turned on, at a glance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    Ready,
    NotReady,
    Checking,
    /// The latest check failed; any results are an earlier one's.
    Failed,
    NoCheck,
    /// Nothing has been imported to check.
    Unavailable,
}

impl Verdict {
    pub(super) fn of(overview: &ParityOverview) -> Self {
        if overview.checking {
            return Self::Checking;
        }
        match overview.runs.first() {
            None if overview.ready => Self::NoCheck,
            None => Self::Unavailable,
            Some(run) if run.status == "failed" => Self::Failed,
            Some(_) if overview.mirror_ready => Self::Ready,
            Some(_) => Self::NotReady,
        }
    }

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::NotReady => "not_ready",
            Self::Checking => "checking",
            Self::Failed => "failed",
            Self::NoCheck => "no_check",
            Self::Unavailable => "unavailable",
        }
    }

    pub(super) fn tone(self) -> &'static str {
        match self {
            Self::Ready => "success",
            Self::NotReady | Self::Failed => "danger",
            Self::Checking => "info",
            Self::NoCheck | Self::Unavailable => "neutral",
        }
    }
}

/// What a check under way is doing. Its job's own phase is the same from start
/// to end, so the run's counts say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    /// Queued: no run yet.
    Waiting,
    /// Harvest's records, whose number is not known beforehand.
    Records,
    Reports {
        read: i32,
        total: i32,
    },
    /// All of Harvest is read.
    Comparing,
}

impl Stage {
    pub(super) fn of(run: Option<&ParityRunSummary>) -> Self {
        match run.map(|run| (run.reports_read, run.reports_total)) {
            None => Self::Waiting,
            Some((_, None)) => Self::Records,
            Some((read, Some(total))) if read < total => Self::Reports { read, total },
            Some(_) => Self::Comparing,
        }
    }

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Records => "records",
            Self::Reports { .. } => "reports",
            Self::Comparing => "comparing",
        }
    }
}

/// The months the page's main action checks: every one until the mirror is
/// ready, which no nightly check can make it.
pub(super) fn months_to_run(overview: &ParityOverview) -> ParityMonths {
    if overview.mirror_ready {
        ParityMonths::Nightly
    } else {
        ParityMonths::All
    }
}

pub(super) fn completed(run: &ParityRunSummary) -> bool {
    matches!(run.status.as_str(), "succeeded" | "partial")
}

/// The run to show: the one selected, or the latest completed.
pub(super) fn shown_run(
    overview: &ParityOverview,
    selected: Option<Uuid>,
) -> Option<&ParityRunSummary> {
    let mut runs = overview.runs.iter().filter(|run| completed(run));
    runs.clone()
        .find(|run| Some(run.id) == selected)
        .or_else(|| runs.next())
}

/// The nightly time the check is first turned on with.
pub(super) const NIGHTLY_AT: &str = "02:30";

/// The time to turn the nightly check on at: the one it had, if any.
pub(super) fn nightly_time(overview: &ParityOverview) -> &str {
    match &overview.schedule {
        Some(schedule) if !schedule.local_time.is_empty() => &schedule.local_time,
        _ => NIGHTLY_AT,
    }
}

/// Whether the server refused a read, as against failing to answer it.
pub(super) fn refused(error: &ServerFnError) -> bool {
    const UNAUTHORIZED: u16 = 401;
    crate::components::screen_state::is_refusal(error)
        || matches!(
            error,
            ServerFnError::ServerError {
                code: UNAUTHORIZED,
                ..
            }
        )
}

/// Whether a run's findings have been deleted: they go before it does.
pub(super) fn gone(run: &ParityRunSummary, found: &ParityDifferences) -> bool {
    found.groups.is_empty() && !clean(run)
}

/// Nothing unexplained and nothing new.
pub(super) fn clean(run: &ParityRunSummary) -> bool {
    run.unexplained == 0 && run.pending == 0
}

/// The completed runs up to `run`, newest first.
fn up_to<'a>(
    runs: &'a [ParityRunSummary],
    run: &ParityRunSummary,
) -> impl Iterator<Item = &'a ParityRunSummary> {
    let id = run.id;
    runs.iter()
        .skip_while(move |other| other.id != id)
        .filter(|run| completed(run))
}

/// The completed run before `run`.
pub(super) fn previous<'a>(
    runs: &'a [ParityRunSummary],
    run: &ParityRunSummary,
) -> Option<&'a ParityRunSummary> {
    up_to(runs, run).nth(1)
}

/// Completed runs in a row, up to `run`, with nothing different.
pub(super) fn clean_checks(runs: &[ParityRunSummary], run: &ParityRunSummary) -> i64 {
    up_to(runs, run).take_while(|run| clean(run)).count() as i64
}

/// Everything the run looked at.
pub(super) fn compared(run: &ParityRunSummary) -> i64 {
    run.counts
        .values()
        .map(|layer| {
            layer.equal
                + layer.missing_in_horae
                + layer.extra_in_horae
                + layer.different
                + layer.refused
                + layer.known.values().sum::<i64>()
        })
        .sum()
}

/// The results explained or not compared, replays that were skipped among
/// the latter: they raise no finding.
pub(super) fn explained(run: &ParityRunSummary, found: &ParityDifferences) -> Vec<ParityExplained> {
    let mut rows = found.explained.clone();
    let skipped = run.counts.values().map(|layer| layer.skipped).sum();
    if skipped > 0 {
        rows.push(ParityExplained {
            rule: "skipped".to_owned(),
            not_compared: true,
            records: skipped,
            impact: ParityImpact::default(),
        });
    }
    rows
}

pub(super) fn download_href(run: &ParityRunSummary) -> String {
    format!("/api/import/harvest/parity/{}/findings.csv", run.id)
}

/// A whole number with its thousands grouped.
pub(super) fn count(n: i64) -> String {
    let text = money(n.saturating_mul(100));
    text.trim_end_matches(".00").to_owned()
}

/// Minutes as `H:MM`, negative ones with their sign.
pub(super) fn hours(minutes: i64) -> String {
    let sign = if minutes < 0 { "−" } else { "" };
    let text = horae_core::duration::format_hhmm(minutes.saturating_abs());
    format!("{sign}{text}")
}

/// An amount without its currency, named beside it.
pub(super) fn money(cents: i64) -> String {
    format_cents(cents, "").trim().replace('-', "−")
}

/// Amounts with their currencies, or nothing.
pub(super) fn amounts(amounts: &[ParityAmount]) -> String {
    let texts: Vec<_> = amounts
        .iter()
        .map(|amount| format_cents(amount.cents, &amount.currency))
        .collect();
    texts.join(" · ")
}

/// `text`, or a dash when there is none.
pub(super) fn or_none(text: String) -> String {
    if text.is_empty() {
        NONE.to_owned()
    } else {
        text
    }
}

pub(super) fn entity_label(tr: Tr, entity: &str) -> String {
    tr.harvest_parity_entity(entity.to_owned())
}

/// A field's name; one the catalog lacks reads as it is stored.
pub(super) fn field_label(tr: Tr, field: &str) -> String {
    let words = field.replace('_', " ");
    let mut chars = words.chars();
    let name: String = chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .chain(chars)
        .collect();
    tr.harvest_parity_field(field.to_owned(), name)
}

/// What went wrong, in a few words.
pub(super) fn cause_title(tr: Tr, cause: &ParityCause) -> String {
    let ParityCause {
        layer,
        entity,
        class,
        cause,
    } = cause;
    if layer == "operations" {
        return tr.harvest_parity_cause_replay(format!("{cause}-{class}"));
    }
    // A missing or extra total is named by what it totals, when it says.
    let what = if cause.is_empty() { entity } else { cause };
    match class.as_str() {
        "missing_in_horae" => tr.harvest_parity_cause_missing(what.clone()),
        "extra_in_horae" => tr.harvest_parity_cause_extra(what.clone()),
        _ => {
            let key = if cause.is_empty() {
                entity.clone()
            } else {
                format!("{entity}-{cause}")
            };
            let field = field_label(tr, cause);
            tr.harvest_parity_cause_different(entity_label(tr, entity), field, key)
        }
    }
}

/// How many of what a group holds.
pub(super) fn group_size(tr: Tr, group: &ParityGroup) -> String {
    let what = match group.cause.layer.as_str() {
        "operations" => "change",
        "totals" => "total",
        _ => group.cause.entity.as_str(),
    };
    tr.harvest_parity_group_size(group.records, what.to_owned())
}

/// A record's name, and the line under it without its Harvest id.
pub(super) fn subject_lines(tr: Tr, subject: &ParitySubject) -> (String, Vec<String>) {
    let ParitySubject {
        name,
        person,
        client,
        project,
        task,
        date,
        month,
        week,
    } = subject;
    let date = date.map(|date| date.format(DATE).to_string());
    let period = month
        .map(|month| month.format("%b %Y").to_string())
        .or_else(|| week.map(|week| tr.harvest_parity_week_of(week.format(DATE).to_string())));
    let present = |parts: &[&Option<String>]| -> Vec<String> {
        parts.iter().filter_map(|part| (*part).clone()).collect()
    };
    let (title, under) = if name.is_some() {
        (present(&[name]), present(&[client, &date]))
    } else if date.is_some() {
        (present(&[person, project]), present(&[task, &date]))
    } else {
        (
            present(&[project, task, person, client, &period]),
            Vec::new(),
        )
    };
    (title.join(" · "), under)
}

/// The path of the screen that shows a record. A path rather than a `Route`,
/// so the importer does not depend on every other page; `route.rs` tests that
/// each one leads where it says.
pub(crate) fn link_path(link: ParityLink) -> String {
    match link {
        ParityLink::TimeEntry { user_id, date } => {
            format!("/timesheet/day/{date}?span=week&user={user_id}")
        }
        ParityLink::Client(id) => format!("/clients/{id}"),
        ParityLink::Project(id) => format!("/projects/{id}"),
        ParityLink::Task(_) => "/tasks".to_owned(),
        ParityLink::Person(_) => "/people".to_owned(),
        ParityLink::Invoice(id) => format!("/invoices/{id}"),
    }
}

/// A field's value as text.
pub(super) fn value(tr: Tr, kind: ParityValueKind, text: &str) -> String {
    let shown = match kind {
        ParityValueKind::Minutes => text.parse().ok().map(hours),
        ParityValueKind::Money => parse_cents(text).ok().map(money),
        ParityValueKind::Text => {
            matches!(text, "true" | "false").then(|| tr.harvest_parity_value(text.to_owned()))
        }
    };
    or_none(shown.unwrap_or_else(|| text.to_owned()))
}

/// How far Horae is from Harvest in a field that can be subtracted.
pub(super) fn off(field: &ParityField) -> String {
    let gap = |parse: fn(&str) -> Option<i64>| {
        let side = |text: &str| {
            if text.is_empty() {
                Some(0)
            } else {
                parse(text)
            }
        };
        Some(side(&field.horae)? - side(&field.harvest)?)
    };
    let signed = |gap: i64, text: String| if gap > 0 { format!("+{text}") } else { text };
    let text = match field.kind {
        ParityValueKind::Minutes => {
            gap(|text| text.parse().ok()).map(|gap| signed(gap, hours(gap)))
        }
        ParityValueKind::Money => {
            gap(|text| parse_cents(text).ok()).map(|gap| signed(gap, money(gap)))
        }
        ParityValueKind::Text => None,
    };
    text.unwrap_or_else(|| NONE.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::harvest_parity::LayerCounts;
    use chrono::{DateTime, NaiveDate};

    fn run(status: &str, unexplained: i32, pending: i32) -> ParityRunSummary {
        ParityRunSummary {
            id: Uuid::now_v7(),
            job_id: Uuid::now_v7(),
            started_at: DateTime::UNIX_EPOCH,
            finished_at: None,
            status: status.into(),
            snapshot_at: None,
            months: Vec::new(),
            weeks: Vec::new(),
            harvest_rounding: "off".into(),
            horae_rounding: "off".into(),
            counts: [(
                "records".to_owned(),
                LayerCounts {
                    equal: 1_000,
                    different: 2,
                    ..LayerCounts::default()
                },
            )]
            .into(),
            not_imported: Vec::new(),
            expenses_excluded: Vec::new(),
            pending,
            unexplained,
            error: None,
            months_mode: ParityMonths::Nightly,
            reports_read: 0,
            reports_total: None,
        }
    }

    fn overview(runs: Vec<ParityRunSummary>) -> ParityOverview {
        ParityOverview {
            schedule: None,
            runs,
            days_since_unexplained: None,
            ready: true,
            checking: false,
            mirror_ready: false,
        }
    }

    #[test]
    fn the_verdict_follows_the_latest_check() {
        let mut none = overview(Vec::new());
        assert_eq!(Verdict::of(&none), Verdict::NoCheck);
        none.ready = false;
        assert_eq!(Verdict::of(&none), Verdict::Unavailable);
        none.checking = true;
        assert_eq!(Verdict::of(&none), Verdict::Checking);
        let mut clean = overview(vec![run("succeeded", 0, 0)]);
        assert_eq!(Verdict::of(&clean), Verdict::NotReady);
        clean.mirror_ready = true;
        assert_eq!(Verdict::of(&clean), Verdict::Ready);
        clean.runs.insert(0, run("failed", 0, 0));
        assert_eq!(Verdict::of(&clean), Verdict::Failed);
    }

    #[test]
    fn a_running_check_goes_through_its_stages() {
        let mut running = run("running", 0, 0);
        assert_eq!(Stage::of(None), Stage::Waiting);
        assert_eq!(Stage::of(Some(&running)), Stage::Records);
        running.reports_total = Some(75);
        assert_eq!(
            Stage::of(Some(&running)),
            Stage::Reports { read: 0, total: 75 }
        );
        running.reports_read = 75;
        assert_eq!(Stage::of(Some(&running)), Stage::Comparing);
    }

    #[test]
    fn every_month_is_checked_until_the_mirror_is_ready() {
        let mut whole = run("succeeded", 12, 0);
        whole.months_mode = ParityMonths::All;
        let mut overview = overview(vec![whole]);
        assert_eq!(months_to_run(&overview), ParityMonths::All);
        overview.runs[0].unexplained = 0;
        overview.mirror_ready = true;
        assert_eq!(months_to_run(&overview), ParityMonths::Nightly);
    }

    #[test]
    fn the_nightly_check_keeps_the_time_it_had() {
        let mut overview = overview(Vec::new());
        assert_eq!(nightly_time(&overview), NIGHTLY_AT);
        overview.schedule = Some(crate::models::harvest_parity::ParitySchedule {
            enabled: false,
            local_time: "04:15".into(),
            next_due_at: None,
        });
        assert_eq!(nightly_time(&overview), "04:15");
    }

    #[test]
    fn the_latest_completed_check_is_shown_unless_another_is_opened() {
        let overview = overview(vec![
            run("failed", 0, 0),
            run("succeeded", 1, 0),
            run("succeeded", 2, 0),
        ]);
        let shown = |selected| shown_run(&overview, selected).map(|run| run.unexplained);
        assert_eq!(shown(None), Some(1));
        assert_eq!(shown(Some(overview.runs[2].id)), Some(2));
        // A failed check has no results to show.
        assert_eq!(shown(Some(overview.runs[0].id)), Some(1));
    }

    #[test]
    fn clean_checks_count_back_from_the_shown_one() {
        let runs = vec![
            run("succeeded", 0, 0),
            run("failed", 0, 0),
            run("succeeded", 0, 0),
            run("succeeded", 0, 1),
            run("succeeded", 0, 0),
        ];
        assert_eq!(clean_checks(&runs, &runs[0]), 2);
        assert_eq!(previous(&runs, &runs[0]).unwrap().id, runs[2].id);
        assert!(previous(&runs, &runs[4]).is_none());
        assert_eq!(compared(&runs[0]), 1_002);
    }

    #[test]
    fn a_cause_has_a_title_and_an_unknown_one_a_generic_title() {
        let tr = Tr::default();
        let title = |layer: &str, entity: &str, class: &str, cause: &str| {
            cause_title(
                tr,
                &ParityCause {
                    layer: layer.into(),
                    entity: entity.into(),
                    class: class.into(),
                    cause: cause.into(),
                },
            )
        };
        assert_eq!(
            title("records", "time_entry", "different", "minutes"),
            "Entry hours differ"
        );
        assert_eq!(
            title("records", "person", "missing_in_horae", ""),
            "Person missing in Horae"
        );
        assert_eq!(
            title(
                "totals",
                "uninvoiced",
                "missing_in_horae",
                "uninvoiced_amount"
            ),
            "Uninvoiced amount missing in Horae"
        );
        assert_eq!(
            title("totals", "report_project", "different", ""),
            "Project totals differ"
        );
        assert_eq!(
            title("operations", "time_entry", "refused", "update"),
            "Edit refused by Horae"
        );
        assert_eq!(
            title("records", "project", "different", "ends_on"),
            "Project differs: End date"
        );
        assert_eq!(
            title("records", "client", "different", "some_field"),
            "Client differs: Some field"
        );
    }

    #[test]
    fn values_read_as_what_they_are() {
        let tr = Tr::default();
        assert_eq!(value(tr, ParityValueKind::Minutes, "75"), "1:15");
        assert_eq!(value(tr, ParityValueKind::Minutes, "-90"), "−1:30");
        assert_eq!(value(tr, ParityValueKind::Money, "12000.00"), "12,000.00");
        assert_eq!(value(tr, ParityValueKind::Text, "true"), "Yes");
        assert_eq!(value(tr, ParityValueKind::Text, ""), NONE);
        assert_eq!(count(14_682), "14,682");
        assert_eq!(count(100), "100");
        let field = |kind, harvest: &str, horae: &str| ParityField {
            field: "x".into(),
            kind,
            harvest: harvest.into(),
            horae: horae.into(),
            expected: None,
        };
        assert_eq!(off(&field(ParityValueKind::Minutes, "75", "60")), "−0:15");
        assert_eq!(off(&field(ParityValueKind::Money, "", "85.00")), "+85.00");
        assert_eq!(off(&field(ParityValueKind::Text, "a", "b")), NONE);
    }

    #[test]
    fn a_record_is_named_by_what_it_is() {
        let tr = Tr::default();
        let day = NaiveDate::from_ymd_opt(2026, 11, 18);
        let entry = ParitySubject {
            person: Some("Ana".into()),
            project: Some("Website".into()),
            task: Some("Design".into()),
            date: day,
            ..ParitySubject::default()
        };
        assert_eq!(
            subject_lines(tr, &entry),
            (
                "Ana · Website".to_owned(),
                vec!["Design".to_owned(), "18 Nov 2026".to_owned()]
            )
        );
        let total = ParitySubject {
            project: Some("Website".into()),
            month: NaiveDate::from_ymd_opt(2026, 11, 1),
            ..ParitySubject::default()
        };
        assert_eq!(subject_lines(tr, &total).0, "Website · Nov 2026");
    }
}
