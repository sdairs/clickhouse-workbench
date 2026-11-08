//! Finding clickhousectl, and the full-window page when it can't be used (WB-050).
//!
//! A window's `on_ready` calls [`start`] (through `services`): off the UI thread it resolves the
//! child `PATH` (`platform::resolve_path`: the login shell's, then the well-known install dirs,
//! then the inherited one), then looks for chctl in WB-004's order (`settings.chctl_path`,
//! `$CLICKHOUSECTL`, the inherited `PATH`) and then in the resolved dirs, and runs `--version`
//! with that `PATH`. [`poll`] lands the answer:
//!
//! - usable: `services::attach_runner` with `PATH` in `RunnerConfig::base_env`, so every chctl
//!   child (and the `docker` that `local postgres` runs) sees the person's real `PATH`, and the
//!   inventory refresh starts;
//! - not found, too old, or `--version` unusable: the page (`nochctl/page`) replaces the
//!   window: what was searched, the install command with a copy button, **Locate…** (a native
//!   file dialog; the pick is checked with `--version` and saved as `settings.chctl_path`) and
//!   **Try again**. Too old adds **Update clickhousectl** (`clickhousectl update --json`,
//!   streamed into the page, then the search runs again).
//!
//! A binary that is found but later fails to spawn is not this page's business: FU-13's
//! "Couldn't run clickhousectl" with Retry in the sidebar's Cloud section covers it, and the
//! page uses the same headline when `--version` itself can't run.

mod page;
pub mod scenes;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

use rune::{FileDialogOptions, Tx};
use wb_chctl::locate::{self, LocateEnv};
use wb_chctl::models::update::UpdateReport;
use wb_chctl::{
    Chctl, ChctlError, ChctlRunner, Invocation, LocateError, Located, MIN_VERSION, RunnerConfig,
    StreamEvent,
};

use crate::feature::{AppTime, Feature};
use crate::platform::{self, ResolvedPath};
use crate::state::AppState;

pub use page::page;

/// The root README's install line.
pub const INSTALL: &str = "curl -fsSL https://clickhouse.com/cli | sh";
/// The other installers the page mentions.
pub const ALTERNATIVES: [&str; 2] = ["npm install -g clickhousectl", "pip install clickhousectl"];
/// How long `update` may run.
pub const UPDATE_TIMEOUT: Duration = Duration::from_secs(300);

/// Registered in `features::FEATURES`: lands the search, picks and update output.
pub static FEATURE: Feature = Feature {
    id: "nochctl",
    poll: Some(poll),
    ..Feature::NONE
};

/// Where the search stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// Nothing asked yet (headless runs and tests stay here: they run on the fake).
    #[default]
    Idle,
    /// A usable chctl is attached.
    Ready,
    /// No candidate exists ([`State::searched`] lists them).
    Missing,
    /// `bin` is older than [`MIN_VERSION`].
    TooOld {
        bin: PathBuf,
        found: semver::Version,
    },
    /// `bin --version` couldn't run or printed no version.
    Broken {
        bin: Option<PathBuf>,
        reason: String,
        /// What `--version` printed when it named no version: the tail behind Details.
        output: Option<String>,
    },
}

/// A "Locate…" pick being checked, or why the last one was refused.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Pick {
    #[default]
    None,
    Checking(PathBuf),
    Refused(String),
}

/// `clickhousectl update --json` as the page shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateRun {
    pub running: bool,
    pub lines: Vec<String>,
    /// chctl's message when it failed.
    pub error: Option<String>,
}

/// `AppState::nochctl`.
#[derive(Default)]
pub struct State {
    pub phase: Phase,
    /// A search (or a re-search after Try again / an update) is running.
    pub searching: bool,
    /// Every candidate path the last search tried, in order.
    pub searched: Vec<PathBuf>,
    /// The resolved child `PATH`, once known.
    pub resolved: Option<ResolvedPath>,
    /// `$HOME`, to show paths under it as `~/…`.
    pub home: Option<PathBuf>,
    pub pick: Pick,
    pub update: Option<UpdateRun>,
    /// The page's Details (broken output, update failure) is open (FU-18 26).
    pub details_open: bool,
    /// The Searched list is open once a binary was found (FU-18 26: collapsed by default).
    pub searched_open: bool,
    tx: Option<mpsc::Sender<Msg>>,
    rx: Option<mpsc::Receiver<Msg>>,
}

impl State {
    /// Whether the page replaces the window.
    pub fn shown(&self) -> bool {
        matches!(
            self.phase,
            Phase::Missing | Phase::TooOld { .. } | Phase::Broken { .. }
        )
    }

