//! Third review round of #495: a planted difference that lands exactly on
//! Harvest's printed total.

use super::*;
use chrono::Datelike;

/// R5: sixty non-billable 0.34 h entries are 1224 exact minutes; Horae holds
/// 60 × 20 = 1200, which the parity check calls rounding. A 24-minute entry
/// created in Horae (counted only, records: created_in_horae) brings Horae
/// to 1224, which prints as Harvest's 20.40: the rule that Horae must hold
/// its expected 1200 is never asked, and the aggregate comes out clean.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn r5_an_entry_that_fills_the_conversion_gap_is_not_clean(pool: PgPool) {
    let older = today() - Duration::days(70);
    let first = older.with_day(1).unwrap();
    let mut world = World::new();
    for i in 0..60 {
        let mut e = entry(2000 + i, first + Duration::days(i / 3), "0.34", 8, "100");
        e["billable"] = json!(false);
        world.entries.push(e);
    }
    let harness = Harness::import(pool, world).await;
    let (_, before) = harness.run(ParityMonths::Nightly).await;
    let month = older.format("%Y-%m").to_string();
    let find = |findings: &[ParityFinding]| {
        findings
            .iter()
            .find(|f| {
                f.entity == "report_project"
                    && f.aggregate_key
                        .as_ref()
                        .is_some_and(|k| k["project"] == 8 && k["month"] == month)
            })
            .map(|f| (f.class.clone(), f.rule.clone(), f.fields.clone()))
    };
    eprintln!("R5 before: {:?}", find(&before));
    let source = harness.horae_entry(2000).await;
    sqlx::query(
        r#"INSERT INTO time_entries
           SELECT (jsonb_populate_record(NULL::time_entries, to_jsonb(te) || jsonb_build_object(
                    'id', $2::uuid, 'minutes', 24, 'rounded_minutes', NULL, 'harvest_id', NULL,
                    'notes', 'created in Horae'))).*
             FROM time_entries te WHERE te.id = $1"#,
    )
    .bind(source)
    .bind(Uuid::now_v7())
    .execute(&harness.pool)
    .await
    .unwrap();
    let (summary, after) = harness.run(ParityMonths::Nightly).await;
    let found = find(&after);
    eprintln!("R5 after: {found:?}; unexplained {}", summary.unexplained);
    assert!(
        found
            .as_ref()
            .is_some_and(|(c, r, _)| c == "different" && r.is_none()),
        "R5: {found:?}"
    );
}
