//! A run's findings as the parity page reads them: grouped by cause with
//! the hours and money at stake, and a group's records by name, with where
//! Horae shows each (contracts/parity.md, Differences).

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, NaiveDate, Utc};
use horae_core::parity::{FieldDiff, FieldKind, Layer, Rule, decimal_hours_to_minutes, field_kind};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::DIMENSIONS;
use crate::models::harvest_parity::{
    ParityAmount, ParityCause, ParityDifferences, ParityExplained, ParityField, ParityGroup,
    ParityImpact, ParityLink, ParityRecord, ParityRecords, ParityRunSummary, ParitySubject,
    ParityValueKind,
};

/// Records of a group read at a time.
pub const PAGE: i64 = 50;

/// Adds hours and an amount to an impact.
fn add(impact: &mut ParityImpact, minutes: i64, currency: &str, cents: i64) {
    impact.minutes += minutes;
    if cents == 0 {
        return;
    }
    match impact.amounts.iter_mut().find(|a| a.currency == currency) {
        Some(amount) => amount.cents += cents,
        None => impact.amounts.push(ParityAmount {
            currency: currency.to_owned(),
            cents,
        }),
    }
    impact.amounts.sort_by_key(|amount| Reverse(amount.cents));
}

/// The order the page lists layers in.
fn layer_order(layer: &str) -> usize {
    [
        Layer::Records,
        Layer::Invoices,
        Layer::Totals,
        Layer::Operations,
    ]
    .iter()
    .position(|known| known.as_str() == layer)
    .unwrap_or(usize::MAX)
}

fn rule_of(text: &str) -> Option<Rule> {
    serde_json::from_value(Value::String(text.to_owned())).ok()
}

