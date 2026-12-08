use dioxus::prelude::*;
use uuid::Uuid;

use super::text::{self, NONE};
use crate::components::badge::Badge;
use crate::components::card::Card;
use crate::components::icons::NavIcon;
use crate::components::menu::{MenuItem, RowActions};
use crate::components::table::DataTable;
use crate::components::today::local_time;
use crate::i18n::use_tr;
use crate::models::harvest_parity::{ParityExplained, ParityMonths, ParityRunSummary};

/// The results a rule explains or leaves out, folded away.
#[component]
pub(super) fn Explained(rows: Vec<ParityExplained>) -> Element {
    let tr = use_tr();
    let mut open = use_signal(|| false);
    if rows.is_empty() {
        return rsx! {};
    }
    let count = |not_compared: bool| -> i64 {
        rows.iter()
            .filter(|row| row.not_compared == not_compared)
            .map(|row| row.records)
            .sum()
    };
    let (explained, not_compared) = (count(false), count(true));
    rsx! {
        section { class: "card p-0 overflow-hidden mb-6", aria_labelledby: "parity-explained", "data-testid": "parity-explained",
            div { class: "flex items-center justify-between gap-3 flex-wrap px-6 py-4",
                h2 { class: "card-title m-0",
                    button { id: "parity-explained", r#type: "button", class: "disclosure",
                        aria_expanded: if open() { "true" } else { "false" }, aria_controls: "parity-explained-rows",
                        onclick: move |_| open.toggle(),
                        NavIcon { name: if open() { "chevron-down" } else { "chevron-right" }, class: "size-4" }
                        {tr.harvest_parity_explained_title()}
                    }
                }
                div { class: "flex gap-2 flex-wrap",
                    if explained > 0 {
                        Badge { variant: "neutral", {tr.harvest_parity_explained_count(text::count(explained))} }
                    }
                    if not_compared > 0 {
                        Badge { variant: "neutral", {tr.harvest_parity_not_compared_count(text::count(not_compared))} }
                    }
                }
            }
            if open() {
                div { id: "parity-explained-rows",
                    DataTable { label: tr.harvest_parity_explained_title(), flush: true,
                        table {
                            thead {
                                tr {
                                    th { scope: "col", {tr.harvest_parity_cause()} }
                                    th { scope: "col", class: "text-right", {tr.harvest_parity_records()} }
                                    th { scope: "col", class: "text-right", {tr.harvest_parity_hours()} }
                                    th { scope: "col", class: "text-right", {tr.harvest_parity_amount()} }
                                }
                            }
                            tbody {
                                for (group , total) in [(false, explained), (true, not_compared)] {
                                    if total > 0 {
                                        tr { key: "{group}", class: "table-group",
                                            th { scope: "colgroup", colspan: "4",
                                                if group { {tr.harvest_parity_not_compared()} } else { {tr.harvest_parity_explained_title()} }
                                            }
                                        }
                                    }
                                    for row in rows.iter().filter(|row| row.not_compared == group) {
                                        tr { key: "{row.rule}",
                                            th { scope: "row", class: "font-normal", {tr.harvest_parity_rule(row.rule.clone())} }
                                            td { class: "text-right text-mono", {text::count(row.records)} }
                                            td { class: "text-right text-mono",
                                                if row.impact.minutes == 0 { {NONE} } else { {text::hours(row.impact.minutes)} }
                                            }
                                            td { class: "text-right text-mono", {text::or_none(text::amounts(&row.impact.amounts))} }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The latest checks, with how many differences each left unexplained.
#[component]
pub(super) fn Checks(
    runs: Vec<ParityRunSummary>,
    /// The one whose results are shown.
    shown: Option<Uuid>,
    on_select: Callback<Uuid>,
) -> Element {
    let tr = use_tr();
    let most = runs.iter().map(|run| run.unexplained).max().unwrap_or(0);
    rsx! {
        Card { title: tr.harvest_parity_checks_title(), id: "parity-checks", flush: true, class: "mb-6",
            DataTable { label: tr.harvest_parity_checks_title(), flush: true, compact: true,
                table { "data-testid": "parity-checks",
                    thead {
                        tr {
                            th { scope: "col", {tr.harvest_parity_when()} }
                            th { scope: "col", {tr.harvest_parity_result()} }
                            th { scope: "col", class: "text-right", {tr.harvest_parity_unexplained()} }
                            th { scope: "col", class: "text-right", {tr.harvest_parity_new()} }
                            th { scope: "col", class: "text-right", {tr.harvest_parity_months()} }
                            // Positioned, or the hidden text escapes the scroller and widens the page.
                            th { scope: "col", class: "relative", span { class: "sr-only", {tr.action_menu()} } }
                        }
                    }
                    tbody {
                        for run in runs {
                            Check { key: "{run.id}", current: shown == Some(run.id), run, most, on_select }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Check(run: ParityRunSummary, current: bool, most: i32, on_select: Callback<Uuid>) -> Element {
    let tr = use_tr();
    let id = run.id;
    let open = use_callback(move |_| on_select.call(id));
    let completed = text::completed(&run);
    let when = local_time(run.started_at)
        .format(text::DAY_TIME)
        .to_string();
    let tone = match run.status.as_str() {
        "succeeded" => "success",
        "partial" => "warning",
        "running" => "info",
        _ => "danger",
    };
    let months = match run.months_mode {
        ParityMonths::All => tr.harvest_parity_months_all(),
        ParityMonths::Nightly if completed => run.months.len().to_string(),
        ParityMonths::Nightly => NONE.to_owned(),
    };
    rsx! {
        tr { class: current.then_some("selected"), aria_current: current.then_some("true"),
            td { class: "text-mono whitespace-nowrap",
                if completed {
                    button { r#type: "button", class: "disclosure text-mono", onclick: move |_| on_select.call(id), "{when}" }
                } else {
                    "{when}"
                }
            }
            td { Badge { variant: tone, {tr.harvest_parity_run_status(run.status.clone())} } }
            td { class: "text-right text-mono",
                if completed {
                    span { class: "flex items-center justify-between gap-3",
                        if most > 0 {
                            progress { class: "proj-bar parity-bar", max: "{most}", value: "{run.unexplained}", aria_hidden: "true" }
                        }
                        span { class: "ml-auto", {text::count(run.unexplained.into())} }
                    }
                } else {
                    {NONE}
                }
            }
            td { class: "text-right text-mono", if completed { {text::count(run.pending.into())} } else { {NONE} } }
            td { class: "text-right text-mono text-secondary", "{months}" }
            td { class: "text-right",
                if completed {
                    RowActions { id: "parity-check-{id}", name: tr.harvest_parity_check_name(when.clone()),
                        MenuItem { onclick: open, {tr.harvest_parity_open_check()} }
                        a { role: "menuitem", tabindex: "-1", class: "menu-item", href: text::download_href(&run), download: "",
                            {tr.harvest_parity_download()}
                        }
                    }
                }
            }
        }
    }
}

/// What the import leaves behind in Harvest.
#[component]
pub(super) fn NotCopied(run: ParityRunSummary) -> Element {
    let tr = use_tr();
    if run.not_imported.is_empty() && run.expenses_excluded.is_empty() {
        return rsx! {};
    }
    rsx! {
        Card { title: tr.harvest_parity_not_copied_title(), id: "parity-not-copied", flush: true,
            DataTable { label: tr.harvest_parity_not_copied_title(), flush: true,
                table { "data-testid": "parity-not-copied",
                    thead {
                        tr {
                            th { scope: "col", {tr.harvest_parity_field_label()} }
                            th { scope: "col", class: "text-right", {tr.harvest_parity_records()} }
                            th { scope: "col", class: "text-right", {tr.harvest_parity_amount()} }
                        }
                    }
                    tbody {
                        for field in run.not_imported {
                            tr { key: "{field.entity}-{field.field}",
                                th { scope: "row", class: "font-normal",
                                    span { class: "inline-flex items-center gap-3 flex-wrap",
                                        {tr.harvest_parity_not_copied_field(text::entity_label(tr, &field.entity), text::field_label(tr, &field.field))}
                                        if field.changes_amount {
                                            Badge { variant: "warning", {tr.harvest_parity_changes_amount()} }
                                        }
                                    }
                                }
                                td { class: "text-right text-mono", {text::count(field.records)} }
                                td { class: "text-right text-mono", {NONE} }
                            }
                        }
                        for expense in run.expenses_excluded {
                            tr { key: "{expense.from}-{expense.currency}",
                                th { scope: "row", class: "font-normal",
                                    {tr.harvest_parity_expenses()}
                                    span { class: "name-cell-secondary", "{expense.from.format(\"%d %b %Y\")} – {expense.to.format(\"%d %b %Y\")}" }
                                }
                                td { class: "text-right text-mono", {NONE} }
                                td { class: "text-right text-mono", {horae_core::money::format_cents(expense.cents, &expense.currency)} }
                            }
                        }
                    }
                }
            }
        }
    }
}
