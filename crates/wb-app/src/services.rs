//! The app's chctl services (WB-006): which chctl the app runs (real, or the fake from
//! `WB_FAKE_CHCTL`), the Tokio runtime and the driver, and the inventory `poll`.
//!
//! - `main` calls [`preflight`] first: an invalid `WB_FAKE_CHCTL` scenario prints why and exits 2.
//! - [`setup`] keeps the Rune waker ([`Services::waker`] hands it to features). Headless runs (`--snap`, `--tree`, `--script`) start at once
//!   on an [`InlineDriver`] over the fake (`scenarios/empty.toml` when the variable is unset), so
//!   every run sees the same tree; they never spawn real chctl.
//! - A window starts in `App::on_ready`, after the first frame (D-11): a multi-thread Tokio
//!   runtime (2 workers), then the fake, or WB-050's search (`features::nochctl`), which calls
//!   [`attach_runner`] with a [`ChctlRunner`] behind a [`TokioDriver`] that wakes the UI when a
//!   result lands.
//! - [`FEATURE`]'s `poll` steps the inventory and asks for a wake at the next due refresh.
//!   `App::on_focus` and `AppHandle::is_visible` feed the scheduler's visibility.
//!
//! The app watches `CloudOrgs` (then each org's services) and every open project (WB-011's
//! `features::projects`, which owns the active project: never the process cwd); `LocalGlobal`
//! only while the sidebar's "Local · all projects" is open (WB-012's `features::local_servers`). Both
//! drivers are tapped (`projects::Tap`) so projects see `local init` and `project_scope` output.
//! Until the sidebar rows exist (WB-012, WB-017), the inventory shows only as the screen-reader
//! status `services/status`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rune::{App, AppHandle, Cx, El, LiveRegion, Tx, Waker, el};
use wb_chctl::fake::{self, ScenarioError};
use wb_chctl::record::Clock;
use wb_chctl::{Chctl, ChctlRunner, CommandSink, FakeChctl, Located, RunnerConfig};
use wb_core::{Driver, InlineDriver, RefreshKind, ScopeHealth, Status, TokioDriver, Visibility};

use crate::feature::{Feature, ViewCtx};
use crate::state::AppState;

/// Registered in `features::FEATURES`: the inventory `poll` and its status element.
pub static FEATURE: Feature = Feature {
    id: "services",
    poll: Some(poll),
    overlays: Some(overlays),
    ..Feature::NONE
};

/// Tokio workers for subprocesses, HTTP and the bridge (01-architecture "Threading").
pub const WORKERS: usize = 2;

/// The app's one command sink: the command log (WB-008), which keeps every record and mirrors
/// it to `commands.jsonl`. Every `Chctl` the app builds, and every hand-made record, uses it.
pub(crate) fn sink(s: &AppState) -> Arc<dyn CommandSink> {
    s.commandlog.log.clone()
}

/// The instant headless fakes stamp on every command record: the activity scenes' clock
/// (`s.activity.clock`), so Recent activity and the command log read the same on every run
/// (FU-15). A window on `WB_FAKE_CHCTL` keeps the wall clock.
pub(crate) fn scene_clock() -> Clock {
    Clock::Fixed(wb_core::activity::system_of(
        crate::features::activity::scenes::clock(),
    ))
}

/// The scenario `preflight` loaded from `WB_FAKE_CHCTL`, taken by whichever start runs.
static PRELOADED: Mutex<Option<fake::Scenario>> = Mutex::new(None);

/// The preloaded scenario's fake, recording into the app's command log.
fn take_preloaded(s: &AppState) -> Option<FakeChctl> {
    let sc = PRELOADED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()?;
    Some(FakeChctl::new(sc, sink(s)))
}

/// Loads `WB_FAKE_CHCTL` before the app starts. `Err` (print it, exit 2) when it names an invalid
/// scenario.
pub fn preflight() -> Result<(), ScenarioError> {
    let Some(value) = std::env::var(fake::ENV).ok().filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    let sc = fake::Scenario::load(&fake::resolve(&value))?;
    *PRELOADED.lock().unwrap_or_else(PoisonError::into_inner) = Some(sc);
    Ok(())
}

/// Which chctl the app is on.
#[derive(Default)]
pub struct Services {
    waker: Option<Waker>,
    handle: Option<AppHandle<AppState>>,
    driver: Option<Box<dyn Driver>>,
    /// A second driver on the same chctl for the job runner (WB-010), which drains its own
    /// completions: `Inventory::tick` drops ids it doesn't know.
    pub jobs_driver: Option<Box<dyn Driver>>,
    /// Set when the app runs on a fake (headless, or `WB_FAKE_CHCTL`).
    fake: Option<Arc<FakeChctl>>,
    /// The chctl a window runs on (the runner or the fake), and the real binary, for features
    /// that run their own invocations (WB-016's status checks, logins and PTY login).
    pub chctl: Option<Arc<dyn Chctl>>,
    pub chctl_bin: Option<PathBuf>,
    runtime: Option<tokio::runtime::Runtime>,
    unfocused: bool,
    started: bool,
    /// Why chctl isn't available (no binary, too old, no runtime). WB-004's update flow reads it.
    pub error: Option<String>,
}

