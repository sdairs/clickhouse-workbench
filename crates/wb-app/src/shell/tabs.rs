//! The main pane: the tab strip (app-built: rune-kit has none), the active tab's view, the
//! empty state, and closing tabs with `shell/close-confirm`.

use rune::{Cx, El, Phase, PointerButton, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, Keybind, Spinner,
};

use super::state::{CloseConfirm, Tab, TabId};
use crate::feature::{CloseVerdict, TabTitle, ViewCtx, tab_spec};
use crate::state::AppState;
use crate::theme;

/// The strip's height (points).
const STRIP_H: f32 = super::PANE_HEADER_H;
/// Points between tabs, which a drag counts with the tab's width as one step.
const TAB_GAP: f32 = 2.0;

/// Asks the tab's feature whether it may close: closes it, or opens `shell/close-confirm`.
pub fn request_close(s: &mut AppState, id: TabId) {
    let Some(tab) = s.shell.tabs.get(id).copied() else {
        return;
    };
    let verdict = tab_spec(tab.kind).map_or(CloseVerdict::Close, |spec| (spec.close)(s, id));
    match verdict {
        CloseVerdict::Close => close_now(s, id),
        CloseVerdict::Confirm(message) => s.shell.confirm = Some(CloseConfirm { tab: id, message }),
    }
}

/// Removes the tab without asking (the feature already agreed, or the person confirmed).
pub fn close_now(s: &mut AppState, id: TabId) {
    s.shell.tabs.close(id);
    if s.shell.confirm.as_ref().is_some_and(|c| c.tab == id) {
        s.shell.confirm = None;
    }
    s.shell.sync();
}

/// The main pane: the strip over the active tab, or the empty state.
pub fn main(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let tabs = &s.shell.tabs;
    let Some(active) = tabs.active().and_then(|id| tabs.get(id)).copied() else {
        return col().key("shell/main").w_full().h_full().child(empty(vcx));
    };
    let page = match tab_spec(active.kind) {
        Some(spec) => (spec.view)(s, active.id, cx, vcx),
        None => text(format!("No view for “{}”", active.kind))
            .font(k.ty.ui)
            .color(k.c.text_muted),
    };
    col()
        .key("shell/workspace")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(strip(s, vcx))
        .child(el().w_full().h(1.0).fill(k.c.border_muted).a11y_hidden())
        .child(
            col().key("shell/main").w_full().grow(1.0).min_h(0.0).child(
                col()
                    .key(format!("shell/page/{}", active.id.key()))
                    .w_full()
                    .h_full()
                    .min_h(0.0)
                    .child(page),
            ),
        )
}

fn empty(vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let hint = row()
        .gap(6.0)
        .center_y()
        .child(
            text("Open something from the sidebar or press")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        )
        .child(Keybind::new(&["⌘", "K"]).build(k));
    // The strip's band stays empty, so the state centres below it as the side panes' do.
    col()
        .w_full()
        .h_full()
        .pt(super::PANE_HEADER_H)
        .child(super::empty_state(
            k,
            "shell/main/empty",
            "Nothing open",
            hint,
        ))
}

/// The tab strip: a sideways-scrolling row of tabs (`shell/tabs`).
fn strip(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let n = s.shell.tabs.len();
    let tabs = s
        .shell
        .tabs
        .iter()
        .enumerate()
        .map(|(i, t)| tab(s, t, i, n, vcx));
    el().key("shell/tabs")
        .w_full()
        .h(STRIP_H)
        .scroll_x()
        .scroll_edge_fade(16.0)
        .child(
            row()
                .key("shell/tabs/row")
                .role("tablist")
                .label("Tabs")
                .h(STRIP_H)
                .px(6.0)
                .gap(TAB_GAP)
                .focus_group()
                .children(tabs),
        )
}

