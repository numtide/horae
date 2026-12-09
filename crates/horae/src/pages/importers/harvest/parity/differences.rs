use std::collections::HashSet;

use dioxus::prelude::*;
use uuid::Uuid;

use super::FoundError;
use super::text::{self, NONE};
use crate::components::badge::Badge;
use crate::components::button::{Button, ButtonVariant};
use crate::components::icons::NavIcon;
use crate::components::screen_state::{EmptyState, LoadError};
use crate::components::table::{DataTable, NameCell, TableMessage, TableSkeleton};
use crate::components::today::local_time;
use crate::i18n::use_tr;
use crate::models::harvest_parity::{
    ParityCause, ParityField, ParityGroup, ParityRecord, ParityRunSummary, ParityValueKind,
};
use crate::server_fns;

const COLUMNS: usize = 4;
const DIFFERENCES_ID: &str = "parity-differences-title";

/// A run's differences by cause; a cause opens to its records.
#[component]
pub(super) fn Differences(
    run: ParityRunSummary,
    /// `None` while they load.
    found: Option<Result<Vec<ParityGroup>, FoundError>>,
    /// A newer check is running.
    busy: bool,
    on_retry: Callback<()>,
) -> Element {
    let tr = use_tr();
    let open = use_signal(HashSet::<ParityCause>::new);
    let date = local_time(run.started_at).format(text::WHEN).to_string();
    rsx! {
        section { class: "card p-0 overflow-hidden mb-6", aria_labelledby: DIFFERENCES_ID, "data-testid": "parity-differences",
            div { class: "flex items-center justify-between gap-3 px-6 py-4",
                h2 { id: DIFFERENCES_ID, tabindex: "-1", class: "card-title m-0", {tr.harvest_parity_differences_title()} }
                a { class: "text-sm py-1", href: text::download_href(&run), download: "", "data-testid": "parity-download",
                    aria_label: tr.harvest_parity_csv_label(date), {tr.harvest_parity_csv()}
                }
            }
            DataTable { label: tr.harvest_parity_differences_label(), flush: true, busy,
                table { class: "name-table",
                    thead {
                        tr {
                            th { scope: "col", {tr.harvest_parity_difference()} }
                            th { scope: "col", class: "text-right", {tr.harvest_parity_hours()} }
                            th { scope: "col", class: "text-right", {tr.harvest_parity_amount()} }
                            th { scope: "col", {tr.harvest_parity_status()} }
                        }
                    }
                    tbody {
                        match found {
                            None => rsx! { TableSkeleton { columns: COLUMNS, label: tr.harvest_parity_differences_loading() } },
                            Some(Err(FoundError(error))) => rsx! {
                                TableMessage { columns: COLUMNS,
                                    LoadError { error, what: tr.harvest_parity_what(), retry: on_retry, inset: true, focus_on_recovery: DIFFERENCES_ID }
                                }
                            },
                            // Findings are kept for less time than their run.
                            Some(Ok(groups)) if groups.is_empty() && !text::clean(&run) => rsx! {
                                TableMessage { columns: COLUMNS,
                                    EmptyState { icon: "history", title: tr.harvest_parity_differences_gone(), inset: true }
                                }
                            },
                            Some(Ok(groups)) if groups.is_empty() => rsx! {
                                TableMessage { columns: COLUMNS,
                                    EmptyState { icon: "check", title: tr.harvest_parity_differences_empty(), success: true, inset: true }
                                }
                            },
                            Some(Ok(groups)) => rsx! {
                                for (index , group) in groups.iter().enumerate() {
                                    Group {
                                        key: "{group.cause:?}",
                                        run: run.id,
                                        group: group.clone(),
                                        index,
                                        first: index == 0 || groups[index - 1].cause.layer != group.cause.layer,
                                        open,
                                    }
                                }
                            },
                        }
                    }
                }
            }
        }
    }
}

