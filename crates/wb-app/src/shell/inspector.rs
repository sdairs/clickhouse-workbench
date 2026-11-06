//! The inspector: the first feature's `Inspector` for the selection, as title, body and the
//! CLI commands behind it, each with a copy button (02-ux: "always ending with the CLI
//! command(s) behind it and a copy button").

use rune::{El, ScrollSpec, col, el, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant};

use crate::feature::{Feature, Inspector, ViewCtx};
use crate::state::AppState;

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
        )
        .pb(super::MAIN_FRAME_INSET),
        Some(ins) => filled(ins, vcx),
    };
    col()
        .key("shell/inspector")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(super::pane_header(k, "shell/inspector/header", "Inspector"))
        .child(content)
}

fn filled(ins: Inspector, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut commands = col().key("shell/inspector/commands").w_full().gap(6.0);
    for (i, cmd) in ins.commands.iter().enumerate() {
        let copy = cmd.clone();
        let line = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .padding(8.0)
            .radius(6.0)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_muted)
            .child(
                // One line, cut at the end (the program and subcommand lead, so they stay
                // readable); the tooltip and the copy button carry the whole command.
                text(format!("$ {cmd}"))
                    .font(k.ty.mono)
                    .color(k.c.text_base)
                    .selectable(true)
                    .selection_color(k.selection())
                    .truncate()
                    .help_when_truncated(cmd.clone())
                    .grow(1.0)
                    .shrink(),
            )
            .child(
                IconButton::new(k.glyph.copy)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .label("Copy command")
                    .help("Copy command")
                    .on_press_tx(move |_: &mut AppState, tx| tx.copy(copy.clone()))
                    .build(k)
                    .key(format!("shell/inspector/command/{i}")),
            );
        commands = commands.child(line);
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
        .child(body)
}
