//! The "Agent bridge" tab (kind `bridge`, key `bridge/settings`): whether the bridge is
//! listening, its socket, the connected agent sessions with their call counts and the
//! per-session "Share prod result rows" toggle, and the project's context-file switch.

use std::time::SystemTime;

use rune::{Cx, El, ScrollSpec, col, el, row, text};
use rune_kit::Switch;
use wb_bridge::SessionInfo;

use super::Status;
use crate::feature::{CloseVerdict, TabTitle, ViewCtx};
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::{self, StatusHue};

pub const KIND: &str = "bridge";

pub fn title(_: &AppState, _: TabId) -> TabTitle {
    TabTitle::new("Agent bridge")
}

pub fn save(_: &AppState, _: TabId) -> Option<serde_json::Value> {
    Some(serde_json::json!({}))
}

pub fn restore(_: &mut AppState, _: TabId, _: &serde_json::Value) -> bool {
    true
}

pub fn close(_: &mut AppState, _: TabId) -> CloseVerdict {
    CloseVerdict::Close
}

/// (hue, word, detail) for the status row.
fn status(st: &Status) -> (StatusHue, &'static str, String) {
    match st {
        Status::Off => (
            StatusHue::Stopped,
            "off",
            "The bridge starts with the window; headless runs don't serve it.".into(),
        ),
        Status::Starting => (StatusHue::Transition, "starting", String::new()),
        Status::Listening(_) => (
            StatusHue::Running,
            "listening",
            "Agents started from the dock reach it through wb-bridge-stdio.".into(),
        ),
        // Not a transition: nothing here will settle by itself (FU-05).
        Status::Conflict(_) => (
            StatusHue::Unknown,
            "owned by another instance",
            "Another ClickHouse Workbench answers on this socket, so this window runs without a bridge. Quit the other one and reopen this window to serve agents here.".into(),
        ),
        Status::Error(e) => (StatusHue::Failed, "failed", e.clone()),
    }
}

