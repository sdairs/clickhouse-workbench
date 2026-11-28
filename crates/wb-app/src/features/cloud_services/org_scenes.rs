//! FU-21's scenes on `cloud-nine-orgs` (9 organizations, 124 services), the active organization
//! Beta Labs (one running, one idle, one stopped service) so the sidebar stays short:
//!
//! - `sidebar-cloud-orgs-collapsed`: the one ClickHouse Cloud section, Beta active and expanded,
//!   the other eight collapsed and not yet fetched.
//! - `sidebar-cloud-org-expanded`: Beta (active) and Delta Data expanded, `beta-prod` selected.
//! - `sidebar-cloud-org-loading`: Delta Data just expanded, its list not landed yet.
//! - `query-picker-active-org`: a query tab on `beta-prod` with its target picker open: Beta's
//!   services and the local servers only, then "Org: Beta Labs · change in the sidebar".

use wb_core::TargetId;

use crate::feature::Selection;
use crate::state::AppState;

use super::FEATURE_ID;

pub const ALPHA: &str = "00000000-0000-4000-8000-000000000901";
pub const BETA: &str = "00000000-0000-4000-8000-000000000902";
pub const DELTA: &str = "00000000-0000-4000-8000-000000000904";
pub const PROJECT: &str = "/fixture/acme";

/// `cloud-nine-orgs` with `active` the organization first run picks.
pub fn nine(s: &mut AppState, active: &str) {
    s.inventory.preferred_org = Some(active.to_owned());
    if let Err(e) = crate::services::prime(s, "cloud-nine-orgs.toml", PROJECT) {
        s.services.error = Some(e.to_string());
    }
}

/// The target named `name`.
pub fn named(s: &AppState, name: &str) -> Option<TargetId> {
    s.inventory
        .store
        .iter()
        .find(|t| t.display_name == name)
        .map(|t| t.id.clone())
}

pub fn orgs_collapsed(s: &mut AppState) {
    nine(s, BETA);
}

pub fn org_expanded(s: &mut AppState) {
    nine(s, BETA);
    s.inventory.set_expanded(DELTA, true);
    crate::services::tick_now(s, 0.0);
    if let Some(id) = named(s, "beta-prod") {
        s.shell.selection = Selection::Item {
            feature: FEATURE_ID,
            id: id.key(),
        };
    }
}

pub fn org_loading(s: &mut AppState) {
    nine(s, BETA);
    // Expanded, but its list never runs: the row stays "Loading…".
    s.inventory.follow_orgs = false;
    s.inventory.set_expanded(DELTA, true);
}

pub fn query_picker(s: &mut AppState) {
    nine(s, BETA);
    let target = named(s, "beta-prod");
    s.query.active_target = target.clone();
    let id = crate::features::query::new_tab(s);
    let t = s.query.tab_mut(id);
    t.set_text("SELECT count() FROM system.tables");
    if let Some(target) = target {
        crate::features::query::target_chip::set_target(s, id, target);
    }
    crate::features::schema::scenes::prime_catalog(s);
    s.query
        .target_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
}