    fn sender(&mut self) -> mpsc::Sender<Msg> {
        if let Some(tx) = &self.tx {
            return tx.clone();
        }
        let (tx, rx) = mpsc::channel();
        self.tx = Some(tx.clone());
        self.rx = Some(rx);
        tx
    }
}

/// What a search found.
#[derive(Debug)]
pub enum Outcome {
    Ready(Located),
    Missing,
    TooOld {
        bin: PathBuf,
        found: semver::Version,
    },
    Broken {
        bin: Option<PathBuf>,
        reason: String,
        output: Option<String>,
    },
}

/// What lands from the worker runtime.
#[derive(Debug)]
pub enum Msg {
    Located {
        resolved: ResolvedPath,
        searched: Vec<PathBuf>,
        outcome: Outcome,
    },
    Picked {
        path: PathBuf,
        result: Result<semver::Version, LocateError>,
    },
    UpdateLine(String),
    UpdateDone(Result<(), String>),
}

/// The process environment a search reads.
struct SearchEnv {
    setting: Option<PathBuf>,
    env: LocateEnv,
    home: PathBuf,
    shell: Option<String>,
}

impl SearchEnv {
    fn from_process(setting: Option<PathBuf>) -> Self {
        SearchEnv {
            setting,
            env: LocateEnv::from_process(),
            home: std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map_or_else(|| PathBuf::from("/"), PathBuf::from),
            // Tests never ask the developer's own login shell.
            shell: if cfg!(test) {
                Some("/nonexistent/wb-test-shell".to_owned())
            } else {
                std::env::var("SHELL").ok()
            },
        }
    }
}

/// Starts a search on `rt` (from `services`' `on_ready`, Try again, and after an update).
pub fn start(s: &mut AppState, rt: &tokio::runtime::Handle) {
    let se = SearchEnv::from_process(s.store.settings.chctl_path.clone());
    s.nochctl.home = Some(se.home.clone());
    s.nochctl.searching = true;
    let tx = s.nochctl.sender();
    let wake = crate::services::wake(&s.services);
    rt.spawn(async move {
        let msg = search(se).await;
        // Dropped only if the app is quitting.
        let _ = tx.send(msg);
        wake();
    });
}

/// Try again: a fresh search on the app's runtime.
fn retry(s: &mut AppState, _tx: &mut Tx) {
    if s.nochctl.searching {
        return;
    }
    s.nochctl.pick = Pick::None;
    match s.services.runtime_handle() {
        Some(rt) => start(s, &rt),
        None => s.nochctl.pick = Pick::Refused(NO_RUNTIME.to_owned()),
    }
}

const NO_RUNTIME: &str = "The worker runtime isn't running.";

async fn search(se: SearchEnv) -> Msg {
    let inherited = se
        .env
        .path
        .as_deref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let resolved = platform::resolve_path(&inherited, &se.home, se.shell.as_deref()).await;
    let searched = locate::candidates(se.setting.as_deref(), &se.env, &resolved.searched);
    let outcome = match locate::find(se.setting.as_deref(), &se.env, &resolved.searched) {
        Err(_) => Outcome::Missing,
        Ok(bin) => match check(&bin, Some(&resolved.path_var)).await {
            Ok(version) => Outcome::Ready(Located { bin, version }),
            Err(LocateError::TooOld { found, .. }) => Outcome::TooOld { bin, found },
            Err(e) => Outcome::Broken {
                bin: Some(bin),
                reason: reason(&e),
                output: match &e {
                    LocateError::BadVersion { stdout } => Some(output_tail(stdout)),
                    _ => None,
                },
            },
        },
    };
    Msg::Located {
        resolved,
        searched,
        outcome,
    }
}

/// `bin --version` with `PATH` = `path_var` (an npm or pip shim needs its interpreter on it),
/// gated on [`MIN_VERSION`]. WB-004's `check_version`, with the child `PATH`.
pub async fn check(bin: &Path, path_var: Option<&str>) -> Result<semver::Version, LocateError> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(p) = path_var.filter(|p| !p.is_empty()) {
        cmd.env("PATH", p);
    }
    let out = match tokio::time::timeout(locate::VERSION_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(LocateError::Spawn(e)),
        Err(_) => {
            return Err(LocateError::Spawn(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "clickhousectl --version timed out",
            )));
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let found = locate::parse_version(&stdout).ok_or(LocateError::BadVersion { stdout })?;
    if found < MIN_VERSION {
        return Err(LocateError::TooOld {
            found,
            min: MIN_VERSION,
        });
    }
    Ok(found)
}

