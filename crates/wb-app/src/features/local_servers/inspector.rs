//! The inspector for a selected local server: name, project, status, version, PID, HTTP port and
//! URL (copy), TCP port, what persists, the action row, and the `local clickhouse list` command
//! behind it. A
//! selected "Couldn't refresh" footer shows the error envelope's `message` instead (and, for
//! `server_metadata_invalid`, its `guidance[].message` lines). Only what chctl reported is shown.

use std::path::Path;
use std::time::Duration;

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant};
use wb_core::projects::{ProjectId, abbreviate_home};
use wb_core::{Protocol, Scope, ScopeHealth, Status, Target, TargetId};

use crate::feature::{Inspector, Selection, ViewCtx};
use crate::features::env_tags::badge;
use crate::state::AppState;
use crate::theme;

use super::{FEATURE_ID, rows, sections};

/// `local clickhouse list --global --json`, as shown.
pub const GLOBAL_COMMAND: &str = "clickhousectl local clickhouse list --global --json";
/// The one error whose guidance the inspector lists: its lines say how to repair the metadata.
pub const METADATA_INVALID: &str = "server_metadata_invalid";
/// What stop/start keeps (WB-013's Remove is the only delete).
pub const PERSISTS: &str = "Data persists across stop/start; only Remove deletes it.";

/// `cd <project> && clickhousectl local clickhouse list --json`.
pub fn list_command(project: &Path) -> String {
    let shown = abbreviate_home(project);
    // `~/` stays outside the quotes, so the shell still expands it.
    let dir = match shown.strip_prefix("~/") {
        Some(rest) => format!("~/{}", wb_chctl::invocation::shell_quote(rest)),
        None => wb_chctl::invocation::shell_quote(&shown),
    };
    format!("cd {dir} && clickhousectl local clickhouse list --json")
}

/// The command behind a target's row.
pub fn command_for(t: &Target) -> Option<String> {
    rows::project_of(t).map(list_command)
}

pub fn inspect(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != FEATURE_ID {
        return None;
    }
    if let Some(part) = id.strip_prefix("stale:") {
        return stale(s, part, vcx);
    }
    let tid = TargetId::from_key(id)?;
    let t = s.inventory.store.get(&tid)?;
    Some(server(s, t, vcx))
}

/// One "Label  value" line.
fn field(vcx: &ViewCtx<'_>, key: &str, label: &str, value: El) -> El {
    let k = vcx.th.kit;
    row()
        .key(format!("local_servers/inspector/{key}"))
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

fn server(s: &AppState, t: &Target, vcx: &mut ViewCtx<'_>) -> Inspector {
    let k = vcx.th.kit;
    let overlay = rows::job_overlay(s, &t.id);
    let status = rows::row_status(t, overlay.as_ref());
    let (hue, pulse) = rows::status_hue(status);
    let mut body = col().key("local_servers/inspector").w_full().gap(8.0);
    if let Some(p) = rows::project_of(t) {
        body = body.child(field(
            vcx,
            "project",
            "Project",
            value(vcx, abbreviate_home(p)),
        ));
    }
    let word = match &overlay {
        Some(o) if !o.label.is_empty() => format!("{} · {}", rows::status_word(status), o.label),
        _ => rows::status_word(status).to_owned(),
    };
    let mut status_el = row()
        .gap(6.0)
        .center_y()
        .child(theme::status_dot(vcx.th.t, hue, pulse))
        .child(value(vcx, word));
    if let Some(b) = badge::env_badge(t.env.as_ref(), vcx.th) {
        status_el = status_el.child(b);
    }
    body = body.child(field(vcx, "status", "Status", status_el));
    if let Some(v) = &t.version {
        body = body.child(field(vcx, "version", "Version", value(vcx, v.clone())));
    }
    if let Some(pid) = t.facts.pid {
        body = body.child(field(vcx, "pid", "PID", value(vcx, pid.to_string())));
    }
    if let Some(p) = rows::port(t, Protocol::Http) {
        body = body.child(field(
            vcx,
            "http-port",
            "HTTP port",
            value(vcx, p.to_string()),
        ));
    }
    if let Some(url) = rows::http_url(t) {
        let copy = url.clone();
        let url_el = row()
            .gap(4.0)
            .center_y()
            .shrink()
            .child(
                text(url.clone())
                    .key("local_servers/inspector/url/text")
                    .font(k.ty.mono)
                    .color(k.c.text_base)
                    .selectable(true)
                    .selection_color(k.selection())
                    .truncate()
                    .help_when_truncated(url)
                    .shrink(),
            )
            .child(
                IconButton::new(k.glyph.copy)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .label("Copy HTTP URL")
                    .help("Copy HTTP URL")
                    .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(copy.clone()))
                    .build(k)
                    .key("local_servers/inspector/url/copy"),
            );
        body = body.child(field(vcx, "url", "URL", url_el));
    }
    if let Some(p) = rows::port(t, Protocol::Native) {
        body = body.child(field(
            vcx,
            "tcp-port",
            "TCP port",
            value(vcx, p.to_string()),
        ));
    }
    body = body.child(
        text(PERSISTS)
            .key("local_servers/inspector/persists")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap(),
    );
    body = body.child(actions(s, t, status, vcx));
    Inspector {
        title: t.display_name.clone(),
        body,
        commands: command_for(t).into_iter().collect(),
    }
}

