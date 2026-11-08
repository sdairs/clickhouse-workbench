//! The attention strip's view (split from [`attention`](super::attention)): the severity glyph
//! (the faint `?` for an unknown ending, FU-17), one row per item with its action and dismiss,
//! at most [`SHOWN`] then "<n> more".

use rune::{El, Icon, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant};

use super::attention::{AttentionAction, AttentionItem, SHOWN, Severity, run};
use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::theme::{self, StatusHue};

/// ▲ (Inter has no triangle glyph at this size).
static TRIANGLE: Icon = Icon {
    name: "wb-fleet-warning",
    view: 8.0,
    body: r#"<path d="M4 0.8L7.4 7.2H0.6Z" fill="currentColor"/>"#,
};

/// The severity glyph: ✕ red, `?` faint for an unknown outcome, ▲ and • neutral (amber is for
/// transitions only).
fn glyph(vcx: &ViewCtx<'_>, sev: Severity, unknown: bool) -> El {
    let th = vcx.th;
    let k = th.kit;
    if unknown {
        return el()
            .size(12.0, 12.0)
            .center()
            .role("image")
            .label("unknown")
            .child(theme::status_dot(th.t, StatusHue::Unknown, false).a11y_hidden());
    }
    let (g, label) = match sev {
        Severity::Critical => {
            return el()
                .size(12.0, 12.0)
                .center()
                .role("image")
                .label("critical")
                .child(theme::status_dot(th.t, StatusHue::Failed, false).a11y_hidden());
        }
        Severity::Progress => {
            return el()
                .size(12.0, 12.0)
                .center()
                .role("image")
                .label("in progress")
                .child(theme::status_dot(th.t, StatusHue::Transition, false).a11y_hidden());
        }
        Severity::Warning => (
            icon(&TRIANGLE, 8.0).color(k.c.text_base).a11y_hidden(),
            "warning",
        ),
        Severity::Info => (
            el().size(5.0, 5.0)
                .radius(2.5)
                .fill(k.c.text_faint)
                .a11y_hidden(),
            "info",
        ),
    };
    el().size(12.0, 12.0)
        .center()
        .role("image")
        .label(label)
        .child(g)
}

fn action_label(a: &AttentionAction) -> &'static str {
    match a {
        AttentionAction::SelectTarget(_) => "Show",
        AttentionAction::SignIn => super::empty::SIGN_IN_LABEL,
        AttentionAction::UseApiKey => super::empty::API_KEY_LABEL,
        AttentionAction::OpenJob(_) => "Open job",
        AttentionAction::Retry(_) => "Retry",
        AttentionAction::OpenOverview(_) => "Open Overview",
        AttentionAction::OpenJobsDock => "Show jobs",
        AttentionAction::ShowSuggested => "Show them",
    }
}

fn item_row(it: &AttentionItem, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let key = format!("fleet/attention/{}", it.key);
    let ink = match it.severity {
        Severity::Info => k.c.text_muted,
        _ => k.c.text_base,
    };
    let act = it.action.clone();
    let button = Button::new(action_label(&it.action))
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| run(s, &act, tx))
        .build(k)
        .key(format!("{key}/action"));
    let mut r = row()
        .key(key.clone())
        .role("listitem")
        .label(it.text.clone())
        .w_full()
        .h(30.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .child(glyph(vcx, it.severity, it.unknown))
        .child(
            text(it.text.clone())
                .font(k.ty.ui)
                .color(ink)
                .truncate()
                .help_when_truncated(it.text.clone())
                .grow(1.0)
                .shrink()
                .a11y_hidden(),
        )
        .child(button);
    if it.dismissible {
        let dkey = it.key.clone();
        r = r.child(
            IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Dismiss")
                .help("Dismiss until this clears and comes back")
                .on_press(move |s: &mut AppState| {
                    s.fleet.dismissed.insert(dkey.clone());
                })
                .build(k)
                .key(format!("{key}/dismiss")),
        );
    }
    k.interactive(r)
}

/// The strip, or nothing when there are no items (an empty strip is hidden, not "All good").
pub fn view(s: &AppState, items: &[AttentionItem], vcx: &ViewCtx<'_>) -> Option<El> {
    if items.is_empty() {
        return None;
    }
    let k = vcx.th.kit;
    let all = s.fleet.attention_all;
    let n = if all {
        items.len()
    } else {
        items.len().min(SHOWN)
    };
    let mut list = col()
        .key("fleet/attention")
        .role("list")
        .label("Attention")
        .w_full()
        .padding(4.0)
        .gap(2.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted);
    for it in &items[..n] {
        list = list.child(item_row(it, vcx));
    }
    if items.len() > SHOWN {
        let label = if all {
            "Show fewer".to_owned()
        } else {
            format!("{} more", items.len() - SHOWN)
        };
        list = list.child(
            row().w_full().px(4.0).child(
                Button::new(label)
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut AppState| s.fleet.attention_all ^= true)
                    .build(k)
                    .key("fleet/attention/more"),
            ),
        );
    }
    Some(
        col()
            .w_full()
            .gap(6.0)
            .child(super::heading(vcx, "Attention"))
            .child(list),
    )
}
