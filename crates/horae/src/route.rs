use dioxus::prelude::*;
use uuid::Uuid;

use crate::components::admin_shell::AdminShell;
use crate::components::layout::AppLayout;
use crate::models::permission_audit::AuditFilter;
use crate::pages::{
    admin::{AdminApiTokens, AdminApp, AdminApps, WorkspacePlugins, WorkspaceSettings},
    approvals::Approvals,
    clients::{ClientDetail, ClientList},
    gallery::Gallery,
    importers::{
        ConnectOutcome, HarvestCsv, HarvestMirrorPasses, HarvestOAuth, HarvestOverview,
        HarvestParity, HarvestRun, HarvestRuns, ImporterIndex, SecretFocus,
    },
    invoices::{
        DuplicateInvoice, EditInvoice, InvoiceDetail, InvoiceList, InvoiceSettings, NewInvoice,
        NewInvoiceForClient,
    },
    new_project::{EditProject, NewProject, NewProjectForClient},
    oauth_consent::OAuthConsent,
    people::People,
    permission_audit::PermissionAudit,
    projects::{ProjectDetail, ProjectList, ProjectsForClient},
    reports::Reports,
    settings::{
        SettingsAccess, SettingsApiTokens, SettingsPreferences, SettingsProfile, SettingsShell,
    },
    tasks::TaskCatalog,
    timesheet::{Anchor, CalSpan, Timesheet, ViewMode},
};
// Route constructors outside the editor name the typed query through this module.
pub use crate::pages::clients::ClientFilter;
pub use crate::pages::invoices::InvoiceFilter;
pub use crate::pages::new_project::EditReturn;
pub use crate::pages::projects::ProjectFilter;

#[component]
fn NotFound(route: Vec<String>) -> Element {
    rsx! {
        div { class: "auth-container",
            div { class: "auth-card text-center",
                h1 { class: "page-title mb-2", "404" }
                p { class: "text-secondary", "Page not found: /{route.join(\"/\")}" }
                div { class: "mt-4",
                    Link {
                        to: Route::Timesheet { view: ViewMode::Week, date: Anchor::default(), span: CalSpan::default(), user: String::new() },
                        class: "btn btn-primary",
                        "Go to Timesheet"
                    }
                }
            }
        }
    }
}

