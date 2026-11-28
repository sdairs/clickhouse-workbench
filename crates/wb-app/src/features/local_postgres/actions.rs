//! The feature's actions, argv builders and jobs, and the Postgres row menu.
//!
//! `local_pg.start` is in section "Target", so WB-012's ClickHouse row menu (and the palette)
//! offers "Start Postgres instance…" in that project. The rest are in section [`SECTION`] and show
//! in this feature's own row menu (`local_postgres/menu`, right-click on a Postgres row), each
//! enabled by its own `enabled` reading the selected instance; a job on it disables them all.
//! Every command that names an instance passes `--version <major>` ([`stop_args`],
//! [`remove_args`], `dotenv::dotenv_args`).

use std::path::{Path, PathBuf};

use rune::{PointerPress, Tx, el};
use rune_kit::MenuItem;
use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::projects::abbreviate_home;
use wb_core::{ActionKind, Confirmation, JobSpec, Status, Target};

use super::rows::{self, name_major, selected_pg};
use super::{Op, Tracked, display_in, password};
use crate::action::Action;
use crate::actions::ACTIONS;
use crate::feature::ViewCtx;
use crate::features::env_tags::confirm::{self, ConfirmRequest};
use crate::features::local_servers::rows as ch_rows;
use crate::state::AppState;

/// This feature's own menu section.
pub const SECTION: &str = "Postgres";
/// The menu's key.
pub const MENU: &str = "local_postgres/menu";
/// A stop: `docker stop`, then the metadata.
pub const STOP_TIMEOUT_SECS: u64 = 60;
pub const STOP_ALL_TIMEOUT_SECS: u64 = 180;
pub const REMOVE_TIMEOUT_SECS: u64 = 60;

const NO_PG: &str = "Select a local Postgres instance first";
const NO_PROJECT: &str = "Open a project first";
const BUSY: &str = "A job is running on it";

/// `local postgres stop <name> --version <major> --json`.
pub fn stop_args(name: &str, major: &str) -> Vec<String> {
    [
        "local",
        "postgres",
        "stop",
        name,
        "--version",
        major,
        "--json",
    ]
    .map(String::from)
    .into()
}

/// `local postgres stop-all --json` (this project's Postgres only; ClickHouse has its own).
pub fn stop_all_args() -> Vec<String> {
    ["local", "postgres", "stop-all", "--json"]
        .map(String::from)
        .into()
}

/// `local postgres remove <name> --version <major> --json`.
pub fn remove_args(name: &str, major: &str) -> Vec<String> {
    [
        "local",
        "postgres",
        "remove",
        name,
        "--version",
        major,
        "--json",
    ]
    .map(String::from)
    .into()
}

/// What Remove's confirm says is lost.
pub const LOST: &str =
    "Removes the container and deletes its data directory. This cannot be undone.";

/// The project an action acts in: the selected instance's, else WB-013's (the selected
/// ClickHouse server's, else the active project).
pub fn project_for(s: &AppState) -> Option<PathBuf> {
    selected_pg(s)
        .and_then(ch_rows::project_of)
        .map(Path::to_path_buf)
        .or_else(|| crate::features::local_lifecycle::actions::project_for(s))
}

fn busy(s: &AppState, t: &Target) -> bool {
    ch_rows::job_overlay(s, &t.id).is_some()
}

/// The selected instance, if no job acts on it and its listed status is `status`.
pub fn selected_in(
    s: &AppState,
    status: Status,
    wrong: &'static str,
) -> Result<Target, &'static str> {
    let t = selected_pg(s).ok_or(NO_PG)?;
    if busy(s, t) {
        return Err(BUSY);
    }
    if rows::status(s, t) != status {
        return Err(wrong);
    }
    Ok(t.clone())
}

/// The running instances of `project`.
pub fn running_in<'a>(s: &'a AppState, project: &Path) -> Vec<&'a Target> {
    rows::in_project(s, project)
        .into_iter()
        .filter(|t| t.status == Status::Running)
        .collect()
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

