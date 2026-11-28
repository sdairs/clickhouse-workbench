//! Scenes over `projects-two` (`/fixture/acme`, `/fixture/billing`) and `projects-init`, on fake
//! folders (`wb_core::projects::FakeFs`).
//!
//! `projects-none` (nothing open), `projects-one-active`, `projects-three-open-with-recents` (the
//! picker open, one missing recent), `projects-picker-error` (a file chosen as a folder),
//! `projects-init-running` (the init job queued) and `projects-init-done` (its toast).

use std::path::Path;
use std::sync::Arc;

use wb_chctl::fake::{Scenario, scenarios_dir};
use wb_chctl::{FakeChctl, VecSink};
use wb_core::projects::FakeFs;

use crate::state::AppState;

pub const TWO: &str = "projects-two.toml";
pub const INIT: &str = "projects-init.toml";
pub const ACME: &str = "/fixture/acme";
pub const BILLING: &str = "/fixture/billing";
pub const SCRATCH: &str = "/fixture/scratch";
/// A recent whose folder is gone.
pub const MISSING: &str = "/fixture/old-demo";
/// A recent that still exists.
pub const ARCHIVE: &str = "/fixture/archive";

/// Starts on `scenario` with fake folders and no project open, landing what is due at time 0.
pub fn start(s: &mut AppState, scenario: &str, fs: Arc<FakeFs>) {
    s.projects.projects.set_fs(fs);
    match Scenario::load(&scenarios_dir().join(scenario)) {
        Ok(sc) => crate::services::start_inline(s, Arc::new(FakeChctl::new(sc, VecSink::new()))),
        Err(e) => s.services.error = Some(format!("{scenario}: {e}")),
    }
    tick(s);
}

/// Lands everything due now on the inline drivers (the inventory, then jobs and projects).
pub fn tick(s: &mut AppState) {
    crate::services::tick_now(s, 0.0);
    if let Some(mut d) = s.services.jobs_driver.take() {
        crate::features::jobs::step(s, 0.0, d.as_mut());
        s.services.jobs_driver = Some(d);
    }
    super::land_tapped(s);
    super::land_init(s);
}

fn open(s: &mut AppState, path: &str) {
    if let Err(e) = super::open(s, Path::new(path)) {
        s.services.error = Some(e.to_string());
    }
}

/// Nothing open: the "Open a project folder…" row and "No project".
pub fn none(s: &mut AppState) {
    start(s, TWO, FakeFs::new());
}

/// `/fixture/acme` open, active and initialized.
pub fn one_active(s: &mut AppState) {
    let fs = FakeFs::new();
    fs.mark_initialized(ACME);
    start(s, TWO, fs);
    open(s, ACME);
    tick(s);
}

/// Three open (acme active), two closed recents, one of them missing; the picker open.
pub fn three_open_with_recents(s: &mut AppState) {
    let fs = FakeFs::new();
    fs.mark_initialized(ACME);
    start(s, TWO, fs.clone());
    for p in [MISSING, ARCHIVE] {
        open(s, p);
        if let Some(id) = s.projects.active().map(|p| p.id.clone()) {
            super::close(s, &id);
        }
    }
    fs.mark_missing(MISSING);
    for p in [SCRATCH, BILLING, ACME] {
        open(s, p);
    }
    tick(s);
    crate::features::sidebar_v2::projects_section::open_new_project_dialog(s);
}

/// A file chosen in the folder dialog: the error shows in the picker.
pub fn picker_error(s: &mut AppState) {
    let fs = FakeFs::new();
    fs.mark_file("/fixture/notes.txt");
    start(s, TWO, fs);
    open(s, ACME);
    tick(s);
    crate::features::sidebar_v2::projects_section::open_new_project_dialog(s);
    if let Err(e) = super::open(s, Path::new("/fixture/notes.txt")) {
        s.projects.error = Some(e.to_string());
        s.sidebar_v2.new_project.error = Some(e.to_string());
    }
}

/// `projects.init` queued on an uninitialized `/fixture/acme`: the job in the Jobs dock. The
/// scene keeps no jobs driver, so the job stays queued in the still.
pub fn init_running(s: &mut AppState) {
    start(s, INIT, FakeFs::new());
    open(s, ACME);
    tick(s);
    super::init(s);
    s.services.jobs_driver = None;
    crate::features::jobs::open_dock(s);
}

/// `projects.init` done on `/fixture/acme`: the toast lists what was created.
pub fn init_done(s: &mut AppState) {
    start(s, INIT, FakeFs::new());
    open(s, ACME);
    tick(s);
    super::init(s);
    tick(s);
}
