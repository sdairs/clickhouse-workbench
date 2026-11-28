//! The bottom panel (UX v2, `design/07-ux-v2.md` "Window"): no dock tabs — closed it takes
//! 0 pt (the slim status bar replaces the old tab strip); open it renders the active panel
//! (Terminal by default, or Command log / Jobs when opened from the status bar) with a top
//! resize grip and a compact close button.

use rune::TextStyle;
use rune::{Cursor, Cx, El, Phase, col, el, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit};

use super::state::{DOCK_HEIGHT, DOCK_MAX_FRACTION, DOCK_MIN};
use crate::feature::{DockItem, DockSpec, Feature, ViewCtx};
use crate::state::AppState;

/// The open panel header bar's height (points), leaving a 10 pt top clearance for the grip
/// and toasts anchored above the panel.
const HEADER_H: f32 = 36.0;
/// The grip's height along the top edge (points).
const GRIP_H: f32 = 6.0;

/// Every feature's dock items, in `FEATURES` order, with the spec that draws each.
fn items(s: &AppState, fs: &[&'static Feature]) -> Vec<(DockItem, &'static DockSpec)> {
    fs.iter()
        .filter_map(|f| f.dock.as_ref())
        .flat_map(|spec| (spec.items)(s).into_iter().map(move |i| (i, spec)))
        .collect()
}

/// The bottom panel's rendered height (`0.0` when closed).
pub fn open_height(s: &AppState, window_h: f32) -> f32 {
    if !s.shell.dock.open {
        return 0.0;
    }
    let max = (window_h * DOCK_MAX_FRACTION).max(DOCK_MIN);
    s.shell.dock.height.clamp(DOCK_MIN, max)
}

/// The bottom panel, `window_h` points tall at most 70 % of. Closed, height is `0.0`.
pub fn view(
    s: &AppState,
    cx: &mut Cx<AppState>,
    vcx: &mut ViewCtx<'_>,
    fs: &[&'static Feature],
    window_h: f32,
) -> El {
    let k = vcx.th.kit;
    let dock = &s.shell.dock;
    if !dock.open {
        return col()
            .key("shell/dock")
            .role("region")
            .label("Dock")
            .w_full()
            .h(0.0)
            .motion(k.motion.disclosure)
            .clip_soft(0.0);
    }

    let items = items(s, fs);
    let active = dock
        .active
        .as_deref()
        .filter(|a| items.iter().any(|(i, _)| i.id == *a))
        .or_else(|| {
            items
                .iter()
                .find(|(i, _)| i.id == crate::features::terminal::DOCK_ID)
                .or_else(|| items.first())
                .map(|(i, _)| i.id.as_str())
        })
        .map(str::to_owned);
    let max = (window_h * DOCK_MAX_FRACTION).max(DOCK_MIN);
    let height = dock.height.clamp(DOCK_MIN, max);

    let chosen = items
        .iter()
        .find(|(i, _)| Some(i.id.as_str()) == active.as_deref());
    let title = chosen.map_or("Terminal", |(item, _)| item.title.as_str());

    let toggle = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Hide panel")
        .help("Hide panel (⌃`)")
        .shortcut("⌃`")
        .expanded(true)
        .on_press(|s: &mut AppState| {
            s.shell.dock.open = false;
            s.shell.sync();
        })
        .build(k)
        .key("shell/dock/toggle");

    let bar = row()
        .key("shell/dock/bar")
        .w_full()
        .h(HEADER_H)
        .pt(10.0)
        .pb(2.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .child(
            text(title.to_owned())
                .key("shell/dock/title")
                .font(k.ty.small_medium)
                .color(k.c.text_strong),
        )
        .child(el().grow(1.0))
        .child(ctrl_backtick_hint(k))
        .child(toggle);

    let content = match chosen {
        Some((item, spec)) => (spec.view)(s, &item.id, cx, vcx),
        None => col()
            .key("shell/dock/empty")
            .w_full()
            .h_full()
            .center()
            .child(
                text("Terminals, the command log and jobs open here.")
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
        .pb(8.0)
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

    col()
        .key("shell/dock")
        .role("region")
        .label("Dock")
        .w_full()
        .h(height)
        .fill(k.c.bg_deep)
        .motion(k.motion.disclosure)
        .clip_soft(0.0)
        .child(el().w_full().h(1.0).fill(k.c.border_weak).a11y_hidden())
        .child(bar)
        .child(body)
        .child(grip)
}

/// The dock bar's ⌃\` hint (02-ux): faint text, not filled caps, so beside the chevron button
/// it reads as a shortcut and not as two more buttons (FU-11 item 15). Spelled "Ctrl+\`" in the
/// mono face (FU-18 25): at bar size Inter's ⌃ is a bare caret and a large grave a tilted tick.
fn ctrl_backtick_hint(k: &Kit) -> El {
    text(CTRL_BACKTICK)
        .key("shell/dock/keybind")
        .a11y_hidden()
        .font(TextStyle {
            size: 12.0,
            ..k.ty.mono
        })
        .color(k.c.text_faint)
}

/// How the dock's shortcut is written, in the bar and the palette.
pub const CTRL_BACKTICK: &str = "Ctrl+`";

/// The ⌃\` chips, as "Ctrl" and "\`" (FU-18 25): 14 pt caps like the ⌘K chips, the backtick
/// in the mono face at its own size, so neither reads as a stray caret or tick. The palette's
/// "Toggle dock" row reuses it under its own `key`.
pub fn ctrl_backtick_keybind(k: &Kit, key: &str) -> El {
    let cap = |i: usize, glyph: &'static str, font: TextStyle| {
        row()
            .key(format!("key{i}"))
            .min_w(14.0)
            .h(14.0)
            .px(4.0)
            .center()
            .radius(2.0)
            .fill(k.c.layer_03)
            .child(text(glyph).font(font).color(k.c.text_muted))
            .a11y_hidden()
    };
    let small = TextStyle {
        line_height: 11.0,
        ..k.ty.small_medium
    };
    let tick = TextStyle {
        size: 12.0,
        line_height: 11.0,
        ..k.ty.mono
    };
    row()
        .key(key.to_owned())
        .role("group")
        .label(CTRL_BACKTICK)
        .gap(2.0)
        .center_y()
        .child(cap(0, "Ctrl", small))
        .child(cap(1, "`", tick))
}
