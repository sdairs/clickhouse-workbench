//! The Terminal item's tab strip (WB-042): one tab per session with its title, an activity dot
//! (output since it was last on screen), a bell badge, a close button; drag to reorder,
//! double-click to rename. Then `+` (the default profile) and the profile menu
//! (`terminal/new-menu`).
//!
//! Agent sessions and exited ones carry the AGENTS sidebar's status dot and word (● running,
//! "needs input", ○ "exited", ✕ "exited n"; `agents::sidebar::{dot, badge}`, FU-10), so the
//! sidebar and the strip use one vocabulary. Every tab shows its close button (faint until
//! hovered on inactive tabs), so tabs sit at even gaps.

use rune::{El, Icon, Key, KeyEvent, Phase, PointerButton, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Placement, TextInput, popover, scrim};

use super::dock::{activate, move_tab, new_session};
use super::session::{SessionId, TerminalSession};
use crate::feature::ViewCtx;
use crate::state::AppState;

/// The strip's height (points).
pub const STRIP_H: f32 = 30.0;
/// Points between tabs, which a drag counts with the tab's width as one step.
const TAB_GAP: f32 = 2.0;

/// + (rune-kit has no plus glyph).
static PLUS: Icon = Icon {
    name: "wb-terminal-plus",
    view: 16.0,
    body: r#"<path d="M8 3.5V12.5M3.5 8H12.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" fill="none"/>"#,
};

/// A bell, for BEL and OSC 9 notifications.
static BELL: Icon = Icon {
    name: "wb-terminal-bell",
    view: 16.0,
    body: r#"<path d="M4.5 11V7.5a3.5 3.5 0 0 1 7 0V11l1 1.2H3.5z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" fill="none"/><path d="M6.8 13.6a1.3 1.3 0 0 0 2.4 0" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/>"#,
};

