//! The per-tab unlock (WB-049): the lock chip toggles it. Unlocking asks first (a click
//! confirmation, WB-022's dialog at `Simple`); relocking is immediate.

use rune::{El, icon, row, text};
use wb_core::Confirmation;
use wb_core::safety::query::Unlock;

use super::{Go, PlannedStatement, lock_mut, prod_target};
use crate::feature::ViewCtx;
use crate::features::env_tags::confirm::{self, ConfirmRequest};
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::TagHue;

/// The chip: "read-only" outlined in the prod red while locked, "writes allowed" filled.
pub fn chip(tab: TabId, unlocked: bool, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let red = vcx.th.t.prod_frame;
    let ink = vcx.th.t.env(TagHue::Prod).fg;
    let (label, help) = if unlocked {
        (
            "writes allowed",
            "Writes are allowed in this tab. Press to make it read-only again.",
        )
    } else {
        (
            "read-only",
            "Queries in this tab run read-only. Press to allow writes in this tab.",
        )
    };
    let mut c = row()
        .key("prodsafety/lock")
        .role("button")
        .label(label)
        .help(help)
        .focusable(true)
        .h(22.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(4.0)
        .border(1.0, red);
    let fg = if unlocked {
        c = c.fill(red);
        k.c.text_base
    } else {
        c = c.child(icon(k.glyph.lock, 12.0).color(ink).a11y_hidden());
        ink
    };
    c.child(text(label).font(k.ty.small_medium).color(fg).a11y_hidden())
        .on_press(move |s: &mut AppState| toggle(s, tab))
}

/// The chip's press: relock at once, or ask to unlock.
pub fn toggle(s: &mut AppState, tab: TabId) {
    if s.prodsafety.unlock(tab).is_unlocked() {
        relock(s, tab);
    } else {
        request_unlock(s, tab, None);
    }
}

pub fn relock(s: &mut AppState, tab: TabId) {
    lock_mut(s, tab).unlock = Unlock::Locked;
    s.shell.generation += 1;
}

/// Unlocks `tab` now (the confirmed dialog).
pub fn unlock(s: &mut AppState, tab: TabId) {
    let at = s.query.now;
    let l = lock_mut(s, tab);
    l.unlock = Unlock::Unlocked { at };
    l.warning = None;
    s.shell.generation += 1;
}

/// Asks "Allow writes to <name> in this tab?". On yes the tab unlocks and, when `then` holds
/// the warning's statements, they run: a destructive one through the gate again (the typed
/// name), anything else as written.
pub fn request_unlock(s: &mut AppState, tab: TabId, then: Option<(Vec<PlannedStatement>, bool)>) {
    let Some(name) = prod_target(s, tab).map(|t| t.display_name.clone()) else {
        return;
    };
    confirm::request(
        s,
        ConfirmRequest {
            title: format!("Allow writes to {name} in this tab?"),
            body: vec![
                format!(
                    "Queries in this tab stop being read-only on {name} until you lock it again, \
                     close the tab or change its target."
                ),
                "Destructive statements still ask for the target's name.".to_owned(),
            ],
            confirm_label: "Allow writes".to_owned(),
            ..ConfirmRequest::new(Confirmation::Simple, name, move |s: &mut AppState, ok| {
                if !ok {
                    return;
                }
                unlock(s, tab);
                if let Some((planned, destructive)) = then {
                    s.prodsafety.go = Some(Go {
                        tab,
                        planned,
                        approve: (!destructive).then_some(false),
                    });
                }
            })
        },
    );
}