#[derive(Routable, Clone, PartialEq)]
pub enum Route {
    // /auth/* routes are handled by Axum directly (see src/auth/mod.rs).
    // The Dioxus router only manages the authenticated SPA.
    #[layout(AppLayout)]
    // Clean, shareable paths like Harvest (/timesheet/day/2026-08-06); bare "/"
    // lands on this week.
    #[redirect("/", || Route::Timesheet { view: ViewMode::Week, date: Anchor::default(), span: CalSpan::default(), user: String::new() })]
    #[route("/timesheet/:view/:date?:span&:user")]
    Timesheet {
        view: ViewMode,
        date: Anchor,
        span: CalSpan,
        user: String,
    },
    // The filters are the whole query, so a filtered view can be shared.
    #[route("/clients?:..filter")]
    ClientList { filter: ClientFilter },
    #[route("/clients/:id")]
    ClientDetail { id: Uuid },
    #[route("/projects?:..filter")]
    ProjectList { filter: ProjectFilter },
    #[route("/projects/client/:client")]
    ProjectsForClient { client: String },
    #[route("/projects/new")]
    NewProject {},
    #[route("/projects/new/client/:client")]
    NewProjectForClient { client: String },
    // The whole query is the typed `EditReturn`, so only its canonical form survives
    // a reparse; only the project detail sets it.
    #[route("/projects/:id/edit?:..return_to")]
    EditProject { id: Uuid, return_to: EditReturn },
    #[route("/projects/:id")]
    ProjectDetail { id: Uuid },
    #[route("/tasks")]
    TaskCatalog {},
    // People was an admin section; keep its old links working.
    #[redirect("/admin/users", || Route::People {})]
    #[route("/people")]
    People {},
    #[route("/approvals?:week")]
    Approvals { week: String },
    #[route("/reports")]
    Reports {},
    // The tab and the filters are the whole query, so a view can be shared.
    #[route("/invoices?:..filter")]
    InvoiceList { filter: InvoiceFilter },
    #[route("/invoices/new")]
    NewInvoice {},
    // `duplicate` names an invoice whose values and projects step 2 starts from.
    #[route("/invoices/new/client/:client")]
    NewInvoiceForClient { client: String },
    // A new invoice that starts from invoice `source`'s values and projects.
    #[route("/invoices/new/client/:client/from/:source")]
    DuplicateInvoice { client: String, source: Uuid },
    #[route("/invoices/settings")]
    InvoiceSettings {},
    #[route("/invoices/:id/edit")]
    EditInvoice { id: Uuid },
    #[route("/invoices/:id")]
    InvoiceDetail { id: Uuid },
    #[layout(AdminShell)]
    #[route("/admin/workspace")]
    WorkspaceSettings {},
    #[route("/admin/plugins")]
    WorkspacePlugins {},
    #[route("/admin/importers")]
    ImporterIndex {},
    // The OAuth callback reports a failed connection in the query.
    #[route("/admin/importers/harvest?:..outcome")]
    HarvestOverview { outcome: ConnectOutcome },
    #[route("/admin/importers/harvest/oauth?:..focus")]
    HarvestOAuth { focus: SecretFocus },
    #[route("/admin/importers/harvest/csv")]
    HarvestCsv {},
    #[route("/admin/importers/harvest/runs")]
    HarvestRuns {},
    #[route("/admin/importers/harvest/runs/:id")]
    HarvestRun { id: Uuid },
    #[route("/admin/importers/harvest/parity")]
    HarvestParity {},
    #[route("/admin/importers/harvest/mirror/passes")]
    HarvestMirrorPasses {},
    // The filters are the whole query, so a filtered view can be shared.
    #[route("/admin/audit?:..filter")]
    PermissionAudit { filter: AuditFilter },
    #[route("/admin/api-tokens")]
    AdminApiTokens {},
    #[route("/admin/apps")]
    AdminApps {},
    #[route("/admin/apps/:id")]
    AdminApp { id: Uuid },
    #[end_layout]
    // My settings opens on its first subpage, which old links also reach.
    #[redirect("/settings", || Route::SettingsProfile {})]
    #[layout(SettingsShell)]
    #[route("/settings/profile")]
    SettingsProfile {},
    #[route("/settings/preferences")]
    SettingsPreferences {},
    #[route("/settings/api-tokens")]
    SettingsApiTokens {},
    #[route("/settings/access")]
    SettingsAccess {},
    #[end_layout]
    #[route("/components")]
    Gallery {},
    #[end_layout]
    // Outside the app shell, like sign-in: an app asks for access (spec 024).
    #[route("/oauth/consent?:request")]
    OAuthConsent { request: String },
    #[route("/:..route")]
    NotFound { route: Vec<String> },
}

/// Whether `to` names the route the user is currently on, compared by variant
/// only so a parameterized route (e.g. the dated timesheet) stays active across
/// all its parameter values. Call from a component to highlight the current nav
/// link. Runs on both the server and web targets.
pub fn route_is_active(to: &Route) -> bool {
    matches_navigation(to, &use_route::<Route>())
}