/// `HH:MM:SS` UTC of `t`.
fn clock(t: SystemTime) -> String {
    let secs = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        % 86_400;
    format!(
        "{:02}:{:02}:{:02} UTC",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

fn field(vcx: &ViewCtx<'_>, key: &str, name: &str, value: String) -> El {
    let k = vcx.th.kit;
    row()
        .key(key.to_owned())
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            text(name.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .w(120.0),
        )
        .child(
            text(value)
                .font(k.ty.mono)
                .color(k.c.text_strong)
                .truncate()
                .shrink(),
        )
}

fn section(vcx: &ViewCtx<'_>, key: &str, name: &str) -> El {
    let k = vcx.th.kit;
    col().key(key.to_owned()).w_full().gap(2.0).child(
        text(name.to_owned())
            .font(k.ty.text_xsmall_medium)
            .color(k.c.text_muted)
            .pb(4.0),
    )
}

fn session_row(vcx: &ViewCtx<'_>, s: &SessionInfo) -> El {
    let k = vcx.th.kit;
    let th = vcx.th;
    let id = s.id.clone();
    let mut detail = format!(
        "{} connection{} · {} call{}",
        s.connections,
        if s.connections == 1 { "" } else { "s" },
        s.calls,
        if s.calls == 1 { "" } else { "s" }
    );
    if let Some(t) = s.last_call {
        detail.push_str(&format!(" · last call {}", clock(t)));
    }
    let hue = if s.connections > 0 {
        StatusHue::Running
    } else {
        StatusHue::Stopped
    };
    row()
        .key(format!("bridge/session/{}", s.id))
        .role("row")
        .label(s.label.clone())
        .w_full()
        .h(44.0)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .radius(6.0)
        .fill(k.c.layer_01)
        .child(theme::status_dot(th.t, hue, false))
        .child(
            text(s.label.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_strong),
        )
        .child(
            text(detail)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .shrink(),
        )
        .child(el().grow(1.0))
        .child(
            Switch::new(s.prod_rows)
                .label("Share prod result rows")
                .on_toggle(move |st: &mut AppState| {
                    let on = !st.bridge.sessions.prod_rows(&id);
                    st.bridge.sessions.set_prod_rows(&id, on);
                })
                .build(k)
                .key(format!("bridge/prod-rows/{}", s.id)),
        )
}

pub fn view(s: &AppState, _: TabId, _: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let b = &s.bridge;
    let (hue, word, detail) = status(&b.status);
    let pulsing = matches!(b.status, Status::Starting);
    let mut page = col()
        .key("bridge/settings")
        .w_full()
        .padding(20.0)
        .gap(18.0)
        .child(
            col()
                .gap(4.0)
                .child(
                    text("Agent bridge")
                        .role("heading")
                        .level(1)
                        .font(k.ty.body_medium)
                        .color(k.c.text_strong),
                )
                .child(
                    text(
                        "Agents started from the dock read what the workbench shows (targets, the open query, \
                         schema, result summaries) over MCP, and can open tabs for you to review. They never \
                         run queries or change infrastructure through it, and never see secrets.",
                    )
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .wrap(),
                ),
        );

    let mut head = row()
        .key("bridge/status")
        .role("status")
        .label(format!("Bridge: {word}"))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(theme::status_dot(vcx.th.t, hue, pulsing))
        .child(text(word).font(k.ty.ui_medium).color(k.c.text_strong));
    // The shared error envelope: a failed start offers Retry (FU-19).
    if matches!(b.status, Status::Error(_)) {
        head = head.child(el().grow(1.0)).child(
            rune_kit::Button::new("Retry")
                .variant(rune_kit::ButtonVariant::Outline)
                .control_size(rune_kit::ControlSize::Small)
                .on_press(super::retry)
                .build(k)
                .key("bridge/retry")
                .help("Start the bridge again"),
        );
    }
    let mut status_box = col()
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(8.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(head);
    if !detail.is_empty() {
        status_box = status_box.child(
            text(detail)
                .key("bridge/status-detail")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        );
    }
    let socket = match &b.status {
        Status::Listening(p) | Status::Conflict(p) => Some(p.display().to_string()),
        _ => b.socket.as_ref().map(|p| p.display().to_string()),
    };
    if let Some(p) = socket {
        status_box = status_box.child(field(vcx, "bridge/socket", "Socket", p));
    }
    status_box = status_box.child(field(
        vcx,
        "bridge/shim",
        "Shim",
        "wb-bridge-stdio (next to the app binary)".into(),
    ));
    page = page.child(status_box);

    let sessions = b.sessions.list();
    let mut list = section(vcx, "bridge/sessions", "SESSIONS");
    if sessions.is_empty() {
        // The shell's shared empty state, at a height of its own inside the scrolling page.
        list = list.child(
            crate::shell::empty_state(
                k,
                "bridge/sessions-empty",
                "No agent sessions",
                crate::shell::empty_detail(
                    k,
                    "Agents you start from the dock appear here with their calls.",
                ),
            )
            .grow(0.0)
            .min_h(112.0),
        );
    } else {
        list = list.children(
            sessions
                .iter()
                .map(|x| session_row(vcx, x))
                .collect::<Vec<_>>(),
        );
    }
    page = page.child(list);

    let mut ctx = section(vcx, "bridge/context", "CONTEXT FILE");
    match s.projects.projects.active().map(|p| p.path.clone()) {
        Some(p) => {
            let on = b.context_file_on(&p);
            let path = p.clone();
            let file = wb_bridge::context_file::path(&p).display().to_string();
            ctx = ctx.child(
                row()
                    .w_full()
                    .gap(12.0)
                    .padding(12.0)
                    .radius(6.0)
                    .fill(k.c.layer_01)
                    .center_y()
                    .child(
                        col()
                            .gap(2.0)
                            .grow(1.0)
                            .shrink().min_w(0.0)
                            .child(text("Write agent context file").font(k.ty.ui_medium).color(k.c.text_strong))
                            .child(
                                text(format!(
                                    "For harnesses without MCP: {file} is rewritten within 2 s of a change, \
                                     with no rows and no secrets, and deleted when this is off."
                                ))
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .wrap(),
                            ),
                    )
                    .child(
                        Switch::new(on)
                            .label("Write agent context file")
                            .hide_label()
                            .on_toggle(move |st: &mut AppState| {
                                let on = !st.bridge.context_file_on(&path);
                                super::set_context_file(st, &path, on);
                            })
                            .build(k)
                            .key("bridge/context-file"),
                    ),
            );
        }
        None => {
            ctx = ctx.child(
                text("Open a project to write a context file into it.")
                    .key("bridge/context-none")
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            );
        }
    }
    if let Some(e) = &b.context_error {
        ctx = ctx.child(
            text(e.clone())
                .key("bridge/context-error")
                .role("alert")
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    page = page.child(ctx);

    col()
        .key("bridge/scroll")
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(page.max_w(960.0))
}
