//! "Set environment…": a menu of radio items None, dev, test, staging, prod and "Custom…" (a
//! small `TextInput`) anchored to the trigger that opened it. Built from rune-kit's popover
//! blocks rather than `rune_kit::Menu`, whose items can't take the `env_tags/menu/<value>` keys.
//! The target context menus of WB-009's registry open it with [`open`].

use rune::{El, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Placement, TextInput, popover};
use wb_core::{EnvTag, TargetId};

use crate::feature::ViewCtx;
use crate::state::AppState;

use super::badge;

/// The open menu.
pub struct MenuState {
    pub target: TargetId,
    /// The element the menu hangs from.
    pub anchor: String,
    /// "Custom…" is open: the label being typed.
    pub custom: Option<TextEdit>,
    /// Why the typed label was refused.
    pub error: Option<String>,
}

/// Opens the menu for `id`, under the element keyed `anchor`.
pub fn open(s: &mut AppState, id: TargetId, anchor: String) {
    s.env_tags.suggest_menu = None;
    s.env_tags.menu = Some(MenuState {
        target: id,
        anchor,
        custom: None,
        error: None,
    });
}

pub fn close(s: &mut AppState) {
    s.env_tags.menu = None;
}

/// The "Set environment…" button for a row, keyed `<row key>/set-env`.
pub fn trigger(s: &AppState, vcx: &ViewCtx<'_>, row_key: &str, id: &TargetId) -> El {
    let key = format!("{row_key}/set-env");
    let open_here = s.env_tags.menu.as_ref().is_some_and(|m| m.anchor == key);
    let id = id.clone();
    let anchor = key.clone();
    Button::new("Set environment…")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .expanded(open_here)
        .on_press(move |s: &mut AppState| {
            if s.env_tags.menu.as_ref().is_some_and(|m| m.anchor == anchor) {
                close(s);
            } else {
                open(s, id.clone(), anchor.clone());
            }
        })
        .build(vcx.th.kit)
        .key(key)
}

/// The value part of an item's key.
fn value_key(tag: Option<&EnvTag>) -> &'static str {
    match tag {
        None => "none",
        Some(EnvTag::Dev) => "dev",
        Some(EnvTag::Test) => "test",
        Some(EnvTag::Staging) => "staging",
        Some(EnvTag::Prod) => "prod",
        Some(EnvTag::Custom(_)) => "custom",
    }
}

/// One radio row.
fn item(vcx: &ViewCtx<'_>, key: &'static str, label: &str, checked: bool, lead: Option<El>) -> El {
    let k = vcx.th.kit;
    let mark = icon(k.glyph.check_small, 14.0)
        .color(k.c.icon_base)
        .opacity(if checked { 1.0 } else { 0.0 });
    let mut content = row()
        .grow(1.0)
        .gap(8.0)
        .center_y()
        .a11y_hidden()
        .child(el().size(16.0, 16.0).center().child(mark))
        .child(
            text(label.to_owned())
                .font(k.ty.ui_compact)
                .color(k.c.text_base),
        );
    if let Some(l) = lead {
        content = content.child(el().grow(1.0)).child(l);
    }
    row()
        .key(format!("env_tags/menu/{key}"))
        .role("menuitemradio")
        .label(label.to_owned())
        .checked(checked)
        .focusable(true)
        .focus_selected(checked)
        .h(28.0)
        .pl(6.0)
        .pr(8.0)
        .radius(4.0)
        .center_y()
        .focus_highlight(k.c.hover)
        .child(content)
}

