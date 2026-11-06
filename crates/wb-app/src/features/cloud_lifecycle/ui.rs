//! Small view helpers the Scale and Update dialogs share: a labelled field with its error or
//! hint, the loading state while the dialog's `get` runs, the command card and the footer.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Spinner};

use crate::feature::ViewCtx;
use crate::state::AppState;

/// One field's problem, by the field's key part (`min-mem`, `tag-add`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub message: String,
}

impl FieldError {
    pub fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

pub fn error_of<'a>(errs: &'a [FieldError], field: &str) -> Option<&'a str> {
    errs.iter()
        .find(|e| e.field == field)
        .map(|e| e.message.as_str())
}

/// A labelled field: label, control, then its error (keyed `<key>/error`) or hint.
pub fn field(
    vcx: &ViewCtx<'_>,
    title: &str,
    control: El,
    err: Option<(String, &str)>,
    hint: Option<&str>,
) -> El {
    let k = vcx.th.kit;
    let mut c = col()
        .w_full()
        .gap(6.0)
        .child(
            text(title.to_owned())
                .font(k.ty.small_medium)
                .color(k.c.text_base),
        )
        .child(control);
    if let Some((key, m)) = err {
        c = c.child(
            text(m.to_owned())
                .key(format!("{key}/error"))
                .role("alert")
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap(),
        );
    } else if let Some(h) = hint {
        c = c.child(
            text(h.to_owned())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        );
    }
    c
}

/// The command a dialog will run, keyed `key` (its copy button `<key>/copy`).
pub fn command(vcx: &ViewCtx<'_>, cmd: &str, key: String) -> El {
    col()
        .key(key.clone())
        .w_full()
        .child(crate::shell::command_card(
            vcx.th.kit,
            cmd,
            format!("{key}/copy"),
        ))
}

/// While the dialog's `get` runs (or after it failed).
pub fn loading_or_error(vcx: &ViewCtx<'_>, key: &str, error: Option<&str>) -> El {
    let k = vcx.th.kit;
    match error {
        Some(e) => col()
            .key(format!("{key}/error"))
            .role("alert")
            .label(e.to_owned())
            .w_full()
            .padding(10.0)
            .radius(6.0)
            .fill(k.c.danger.bg)
            .border(1.0, k.c.danger.border)
            .child(
                text(e.to_owned())
                    .font(k.ty.ui)
                    .color(k.c.danger.fg)
                    .wrap()
                    .a11y_hidden(),
            ),
        None => row()
            .key(format!("{key}/loading"))
            .role("status")
            .label("Reading the service…")
            .w_full()
            .min_h(120.0)
            .gap(8.0)
            .center()
            .child(Spinner::new().size(14.0).build(k))
            .child(
                text("Reading the service…")
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .a11y_hidden(),
            ),
    }
}

/// Cancel, then the dialog's main button.
pub fn footer(vcx: &ViewCtx<'_>, key: &str, main: Option<El>, cancel: fn(&mut AppState)) -> El {
    let k = vcx.th.kit;
    let mut r = row().w_full().gap(8.0).justify_end().child(
        Button::new("Cancel")
            .variant(ButtonVariant::Outline)
            .on_press(cancel)
            .build(k)
            .key(format!("{key}/cancel")),
    );
    if let Some(m) = main {
        r = r.child(m);
    }
    r
}
