//! The inspector for a selected Postgres instance (project, status, version, port, and Start,
//! Stop, Write .env, Remove buttons), the Docker row (chctl's `message`, which names the cause
//! and the platform fix, and Retry), and the last Write .env result (vars, password masked).

use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_core::projects::abbreviate_home;
use wb_core::{Protocol, RefreshKind, Status, Target, TargetId};

use super::actions;
use super::rows::{self, name_major};
use super::{FEATURE_ID, dotenv};
use crate::action::Action;
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::features::local_servers::rows as ch_rows;
use crate::state::AppState;
use crate::theme;

const KEY: &str = "local_postgres/inspector";

/// `cd <project> && clickhousectl local postgres list --json`.
pub fn list_command(project: &Path) -> String {
    super::display_in(
        project,
        &["local", "postgres", "list", "--json"].map(String::from),
    )
}

pub fn inspect(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != FEATURE_ID {
        return None;
    }
    if id == dotenv::DONE_ID {
        return done(s, vcx);
    }
    if let Some(pid) = id.strip_prefix("docker:") {
        return docker(s, pid, vcx);
    }
    let t = s.inventory.store.get(&TargetId::from_key(id)?)?;
    Some(instance(s, t, vcx))
}

fn field(vcx: &ViewCtx<'_>, part: &str, label: &str, value: El) -> El {
    let k = vcx.th.kit;
    row()
        .key(format!("{KEY}/{part}"))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(label.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .w(72.0),
        )
        .child(value)
}

fn value(vcx: &ViewCtx<'_>, v: impl Into<String>) -> El {
    let k = vcx.th.kit;
    text(v.into())
        .font(k.ty.ui)
        .color(k.c.text_base)
        .selectable(true)
        .selection_color(k.selection())
        .truncate()
        .shrink()
}

/// A button running `a`, disabled with its reason (or `why`) when it can't run.
fn button(s: &AppState, vcx: &ViewCtx<'_>, part: &str, label: &str, a: &'static Action) -> El {
    let k = vcx.th.kit;
    let why = (a.enabled)(s).err();
    let mut b = Button::new(label.to_owned())
        .variant(if a.destructive {
            ButtonVariant::Outline
        } else {
            ButtonVariant::Neutral
        })
        .control_size(ControlSize::Small)
        .disabled(why.is_some())
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            if (a.enabled)(s).is_ok() {
                (a.run)(s, tx);
                tx.wake_after(Duration::ZERO);
            }
        })
        .build(k)
        .key(format!("{KEY}/{part}"));
    if let Some(w) = why {
        b = b.help(w);
    }
    b
}

fn instance(s: &AppState, t: &Target, vcx: &mut ViewCtx<'_>) -> Inspector {
    let st = rows::status(s, t);
    let (hue, pulse) = ch_rows::status_hue(st);
    let project = ch_rows::project_of(t)
        .map(Path::to_owned)
        .unwrap_or_default();
    let down = rows::docker_down(s, &project);
    let word = if down && st == Status::Unknown {
        rows::DOCKER_REASON.to_owned()
    } else {
        ch_rows::status_word(st).to_owned()
    };
    let (_, major) = name_major(t).unwrap_or_default();
    let mut body = col()
        .key(KEY)
        .w_full()
        .gap(8.0)
        .child(field(
            vcx,
            "project",
            "Project",
            value(vcx, abbreviate_home(&project)),
        ))
        .child(field(
            vcx,
            "status",
            "Status",
            row()
                .gap(6.0)
                .center_y()
                .child(theme::status_dot(vcx.th.t, hue, pulse))
                .child(value(vcx, word)),
        ))
        .child(field(
            vcx,
            "version",
            "Version",
            value(
                vcx,
                t.version
                    .as_deref()
                    .map_or_else(|| major.clone(), str::to_owned),
            ),
        ));
    if let Some(p) = ch_rows::port(t, Protocol::Postgres) {
        body = body.child(field(
            vcx,
            "port",
            "Port",
            value(vcx, format!("localhost:{p}")),
        ));
    }
    let k = vcx.th.kit;
    body = body.child(
        text("Data persists across stop/start; only Remove deletes it.")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap(),
    );
    let mut buttons = row().w_full().gap(6.0).flex_wrap();
    buttons = if st == Status::Running {
        buttons
            .child(button(s, vcx, "stop", "Stop", &actions::STOP))
            .child(button(s, vcx, "dotenv", "Write .env…", &actions::DOTENV))
    } else {
        buttons.child(button(s, vcx, "start", "Start…", &actions::START))
    };
    // Remove stays visible on a running instance, disabled with "Stop it first".
    let remove = button(s, vcx, "remove", "Remove…", &actions::REMOVE);
    body = body.child(buttons.child(remove));
    // A disabled Remove… says why on screen, not only in its tooltip (FU-12 10).
    if let Err(why) = (actions::REMOVE.enabled)(s) {
        body = body.child(
            text(format!("Remove: {why}"))
                .key(format!("{KEY}/remove-why"))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
        );
    }
    let (name, _) = name_major(t).unwrap_or_default();
    let mut commands = vec![list_command(&project)];
    commands.push(super::display_in(
        &project,
        &if st == Status::Running {
            actions::stop_args(&name, &major)
        } else {
            actions::remove_args(&name, &major)
        },
    ));
    Inspector {
        title: format!("{} · pg{major}", t.display_name),
        body,
        commands,
    }
}

