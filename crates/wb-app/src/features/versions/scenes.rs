//! The Versions scenes, over the `versions-*` scenarios (`/fixture/acme` runs `default` on the
//! default 26.9.1.1312; `/fixture/shop` runs `dev` on 26.8.1.1760):
//!
//! `versions-populated`, `versions-none-installed`, `versions-installing` (26.10 mid-install),
//! `versions-remote-offline`, `versions-remove-default`, `versions-remove-in-use`, and
//! `versions-install-ok` (the install finished: 26.10 installed, its toast) and
//! `versions-install-start` (the start of the scripted install walkthrough, with mutating
//! answers paced by 2 s so the running row shows).
//!
//! Everything is read and landed before the first frame, so `--tree` is the same on every run.

use std::sync::Arc;

use wb_chctl::fake::{Scenario, ScenarioError, scenarios_dir};
use wb_chctl::{FakeChctl, VecSink};

use super::{jobs, open_page, remove, settle, step};
use crate::services;
use crate::state::AppState;

pub const PROJECT: &str = "/fixture/acme";

/// Starts `scenario` (a `versions-*` file) with `flags` set, the inventory primed and the
/// Versions tab open and read. Returns the fake, for tests.
pub fn start(
    s: &mut AppState,
    scenario: &str,
    flags: &[&str],
) -> Result<Arc<FakeChctl>, ScenarioError> {
    let mut sc = Scenario::load(&scenarios_dir().join(format!("{scenario}.toml")))?;
    sc.initial_flags
        .extend(flags.iter().map(|f| (*f).to_owned()));
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
    services::start_inline(s, fake.clone());
    crate::features::projects::fixture(s, PROJECT);
    s.inventory.prime(&fake, 0.0);
    open_page(s);
    settle(s);
    Ok(fake)
}

fn scene(s: &mut AppState, scenario: &str, flags: &[&str]) {
    if let Err(e) = start(s, scenario, flags) {
        s.services.error = Some(e.to_string());
    }
}

/// Steps the job runner (on the page's wrapped driver) and the page at `now`.
pub fn run_jobs(s: &mut AppState, now: f64) {
    if let Some(mut d) = s.services.jobs_driver.take() {
        crate::features::jobs::step(s, now, d.as_mut());
        s.services.jobs_driver = Some(d);
    }
    step(s, now);
    settle(s);
}

/// 25 builds, the default badged, `default · /fixture/acme` on 26.9.1.1312 and
/// `dev · /fixture/shop` on 26.8.1.1760; 15 minors to download.
pub fn populated(s: &mut AppState) {
    scene(s, "versions-basic", &[]);
}

/// Nothing installed, no default: the empty state and "Use latest".
pub fn none_installed(s: &mut AppState) {
    scene(s, "versions-basic", &["none-installed"]);
}

/// 26.10 installing: the install never answers here, so the row keeps its spinner.
pub fn installing(s: &mut AppState) {
    s.versions.reads.pace = Some(f64::INFINITY);
    scene(s, "versions-install-ok", &[]);
    jobs::install(s, "26.10", false, false);
    run_jobs(s, 0.0);
}

/// The scripted walkthrough's start (`versions-install-start`): 26.10's install answers 2 s
/// after it is issued.
pub fn install_start(s: &mut AppState) {
    s.versions.reads.pace = Some(2.0);
    scene(s, "versions-install-ok", &[]);
}

/// The install driven to its end (FU-18 19): 26.10 shows installed, the toast says so, and the
/// build count includes it.
pub fn install_ok(s: &mut AppState) {
    install_start(s);
    jobs::install(s, "26.10", false, false);
    for now in [0.0, 2.5, 2.6, 2.7] {
        run_jobs(s, now);
    }
}

/// `local list --remote` fails with `network_error`; Installed still renders.
pub fn remote_offline(s: &mut AppState) {
    scene(s, "versions-remote-error", &[]);
}

fn remove_attempt(s: &mut AppState, scenario: &str, version: &str) {
    scene(s, scenario, &[]);
    remove::open(s, version);
    remove::confirm(s);
    run_jobs(s, 0.0);
}

/// Removing the default: chctl answered `version_is_default`, the dialog offers "Remove anyway".
pub fn remove_default(s: &mut AppState) {
    remove_attempt(s, "versions-remove-default", "26.9.1.1312");
}

/// Removing 26.8.1.1760: chctl answered `server_running`; the dialog lists `dev · /fixture/shop`
/// and offers "Stop them and remove".
pub fn remove_in_use(s: &mut AppState) {
    remove_attempt(s, "versions-remove-in-use", "26.8.1.1760");
}
