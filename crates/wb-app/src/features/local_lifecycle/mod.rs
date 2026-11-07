//! `local_lifecycle` (WB-013): start, stop, stop all, remove and Write .env for chctl-managed
//! local ClickHouse servers, each a WB-010 job that shows its exact clickhousectl command.
//!
//! - Actions (section "Target", so they join WB-012's context menu, and the palette):
//!   `local.start` (one-click Start of a selected stopped server with the options the app last
//!   used for it, else the Start dialog), `local.start-with-options`, `local.stop`,
//!   `local.stop-all`, `local.stop-all-global`, `local.remove`, `local.dotenv`.
//! - [`start`]: the Start dialog, its pure argv builder [`start::start_args`] and job plan;
//!   [`stop`], [`remove`] (WB-022's confirm dialog, typed name for staging and prod) and
//!   [`dotenv`] (never `--password`).
//! - Every command runs with cwd = the target's project and `mutating: true`, except the reads
//!   (`configs` here; `which` and `list` are WB-014's, reused through `features::versions`).
//! - The runner keeps no command output, so [`tap`] keeps the JSON of each lifecycle command
//!   and the envelope of each failure. When a job of this feature ends, [`follow`] replaces its
//!   generic toast with a precise one, lands field errors in the open dialog ([`errors`]), and
//!   forces a refresh of the project (`Scheduler::refresh_now`).
//! - `workspace.json` keeps `extra.local_lifecycle.last_start` (per `TargetId::key()`), because
//!   chctl drops a previous `--config` when a later start omits it. The server inspector then
//!   says "Last started by Workbench with --config X".
//!
//! Keys: `local_lifecycle/start` (dialog body; `…/name`, `…/version`, `…/http-port`,
//! `…/tcp-port`, `…/config`, `…/args`, each a field group with `…/input` and `…/error`;
//! `…/version/combo`, `…/version/command`, `…/http-port/auto`, `…/config/select`,
//! `…/advanced` (`…/advanced/toggle`), `…/preview`, `…/running`, `…/cancel`, `…/submit`), `local_lifecycle/dotenv`
//! (`…/file`, `…/file/select`, `…/user/input`, `…/database/input`, `…/preview`,
//! `…/not-running`, `…/start-first`, `…/submit`), `local_lifecycle/inspector` (`…/vars`,
//! `…/var/<KEY>`, `…/last-config`). Remove, Stop and Stop all confirm through WB-022's
//! `env_tags/confirm` dialog (`env_tags/confirm/typed`, `env_tags/confirm/ok`).

pub mod actions;
pub mod dotenv;
pub mod errors;
pub mod remove;
pub mod scenes;
pub mod start;
pub mod start_view;
pub mod stop;
pub mod tap;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{Cx, TextEdit, Tx, col, text};
use rune_kit::ComboboxState;
use serde::{Deserialize, Serialize};
use wb_chctl::Invocation;
use wb_chctl::models::local_server_ops::{
    ServerConfigs, ServerDotenv, ServerStart, ServerStop, ServerStopAll,
};
use wb_core::jobs::InvocationSpec;
use wb_core::jobs::JobError;
use wb_core::persist::WorkspaceFile;
use wb_core::projects::abbreviate_home;
use wb_core::{JobId, JobSpec, JobState, RefreshKind, TargetId};

use crate::feature::{Feature, Inspector, Selection, ViewCtx};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;

pub use actions::{DOTENV, REMOVE, START, START_WITH_OPTIONS, STOP, STOP_ALL, STOP_ALL_GLOBAL};
use errors::{Placement, Set, Verb};
use start::LastStart;

pub const FEATURE_ID: &str = "local_lifecycle";
/// `workspace.json`'s `extra` key.
pub const EXTRA_KEY: &str = "local_lifecycle";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    inspector: Some(inspect),
    overlays: Some(overlays),
    poll: Some(poll),
    ..Feature::NONE
};

/// What a tracked job does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// `dialog`: started from the Start dialog (field errors go back to it).
    Start {
        dialog: bool,
    },
    /// `global`: `--global --project` (a project that isn't open).
    Stop {
        global: bool,
    },
    StopAll {
        global: bool,
    },
    Remove,
    Dotenv,
}

