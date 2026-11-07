//! The per-tab unlock (WB-049): the lock chip toggles it. Unlocking asks first (a click
//! confirmation, WB-022's dialog at `Simple`); relocking is immediate.

use rune::{El, Icon, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_core::Confirmation;
use wb_core::safety::query::Unlock;

use super::{Go, PlannedStatement, lock_mut, prod_target};
use crate::feature::ViewCtx;
use crate::features::env_tags::confirm::{self, ConfirmRequest};
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::TagHue;

/// An open padlock (rune-kit's glyph set has only the closed one).
static UNLOCK: Icon = Icon {
    name: "wb-prodsafety-unlock",
    view: 16.0,
    body: r#"<rect x="3.5" y="7.5" width="9" height="6.5" rx="1.5" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="M5.5 7.5V5a2.5 2.5 0 0 1 4.9-.7" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" fill="none"/>"#,
};

/// The chip: "read-only" outlined in the prod red while locked; "writes allowed" filled with an
/// open padlock, followed by a visible "Lock" (`prodsafety/relock`) while unlocked (FU-10).
pub fn chip(tab: TabId, unlocked: bool, vcx: &ViewCtx<'_>) -> El {
    let c = lock_chip(tab, unlocked, vcx);
    if !unlocked {
        return c;
    }
    row().gap(6.0).center_y().child(c).child(
        Button::new("Lock")
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .help("Make this tab read-only again")
            .on_press(move |s: &mut AppState| relock(s, tab))
            .build(vcx.th.kit)
            .key("prodsafety/relock"),
    )
}

fn lock_chip(tab: TabId, unlocked: bool, vcx: &ViewCtx<'_>) -> El {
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
        c = c
            .fill(red)
            .child(icon(&UNLOCK, 12.0).color(k.c.text_base).a11y_hidden());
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
