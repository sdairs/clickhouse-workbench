//! `FakeChctl`: a [`Chctl`] that answers from a TOML scenario of fixtures (WB-005,
//! design/01-architecture.md "FakeChctl").
//!
//! Every headless scene and UI test runs on it, so build agents never touch real infrastructure.
//! It emits the same `CommandRecord`s as the runner and maps exits with the runner's
//! [`map_exit`], so callers cannot tell the two apart. `respond_now` answers synchronously
//! (ignoring delays) for the headless inline driver; `run` honours `delay_ms` and timeouts.

pub mod pattern;
pub mod scenario;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::mpsc;
use uuid::Uuid;

pub use pattern::Pattern;
pub use scenario::{Response, Rule, Scenario, ScenarioError};

use crate::error::{ChctlError, map_exit};
use crate::invocation::Invocation;
use crate::record::{Clock, CommandRecord, CommandSink, CommandTracker, Outcome};
use crate::runner::APP_ACTOR;
use crate::stream::{LineStream, StreamEvent};
use crate::{Chctl, Output};

/// The env var naming the scenario the app runs on.
pub const ENV: &str = "WB_FAKE_CHCTL";

/// One invocation the fake answered. `args` are redacted like a `CommandRecord`'s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// The index of the rule that answered; `None` when no rule matched.
    pub rule: Option<usize>,
}

struct State {
    /// Per rule: the current step and how many calls it has answered.
    cursors: Vec<(usize, u32)>,
    flags: BTreeSet<String>,
    calls: Vec<Call>,
}

/// Answers chctl invocations from a [`Scenario`]. State (sequence cursors, flags, calls) is per
/// instance, so tests are independent.
pub struct FakeChctl {
    scenario: Scenario,
    state: Mutex<State>,
    sink: Arc<dyn CommandSink>,
    next_id: AtomicU64,
    clock: Clock,
}

impl FakeChctl {
    pub fn new(s: Scenario, sink: Arc<dyn CommandSink>) -> Self {
        let state = State {
            cursors: vec![(0, 0); s.rules.len()],
            flags: s.initial_flags.iter().cloned().collect(),
            calls: Vec::new(),
        };
        Self {
            scenario: s,
            state: Mutex::new(state),
            sink,
            next_id: AtomicU64::new(1),
            clock: Clock::System,
        }
    }

    /// Stamps every record's `started_at` from `clock` (scenes pass a fixed instant, FU-15).
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    pub fn scenario(&self) -> &Scenario {
        &self.scenario
    }

    /// Answers at once with the runner's exit mapping. Delays are ignored; `hang` gives
    /// `Timeout`. Scenes and the headless inline driver (WB-006) use this.
    pub fn respond_now(&self, inv: &Invocation) -> Result<Output, ChctlError> {
        let tracker = self.queue(inv);
        let resp = self.answer(inv);
        if resp.hang {
            return Err(fail(tracker, ChctlError::Timeout));
        }
        finish(tracker, resp)
    }

