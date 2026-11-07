//! The bottom dock (app-built: rune-kit has none): a tab row of every feature's `DockSpec`
//! items, the active item's view, and a grip on its top edge. Closed, only the row shows.

use rune::TextStyle;
use rune::{Cursor, Cx, El, Phase, col, el, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit};

use super::state::{DOCK_HEIGHT, DOCK_MAX_FRACTION, DOCK_MIN};
use crate::feature::{DockItem, DockSpec, Feature, ViewCtx};
use crate::state::AppState;

/// The tab row's height (points): all the closed dock shows.
pub const ROW_H: f32 = 32.0;
/// The grip's height along the top edge (points).
const GRIP_H: f32 = 6.0;

/// Every feature's dock items, in `FEATURES` order, with the spec that draws each.
fn items(s: &AppState, fs: &[&'static Feature]) -> Vec<(DockItem, &'static DockSpec)> {
    fs.iter()
        .filter_map(|f| f.dock.as_ref())
        .flat_map(|spec| (spec.items)(s).into_iter().map(move |i| (i, spec)))
        .collect()
}

/// The dock, `window_h` points tall at most 70 % of.
pub fn view(
    s: &AppState,
    cx: &mut Cx<AppState>,
    vcx: &mut ViewCtx<'_>,
    fs: &[&'static Feature],
    window_h: f32,
) -> El {
    let k = vcx.th.kit;
    let dock = &s.shell.dock;
    let items = items(s, fs);
    let active = dock
        .active
        .as_deref()
        .filter(|a| items.iter().any(|(i, _)| i.id == *a))
        .or_else(|| items.first().map(|(i, _)| i.id.as_str()))
        .map(str::to_owned);
    let max = (window_h * DOCK_MAX_FRACTION).max(DOCK_MIN);
    let height = if dock.open {
        dock.height.clamp(DOCK_MIN, max)
    } else {
        ROW_H
    };

    let mut tabs = row().key("shell/dock/tabs").gap(2.0).center_y();
    if items.is_empty() {
        tabs = tabs.child(
            text("No dock items")
                .key("shell/dock/none")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .px(8.0),
        );
    }
    for (item, _) in &items {
        let on = active.as_deref() == Some(item.id.as_str());
        let id = item.id.clone();
        let mut t = row()
            .key(format!("shell/dock/tab/{}", item.id))
            .role("tab")
            .label(item.title.clone())
            .focus_selected(on)
            .h(24.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .radius(k.radius.md)
            .on_press(move |s: &mut AppState| {
                s.shell.dock.active = Some(id.clone());
                s.shell.dock.open = true;
                s.shell.sync();
            })
            .child(
                text(item.title.clone())
                    .font(k.ty.small_medium)
                    .color(if on && dock.open {
                        k.c.text_strong
                    } else {
                        k.c.text_muted
                    })
                    .a11y_hidden(),
            );
        if let Some(b) = &item.badge {
            t = t.child(text(b.clone()).font(k.ty.small).color(k.c.text_faint));
        }
        t = if on && dock.open {
            t.fill(k.c.layer_02)
        } else {
            k.interactive(t)
        };
        tabs = tabs.child(t);
    }
    let toggle = IconButton::new(if dock.open {
        k.glyph.chevron_down
    } else {
        k.glyph.chevron_up
    })
    .variant(IconButtonVariant::GhostMuted)
    .control_size(ControlSize::Small)
    .label(if dock.open { "Hide dock" } else { "Show dock" })
    .shortcut("⌃`")
    .expanded(dock.open)
    .on_press(|s: &mut AppState| {
        s.shell.dock.open ^= true;
        s.shell.sync();
    })
    .build(k)
    .key("shell/dock/toggle");
    let bar = row()
        .key("shell/dock/bar")
        .w_full()
        .h(ROW_H)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .child(tabs)
        .child(el().grow(1.0))
        .child(ctrl_backtick_hint(k))
        .child(toggle);

    let content = match items
        .iter()
        .find(|(i, _)| Some(i.id.as_str()) == active.as_deref())
    {
        Some((item, spec)) => (spec.view)(s, &item.id, cx, vcx),
        None => col()
            .key("shell/dock/empty")
            .w_full()
            .h_full()
            .center()
            .child(
                text("Terminals, the command log and jobs dock here.")
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ),
    };
    let body = col()
        .key("shell/dock/body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(8.0)
        // Closed, the body takes no height at all.
        .pb(if dock.open { 8.0 } else { 0.0 })
        .clip_soft(0.0)
        .child(
            col()
                .key("shell/dock/card")
                .w_full()
                .h_full()
                .min_h(0.0)
                .fill(k.c.bg_base)
                .radius(k.radius.lg)
                .border(1.0, k.c.border_muted)
                .clip_rounded(k.radius.lg)
                .child(content),
        );

    let mut root = col()
        .key("shell/dock")
        .role("region")
        .label("Dock")
        .w_full()
        .h(height)
        .fill(k.c.bg_deep)
        .motion(k.motion.disclosure)
        .clip_soft(0.0)
        .child(bar)
        .child(body);
    if dock.open {
        let grip = el()
            .key("shell/dock/grip")
            .role("separator")
            .label("Resize dock")
            .range_value(f64::from(height), f64::from(DOCK_MIN), f64::from(max))
            .pin(Some(0.0), Some(0.0), Some(0.0), None)
            .h(GRIP_H)
            .cursor(Cursor::ResizeRow)
            .on_drag(move |s: &mut AppState, d, _| match d.phase {
                Phase::Down => d.data = height,
                Phase::Move => s.shell.dock.set_height(d.data - d.dy, max),
                Phase::Up => {
                    if d.cancelled() {
                        s.shell.dock.height = d.data;
                    } else {
                        s.shell.dock.set_height(d.data - d.dy, max);
                    }
                    s.shell.sync();
                }
            })
            .on_double_press(move |s: &mut AppState| {
                s.shell.dock.set_height(DOCK_HEIGHT, max);
                s.shell.sync();
            })
            .focusable(false);
        root = root.child(grip);
    }
    root
}

/// The dock bar's ⌃\` hint (02-ux): the two glyphs as faint text, not filled caps, so beside the
/// chevron button they read as a shortcut and not as two more buttons (FU-11 item 15). The
/// glyphs are sized as in [`ctrl_backtick_keybind`].
fn ctrl_backtick_hint(k: &Kit) -> El {
    let ctrl = TextStyle {
        size: 14.0,
        line_height: 11.0,
        ..k.ty.small_medium
    };
    let tick = TextStyle {
        size: 24.0,
        line_height: 11.0,
        ..k.ty.mono
    };
    row()
        .key("shell/dock/keybind")
        .a11y_hidden()
        .gap(1.0)
        .center_y()
        .child(text("⌃").font(ctrl).color(k.c.text_faint).offset(0.0, 1.5))
        .child(text("`").font(tick).color(k.c.text_faint).offset(0.0, 6.0))
}

/// The ⌃\` chips. rune-kit's `Keybind` draws every cap at 11 pt, where Inter's ⌃ is a small
/// caret and its backtick a speck beside the ⌘K chips; these are the same 14 pt caps with the
/// two glyphs drawn larger (the backtick in the mono face, whose grave is a real tick), so
/// they read at the ⌘K chips' size. The palette's "Toggle dock" row reuses it under its own
/// `key`.
pub fn ctrl_backtick_keybind(k: &Kit, key: &str) -> El {
    let cap = |i: usize, glyph: &'static str, font: TextStyle, dy: f32| {
        row()
            .key(format!("key{i}"))
            .min_w(14.0)
            .h(14.0)
            .px(4.0)
            .center()
            .radius(2.0)
            .fill(k.c.layer_03)
            .child(text(glyph).font(font).color(k.c.text_muted).offset(0.0, dy))
            .a11y_hidden()
    };
    let ctrl = TextStyle {
        size: 14.0,
        line_height: 11.0,
        ..k.ty.small_medium
    };
    let tick = TextStyle {
        size: 24.0,
        line_height: 11.0,
        ..k.ty.mono
    };
    row()
        .key(key.to_owned())
        .role("group")
        .label("⌃ `")
        .gap(2.0)
        .center_y()
        .child(cap(0, "⌃", ctrl, 1.5))
        .child(cap(1, "`", tick, 6.0))
}
