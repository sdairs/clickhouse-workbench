//! The write warning over a prod editor (WB-049): "This looks like a write (DROP TABLE) on
//! prod-eu." Unlocked: Run anyway / Cancel. Locked over HTTP: Unlock to run and Cancel, plus Run
//! read-only for a statement `readonly=2` can run ([`super::readonly_can_run`]: not a write, DDL,
//! destructive or admin statement other than `SET`, which the server would only refuse; FU-10).
//! Locked over the Query API: Unlock to run / Cancel.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_core::Target;

use super::{Warning, dismiss, lock, run_approved};
use crate::feature::ViewCtx;
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::TagHue;

/// The banner, while `tab` has a warning.
pub fn view(s: &AppState, tab: TabId, target: &Target, vcx: &ViewCtx<'_>) -> Option<El> {
    let w = s.prodsafety.warning(tab)?;
    let k = vcx.th.kit;
    let hue = vcx.th.t.env(TagHue::Prod);
    let name = &target.display_name;
    let title = format!("This looks like a write ({}) on {name}.", w.verb);
    let offer_readonly = w.readonly == Some(true) && super::readonly_can_run(&w.class);
    let detail = match w.readonly {
        Some(true) if offer_readonly => format!(
            "This tab is read-only: {name} may refuse it. Unlock the tab to run it as written."
        ),
        Some(true) => format!("This tab is read-only: unlock it to run this on {name}."),
        Some(false) => format!("Writes are allowed in this tab: it will change {name}."),
        None => format!(
            "Unlock this tab to run writes on {name}: the Query API can't send it read-only."
        ),
    };
    let small = |b: Button| b.control_size(ControlSize::Small);
    let mut buttons = row().gap(6.0).center_y();
    let unlock_btn = |w: &Warning| {
        let planned = w.planned.clone();
        let destructive = w.class.is_destructive();
        // Neutral: amber is for transitions only (FU-10).
        small(Button::new("Unlock to run"))
            .variant(ButtonVariant::Neutral)
            .on_press(move |s: &mut AppState| {
                lock::request_unlock(s, tab, Some((planned.clone(), destructive)))
            })
            .build(k)
            .key("prodsafety/warning/unlock")
    };
    match w.readonly {
        Some(false) => {
            let planned = w.planned.clone();
            buttons = buttons.child(
                small(Button::new("Run anyway"))
                    .variant(ButtonVariant::Danger)
                    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                        run_approved(s, tab, planned.clone(), false, tx)
                    })
                    .build(k)
                    .key("prodsafety/warning/run"),
            );
        }
        Some(true) if offer_readonly => {
            let planned = w.planned.clone();
            buttons = buttons.child(unlock_btn(w)).child(
                small(Button::new("Run read-only"))
                    .variant(ButtonVariant::Outline)
                    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                        run_approved(s, tab, planned.clone(), true, tx)
                    })
                    .build(k)
                    .key("prodsafety/warning/run"),
            );
        }
        Some(true) | None => buttons = buttons.child(unlock_btn(w)),
    }
    buttons = buttons.child(
        small(Button::new("Cancel"))
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut AppState| dismiss(s, tab))
            .build(k)
            .key("prodsafety/warning/cancel"),
    );
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(format!("⚠ {title}"))
                .key("prodsafety/warning/title")
                .font(k.ty.small_medium)
                .color(hue.fg)
                .wrap(),
        )
        .child(text(detail).font(k.ty.small).color(k.c.text_muted).wrap());
    Some(
        row()
            .key("prodsafety/warning")
            .role("alert")
            .label(title)
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(12.0)
            .center_y()
            .fill(hue.bg)
            .child(words)
            .child(buttons),
    )
}
