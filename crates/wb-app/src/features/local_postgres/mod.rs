//! `local_postgres` (WB-015): chctl's Docker-backed local Postgres instances in each project's
//! Local section, after the ClickHouse rows, with start (18 or 17), stop, stop all, remove and
//! Write .env, each a WB-010 job that shows its exact clickhousectl command.
//!
//! - Rows ([`rows`]) come from WB-006's Postgres lane of `RefreshKind::LocalProject` (`local
//!   postgres list --json`, cwd = the project), merged into `Scope::LocalProject { engine:
//!   Postgres }`, and render through WB-012's `rows::BUILDERS`. Targets are
//!   `TargetId::LocalPostgres { key: "<name>-pg<major>" }`: display name `<name>`, detail
//!   `pg<major> · :<port>` running, `pg<major>` stopped.
//! - Docker down: the list exits 1 with `docker_unavailable`; the last-known rows turn Unknown
//!   ("Docker?") and one "Docker isn't running" row follows them. WB-006's scheduler backs the
//!   lane off to 30 s meanwhile and returns to 5 s after a success; ClickHouse rows are untouched.
//! - Actions ([`actions`]): `local_pg.start` (section "Target", so WB-012's ClickHouse menu offers
//!   "Start Postgres instance…" too), and in this feature's own row menu `local_pg.stop`,
//!   `local_pg.stop-all`, `local_pg.remove`, `local_pg.dotenv`, `local_pg.save-password`. Every
//!   command that names an instance passes `--version <major>`.
//! - A fresh start shows the generated password once ([`password`], WB-018's `SecretReveal`
//!   state with this feature's view: user, database, port); a resume shows a toast instead,
//!   offering "Save password to keychain" only when the keychain has none.
//! - The runner keeps no command output, so [`tap`] keeps each lifecycle command's stdout or
//!   envelope; [`follow`] settles this feature's jobs (toasts, field errors, a forced refresh).
//!
//! Keys: `local_postgres/row/<target key>` (`…/dot`, `…/env`), `local_postgres/docker/<project-id>`
//! (`…/retry`), `local_postgres/menu`, `local_postgres/start` (dialog body; `…/{name,version,tag,
//! port,user,database,wait}` field groups with `…/input` and `…/error`, `…/env/<i>`,
//! `…/env/add`, `…/resume`, `…/error`, `…/preview`, `…/running`, `…/cancel`, `…/submit`),
//! `local_postgres/password` (`…/user`, `…/database`, `…/port`, `…/value`, `…/reveal`, `…/copy`,
//! `…/keychain`, `…/saved`, `…/error`, `…/confirm`, `…/done`), `local_postgres/dotenv` (dialog
//! body; `…/file`, `…/preview`, `…/error`, `…/submit`), `local_postgres/inspector` (`…/project`,
//! `…/status`, `…/version`, `…/port`, `…/message`, `…/retry`, `…/start`, `…/stop`, `…/remove`,
//! `…/dotenv`, `…/var/<KEY>`). Stop all and Remove confirm through WB-022's `env_tags/confirm`.

pub mod actions;
pub mod dotenv;
pub mod inspector;
pub mod password;
pub mod rows;
pub mod scenes;
pub mod start;
pub mod start_view;
pub mod tap;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use rune::{Cx, PointerPress, TextEdit, Tx};
use wb_chctl::models::local_postgres::{PostgresDotenv, PostgresStart};
use wb_chctl::models::local_server_ops::{ServerStop, ServerStopAll};
use wb_core::jobs::JobError;
use wb_core::map::pg_key;
use wb_core::projects::abbreviate_home;
use wb_core::secrets::{SecretStore, store_from_env};
use wb_core::{JobId, JobSpec, JobState, RefreshKind, TargetId};

use crate::feature::{Feature, Selection, ViewCtx};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;

pub use actions::{DOTENV, REMOVE, SAVE_PASSWORD, START, STOP, STOP_ALL};