/// A cause's row, under its layer's heading when it is the layer's first, and
/// its records while it is open.
#[component]
fn Group(
    run: Uuid,
    group: ParityGroup,
    index: usize,
    first: bool,
    open: Signal<HashSet<ParityCause>>,
) -> Element {
    let tr = use_tr();
    let expanded = open.read().contains(&group.cause);
    let since = local_time(group.since).format(text::DAY).to_string();
    let secondary = tr.harvest_parity_group_since(since, text::group_size(tr, &group));
    let hours = if group.impact.minutes == 0 {
        NONE.to_owned()
    } else {
        text::hours(group.impact.minutes)
    };
    let amount = text::or_none(text::amounts(&group.impact.amounts));
    let cause = group.cause.clone();
    rsx! {
        if first {
            tr { class: "table-group",
                th { scope: "colgroup", colspan: "{COLUMNS}", {tr.harvest_parity_layer(group.cause.layer.clone())} }
            }
        }
        tr { "data-testid": "parity-group",
            NameCell { secondary: rsx! { span { class: "disclosure-inset", "{secondary}" } },
                button { r#type: "button", class: "disclosure", id: "parity-group-{index}",
                    aria_expanded: if expanded { "true" } else { "false" }, aria_controls: "parity-records-{index}",
                    onclick: move |_| {
                        let mut open = open;
                        let mut open = open.write();
                        if !open.remove(&cause) {
                            open.insert(cause.clone());
                        }
                    },
                    NavIcon { name: if expanded { "chevron-down" } else { "chevron-right" }, class: "size-4" }
                    {text::cause_title(tr, &group.cause)}
                }
            }
            td { class: "text-right text-mono", "{hours}" }
            td { class: "text-right text-mono whitespace-nowrap", "{amount}" }
            td {
                div { class: "flex flex-col items-start gap-1",
                    if group.confirmed > 0 {
                        Badge { variant: "danger", {tr.harvest_parity_confirmed()} }
                    }
                    if group.pending > 0 {
                        Badge { variant: "warning", {tr.harvest_parity_new()} }
                    }
                }
            }
        }
        if expanded {
            tr { id: "parity-records-{index}", class: "table-detail",
                td { colspan: "{COLUMNS}", Records { run, cause: group.cause.clone() } }
            }
        }
    }
}

/// A cause's records, a page at a time.
#[component]
fn Records(run: Uuid, cause: ParityCause) -> Element {
    let tr = use_tr();
    let label = text::cause_title(tr, &cause);
    let entity = text::entity_label(tr, &cause.entity);
    // The component is mounted anew for another run or cause.
    let cause = use_signal(|| cause);
    let mut records = use_signal(Vec::<ParityRecord>::new);
    let mut more = use_signal(|| false);
    let mut loading = use_signal(|| true);
    let mut error = use_signal(|| None::<ServerFnError>);
    let load = use_callback(move |_: ()| {
        spawn(async move {
            loading.set(true);
            let cause = cause.peek().clone();
            let offset = records.peek().len() as i64;
            match server_fns::harvest_parity_records(run, cause, offset).await {
                Ok(page) => {
                    records.write().extend(page.records);
                    more.set(page.more);
                    error.set(None);
                }
                Err(failure) => error.set(Some(failure)),
            }
            loading.set(false);
        });
    });
    use_effect(move || load.call(()));
    let load_more = use_callback(move |_| load.call(()));

    let rows = records.read();
    let values = rows.iter().any(|record| !record.fields.is_empty());
    let expected = rows
        .iter()
        .flat_map(|record| &record.fields)
        .any(|field| field.expected.is_some());
    let columns = if values { 4 } else { 3 };
    rsx! {
        // Without a label of its own: the table around it is the one that scrolls.
        DataTable { flush: true, compact: true, busy: loading() && !rows.is_empty(),
            table { class: "name-table", aria_label: label, "data-testid": "parity-records",
                thead {
                    tr {
                        th { scope: "col", "{entity}" }
                        if values {
                            th { scope: "col", class: "text-right", {tr.harvest_parity_side_harvest()} }
                            th { scope: "col", class: "text-right", {tr.harvest_parity_side_horae()} }
                            th { scope: "col", class: "text-right",
                                if expected { {tr.harvest_parity_from_entries()} } else { {tr.harvest_parity_off()} }
                            }
                        } else {
                            th { scope: "col", class: "text-right", {tr.harvest_parity_hours()} }
                            th { scope: "col", class: "text-right", {tr.harvest_parity_amount()} }
                        }
                    }
                }
                tbody {
                    for record in rows.iter() {
                        Record { key: "{record.id}", record: record.clone(), values, expected, columns, entity: entity.clone() }
                    }
                    if let Some(failure) = error() {
                        TableMessage { columns,
                            LoadError { error: failure, what: tr.harvest_parity_records_what(), retry: load, pending: loading(), inset: true }
                        }
                    } else if loading() && rows.is_empty() {
                        TableSkeleton { columns, label: tr.harvest_parity_records_loading() }
                    }
                }
            }
        }
        if more() && error.read().is_none() {
            div { class: "p-4",
                Button { variant: ButtonVariant::Secondary, small: true, label: tr.action_load_more(), disabled: loading(), onclick: load_more }
            }
        }
    }
}