/// A one-step job on `t`, after WB-022's confirmation at `level`.
#[allow(clippy::too_many_arguments)]
fn confirm_then(
    s: &mut AppState,
    t: &Target,
    op: Op,
    args: Vec<String>,
    level: Confirmation,
    title: String,
    body: Vec<String>,
    label: &'static str,
    timeout: u64,
) {
    let Some(project) = ch_rows::project_of(t).map(Path::to_owned) else {
        return;
    };
    let (id, display) = (t.id.clone(), t.display_name.clone());
    let (name, major) = name_major(t).unwrap_or_default();
    let shown = format!("{name} (pg{major})");
    confirm::request(
        s,
        ConfirmRequest {
            title,
            body,
            commands: vec![display_in(&project, &args)],
            confirm_label: label.to_owned(),
            ..ConfirmRequest::new(level, display, move |s, ok| {
                if !ok {
                    return;
                }
                let mut inv = InvocationSpec::mutating(args.clone()).cwd(Some(project.clone()));
                inv.timeout_secs = Some(timeout);
                let spec = one_step(format!("{label} {shown}"), label, inv, Some(id.key()));
                super::run(
                    s,
                    spec,
                    Tracked {
                        op,
                        target: Some(id),
                        name: shown,
                        cwd: project,
                        args,
                    },
                );
            })
        },
    );
}

/// Stops `t` (WB-022's `confirmation_for(Stop)`: none for an untagged local instance).
pub fn stop(s: &mut AppState, t: &Target) {
    let Some((name, major)) = name_major(t) else {
        return;
    };
    let level = s.env_tags.policy().confirmation_for(ActionKind::Stop, t);
    confirm_then(
        s,
        t,
        Op::Stop,
        stop_args(&name, &major),
        level,
        format!("Stop {name} (pg{major})?"),
        vec!["Its data stays; Start brings it back.".to_owned()],
        "Stop",
        STOP_TIMEOUT_SECS,
    );
}

/// Asks, then removes the stopped `t` and its data.
pub fn remove(s: &mut AppState, t: &Target) {
    let Some((name, major)) = name_major(t) else {
        return;
    };
    let level = s
        .env_tags
        .policy()
        .confirmation_for(ActionKind::Remove, t)
        .max(Confirmation::Simple);
    confirm_then(
        s,
        t,
        Op::Remove,
        remove_args(&name, &major),
        level,
        format!("Remove {name} (pg{major})?"),
        vec![LOST.to_owned()],
        "Remove",
        REMOVE_TIMEOUT_SECS,
    );
}

/// Asks, then stops every Postgres instance in `project`.
pub fn stop_all(s: &mut AppState, project: &Path) {
    let running = running_in(s, project);
    let n = running.len();
    let names: Vec<String> = running
        .iter()
        .filter_map(|t| name_major(t).map(|(n, m)| format!("{n} (pg{m})")))
        .collect();
    let level = running
        .iter()
        .map(|t| s.env_tags.policy().confirmation_for(ActionKind::Stop, t))
        .max()
        .unwrap_or(Confirmation::Simple)
        .max(Confirmation::Simple);
    let at = abbreviate_home(project);
    let args = stop_all_args();
    let project = project.to_owned();
    let what = if n == 1 { "instance" } else { "instances" };
    confirm::request(
        s,
        ConfirmRequest {
            title: format!("Stop {n} Postgres {what} in {at}?"),
            body: vec![
                names.join(", "),
                "Their data stays. ClickHouse servers keep running.".to_owned(),
            ],
            commands: vec![display_in(&project, &args)],
            confirm_label: "Stop all".to_owned(),
            ..ConfirmRequest::new(level, at.clone(), move |s, ok| {
                if !ok {
                    return;
                }
                let mut inv = InvocationSpec::mutating(args.clone()).cwd(Some(project.clone()));
                inv.timeout_secs = Some(STOP_ALL_TIMEOUT_SECS);
                let spec = one_step(format!("Stop all Postgres in {at}"), "Stop all", inv, None);
                super::run(
                    s,
                    spec,
                    Tracked {
                        op: Op::StopAll,
                        target: None,
                        name: at,
                        cwd: project,
                        args,
                    },
                );
            })
        },
    );
}

