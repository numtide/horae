//! The parity page and its summary on the Harvest page.

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use horae_types::harvest_parity::*;

use super::*;

const PAGE: &str = "/admin/importers/harvest/parity";

fn at(day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, day, 2, 30, 0).unwrap()
}

fn run(day: u32, status: &str, unexplained: i32, pending: i32) -> ParityRunSummary {
    ParityRunSummary {
        id: Uuid::from_u128(day.into()),
        job_id: Uuid::from_u128(u128::from(day) + 100),
        started_at: at(day),
        finished_at: Some(at(day)),
        status: status.into(),
        snapshot_at: Some(at(1)),
        months: vec![NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(); 16],
        weeks: Vec::new(),
        harvest_rounding: "off".into(),
        horae_rounding: "off".into(),
        counts: [(
            "records".to_owned(),
            LayerCounts {
                equal: 14_682,
                ..LayerCounts::default()
            },
        )]
        .into(),
        not_imported: vec![NotImportedField {
            entity: "project".into(),
            field: "budget".into(),
            records: 12,
            changes_amount: true,
        }],
        expenses_excluded: Vec::new(),
        pending,
        unexplained,
        error: (status == "failed").then(|| "Harvest answered 429".to_owned()),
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

fn hours_cause() -> ParityCause {
    ParityCause {
        layer: "records".into(),
        entity: "time_entry".into(),
        class: "different".into(),
        cause: "minutes".into(),
    }
}

fn eur(cents: i64) -> Vec<ParityAmount> {
    vec![ParityAmount {
        currency: "EUR".into(),
        cents,
    }]
}

/// Three entries with other hours, and a project's totals.
fn differences() -> ParityDifferences {
    ParityDifferences {
        groups: vec![
            ParityGroup {
                cause: hours_cause(),
                records: 3,
                confirmed: 2,
                pending: 1,
                since: at(1),
                impact: ParityImpact {
                    minutes: 45,
                    amounts: eur(7_125),
                },
            },
            ParityGroup {
                cause: ParityCause {
                    layer: "totals".into(),
                    entity: "report_project".into(),
                    class: "different".into(),
                    cause: String::new(),
                },
                records: 1,
                confirmed: 1,
                pending: 0,
                since: at(2),
                impact: ParityImpact::default(),
            },
        ],
        explained: vec![ParityExplained {
            rule: "rounding".into(),
            not_compared: false,
            records: 41,
            impact: ParityImpact::default(),
        }],
        impact: ParityImpact {
            minutes: 45,
            amounts: eur(1_226_875),
        },
    }
}

fn nothing() -> ParityDifferences {
    ParityDifferences {
        groups: Vec::new(),
        explained: Vec::new(),
        impact: ParityImpact::default(),
    }
}

fn open(overview: ParityOverview, differences: Option<ParityDifferences>) -> (Probe, Ui) {
    let probe = Probe::default();
    *probe.parity.borrow_mut() = Some(overview);
    *probe.differences.borrow_mut() = differences;
    let ui = Ui::at(&probe, PAGE);
    (probe, ui)
}

fn has(html: &str, texts: &[&str]) {
    for text in texts {
        assert!(html.contains(text), "{text} is missing: {html}");
    }
}

#[test]
fn unexplained_differences_are_not_ready_and_show_what_is_at_stake() {
    let (_, ui) = open(
        overview(vec![run(7, "succeeded", 12, 3), run(6, "succeeded", 6, 3)]),
        Some(differences()),
    );
    let html = ui.html();
    has(
        &html,
        &[
            "Not ready for the mirror",
            "+6 since 06 Dec",
            "Amount off · EUR",
            "12,268.75",
            "Entry hours differ",
            "3 entries · since 01 Dec",
            "EUR 71.25",
            "Confirmed",
            "Project totals differ",
            "Report totals",
            "41 explained",
            "Project · Budget",
            "Changes amounts",
        ],
    );
    // The explained rows wait until they are asked for.
    assert!(!html.contains("Rounding</th>"), "{html}");
}

#[test]
fn a_cause_opens_to_its_records() {
    let (probe, mut ui) = open(
        overview(vec![run(7, "succeeded", 12, 3)]),
        Some(differences()),
    );
    let person = Uuid::from_u128(9);
    let day = NaiveDate::from_ymd_opt(2026, 11, 18).unwrap();
    *probe.records.borrow_mut() = Some(ParityRecords {
        records: vec![ParityRecord {
            id: Uuid::from_u128(1),
            harvest_id: Some(2_280_193_411),
            subject: ParitySubject {
                person: Some("Ana Sanz".into()),
                project: Some("Website".into()),
                task: Some("Design".into()),
                date: Some(day),
                ..ParitySubject::default()
            },
            link: Some(ParityLink::TimeEntry {
                user_id: person,
                date: day,
            }),
            fields: vec![ParityField {
                field: "minutes".into(),
                kind: ParityValueKind::Minutes,
                harvest: "75".into(),
                horae: "60".into(),
                expected: None,
            }],
            confirmed: true,
            minutes: 15,
            amount: None,
        }],
        more: true,
    });
    assert!(probe.record_reads.borrow().is_empty());
    ui.click("parity-group-0");
    assert_eq!(*probe.record_reads.borrow(), [hours_cause()]);
    let html = ui.html();
    has(
        &html,
        &[
            "Ana Sanz · Website",
            "Design · 18 Nov 2026 · Harvest 2280193411",
            "1:15",
            "1:00",
            "−0:15",
            "Load more",
            "/timesheet/day/2026-11-18?span=week",
        ],
    );
    ui.click("parity-group-0");
    assert!(!ui.html().contains("Ana Sanz"));
}

#[test]
fn a_clean_check_of_every_month_is_ready() {
    let mut clean = overview(vec![run(7, "succeeded", 0, 0), run(6, "succeeded", 0, 0)]);
    clean.mirror_ready = true;
    let (_, ui) = open(clean, Some(nothing()));
    has(
        &ui.html(),
        &[
            "Ready for the mirror",
            "No differences",
            "Clean checks",
            "14,682",
        ],
    );
}

#[test]
fn a_clean_nightly_check_says_the_months_are_missing() {
    let (probe, mut ui) = open(overview(vec![run(7, "succeeded", 0, 0)]), Some(nothing()));
    has(
        &ui.html(),
        &[
            "Not ready for the mirror",
            "All months to check",
            "Check all months",
        ],
    );
    ui.click("parity-run");
    assert_eq!(*probe.parity_runs.borrow(), [ParityMonths::All]);
}

#[test]
fn once_ready_the_main_action_is_the_nightly_check() {
    let mut ready = overview(vec![run(7, "succeeded", 0, 0)]);
    ready.mirror_ready = true;
    let (probe, mut ui) = open(ready, Some(nothing()));
    has(&ui.html(), &["Run check"]);
    ui.click("parity-run");
    assert_eq!(*probe.parity_runs.borrow(), [ParityMonths::Nightly]);
}

/// Only another check of every month can make it ready.
#[test]
fn after_every_month_is_checked_with_differences_they_are_all_checked_again() {
    let mut whole = run(7, "succeeded", 12, 0);
    whole.months_mode = ParityMonths::All;
    let (probe, mut ui) = open(overview(vec![whole]), Some(differences()));
    has(&ui.html(), &["Not ready for the mirror"]);
    ui.click("parity-run");
    assert_eq!(*probe.parity_runs.borrow(), [ParityMonths::All]);
}

#[test]
fn the_first_check_is_one_of_every_month() {
    let (probe, mut ui) = open(overview(Vec::new()), None);
    ui.click("parity-run");
    assert_eq!(*probe.parity_runs.borrow(), [ParityMonths::All]);
}

#[test]
fn a_failed_check_shows_why_over_the_last_results() {
    let (probe, mut ui) = open(
        overview(vec![run(7, "failed", 0, 0), run(6, "succeeded", 12, 0)]),
        Some(differences()),
    );
    has(
        &ui.html(),
        &[
            "Check failed",
            "Harvest answered 429",
            "Try again",
            "Entry hours differ",
        ],
    );
    ui.click("parity-try-again");
    assert_eq!(*probe.parity_runs.borrow(), [ParityMonths::Nightly]);
}

#[test]
fn a_failed_check_of_every_month_is_tried_again_over_every_month() {
    let mut failed = run(7, "failed", 0, 0);
    failed.months_mode = ParityMonths::All;
    let (probe, mut ui) = open(overview(vec![failed]), None);
    // The failure is the whole story: the page does not add "No check yet".
    assert!(!ui.html().contains("No check yet"));
    ui.click("parity-try-again");
    assert_eq!(*probe.parity_runs.borrow(), [ParityMonths::All]);
}

/// A check this tab did not start (a nightly one, another tab's) is followed
/// through a read that fails.
#[test]
fn a_failed_read_keeps_the_page_and_is_tried_again() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    let tick = |ui: &mut Ui| {
        runtime.block_on(tokio::time::sleep(std::time::Duration::from_millis(1_100)));
        ui.settle();
    };
    let mut checking = overview(vec![run(7, "running", 0, 0), run(6, "succeeded", 12, 0)]);
    checking.checking = true;
    let (probe, mut ui) = open(checking, Some(differences()));
    *probe.records.borrow_mut() = Some(ParityRecords {
        records: Vec::new(),
        more: false,
    });
    ui.click("parity-group-0");
    has(&ui.html(), &["parity-records"]);

    *probe.parity_down.borrow_mut() = true;
    tick(&mut ui);
    let html = ui.html();
    // The results stay, with the opened cause still open.
    has(
        &html,
        &["Could not refresh", "Entry hours differ", "parity-records"],
    );
    assert!(!html.contains("Could not load"), "{html}");

    *probe.parity_down.borrow_mut() = false;
    *probe.parity.borrow_mut() = Some(overview(vec![
        run(7, "succeeded", 3, 0),
        run(6, "succeeded", 12, 0),
    ]));
    tick(&mut ui);
    let html = ui.html();
    has(&html, &["Not ready for the mirror"]);
    assert!(!html.contains("Could not refresh"), "{html}");
}

#[test]
fn a_first_read_that_fails_can_be_tried_again() {
    let probe = Probe::default();
    *probe.parity_down.borrow_mut() = true;
    let mut ui = Ui::at(&probe, PAGE);
    has(&ui.html(), &["Could not load parity"]);
    *probe.parity_down.borrow_mut() = false;
    *probe.parity.borrow_mut() = Some(overview(Vec::new()));
    ui.click("parity-retry");
    has(&ui.html(), &["No check yet"]);
}

/// The page while a check is queued or running.
fn checking(runs: Vec<ParityRunSummary>) -> String {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    let mut overview = overview(runs);
    overview.checking = true;
    open(overview, Some(differences())).1.html()
}

fn running(read: i32, total: Option<i32>) -> ParityRunSummary {
    ParityRunSummary {
        reports_read: read,
        reports_total: total,
        ..run(7, "running", 0, 0)
    }
}

/// The opening tag that holds `mark`.
fn tag<'a>(html: &'a str, mark: &str) -> &'a str {
    let at = html.find(mark).unwrap_or_else(|| panic!("{mark}: {html}"));
    let start = html[..at].rfind('<').unwrap();
    &html[start..at + html[at..].find('>').unwrap()]
}

