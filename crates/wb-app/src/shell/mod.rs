//! The window frame (WB-003, UX v2 `07-ux-v2.md` "Window"): `SplitView` with the sidebar,
//! toolbar, and main tab strip over an on-demand bottom panel and slim status bar, plus a
//! right-edge detail overlay panel for selections. Everything inside comes from the features
//! registered in `features::FEATURES` through the `Feature` API (`feature.rs`).
//!
//! Element keys: `shell/sidebar`, `shell/sidebar/empty`, `shell/toolbar/{leading,center,trailing}`,
//! `shell/inspector-toggle`, `shell/tabs`, `shell/tab/<id>`, `shell/tab/<id>/close`,
//! `shell/main`, `shell/main/empty`, `shell/inspector`, `shell/inspector/close`,
//! `shell/inspector/empty`, `shell/inspector/command/<i>`, `shell/dock`, `shell/dock/grip`,
//! `shell/dock/toggle`, `shell/dock/body`, `shell/status-bar`, `shell/status-bar/{commands,jobs,terminal}`,
//! `shell/close-confirm`. The sidebar pane itself is rune-kit's `sidebar-pane`.

pub mod actions;
mod dock;
mod inspector;
mod keys;
pub mod state;
mod status_bar;
mod tabs;
mod toolbar;

use rune::{Align, Cx, El, TextCase, Tx, col, row, text};
use rune_kit::shell::{PaneMotion, SplitView};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Sidebar, SidebarSection};

use crate::feature::{Feature, ViewCtx};
use crate::features::FEATURES;
use crate::state::AppState;
use crate::theme::{self, Theme, brand};

pub use dock::ctrl_backtick_keybind;
pub use keys::on_key;
pub use state::{ShellState, TabId};
pub use status_bar::HEIGHT as STATUS_BAR_HEIGHT;

/// The window's root view: the shell over every registered feature.
pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    view_with(s, cx, FEATURES)
}

/// [`view`] over the features `fs` (tests pass their own list).
pub fn view_with(s: &AppState, cx: &mut Cx<AppState>, fs: &[&'static Feature]) -> El {
    let th = theme::theme();
    let k = th.kit;
    // Last frame's window height bounds the dock; the first frame has none yet.
    let window_h = cx.layout("app").map_or(800.0, |r| r[3]);
    let mut layer = Vec::new();
    let mut vcx = ViewCtx {
        th: &th,
        layer: &mut layer,
    };
    let sidebar = sidebar(s, &mut vcx, fs);
    let toolbar = toolbar::build(s, &mut vcx, fs);
    let main = tabs::main(s, cx, &mut vcx);
    let dock = dock::view(s, cx, &mut vcx, fs, window_h);
    let status_bar = status_bar::view(s, &mut vcx);
    // UX v2 right-edge detail overlay: pinned below the toolbar and above the open dock / status bar,
    // mounted before modals, palette and toasts so those always layer above it.
    let top = cx
        .layout("sidebar-pane")
        .or_else(|| cx.layout("shell/workspace"))
        .or_else(|| cx.layout("shell/main"))
        .map_or(44.0, |r| r[1]);
    let bottom = status_bar::HEIGHT + dock::open_height(s, window_h);
    inspector::mount(s, &mut vcx, fs, top, bottom);
    tabs::confirm_dialog(s, &mut vcx);
    for f in fs {
        if let Some(overlays) = f.overlays {
            overlays(s, cx, &mut vcx);
        }
    }
    let split = SplitView::new(main)
        .sidebar(
            &s.shell.sidebar,
            |s: &mut AppState| &mut s.shell.sidebar,
            sidebar,
        )
        .toolbar(toolbar)
        .titlebar_inset(cx.titlebar_inset())
        .pane_motion(PaneMotion::new())
        .reduced_motion(cx.is_reduced_motion())
        .build(k);
    let body = col()
        .key("app")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(
            col()
                .key("shell/frame")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .fill(k.c.bg_deep)
                .child(split),
        )
        .child(dock)
        .child(status_bar);
    rune_kit::root(body, layer)
}

/// The root `poll`: every feature's, ORed, then the shell's change counter. False when
/// nothing changed (WB-052).
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    poll_with(s, now, tx, FEATURES)
}

pub fn poll_with(s: &mut AppState, now: f64, tx: &mut Tx, fs: &[&'static Feature]) -> bool {
    let mut changed = false;
    for f in fs {
        if let Some(poll) = f.poll {
            changed |= poll(s, now, tx);
        }
    }
    changed |= s.shell.sync_selection();
    // `generation` isn't drawn, so moving it doesn't ask for a frame.
    s.shell.sync();
    changed
}

/// The sidebar: every feature's sections, by `SidebarSpec::order` (then `FEATURES` order).
fn sidebar(s: &AppState, vcx: &mut ViewCtx<'_>, fs: &[&'static Feature]) -> El {
    let k = vcx.th.kit;
    let mut specs: Vec<_> = fs
        .iter()
        .enumerate()
        .filter_map(|(i, f)| f.sidebar.as_ref().map(|sp| (sp.order, i, sp.sections)))
        .collect();
    specs.sort_by_key(|&(order, i, _)| (order, i));
    let sections: Vec<SidebarSection> = specs
        .into_iter()
        .flat_map(|(_, _, build)| build(s, vcx))
        .collect();
    let content = if sections.is_empty() {
        empty_state(
            k,
            "shell/sidebar/empty",
            "Nothing here yet",
            empty_detail(k, "Targets and agents appear here."),
        )
        .pb(MAIN_FRAME_INSET)
    } else {
        col().w_full().grow(1.0).min_h(0.0).child(
            sections
                .into_iter()
                .fold(Sidebar::new().label("Workspace"), Sidebar::section)
                .build(k),
        )
    };
    col()
        .key("shell/sidebar")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(pane_header(k, "shell/sidebar/header", "Workspace"))
        .child(content)
}

