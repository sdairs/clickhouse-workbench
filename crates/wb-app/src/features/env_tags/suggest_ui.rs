//! Suggestions: a dashed "prod?" badge keyed `<row key>/env-suggest` for an untagged target that
//! looks like an environment. Clicking it offers "Tag as prod" and "Dismiss"; nothing is tagged
//! without that click, and a dismissal is stored so it doesn't return.

use rune::{El, col, row, text};
use wb_core::{Suggestion, Target, TargetId};

use crate::feature::ViewCtx;
use crate::state::AppState;

use super::badge;
use super::menu::popup;

/// The suggestion for `t`, if it shows one (untagged, not dismissed).
pub fn suggestion(s: &AppState, t: &Target) -> Option<Suggestion> {
    s.env_tags.tags.suggestion(t)
}

/// The dashed badge for `t`'s suggestion, keyed `<row key>/env-suggest`; `None` when there is
/// none.
pub fn row_suggestion(s: &AppState, vcx: &ViewCtx<'_>, row_key: &str, t: &Target) -> Option<El> {
    let sg = suggestion(s, t)?;
    let id = t.id.clone();
    let key = format!("{row_key}/env-suggest");
    let open = s.env_tags.suggest_menu.as_ref().is_some_and(|m| m.1 == key);
    let anchor = key.clone();
    Some(
        badge::dashed_badge(vcx.th, &sg.tag)
            .key(key)
            .role("button")
            .help(format!("Suggested: {} ({})", sg.tag.label(), sg.reason))
            .expanded(open)
            .focusable(true)
            .on_press(move |s: &mut AppState| toggle(s, &id, &anchor)),
    )
}

fn toggle(s: &mut AppState, id: &TargetId, anchor: &str) {
    if s.env_tags
        .suggest_menu
        .as_ref()
        .is_some_and(|m| m.1 == anchor)
    {
        s.env_tags.suggest_menu = None;
    } else {
        s.env_tags.menu = None;
        s.env_tags.suggest_menu = Some((id.clone(), anchor.to_owned()));
    }
}

fn close(s: &mut AppState) {
    s.env_tags.suggest_menu = None;
}

/// The "Tag as …" / "Dismiss" menu, under the badge that opened it.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some((id, anchor)) = &s.env_tags.suggest_menu else {
        return;
    };
    let Some(t) = super::target(s, id) else {
        return;
    };
    let Some(sg) = suggestion(s, t) else {
        return;
    };
    let k = vcx.th.kit;
    let entry = |key: &str, label: String| {
        row()
            .key(format!("env_tags/suggest-menu/{key}"))
            .role("menuitem")
            .label(label.clone())
            .focusable(true)
            .h(28.0)
            .px(10.0)
            .radius(4.0)
            .center_y()
            .focus_highlight(k.c.hover)
            .child(
                text(label)
                    .font(k.ty.ui_compact)
                    .color(k.c.text_base)
                    .a11y_hidden(),
            )
    };
    let (accept_id, accept_tag) = (id.clone(), sg.tag.clone());
    let (dismiss_id, dismiss_tag) = (id.clone(), sg.tag.clone());
    let body = col()
        .items_stretch()
        .child(
            text(sg.reason.clone())
                .key("env_tags/suggest-menu/reason")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .px(10.0)
                .py(4.0),
        )
        .child(
            entry("accept", format!("Tag as {}", sg.tag.label())).on_press(
                move |s: &mut AppState| {
                    close(s);
                    super::set(s, &accept_id, Some(accept_tag.clone()));
                },
            ),
        )
        .child(
            entry("dismiss", "Dismiss".to_owned()).on_press(move |s: &mut AppState| {
                close(s);
                super::dismiss(s, &dismiss_id, &dismiss_tag);
            }),
        );
    popup(vcx, "env_tags/suggest-menu", anchor, body, close);
}
