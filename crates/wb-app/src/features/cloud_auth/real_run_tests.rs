//! FU-13 `rune::Runtime` tests: a real run's Cloud cwd exists before the first spawn, a check that
//! can't run says so with Retry, Sign in is reachable from "login required", and a login made
//! outside the app (token file, focus) is noticed and resumes Cloud.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::{Env, Runtime};
use wb_chctl::fake::{FakeChctl, Scenario, scenarios_dir};
use wb_chctl::{Chctl, ChctlError, Invocation, LineStream, Output, VecSink};
use wb_core::Visibility;

use super::scenes::PROJECT;
use super::state::{COULDNT_RUN, Check};
use super::watch::{Dirs, WATCH_SECS};
use crate::shell::{on_key, poll};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(on_key);
    rt.poll = Some(poll);
    rt.frame(0.0);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..30 {
        rt.frame(DT);
    }
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

/// The text shown under `key` (its own label or text, else its descendants').
fn shown(rt: &Runtime<AppState>, key: &str) -> String {
    let els = rt.elements();
    let Some(root) = els.iter().find(|e| e.key.as_deref() == Some(key)) else {
        panic!("no {key}");
    };
    let path = root.path.clone();
    els.iter()
        .filter(|e| e.path == path || e.path.starts_with(&format!("{path}/")))
        .flat_map(|e| [e.label.clone(), e.text.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

fn load(scenario: &str) -> Arc<FakeChctl> {
    let sc = Scenario::load(&scenarios_dir().join(format!("{scenario}.toml"))).unwrap();
    Arc::new(FakeChctl::new(sc, VecSink::new()))
}

/// A chctl that behaves like the real runner where it matters here: an invocation whose cwd
/// doesn't exist (or every one, while `broken`) fails to spawn. Otherwise the fake answers.
struct Probe {
    fake: Arc<FakeChctl>,
    broken: AtomicBool,
    /// Every invocation: its argv and whether its cwd existed when it was spawned.
    seen: Mutex<Vec<(Vec<String>, bool)>>,
}

impl Probe {
    fn spawn_error(&self, inv: &Invocation) -> Option<ChctlError> {
        let cwd_ok = inv.cwd.as_deref().is_none_or(Path::is_dir);
        self.seen.lock().unwrap().push((inv.args.clone(), cwd_ok));
        (!cwd_ok || self.broken.load(Ordering::SeqCst)).then(|| {
            ChctlError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "No such file or directory (os error 2)",
            ))
        })
    }
}

#[async_trait::async_trait]
impl Chctl for Probe {
    async fn run(&self, inv: Invocation) -> Result<Output, ChctlError> {
        match self.spawn_error(&inv) {
            Some(e) => Err(e),
            None => self.fake.run(inv).await,
        }
    }

    async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError> {
        match self.spawn_error(&inv) {
            Some(e) => Err(e),
            None => self.fake.stream_lines(inv).await,
        }
    }

    fn version(&self) -> &semver::Version {
        self.fake.version()
    }
}

/// A real-style app (a worker runtime and a chctl that isn't the fake, no project) whose
/// workbench root is `root`.
fn real_app(root: &Path, probe: Arc<Probe>) -> AppState {
    let mut s = AppState::default();
    s.env_tags.use_store(None);
    s.cloud_auth.dirs = Some(Dirs {
        wb_root: Some(root.to_owned()),
        tokens: Some(root.join("tokens.json")),
    });
    s.services.set_runtime(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap(),
    );
    s.services.chctl = Some(probe);
    s
}

/// Frames until `done`, giving the worker runtime real time.
fn until(rt: &mut Runtime<AppState>, done: impl Fn(&AppState) -> bool) {
    for _ in 0..200 {
        if done(&rt.state) {
            settle(rt);
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
        rt.frame(DT);
    }
    panic!("timed out");
}

fn landed(s: &AppState) -> bool {
    !matches!(s.cloud_auth.check, Check::Unchecked) && !s.cloud_auth.checking()
}

#[test]
fn a_fresh_wb_home_gets_its_home_folder_before_the_first_cloud_spawn() {
    let root = tempfile::tempdir().unwrap();
    let home: PathBuf = root.path().join(super::status::HOME_DIR);
    assert!(!home.exists());
    let probe = Arc::new(Probe {
        fake: load("cloud-auth-signed-out"),
        broken: AtomicBool::new(false),
        seen: Mutex::new(Vec::new()),
    });
    let mut rt = runtime(real_app(root.path(), probe.clone()));
    until(&mut rt, landed);
    assert!(home.is_dir(), "home created");
    assert_eq!(
        rt.state.inventory.cloud_cwd.as_deref(),
        Some(home.as_path())
    );
    let seen = probe.seen.lock().unwrap().clone();
    assert!(
        seen.iter()
            .any(|(a, _)| a[..3] == ["cloud", "auth", "status"]),
        "{seen:?}"
    );
    assert!(
        seen.iter().all(|(_, ok)| *ok),
        "a cwd was missing: {seen:?}"
    );
    assert!(rt.state.cloud_auth.failure().is_none());
    // Signed out: Sign in lives in the top-right Cloud popover (no sidebar box).
    assert!(rt.find("cloud_auth/section").is_none());
    click(&mut rt, "cloud_auth/chip");
    assert!(rt.find("cloud_auth/popover/signin").is_some());
}

#[test]
fn a_check_that_cannot_run_shows_the_error_with_retry_then_recovers() {
    let root = tempfile::tempdir().unwrap();
    let probe = Arc::new(Probe {
        fake: load("cloud-auth-signed-out"),
        broken: AtomicBool::new(true),
        seen: Mutex::new(Vec::new()),
    });
    let mut rt = runtime(real_app(root.path(), probe.clone()));
    until(&mut rt, landed);
    assert_eq!(
        rt.state.cloud_auth.failure().map(|f| f.title.as_str()),
        Some(COULDNT_RUN)
    );
    assert!(shown(&rt, "cloud_auth/chip").contains("Cloud · couldn't run"));
    assert!(rt.find("cloud_auth/section").is_none());
    // Open the top-right Cloud popover: shows error, details, Retry and Locate… (no sign-in).
    click(&mut rt, "cloud_auth/chip");
    assert!(shown(&rt, "cloud_auth/popover/error").contains(COULDNT_RUN));
    assert!(
        shown(&rt, "cloud_auth/popover/details").contains("could not start clickhousectl"),
        "the reason"
    );
    assert!(rt.find("cloud_auth/popover/locate").is_some());
    assert!(rt.find("cloud_auth/popover/signin").is_none());
    assert!(rt.find("cloud_auth/popover/use-key").is_none());
    assert!(shown(&rt, "cloud_auth/popover/refresh").contains("Retry"));

    probe.broken.store(false, Ordering::SeqCst);
    let before = probe.seen.lock().unwrap().len();
    click(&mut rt, "cloud_auth/popover/refresh");
    until(&mut rt, |s| landed(s) && s.cloud_auth.failure().is_none());
    assert!(probe.seen.lock().unwrap().len() > before, "retried");
    assert!(shown(&rt, "cloud_auth/chip").contains("Cloud · signed out"));
    assert!(rt.find("cloud_auth/popover/signin").is_some());
}

/// The app on `scenario` with [`PROJECT`] open, the token file under `root`.
fn fake_app(scenario: &str, root: &Path) -> (AppState, Arc<FakeChctl>) {
    let fake = load(scenario);
    let mut s = AppState::default();
    s.env_tags.use_store(None);
    s.cloud_auth.dirs = Some(Dirs {
        wb_root: Some(root.to_owned()),
        tokens: Some(root.join("tokens.json")),
    });
    crate::services::start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, PROJECT);
    (s, fake)
}

fn status_calls(fake: &FakeChctl) -> usize {
    fake.calls()
        .iter()
        .filter(|c| c.args[..] == ["cloud", "auth", "status", "--json"])
        .count()
}

#[test]
fn login_required_shows_the_warning_and_sign_in_starts_the_oauth_dialog() {
    let root = tempfile::tempdir().unwrap();
    let (s, fake) = fake_app("cloud-auth-login-required", root.path());
    let mut rt = runtime(s);
    click(&mut rt, "cloud_auth/chip");
    let message = shown(&rt, "cloud_auth/popover");
    assert!(
        message.contains("Saved OAuth login can't be used"),
        "{message}"
    );
    assert!(shown(&rt, "cloud_auth/popover/signin").contains("Sign in to Cloud"));
    assert!(rt.find("cloud_auth/popover/use-key").is_some());
    click(&mut rt, "cloud_auth/popover/signin");
    assert!(rt.find("cloud_auth/oauth").is_some(), "the OAuth dialog");
    assert!(
        fake.calls()
            .iter()
            .any(|c| c.args[..] == ["cloud", "auth", "login", "--json"])
    );
}

#[test]
fn a_login_in_a_terminal_is_noticed_from_the_token_file_and_resumes_cloud() {
    let root = tempfile::tempdir().unwrap();
    let (s, fake) = fake_app("cloud-auth-oauth-login", root.path());
    let mut rt = runtime(s);
    assert!(shown(&rt, "cloud_auth/chip").contains("Cloud · signed out"));
    assert!(rt.state.inventory.orgs.is_empty());
    // Nothing changed: watching doesn't re-check.
    let checks = status_calls(&fake);
    for _ in 0..(3.0 * WATCH_SECS / 0.1) as usize {
        rt.frame(0.1);
    }
    assert_eq!(status_calls(&fake), checks);

    // `clickhousectl cloud auth login` in a terminal: chctl saves the tokens.
    fake.respond_now(&Invocation::new(["cloud", "auth", "login"]).json())
        .unwrap();
    std::fs::write(root.path().join("tokens.json"), "{}").unwrap();
    for _ in 0..(2.0 * WATCH_SECS / 0.1) as usize {
        rt.frame(0.1);
    }
    settle(&mut rt);
    assert!(status_calls(&fake) > checks, "re-checked");
    assert!(shown(&rt, "cloud_auth/chip").contains("Cloud · read-only"));
    assert!(!rt.state.inventory.scheduler.cloud_paused());
    assert!(!rt.state.inventory.orgs.is_empty(), "orgs refreshed");
    assert!(rt.find("cloud_auth/section").is_none());
}

#[test]
fn focus_while_signed_out_re_checks_at_once() {
    let root = tempfile::tempdir().unwrap();
    let (s, fake) = fake_app("cloud-auth-oauth-login", root.path());
    let mut rt = runtime(s);
    let checks = status_calls(&fake);
    fake.respond_now(&Invocation::new(["cloud", "auth", "login"]).json())
        .unwrap();
    // The window loses focus, then gets it back (well within 5 minutes).
    rt.update(|s, _| {
        s.inventory
            .scheduler
            .set_visibility(Visibility::Visible, 1.0)
    });
    rt.frame(DT);
    settle(&mut rt);
    assert!(status_calls(&fake) > checks, "re-checked on focus");
    assert!(shown(&rt, "cloud_auth/chip").contains("Cloud · read-only"));
    assert!(!rt.state.inventory.orgs.is_empty(), "orgs refreshed");

    // Signed in: focus within 5 minutes doesn't re-check.
    let checks = status_calls(&fake);
    rt.update(|s, _| {
        s.inventory
            .scheduler
            .set_visibility(Visibility::Visible, 2.0)
    });
    rt.frame(DT);
    settle(&mut rt);
    assert_eq!(status_calls(&fake), checks);
}
