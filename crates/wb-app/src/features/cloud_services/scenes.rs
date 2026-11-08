//! Scenes over the `cloud-services-*` and `cloud-service-*` scenarios (project `/fixture/acme`,
//! signed in with an API key). The inventory lands at time 0 (`services::prime`); a Service
//! page's first `get` lands in the first frame's `poll`.

use std::sync::mpsc;

use wb_core::{RefreshKind, TargetId};

use crate::feature::Selection;
use crate::features::cloud_auth::status::Call;
use crate::state::AppState;

use super::{FEATURE_ID, page};

pub const PROJECT: &str = "/fixture/acme";
pub const ORG: &str = "00000000-0000-4000-8000-000000000001";
#[cfg_attr(not(test), allow(dead_code))]
pub const ORG_B: &str = "00000000-0000-4000-8000-00000000000c";
pub const PROD_EU: &str = "00000000-0000-4000-8000-000000000005";
#[cfg_attr(not(test), allow(dead_code))]
pub const READER: &str = "00000000-0000-4000-8000-000000000006";
pub const STAGING: &str = "00000000-0000-4000-8000-000000000007";

pub fn service(id: &str) -> TargetId {
    TargetId::CloudService {
        org: ORG.to_owned(),
        id: id.to_owned(),
    }
}

/// Primes `scenario` (a name under `fixtures/scenarios/`).
pub fn on(s: &mut AppState, scenario: &str) {
    if let Err(e) = crate::services::prime(s, &format!("{scenario}.toml"), PROJECT) {
        s.services.error = Some(e.to_string());
    }
}

fn select(s: &mut AppState, id: &str) {
    s.shell.selection = Selection::Item {
        feature: FEATURE_ID,
        id: service(id).key(),
    };
}

/// Rows of every kind, `prod-eu` selected (the inspector filled).
pub fn mixed(s: &mut AppState) {
    on(s, "cloud-services-mixed");
    select(s, PROD_EU);
}

pub fn two_orgs(s: &mut AppState) {
    on(s, "cloud-services-two-orgs");
}

pub fn empty(s: &mut AppState) {
    on(s, "cloud-services-empty");
}

/// The list answered once, then failed: rows dimmed, the footer selected.
pub fn stale(s: &mut AppState) {
    on(s, "cloud-services-stale");
    s.inventory
        .scheduler
        .refresh_now(&RefreshKind::CloudServices {
            org: ORG.to_owned(),
        });
    if let Some(f) = s.services.fake().cloned() {
        s.inventory.prime(&f, 0.0);
    }
    s.shell.selection = Selection::Item {
        feature: FEATURE_ID,
        id: super::sidebar::stale_id(ORG),
    };
}

/// `prod-eu`'s page: every Overview card, `0.0.0.0/0` open.
pub fn overview_running(s: &mut AppState) {
    on(s, "cloud-services-mixed");
    select(s, PROD_EU);
    page::open(s, &service(PROD_EU));
}

/// `staging`'s page while it is idle.
pub fn overview_idle(s: &mut AppState) {
    on(s, "cloud-services-mixed");
    select(s, STAGING);
    page::open(s, &service(STAGING));
}

/// `staging`'s page before its first `get` answers.
pub fn overview_loading(s: &mut AppState) {
    on(s, "cloud-services-mixed");
    let tab = page::open(s, &service(STAGING));
    let (tx, rx) = mpsc::channel();
    // The answer never comes: the scene stays loading.
    std::mem::forget(tx);
    if let Some(p) = s.cloud_services.pages.get_mut(&tab) {
        p.call = Some(Call::Waiting(rx));
        p.last_poll = Some(0.0);
    }
}

/// `staging`'s page, then `get` says `resource_not_found`.
pub fn gone(s: &mut AppState) {
    on(s, "cloud-service-deleted");
    page::open(s, &service(STAGING));
}

/// `staging`'s page on the waking scenario before its first `get` (the walkthrough's start).
pub fn awaking_start(s: &mut AppState) {
    on(s, "cloud-service-awaking");
    select(s, STAGING);
    page::open(s, &service(STAGING));
}

/// `staging`'s page on the waking scenario, driven to its second `get` (FU-18 6): `awaking` in
/// the header badge and the inspector, Wake gone while it runs.
pub fn awaking(s: &mut AppState) {
    awaking_start(s);
    let mut tx = rune::Tx::default();
    // The first `get` answers idle, the second awaking.
    page::poll(s, 0.0, &mut tx);
    page::poll(s, page::SLOW_POLL + 1.0, &mut tx);
}