/// A job this feature started, while it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Tracked {
    pub op: Op,
    pub project: PathBuf,
    /// The step's cwd (the project; the app home for a global stop-all).
    pub cwd: Option<PathBuf>,
    pub name: Option<String>,
    /// The lifecycle step's argv.
    pub args: Vec<String>,
    /// What the Start form had set.
    pub set: Set,
    /// The options a start passed, remembered once it succeeds.
    pub last: Option<LastStart>,
}

impl Default for Tracked {
    fn default() -> Self {
        Self {
            op: Op::Remove,
            project: PathBuf::new(),
            cwd: None,
            name: None,
            args: Vec::new(),
            set: Set::default(),
            last: None,
        }
    }
}

/// `local clickhouse configs --json`, read when the Start dialog opens.
#[derive(Clone, Debug, Default)]
pub struct Configs {
    pub data: Option<ServerConfigs>,
    pub error: Option<String>,
    pub read: Option<u64>,
}

/// `AppState::local_lifecycle`.
#[derive(Default)]
pub struct State {
    pub tap: tap::Tap,
    pub start: Option<start::Dialog>,
    pub dotenv: Option<dotenv::Dialog>,
    pub configs: Configs,
    pub tracked: BTreeMap<JobId, Tracked>,
    /// Per `TargetId::key()`: the options the app last started it with.
    pub last_start: BTreeMap<String, LastStart>,
    pub dotenv_done: Option<dotenv::Done>,
    /// Edit targets for a field drawn while its dialog is gone (never shown).
    pub scratch: TextEdit,
    pub scratch_combo: ComboboxState,
    pub now: f64,
}

/// What `workspace.json` keeps.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    last_start: BTreeMap<String, LastStart>,
}

/// Reads `last_start` from `workspace.json` (`persist::start`).
pub fn restore(s: &mut AppState, ws: &WorkspaceFile) {
    if let Some(v) = ws
        .extra
        .get(EXTRA_KEY)
        .and_then(|v| serde_json::from_value::<Saved>(v.clone()).ok())
    {
        s.local_lifecycle.last_start = v.last_start;
    }
}

/// Writes `last_start` into `ws.extra` (`persist::save_workspace`).
pub fn save_to(st: &State, ws: &mut WorkspaceFile) {
    let saved = Saved {
        last_start: st.last_start.clone(),
    };
    if let Ok(v) = serde_json::to_value(&saved) {
        ws.extra.insert(EXTRA_KEY.to_owned(), v);
    }
}

/// `cd <project> && clickhousectl <args>`, the home directory shortened outside the quotes.
pub fn display_in(project: &Path, args: &[String]) -> String {
    let shown = abbreviate_home(project);
    let dir = match shown.strip_prefix("~/") {
        Some(rest) => format!("~/{}", wb_chctl::invocation::shell_quote(rest)),
        None => wb_chctl::invocation::shell_quote(&shown),
    };
    format!(
        "cd {dir} && {}",
        InvocationSpec::read(args.to_vec()).display()
    )
}

/// Starts `spec` as a job this feature follows.
pub fn run(s: &mut AppState, spec: JobSpec, t: Tracked) -> JobId {
    s.local_lifecycle.tap.attach(&mut s.services);
    let id = s.jobs.runner.start(spec);
    s.local_lifecycle.tracked.insert(id, t);
    id
}

/// Reads `local clickhouse configs --json` for the Start dialog's project.
pub fn read_configs(s: &mut AppState) {
    let Some(project) = s.local_lifecycle.start.as_ref().map(|d| d.project.clone()) else {
        return;
    };
    if s.local_lifecycle.configs.read.is_some() {
        return;
    }
    let inv = Invocation::new(["local", "clickhouse", "configs"])
        .json()
        .label("Custom configs")
        .cwd(project);
    let st = &mut s.local_lifecycle;
    st.configs.read = Some(st.tap.read(inv));
    st.tap.attach(&mut s.services);
}

