//! The feature's actions, in section "Target" (WB-012's context menu, and the palette). Each
//! `enabled` reads the selected server and its status; a server a job is acting on has every
//! lifecycle action disabled.

use std::path::{Path, PathBuf};

use rune::Tx;
use wb_core::jobs::InvocationSpec;
use wb_core::{Status, Target, TargetId};

use super::{display_in, dotenv, remove, start, stop};
use crate::action::Action;
use crate::features::local_servers::actions::{SECTION, selected_server};
use crate::features::local_servers::rows;
use crate::state::AppState;

const NO_SERVER: &str = "Select a local server first";
const NO_PROJECT: &str = "Open a project first";
const BUSY: &str = "A job is running on it";

/// The project an action acts in: the selected server's, else the active project.
pub fn project_for(s: &AppState) -> Option<PathBuf> {
    selected_server(s)
        .and_then(rows::project_of)
        .map(Path::to_path_buf)
        .or_else(|| s.projects.active_path().map(Path::to_path_buf))
}

fn busy(s: &AppState, t: &Target) -> bool {
    rows::job_overlay(s, &t.id).is_some()
}

/// The selected server, if it is in `status` and no job is acting on it.
fn selected_in(s: &AppState, status: Status, wrong: &'static str) -> Result<Target, &'static str> {
    let t = selected_server(s).ok_or(NO_SERVER)?;
    if busy(s, t) {
        return Err(BUSY);
    }
    if t.status != status {
        return Err(wrong);
    }
    Ok(t.clone())
}

fn start_enabled(s: &AppState) -> Result<(), &'static str> {
    if let Some(t) = selected_server(s)
        && t.status == Status::Stopped
        && busy(s, t)
    {
        return Err(BUSY);
    }
    project_for(s).map(|_| ()).ok_or(NO_PROJECT)
}

/// The stopped server one-click Start would start.
fn one_click_target(s: &AppState) -> Option<&Target> {
    selected_server(s).filter(|t| t.status == Status::Stopped && !busy(s, t))
}

fn run_start(s: &mut AppState, _tx: &mut Tx) {
    if let Some(id) = one_click_target(s).map(|t| t.id.clone()) {
        start::one_click(s, &id);
        return;
    }
    if let Some(p) = project_for(s) {
        start::open(s, p, None);
    }
}

fn start_preview(s: &AppState) -> Option<String> {
    let t = one_click_target(s)?;
    let TargetId::LocalClickHouse { project, name } = &t.id else {
        return None;
    };
    let last = s.local_lifecycle.last_start.get(&t.id.key());
    Some(display_in(project, &start::one_click_args(name, last)))
}

/// `local.start`.
pub static START: Action = Action {
    id: "local.start",
    title: "Start",
    section: SECTION,
    keywords: &["local", "server", "clickhouse", "start", "run", "new"],
    command_preview: Some(start_preview),
    enabled: start_enabled,
    run: run_start,
    ..Action::BASE
};

/// `local.start-with-options`.
pub static START_WITH_OPTIONS: Action = Action {
    id: "local.start-with-options",
    title: "Start with options…",
    section: SECTION,
    keywords: &["local", "server", "version", "port", "config"],
    command_preview: Some(|_| Some("clickhousectl local clickhouse start [NAME] … --json".into())),
    enabled: |s| project_for(s).map(|_| ()).ok_or(NO_PROJECT),
    run: |s, _| {
        let name = selected_server(s)
            .filter(|t| t.status != Status::Running)
            .map(|t| t.display_name.clone());
        if let Some(p) = project_for(s) {
            start::open(s, p, name.as_deref());
        }
    },
    ..Action::BASE
};

fn stop_preview(s: &AppState) -> Option<String> {
    let t = selected_server(s)?;
    let TargetId::LocalClickHouse { project, name } = &t.id else {
        return None;
    };
    let global = stop::is_elsewhere(s, t).then_some(project.as_path());
    Some(display_in(project, &stop::stop_args(name, global)))
}

/// `local.stop`.
pub static STOP: Action = Action {
    id: "local.stop",
    title: "Stop",
    section: SECTION,
    keywords: &["local", "server", "stop", "shutdown"],
    command_preview: Some(stop_preview),
    enabled: |s| selected_in(s, Status::Running, "The server isn't running").map(|_| ()),
    destructive: true,
    run: |s, _| {
        if let Ok(t) = selected_in(s, Status::Running, "") {
            stop::stop(s, &t);
        }
    },
    ..Action::BASE
};

/// `local.stop-all`.
pub static STOP_ALL: Action = Action {
    id: "local.stop-all",
    title: "Stop all in project…",
    section: SECTION,
    keywords: &["local", "server", "stop", "all", "project"],
    command_preview: Some(|s| project_for(s).map(|p| display_in(&p, &stop::stop_all_args(false)))),
    enabled: |s| {
        let p = project_for(s).ok_or(NO_PROJECT)?;
        if stop::running_in(s, &p).is_empty() {
            Err("No servers are running in this project")
        } else {
            Ok(())
        }
    },
    destructive: true,
    run: |s, _| {
        if let Some(p) = project_for(s) {
            stop::stop_all(s, &p);
        }
    },
    ..Action::BASE
};

/// `local.stop-all-global`.
pub static STOP_ALL_GLOBAL: Action = Action {
    id: "local.stop-all-global",
    title: "Stop all on this machine…",
    section: SECTION,
    keywords: &["local", "server", "stop", "all", "global", "everywhere"],
    command_preview: Some(|_| Some(InvocationSpec::read(stop::stop_all_args(true)).display())),
    enabled: |s| {
        if stop::running_everywhere(s).is_empty() {
            Err("No servers are running")
        } else {
            Ok(())
        }
    },
    destructive: true,
    run: |s, _| stop::stop_all_global(s),
    ..Action::BASE
};

/// `local.remove`.
pub static REMOVE: Action = Action {
    id: "local.remove",
    title: "Remove…",
    section: SECTION,
    keywords: &["local", "server", "remove", "delete", "data"],
    command_preview: Some(|s| {
        let t = selected_server(s)?;
        let TargetId::LocalClickHouse { project, name } = &t.id else {
            return None;
        };
        Some(display_in(project, &remove::remove_args(name)))
    }),
    enabled: |s| {
        let t = selected_server(s).ok_or(NO_SERVER)?;
        match t.status {
            Status::Running | Status::Starting | Status::Stopping => Err("Stop it first"),
            _ if busy(s, t) => Err(BUSY),
            Status::Stopped => Ok(()),
            _ => Err("Its status isn't known yet"),
        }
    },
    destructive: true,
    run: |s, _| {
        if let Ok(t) = selected_in(s, Status::Stopped, "") {
            remove::remove(s, &t);
        }
    },
    ..Action::BASE
};

/// `local.dotenv`.
pub static DOTENV: Action = Action {
    id: "local.dotenv",
    title: "Write .env…",
    section: SECTION,
    keywords: &["local", "server", "env", "dotenv", "connection"],
    command_preview: Some(|s| {
        let t = selected_server(s)?;
        let TargetId::LocalClickHouse { project, name } = &t.id else {
            return None;
        };
        Some(display_in(
            project,
            &dotenv::dotenv_args(name, true, "", ""),
        ))
    }),
    enabled: |s| selected_in(s, Status::Running, "Start it first").map(|_| ()),
    run: |s, _| {
        if let Ok(t) = selected_in(s, Status::Running, "") {
            dotenv::open(s, &t.id);
        }
    },
    ..Action::BASE
};
