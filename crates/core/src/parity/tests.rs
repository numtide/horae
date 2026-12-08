use std::collections::BTreeMap;

use proptest::prelude::*;

use super::*;

fn date(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

#[test]
fn rounding_holds_at_the_bound_and_not_past_it() {
    // Three lines of a two-decimal currency: up to 1.5 hundredths, so 1.
    assert!(rounding_explains(1001, 1000, 1000, 3, 1));
    assert!(!rounding_explains(1002, 1000, 1000, 3, 1));
    // Two lines allow exactly one hundredth either way.
    assert!(rounding_explains(999, 1000, 1000, 2, 1));
    assert!(rounding_explains(1001, 1000, 1000, 2, 1));
    // A zero-decimal currency steps by 100 hundredths.
    assert!(rounding_explains(1100, 1000, 1000, 2, 100));
    assert!(!rounding_explains(1101, 1000, 1000, 2, 100));
}

#[test]
fn rounding_needs_lines_and_horaes_own_sum() {
    assert!(!rounding_explains(1001, 1000, 1000, 0, 1));
    assert!(rounding_explains(1000, 1000, 1000, 0, 1));
    // Within the bound, but Horae's total is not the sum of its lines.
    assert!(!rounding_explains(1001, 1000, 999, 3, 1));
}

proptest! {
    #[test]
    fn rounding_is_the_half_step_bound(
        horae in -1_000_000_i64..1_000_000,
        difference in -500_i64..500,
        lines in 0_u32..50,
        step in prop::sample::select(vec![1_i64, 100]),
    ) {
        let expected = 2 * difference.abs() <= i64::from(lines) * step;
        prop_assert_eq!(
            rounding_explains(horae + difference, horae, horae, lines, step),
            expected
        );
        // Symmetric in the sign of the difference.
        prop_assert_eq!(
            rounding_explains(horae - difference, horae, horae, lines, step),
            expected
        );
    }

    #[test]
    fn hours_text_round_trips_whole_minutes(minutes in 0_i64..10_000_000) {
        // Two decimals cannot always hold a minute, but ten always round back.
        let text = minutes_as_hours(minutes, 10);
        let back = crate::importers::harvest::convert::hours_to_minutes(&text).unwrap();
        prop_assert_eq!(back, minutes);
    }

    #[test]
    fn inferred_rounding_reproduces_every_entry(
        minutes in prop::collection::vec(1_u32..2_000, 1..40),
        increment in prop::sample::select(vec![6_u32, 10, 15, 30, 60]),
        direction in prop::sample::select(vec![RoundDir::Up, RoundDir::Down, RoundDir::Nearest]),
    ) {
        let entries: Vec<_> = minutes
            .iter()
            .map(|m| (*m, crate::rounding::round(*m, increment, direction)))
            .collect();
        match infer_rounding(&entries) {
            HarvestRounding::On { increment: found, direction: dir } => {
                for (m, rounded) in &entries {
                    prop_assert_eq!(crate::rounding::round(*m, found, dir), *rounded);
                }
            }
            HarvestRounding::Ambiguous | HarvestRounding::Off => {
                prop_assert!(entries.iter().all(|(m, r)| m == r));
            }
            HarvestRounding::Unknown => prop_assert!(false, "a real rule must be found"),
        }
    }
}

#[test]
fn classes_follow_the_contracts_order() {
    let different = Outcome::Different(vec![FieldDiff::new("amount", 1001, 1000)]);
    assert_eq!(classify(&Outcome::Equal, Facts::default()), None);
    assert_eq!(
        classify(&different, Facts::default()),
        Some((Class::Different, None))
    );
    let all = Facts {
        rounding: true,
        unsupported: true,
        not_imported: true,
        deletion_pending: true,
        in_flight: true,
        stale: true,
        created_in_horae: true,
        sign_in_email: true,
    };
    assert_eq!(
        classify(&different, all),
        Some((Class::Known, Some(Rule::Rounding)))
    );
    // Rounding only explains a different pair.
    assert_eq!(
        classify(&Outcome::MissingInHorae, all),
        Some((Class::Known, Some(Rule::Unsupported)))
    );
    let after_unsupported = Facts {
        unsupported: false,
        ..all
    };
    assert_eq!(
        classify(
            &different,
            Facts {
                rounding: false,
                ..after_unsupported
            }
        ),
        Some((Class::Known, Some(Rule::NotImported)))
    );
    // Deletion pending only explains a record Harvest no longer has.
    assert_eq!(
        classify(&Outcome::ExtraInHorae, after_unsupported),
        Some((Class::Known, Some(Rule::DeletionPending)))
    );
    assert_eq!(
        classify(&Outcome::MissingInHorae, after_unsupported),
        Some((Class::Known, Some(Rule::InFlight)))
    );
    assert_eq!(
        classify(
            &Outcome::MissingInHorae,
            Facts {
                stale: true,
                ..Facts::default()
            }
        ),
        Some((Class::Known, Some(Rule::Stale)))
    );
    // The sign-in email explains a difference, even one in flight, and never
    // a person Horae lacks.
    let email = Facts {
        sign_in_email: true,
        in_flight: true,
        ..Facts::default()
    };
    assert_eq!(
        classify(&different, email),
        Some((Class::Known, Some(Rule::SignInEmail)))
    );
    assert_eq!(
        classify(&Outcome::MissingInHorae, email),
        Some((Class::Known, Some(Rule::InFlight)))
    );
    // Created in Horae explains only a Horae record Harvest never had.
    let created = Facts {
        created_in_horae: true,
        ..Facts::default()
    };
    assert_eq!(
        classify(&Outcome::ExtraInHorae, created),
        Some((Class::Known, Some(Rule::CreatedInHorae)))
    );
    assert_eq!(
        classify(&different, created),
        Some((Class::Different, None))
    );
    assert!(Rule::Stale.not_compared() && !Rule::Rounding.not_compared());
}

fn sums(hours: &[&str]) -> EntrySums {
    let mut sums = EntrySums::default();
    for entry in hours {
        sums.add_hours(entry);
    }
    sums
}

#[test]
fn report_hours_allow_what_converting_the_entries_produced() {
    // 60 entries of 0.02 h (72 s) each: Harvest sums 1.20 h, Horae stores 1
    // minute each, so 12 minutes went to the conversion.
    let small = sums(&["0.02"; 60]);
    assert_eq!(small.minutes, 60);
    assert!(hours_explained(&["1.20"], 60, &small));
    assert!(!hours_explained(&["1.20"], 59, &small));
    // Horae must hold exactly its conversion, 60 × 20 minutes, not anything
    // as far from Harvest's 1188: an extra 10-minute entry is a difference.
    let meetings = sums(&["0.33"; 60]);
    assert!(hours_explained(&["19.80"], 1200, &meetings));
    assert!(!hours_explained(&["19.80"], 1210, &meetings));
    assert!(!hours_explained(&["19.80"], 1190, &meetings));
    // Harvest's side prints its entries' exact sum (1188 minutes) to half
    // its last digit, 0.005 h, and no further: the 12 minutes the
    // conversion moved are Horae's side only. A 19.82 h report is 1.2
    // minutes off its own entries, which no printing explains.
    assert!(!hours_explained(&["19.82"], 1200, &meetings));
    assert!(!hours_explained(&["20.00"], 1200, &meetings));
    assert!(!hours_explained(&["19.79"], 1200, &meetings));
    // 1.41 h and 1.42 h are 84.6 and 85.2 minutes, stored as 85 each: 2.83 h
    // is their exact sum, and 2.84 h a hundredth more than it.
    let pair = sums(&["1.41", "1.42"]);
    assert!(hours_explained(&["2.83"], 170, &pair));
    assert!(!hours_explained(&["2.84"], 170, &pair));
    assert!(!hours_explained(&["2.83"], 171, &pair));
    // Whole quarter hours convert exactly: two missing entries are not
    // rounding, however many entries the aggregate has.
    let quarters = sums(&["0.25"; 60]);
    assert!(hours_explained(&["15"], 900, &quarters));
    assert!(!hours_explained(&["15"], 870, &quarters));
    assert!(!hours_explained(&["15"], 899, &quarters));
    // With no conversion residue Harvest's side gets no extra room.
    assert!(!hours_explained(&["15.01"], 900, &quarters));
    // Two printed decimals hide 0.3 minutes, and `1.5` reads as `1.50`.
    let one = sums(&["1.5"]);
    assert!(hours_explained(&["1.5"], 90, &one));
    assert!(!hours_explained(&["1.5"], 92, &one));
    let third = sums(&["0.33333"]);
    assert!(hours_explained(&["0.33"], 20, &third));
    // Several printed rows each hide half their last digit.
    assert!(!hours_explained(&["x"], 1, &one));
    let mut bad = one;
    bad.invalid = true;
    assert!(!hours_explained(&["1.5"], 90, &bad));
}

#[test]
fn report_amounts_allow_what_rounding_the_entries_produced() {
    // Three entries of 20 minutes at 100.00: exact 100.00, and each line is
    // 33.33, so Horae's lines sum to 99.99.
    let mut entries = EntrySums::default();
    for _ in 0..3 {
        entries.add_amount("0.333333333", 10_000, "USD");
    }
    assert_eq!(entries.amount_of_lines, 9_999);
    assert!(amount_explained(10_000, 9_999, 9_999, 1, &entries, 1));
    assert!(!amount_explained(10_002, 9_999, 9_999, 1, &entries, 1));
    // Harvest prints its entries' exact sum: the sum of each entry's rounded
    // amount (99.99) is a cent off it, more than one row's printing hides.
    assert!(!amount_explained(9_999, 9_999, 9_999, 1, &entries, 1));
    // Two printed rows hide a cent.
    assert!(amount_explained(9_999, 9_999, 9_999, 2, &entries, 1));
    // Horae must hold exactly its lines' sum, even when that matches Harvest.
    assert!(!amount_explained(10_000, 10_000, 10_000, 1, &entries, 1));
    // Horae's report is not the sum of its own lines.
    assert!(!amount_explained(10_000, 9_999, 9_998, 1, &entries, 1));
    // Whole hours round to nothing: a cent is a difference.
    let mut whole = EntrySums::default();
    whole.add_amount("1", 10_000, "USD");
    assert!(amount_explained(10_000, 10_000, 10_000, 1, &whole, 1));
    assert!(!amount_explained(10_001, 10_000, 10_000, 0, &whole, 1));
}

#[test]
fn a_negative_line_takes_back_what_the_positive_one_adds() {
    let mut entries = EntrySums::default();
    entries.add_amount("1.5", 10_000, "USD");
    entries.add_amount("-0.5", 10_000, "USD");
    assert_eq!(entries.amount_of_lines, 10_000);
}

#[test]
fn an_entrys_minutes_are_its_hours_to_half_a_minute() {
    assert!(entry_minutes_match("1.5", 90));
    // 0.0083 h is 0.498 minutes; exactly half a minute either way also holds.
    assert!(entry_minutes_match("0.0083", 0));
    assert!(!entry_minutes_match("0.0083", 1));
    assert!(entry_minutes_match("0.0250", 1));
    assert!(entry_minutes_match("0.0250", 2));
    // 2.11 h is 126.6 minutes.
    assert!(entry_minutes_match("2.11", 127));
    assert!(!entry_minutes_match("2.11", 126));
    assert!(!entry_minutes_match("2.11", 125));
    assert!(!entry_minutes_match("1.5", 75));
}

#[test]
fn hours_are_written_at_harvests_precision_half_up() {
    assert_eq!(minutes_as_hours(100, 2), "1.67");
    assert_eq!(minutes_as_hours(90, 1), "1.5");
    assert_eq!(minutes_as_hours(90, 0), "2");
    assert_eq!(minutes_as_hours(89, 0), "1");
    assert_eq!(minutes_as_hours(3, 2), "0.05");
    assert_eq!(minutes_as_hours(0, 2), "0.00");
    assert_eq!(decimals("1.50"), 2);
    assert_eq!(decimals("3"), 0);
}

#[test]
fn rounding_is_inferred_from_rounded_hours() {
    assert_eq!(infer_rounding(&[]), HarvestRounding::Unknown);
    assert_eq!(infer_rounding(&[(7, 7), (61, 61)]), HarvestRounding::Off);
    assert_eq!(
        infer_rounding(&[(15, 15), (60, 60)]),
        HarvestRounding::Ambiguous
    );
    assert_eq!(
        infer_rounding(&[(127, 135), (81, 90), (1, 15)]),
        HarvestRounding::On {
            increment: 15,
            direction: RoundDir::Up
        }
    );
    // No single rule moves both of these.
    assert_eq!(
        infer_rounding(&[(127, 135), (128, 120)]),
        HarvestRounding::Unknown
    );
    let up_15 = infer_rounding(&[(127, 135)]);
    assert!(up_15.matches(15, RoundDir::Up) || matches!(up_15, HarvestRounding::On { .. }));
    assert!(!HarvestRounding::Off.matches(15, RoundDir::Up));
    assert!(HarvestRounding::Ambiguous.matches(15, RoundDir::Up));
    assert_eq!(
        HarvestRounding::On {
            increment: 15,
            direction: RoundDir::Up
        }
        .describe(),
        "up 15"
    );
}

#[test]
fn nightly_months_are_the_recent_four_and_twelve_older() {
    let today = date("2026-12-01");
    let never: BTreeMap<NaiveDate, NaiveDate> = BTreeMap::new();
    let months = months_to_compare(today, Some(date("2023-12-15")), &never, false);
    assert_eq!(months.len(), 16);
    assert_eq!(months[0], date("2023-12-01"));
    assert_eq!(months[15], date("2026-12-01"));
    assert!(months.contains(&date("2026-09-01")));
    let all = months_to_compare(today, Some(date("2023-12-15")), &never, true);
    assert_eq!(all.len(), 37);
}

#[test]
fn a_three_year_history_is_covered_within_a_month_of_nights() {
    let mut today = date("2026-12-01");
    let earliest = date("2023-12-01");
    let mut last = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut nights = 0;
    while seen.len() < 37 {
        let months = months_to_compare(today, Some(earliest), &last, false);
        let requests = report_requests(months.len(), 5, 4);
        assert!(requests < 100, "{requests} report requests in one night");
        for month in months {
            last.insert(month, today);
            seen.insert(month);
        }
        nights += 1;
        today += Duration::days(1);
    }
    assert!(nights <= 30, "{nights} nights to cover the history");
}

#[test]
fn weeks_start_on_the_accounts_week_day() {
    // 2026-12-02 is a Wednesday.
    let weeks = weeks_to_compare(date("2026-12-02"), Weekday::Mon, 4);
    assert_eq!(weeks.len(), 5);
    assert_eq!(weeks[4], (date("2026-11-30"), date("2026-12-06")));
    assert_eq!(weeks[0].0, date("2026-11-02"));
    let sunday = weeks_to_compare(date("2026-12-02"), Weekday::Sun, 0);
    assert_eq!(sunday, vec![(date("2026-11-29"), date("2026-12-05"))]);
}

#[test]
fn a_weeks_approval_follows_its_entries() {
    assert_eq!(week_approval([]), "unsubmitted");
    assert_eq!(week_approval(["approved", "approved"]), "approved");
    assert_eq!(week_approval(["approved", "submitted"]), "submitted");
    assert_eq!(week_approval(["approved", "unsubmitted"]), "unsubmitted");
}

#[test]
fn fingerprints_follow_ids_and_class_not_fields() {
    let key = |harvest_id, class| FindingKey {
        layer: Layer::Records,
        entity: "time_entry",
        harvest_id: Some(harvest_id),
        horae_id: None,
        aggregate_key: None,
        class,
    };
    assert_eq!(
        fingerprint(&key(1, Class::Different)),
        fingerprint(&key(1, Class::Different))
    );
    assert_ne!(
        fingerprint(&key(1, Class::Different)),
        fingerprint(&key(2, Class::Different))
    );
    assert_ne!(
        fingerprint(&key(1, Class::Different)),
        fingerprint(&key(1, Class::MissingInHorae))
    );
}

#[test]
fn an_operation_pattern_ignores_values_but_not_what_differs() {
    let pattern = |code, fields: &[FieldDiff]| {
        OperationPattern {
            action: "update",
            outcome: "different",
            rule: None,
            code,
            fields,
            treated_as_active: false,
        }
        .fingerprint()
    };
    let billable = [FieldDiff::new("billable", "true", "false")];
    let other_entry = [FieldDiff::new("billable", "false", "true")];
    let minutes = [FieldDiff::new("minutes", "90", "75")];
    assert_eq!(pattern(None, &billable), pattern(None, &other_entry));
    assert_ne!(pattern(None, &billable), pattern(None, &minutes));
    assert_ne!(
        pattern(None, &billable),
        pattern(Some("conflict: no"), &billable)
    );
    let treated = OperationPattern {
        action: "update",
        outcome: "different",
        rule: None,
        code: None,
        fields: &billable,
        treated_as_active: true,
    }
    .fingerprint();
    assert_ne!(pattern(None, &billable), treated);
}

#[test]
fn an_impact_is_the_widest_gap_in_hours_and_in_money() {
    let fields = [
        FieldDiff::new("hours", "186.50", "184.25"),
        FieldDiff::new("billable_hours", "180.00", "179.00"),
        FieldDiff::new("billable_amount", "17717.50", "17503.75"),
    ];
    assert_eq!(
        field_impact(&fields, "EUR"),
        Impact {
            minutes: 135,
            cents: 21_375,
            currency: "EUR".into()
        }
    );
    // A value one side lacks is zero, the sign does not matter, and a rate
    // is not an amount.
    let fields = [
        FieldDiff::new("minutes", "45", "60"),
        FieldDiff::new("fee", "", "12000.00"),
        FieldDiff::new("rate", "95.00", "85.00"),
        FieldDiff::new("notes", "99", "1"),
    ];
    let impact = field_impact(&fields, "EUR");
    assert_eq!((impact.minutes, impact.cents), (15, 1_200_000));
    let negative = [FieldDiff::new("hours", "-1.50", "0.00")];
    assert_eq!(field_impact(&negative, "").minutes, 90);
}

#[test]
fn a_difference_is_named_by_the_field_that_moves_hours_or_money() {
    let named = |names: &[&str]| {
        let fields: Vec<_> = names
            .iter()
            .map(|name| FieldDiff::new(name, "a", "b"))
            .collect();
        lead_field(&fields).map(str::to_owned)
    };
    assert_eq!(named(&["notes", "minutes"]).as_deref(), Some("minutes"));
    assert_eq!(named(&["fee", "fixed_fee"]).as_deref(), Some("fixed_fee"));
    assert_eq!(named(&["notes", "task"]).as_deref(), Some("notes"));
    assert_eq!(named(&[]), None);
}
