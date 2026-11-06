//! The toolbar: every feature's `ToolbarSpec`s in their slots by `order`, plus the shell's own
//! trailing inspector toggle. No theme toggle: the app is dark-only (D-16). The centre is
//! reserved for the palette field (WB-009).

use rune::{El, row};
use rune_kit::shell::{INSPECTOR, Toolbar};
use rune_kit::{IconButton, IconButtonVariant};

use crate::feature::{Feature, ToolbarSlot, ViewCtx};
use crate::state::AppState;

fn slot(
    s: &AppState,
    vcx: &mut ViewCtx<'_>,
    fs: &[&'static Feature],
    which: ToolbarSlot,
) -> Vec<El> {
    let mut specs: Vec<_> = fs
        .iter()
        .enumerate()
        .flat_map(|(i, f)| f.toolbar.iter().map(move |t| (t.order, i, t)))
        .filter(|(_, _, t)| t.slot == which)
        .collect();
    specs.sort_by_key(|&(order, i, _)| (order, i));
    specs
        .into_iter()
        .filter_map(|(_, _, t)| (t.build)(s, vcx))
        .collect()
}

pub fn build(s: &AppState, vcx: &mut ViewCtx<'_>, fs: &[&'static Feature]) -> Toolbar {
    let k = vcx.th.kit;
    let leading = slot(s, vcx, fs, ToolbarSlot::Leading);
    let center = slot(s, vcx, fs, ToolbarSlot::Center);
    let trailing = slot(s, vcx, fs, ToolbarSlot::Trailing);
    let open = s.shell.inspector.is_open();
    let label = if open {
        "Hide inspector"
    } else {
        "Show inspector"
    };
    let toggle = IconButton::new(&INSPECTOR)
        .variant(IconButtonVariant::GhostMuted)
        .expanded(open)
        .label(label)
        .help(label)
        .shortcut("⌥⌘I")
        .on_press(|s: &mut AppState| {
            s.shell.inspector.toggle();
            s.shell.sync();
        })
        .build(k)
        .key("shell/inspector-toggle");
    let mut tb = Toolbar::new();
    if !leading.is_empty() {
        tb = tb.leading(
            row()
                .key("shell/toolbar/leading")
                .gap(8.0)
                .center_y()
                .children(leading),
        );
    }
    if !center.is_empty() {
        tb = tb.center(
            row()
                .key("shell/toolbar/center")
                .gap(8.0)
                .center_y()
                .children(center),
        );
    }
    tb.trailing(
        row()
            .key("shell/toolbar/trailing")
            .gap(4.0)
            .center_y()
            .children(trailing)
            .child(toggle),
    )
}
