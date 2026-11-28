//! The bottom status bar (UX v2, `design/07-ux-v2.md` "Window"): live-refresh status, Command
//! log count, Jobs summary on the left; the Terminal panel toggle on the right.
//!
//! Element keys: `shell/status-bar`, `live/indicator`, `shell/status-bar/commands`,
//! `shell/status-bar/jobs`, `shell/status-bar/terminal`, `shell/status-bar/terminal/dot`.

use rune::{El, TextStyle, col, el, row, text};

use crate::feature::ViewCtx;
use crate::features::{commandlog, jobs, live, terminal};
use crate::state::AppState;
use crate::theme::{StatusHue, status_dot};

/// The status bar's height (points).
pub const HEIGHT: f32 = 26.0;

/// Renders the slim bottom status bar.
pub fn view(s: &AppState, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let live_badge = live::indicator::view(s, vcx);
    let commands = commands_button(s, vcx);
    let jobs_btn = jobs_button(s, vcx);
    let term_btn = terminal_button(s, vcx);

    col()
        .key("shell/status-bar")
        .role("status")
        .label("Status bar")
        .w_full()
        .h(HEIGHT)
        .fill(k.c.bg_deep)
        .child(el().w_full().h(1.0).fill(k.c.border_weak).a11y_hidden())
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .child(live_badge)
                .child(commands)
                .child(jobs_btn)
                .child(el().grow(1.0))
                .child(term_btn),
        )
}

fn toggle_panel(s: &mut AppState, id: &str) {
    if s.shell.dock.open && s.shell.dock.active.as_deref() == Some(id) {
        s.shell.dock.open = false;
    } else {
        s.shell.dock.active = Some(id.to_owned());
        s.shell.dock.open = true;
    }
    s.shell.sync();
}

fn commands_button(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let count = s.commandlog.log.len();
    let label = if count == 1 {
        "1 command".to_owned()
    } else {
        format!("{count} commands")
    };
    let active = s.shell.dock.open && s.shell.dock.active.as_deref() == Some(commandlog::DOCK_ID);
    let btn = row()
        .key("shell/status-bar/commands")
        .role("button")
        .label(label.clone())
        .help("Toggle Command log")
        .expanded(active)
        .h(20.0)
        .px(6.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.md)
        .on_press(|s: &mut AppState| toggle_panel(s, commandlog::DOCK_ID))
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(if active {
                    k.c.text_strong
                } else {
                    k.c.text_muted
                })
                .a11y_hidden(),
        );
    if active {
        btn.fill(k.c.layer_02)
    } else {
        k.interactive(btn)
    }
}

fn jobs_button(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let running = s.jobs.runner.running();
    let failed = jobs::failed_count(s);
    let (label, dot) = if running > 0 {
        (format!("{running} running"), Some(StatusHue::Transition))
    } else if failed > 0 {
        (format!("{failed} failed"), Some(StatusHue::Failed))
    } else {
        ("Jobs".to_owned(), None)
    };
    let active = s.shell.dock.open && s.shell.dock.active.as_deref() == Some(jobs::DOCK_ID);
    let mut btn = row()
        .key("shell/status-bar/jobs")
        .role("button")
        .label(label.clone())
        .help("Toggle Jobs")
        .expanded(active)
        .h(20.0)
        .px(6.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.md)
        .on_press(|s: &mut AppState| toggle_panel(s, jobs::DOCK_ID));
    if let Some(hue) = dot {
        btn = btn.child(status_dot(th.t, hue, false).a11y_hidden());
    }
    btn = btn.child(
        text(label)
            .font(k.ty.small_medium)
            .color(if active {
                k.c.text_strong
            } else {
                k.c.text_muted
            })
            .a11y_hidden(),
    );
    if active {
        btn.fill(k.c.layer_02)
    } else {
        k.interactive(btn)
    }
}

fn terminal_button(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let active = s.shell.dock.open
        && matches!(
            s.shell.dock.active.as_deref(),
            None | Some(terminal::DOCK_ID)
        );
    let news = s
        .terminal
        .sessions
        .iter()
        .any(|t| (t.activity || t.bell) && !(active && s.terminal.active == Some(t.id)));
    let mut btn = row()
        .key("shell/status-bar/terminal")
        .role("button")
        .label("Terminal")
        .help("Toggle Terminal (⌃`)")
        .expanded(active)
        .h(20.0)
        .px(6.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.md)
        .on_press(|s: &mut AppState| {
            let open_on_terminal = s.shell.dock.open
                && matches!(
                    s.shell.dock.active.as_deref(),
                    None | Some(terminal::DOCK_ID)
                );
            if open_on_terminal {
                s.shell.dock.open = false;
            } else {
                s.shell.dock.active = Some(terminal::DOCK_ID.to_owned());
                s.shell.dock.open = true;
            }
            s.shell.sync();
        });
    if news {
        btn = btn.child(
            el().key("shell/status-bar/terminal/dot")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(th.t.accent_glow)
                .a11y_hidden(),
        );
    }
    btn = btn
        .child(
            text("Terminal")
                .font(k.ty.small_medium)
                .color(if active {
                    k.c.text_strong
                } else {
                    k.c.text_muted
                })
                .a11y_hidden(),
        )
        .child(
            text("⌃`")
                .font(TextStyle {
                    size: 11.0,
                    ..k.ty.mono
                })
                .color(k.c.text_faint)
                .a11y_hidden(),
        );
    if active {
        btn.fill(k.c.layer_02)
    } else {
        k.interactive(btn)
    }
}
