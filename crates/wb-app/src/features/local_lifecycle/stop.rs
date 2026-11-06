//! Stop, Stop all, and Stop all on this machine.
//!
//! - **Stop** (a running row): `local clickhouse stop <name> --json`, or for a row of a project
//!   that isn't open ("Local · all projects"), `local clickhouse stop <name> --global --project
//!   <path> --json`. WB-022's `confirmation_for(Stop)` decides the confirm (none for untagged
//!   local). `already_stopped: true` is an "Already stopped" toast.
//! - **Stop all** in a project: confirm "Stop N running servers in ~/acme?" (typed when one of
//!   them is prod), then `local clickhouse stop-all --json` in the project. chctl 0.5.0 stops
//!   ClickHouse only.
//! - **Stop all on this machine**: `local clickhouse stop-all --global --json`, with a confirm
//!   that lists the projects affected.
//!
//! `stop-all` exits 0 even when an entry did not stop; such entries (`stopped: false, error`)
//! make the job "partly failed" ([`super::follow`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::projects::abbreviate_home;
use wb_core::{ActionKind, Confirmation, Engine, JobSpec, Source, Status, Target, TargetId};

use super::{Op, Tracked, display_in};
use crate::features::env_tags::confirm::{self, ConfirmRequest};
use crate::state::AppState;

/// A local stop: SIGTERM, then SIGKILL; a minute is plenty.
pub const STOP_TIMEOUT_SECS: u64 = 60;
/// `stop-all` stops servers one after another.
pub const STOP_ALL_TIMEOUT_SECS: u64 = 180;

/// `local clickhouse stop <name> [--global --project <path>] --json`.
pub fn stop_args(name: &str, global_project: Option<&Path>) -> Vec<String> {
    let mut a: Vec<String> = ["local", "clickhouse", "stop", name]
        .map(String::from)
        .into();
    if let Some(p) = global_project {
        a.extend([
            "--global".to_owned(),
            "--project".to_owned(),
            p.display().to_string(),
        ]);
    }
    a.push("--json".to_owned());
    a
}

/// `local clickhouse stop-all [--global] --json`.
pub fn stop_all_args(global: bool) -> Vec<String> {
    let mut a: Vec<String> = ["local", "clickhouse", "stop-all"].map(String::from).into();
    if global {
        a.push("--global".to_owned());
    }
    a.push("--json".to_owned());
    a
}

/// Whether a target is only known from the global list: a project that isn't open, so the stop
/// needs `--global --project`.
pub fn is_elsewhere(s: &AppState, t: &Target) -> bool {
    let Some(p) = crate::features::local_servers::rows::project_of(t) else {
        return false;
    };
    t.source == Source::LocalGlobal && s.projects.projects.by_path(p).is_none()
}

fn one_step(title: String, label: &str, inv: InvocationSpec, target: Option<String>) -> JobSpec {
    JobSpec {
        title,
        target,
        steps: vec![StepSpec::Run {
            label: label.to_owned(),
            inv,
        }],
    }
}

/// Stops `t` (after WB-022's confirmation, if its tag asks for one).
pub fn stop(s: &mut AppState, t: &Target) {
    let TargetId::LocalClickHouse { project, name } = &t.id else {
        return;
    };
    let global = is_elsewhere(s, t);
    let args = stop_args(name, global.then_some(project.as_path()));
    let level = s.env_tags.policy().confirmation_for(ActionKind::Stop, t);
    let (id, project, name, display) = (
        t.id.clone(),
        project.clone(),
        name.clone(),
        t.display_name.clone(),
    );
    let command = display_in(&project, &args);
    confirm::request(
        s,
        ConfirmRequest {
            title: format!("Stop {display}?"),
            body: vec!["Its data stays; Start brings it back.".to_owned()],
            commands: vec![command],
            confirm_label: "Stop".to_owned(),
            ..ConfirmRequest::new(level, display.clone(), move |s, ok| {
                if !ok {
                    return;
                }
                let mut inv = InvocationSpec::mutating(args.clone()).cwd(Some(project.clone()));
                inv.timeout_secs = Some(STOP_TIMEOUT_SECS);
                let spec = one_step(format!("Stop {display}"), "Stop", inv, Some(id.key()));
                super::run(
                    s,
                    spec,
                    Tracked {
                        op: Op::Stop { global },
                        cwd: Some(project.clone()),
                        project,
                        name: Some(name),
                        args,
                        ..Tracked::default()
                    },
                );
            })
        },
    );
}

/// The running local ClickHouse servers of `project`.
pub fn running_in<'a>(s: &'a AppState, project: &Path) -> Vec<&'a Target> {
    let mut v: Vec<&Target> = s
        .inventory
        .store
        .iter()
        .filter(|t| t.kind == Engine::ClickHouse && t.status == Status::Running)
        .filter(|t| crate::features::local_servers::rows::project_of(t) == Some(project))
        .collect();
    crate::features::local_servers::rows::sort(&mut v);
    v
}

