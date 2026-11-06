//! The window frame (WB-003, 02-ux "Window"): `SplitView` with the sidebar, toolbar, main tab
//! strip and inspector, over a full-width bottom dock. Everything inside comes from the
//! features registered in `features::FEATURES` through the `Feature` API (`feature.rs`).
//!
//! Element keys: `shell/sidebar`, `shell/sidebar/empty`, `shell/toolbar/{leading,center,trailing}`,
//! `shell/inspector-toggle`, `shell/tabs`, `shell/tab/<id>`, `shell/tab/<id>/close`,
//! `shell/main`, `shell/main/empty`, `shell/inspector`, `shell/inspector/empty`,
//! `shell/inspector/command/<i>`, `shell/dock`, `shell/dock/grip`, `shell/dock/tab/<id>`,
//! `shell/dock/body`, `shell/close-confirm`. The panes themselves are rune-kit's
//! `sidebar-pane` and `inspector-pane`.

pub mod actions;
mod dock;
mod inspector;
mod keys;
pub mod state;
mod tabs;
mod toolbar;

use rune::{Cx, El, Tx, col, text};
use rune_kit::shell::{PaneMotion, SplitView};
use rune_kit::{Sidebar, SidebarSection};

use crate::feature::{Feature, ViewCtx};
use crate::features::FEATURES;
use crate::state::AppState;
use crate::theme::{self, Theme, brand};

pub use keys::on_key;
pub use state::{ShellState, TabId};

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
    let inspector = inspector::view(s, &mut vcx, fs);
    let main = tabs::main(s, cx, &mut vcx);
    let dock = dock::view(s, cx, &mut vcx, fs, window_h);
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
        .inspector(
            &s.shell.inspector,
            |s: &mut AppState| &mut s.shell.inspector,
            inspector,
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
        .child(dock);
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
        col()
            .key("shell/sidebar/empty")
            .w_full()
            .h_full()
            .padding(16.0)
            .gap(4.0)
            .center()
            .child(
                text("Nothing here yet")
                    .font(k.ty.ui_medium)
                    .color(k.c.text_muted),
            )
            .child(
                text("Servers, services and agents appear here.")
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            )
    } else {
        sections
            .into_iter()
            .fold(Sidebar::new().label("Inventory"), Sidebar::section)
            .build(k)
    };
    col()
        .key("shell/sidebar")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(content)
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