impl Services {
    /// The Rune waker `setup` handed over, for work that lands off the UI thread: hand it to
    /// `rune::Latest::set_waker` (the palette's async providers) so an answer runs `poll` once
    /// and an idle window stays idle. `None` before `setup` (`AppState::default` in tests).
    pub fn waker(&self) -> Option<Waker> {
        self.waker.clone()
    }

    /// Keeps `waker` (what [`setup`] does; tests that build their own runtime call it).
    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Whether the app runs on a fake chctl (headless, or `WB_FAKE_CHCTL`).
    pub fn is_fake(&self) -> bool {
        self.fake.is_some()
    }

    /// The fake the app runs on, if any.
    pub fn fake(&self) -> Option<&Arc<FakeChctl>> {
        self.fake.as_ref()
    }

    /// The worker runtime, once a window started it.
    pub fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        self.runtime.as_ref().map(|r| r.handle().clone())
    }

    /// Hands Services a worker runtime (what [`start_window`] does; `rune::Runtime` tests that
    /// run real async work on the inline fake call it).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_runtime(&mut self, rt: tokio::runtime::Runtime) {
        self.runtime = Some(rt);
    }

    fn visibility(&self) -> Visibility {
        match &self.handle {
            // Headless, or before the window is ready.
            None => Visibility::Focused,
            Some(h) if !h.is_visible() => Visibility::Hidden,
            Some(_) if self.unfocused => Visibility::Visible,
            Some(_) => Visibility::Focused,
        }
    }
}

/// `AppSpec::setup`: keeps the waker; headless runs start here, on the inline fake.
pub fn setup(s: &mut AppState, waker: Waker) {
    s.services.set_waker(waker);
    crate::features::commandlog::attach(s);
    // A scene that primed the store (`prime`) already started.
    if rune::is_headless() && !s.services.started {
        let fake = match take_preloaded(s)
            .map(Ok)
            .unwrap_or_else(|| fake::headless_default(sink(s)))
        {
            Ok(f) => Arc::new(f.with_clock(scene_clock())),
            Err(e) => {
                s.services.error = Some(format!("headless fake: {e}"));
                return;
            }
        };
        start_inline(s, fake);
    }
}

/// Starts on `fake` with an [`InlineDriver`]: headless runs, scenes and tests. A fake chctl gets
/// fake project folders.
pub fn start_inline(s: &mut AppState, fake: Arc<FakeChctl>) {
    crate::features::projects::use_fake_fs(s);
    let tap = s.projects.tap.clone();
    s.services.driver = Some(tap.wrap(Box::new(InlineDriver::new(fake.clone()))));
    s.services.jobs_driver = Some(tap.wrap(Box::new(InlineDriver::new(fake.clone()))));
    s.services.fake = Some(fake);
    start_watching(s);
}

/// For scenes that need targets: starts on `scenario` (under `fixtures/scenarios/`) with
/// `project` open and active, and lands everything due at time 0 synchronously. Its records
/// carry [`scene_clock`].
#[cfg_attr(not(test), allow(dead_code))] // the first callers are WB-012's and WB-017's scenes
pub fn prime(s: &mut AppState, scenario: &str, project: &str) -> Result<(), ScenarioError> {
    let sc = fake::Scenario::load(&fake::scenarios_dir().join(scenario))?;
    start_inline(
        s,
        Arc::new(FakeChctl::new(sc, sink(s)).with_clock(scene_clock())),
    );
    crate::features::projects::fixture(s, project);
    s.inventory.cloud_cwd = crate::features::cloud_auth::cloud_cwd(s);
    tick_now(s, 0.0);
    Ok(())
}

/// Steps the inventory once on the current driver (scenes land their data with it).
pub fn tick_now(s: &mut AppState, now: f64) -> bool {
    match s.services.driver.as_deref_mut() {
        Some(d) => s.inventory.tick(now, d),
        None => false,
    }
}

/// Adds the window hooks: focus feeds visibility, `on_ready` starts the services.
pub fn install(app: App<AppState>) -> App<AppState> {
    let handle = app.handle();
    app.on_focus(on_focus).on_ready(move |_| {
        let h = handle.clone();
        handle.update(move |s, _| start_window(s, h));
    })
}