/// The band above a pane's body: the sidebar's and inspector's titles, and the main pane's
/// tab strip, are all this tall, so the panes' bodies (and their empty states) start level.
pub const PANE_HEADER_H: f32 = 36.0;

/// `SplitView`'s default `frame_inset`: the main card stops this far above the dock while the
/// side panes run down to it, so a side pane's empty state lifts by it to centre level with
/// the main pane's.
pub const MAIN_FRAME_INSET: f32 = 8.0;

/// A side pane's title, in one style for the sidebar and inspector (02-ux: "INVENTORY",
/// "INSPECTOR"): uppercase, extra-small medium, muted, 16 pt in, [`PANE_HEADER_H`] tall.
fn pane_header(k: &rune_kit::Kit, key: &'static str, title: &str) -> El {
    row()
        .key(key)
        .role("heading")
        .label(title.to_owned())
        .w_full()
        .h(PANE_HEADER_H)
        .px(16.0)
        .center_y()
        .child(
            text(title.to_owned())
                .text_case(TextCase::Uppercase)
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
}

/// The shell's one empty state (sidebar, main pane, inspector): a strong title over a muted
/// detail line, centred in the pane body below its header band, so every pane's empty state
/// sits at the same height.
pub fn empty_state(k: &rune_kit::Kit, key: &str, title: &str, detail: El) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .center()
        .gap(8.0)
        .child(
            text(title.to_owned())
                .font(k.ty.body_medium)
                .color(k.c.text_strong),
        )
        .child(detail)
}

/// [`empty_state`]'s detail line as plain text.
pub fn empty_detail(k: &rune_kit::Kit, line: &str) -> El {
    text(line.to_owned())
        .font(k.ty.ui)
        .color(k.c.text_muted)
        .wrap()
        .align(Align::Center)
}

/// The shell's one command card (the inspector's Commands, popovers, confirm dialogs): `$ cmd`
/// on one line in mono, cut with "…" at the end (the program and subcommand lead), the whole
/// command in the tooltip, and a copy icon keyed `copy_key` that copies all of it.
///
/// A `cd <dir> && <cmd>` command shows only `$ <cmd>`, so `clickhousectl` leads instead of the
/// directory (FU-05); the card stays one line, and the tooltip and the copy are the whole line.
pub fn command_card(k: &rune_kit::Kit, cmd: &str, copy_key: impl Into<String>) -> El {
    let copy = cmd.to_owned();
    let shown = cmd
        .strip_prefix("cd ")
        .and_then(|r| r.split_once(" && "))
        .map_or(cmd, |(_, rest)| rest);
    let line = text(format!("$ {shown}"))
        .font(k.ty.mono)
        .color(k.c.text_base)
        .selectable(true)
        .selection_color(k.selection())
        .truncate()
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    // The directory is hidden, so the full command is always in the tooltip.
    let line = if shown.len() == cmd.len() {
        line.help_when_truncated(cmd.to_owned())
    } else {
        line.help(cmd.to_owned())
    };
    row()
        .w_full()
        .gap(6.0)
        .center_y()
        .padding(8.0)
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(line)
        .child(
            IconButton::new(k.glyph.copy)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Copy command")
                .help("Copy command")
                .on_press_tx(move |_: &mut AppState, tx| tx.copy(copy.clone()))
                .build(k)
                .key(copy_key.into()),
        )
}

/// `s` with a word joiner (U+2060) after every `/` and `-`, so a path or a flag such as
/// `--tcp-port` never breaks across lines inside itself.
pub fn no_break(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        out.push(c);
        if c == '/' || c == '-' {
            out.push('\u{2060}');
        }
    }
    out
}

/// The one "Couldn't refresh" sidebar row (local servers, Cloud services; FU-05): a red ✕, the
/// title over its age, two lines so neither is cut beside the trailing buttons. Callers add the
/// buttons, selection and keys, then pass it through [`sidebar_row`].
pub fn refresh_failed_row(th: &Theme, age: &str) -> rune_kit::SidebarRow {
    rune_kit::SidebarRow::new("Couldn't refresh")
        .height(45.0)
        .subtitle(age.to_owned())
        .avatar(theme::status_dot(th.t, theme::StatusHue::Failed, false))
}

/// A built `SidebarRow` with the theme's selected-row look (the theme gallery's selection):
/// features pass every row through it so selection reads the same in every section.
pub fn sidebar_row(th: &Theme, row: El, selected: bool) -> El {
    if selected {
        row.fill(brand::PRIMARY_800)
            .border(1.0, th.kit.c.border_focus)
    } else {
        row
    }
}

#[cfg(test)]
mod tests;
