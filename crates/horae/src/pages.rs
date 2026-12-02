use dioxus::prelude::*;
use horae_core::permissions::catalog::PERMISSION_CATALOG_VERSION;

use crate::models::own_permissions::OwnPermissions;

pub mod admin;
pub mod approvals;
pub mod clients;
pub mod gallery;
pub mod importers;
pub mod invoices;
pub mod new_project;
pub mod oauth_consent;
pub mod people;
pub mod permission_audit;
pub mod projects;
pub mod reports;
pub mod settings;
pub mod tasks;
pub mod timesheet;

/// Whether the session's stored permissions carry the Administrator identity.
/// `false` when they failed, or on a catalog this bundle does not know.
pub(crate) fn is_administrator(own: &Result<OwnPermissions, ServerFnError>) -> bool {
    matches!(
        own,
        Ok(own) if own.catalog_version == PERMISSION_CATALOG_VERSION && own.is_administrator
    )
}

pub(crate) use crate::components::screen_state::{Failure, loaded};