fn land_reads(s: &mut AppState) -> bool {
    let mut changed = false;
    for (id, r) in s.local_lifecycle.tap.reads() {
        let c = &mut s.local_lifecycle.configs;
        if c.read != Some(id) {
            continue;
        }
        c.read = None;
        match r.map(|out| wb_chctl::decode::<ServerConfigs>(&out)) {
            Ok(Ok(v)) => {
                c.data = Some(v);
                c.error = None;
            }
            Ok(Err(e)) => c.error = Some(e.to_string()),
            Err(env) => {
                c.error = Some(env.map_or_else(|| "it failed".to_owned(), |e| e.message));
            }
        }
        changed = true;
    }
    changed
}

/// The `FEATURE` poll: keep the tap on the jobs driver, land reads, follow this feature's jobs.
fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let changed = step(s, now);
    if let Some(at) = s.local_lifecycle.tap.next_release() {
        tx.wake_after(Duration::from_secs_f64((at - now).max(0.0)));
    }
    changed
}

/// One step of the poll (scenes call it after stepping the runner themselves).
pub fn step(s: &mut AppState, now: f64) -> bool {
    s.local_lifecycle.now = now;
    let mut changed = s.local_lifecycle.tap.attach(&mut s.services);
    s.local_lifecycle.tap.set_now(now);
    changed |= land_reads(s);
    changed |= start::poll_remote(s);
    changed |= follow(s);
    changed
}

fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    start_view::overlay(s, vcx);
    dotenv::overlay(s, vcx);
}

// ── following jobs ───────────────────────────────────────────────────────────

/// The toast key WB-010 gives a job, so this feature's toast replaces the generic one.
pub fn toast_key(id: JobId) -> String {
    format!("job-{}", id.0)
}

fn toast(s: &mut AppState, id: JobId, kind: ToastKind, title: String, body: Option<String>) {
    s.toasts.push(ToastSpec {
        key: toast_key(id),
        title,
        body,
        kind,
        action: None,
    });
}

fn refresh(s: &mut AppState, t: &Tracked) {
    let sched = &mut s.inventory.scheduler;
    if !t.project.as_os_str().is_empty() {
        sched.refresh_now(&RefreshKind::LocalProject(t.project.clone()));
    }
    if matches!(
        t.op,
        Op::Stop { global: true } | Op::StopAll { global: true }
    ) {
        sched.refresh_now(&RefreshKind::LocalGlobal);
    }
}

/// Settles every finished job this feature started. True when anything shown changed.
pub fn follow(s: &mut AppState) -> bool {
    let done: Vec<(JobId, JobState)> = s
        .local_lifecycle
        .tracked
        .keys()
        .filter_map(|id| {
            let j = s.jobs.runner.job(*id)?;
            j.state.is_finished().then(|| (*id, j.state.clone()))
        })
        .collect();
    // A tracked job the runner forgot (it keeps the last 20) is dropped.
    let gone: Vec<JobId> = s
        .local_lifecycle
        .tracked
        .keys()
        .filter(|id| s.jobs.runner.job(**id).is_none())
        .copied()
        .collect();
    for id in gone {
        s.local_lifecycle.tracked.remove(&id);
    }
    let changed = !done.is_empty();
    for (id, state) in done {
        if let Some(t) = s.local_lifecycle.tracked.remove(&id) {
            settle(s, id, t, &state);
        }
    }
    changed
}

fn stdout_of(s: &mut AppState, t: &Tracked) -> Option<String> {
    let tapped = s.local_lifecycle.tap.take(&t.args, t.cwd.as_ref())?;
    tapped.result.ok()
}

fn command_of(s: &mut AppState, t: &Tracked) -> Option<String> {
    let mut found = s
        .local_lifecycle
        .tap
        .take(&t.args, t.cwd.as_ref())
        .and_then(|x| x.result.err().flatten());
    if found.is_none()
        && let Some(v) = t.last.as_ref().and_then(|l| l.version.clone())
    {
        found = s
            .local_lifecycle
            .tap
            .take(&start::install_args(&v), t.cwd.as_ref())
            .and_then(|x| x.result.err().flatten());
    }
    found.and_then(|e| e.command)
}

