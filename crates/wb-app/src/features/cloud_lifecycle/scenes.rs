//! Scenes over the `cloud-*` lifecycle scenarios (project `/fixture/acme`, org "Acme Example",
//! signed in with an API key unless named otherwise). Jobs a scene starts are stepped at time 0
//! on the inline fake, so the snapshot shows them mid-flight.

use std::sync::Arc;

use rune::TextEdit;
use wb_core::TargetId;
use wb_core::secrets::{MemoryStore, Secret};

use super::jobs::Lifecycle;
use super::{actions, delete, step};
use crate::feature::Selection;
use crate::features::cloud_services;
use crate::features::local_servers::MenuOpen;
use crate::state::AppState;
use crate::widgets::secret_reveal::SecretReveal;

pub const PROJECT: &str = "/fixture/acme";
pub const ORG: &str = "00000000-0000-4000-8000-000000000001";
/// `cloud-service-list.json`'s services.
pub const ANALYTICS: &str = "00000000-0000-4000-8000-000000000002";
pub const EVENTS: &str = "00000000-0000-4000-8000-000000000004";
/// `cloud-service-list.mixed.json`'s services.
pub const PROD_EU: &str = "00000000-0000-4000-8000-000000000005";
pub const STAGING: &str = "00000000-0000-4000-8000-000000000007";
pub const ARCHIVE: &str = "00000000-0000-4000-8000-000000000008";
/// WB-048's sentinel: the reset scene's password, so the tree guard proves the masking.
pub const SENTINEL: &str = "wb-sentinel-secret";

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

pub fn select(s: &mut AppState, id: &str) {
    s.shell.selection = Selection::Item {
        feature: cloud_services::FEATURE_ID,
        id: service(id).key(),
    };
}

/// Steps the job runner and this feature once at `now`.
pub fn tick(s: &mut AppState, now: f64) {
    if let Some(mut d) = s.services.jobs_driver.take() {
        crate::features::jobs::step(s, now, d.as_mut());
        s.services.jobs_driver = Some(d);
    }
    step(s, now);
}

fn menu_on(s: &mut AppState, scenario: &str, id: &str) {
    on(s, scenario);
    select(s, id);
    s.cloud_lifecycle.menu = Some(MenuOpen {
        target: service(id),
        at: None,
    });
}

/// `prod-eu` running: its menu (Stop, Scale…, Update…, Reset password…, Delete… enabled).
pub fn actions_running(s: &mut AppState) {
    menu_on(s, "cloud-stop-prod", PROD_EU);
}

/// `staging` idle, selected: the inspector offers Wake and Stop (the `cloud-wake-ok`
/// walkthrough starts here).
pub fn actions_idle(s: &mut AppState) {
    on(s, "cloud-wake-ok");
    select(s, STAGING);
}

/// `archive` stopped, selected: the inspector offers Start and Scale.
pub fn actions_stopped(s: &mut AppState) {
    on(s, "cloud-wake-ok");
    select(s, ARCHIVE);
}

/// Signed in with OAuth: every action disabled, "Needs an API key".
pub fn readonly(s: &mut AppState) {
    menu_on(s, "cloud-lifecycle-readonly", PROD_EU);
}

/// Scale… on `prod-eu`: primed from its `get` (3 × 8–16 GiB), the max raised to 32 GiB (before →
/// after shown on Apply).
pub fn scale_dialog(s: &mut AppState) {
    on(s, "cloud-scale-ok");
    select(s, PROD_EU);
    actions::run(s, Lifecycle::Scale);
    step(s, 0.0);
    if let Some(f) = s
        .cloud_lifecycle
        .scale
        .as_mut()
        .and_then(|d| d.form.as_mut())
    {
        f.max_mem = TextEdit::new("32");
    }
}

/// Update… on `staging`: a VPN range added, a tag to add, the command shown.
pub fn update_dialog(s: &mut AppState) {
    on(s, "cloud-scale-ok");
    select(s, STAGING);
    actions::run(s, Lifecycle::Update);
    step(s, 0.0);
    if let Some(f) = s
        .cloud_lifecycle
        .update
        .as_mut()
        .and_then(|d| d.form.as_mut())
    {
        f.ip_add = TextEdit::new("198.51.100.0/24");
        f.ip_add_description = TextEdit::new("VPN");
        f.tag_add = TextEdit::new("team=data");
    }
}

/// Delete… on the running `analytics`: what is lost, the stop and the delete, the typed name
/// (partly typed).
pub fn delete_confirm(s: &mut AppState) {
    on(s, "cloud-delete-running");
    select(s, ANALYTICS);
    if let Some(t) = s.inventory.store.get(&service(ANALYTICS)).cloned() {
        delete::request(s, &t);
    }
    s.env_tags.confirm.typed = TextEdit::new("analy");
}

/// `staging` waking: the row amber, the job in progress in the inspector and the Jobs tab.
pub fn job_waking(s: &mut AppState) {
    on(s, "cloud-wake-ok");
    select(s, STAGING);
    actions::run(s, Lifecycle::Wake);
    tick(s, 0.0);
    crate::features::jobs::open_dock(s);
}

/// `events`' start timed out: "Unknown — re-check" with Re-check.
pub fn job_unknown(s: &mut AppState) {
    on(s, "cloud-start-timeout");
    select(s, EVENTS);
    actions::run(s, Lifecycle::Start);
    tick(s, 0.0);
    tick(s, 0.0);
    crate::features::jobs::open_dock(s);
}

/// The reset's password dialog for `staging` (the sentinel stands in for the password).
pub fn reset_password(s: &mut AppState) {
    on(s, "cloud-reset-password");
    select(s, STAGING);
    s.cloud_lifecycle.reveal = Some(SecretReveal::new(
        service(STAGING),
        "staging",
        "default",
        Secret::from(SENTINEL),
        Arc::new(MemoryStore::new()),
    ));
}