/// [`reason`] for a `--version` that named no version; the page puts the path before it.
pub const BAD_VERSION: &str = "ran but didn't print a version";

/// The last lines of what `--version` printed, for Details (FU-18 26).
pub fn output_tail(stdout: &str) -> String {
    let lines: Vec<&str> = stdout.lines().collect();
    let from = lines.len().saturating_sub(page::UPDATE_LINES);
    let tail = lines[from..].join("\n");
    if tail.trim().is_empty() {
        "(no output)".to_owned()
    } else {
        tail
    }
}

/// Why a found binary can't be used, in the page's words.
fn reason(e: &LocateError) -> String {
    match e {
        LocateError::BadVersion { .. } => BAD_VERSION.to_owned(),
        LocateError::Spawn(e) => e.to_string(),
        other => other.to_string(),
    }
}

/// The runner config for chctl children: the resolved `PATH`, else the defaults.
fn runner_config(s: &AppState) -> RunnerConfig {
    let mut cfg = RunnerConfig::default();
    if let Some(r) = s
        .nochctl
        .resolved
        .as_ref()
        .filter(|r| !r.path_var.is_empty())
    {
        cfg.base_env.push(("PATH".to_owned(), r.path_var.clone()));
    }
    cfg
}

/// The `FEATURE` poll: drains what landed.
fn poll(s: &mut AppState, _now: AppTime, _tx: &mut Tx) -> bool {
    let mut msgs = Vec::new();
    if let Some(rx) = &s.nochctl.rx {
        while let Ok(m) = rx.try_recv() {
            msgs.push(m);
        }
    }
    let changed = !msgs.is_empty();
    for m in msgs {
        land(s, m);
    }
    changed
}

/// Applies one landed message.
pub fn land(s: &mut AppState, msg: Msg) {
    match msg {
        Msg::Located {
            resolved,
            searched,
            outcome,
        } => {
            let n = &mut s.nochctl;
            n.searching = false;
            n.resolved = Some(resolved);
            n.searched = searched;
            match outcome {
                Outcome::Ready(located) => ready(s, located),
                Outcome::Missing => fail(s, Phase::Missing),
                Outcome::TooOld { bin, found } => fail(s, Phase::TooOld { bin, found }),
                Outcome::Broken {
                    bin,
                    reason,
                    output,
                } => fail(
                    s,
                    Phase::Broken {
                        bin,
                        reason,
                        output,
                    },
                ),
            }
        }
        Msg::Picked { path, result } => match result {
            Ok(version) => {
                s.store.settings.chctl_path = Some(path.clone());
                s.store.save_settings();
                ready(s, Located { bin: path, version });
            }
            Err(e) => {
                let why = match e {
                    LocateError::TooOld { found, min } => {
                        format!("That is clickhousectl {found}; Workbench needs {min} or later.")
                    }
                    LocateError::BadVersion { .. } => {
                        "That file isn't clickhousectl: --version printed no clickhousectl \
                         version."
                            .to_owned()
                    }
                    e => format!("Couldn't run that file: {}", reason(&e)),
                };
                s.nochctl.pick = Pick::Refused(why);
            }
        },
        Msg::UpdateLine(l) => {
            if let Some(u) = &mut s.nochctl.update {
                u.lines.push(l);
            }
        }
        Msg::UpdateDone(r) => {
            if let Some(u) = &mut s.nochctl.update {
                u.running = false;
                u.error = r.as_ref().err().cloned();
            }
            if r.is_ok()
                && let Some(rt) = s.services.runtime_handle()
            {
                start(s, &rt);
            }
        }
    }
}

fn fail(s: &mut AppState, phase: Phase) {
    s.services.error = Some(match &phase {
        Phase::TooOld { found, .. } => format!("clickhousectl {found} is older than {MIN_VERSION}"),
        Phase::Broken { reason, .. } => reason.clone(),
        _ => "clickhousectl was not found".to_owned(),
    });
    s.nochctl.phase = phase;
}

fn ready(s: &mut AppState, located: Located) {
    let cfg = runner_config(s);
    let n = &mut s.nochctl;
    n.phase = Phase::Ready;
    n.pick = Pick::None;
    n.update = None;
    s.services.error = None;
    crate::services::attach_runner(s, located, cfg);
}