/// The strip: `terminal/tabs`.
pub fn strip(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let n = s.terminal.sessions.len();
    let mut tabs = row()
        .key("terminal/tabs")
        .role("tablist")
        .label("Terminal sessions")
        .gap(TAB_GAP)
        .center_y()
        .min_w(0.0)
        .clip_soft(0.0);
    for (i, t) in s.terminal.sessions.iter().enumerate() {
        tabs = tabs.child(tab(s, t, i, n, vcx));
    }
    let add = IconButton::new(&PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("New terminal")
        .shortcut("⌃⇧`")
        .on_press(|s: &mut AppState| {
            let p = s.terminal.profiles.default_id();
            new_session(s, p);
        })
        .build(k)
        .key("terminal/new");
    let menu = IconButton::new(k.glyph.chevron_down)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("New terminal with profile")
        .expanded(s.terminal.menu_open)
        .on_press(|s: &mut AppState| s.terminal.menu_open ^= true)
        .build(k)
        .key("terminal/new-menu");
    row()
        .key("terminal/strip")
        .w_full()
        .h(STRIP_H)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .child(
            el().pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(1.0)
                .fill(k.c.border_muted)
                .a11y_hidden(),
        )
        .child(tabs)
        .child(add)
        .child(menu)
        .child(el().grow(1.0))
}

fn tab(s: &AppState, t: &TerminalSession, index: usize, count: usize, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let id = t.id;
    let active = s.terminal.active == Some(id);
    let key = format!("terminal/tab/{}", id.key());
    let title = t.title_text(&s.terminal.profiles);
    let mut label = title.clone();
    if t.activity && !active {
        label.push_str(", new output");
    }
    if t.bell {
        label.push_str(", bell");
    }
    // The sidebar's status for a live agent session, and for any session once it exited (one not
    // started, or that couldn't start, has none).
    let status = match t.state {
        super::SessionState::Exited { .. } => true,
        // A dormant agent tab says "ended", as its sidebar row does (FU-19).
        super::SessionState::Running | super::SessionState::Dormant => {
            t.is_agent(&s.terminal.profiles)
        }
        _ => false,
    }
    .then(|| crate::features::agents::sidebar::status_of(s, t));
    if let Some(st) = &status
        && *st != crate::features::agents::status::AgentStatus::Running
    {
        label.push_str(&format!(", {}", st.label()));
    }
    let mut r = row()
        .key(key.clone())
        .role("tab")
        .label(label)
        .focus_selected(active)
        .h(24.0)
        .pl(10.0)
        .pr(4.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .hover_group()
        .on_press(move |s: &mut AppState| activate(s, id))
        .on_double_press(move |s: &mut AppState| start_rename(s, id))
        .on_drag(move |s: &mut AppState, d, tx| {
            if tx.button() != PointerButton::Primary {
                return;
            }
            match d.phase {
                Phase::Down => {}
                Phase::Move => s.terminal.tab_drag = Some((id, d.dx)),
                Phase::Up => {
                    s.terminal.tab_drag = None;
                    let pitch = (d.w + TAB_GAP).max(1.0);
                    let steps = (d.dx / pitch).round() as isize;
                    if !d.cancelled() && steps != 0 {
                        let to = (index as isize + steps).clamp(0, count as isize - 1);
                        move_tab(s, index, to as usize);
                    }
                }
            }
        });
    if let Some(st) = &status {
        r = r.child(crate::features::agents::sidebar::dot(vcx.th, st));
    }
    // Activity: a small dot before the title, as the main strip marks unsaved tabs.
    if t.activity && !active {
        r = r.child(
            el().key("activity")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(k.c.text_base)
                .a11y_hidden(),
        );
    }
    let renaming = s.terminal.rename.as_ref().filter(|(r, _)| *r == id);
    r = match renaming {
        Some((_, edit)) => r.child(rename_field(edit, &key, vcx)),
        None => r.child(
            text(title)
                .key("title")
                .font(if active { k.ty.ui_medium } else { k.ty.ui })
                .color(if active {
                    k.c.text_strong
                } else {
                    k.c.text_muted
                })
                .truncate()
                .max_w(200.0)
                .a11y_hidden(),
        ),
    };
    if t.bell {
        r = r.child(
            icon(&BELL, 12.0)
                .key("bell")
                .color(k.c.text_muted)
                .a11y_hidden(),
        );
    }
    if let Some(b) = status
        .as_ref()
        .and_then(|st| crate::features::agents::sidebar::badge(vcx.th, st))
    {
        r = r.child(b.key("exit"));
    }
    let close = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Close terminal")
        .on_press(move |s: &mut AppState| super::close::request_close(s, id))
        .build(k)
        .key(format!("{key}/close"));
    // Faint at rest rather than hidden, so every tab reads as title + close at one gap (FU-10).
    r = r.child(if active {
        close
    } else {
        close.group_opacity(0.45, 1.0)
    });
    // The main strip's underline: the accent glow under the active tab (FU-05).
    r = r.child(
        el().key("underline")
            .pin(Some(8.0), None, Some(8.0), Some(0.0))
            .h(2.0)
            .radius(1.0)
            .fill(if active {
                vcx.th.t.accent_glow
            } else {
                rune::Color::TRANSPARENT
            })
            .a11y_hidden(),
    );
    r = if active {
        r.fill(k.c.layer_02)
    } else {
        k.interactive(r)
    };
    match s.terminal.tab_drag {
        Some((dragged, dx)) if dragged == id => r.offset(dx, 0.0).raise(),
        _ => r,
    }
}

/// Double-click: the title becomes a field; Return keeps it, Escape (or an empty name) drops
/// the person's name.
pub fn start_rename(s: &mut AppState, id: SessionId) {
    let Some(t) = s.terminal.session(id) else {
        return;
    };
    let mut edit = TextEdit::new(t.title_text(&s.terminal.profiles));
    edit.focused = true;
    s.terminal.rename = Some((id, edit));
}

fn rename_field(edit: &TextEdit, key: &str, vcx: &ViewCtx<'_>) -> El {
    TextInput::new(edit)
        .plain()
        .height(20.0)
        .width(Some(160.0))
        .text_style(vcx.th.kit.ty.ui)
        .label("Tab name")
        .on_edit(|s: &mut AppState| rename_edit(s))
        .on_submit(|s: &mut AppState, _: &mut Tx| finish_rename(s, true))
        .on_key(|s: &mut AppState, ev: &KeyEvent, _: &mut Tx| {
            if ev.key == Key::Escape {
                finish_rename(s, false);
                return true;
            }
            false
        })
        .build(vcx.th.kit)
        .key(format!("{key}/rename"))
}

fn rename_edit(s: &mut AppState) -> &mut TextEdit {
    // Before a rename starts there is nothing to edit: a scratch value that is never read.
    match s.terminal.rename.as_mut() {
        Some((_, e)) => e,
        None => &mut s.terminal.find.scratch,
    }
}

/// Ends a rename: `keep` sets the typed name (blank clears it back to the automatic title).
pub fn finish_rename(s: &mut AppState, keep: bool) {
    let Some((id, edit)) = s.terminal.rename.take() else {
        return;
    };
    if !keep {
        return;
    }
    let name = edit.text.trim().to_owned();
    if let Some(t) = s.terminal.session_mut(id) {
        t.title.user = (!name.is_empty()).then_some(name);
    }
    s.terminal.touch();
}

/// The profile menu under `terminal/new-menu`: one `terminal/profile/<id>` row per profile.
pub fn menu(s: &AppState, vcx: &mut ViewCtx<'_>) {
    if !s.terminal.menu_open || !super::showing(s) {
        return;
    }
    let k = vcx.th.kit;
    let default = s.terminal.profiles.default_id();
    let mut rows = col().items_stretch();
    for p in s.terminal.profiles.list() {
        let id = p.id.clone();
        let detail = if p.id == default {
            "default".to_owned()
        } else if p.kind == super::ProfileKind::Agent {
            "agent".to_owned()
        } else {
            String::new()
        };
        let mut content = row().grow(1.0).gap(8.0).center_y().a11y_hidden().child(
            text(p.name.clone())
                .font(k.ty.ui_compact)
                .color(k.c.text_base),
        );
        if !detail.is_empty() {
            content = content
                .child(el().grow(1.0))
                .child(text(detail).font(k.ty.small).color(k.c.text_faint));
        }
        rows = rows.child(
            row()
                .key(format!("terminal/profile/{}", p.id.as_str()))
                .role("menuitem")
                .label(p.name.clone())
                .focusable(true)
                .h(28.0)
                .px(8.0)
                .radius(4.0)
                .center_y()
                .focus_highlight(k.c.hover)
                .on_press(move |s: &mut AppState| {
                    new_session(s, id.clone());
                })
                .child(content),
        );
    }
    let close = |s: &mut AppState| s.terminal.menu_open = false;
    vcx.layer.push(scrim("terminal/new-menu-scrim", close));
    let surface = popover::raised(
        k,
        col()
            .key("terminal/new-menu/list")
            .role("menu")
            .label("New terminal with profile")
            .focus_group()
            .min_w(200.0)
            .padding(4.0)
            .items_stretch()
            .child(rows)
            .modal(true, close),
        k.radius.md,
    );
    vcx.layer.push(popover::anchored(
        k,
        surface,
        "terminal/new-menu",
        Placement::TopStart,
        4.0,
    ));
}