fn preview(s: &AppState, f: fn(&str, &str) -> Vec<String>) -> Option<String> {
    let t = selected_pg(s)?;
    let (name, major) = name_major(t)?;
    Some(display_in(ch_rows::project_of(t)?, &f(&name, &major)))
}

/// `local_pg.start`: the Start dialog for the project (a selected stopped instance prefilled,
/// which chctl resumes).
pub static START: Action = Action {
    id: "local_pg.start",
    title: "Start Postgres…",
    section: crate::features::local_servers::actions::SECTION,
    keywords: &[
        "local", "postgres", "pg", "start", "docker", "new", "instance",
    ],
    command_preview: Some(|_| {
        Some("clickhousectl local postgres start [NAME] --version 18 … --json".into())
    }),
    enabled: |s| {
        if let Some(t) = selected_pg(s)
            && busy(s, t)
        {
            return Err(BUSY);
        }
        project_for(s).map(|_| ()).ok_or(NO_PROJECT)
    },
    run: |s, _| {
        let Some(p) = project_for(s) else {
            return;
        };
        let pre = selected_pg(s)
            .filter(|t| t.status == Status::Stopped)
            .and_then(name_major);
        super::start::open(s, p);
        if let (Some((name, major)), Some(d)) = (pre, s.local_postgres.start.as_mut()) {
            d.name = rune::TextEdit::new(&name);
            d.major = super::start::MAJORS
                .iter()
                .position(|m| *m == major)
                .unwrap_or(0);
        }
    },
    ..Action::BASE
};

/// `local_pg.stop`.
pub static STOP: Action = Action {
    id: "local_pg.stop",
    title: "Stop",
    section: SECTION,
    keywords: &["local", "postgres", "pg", "stop"],
    command_preview: Some(|s| preview(s, stop_args)),
    enabled: |s| selected_in(s, Status::Running, "It isn't running").map(|_| ()),
    destructive: true,
    run: |s, _| {
        if let Ok(t) = selected_in(s, Status::Running, "") {
            stop(s, &t);
        }
    },
    ..Action::BASE
};

/// `local_pg.stop-all`.
pub static STOP_ALL: Action = Action {
    id: "local_pg.stop-all",
    title: "Stop all Postgres in project…",
    section: SECTION,
    keywords: &["local", "postgres", "pg", "stop", "all", "project"],
    command_preview: Some(|s| project_for(s).map(|p| display_in(&p, &stop_all_args()))),
    enabled: |s| {
        let p = project_for(s).ok_or(NO_PROJECT)?;
        if running_in(s, &p).is_empty() {
            Err("No Postgres instances are running in this project")
        } else {
            Ok(())
        }
    },
    destructive: true,
    run: |s, _| {
        if let Some(p) = project_for(s) {
            stop_all(s, &p);
        }
    },
    ..Action::BASE
};

/// Why Remove is off for `t`, if it is.
pub fn remove_blocked(s: &AppState, t: &Target) -> Option<&'static str> {
    match rows::status(s, t) {
        Status::Running | Status::Starting | Status::Stopping => Some("Stop it first"),
        _ if busy(s, t) => Some(BUSY),
        Status::Stopped => None,
        _ => Some("Its status isn't known yet"),
    }
}

/// `local_pg.remove`.
pub static REMOVE: Action = Action {
    id: "local_pg.remove",
    title: "Remove…",
    section: SECTION,
    keywords: &["local", "postgres", "pg", "remove", "delete", "data"],
    command_preview: Some(|s| preview(s, remove_args)),
    enabled: |s| {
        let t = selected_pg(s).ok_or(NO_PG)?;
        remove_blocked(s, t).map_or(Ok(()), Err)
    },
    destructive: true,
    run: |s, _| {
        if let Ok(t) = selected_in(s, Status::Stopped, "") {
            remove(s, &t);
        }
    },
    ..Action::BASE
};