#[test]
fn a_running_check_shows_its_progress_over_the_previous_one() {
    let html = checking(vec![running(41, Some(75)), run(6, "succeeded", 12, 0)]);
    has(
        &html,
        &[
            "Reading Harvest reports",
            "41 / 75",
            "Started",
            "Previous check · 06 Dec 2026, 02:30",
            "Entry hours differ",
        ],
    );
    let bar = tag(&html, "himp-bar");
    has(bar, &["max=\"75\"", "value=\"41\""]);
}

#[test]
fn a_first_check_shows_what_it_does_and_not_a_page_that_loads() {
    let html = checking(vec![running(0, None)]);
    has(
        &html,
        &["Reading Harvest records", "Started", "parity-checks"],
    );
    for text in ["Loading parity", "skeleton", "Previous check"] {
        assert!(!html.contains(text), "{text}: {html}");
    }
    has(&checking(Vec::new()), &["Waiting to start"]);
    has(&checking(vec![running(75, Some(75))]), &["Comparing"]);
}

#[test]
fn a_stage_without_a_total_has_no_percentage() {
    for runs in [
        Vec::new(),
        vec![running(0, None)],
        vec![running(75, Some(75))],
    ] {
        let html = checking(runs);
        let bar = tag(&html, "himp-bar");
        assert!(!bar.contains("value="), "{bar}");
    }
}