/// Mounts a small anchored surface keyed `key` with its scrim (a press outside closes it).
pub(super) fn popup(
    vcx: &mut ViewCtx<'_>,
    key: &str,
    anchor: &str,
    body: El,
    close: fn(&mut AppState),
) {
    let k = vcx.th.kit;
    vcx.layer
        .push(rune_kit::scrim(format!("{key}-scrim"), close));
    let surface = popover::raised(
        k,
        col()
            .key(key.to_owned())
            .role("menu")
            .focus_group()
            .min_w(200.0)
            .padding(4.0)
            .items_stretch()
            .child(body)
            .modal(true, close),
        k.radius.md,
    );
    vcx.layer.push(popover::anchored(
        k,
        surface,
        anchor,
        Placement::BottomStart,
        4.0,
    ));
}

/// The menu, when open.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(m) = &s.env_tags.menu else {
        return;
    };
    let th = *vcx.th;
    let k = th.kit;
    let current = s.env_tags.tags.get(&m.target);
    let current_key = value_key(current);
    let mut rows = col().items_stretch();
    let choose = |tag: Option<EnvTag>, id: TargetId| {
        move |s: &mut AppState| {
            close(s);
            super::set(s, &id, tag.clone());
        }
    };
    rows = rows.child(
        item(vcx, "none", "None", current_key == "none", None)
            .on_press(choose(None, m.target.clone())),
    );
    for tag in EnvTag::BUILT_IN {
        let key = value_key(Some(&tag));
        let lead = badge::env_badge(Some(&tag), &th);
        rows = rows.child(
            item(vcx, key, tag.label(), current_key == key, lead)
                .on_press(choose(Some(tag.clone()), m.target.clone())),
        );
    }
    let custom_label = match current {
        Some(EnvTag::Custom(l)) => format!("Custom: {l}"),
        _ => "Custom…".to_owned(),
    };
    let custom_lead = match current {
        Some(t @ EnvTag::Custom(_)) => badge::env_badge(Some(t), &th),
        _ => None,
    };
    rows = rows.child(
        item(
            vcx,
            "custom",
            &custom_label,
            current_key == "custom",
            custom_lead,
        )
        .on_press(|s: &mut AppState| {
            if let Some(m) = &mut s.env_tags.menu {
                let start = match s.env_tags.tags.get(&m.target) {
                    Some(EnvTag::Custom(l)) => l.clone(),
                    _ => String::new(),
                };
                m.custom.get_or_insert_with(|| TextEdit::new(start));
            }
        }),
    );
    if let Some(edit) = &m.custom {
        let input = TextInput::new(edit)
            .placeholder("label, e.g. perf")
            .label("Custom environment label")
            .invalid(m.error.is_some())
            .on_edit(|s: &mut AppState| custom_edit(s))
            .on_submit(|s: &mut AppState, _: &mut Tx| submit_custom(s))
            .build(k)
            .key("env_tags/custom-input");
        let mut field = col().gap(4.0).px(8.0).py(6.0).child(input);
        if let Some(e) = &m.error {
            field = field.child(
                text(e.clone())
                    .key("env_tags/custom-input/error")
                    .font(k.ty.small)
                    .color(k.c.danger.fg),
            );
        }
        rows = rows.child(field);
    }
    let anchor = m.anchor.clone();
    popup(vcx, "env_tags/menu", &anchor, rows, close);
}

/// The custom field's edit. Before the menu opens it there is nothing to edit, so it edits a
/// scratch value that is never read.
fn custom_edit(s: &mut AppState) -> &mut TextEdit {
    match s.env_tags.menu.as_mut().and_then(|m| m.custom.as_mut()) {
        Some(e) => e,
        None => &mut s.env_tags.confirm.scratch,
    }
}

/// Return in the custom field: validate, set, close.
pub fn submit_custom(s: &mut AppState) {
    let Some(m) = &mut s.env_tags.menu else {
        return;
    };
    let typed = m
        .custom
        .as_ref()
        .map(|e| e.text.clone())
        .unwrap_or_default();
    match EnvTag::custom(&typed) {
        Ok(tag) => {
            let id = m.target.clone();
            close(s);
            super::set(s, &id, Some(tag));
        }
        Err(e) => m.error = Some(e.to_string()),
    }
}
