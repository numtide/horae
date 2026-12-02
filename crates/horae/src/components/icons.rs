use dioxus::prelude::*;

/// A 16×16 stroked navigation glyph, drawn in `currentColor` so it inherits the
/// rail row's muted colour. Unknown names render nothing.
#[component]
pub fn NavIcon(name: String, #[props(default)] class: String) -> Element {
    let body = match name.as_str() {
        "arrow-left" => rsx! {
            path { d: "M13 8 H3 M7 4 L3 8 L7 12" }
        },
        "chevron-right" => rsx! {
            path { d: "M6 4 L10 8 L6 12" }
        },
        "chevron-down" => rsx! {
            path { d: "M4 6 L8 10 L12 6" }
        },
        "pencil" => rsx! {
            path { d: "M10.5 3 L13 5.5 L5.5 13 H3 V10.5 Z M9 4.5 L11.5 7" }
        },
        "info" => rsx! {
            circle { cx: "8", cy: "8", r: "6" }
            path { d: "M8 7 V11 M8 4.5 V4.6" }
        },
        "check" => rsx! {
            path { d: "M3 8.5 L6.5 12 L13 4.5" }
        },
        "x" => rsx! {
            path { d: "M4 4 L12 12 M12 4 L4 12" }
        },
        "x-circle" => rsx! {
            circle { cx: "8", cy: "8", r: "6" }
            path { d: "M6 6 L10 10 M10 6 L6 10" }
        },
        "warning" => rsx! {
            path { d: "M8 2.2 L14.2 13 H1.8 Z M8 6.5 V9.2 M8 11.2 V11.3" }
        },
        "question" => rsx! {
            circle { cx: "8", cy: "8", r: "6" }
            path { d: "M6.2 6.3 A1.8 1.8 0 1 1 8 8.4 V9.4 M8 11.4 V11.5" }
        },
        "lock" => rsx! {
            rect { x: "3", y: "7", width: "10", height: "7", rx: "1.5" }
            path { d: "M5.5 7 V5 A2.5 2.5 0 0 1 10.5 5 V7" }
        },
        "dashboard" => rsx! {
            rect { x: "2", y: "2", width: "5", height: "5", rx: "1" }
            rect { x: "9", y: "2", width: "5", height: "5", rx: "1" }
            rect { x: "2", y: "9", width: "5", height: "5", rx: "1" }
            rect { x: "9", y: "9", width: "5", height: "5", rx: "1" }
        },
        "time" => rsx! {
            circle { cx: "8", cy: "8", r: "6" }
            path { d: "M8 4.5 V8 L10.5 9.5" }
        },
        "nonbillable" => rsx! {
            circle { cx: "8", cy: "8", r: "6" }
            path { d: "M3.8 3.8 L12.2 12.2" }
        },
        "timesheet" => rsx! {
            rect { x: "2.5", y: "3", width: "11", height: "10.5", rx: "1.5" }
            line { x1: "2.5", y1: "6", x2: "13.5", y2: "6" }
            line { x1: "5.2", y1: "1.6", x2: "5.2", y2: "4" }
            line { x1: "10.8", y1: "1.6", x2: "10.8", y2: "4" }
        },
        "clients" | "briefcase" => rsx! {
            rect { x: "2", y: "5", width: "12", height: "8.5", rx: "1.5" }
            path { d: "M6 5 V3.6 A1 1 0 0 1 7 2.6 H9 A1 1 0 0 1 10 3.6 V5" }
        },
        "projects" => rsx! {
            path { d: "M2 4.6 A1 1 0 0 1 3 3.6 H6 L7.6 5.2 H13 A1 1 0 0 1 14 6.2 V12 A1 1 0 0 1 13 13 H3 A1 1 0 0 1 2 12 Z" }
        },
        "invoices" => rsx! {
            rect { x: "3.5", y: "2", width: "9", height: "12", rx: "1" }
            line { x1: "5.8", y1: "5.5", x2: "10.2", y2: "5.5" }
            line { x1: "5.8", y1: "8", x2: "10.2", y2: "8" }
            line { x1: "5.8", y1: "10.5", x2: "8.5", y2: "10.5" }
        },
        "tasks" => rsx! {
            path { d: "M2 4 L3 5 L5 3 M7 4 H14 M2 8 L3 9 L5 7 M7 8 H14 M2 12 L3 13 L5 11 M7 12 H14" }
        },
        "approvals" => rsx! {
            circle { cx: "8", cy: "8", r: "6" }
            path { d: "M5.4 8 L7 9.6 L10.6 6" }
        },
        "reports" => rsx! {
            line { x1: "4", y1: "13", x2: "4", y2: "9" }
            line { x1: "8", y1: "13", x2: "8", y2: "5" }
            line { x1: "12", y1: "13", x2: "12", y2: "7" }
        },
        "search" => rsx! {
            circle { cx: "7", cy: "7", r: "4.5" }
            path { d: "M10.4 10.4 L14 14" }
        },
        "users" => rsx! {
            circle { cx: "8", cy: "5.5", r: "2.5" }
            path { d: "M3.6 13 A4.4 4.4 0 0 1 12.4 13" }
        },
        "team" => rsx! {
            circle { cx: "6", cy: "5.5", r: "2.3" }
            path { d: "M1.8 13 A4.2 4.2 0 0 1 10.2 13" }
            path { d: "M10 3.3 A2.3 2.3 0 0 1 10 7.7 M11.6 9.2 A4.2 4.2 0 0 1 14.2 13" }
        },
        "settings" => rsx! {
            line { x1: "3", y1: "5", x2: "13", y2: "5" }
            circle { cx: "6", cy: "5", r: "1.6" }
            line { x1: "3", y1: "11", x2: "13", y2: "11" }
            circle { cx: "10", cy: "11", r: "1.6" }
        },
        "key" => rsx! {
            circle { cx: "5", cy: "11", r: "2.6" }
            path { d: "M6.9 9.1 L13 3 M10.5 5.5 L12 7 M12 4 L13.5 5.5" }
        },
        "plugin" => rsx! {
            path { d: "M3 6 H6 V4.8 A1.4 1.4 0 0 1 8.8 4.8 V6 H12 V9 H10.8 A1.4 1.4 0 0 0 10.8 11.8 H12 V14 H3 Z" }
        },
        "history" => rsx! {
            path { d: "M2 8 A6 6 0 1 0 4 3.5" }
            path { d: "M2 2.7 V6 H5.3" }
            path { d: "M8 4.7 V8 L10 9.3" }
        },
        "import" => rsx! {
            line { x1: "8", y1: "2", x2: "8", y2: "9" }
            line { x1: "5", y1: "6", x2: "8", y2: "9" }
            line { x1: "11", y1: "6", x2: "8", y2: "9" }
            line { x1: "3", y1: "11", x2: "3", y2: "14" }
            line { x1: "3", y1: "14", x2: "13", y2: "14" }
            line { x1: "13", y1: "11", x2: "13", y2: "14" }
        },
        _ => rsx! {},
    };
    rsx! {
        svg {
            class: if class.is_empty() { None } else { Some(class) },
            width: "15",
            height: "15",
            view_box: "0 0 16 16",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.4",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            {body}
        }
    }
}