fn matches_navigation(to: &Route, current: &Route) -> bool {
    matches!(
        (to, current),
        (
            Route::ProjectList { .. },
            Route::NewProject {}
                | Route::NewProjectForClient { .. }
                | Route::ProjectsForClient { .. }
                | Route::EditProject { .. }
        ) | (Route::ClientList { .. }, Route::ClientDetail { .. })
            | (
                Route::InvoiceList { .. },
                Route::NewInvoice {}
                    | Route::NewInvoiceForClient { .. }
                    | Route::DuplicateInvoice { .. }
                    | Route::InvoiceSettings {}
                    | Route::EditInvoice { .. }
            )
            | (
                Route::ImporterIndex {},
                Route::HarvestOverview { .. }
                    | Route::HarvestOAuth { .. }
                    | Route::HarvestCsv {}
                    | Route::HarvestRuns {}
                    | Route::HarvestRun { .. }
                    | Route::HarvestParity {}
                    | Route::HarvestMirrorPasses {}
            )
            | (Route::AdminApps {}, Route::AdminApp { .. })
    ) || std::mem::discriminant(current) == std::mem::discriminant(to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::new_project::edit_return_route;
    use horae_core::importers::harvest::client::ConnectFailure;

    #[test]
    fn parity_links_lead_to_the_records_they_name() {
        use crate::models::harvest_parity::ParityLink;
        use crate::pages::importers::parity_link_path;
        let id = Uuid::now_v7();
        let date = chrono::NaiveDate::from_ymd_opt(2026, 11, 18).unwrap();
        for (link, route) in [
            (
                ParityLink::TimeEntry { user_id: id, date },
                Route::Timesheet {
                    view: ViewMode::Day,
                    date: Anchor(date),
                    span: CalSpan::Week,
                    user: id.to_string(),
                },
            ),
            (ParityLink::Client(id), Route::ClientDetail { id }),
            (ParityLink::Project(id), Route::ProjectDetail { id }),
            (ParityLink::Task(id), Route::TaskCatalog {}),
            (ParityLink::Person(id), Route::People {}),
            (ParityLink::Invoice(id), Route::InvoiceDetail { id }),
        ] {
            let path = parity_link_path(link);
            assert!(path.parse::<Route>().unwrap() == route, "{path}");
        }
    }

    #[test]
    fn timesheet_routes_preserve_selected_person_in_every_view() {
        let user = Uuid::now_v7();
        for view in ["day", "week", "calendar"] {
            for span in ["day", "5day", "week"] {
                let url = format!("/timesheet/{view}/2026-09-07?span={span}&user={user}");
                let route: Route = url.parse().unwrap();
                assert_eq!(route.to_string(), url);
            }
        }
    }

    #[test]
    fn the_old_admin_people_address_leads_to_people() {
        let route: Route = "/admin/users".parse().unwrap();
        assert!(matches!(route, Route::People {}));
        assert_eq!(route.to_string(), "/people");
    }

    #[test]
    fn invalid_timesheet_person_is_not_silently_removed_from_the_route() {
        let url = "/timesheet/week/2026-09-07?span=week&user=invalid-person";
        assert_eq!(url.parse::<Route>().unwrap().to_string(), url);
    }

    #[test]
    fn existing_timesheet_links_without_a_person_still_select_own_time() {
        for url in [
            "/timesheet/week/2026-09-07",
            "/timesheet/calendar/2026-09-07?span=5day",
        ] {
            assert!(
                matches!(url.parse::<Route>().unwrap(), Route::Timesheet { user, .. } if user.is_empty())
            );
        }
    }

    #[test]
    fn client_workflow_paths_preserve_context_and_navigation_section() {
        let id = Uuid::now_v7();
        for (path, section) in [
            (
                format!("/projects/new/client/{id}"),
                Route::ProjectList {
                    filter: ProjectFilter::default(),
                },
            ),
            (
                format!("/projects/client/{id}"),
                Route::ProjectList {
                    filter: ProjectFilter::default(),
                },
            ),
            (
                format!("/invoices/new/client/{id}"),
                Route::InvoiceList {
                    filter: InvoiceFilter::default(),
                },
            ),
            (
                "/invoices/new".to_owned(),
                Route::InvoiceList {
                    filter: InvoiceFilter::default(),
                },
            ),
        ] {
            let route: Route = path.parse().unwrap();
            assert!(!matches!(route, Route::NotFound { .. }), "{path}");
            assert_eq!(route.to_string(), path);
            assert!(matches_navigation(&section, &route));
            assert!(!matches_navigation(
                &Route::ClientList {
                    filter: ClientFilter::default()
                },
                &route
            ));
        }
    }

    #[test]
    fn invoice_settings_live_under_invoices_and_keep_it_highlighted() {
        let route: Route = "/invoices/settings".parse().unwrap();
        assert!(route == Route::InvoiceSettings {});
        assert_eq!(route.to_string(), "/invoices/settings");
        assert!(matches_navigation(
            &Route::InvoiceList {
                filter: InvoiceFilter::default()
            },
            &route
        ));
    }

    #[test]
    fn my_settings_subpages_round_trip_and_highlight_only_themselves() {
        let subpages = [
            ("/settings/profile", Route::SettingsProfile {}),
            ("/settings/preferences", Route::SettingsPreferences {}),
            ("/settings/api-tokens", Route::SettingsApiTokens {}),
            ("/settings/access", Route::SettingsAccess {}),
        ];
        for (path, route) in &subpages {
            assert!(path.parse::<Route>().unwrap() == *route, "{path}");
            assert_eq!(route.to_string(), *path);
            for (other, other_route) in &subpages {
                assert_eq!(matches_navigation(other_route, route), path == other);
            }
        }
    }

    #[test]
    fn bare_settings_opens_the_profile() {
        assert!("/settings".parse::<Route>().unwrap() == Route::SettingsProfile {});
    }

    #[test]
    fn task_catalog_lives_at_tasks() {
        assert_eq!(Route::TaskCatalog {}.to_string(), "/tasks");
        assert!("/tasks".parse::<Route>().unwrap() == Route::TaskCatalog {});
    }

    #[test]
    fn harvest_section_urls_round_trip_and_keep_importers_highlighted() {
        let id = Uuid::now_v7();
        let routes = [
            ("/admin/importers".to_owned(), Route::ImporterIndex {}),
            (
                "/admin/importers/harvest".to_owned(),
                Route::HarvestOverview {
                    outcome: ConnectOutcome::default(),
                },
            ),
            (
                "/admin/importers/harvest?connect_error=other&status=400".to_owned(),
                Route::HarvestOverview {
                    outcome: ConnectOutcome(Some(ConnectFailure::Other { status: Some(400) })),
                },
            ),
            (
                "/admin/importers/harvest?connect_error=invalid_client".to_owned(),
                Route::HarvestOverview {
                    outcome: ConnectOutcome(Some(ConnectFailure::InvalidClient)),
                },
            ),
            (
                "/admin/importers/harvest/oauth".to_owned(),
                Route::HarvestOAuth {
                    focus: SecretFocus::default(),
                },
            ),
            (
                "/admin/importers/harvest/oauth?focus=secret".to_owned(),
                Route::HarvestOAuth {
                    focus: SecretFocus(true),
                },
            ),
            (
                "/admin/importers/harvest/csv".to_owned(),
                Route::HarvestCsv {},
            ),
            (
                "/admin/importers/harvest/runs".to_owned(),
                Route::HarvestRuns {},
            ),
            (
                format!("/admin/importers/harvest/runs/{id}"),
                Route::HarvestRun { id },
            ),
            (
                "/admin/importers/harvest/parity".to_owned(),
                Route::HarvestParity {},
            ),
            (
                "/admin/importers/harvest/mirror/passes".to_owned(),
                Route::HarvestMirrorPasses {},
            ),
        ];
        for (path, route) in routes {
            assert!(path.parse::<Route>().unwrap() == route, "{path}");
            // An empty whole-query argument still renders its `?`.
            assert_eq!(route.to_string().trim_end_matches('?'), path);
            assert!(
                matches_navigation(&Route::ImporterIndex {}, &route),
                "{path}"
            );
            assert!(
                !matches_navigation(
                    &Route::ClientList {
                        filter: ClientFilter::default()
                    },
                    &route
                ),
                "{path}"
            );
        }
        // A success, and the callback's old failure link, carry no outcome.
        for path in [
            "/admin/importers/harvest?connected=1",
            "/admin/importers/harvest?error=1",
        ] {
            assert!(
                path.parse::<Route>().unwrap()
                    == Route::HarvestOverview {
                        outcome: ConnectOutcome::default()
                    },
                "{path}"
            );
        }
    }

    #[test]
    fn malformed_context_reaches_the_workflow_for_validation_after_recovery() {
        for path in [
            "/projects/new/client/not-a-client",
            "/projects/client/not-a-client",
            "/invoices/new/client/not-a-client",
        ] {
            let route: Route = path.parse().unwrap();
            assert!(!matches!(route, Route::NotFound { .. }), "{path}");
            assert_eq!(route.to_string(), path);
        }
    }

    #[test]
    fn client_detail_preserves_identity_and_highlights_only_clients() {
        let id = Uuid::now_v7();
        let path = format!("/clients/{id}");
        let route: Route = path.parse().unwrap();
        assert!(matches!(route, Route::ClientDetail { id: parsed } if parsed == id));
        assert_eq!(route.to_string(), path);
        assert!(matches_navigation(
            &Route::ClientList {
                filter: ClientFilter::default()
            },
            &route
        ));
        assert!(!matches_navigation(
            &Route::ProjectList {
                filter: ProjectFilter::default()
            },
            &route
        ));
        assert!(!matches_navigation(
            &Route::InvoiceList {
                filter: InvoiceFilter::default()
            },
            &route
        ));
    }

    #[test]
    fn new_project_is_static_and_highlights_only_projects() {
        let route: Route = "/projects/new".parse().unwrap();
        assert!(matches!(route, Route::NewProject {}));
        assert!(matches_navigation(
            &Route::ProjectList {
                filter: ProjectFilter::default()
            },
            &route
        ));
        assert!(!matches_navigation(
            &Route::ClientList {
                filter: ClientFilter::default()
            },
            &route
        ));
        assert!(!matches_navigation(
            &Route::InvoiceList {
                filter: InvoiceFilter::default()
            },
            &route
        ));
    }

    #[test]
    fn edit_project_preserves_identity_and_highlights_only_projects() {
        let id = Uuid::now_v7();
        let path = format!("/projects/{id}/edit");
        let route: Route = path.parse().unwrap();
        assert!(
            matches!(&route, Route::EditProject { id: parsed, return_to } if *parsed == id && *return_to == EditReturn::default())
        );
        // Serializing the route does append an empty query delimiter.
        assert_eq!(route.to_string(), format!("{path}?"));
        assert!(route.to_string().parse::<Route>().unwrap() == route);
        assert!(matches_navigation(
            &Route::ProjectList {
                filter: ProjectFilter::default()
            },
            &route
        ));
        assert!(!matches_navigation(
            &Route::ClientList {
                filter: ClientFilter::default()
            },
            &route
        ));
        assert!(
            matches!(format!("/projects/{id}").parse::<Route>().unwrap(), Route::ProjectDetail { id: parsed } if parsed == id)
        );
    }

    /// The editor's exit for a parsed edit URL and the route's serialized URL,
    /// asserting the URL kept its project and that repeated serialize/parse round
    /// trips change neither the route, its exit nor the serialized URL.
    fn edit_exit(url: &str, id: Uuid) -> (Route, String) {
        let exit_of = |route: &Route| match route {
            Route::EditProject {
                id: parsed,
                return_to,
            } => {
                assert_eq!(*parsed, id, "{url}");
                edit_return_route(id, *return_to)
            }
            _ => panic!("{url} is not the project editor"),
        };
        let mut route = url.parse::<Route>().unwrap();
        let exit = exit_of(&route);
        let canonical = route.to_string();
        for round in 1..=3 {
            let reparsed: Route = route.to_string().parse().unwrap();
            assert!(
                reparsed == route,
                "{url}: route changed after round trip {round}"
            );
            assert!(
                exit_of(&reparsed) == exit,
                "{url}: exit changed after round trip {round}"
            );
            assert_eq!(reparsed.to_string(), canonical, "{url}: round trip {round}");
            route = reparsed;
        }
        (exit, canonical)
    }

    /// No target, or one that is not lexically the canonical query: the route
    /// serializes to the bare editor URL, and the editor exits to Projects.
    fn assert_bare_list_exit(url: &str, id: Uuid) {
        let written = format!("/projects/{id}/edit?");
        assert!(
            edit_exit(url, id)
                == (
                    Route::ProjectList {
                        filter: ProjectFilter::default()
                    },
                    written
                ),
            "{url}"
        );
    }

    #[test]
    fn detail_origin_edit_round_trips_and_returns_to_the_same_project() {
        let id = Uuid::now_v7();
        let route = Route::EditProject {
            id,
            return_to: EditReturn::detail(id),
        };
        let url = route.to_string();
        assert_eq!(url, format!("/projects/{id}/edit?return_to=/projects/{id}"));
        assert_eq!(
            url,
            format!(
                "/projects/{id}/edit?return_to={}",
                Route::ProjectDetail { id }
            )
        );
        assert!(url.parse::<Route>().unwrap() == route);
        assert!(edit_exit(&url, id) == (Route::ProjectDetail { id }, url.clone()));
        assert!(matches_navigation(
            &Route::ProjectList {
                filter: ProjectFilter::default()
            },
            &route
        ));
        // The router decodes the query once, so a standard encoding is the same path.
        let encoded = format!("/projects/{id}/edit?return_to=%2Fprojects%2F{id}");
        assert!(edit_exit(&encoded, id) == (Route::ProjectDetail { id }, url));
    }

    #[test]
    fn list_origin_and_plain_edit_urls_keep_returning_to_projects() {
        let id = Uuid::now_v7();
        let list_origin = Route::EditProject {
            id,
            return_to: EditReturn::default(),
        }
        .to_string();
        for url in [format!("/projects/{id}/edit"), list_origin] {
            assert_bare_list_exit(&url, id);
        }
    }

    #[test]
    fn foreign_unsafe_or_extended_return_targets_fall_back_to_projects() {
        let id = Uuid::now_v7();
        let other = Uuid::now_v7();
        // Another project's canonical target is a valid query, so it is kept as
        // typed and serialized unchanged, but it never leaves this editor for
        // that project.
        let foreign = format!("/projects/{id}/edit?return_to=/projects/{other}");
        assert!(
            matches!(foreign.parse::<Route>().unwrap(), Route::EditProject { return_to, .. }
                if return_to == EditReturn::detail(other))
        );
        assert!(
            edit_exit(&foreign, id)
                == (
                    Route::ProjectList {
                        filter: ProjectFilter::default()
                    },
                    foreign.clone()
                )
        );
        // Everything else is not lexically the canonical query and is dropped.
        let upper = id.to_string().to_uppercase();
        let simple = id.simple().to_string();
        let braced = id.braced().to_string();
        let urn = id.urn().to_string();
        for target in [
            String::new(),
            format!("/projects/{upper}"),
            format!("/projects/{simple}"),
            format!("/projects/{braced}"),
            format!("/projects/{urn}"),
            format!("projects/{id}"),
            format!("/projects/{id}/"),
            format!("/projects/{id}/edit"),
            format!("/projects/{id}%3Ftab=team"),
            format!("/projects/{id}%23team"),
            format!("/projects/{id}%20"),
            format!("%20/projects/{id}"),
            format!("/projects/{id}=x"),
            format!("/projects//{id}"),
            format!("//evil.example/projects/{id}"),
            format!("https://evil.example/projects/{id}"),
            format!("%2F%2Fevil.example%2Fprojects%2F{id}"),
            // Decoded once only: a double encoding is not this project's path.
            format!("%252Fprojects%252F{id}"),
            "javascript:alert(1)".into(),
            "/projects/not-a-project".into(),
            format!("/clients/{id}"),
            "/projects".into(),
        ] {
            let url = format!("/projects/{id}/edit?return_to={target}");
            assert_bare_list_exit(&url, id);
        }
    }

    #[test]
    fn extra_encoded_targets_stay_invalid_after_the_router_rewrites_the_url() {
        let id = Uuid::now_v7();
        // After one decode these are not the exact path, so they must never
        // become it, however often the route is serialized and reparsed.
        for target in [
            format!("%252Fprojects%252F{id}"),
            format!("%25252Fprojects%25252F{id}"),
            format!("%2Fprojects%252F{id}"),
            format!("/projects%252F{id}"),
            format!("%252Fprojects/{id}"),
            format!("/projects/{id}%2520"),
            format!("/projects/{id}%26x=1"),
            format!("/projects/{id}%26return_to=/projects/{id}"),
            format!("/projects/{id}%2526x=1"),
        ] {
            let url = format!("/projects/{id}/edit?return_to={target}");
            assert_bare_list_exit(&url, id);
        }
    }

    #[test]
    fn extra_or_repeated_query_parameters_fail_closed() {
        let id = Uuid::now_v7();
        let other = Uuid::now_v7();
        for query in [
            format!("return_to=/projects/{id}&x=1"),
            format!("x=1&return_to=/projects/{id}"),
            format!("return_to=/projects/{id}&return_to=/projects/{id}"),
            format!("return_to=/projects/{other}&return_to=/projects/{id}"),
            format!("return_to=/projects/{id}&"),
            format!("&return_to=/projects/{id}"),
            format!("Return_to=/projects/{id}"),
        ] {
            let url = format!("/projects/{id}/edit?{query}");
            assert_bare_list_exit(&url, id);
        }
    }

    #[test]
    fn return_target_never_selects_a_different_project() {
        let id = Uuid::now_v7();
        let other = Uuid::now_v7();
        let target =
            EditReturn::from(format!("return_to={}", Route::ProjectDetail { id: other }).as_str());
        assert!(target == EditReturn::detail(other));
        assert!(
            edit_return_route(id, target)
                == Route::ProjectList {
                    filter: ProjectFilter::default()
                }
        );
        assert!(edit_return_route(other, target) == Route::ProjectDetail { id: other });
        assert!(
            edit_return_route(id, EditReturn::default())
                == Route::ProjectList {
                    filter: ProjectFilter::default()
                }
        );
    }
}