#[test]
fn no_check_starts_while_one_runs() {
    let html = checking(vec![running(0, None)]);
    has(&html, &["Checking…"]);
    has(tag(&html, "data-testid=\"parity-run\""), &["disabled"]);
    has(
        tag(&html, "id=\"parity-run-nightly\""),
        &["aria-disabled=\"true\""],
    );
}

#[test]
fn without_a_check_or_an_import_the_page_says_so() {
    let (_, ui) = open(overview(Vec::new()), None);
    has(&ui.html(), &["No check yet", "Check all months"]);
    let mut blocked = overview(Vec::new());
    blocked.ready = false;
    let (_, ui) = open(blocked, None);
    let html = ui.html();
    has(&html, &["Not available", "Import from Harvest first"]);
    assert!(!html.contains("parity-run"), "{html}");
}

/// Findings go before their run does.
#[test]
fn an_old_check_whose_details_are_gone_does_not_look_clean() {
    let (_, ui) = open(overview(vec![run(7, "succeeded", 12, 3)]), Some(nothing()));
    let html = ui.html();
    has(&html, &["Details no longer kept"]);
    assert!(!html.contains("0:00"), "{html}");
    assert!(!html.contains("No differences"), "{html}");
}

#[test]
fn differences_that_do_not_load_can_be_tried_again() {
    let (_, ui) = open(overview(vec![run(7, "succeeded", 12, 3)]), None);
    has(
        &ui.html(),
        &["Not ready for the mirror", "Could not load", "Try again"],
    );
}

#[test]
fn the_harvest_page_sums_parity_up_and_links_to_it() {
    let probe = Probe::default();
    *probe.connection.borrow_mut() = ConnectionStatus {
        configured: true,
        connected: true,
        ..ConnectionStatus::default()
    };
    *probe.parity.borrow_mut() = Some(overview(vec![run(7, "succeeded", 12, 3)]));
    *probe.differences.borrow_mut() = Some(differences());
    let ui = Ui::at(&probe, "/admin/importers/harvest");
    let html = ui.html();
    has(
        &html,
        &[
            "Not ready for the mirror",
            "EUR 12,268.75",
            "07 Dec 2026, 02:30",
            "href=\"/admin/importers/harvest/parity\"",
        ],
    );
    assert!(!html.contains("Entry hours differ"), "{html}");
}