/// A run's findings by cause.
pub async fn by_cause(
    conn: &mut PgConnection,
    org_id: Uuid,
    run: &ParityRunSummary,
) -> anyhow::Result<ParityDifferences> {
    // A row per currency: amounts in two do not add up.
    let rows = sqlx::query!(
        r#"SELECT f.layer, f.entity, f.class, f.cause, f.rule, f.currency,
                  sum(CASE WHEN f.layer = 'operations'
                        THEN COALESCE((f.aggregate_key->>'replays')::bigint, 1)
                        ELSE 1 END)::bigint AS "records!",
                  count(*) FILTER (WHERE f.confirmed) AS "confirmed!",
                  count(*) FILTER (WHERE NOT f.confirmed) AS "pending!",
                  min(COALESCE(first.started_at, $3)) AS "since!: DateTime<Utc>",
                  sum(f.minutes_off)::bigint AS "minutes!",
                  sum(f.cents_off)::bigint AS "cents!"
             FROM harvest_parity_findings f
             LEFT JOIN harvest_parity_runs first
               ON first.id = f.first_seen_run_id AND first.org_id = f.org_id
            WHERE f.org_id = $1 AND f.run_id = $2
            GROUP BY f.layer, f.entity, f.class, f.cause, f.rule, f.currency"#,
        org_id,
        run.id,
        run.started_at as DateTime<Utc>,
    )
    .fetch_all(conn)
    .await?;

    let mut total = ParityImpact::default();
    let mut groups: BTreeMap<ParityCause, ParityGroup> = BTreeMap::new();
    let mut rules: BTreeMap<String, ParityImpact> = BTreeMap::new();
    for row in rows {
        if let Some(rule) = row.rule {
            // Every report repeats the same time: the clients' months, where
            // each entry is once, stand for all of them.
            if row.layer == Layer::Records.as_str() || row.entity == "report_client" {
                add(
                    rules.entry(rule).or_default(),
                    row.minutes,
                    &row.currency,
                    row.cents,
                );
            }
            continue;
        }
        if row.layer == Layer::Records.as_str() {
            add(&mut total, row.minutes, &row.currency, row.cents);
        }
        let cause = ParityCause {
            layer: row.layer,
            entity: row.entity,
            class: row.class,
            cause: row.cause,
        };
        let group = groups.entry(cause.clone()).or_insert_with(|| ParityGroup {
            cause,
            records: 0,
            confirmed: 0,
            pending: 0,
            since: row.since,
            impact: ParityImpact::default(),
        });
        group.records += row.records;
        group.confirmed += row.confirmed;
        group.pending += row.pending;
        group.since = group.since.min(row.since);
        add(&mut group.impact, row.minutes, &row.currency, row.cents);
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by_key(|group| {
        let amount = group.impact.amounts.first().map_or(0, |a| a.cents);
        (
            layer_order(&group.cause.layer),
            Reverse(amount),
            Reverse(group.impact.minutes),
            Reverse(group.records),
        )
    });

    // The run's counts, not the findings: some rules store one finding for
    // many records.
    let mut counts: BTreeMap<&str, i64> = BTreeMap::new();
    for layer in run.counts.values() {
        for (rule, records) in &layer.known {
            *counts.entry(rule).or_default() += records;
        }
    }
    let mut explained: Vec<_> = counts
        .into_iter()
        .filter(|(_, records)| *records > 0)
        .map(|(rule, records)| ParityExplained {
            rule: rule.to_owned(),
            not_compared: rule_of(rule).is_some_and(Rule::not_compared),
            records,
            impact: rules.remove(rule).unwrap_or_default(),
        })
        .collect();
    explained.sort_by_key(|row| (row.not_compared, Reverse(row.records)));
    Ok(ParityDifferences {
        groups,
        explained,
        impact: total,
    })
}

/// A finding, or one replay of an operations finding.
struct Row {
    id: Uuid,
    harvest_id: Option<i64>,
    horae_id: Option<Uuid>,
    aggregate_key: Option<Value>,
    fields: Value,
    bound: Option<Value>,
    confirmed: bool,
    minutes: i64,
    cents: i64,
    currency: String,
    subject: Option<Value>,
}

/// A page of a group's records, the largest first.
pub async fn records(
    conn: &mut PgConnection,
    org_id: Uuid,
    run_id: Uuid,
    group: &ParityCause,
    offset: i64,
) -> anyhow::Result<ParityRecords> {
    let mut rows = if group.layer == Layer::Operations.as_str() {
        sqlx::query_as!(
            Row,
            r#"SELECT o.id, o.harvest_id AS "harvest_id?", o.horae_id,
                      NULL::jsonb AS aggregate_key, o.fields, NULL::jsonb AS bound, f.confirmed,
                      0::bigint AS "minutes!", 0::bigint AS "cents!", '' AS "currency!",
                      NULL::jsonb AS subject
                 FROM harvest_operation_replays o
                 JOIN harvest_parity_findings f
                   ON f.run_id = o.run_id AND f.org_id = o.org_id AND f.layer = 'operations'
                  AND f.fingerprint = o.pattern
                WHERE o.org_id = $1 AND o.run_id = $2 AND f.entity = $3 AND f.class = $4
                  AND f.cause = $5
                ORDER BY o.replayed_at DESC, o.id
                LIMIT $6 OFFSET $7"#,
            org_id,
            run_id,
            group.entity,
            group.class,
            group.cause,
            PAGE + 1,
            offset.max(0),
        )
        .fetch_all(&mut *conn)
        .await?
    } else {
        sqlx::query_as!(
            Row,
            r#"SELECT id, harvest_id, horae_id, aggregate_key, fields, bound, confirmed,
                      minutes_off AS minutes, cents_off AS cents, currency, subject
                 FROM harvest_parity_findings
                WHERE org_id = $1 AND run_id = $2 AND layer = $3 AND entity = $4 AND class = $5
                  AND cause = $6 AND class <> 'known'
                ORDER BY cents_off DESC, minutes_off DESC, id
                LIMIT $7 OFFSET $8"#,
            org_id,
            run_id,
            group.layer,
            group.entity,
            group.class,
            group.cause,
            PAGE + 1,
            offset.max(0),
        )
        .fetch_all(&mut *conn)
        .await?
    };
    let page = usize::try_from(PAGE)?;
    let more = rows.len() > page;
    rows.truncate(page);

    let fields: Vec<Vec<FieldDiff>> = rows
        .iter()
        .map(|row| serde_json::from_value(row.fields.clone()))
        .collect::<Result<_, _>>()?;
    let names = Names::load(conn, org_id, &rows, &fields).await?;
    let records = rows
        .into_iter()
        .zip(fields)
        .map(|(row, fields)| record(group, row, fields, &names))
        .collect::<Result<_, serde_json::Error>>()?;
    Ok(ParityRecords { records, more })
}

fn record(
    group: &ParityCause,
    row: Row,
    fields: Vec<FieldDiff>,
    names: &Names,
) -> Result<ParityRecord, serde_json::Error> {
    let mut subject: ParitySubject = row
        .subject
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    let mut link = None;
    if let Some(key) = &row.aggregate_key {
        let period = |name: &str, suffix: &str| {
            let text = key.get(name)?.as_str()?;
            format!("{text}{suffix}").parse::<NaiveDate>().ok()
        };
        subject.month = period("month", "-01");
        subject.week = period("week", "");
        // The most specific last: it is what the record links to.
        for (kind, slot) in [
            ("client", &mut subject.client),
            ("person", &mut subject.person),
            ("task", &mut subject.task),
            ("project", &mut subject.project),
        ] {
            let Some(reference) = key.get(kind).map(reference_text) else {
                continue;
            };
            match names.resolve(kind, &reference) {
                Some((id, name)) => {
                    *slot = Some(name.to_owned());
                    link = link_to(kind, id);
                }
                None if slot.is_none() => *slot = Some(reference),
                None => {}
            }
        }
    }
    if let Some(id) = row.horae_id {
        if let Some(entry) = names.entries.get(&id) {
            subject = entry.subject.clone();
            link = Some(ParityLink::TimeEntry {
                user_id: entry.user_id,
                date: entry.date,
            });
        } else if let Some((number, client)) = names.invoices.get(&id) {
            subject.name = Some(number.clone());
            subject.client = Some(client.clone());
            link = Some(ParityLink::Invoice(id));
        } else if let Some(name) = names.by_id.get(&id) {
            subject.name = Some(name.clone());
            link = link_to(&group.entity, id);
        }
    }
    let fields = fields
        .into_iter()
        .map(|field| shown(field, row.bound.as_ref(), names))
        .collect();
    Ok(ParityRecord {
        id: row.id,
        harvest_id: row.harvest_id,
        subject,
        link,
        fields,
        confirmed: row.confirmed,
        minutes: row.minutes,
        amount: (row.cents != 0).then_some(ParityAmount {
            currency: row.currency,
            cents: row.cents,
        }),
    })
}

fn link_to(kind: &str, id: Uuid) -> Option<ParityLink> {
    Some(match kind {
        "client" => ParityLink::Client(id),
        "project" => ParityLink::Project(id),
        "task" => ParityLink::Task(id),
        "person" => ParityLink::Person(id),
        _ => return None,
    })
}

/// A field as it is shown: decimal hours as minutes, references by name, and
/// for an aggregate what its Harvest entries add up to.
fn shown(field: FieldDiff, bound: Option<&Value>, names: &Names) -> ParityField {
    let FieldDiff {
        field,
        harvest,
        horae,
    } = field;
    let expected = bound
        .and_then(|bound| {
            bound.get(match field.as_str() {
                "hours" => "expected_minutes",
                "billable_hours" | "uninvoiced_minutes" => "expected_billable_minutes",
                "billable_amount" | "uninvoiced_amount" => "expected_amount",
                _ => return None,
            })
        })
        .map(reference_text);
    let (kind, convert): (_, fn(String) -> String) = match field_kind(&field) {
        FieldKind::Hours => (ParityValueKind::Minutes, |text| {
            decimal_hours_to_minutes(&text).map_or(text, |minutes| minutes.to_string())
        }),
        FieldKind::Minutes => (ParityValueKind::Minutes, |text| text),
        FieldKind::Money => (ParityValueKind::Money, |text| text),
        FieldKind::Text => (ParityValueKind::Text, |text| text),
    };
    let named = |text: String| match names.resolve(&field, &text) {
        Some((_, name)) => name.to_owned(),
        None => convert(text),
    };
    let (harvest, horae) = (named(harvest), named(horae));
    ParityField {
        field,
        kind,
        harvest,
        horae,
        expected,
    }
}

/// A key's value as text: an id, or `horae:<id>`.
fn reference_text(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

/// `horae:<id>`, how a record without Harvest provenance is referred to.
fn horae_reference(text: &str) -> Option<Uuid> {
    text.strip_prefix("horae:")?.parse().ok()
}

struct EntryNames {
    user_id: Uuid,
    date: NaiveDate,
    subject: ParitySubject,
}

/// The names behind a page of findings.
#[derive(Default)]
struct Names {
    /// Horae's id of a Harvest one, by kind.
    mapped: HashMap<(String, i64), Uuid>,
    /// Clients, projects, tasks and people.
    by_id: HashMap<Uuid, String>,
    entries: HashMap<Uuid, EntryNames>,
    /// Number and client.
    invoices: HashMap<Uuid, (String, String)>,
}

impl Names {
    async fn load(
        conn: &mut PgConnection,
        org_id: Uuid,
        rows: &[Row],
        fields: &[Vec<FieldDiff>],
    ) -> sqlx::Result<Self> {
        let keys = rows
            .iter()
            .filter_map(|row| row.aggregate_key.as_ref())
            .flat_map(|key| DIMENSIONS.iter().filter_map(|kind| key.get(kind)))
            .map(reference_text);
        let values = fields
            .iter()
            .flatten()
            .filter(|field| DIMENSIONS.contains(&field.field.as_str()))
            .flat_map(|field| [field.harvest.clone(), field.horae.clone()]);
        let references: Vec<String> = keys.chain(values).collect();
        let harvest_ids: Vec<i64> = references
            .iter()
            .filter_map(|text| text.parse().ok())
            .collect();
        let mut ids: Vec<Uuid> = rows.iter().filter_map(|row| row.horae_id).collect();
        ids.extend(references.iter().filter_map(|text| horae_reference(text)));

        let mut names = Self::default();
        for row in sqlx::query!(
            r#"SELECT harvest_entity_type::text AS "kind!", harvest_import_id, horae_id
                 FROM harvest_import_map
                WHERE org_id = $1 AND harvest_import_id = ANY($2)
                  AND harvest_entity_type IN ('client', 'project', 'task', 'person')"#,
            org_id,
            &harvest_ids,
        )
        .fetch_all(&mut *conn)
        .await?
        {
            ids.push(row.horae_id);
            names
                .mapped
                .insert((row.kind, row.harvest_import_id), row.horae_id);
        }
        names.by_id = sqlx::query!(
            r#"SELECT id AS "id!", name AS "name!" FROM clients WHERE org_id = $1 AND id = ANY($2)
               UNION ALL SELECT id, name FROM projects WHERE org_id = $1 AND id = ANY($2)
               UNION ALL SELECT id, name FROM tasks WHERE org_id = $1 AND id = ANY($2)
               UNION ALL SELECT id, name FROM users WHERE org_id = $1 AND id = ANY($2)"#,
            org_id,
            &ids,
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|row| (row.id, row.name))
        .collect();
        names.entries = sqlx::query!(
            r#"SELECT te.id, te.user_id, te.spent_date AS "date: NaiveDate", u.name AS person,
                      p.name AS project, t.name AS task
                 FROM time_entries te
                 JOIN users u ON u.id = te.user_id
                 JOIN projects p ON p.id = te.project_id
                 JOIN tasks t ON t.id = te.task_id
                WHERE te.org_id = $1 AND te.id = ANY($2)"#,
            org_id,
            &ids,
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|row| {
            let entry = EntryNames {
                user_id: row.user_id,
                date: row.date,
                subject: ParitySubject {
                    person: Some(row.person),
                    project: Some(row.project),
                    task: Some(row.task),
                    date: Some(row.date),
                    ..ParitySubject::default()
                },
            };
            (row.id, entry)
        })
        .collect();
        names.invoices = sqlx::query!(
            r#"SELECT i.id, i.number, c.name AS client FROM invoices i
                 JOIN clients c ON c.id = i.client_id
                WHERE i.org_id = $1 AND i.id = ANY($2)"#,
            org_id,
            &ids,
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|row| (row.id, (row.number, row.client)))
        .collect();
        Ok(names)
    }

    /// The Horae record a reference of `kind` names.
    fn resolve(&self, kind: &str, reference: &str) -> Option<(Uuid, &str)> {
        if !DIMENSIONS.contains(&kind) {
            return None;
        }
        let id = match reference.parse::<i64>() {
            Ok(id) => *self.mapped.get(&(kind.to_owned(), id))?,
            Err(_) => horae_reference(reference)?,
        };
        Some((id, self.by_id.get(&id)?))
    }
}