/// The inspector's action row, as Postgres has it (FU-12 8): Start or Stop by state, Open query,
/// Write .env…, Remove… last, each WB-013 action disabled with its reason when it can't run.
/// The actions act on the selection, which is this server.
fn actions(s: &AppState, t: &Target, status: Status, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let running = matches!(status, Status::Running | Status::Stopping);
    let lifecycle = |id: &'static str, label: &str| -> Option<El> {
        let a = crate::action::find(id)?;
        let why = (a.enabled)(s).err();
        let mut b = Button::new(label.to_owned())
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .disabled(why.is_some())
            .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                if (a.enabled)(s).is_ok() {
                    (a.run)(s, tx);
                    tx.wake_after(Duration::ZERO);
                }
            })
            .build(k)
            .key(format!("local_servers/inspector/action/{}", a.id));
        if let Some(w) = why {
            b = b.help(w);
        }
        Some(b)
    };
    let open_id = t.id.clone();
    let open = Button::new("Open query")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .disabled(!running)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            open_query(s, &open_id);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key("local_servers/inspector/action/open-query");
    let open = if running {
        open
    } else {
        open.help("Start the server first")
    };
    let first = if running {
        lifecycle("local.stop", "Stop")
    } else {
        lifecycle("local.start", "Start")
    };
    let buttons = first
        .into_iter()
        .chain(Some(open))
        .chain(lifecycle("local.dotenv", "Write .env…"))
        .chain(lifecycle("local.remove", "Remove…"));
    crate::features::cloud_services::inspector::action_row(
        "local_servers/inspector/actions",
        buttons,
    )
}

/// A new query tab on `id`.
pub fn open_query(s: &mut AppState, id: &TargetId) {
    let tab = crate::features::query::new_tab(s);
    s.query.tab_mut(tab).target = Some(id.clone());
}

/// A selected stale footer: the last error, and the command that failed.
fn stale(s: &AppState, part: &str, vcx: &ViewCtx<'_>) -> Option<Inspector> {
    let k = vcx.th.kit;
    let (title, scope, command) = if part == "global" {
        (
            "Local · all projects".to_owned(),
            Scope::LocalGlobal,
            GLOBAL_COMMAND.to_owned(),
        )
    } else {
        let p = s.projects.projects.get(&ProjectId(part.to_owned()))?;
        (
            format!("Local · {}", p.display),
            sections::scope(&p.path),
            list_command(&p.path),
        )
    };
    let store = &s.inventory.store;
    let mut body = col().key("local_servers/inspector").w_full().gap(6.0);
    match store.health(&scope) {
        ScopeHealth::Stale { since, code } => {
            let message = store
                .last_error(&scope)
                .map_or_else(|| code.clone(), |e| e.message.clone());
            body = body.child(
                text(message)
                    .key("local_servers/inspector/error")
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .wrap(),
            );
            if code == METADATA_INVALID {
                let lines = store.last_error(&scope).map(|e| e.guidance.clone());
                for (i, g) in lines.unwrap_or_default().into_iter().enumerate() {
                    body = body.child(
                        text(g)
                            .key(format!("local_servers/inspector/guidance/{i}"))
                            .font(k.ty.ui)
                            .color(k.c.text_muted)
                            .wrap(),
                    );
                }
            }
            body = body.child(
                text(format!(
                    "Showing what it listed {} ({code}).",
                    sections::age(s.local_servers.now - since)
                ))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
            );
        }
        _ => {
            body = body.child(text("Refreshed").font(k.ty.ui).color(k.c.text_muted));
        }
    }
    Some(Inspector {
        title,
        body,
        commands: vec![command],
    })
}