    /// Every call so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.lock().calls.clone()
    }

    /// Calls no rule matched. Tests assert this is empty.
    pub fn unmatched(&self) -> Vec<Call> {
        self.lock()
            .calls
            .iter()
            .filter(|c| c.rule.is_none())
            .cloned()
            .collect()
    }

    pub fn set_flag(&self, f: &str) {
        self.lock().flags.insert(f.to_owned());
    }

    pub fn clear_flag(&self, f: &str) {
        self.lock().flags.remove(f);
    }

    /// The flags currently set, sorted.
    pub fn flags(&self) -> Vec<String> {
        self.lock().flags.iter().cloned().collect()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Emits `Queued` then `Running`, like the runner once it has a permit.
    fn queue(&self, inv: &Invocation) -> CommandTracker {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        // Deterministic, so headless command logs are identical on every run.
        let record =
            CommandRecord::for_invocation(id, Uuid::from_u128(u128::from(id)), inv, APP_ACTOR);
        let mut tracker = CommandTracker::queued_with_clock(self.sink.clone(), record, self.clock);
        tracker.running();
        tracker
    }

    /// Finds the first matching rule, advances its sequence, applies `set`, records the call.
    fn answer(&self, inv: &Invocation) -> Response {
        let mut st = self.lock();
        let hit = self
            .scenario
            .rules
            .iter()
            .position(|r| rule_matches(r, inv, &st.flags));
        st.calls.push(Call {
            args: inv.redacted_args(),
            cwd: inv.cwd.clone(),
            rule: hit,
        });
        let Some(i) = hit else {
            return Response {
                stderr: format!(
                    "fake-chctl: no rule for {}\n",
                    inv.redacted_args().join(" ")
                ),
                exit: 2,
                ..Response::default()
            };
        };
        let rule = &self.scenario.rules[i];
        let (step, used) = st.cursors[i];
        let (resp, times) = &rule.responses[step];
        let last = step + 1 == rule.responses.len();
        // A step answers `times` calls (default 1) before the next; the last step repeats.
        st.cursors[i] = if !last && used + 1 >= times.unwrap_or(1) {
            (step + 1, 0)
        } else {
            (step, used.saturating_add(1))
        };
        st.flags.extend(rule.set.iter().cloned());
        resp.clone()
    }
}

fn rule_matches(r: &Rule, inv: &Invocation, flags: &BTreeSet<String>) -> bool {
    if !pattern::argv_matches(&r.argv, &inv.args) {
        return false;
    }
    if let Some(f) = &r.when
        && !flags.contains(f)
    {
        return false;
    }
    if let Some(g) = &r.cwd {
        match &inv.cwd {
            Some(cwd) if pattern::glob(g, &cwd.to_string_lossy()) => {}
            _ => return false,
        }
    }
    r.env.iter().all(|(name, g)| {
        let plain = inv
            .env
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.as_str());
        let secret = inv
            .secret_env
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.expose());
        plain.chain(secret).any(|v| pattern::glob(g, v))
    })
}

fn fail(tracker: CommandTracker, e: ChctlError) -> ChctlError {
    tracker.finish(e.outcome());
    e
}

/// The runner's exit mapping, then the record.
fn finish(tracker: CommandTracker, resp: Response) -> Result<Output, ChctlError> {
    match map_exit(Some(resp.exit), &resp.stderr) {
        Ok(()) => Ok(Output {
            stdout: resp.stdout,
            record: tracker.finish(Outcome::Ok),
        }),
        Err(e) => Err(fail(tracker, e)),
    }
}