fn on_focus(s: &mut AppState, focused: bool, _tx: &mut Tx) {
    s.services.unfocused = !focused;
    let v = s.services.visibility();
    s.inventory.scheduler.set_visibility(v, 0.0);
}

/// After the first frame: the runtime, then the fake or `locate` + the runner.
fn start_window(s: &mut AppState, handle: AppHandle<AppState>) {
    if s.services.started {
        return;
    }
    s.services.handle = Some(handle);
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(WORKERS)
        .thread_name("chwb-worker")
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            s.services.error = Some(format!("could not start the worker runtime: {e}"));
            return;
        }
    };
    let wake = wake(&s.services);
    if let Some(f) = take_preloaded(s) {
        crate::features::projects::use_fake_fs(s);
        let f = Arc::new(f);
        let chctl: Arc<dyn Chctl> = f.clone();
        let tap = s.projects.tap.clone();
        let jobs = TokioDriver::new(rt.handle().clone(), chctl.clone(), wake.clone());
        s.services.jobs_driver = Some(tap.wrap(Box::new(jobs)));
        s.services.chctl = Some(chctl.clone());
        let inv = TokioDriver::new(rt.handle().clone(), chctl, wake);
        s.services.driver = Some(tap.wrap(Box::new(inv)));
        s.services.fake = Some(f);
    } else {
        crate::features::nochctl::start(s, rt.handle());
    }
    s.services.runtime = Some(rt);
    start_watching(s);
}

pub(crate) fn wake(sv: &Services) -> Waker {
    sv.waker().unwrap_or_else(|| Arc::new(|| {}))
}

/// What the app watches: Cloud and every open project (running servers everywhere only while
/// their section is open: `features::local_servers`).
fn start_watching(s: &mut AppState) {
    s.services.started = true;
    let sched = &mut s.inventory.scheduler;
    sched.watch(RefreshKind::CloudOrgs);
    crate::features::projects::sync_watch(s);
}

/// The `FEATURE` poll: land `locate`, follow visibility, tick, schedule the next wake.
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    let v = s.services.visibility();
    if s.inventory.scheduler.visibility() != v {
        s.inventory.scheduler.set_visibility(v, now);
    }
    let Some(driver) = s.services.driver.as_deref_mut() else {
        return changed;
    };
    changed |= s.inventory.tick(now, driver);
    if let Some(at) = s.inventory.scheduler.next_wake(now) {
        tx.wake_after(Duration::from_secs_f64((at - now).max(0.0)));
    }
    changed
}

/// Puts the app on `located` (WB-050's search found a usable chctl): the runner with `cfg`, and
/// the inventory and job drivers on it. No-op before the worker runtime exists.
pub(crate) fn attach_runner(s: &mut AppState, located: Located, cfg: RunnerConfig) {
    let Some(rt) = s.services.runtime_handle() else {
        return;
    };
    s.services.chctl_bin = Some(located.bin.clone());
    let runner: Arc<dyn Chctl> = Arc::new(ChctlRunner::new(located, cfg, sink(s)));
    s.services.chctl = Some(runner.clone());
    let wake = wake(&s.services);
    let tap = s.projects.tap.clone();
    let jobs = TokioDriver::new(rt.clone(), runner.clone(), wake.clone());
    s.services.jobs_driver = Some(tap.wrap(Box::new(jobs)));
    let inv = TokioDriver::new(rt, runner, wake);
    s.services.driver = Some(tap.wrap(Box::new(inv)));
}

/// The screen-reader summary of the inventory, e.g. "Inventory: 6 targets, 3 running · Cloud:
/// Acme Example".
pub fn summary(s: &AppState) -> String {
    let inv = &s.inventory;
    let n = inv.store.len();
    let running = inv
        .store
        .iter()
        .filter(|t| t.status == Status::Running)
        .count();
    let mut out = format!(
        "Inventory: {n} target{}, {running} running",
        if n == 1 { "" } else { "s" }
    );
    if !inv.orgs.is_empty() {
        let names: Vec<&str> = inv.orgs.iter().map(|o| o.name.as_str()).collect();
        out.push_str(&format!(" · Cloud: {}", names.join(", ")));
    }
    if inv.orgs_health == ScopeHealth::AuthRequired {
        out.push_str(" · Cloud auth needed");
    }
    if let Some(e) = &s.services.error {
        out.push_str(&format!(" · {e}"));
    }
    out
}

fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    vcx.layer.push(status(s));
}

/// A zero-size, polite live region: no pixels, read by screen readers and `--tree`.
fn status(s: &AppState) -> El {
    el().key("services/status")
        .role("status")
        .label(summary(s))
        .live_region(LiveRegion::Polite)
        .size(0.0, 0.0)
}

#[cfg(test)]
#[path = "services_tests.rs"]
mod tests;