fn project_by_id(s: &AppState, pid: &str) -> Option<PathBuf> {
    s.projects
        .projects
        .open_projects()
        .iter()
        .find(|p| p.id.to_string() == pid)
        .map(|p| p.path.clone())
}

/// chctl's `docker_unavailable` message as paragraphs: its first line cut to the innermost
/// cause ("Docker is not available: … : the socket was not found." → "The socket was not
/// found."), then each guidance line.
pub fn docker_paragraphs(message: &str) -> Vec<String> {
    let mut lines = message.lines().map(str::trim).filter(|l| !l.is_empty());
    let mut out = Vec::new();
    if let Some(first) = lines.next() {
        let cause = first.rsplit(": ").next().unwrap_or(first).trim();
        let mut c = cause.chars();
        out.push(match c.next() {
            Some(h) => h.to_uppercase().chain(c).collect(),
            None => first.to_owned(),
        });
    }
    out.extend(lines.map(str::to_owned));
    out
}

fn docker(s: &AppState, pid: &str, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let project = project_by_id(s, pid)?;
    let k = vcx.th.kit;
    let message = s
        .inventory
        .store
        .last_error(&rows::scope(&project))
        .map_or_else(|| "Docker isn't running.".to_owned(), |e| e.message.clone());
    let retry_kind = RefreshKind::LocalProject(project.clone());
    let body = col()
        .key(KEY)
        .w_full()
        .gap(10.0)
        .child(
            text("Postgres instances run in Docker, and clickhousectl can't reach it. ClickHouse servers are not affected.")
                .font(k.ty.ui)
                .color(k.c.text_base)
                .wrap(),
        )
        .child(
            // One paragraph per line, the innermost cause only, `code` in mono (FU-12 10).
            col()
                .key(format!("{KEY}/message"))
                .role("group")
                .label(message.clone())
                .w_full()
                .gap(8.0)
                .children(docker_paragraphs(&message).into_iter().map(|p| {
                    crate::features::cloud_postgres::page::code_text(&p)
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .selectable(true)
                        .selection_color(k.selection())
                        .wrap()
                        .a11y_hidden()
                })),
        )
        .child(
            row().w_full().child(
                Button::new("Retry")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                        s.inventory.scheduler.refresh_now(&retry_kind);
                        tx.wake_after(Duration::ZERO);
                    })
                    .build(k)
                    .key(format!("{KEY}/retry")),
            ),
        );
    Some(Inspector {
        title: "Docker isn't running".to_owned(),
        body,
        commands: vec![list_command(&project)],
    })
}

fn done(s: &AppState, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let d = s.local_postgres.dotenv_done.as_ref()?;
    let k = vcx.th.kit;
    let mut body = col().key(KEY).w_full().gap(8.0).child(field(
        vcx,
        "file",
        "File",
        value(
            vcx,
            format!("{}/{}", abbreviate_home(&d.project), d.result.file),
        ),
    ));
    for v in &d.result.vars {
        let shown = dotenv::shown_value(&d.result, &v.key, &v.value);
        body = body.child(
            row()
                .key(format!("{KEY}/var/{}", v.key))
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .child(text(v.key.clone()).font(k.ty.mono).color(k.c.text_muted))
                .child(value(vcx, shown)),
        );
    }
    Some(Inspector {
        title: format!("Wrote {}", d.result.file),
        body,
        commands: vec![d.command.clone()],
    })
}