/// `local_pg.dotenv`.
pub static DOTENV: Action = Action {
    id: "local_pg.dotenv",
    title: "Write .env…",
    section: SECTION,
    keywords: &["local", "postgres", "pg", "env", "dotenv", "connection"],
    command_preview: Some(|s| preview(s, |n, m| super::dotenv::dotenv_args(n, m, true))),
    enabled: |s| selected_in(s, Status::Running, "Start it first").map(|_| ()),
    run: |s, _| {
        if let Ok(t) = selected_in(s, Status::Running, "") {
            super::dotenv::open(s, &t.id);
        }
    },
    ..Action::BASE
};

/// `local_pg.save-password`: the resumed start's toast button.
pub static SAVE_PASSWORD: Action = Action {
    id: "local_pg.save-password",
    title: "Save Postgres password to keychain",
    section: SECTION,
    keywords: &["local", "postgres", "password", "keychain"],
    enabled: password::can_save,
    run: |s, _| password::save_resumed(s),
    ..Action::BASE
};

/// The menu's actions: Start, then this feature's section, in registry order.
pub fn menu_actions() -> impl Iterator<Item = &'static Action> {
    ACTIONS
        .iter()
        .copied()
        .filter(|a| a.id == START.id || (a.section == SECTION && a.id != SAVE_PASSWORD.id))
}

pub fn close(s: &mut AppState) {
    s.local_postgres.menu = None;
}

/// The open row menu, at the pointer (or under the row).
pub fn menu_overlay(s: &AppState, cx: &mut rune::Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    let Some(m) = &s.local_postgres.menu else {
        return;
    };
    let k = vcx.th.kit;
    let point = m.at.or_else(|| {
        [
            crate::features::sidebar_v2::projects_section::local_row_key(&m.target),
            rows::row_key(&m.target),
        ]
        .iter()
        .find_map(|key| cx.window_layout(key))
        .map(|r| PointerPress {
            x: r[0] + 12.0,
            y: r[1] + r[3],
        })
    });
    let Some(point) = point else {
        return;
    };
    let mut menu = rune_kit::context_menu(
        MENU,
        el().key(MENU)
            .role("menu")
            .label("Postgres actions")
            .size(0.0, 0.0),
        Some(point),
    )
    .on_close(close);
    for a in menu_actions() {
        let mut item = MenuItem::new(a.title);
        match (a.enabled)(s) {
            Ok(()) => {
                let run = a.run;
                item = item.on_select_tx(move |s: &mut AppState, tx: &mut Tx| {
                    close(s);
                    if (a.enabled)(s).is_ok() {
                        run(s, tx);
                    }
                });
            }
            Err(why) => item = item.disabled(true).description(why),
        }
        menu = menu.item(item);
    }
    let trigger = menu.build(k, vcx.layer);
    vcx.layer.push(trigger);
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn every_instance_command_names_its_major() {
        for a in [
            stop_args("default", "18"),
            remove_args("default", "17"),
            super::super::dotenv::dotenv_args("default", "18", true),
            super::super::dotenv::dotenv_args("default", "18", false),
        ] {
            let at = a.iter().position(|x| x == "--version").expect("--version");
            assert!(matches!(a[at + 1].as_str(), "17" | "18"), "{a:?}");
            assert_eq!(&a[..2], ["local", "postgres"]);
            assert_eq!(a.last().map(String::as_str), Some("--json"));
        }
        assert_eq!(
            stop_args("app", "18"),
            [
                "local",
                "postgres",
                "stop",
                "app",
                "--version",
                "18",
                "--json"
            ]
        );
        assert_eq!(stop_all_args(), ["local", "postgres", "stop-all", "--json"]);
    }
}
