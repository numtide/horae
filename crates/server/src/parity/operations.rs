//! The operations layer (contracts/parity.md, Operations layer): the
//! mirror's replays of time entries through Horae's operations, claimed by
//! the run that stores its findings and grouped into one finding per
//! pattern.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use horae_core::parity::{Class, FieldDiff, Impact, Layer, Rule};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use super::Finding;
use crate::models::harvest_parity::LayerCounts;

/// Samples a pattern's finding keeps.
const SAMPLES: usize = 5;

/// A pattern's finding, with what the store needs besides it.
pub(super) struct PatternFinding {
    pub finding: Finding,
    /// The pattern, which is the finding's fingerprint.
    pub pattern: Vec<u8>,
    pub first_seen_run_id: Uuid,
}

/// What a run took from the replays.
#[derive(Default)]
pub(super) struct Claimed {
    /// `None` when no replay waited.
    pub counts: Option<LayerCounts>,
    pub findings: Vec<PatternFinding>,
}

struct Group {
    action: String,
    outcome: String,
    rule: Option<Rule>,
    code: Option<String>,
    treated_as_active: bool,
    fields: Vec<FieldDiff>,
    replays: i64,
    last_seen: DateTime<Utc>,
    sample: Vec<serde_json::Value>,
}

/// Takes every replay no run has taken yet into `run_id`, in the caller's
/// transaction, so a run that fails to store leaves them for the next.
pub(super) async fn claim(
    conn: &mut PgConnection,
    org_id: Uuid,
    run_id: Uuid,
) -> anyhow::Result<Claimed> {
    let mut rows = sqlx::query!(
        r#"UPDATE harvest_operation_replays SET run_id = $2
            WHERE org_id = $1 AND run_id IS NULL
        RETURNING replayed_at AS "replayed_at: DateTime<Utc>", action, outcome, rule, code,
                  harvest_id, horae_id, fields, pattern, treated_as_active"#,
        org_id,
        run_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    if rows.is_empty() {
        return Ok(Claimed::default());
    }
    let mut counts = LayerCounts::default();
    // By pattern, in the order of each pattern's first replay.
    let mut groups: Vec<(Vec<u8>, Group)> = Vec::new();
    let mut order: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
    rows.sort_by_key(|row| row.replayed_at);
    for row in rows {
        let rule = row.rule.as_deref().map(rule_of).transpose()?;
        match (row.outcome.as_str(), rule) {
            ("equal", _) => {
                counts.equal += 1;
                continue;
            }
            ("skipped", _) => {
                counts.skipped += 1;
                continue;
            }
            (_, Some(rule)) => *counts.known.entry(rule.as_str().to_owned()).or_default() += 1,
            ("refused", None) => counts.refused += 1,
            _ => counts.different += 1,
        }
        let fields: Vec<FieldDiff> = serde_json::from_value(row.fields)?;
        let index = *order.entry(row.pattern.clone()).or_insert_with(|| {
            groups.push((
                row.pattern.clone(),
                Group {
                    action: row.action.clone(),
                    outcome: row.outcome.clone(),
                    rule,
                    code: row.code.clone(),
                    treated_as_active: row.treated_as_active,
                    fields: fields.clone(),
                    replays: 0,
                    last_seen: row.replayed_at,
                    sample: Vec::new(),
                },
            ));
            groups.len() - 1
        });
        let group = &mut groups[index].1;
        group.replays += 1;
        group.last_seen = row.replayed_at;
        if group.sample.len() < SAMPLES {
            group.sample.push(json!({
                "harvest_id": row.harvest_id,
                "horae_id": row.horae_id,
                "fields": fields,
            }));
        }
    }
    let mut findings = Vec::with_capacity(groups.len());
    for (pattern, group) in groups {
        findings.push(pattern_finding(conn, org_id, run_id, pattern, group).await?);
    }
    Ok(Claimed {
        counts: Some(counts),
        findings,
    })
}

async fn pattern_finding(
    conn: &mut PgConnection,
    org_id: Uuid,
    run_id: Uuid,
    pattern: Vec<u8>,
    group: Group,
) -> anyhow::Result<PatternFinding> {
    let first_seen = sqlx::query_scalar!(
        r#"SELECT min(replayed_at) AS "at!: DateTime<Utc>" FROM harvest_operation_replays
            WHERE org_id = $1 AND pattern = $2"#,
        org_id,
        pattern,
    )
    .fetch_one(&mut *conn)
    .await?;
    let first_seen_run_id = sqlx::query_scalar!(
        r#"SELECT f.first_seen_run_id FROM harvest_parity_findings f
             JOIN harvest_parity_runs r ON r.id = f.run_id
            WHERE f.org_id = $1 AND f.layer = 'operations' AND f.fingerprint = $2
            ORDER BY r.started_at, r.id LIMIT 1"#,
        org_id,
        pattern,
    )
    .fetch_optional(&mut *conn)
    .await?
    .unwrap_or(run_id);
    let class = match (group.rule, group.outcome.as_str()) {
        (Some(_), _) => Class::Known,
        (None, "refused") => Class::Refused,
        _ => Class::Different,
    };
    // A refusal's pattern has no field names; its one field is the refusal.
    let names: Vec<&str> = match class {
        Class::Different => group.fields.iter().map(|f| f.field.as_str()).collect(),
        _ => Vec::new(),
    };
    let key = json!({
        "action": group.action,
        "outcome": group.outcome,
        "code": group.code,
        // The person had never been activated in Horae and was active for
        // the replay only (research R-12).
        "treated_as_active": group.treated_as_active,
        "fields": names,
        "replays": group.replays,
        "first_seen": first_seen,
        "last_seen": group.last_seen,
        "sample": group.sample,
    });
    Ok(PatternFinding {
        finding: Finding {
            layer: Layer::Operations,
            entity: "time_entry",
            harvest_id: None,
            horae_id: None,
            aggregate_key: Some(key),
            class,
            rule: group.rule,
            compared: class,
            fields: group.fields,
            bound: None,
            cause: group.action,
            impact: Impact::default(),
            subject: None,
        },
        pattern,
        first_seen_run_id,
    })
}

fn rule_of(text: &str) -> anyhow::Result<Rule> {
    match text {
        "approval_lock" => Ok(Rule::ApprovalLock),
        other => anyhow::bail!("unknown replay rule {other:?}"),
    }
}