/// Every running local ClickHouse server the app knows of, by project.
pub fn running_everywhere(s: &AppState) -> BTreeMap<PathBuf, Vec<&Target>> {
    let mut out: BTreeMap<PathBuf, Vec<&Target>> = BTreeMap::new();
    for t in s.inventory.store.iter() {
        if t.kind != Engine::ClickHouse
            || t.status != Status::Running
            || !matches!(t.id, TargetId::LocalClickHouse { .. })
        {
            continue;
        }
        if let Some(p) = crate::features::local_servers::rows::project_of(t) {
            let list = out.entry(p.to_owned()).or_default();
            if !list.iter().any(|x| x.id == t.id) {
                list.push(t);
            }
        }
    }
    out
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Stop all in `project`, after a confirm (typed when one of its running servers is prod).
pub fn stop_all(s: &mut AppState, project: &Path) {
    let running = running_in(s, project);
    let n = running.len();
    let level = s
        .env_tags
        .policy()
        .confirmation_for_all(ActionKind::StopAll, running.iter().copied())
        .max(Confirmation::Simple);
    let names: Vec<String> = running.iter().map(|t| t.display_name.clone()).collect();
    let at = abbreviate_home(project);
    let args = stop_all_args(false);
    let project = project.to_owned();
    let command = display_in(&project, &args);
    confirm::request(
        s,
        ConfirmRequest {
            title: format!("Stop {n} running server{} in {at}?", plural(n)),
            body: vec![
                format!("Stops {}.", names.join(", ")),
                "Their data stays; Start brings each back.".to_owned(),
            ],
            commands: vec![command],
            confirm_label: "Stop all".to_owned(),
            ..ConfirmRequest::new(level, at.clone(), move |s, ok| {
                if !ok {
                    return;
                }
                let mut inv = InvocationSpec::mutating(args.clone()).cwd(Some(project.clone()));
                inv.timeout_secs = Some(STOP_ALL_TIMEOUT_SECS);
                let spec = one_step(format!("Stop all in {at}"), "Stop all", inv, None);
                super::run(
                    s,
                    spec,
                    Tracked {
                        op: Op::StopAll { global: false },
                        cwd: Some(project.clone()),
                        project,
                        args,
                        ..Tracked::default()
                    },
                );
            })
        },
    );
}

/// Stop all on this machine, after a confirm that lists the projects affected.
pub fn stop_all_global(s: &mut AppState) {
    let everywhere = running_everywhere(s);
    let all: Vec<&Target> = everywhere.values().flatten().copied().collect();
    let level = s
        .env_tags
        .policy()
        .confirmation_for_all(ActionKind::StopAll, all.iter().copied())
        .max(Confirmation::Simple);
    let body: Vec<String> = everywhere
        .iter()
        .map(|(p, ts)| {
            let names: Vec<&str> = ts.iter().map(|t| t.display_name.as_str()).collect();
            format!("{} — {}", abbreviate_home(p), names.join(", "))
        })
        .collect();
    let args = stop_all_args(true);
    let cwd = crate::features::versions::cwd(s);
    let shown = InvocationSpec::read(args.clone()).display();
    let projects: Vec<PathBuf> = everywhere.keys().cloned().collect();
    confirm::request(
        s,
        ConfirmRequest {
            title: "Stop all running servers on this machine?".to_owned(),
            body,
            commands: vec![shown],
            confirm_label: "Stop all".to_owned(),
            ..ConfirmRequest::new(level, "all", move |s, ok| {
                if !ok {
                    return;
                }
                let mut inv = InvocationSpec::mutating(args.clone()).cwd(cwd.clone());
                inv.timeout_secs = Some(STOP_ALL_TIMEOUT_SECS);
                let spec = one_step(
                    "Stop all servers on this machine".to_owned(),
                    "Stop all",
                    inv,
                    None,
                );
                let project = projects.first().cloned().unwrap_or_default();
                super::run(
                    s,
                    spec,
                    Tracked {
                        op: Op::StopAll { global: true },
                        project,
                        cwd,
                        args,
                        ..Tracked::default()
                    },
                );
            })
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_from_all_projects_names_its_project() {
        assert_eq!(
            stop_args("billing", Some(Path::new("/fixture/billing"))),
            [
                "local",
                "clickhouse",
                "stop",
                "billing",
                "--global",
                "--project",
                "/fixture/billing",
                "--json"
            ]
        );
        assert_eq!(
            stop_args("default", None),
            ["local", "clickhouse", "stop", "default", "--json"]
        );
        assert_eq!(
            stop_all_args(false),
            ["local", "clickhouse", "stop-all", "--json"]
        );
        assert_eq!(
            stop_all_args(true),
            ["local", "clickhouse", "stop-all", "--global", "--json"]
        );
    }
}