fn tab(s: &AppState, t: &Tab, index: usize, count: usize, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let id = t.id;
    let active = s.shell.tabs.active() == Some(id);
    let title = tab_spec(t.kind).map_or_else(|| TabTitle::new(t.kind), |spec| (spec.title)(s, id));
    let key = format!("shell/tab/{}", id.key());
    let ink = if active {
        k.c.text_strong
    } else {
        k.c.text_muted
    };
    let mut r = row()
        .key(key.clone())
        .role("tab")
        .label(title.text.clone())
        .focus_selected(active)
        .h(STRIP_H)
        .pl(12.0)
        .pr(6.0)
        .gap(6.0)
        .center_y()
        .hover_group()
        .pointer_buttons([PointerButton::Middle])
        .on_press_tx(move |s: &mut AppState, tx| {
            if tx.button() == PointerButton::Middle {
                request_close(s, id);
            } else {
                s.shell.tabs.activate(id);
                s.shell.sync();
            }
        })
        .on_drag(move |s: &mut AppState, d, tx| {
            if tx.button() != PointerButton::Primary {
                return;
            }
            match d.phase {
                Phase::Down => {}
                Phase::Move => s.shell.tab_drag = Some((id, d.dx)),
                Phase::Up => {
                    s.shell.tab_drag = None;
                    let pitch = (d.w + TAB_GAP).max(1.0);
                    let steps = (d.dx / pitch).round() as isize;
                    if !d.cancelled() && steps != 0 {
                        let to = (index as isize + steps).clamp(0, count as isize - 1);
                        s.shell.tabs.move_tab(index, to as usize);
                        s.shell.sync();
                    }
                }
            }
        });
    if title.busy {
        r = r.child(Spinner::new().size(12.0).build(k).key("busy"));
    } else if title.dirty {
        r = r.child(
            el().key("dirty")
                .role("image")
                .label("Unsaved changes")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(k.c.text_muted),
        );
    }
    r = r.child(
        text(title.text)
            .key("title")
            .font(if active { k.ty.ui_medium } else { k.ty.ui })
            .color(ink)
            .truncate()
            .max_w(220.0)
            .a11y_hidden(),
    );
    if let Some((hue, label)) = &title.tag {
        r = r.child(theme::tag_badge(th, *hue, label));
    }
    let close = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Close tab")
        .on_press(move |s: &mut AppState| request_close(s, id))
        .build(k)
        .key(format!("{key}/close"));
    // Shown on the active tab, and on the others under the pointer.
    let close = if active {
        close
    } else {
        close.group_opacity(0.0, 1.0)
    };
    r = r.child(close);
    // The underline: the accent glow under the active tab.
    let underline = el()
        .key("underline")
        .pin(Some(8.0), None, Some(8.0), Some(0.0))
        .h(2.0)
        .radius(1.0)
        .fill(if active {
            th.t.accent_glow
        } else {
            rune::Color::TRANSPARENT
        })
        .a11y_hidden();
    r = r.child(underline);
    r = if active {
        r.fill(k.c.layer_02).radius(k.radius.md)
    } else {
        k.interactive(r).radius(k.radius.md)
    };
    match s.shell.tab_drag {
        Some((dragged, dx)) if dragged == id => r.offset(dx, 0.0).raise(),
        _ => r,
    }
}

/// `shell/close-confirm`: the feature's message, Cancel and Close tab.
pub fn confirm_dialog(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(c) = &s.shell.confirm else {
        return;
    };
    let k = vcx.th.kit;
    let id = c.tab;
    let buttons = row()
        .key("shell/close-confirm")
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut AppState| s.shell.confirm = None)
                .build(k)
                .key("shell/close-confirm/cancel"),
        )
        .child(
            Button::new("Close tab")
                .variant(ButtonVariant::Danger)
                .on_press(move |s: &mut AppState| close_now(s, id))
                .build(k)
                .key("shell/close-confirm/close"),
        );
    Dialog::new("close-confirm", "Close tab?")
        .description(c.message.clone())
        .width(400.0)
        .fit()
        .open(true)
        .on_close(|s: &mut AppState| s.shell.confirm = None)
        .child(buttons)
        .build(k, vcx.layer);
}
