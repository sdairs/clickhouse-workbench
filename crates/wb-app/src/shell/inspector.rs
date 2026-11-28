//! The right-edge detail overlay panel (UX v2, `design/07-ux-v2.md` "Window"): replaces the
//! permanent right SplitView inspector column with an on-demand 320 pt overlay pinned to the
//! right edge of the workspace. Renders the first feature's `Inspector` for the selection, as
//! title, body and the CLI commands behind it, each with a copy button.

use rune::{El, ScrollSpec, TextCase, col, el, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant};

use crate::feature::{Feature, Inspector, ViewCtx};
use crate::state::AppState;

/// The right-edge detail overlay's width (points).
pub const OVERLAY_WIDTH: f32 = 320.0;

/// Mounts the right-edge detail overlay panel into `vcx.layer` when `s.shell.inspector` is open.
pub fn mount(s: &AppState, vcx: &mut ViewCtx<'_>, fs: &[&'static Feature], top: f32, bottom: f32) {
    if !s.shell.inspector.is_open() {
        return;
    }
    let k = vcx.th.kit;
    let mut panel = view(s, vcx, fs).pin(None, Some(top), Some(0.0), Some(bottom));
    for sh in k.shadow_layers(&k.elevation.overlay) {
        panel = panel.box_shadow(sh);
    }
    vcx.layer.push(panel);
}

pub fn view(s: &AppState, vcx: &mut ViewCtx<'_>, fs: &[&'static Feature]) -> El {
    let k = vcx.th.kit;
    let sel = &s.shell.selection;
    let found = fs
        .iter()
        .filter_map(|f| f.inspector)
        .find_map(|inspect| inspect(s, sel, vcx));
    let content = match found {
        None => super::empty_state(
            k,
            "shell/inspector/empty",
            "Nothing selected",
            super::empty_detail(k, "Select something to see its details."),
        ),
        Some(ins) => filled(ins, vcx),
    };
    let close = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Close details")
        .help("Close details (Esc)")
        .shortcut("Esc")
        .on_press(|s: &mut AppState| {
            s.shell.inspector.set_open(false);
            s.shell.sync();
        })
        .build(k)
        .key("shell/inspector/close");
    let header = row()
        .key("shell/inspector/header")
        .role("heading")
        .label("Details")
        .w_full()
        .h(super::PANE_HEADER_H)
        .pl(16.0)
        .pr(8.0)
        .gap(8.0)
        .center_y()
        .child(
            text("Details")
                .text_case(TextCase::Uppercase)
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
        .child(el().grow(1.0))
        .child(close);
    row()
        .key("shell/inspector")
        .role("complementary")
        .label("Details")
        .w(OVERLAY_WIDTH)
        .fill(k.c.bg_base)
        .child(el().w(1.0).h_full().fill(k.c.border_weak).a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .child(header)
                .child(el().w_full().h(1.0).fill(k.c.border_weak).a11y_hidden())
                .child(content),
        )
}

fn filled(ins: Inspector, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut commands = col().key("shell/inspector/commands").w_full().gap(6.0);
    for (i, cmd) in ins.commands.iter().enumerate() {
        commands = commands.child(super::command_card(
            k,
            cmd,
            format!("shell/inspector/command/{i}"),
        ));
    }
    let mut body = col()
        .key("shell/inspector/body")
        .w_full()
        .px(16.0)
        .pt(4.0)
        .pb(16.0)
        .gap(14.0)
        .child(
            text(ins.title)
                .key("shell/inspector/title")
                .font(k.ty.body_medium)
                .color(k.c.text_strong),
        )
        .child(ins.body);
    if !ins.commands.is_empty() {
        body = body
            .child(el().w_full().h(1.0).fill(k.c.border_muted).a11y_hidden())
            .child(
                text("Commands")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            )
            .child(commands);
    }
    col()
        .key("shell/inspector/scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        // Content cut by the dock or the window fades at the edge, so it reads as scrollable.
        .scroll_edge_fade(24.0)
        .child(body)
}