pub const FEATURE_ID: &str = "local_postgres";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    inspector: Some(inspector::inspect),
    overlays: Some(overlays),
    poll: Some(poll),
    ..Feature::NONE
};

/// chctl's codes this feature places.
pub const DOCKER_UNAVAILABLE: &str = wb_core::scheduler::DOCKER_UNAVAILABLE;
pub const CONTAINER_NAME_CONFLICT: &str = "container_name_conflict";
pub const PORT_IN_USE: &str = "port_in_use";
pub const INVALID_SERVER_NAME: &str = "invalid_server_name";
pub const SERVER_RUNNING: &str = "server_running";
pub const SERVER_NOT_FOUND: &str = "server_not_found";
pub const SERVER_NOT_RUNNING: &str = "server_not_running";

/// What a tracked job does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// `listed`: the project's `<name>-pg<major>` keys when the start was submitted; the start
    /// resumed when the name and major it printed were among them. `port_set`: the form asked
    /// for a port (`port_in_use` lands on it).
    Start {
        listed: Vec<String>,
        port_set: bool,
    },
    Stop,
    StopAll,
    Remove,
    Dotenv,
}

/// A job this feature started, while it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Tracked {
    pub op: Op,
    /// The instance (none for stop-all).
    pub target: Option<TargetId>,
    /// Its display name (or the project's, for stop-all).
    pub name: String,
    /// The step's cwd: the project.
    pub cwd: PathBuf,
    /// The lifecycle step's argv.
    pub args: Vec<String>,
}

/// The open row menu: on `target`, at the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuOpen {
    pub target: TargetId,
    pub at: Option<PointerPress>,
}

/// `AppState::local_postgres`.
#[derive(Default)]
pub struct State {
    pub tap: tap::Tap,
    pub start: Option<start::Dialog>,
    pub dotenv: Option<dotenv::Dialog>,
    pub dotenv_done: Option<dotenv::Done>,
    pub tracked: BTreeMap<JobId, Tracked>,
    pub reveal: Option<password::Reveal>,
    pub resumed: Option<password::Resumed>,
    pub menu: Option<MenuOpen>,
    /// Where passwords are saved: the keychain in a window, memory headless and in tests.
    pub secrets: Option<Arc<dyn SecretStore>>,
    /// Edit target for a field drawn while its dialog is gone (never shown).
    pub scratch: TextEdit,
    pub now: f64,
}

/// The store "Save to keychain" uses, built on first use.
pub fn secret_store(s: &mut AppState) -> Arc<dyn SecretStore> {
    s.local_postgres
        .secrets
        .get_or_insert_with(|| store_from_env(rune::is_headless() || cfg!(test)))
        .clone()
}

/// Selects `id` (a target key, or one of this feature's own ids).
pub fn select(s: &mut AppState, id: String) {
    s.shell.selection = Selection::Item {
        feature: FEATURE_ID,
        id,
    };
}

/// `cd <project> && clickhousectl <args>`, as WB-013 shows it.
pub fn display_in(project: &std::path::Path, args: &[String]) -> String {
    crate::features::local_lifecycle::display_in(project, args)
}

/// Starts `spec` as a job this feature follows.
pub fn run(s: &mut AppState, spec: JobSpec, t: Tracked) -> JobId {
    s.local_postgres.tap.attach(&mut s.services);
    let id = s.jobs.runner.start(spec);
    s.local_postgres.tracked.insert(id, t);
    id
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let changed = step(s, now);
    if changed {
        tx.wake_after(std::time::Duration::ZERO);
    }
    changed
}

/// One step of the poll (scenes and tests call it after stepping the runner themselves).
pub fn step(s: &mut AppState, now: f64) -> bool {
    s.local_postgres.now = now;
    let mut changed = s.local_postgres.tap.attach(&mut s.services);
    if let Some(r) = s.local_postgres.reveal.as_mut() {
        changed |= r.secret.poll();
    }
    changed |= password::poll_resumed(s);
    changed |= follow(s);
    if let Some(m) = &s.local_postgres.menu
        && s.inventory.store.get(&m.target).is_none()
    {
        s.local_postgres.menu = None;
        changed = true;
    }
    changed
}