/// Waits out `delay`, or forever when `hang`; `false` if `inv`'s timeout came first.
async fn wait(inv: &Invocation, resp: &Response) -> bool {
    let work = async {
        if resp.hang {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(resp.delay).await;
    };
    tokio::time::timeout(inv.effective_timeout(), work)
        .await
        .is_ok()
}

#[async_trait::async_trait]
impl Chctl for FakeChctl {
    async fn run(&self, inv: Invocation) -> Result<Output, ChctlError> {
        let tracker = self.queue(&inv);
        let resp = self.answer(&inv);
        if !wait(&inv, &resp).await {
            return Err(fail(tracker, ChctlError::Timeout));
        }
        finish(tracker, resp)
    }

    async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError> {
        let tracker = self.queue(&inv);
        let resp = self.answer(&inv);
        let (tx, rx) = mpsc::channel(256);
        tokio::spawn(async move {
            let in_time = tokio::select! {
                // Dropping the stream drops the tracker unfinished: `Cancelled`.
                _ = tx.closed() => return,
                ok = wait(&inv, &resp) => ok,
            };
            if !in_time {
                let e = fail(tracker, ChctlError::Timeout);
                let _ = tx.send(StreamEvent::Exit(Box::new(Err(e)))).await;
                return;
            }
            for line in resp.stdout.lines() {
                if tx.send(StreamEvent::Line(line.to_owned())).await.is_err() {
                    return;
                }
            }
            let result = finish(tracker, resp).map(|o| o.record);
            let _ = tx.send(StreamEvent::Exit(Box::new(result))).await;
        });
        Ok(LineStream::new(rx))
    }

    fn version(&self) -> &semver::Version {
        &self.scenario.chctl_version
    }
}

/// Overrides where [`fixtures_dir`] looks: a `workbench/fixtures/` directory.
pub const FIXTURES_ENV: &str = "WB_FIXTURES";

/// `workbench/fixtures/`, found at run time so a binary never reads another checkout's
/// fixtures: `$WB_FIXTURES` when set, else the nearest `workbench/` above the current
/// directory, else above the executable, else the checkout this crate was built from.
pub fn fixtures_dir() -> PathBuf {
    fixtures_dir_from(
        std::env::var_os(FIXTURES_ENV),
        std::env::current_dir().ok(),
        std::env::current_exe().ok(),
    )
}

/// [`fixtures_dir`] over the given override, current directory and executable path.
pub fn fixtures_dir_from(
    env: Option<std::ffi::OsString>,
    cwd: Option<PathBuf>,
    exe: Option<PathBuf>,
) -> PathBuf {
    if let Some(dir) = env.filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    [cwd, exe]
        .into_iter()
        .flatten()
        .find_map(|start| find_workbench(&start))
        .map_or_else(built_fixtures_dir, |w| w.join("fixtures"))
}

/// The nearest ancestor of `start` (or its `workbench/` child) that is the workbench: it has
/// `fixtures/scenarios/` and `crates/wb-chctl/`.
fn find_workbench(start: &Path) -> Option<PathBuf> {
    let is_workbench =
        |w: &Path| w.join("fixtures/scenarios").is_dir() && w.join("crates/wb-chctl").is_dir();
    start.ancestors().find_map(|a| {
        [a.to_owned(), a.join("workbench")]
            .into_iter()
            .find(|w| is_workbench(w))
    })
}

/// The fixtures of the checkout this crate was compiled in: the last resort.
fn built_fixtures_dir() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    match manifest.parent().and_then(Path::parent) {
        Some(root) => root.join("fixtures"),
        None => manifest.join("../../fixtures").components().collect(),
    }
}

/// `workbench/fixtures/scenarios/`.
pub fn scenarios_dir() -> PathBuf {
    fixtures_dir().join("scenarios")
}

/// Resolves a `WB_FAKE_CHCTL` value: absolute, else relative to the current dir, then to
/// `workbench/`, then to `workbench/fixtures/scenarios/` (where `.toml` may be left off).
pub fn resolve(value: &str) -> PathBuf {
    let p = Path::new(value);
    if p.is_absolute() {
        return p.to_owned();
    }
    let workbench = fixtures_dir().parent().map(Path::to_owned);
    let scenarios = scenarios_dir();
    let candidates = [
        Some(p.to_owned()),
        workbench.map(|w| w.join(p)),
        Some(scenarios.join(p)),
        Some(scenarios.join(format!("{value}.toml"))),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|c| c.is_file())
        .unwrap_or_else(|| p.to_owned())
}

/// `Some` when `WB_FAKE_CHCTL` is set (and non-empty): the fake, or why the scenario is invalid
/// (the app prints it and exits 2).
pub fn from_env(sink: Arc<dyn CommandSink>) -> Option<Result<FakeChctl, ScenarioError>> {
    let value = std::env::var(ENV).ok().filter(|v| !v.is_empty())?;
    Some(Scenario::load(&resolve(&value)).map(|s| FakeChctl::new(s, sink)))
}

/// The fake headless runs use when `WB_FAKE_CHCTL` is unset: `scenarios/empty.toml`, where only
/// `--version` answers. Headless runs never spawn real chctl.
pub fn headless_default(sink: Arc<dyn CommandSink>) -> Result<FakeChctl, ScenarioError> {
    Scenario::load(&scenarios_dir().join("empty.toml")).map(|s| FakeChctl::new(s, sink))
}