fn settle(s: &mut AppState, id: JobId, t: Tracked, state: &JobState) {
    refresh(s, &t);
    let name = t.name.clone().unwrap_or_default();
    match state {
        JobState::Succeeded => succeeded(s, id, &t, &name),
        JobState::Failed { error, .. } => failed(s, id, &t, &name, error),
        // Unknown or cancelled: the generic toast and the Jobs tab say so.
        _ => close_dialog_of(s, id),
    }
}

fn close_dialog_of(s: &mut AppState, id: JobId) {
    let st = &mut s.local_lifecycle;
    if st.start.as_ref().is_some_and(|d| d.job == Some(id)) {
        st.start = None;
    }
    if st.dotenv.as_ref().is_some_and(|d| d.job == Some(id)) {
        st.dotenv = None;
    }
}

fn succeeded(s: &mut AppState, id: JobId, t: &Tracked, name: &str) {
    let out = stdout_of(s, t);
    close_dialog_of(s, id);
    match &t.op {
        Op::Start { .. } => {
            let started = out
                .as_deref()
                .and_then(|o| wb_chctl::decode::<ServerStart>(o).ok());
            let shown = started
                .as_ref()
                .map(|x| x.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| name.to_owned());
            let body = started.as_ref().map(|x| {
                let mut parts = Vec::new();
                if let Some(v) = &x.version {
                    parts.push(v.clone());
                }
                if let Some(p) = x.http_port {
                    parts.push(format!("HTTP {p}"));
                }
                if let Some(p) = x.tcp_port {
                    parts.push(format!("TCP {p}"));
                }
                parts.join(" · ")
            });
            if !shown.is_empty()
                && let Some(last) = t.last.clone()
            {
                let key = TargetId::LocalClickHouse {
                    project: t.project.clone(),
                    name: shown.clone(),
                }
                .key();
                s.local_lifecycle.last_start.insert(key, last);
                crate::persist::save_workspace(s);
            }
            toast(s, id, ToastKind::Success, format!("Started {shown}"), body);
        }
        Op::Stop { .. } => {
            let stop = out
                .as_deref()
                .and_then(|o| wb_chctl::decode::<ServerStop>(o).ok());
            if stop.as_ref().is_some_and(|x| x.already_stopped) {
                toast(
                    s,
                    id,
                    ToastKind::Info,
                    "Already stopped".to_owned(),
                    Some(name.to_owned()),
                );
            } else {
                toast(s, id, ToastKind::Success, format!("Stopped {name}"), None);
            }
        }
        Op::StopAll { global } => {
            let all = out
                .as_deref()
                .and_then(|o| wb_chctl::decode::<ServerStopAll>(o).ok())
                .unwrap_or_default();
            let failed: Vec<String> = all
                .failed()
                .map(|e| {
                    format!(
                        "{}: {}",
                        e.name,
                        e.error.as_deref().unwrap_or("did not stop")
                    )
                })
                .collect();
            let n = all.stopped();
            let where_ = if *global {
                "on this machine".to_owned()
            } else {
                format!("in {}", abbreviate_home(&t.project))
            };
            if failed.is_empty() {
                toast(
                    s,
                    id,
                    ToastKind::Success,
                    format!(
                        "Stopped {n} server{} {where_}",
                        if n == 1 { "" } else { "s" }
                    ),
                    None,
                );
            } else {
                let names: Vec<&str> = all.failed().map(|e| e.name.as_str()).collect();
                crate::features::jobs::mark_partly_failed(
                    s,
                    id,
                    format!(
                        "Partly failed · {} did not stop · {n} stopped",
                        names.join(", ")
                    ),
                    Some(failed.join("\n")),
                );
                toast(
                    s,
                    id,
                    ToastKind::Failure,
                    format!("Stop all {where_} partly failed"),
                    Some(failed.join("\n")),
                );
            }
        }
        Op::Remove => toast(s, id, ToastKind::Success, format!("Removed {name}"), None),
        Op::Dotenv => {
            let res = out
                .as_deref()
                .and_then(|o| wb_chctl::decode::<ServerDotenv>(o).ok());
            let Some(res) = res else {
                return;
            };
            let n = res.vars.len();
            let body = Some(format!(
                "{n} variable{} for {}",
                if n == 1 { "" } else { "s" },
                res.server
            ));
            let title = format!("Wrote {}", res.file);
            s.local_lifecycle.dotenv_done = Some(dotenv::Done {
                project: t.project.clone(),
                command: display_in(&t.project, &t.args),
                result: res,
            });
            s.shell.selection = Selection::Item {
                feature: FEATURE_ID,
                id: dotenv::DONE_ID.to_owned(),
            };
            s.shell.inspector.set_open(true);
            toast(s, id, ToastKind::Success, title, body);
        }
    }
}