fn overlays(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    actions::menu_overlay(s, cx, vcx);
    start_view::overlay(s, vcx);
    dotenv::overlay(s, vcx);
    if let Some(r) = &s.local_postgres.reveal {
        password::overlay(r, vcx);
    }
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

/// Settles every finished job this feature started. True when anything shown changed.
pub fn follow(s: &mut AppState) -> bool {
    let st = &s.local_postgres;
    let done: Vec<(JobId, JobState)> = st
        .tracked
        .keys()
        .filter_map(|id| {
            let j = s.jobs.runner.job(*id)?;
            j.state.is_finished().then(|| (*id, j.state.clone()))
        })
        .collect();
    let gone: Vec<JobId> = st
        .tracked
        .keys()
        .filter(|id| s.jobs.runner.job(**id).is_none())
        .copied()
        .collect();
    for id in gone {
        s.local_postgres.tracked.remove(&id);
    }
    let changed = !done.is_empty();
    for (id, state) in done {
        if let Some(t) = s.local_postgres.tracked.remove(&id) {
            settle(s, id, &t, &state);
        }
    }
    changed
}

fn settle(s: &mut AppState, id: JobId, t: &Tracked, state: &JobState) {
    s.inventory
        .scheduler
        .refresh_now(&RefreshKind::LocalProject(t.cwd.clone()));
    let tapped = s.local_postgres.tap.take(&t.args, Some(&t.cwd));
    match state {
        JobState::Succeeded => {
            let out = tapped.and_then(|x| x.result.ok());
            close_dialog_of(s, id);
            succeeded(s, id, t, out.as_deref());
        }
        JobState::Failed { error, .. } => failed(s, id, t, error),
        // Unknown or cancelled: the generic toast and the Jobs tab say so.
        _ => close_dialog_of(s, id),
    }
}

fn close_dialog_of(s: &mut AppState, id: JobId) {
    let st = &mut s.local_postgres;
    if st.start.as_ref().is_some_and(|d| d.job == Some(id)) {
        st.start = None;
    }
    if st.dotenv.as_ref().is_some_and(|d| d.job == Some(id)) {
        st.dotenv = None;
    }
}

/// `pg18 · :5434`.
fn started_line(major: &str, port: Option<u16>) -> String {
    match port {
        Some(p) => format!("pg{major} · :{p}"),
        None => format!("pg{major}"),
    }
}

fn succeeded(s: &mut AppState, id: JobId, t: &Tracked, out: Option<&str>) {
    match &t.op {
        Op::Start { listed, .. } => {
            let started = out.and_then(|o| wb_chctl::decode::<PostgresStart>(o).ok());
            let Some(started) = started else {
                return toast(
                    s,
                    id,
                    ToastKind::Success,
                    format!("Started {}", t.name),
                    None,
                );
            };
            let name = if started.name.is_empty() {
                t.name.clone()
            } else {
                started.name.clone()
            };
            let major = started.major();
            let target = TargetId::LocalPostgres {
                project: t.cwd.clone(),
                key: pg_key(&name, &major),
            };
            select(s, target.key());
            let line = started_line(&major, started.port);
            // Decided from what chctl printed, not the dialog's guess: a blank name may have
            // become a generated one.
            let resumed = listed.contains(&pg_key(&name, &major));
            if resumed {
                toast(
                    s,
                    id,
                    ToastKind::Success,
                    format!("Started {name}"),
                    Some(line),
                );
                password::resumed(s, id, target, name, started);
            } else {
                s.toasts.close(&toast_key(id));
                password::open(s, target, name, started);
            }
        }
        Op::Stop => {
            let stop = out.and_then(|o| wb_chctl::decode::<ServerStop>(o).ok());
            if stop.is_some_and(|x| x.already_stopped) {
                toast(
                    s,
                    id,
                    ToastKind::Info,
                    "Already stopped".to_owned(),
                    Some(t.name.clone()),
                );
            } else {
                toast(
                    s,
                    id,
                    ToastKind::Success,
                    format!("Stopped {}", t.name),
                    None,
                );
            }
        }
        Op::StopAll => {
            let all = out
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
            let at = abbreviate_home(&t.cwd);
            if failed.is_empty() {
                let what = if n == 1 { "instance" } else { "instances" };
                toast(
                    s,
                    id,
                    ToastKind::Success,
                    format!("Stopped {n} Postgres {what} in {at}"),
                    None,
                );
            } else {
                toast(
                    s,
                    id,
                    ToastKind::Failure,
                    format!("Stop all Postgres in {at} partly failed"),
                    Some(failed.join("\n")),
                );
            }
        }
        Op::Remove => toast(
            s,
            id,
            ToastKind::Success,
            format!("Removed {}", t.name),
            None,
        ),
        Op::Dotenv => {
            let Some(res) = out.and_then(|o| wb_chctl::decode::<PostgresDotenv>(o).ok()) else {
                return;
            };
            let title = format!("Wrote {}", res.file);
            let body = Some(format!("{} variables for {}", res.vars.len(), res.server));
            s.local_postgres.dotenv_done = Some(dotenv::Done {
                project: t.cwd.clone(),
                command: display_in(&t.cwd, &t.args),
                result: res,
            });
            select(s, dotenv::DONE_ID.to_owned());
            s.shell.inspector.set_open(true);
            toast(s, id, ToastKind::Success, title, body);
        }
    }
}

fn failed(s: &mut AppState, id: JobId, t: &Tracked, e: &JobError) {
    let key = toast_key(id);
    let in_dialog = s
        .local_postgres
        .start
        .as_ref()
        .is_some_and(|d| d.job == Some(id));
    let field = match (&t.op, e.code.as_str()) {
        (Op::Start { .. }, CONTAINER_NAME_CONFLICT | INVALID_SERVER_NAME) => {
            Some(start::Field::Name)
        }
        (Op::Start { port_set: true, .. }, PORT_IN_USE) => Some(start::Field::Port),
        _ => None,
    };
    match (&t.op, e.code.as_str()) {
        (Op::Start { .. }, _) if in_dialog && (field.is_some() || e.code == DOCKER_UNAVAILABLE) => {
            if let Some(d) = s.local_postgres.start.as_mut() {
                d.job = None;
                match field {
                    Some(f) => d.land(f, &e.message),
                    None => d.error = Some(e.message.clone()),
                }
            }
            // The dialog says it; a toast would say it twice.
            s.toasts.close(&key);
        }
        (Op::Start { .. }, SERVER_RUNNING) => {
            close_dialog_of(s, id);
            if let Some(tg) = &t.target {
                select(s, tg.key());
            }
            toast(
                s,
                id,
                ToastKind::Info,
                format!("{} is already running", t.name),
                None,
            );
        }
        (Op::Remove, SERVER_RUNNING) => toast(
            s,
            id,
            ToastKind::Failure,
            format!("Stop {} first", t.name),
            Some(e.message.clone()),
        ),
        (_, SERVER_NOT_FOUND) => {
            close_dialog_of(s, id);
            toast(
                s,
                id,
                ToastKind::Failure,
                format!("{} isn't there any more", t.name),
                Some(e.message.clone()),
            );
        }
        (Op::Dotenv, SERVER_NOT_RUNNING) => {
            if let Some(d) = s
                .local_postgres
                .dotenv
                .as_mut()
                .filter(|d| d.job == Some(id))
            {
                d.job = None;
                d.error = Some(e.message.clone());
                s.toasts.close(&key);
            }
        }
        // `docker_error`, `postgres_error` and the rest: the job failed, its toast and the Jobs
        // inspector show `message` verbatim.
        _ => close_dialog_of(s, id),
    }
}

#[cfg(test)]
mod tests;
