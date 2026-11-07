//! The confirmation dialog destructive actions share (D-12): a title, what will be lost, the exact
//! command(s) it will run, a destructive confirm button and, at `TypedName`, a field "Type <name>
//! to confirm" — Confirm is enabled only when the trimmed input equals the target's display name
//! exactly (case-sensitive). Escape or Cancel resolves `false`; `Confirmation::None` resolves
//! `true` at once, without UI.
//!
//! ```ignore
//! let level = s.env_tags.policy().confirmation_for(ActionKind::Stop, target);
//! confirm::request(s, ConfirmRequest {
//!     title: format!("Stop {name}?"),
//!     commands: vec![format!("clickhousectl cloud service stop {id} --org-id {org} --json")],
//!     ..ConfirmRequest::new(level, name, move |s, ok| if ok { start_stop_job(s, &id) })
//! });
//! ```

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, TextInput};
use wb_core::Confirmation;

use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

/// What runs once the person answers: `true` to go ahead.
pub type Resolve = Box<dyn FnOnce(&mut AppState, bool)>;

/// One confirmation.
pub struct ConfirmRequest {
    pub title: String,
    /// What will be lost, one line each.
    pub body: Vec<String>,
    /// The exact command(s) it will run.
    pub commands: Vec<String>,
    /// SQL the confirm is about (the query a kill stops), shown in mono under the body.
    pub code: Option<String>,
    pub level: Confirmation,
    /// The target's display name: what must be typed at `TypedName`.
    pub name: String,
    /// The confirm button's label ("Stop", "Delete service").
    pub confirm_label: String,
    pub on_resolve: Resolve,
}

impl ConfirmRequest {
    /// A request with an empty title and body and a "Confirm" button; set the rest with struct
    /// update syntax.
    pub fn new(
        level: Confirmation,
        name: impl Into<String>,
        on_resolve: impl FnOnce(&mut AppState, bool) + 'static,
    ) -> ConfirmRequest {
        ConfirmRequest {
            title: String::new(),
            body: Vec::new(),
            commands: Vec::new(),
            code: None,
            level,
            name: name.into(),
            confirm_label: "Confirm".to_owned(),
            on_resolve: Box::new(on_resolve),
        }
    }
}

/// The dialog's state (in `env_tags::State`).
#[derive(Default)]
pub struct State {
    pending: Option<ConfirmRequest>,
    /// The typed-name field.
    pub typed: TextEdit,
    /// A field edit target when nothing is open (see `menu::custom_edit`).
    pub scratch: TextEdit,
}

#[cfg_attr(
    not(test),
    allow(dead_code, reason = "read by tests and the lifecycle features")
)]
impl State {
    pub fn is_open(&self) -> bool {
        self.pending.is_some()
    }

    /// The open request's title.
    pub fn title(&self) -> Option<&str> {
        self.pending.as_ref().map(|p| p.title.as_str())
    }
}

/// Asks for confirmation. `None` resolves `true` at once; a request while another is open
/// resolves the older one `false`.
pub fn request(s: &mut AppState, req: ConfirmRequest) {
    if req.level == Confirmation::None {
        (req.on_resolve)(s, true);
        return;
    }
    if let Some(old) = s.env_tags.confirm.pending.take() {
        (old.on_resolve)(s, false);
    }
    s.env_tags.confirm.typed = TextEdit::new("");
    s.env_tags.confirm.pending = Some(req);
}

/// Whether Confirm is enabled now.
pub fn can_confirm(s: &AppState) -> bool {
    let st = &s.env_tags.confirm;
    match &st.pending {
        None => false,
        Some(p) if p.level == Confirmation::TypedName => st.typed.text.trim() == p.name,
        Some(_) => true,
    }
}

/// Answers the open request. `true` is refused (the dialog stays) while Confirm is disabled.
pub fn resolve(s: &mut AppState, ok: bool) {
    if ok && !can_confirm(s) {
        return;
    }
    let Some(p) = s.env_tags.confirm.pending.take() else {
        return;
    };
    s.env_tags.confirm.typed = TextEdit::new("");
    (p.on_resolve)(s, ok);
}

fn cancel(s: &mut AppState) {
    resolve(s, false);
}

/// The dialog, while a request is open.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(p) = &s.env_tags.confirm.pending else {
        return;
    };
    let k = vcx.th.kit;
    let mut body = col()
        .key("env_tags/confirm")
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0);
    if !p.body.is_empty() {
        body = body.child(
            col().key("env_tags/confirm/body").gap(4.0).children(
                p.body
                    .iter()
                    .map(|l| text(l.clone()).font(k.ty.ui).color(k.c.text_muted).wrap()),
            ),
        );
    }
    if let Some(code) = &p.code {
        body = body.child(
            text(code.clone())
                .key("env_tags/confirm/code")
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .wrap()
                .w_full()
                .padding(8.0)
                .radius(6.0)
                .fill(k.c.layer_01)
                .border(1.0, k.c.border_muted),
        );
    }
    if !p.commands.is_empty() {
        let cards = p.commands.iter().enumerate().map(|(i, c)| {
            crate::shell::command_card(k, c, format!("env_tags/confirm/command/{i}"))
        });
        body = body.child(
            col()
                .key("env_tags/confirm/commands")
                .w_full()
                .gap(6.0)
                .children(cards),
        );
    }
    let enabled = can_confirm(s);
    if p.level == Confirmation::TypedName {
        let prompt = format!("Type {} to confirm", p.name);
        let input = TextInput::new(&s.env_tags.confirm.typed)
            .label(prompt.clone())
            .placeholder("Type the name to confirm")
            .on_edit(|s: &mut AppState| &mut s.env_tags.confirm.typed)
            .on_submit(|s: &mut AppState, _: &mut Tx| resolve(s, true))
            .build(k)
            .key("env_tags/confirm/typed");
        body = body.child(
            col()
                .gap(6.0)
                .child(text(prompt).font(k.ty.small_medium).color(k.c.text_base))
                .child(input),
        );
    }
    let cancel_btn = Button::new("Cancel")
        .variant(ButtonVariant::Outline)
        .on_press(cancel)
        .build(k)
        .key("env_tags/confirm/cancel");
    let ok_btn = Button::new(p.confirm_label.clone())
        .variant(ButtonVariant::Danger)
        .disabled(!enabled)
        .on_press(|s: &mut AppState| resolve(s, true))
        .build(k)
        .key("env_tags/confirm/ok");
    body = body.child(buttons(cancel_btn, ok_btn));
    Dialog::new("env_tags/confirm", p.title.clone())
        .open(true)
        .fit()
        .width(460.0)
        .click_outside(false)
        .on_close(cancel)
        .child(body)
        .mount(k, vcx.layer);
}

fn buttons(cancel: El, ok: El) -> El {
    row()
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(cancel)
        .child(ok)
}
