//! The Mac hooks Rune's `scripts/mac-app` pairs with (WB-050), all through `rune_mac`, which is
//! a no-op off macOS:
//!
//! - [`launch`] first in `main` (it removes an environment variable, so before any thread);
//! - [`prewarm`] next: Rune's GPU warm-up for the window (skipped headless);
//! - [`window_size`]: the size the last window was left at (`saved_size("main")`);
//! - [`FEATURE`]'s `poll`: `remember_frame("main")` until it takes, and `busy(true)` while any
//!   job is running, so a dev relaunch by `mac-app` waits instead of cutting the job (WB-010).
//!
//! Headless runs and tests touch none of it: snapshots stay at the spec size and no busy
//! marker lands in `~/Library/Caches`.

use std::sync::atomic::{AtomicBool, Ordering};

use rune::Tx;

use crate::feature::{AppTime, Feature};
use crate::state::AppState;

/// The frame-autosave name of the app's one window.
pub const WINDOW: &str = "main";

/// Registered in `features::FEATURES` with the app-level features.
pub static FEATURE: Feature = Feature {
    id: "platform",
    poll: Some(poll),
    ..Feature::NONE
};

static FRAMED: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);

/// `rune_mac::launch`: keeps a quiet relaunch from taking focus. First thing in `main`.
pub fn launch() {
    rune_mac::launch();
}

/// Starts Rune's GPU warm-up for the window, unless the run is headless.
pub fn prewarm() {
    if !rune::is_headless() {
        rune::prewarm_gpu();
    }
}

/// The window's opening size: where the person left it, else `default`. Headless runs always
/// get `default`, so snapshots don't depend on the machine.
pub fn window_size(default: (f32, f32)) -> (f32, f32) {
    if rune::is_headless() {
        return default;
    }
    rune_mac::saved_size(WINDOW).unwrap_or(default)
}

/// Only a real window: not headless, not tests, and only once `on_ready` started the services.
fn windowed(s: &AppState) -> bool {
    !cfg!(test) && !rune::is_headless() && s.services.runtime_handle().is_some()
}

/// Frame memory and the relaunch hold. Never changes what the view shows.
fn poll(s: &mut AppState, _now: AppTime, _tx: &mut Tx) -> bool {
    if !windowed(s) {
        return false;
    }
    if !FRAMED.load(Ordering::Relaxed) && rune_mac::remember_frame(WINDOW) {
        FRAMED.store(true, Ordering::Relaxed);
    }
    let want = s.jobs.runner.running() > 0;
    if BUSY.swap(want, Ordering::Relaxed) != want {
        rune_mac::busy(want);
    }
    false
}