/// Locate…: a native file dialog; the pick is checked off the UI thread.
pub(crate) fn locate_pick(s: &mut AppState, tx: &mut Tx) {
    s.nochctl.pick = Pick::None;
    let opts = FileDialogOptions {
        title: "Locate clickhousectl".into(),
        ..Default::default()
    };
    tx.open_file(opts, |s: &mut AppState, r, _tx| match r {
        Ok(Some(path)) => check_pick(s, path),
        Ok(None) => {}
        Err(e) => s.nochctl.pick = Pick::Refused(format!("The file dialog failed: {e}")),
    });
}

fn check_pick(s: &mut AppState, path: PathBuf) {
    let Some(rt) = s.services.runtime_handle() else {
        s.nochctl.pick = Pick::Refused(NO_RUNTIME.to_owned());
        return;
    };
    s.nochctl.pick = Pick::Checking(path.clone());
    let path_var = s.nochctl.resolved.as_ref().map(|r| r.path_var.clone());
    let tx = s.nochctl.sender();
    let wake = crate::services::wake(&s.services);
    rt.spawn(async move {
        let result = check(&path, path_var.as_deref()).await;
        let _ = tx.send(Msg::Picked { path, result });
        wake();
    });
}

/// Update clickhousectl: `clickhousectl update --json` on the too-old binary, streamed into
/// the page (and the command log), then a fresh search.
pub(super) fn update(s: &mut AppState, _tx: &mut Tx) {
    let Phase::TooOld { bin, found } = &s.nochctl.phase else {
        return;
    };
    if s.nochctl.update.as_ref().is_some_and(|u| u.running) {
        return;
    }
    let Some(rt) = s.services.runtime_handle() else {
        s.nochctl.pick = Pick::Refused(NO_RUNTIME.to_owned());
        return;
    };
    let located = Located {
        bin: bin.clone(),
        version: found.clone(),
    };
    let runner = ChctlRunner::new(located, runner_config(s), crate::services::sink(s));
    s.nochctl.update = Some(UpdateRun {
        running: true,
        ..UpdateRun::default()
    });
    let tx = s.nochctl.sender();
    let wake = crate::services::wake(&s.services);
    rt.spawn(async move {
        let inv = Invocation::new(["update"])
            .json()
            .mutating()
            .timeout(UPDATE_TIMEOUT)
            .label("Update clickhousectl");
        let done = match runner.stream_lines(inv).await {
            Err(e) => Err(error_text(&e)),
            Ok(mut st) => {
                let mut done = Err("clickhousectl update ended without an exit status".to_owned());
                while let Some(ev) = st.next().await {
                    match ev {
                        StreamEvent::Line(l) => {
                            let _ = tx.send(Msg::UpdateLine(l));
                            wake();
                        }
                        StreamEvent::Exit(r) => {
                            done = (*r).map(|_| ()).map_err(|e| error_text(&e));
                        }
                    }
                }
                done
            }
        };
        let _ = tx.send(Msg::UpdateDone(done));
        wake();
    });
}

/// chctl's own message for an envelope, else the error's text.
fn error_text(e: &ChctlError) -> String {
    match e {
        ChctlError::Runtime { message, .. } | ChctlError::AuthRequired { message, .. } => {
            message.clone()
        }
        e => e.to_string(),
    }
}

/// The update's outcome in one line, from its JSON (`{current_version, latest_version,
/// action}`), when the output decodes.
pub fn update_summary(lines: &[String]) -> Option<String> {
    let r: UpdateReport = serde_json::from_str(&lines.join("\n")).ok()?;
    let latest = r.latest_version.as_deref().unwrap_or("?");
    Some(match r.action.as_str() {
        "updated" => format!("Updated {} → {latest}.", r.current_version),
        "up_to_date" => format!("{} is the latest release.", r.current_version),
        other => format!("{other}: {} → {latest}", r.current_version),
    })
}

/// `p` with `$HOME` shown as `~`.
pub fn tilde(p: &Path, home: Option<&Path>) -> String {
    match home.filter(|h| h.as_os_str().len() > 1) {
        Some(h) => match p.strip_prefix(h) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => p.display().to_string(),
        },
        None => p.display().to_string(),
    }
}

/// The searched candidates as the page lists them: each directory once (it was searched for
/// both names), and any other path (a setting, `$CLICKHOUSECTL`) whole.
pub fn searched_dirs(searched: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in searched {
        let named = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| locate::BINARY_NAMES.contains(&n));
        let shown = match p.parent() {
            Some(d) if named => d.to_path_buf(),
            _ => p.clone(),
        };
        if !out.contains(&shown) {
            out.push(shown);
        }
    }
    out
}