/// A record on one row or, with several differing fields, a row for its name
/// and one for each field.
#[component]
fn Record(
    record: ParityRecord,
    values: bool,
    expected: bool,
    columns: usize,
    entity: String,
) -> Element {
    let tr = use_tr();
    let (title, mut under) = text::subject_lines(tr, &record.subject);
    let title = if title.is_empty() { entity } else { title };
    if let Some(id) = record.harvest_id {
        under.push(tr.harvest_parity_harvest_id(id.to_string()));
    }
    let secondary = (!under.is_empty()).then(|| {
        let line = under.join(" · ");
        rsx! { "{line}" }
    });
    let name = match record.link {
        Some(link) => rsx! { Link { to: text::link_path(link), "{title}" } },
        None => rsx! { "{title}" },
    };
    if !values {
        let hours = if record.minutes == 0 {
            NONE.to_owned()
        } else {
            text::hours(record.minutes)
        };
        let amount = text::or_none(text::amounts(record.amount.as_slice()));
        return rsx! {
            tr {
                NameCell { secondary, {name} }
                td { class: "text-right text-mono", "{hours}" }
                td { class: "text-right text-mono", "{amount}" }
            }
        };
    }
    let single = record.fields.len() == 1 && !expected;
    rsx! {
        if single {
            tr {
                NameCell { secondary, {name} }
                Values { field: record.fields[0].clone(), expected }
            }
        } else {
            tr {
                td { colspan: "{columns}", class: "name-cell",
                    span { class: "name-cell-name", {name} }
                    if let Some(secondary) = secondary {
                        span { class: "name-cell-secondary", {secondary} }
                    }
                }
            }
            for field in record.fields.iter() {
                tr { key: "{field.field}",
                    th { scope: "row", class: "font-normal",
                        {text::field_label(tr, &field.field)}
                        if let Some(amount) = record.amount.as_ref().filter(|_| field.kind == ParityValueKind::Money) {
                            " · {amount.currency}"
                        }
                    }
                    Values { field: field.clone(), expected }
                }
            }
        }
    }
}

/// A field's cells: both sides, then what Harvest's entries add up to or how
/// far apart the sides are.
#[component]
fn Values(field: ParityField, expected: bool) -> Element {
    let tr = use_tr();
    let mono = field.kind != ParityValueKind::Text;
    let class = if mono {
        "text-right text-mono"
    } else {
        "text-right wrap-anywhere"
    };
    let last = match &field.expected {
        Some(sum) => text::value(tr, field.kind, sum),
        None if expected => NONE.to_owned(),
        None => text::off(&field),
    };
    rsx! {
        td { class, {text::value(tr, field.kind, &field.harvest)} }
        td { class, {text::value(tr, field.kind, &field.horae)} }
        td { class: if !expected && last != NONE { "text-right text-mono parity-off" } else { "text-right text-mono" }, "{last}" }
    }
}