fn failed(s: &mut AppState, id: JobId, t: &Tracked, name: &str, e: &JobError) {
    let verb = match t.op {
        Op::Start { .. } => Verb::Start,
        Op::Stop { .. } => Verb::Stop,
        Op::StopAll { .. } => Verb::StopAll,
        Op::Remove => Verb::Remove,
        Op::Dotenv => Verb::Dotenv,
    };
    let command = command_of(s, t);
    let key = toast_key(id);
    match errors::place(&e.code, verb, t.set) {
        Placement::Fields { fields, auto_port } => {
            let st = &mut s.local_lifecycle;
            if let Some(d) = st.start.as_mut().filter(|d| d.job == Some(id)) {
                d.job = None;
                d.land(&fields, &e.message);
                d.auto_port = auto_port;
                if fields.contains(&errors::FieldKey::Version) {
                    d.version_command = command;
                }
                if fields.contains(&errors::FieldKey::Args) {
                    d.advanced = true;
                }
                // The dialog says it; a toast would say it twice.
                s.toasts.close(&key);
            }
            // Else one-click Start, or the dialog was closed: the generic toast stands.
        }
        Placement::AlreadyRunning => {
            close_dialog_of(s, id);
            if let Some(n) = t.name.clone() {
                s.shell.selection = Selection::Item {
                    feature: crate::features::local_servers::FEATURE_ID,
                    id: TargetId::LocalClickHouse {
                        project: t.project.clone(),
                        name: n,
                    }
                    .key(),
                };
            }
            s.toasts.push(ToastSpec {
                key,
                title: format!("{name} is already running"),
                body: None,
                kind: ToastKind::Info,
                action: t
                    .name
                    .is_some()
                    .then_some(("Show it", "local.show-details")),
            });
        }
        Placement::StopFirst => toast(
            s,
            id,
            ToastKind::Failure,
            format!("Stop {name} first"),
            Some(e.message.clone()),
        ),
        Placement::NotFound => {
            close_dialog_of(s, id);
            let sched = &mut s.inventory.scheduler;
            sched.refresh_now(&RefreshKind::LocalProject(t.project.clone()));
            sched.refresh_now(&RefreshKind::LocalGlobal);
            toast(
                s,
                id,
                ToastKind::Failure,
                format!("{name} isn't there any more"),
                Some(e.message.clone()),
            );
        }
        Placement::NotRunning => {
            if let Some(d) = s
                .local_lifecycle
                .dotenv
                .as_mut()
                .filter(|d| d.job == Some(id))
            {
                d.job = None;
                d.not_running = Some(e.message.clone());
                s.toasts.close(&key);
            }
        }
        Placement::Job => close_dialog_of(s, id),
    }
}

// ── inspector ────────────────────────────────────────────────────────────────

/// The last Write .env result, and WB-012's server inspector with the config the app last
/// started it with.
fn inspect(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature == FEATURE_ID && id == dotenv::DONE_ID {
        return dotenv::inspector(s, vcx);
    }
    if *feature != crate::features::local_servers::FEATURE_ID {
        return None;
    }
    let config = s.local_lifecycle.last_start.get(id)?.config.clone()?;
    let mut ins = crate::features::local_servers::inspector::inspect(s, sel, vcx)?;
    let k = vcx.th.kit;
    ins.body = col().w_full().gap(8.0).child(ins.body).child(
        text(format!("Last started by Workbench with --config {config}"))
            .key("local_lifecycle/inspector/last-config")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap(),
    );
    Some(ins)
}

#[cfg(test)]
mod tests;
