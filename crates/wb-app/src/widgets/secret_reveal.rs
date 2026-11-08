//! `secret_reveal`: the shared "Save the password for <name>" dialog for a one-time password
//! (WB-018's create; WB-015, WB-019 and WB-020 reuse it).
//!
//! The owner keeps an `Option<SecretReveal>` in its state, opens it with [`SecretReveal::new`],
//! calls [`SecretReveal::poll`] from its `poll`, and builds [`overlay`] from its overlays with an
//! accessor to that `Option`. Done (or Escape) sets it back to `None`.
//!
//! - The password is a [`Secret`], registered with WB-048's [`Redactor`] while the dialog lives
//!   (and after it, once saved to the keychain), so no output path shows it. It is masked with a
//!   fixed run of bullets (its length is not shown) and is in the element tree only after Reveal.
//! - Copy uses Rune's secret copy (excluded from clipboard history, cleared after
//!   [`COPY_CLEAR`]). "Save to keychain" is `SecretStore::set(&target, Password, &secret)`, off the
//!   UI thread when a window runs, inline otherwise.
//! - Done without Save or Copy asks first: the password is never shown again.
//! - [`SecretReveal::replacing`] labels the save "Replace keychain entry" (a reset, when an entry
//!   may exist); [`SecretReveal::with_copy`] adds one more secret offered as Copy only, never
//!   shown or stored (WB-020's connection string, which embeds the password).
//!
//! Keys: `secret_reveal` (the dialog's body; the dialog itself is `secret_reveal-dialog`), `secret_reveal/user`, `secret_reveal/value`,
//! `secret_reveal/reveal`, `secret_reveal/copy`, `secret_reveal/copy-also`, `secret_reveal/keychain`, `secret_reveal/saved`,
//! `secret_reveal/error`, `secret_reveal/confirm` (`…/back`, `…/discard`), `secret_reveal/done`.

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, Spinner,
};
use wb_core::TargetId;
use wb_core::secrets::{Backend, Redactor, Secret, SecretError, SecretKind, SecretStore};

use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

pub const KEY: &str = "secret_reveal";
/// How long a copied password stays on the clipboard.
pub const COPY_CLEAR: Duration = Duration::from_secs(60);
/// What the masked value shows, whatever the password's length.
pub const MASK: &str = "••••••••••••••••";
/// The question Done asks when the password was neither saved nor copied.
pub const LOSE_IT: &str = "You won't see this password again. Reset it later with Reset password.";

/// Where the dialog's state lives in the app.
pub type Access = fn(&mut AppState) -> &mut Option<SecretReveal>;

/// "Save to keychain": not yet, in flight, done (in which store), or failed.
pub enum Save {
    Idle,
    Saving(mpsc::Receiver<Result<(), SecretError>>),
    Saved(Backend),
    Failed(String),
}

/// One password on show.
pub struct SecretReveal {
    /// Whose password it is: the keychain entry is `password/<target key>`.
    pub target: TargetId,
    /// The name in the title.
    pub name: String,
    pub username: String,
    secret: Secret,
    store: Arc<dyn SecretStore>,
    pub revealed: bool,
    pub copied: bool,
    pub save: Save,
    /// Done was pressed without Save or Copy: asking.
    pub confirming: bool,
    /// The keychain already holds a password for the target: Save replaces it (WB-019's reset).
    pub replacing: bool,
    /// A reset, not a create (FU-18 33): the lead says the old password no longer works.
    pub reset: bool,
    /// One more secret offered as Copy only: `(what it is, value)`.
    pub also: Option<(String, Secret)>,
    pub also_copied: bool,
}

impl SecretReveal {
    /// Opens on `secret`, registering it with the redactor.
    pub fn new(
        target: TargetId,
        name: impl Into<String>,
        username: impl Into<String>,
        secret: Secret,
        store: Arc<dyn SecretStore>,
    ) -> Self {
        Redactor::global().register(&secret);
        Self {
            target,
            name: name.into(),
            username: username.into(),
            secret,
            store,
            revealed: false,
            copied: false,
            save: Save::Idle,
            confirming: false,
            replacing: false,
            reset: false,
            also: None,
            also_copied: false,
        }
    }

    /// Labels the save "Replace keychain entry".
    pub fn replacing(mut self) -> Self {
        self.replacing = true;
        self
    }

    /// A reset's wording: the old password no longer works.
    pub fn reset(mut self) -> Self {
        self.reset = true;
        self
    }

    /// Offers `secret` as Copy only, labelled `what` (a short word such as `URI`; registered with the
    /// redactor too).
    pub fn with_copy(mut self, what: impl Into<String>, secret: Secret) -> Self {
        Redactor::global().register(&secret);
        self.also = Some((what.into(), secret));
        self
    }

    pub fn saved(&self) -> bool {
        matches!(self.save, Save::Saved(_))
    }

    /// Whether Done closes at once.
    pub fn kept(&self) -> bool {
        self.saved() || self.copied
    }

    #[cfg_attr(not(test), allow(dead_code))]
    /// The password, for the owner's tests and for a caller that hands it on (never logged).
    pub fn secret(&self) -> &Secret {
        &self.secret
    }

    /// Saves to the store: on `rt`'s blocking pool (then `wake`), or inline without one.
    pub fn start_save(&mut self, rt: Option<tokio::runtime::Handle>, wake: wb_core::Wake) {
        if matches!(self.save, Save::Saving(_) | Save::Saved(_)) {
            return;
        }
        let (store, id, secret) = (self.store.clone(), self.target.clone(), self.secret.clone());
        match rt {
            Some(rt) => {
                let (tx, rx) = mpsc::channel();
                rt.spawn_blocking(move || {
                    let _ = tx.send(store.set(&id, SecretKind::Password, &secret));
                    wake();
                });
                self.save = Save::Saving(rx);
            }
            None => self.land(store.set(&id, SecretKind::Password, &secret)),
        }
    }

    fn land(&mut self, r: Result<(), SecretError>) {
        self.save = match r {
            Ok(()) => {
                self.confirming = false;
                Save::Saved(self.store.backend())
            }
            Err(e) => Save::Failed(e.to_string()),
        };
    }

    /// Lands a save in flight. True when it changed.
    pub fn poll(&mut self) -> bool {
        let Save::Saving(rx) = &self.save else {
            return false;
        };
        let r = match rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(SecretError::Other("the save didn't finish".into()))
            }
        };
        self.land(r);
        true
    }
}

impl Drop for SecretReveal {
    fn drop(&mut self) {
        // A saved password is one the app now holds (the keychain): keep redacting it.
        if !self.saved() {
            Redactor::global().forget(&self.secret);
        }
        if let Some((_, s)) = &self.also {
            Redactor::global().forget(s);
        }
    }
}

/// The username to show for a Cloud service: its `https` endpoint's, else `default`.
pub fn cloud_username(endpoints: &[wb_chctl::models::cloud_services::ServiceEndpoint]) -> String {
    endpoints
        .iter()
        .find(|e| e.protocol == "https")
        .and_then(|e| e.username.clone())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "default".to_owned())
}

fn with(s: &mut AppState, access: Access, f: impl FnOnce(&mut SecretReveal)) {
    if let Some(r) = access(s).as_mut() {
        f(r);
    }
}

/// Done: closes, or asks first when the password was neither saved nor copied.
pub fn done(s: &mut AppState, access: Access) {
    let slot = access(s);
    match slot.as_mut() {
        Some(r) if !r.kept() && !r.confirming => r.confirming = true,
        Some(_) => *slot = None,
        None => {}
    }
}

fn save(s: &mut AppState, access: Access) {
    let rt = s.services.runtime_handle();
    let wake = crate::services::wake(&s.services);
    with(s, access, |r| r.start_save(rt, wake));
    saved(s, access);
}

/// Lands a save in flight in the dialog at `access`. True when it changed.
pub fn poll(s: &mut AppState, access: Access) -> bool {
    let changed = access(s).as_mut().is_some_and(SecretReveal::poll);
    if changed {
        saved(s, access);
    }
    changed
}

/// A save that landed: the target's query tabs resolve again (FU-07).
fn saved(s: &mut AppState, access: Access) {
    let target = access(s)
        .as_ref()
        .filter(|r| r.saved())
        .map(|r| r.target.clone());
    if let Some(t) = target {
        crate::features::query::forget_route(s, &t);
    }
}

/// A read-only connection field in a password dialog (FU-12 10): its label, the value as
/// selectable mono text (not a field), and a copy icon.
pub fn plain_field(k: &rune_kit::Kit, key: &str, label: &str, value: String, what: &str) -> El {
    let copy = value.clone();
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(label.to_owned())
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .w(76.0),
        )
        .child(
            text(value)
                .key(key.to_owned())
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .selection_color(k.selection())
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            IconButton::new(k.glyph.copy)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label(format!("Copy {what}"))
                .help(format!("Copy {what}"))
                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(copy.clone()))
                .build(k)
                .key(format!("{key}-copy")),
        )
}

/// The dialog, while `r` is open.
pub fn overlay(r: &SecretReveal, access: Access, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let c = &k.c;
    let label = |t: &str| {
        text(t.to_owned())
            .font(k.ty.small_medium)
            .color(c.text_muted)
            .w(76.0)
    };
    let value_box = |content: El| {
        row()
            .grow(1.0)
            .shrink()
            .h(32.0)
            .px(10.0)
            .center_y()
            .radius(6.0)
            .fill(c.layer_01)
            .border(1.0, c.border_muted)
            .child(content)
    };
    let user = plain_field(
        k,
        "secret_reveal/user",
        "Username",
        r.username.clone(),
        "username",
    );
    let shown = if r.revealed {
        text(r.secret.expose().to_owned())
            .key("secret_reveal/value")
            .font(k.ty.mono)
            .color(c.text_strong)
            .selectable(true)
            .selection_color(k.selection())
            .wrap_anywhere()
            .shrink()
    } else {
        text(MASK)
            .key("secret_reveal/value")
            .label("Password hidden")
            .font(k.ty.mono)
            .color(c.text_muted)
    };
    let reveal = Button::new(if r.revealed { "Hide" } else { "Reveal" })
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| with(s, access, |r| r.revealed = !r.revealed))
        .build(k)
        .key("secret_reveal/reveal");
    let copy = IconButton::new(if r.copied {
        k.glyph.check_small
    } else {
        k.glyph.copy
    })
    .variant(IconButtonVariant::GhostMuted)
    .control_size(ControlSize::Small)
    .label("Copy password")
    .help("Copy password (cleared from the clipboard after a minute)")
    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
        if let Some(r) = access(s).as_mut() {
            let _ = tx.copy_secret(r.secret.expose().to_owned(), COPY_CLEAR);
            r.copied = true;
            r.confirming = false;
        }
    })
    .build(k)
    .key("secret_reveal/copy");
    let pass = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(label("Password"))
        .child(value_box(shown))
        .child(reveal)
        .child(copy);

    let mut keychain = row().w_full().gap(8.0).center_y();
    match &r.save {
        Save::Saved(backend) => {
            let where_ = match backend {
                Backend::Keychain => "Saved in Keychain",
                Backend::Memory => "Saved for this session (memory store)",
            };
            keychain = keychain.child(
                row()
                    .key("secret_reveal/saved")
                    .role("status")
                    .label(where_)
                    .gap(6.0)
                    .center_y()
                    .child(
                        rune::icon(k.glyph.check_small, 14.0)
                            .color(vcx.th.t.status(crate::theme::StatusHue::Running))
                            .a11y_hidden(),
                    )
                    .child(text(where_).font(k.ty.ui).color(c.text_base).a11y_hidden()),
            );
        }
        save_state => {
            let busy = matches!(save_state, Save::Saving(_));
            keychain = keychain.child(
                Button::new(if busy {
                    "Saving…"
                } else if r.replacing {
                    "Replace keychain entry"
                } else {
                    "Save to keychain"
                })
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(move |s: &mut AppState| save(s, access))
                .build(k)
                .key("secret_reveal/keychain"),
            );
            if busy {
                keychain = keychain.child(Spinner::new().size(14.0).build(k));
            }
            keychain = keychain.child(
                text("Query tabs on this service use it.")
                    .font(k.ty.small)
                    .color(c.text_faint),
            );
        }
    }
    let mut body = col()
        .key("secret_reveal")
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(
            text(if r.reset {
                "The old password no longer works. ClickHouse Cloud shows the new one once: copy \
                 it or save it now."
            } else {
                "ClickHouse Cloud shows this password once. Copy it or save it now."
            })
            .key("secret_reveal/lead")
            .font(k.ty.ui)
            .color(c.text_muted)
            .wrap(),
        )
        .child(user)
        .child(pass);
    if let Some((what, _)) = &r.also {
        let what = what.clone();
        // The password's copy control, so both secrets copy the same way (FU-12 11).
        let copy_also = IconButton::new(if r.also_copied {
            k.glyph.check_small
        } else {
            k.glyph.copy
        })
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(format!("Copy {what}"))
        .help(format!(
            "Copy the connection {what} (it contains the password; cleared from the clipboard after a minute)"
        ))
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(r) = access(s).as_mut()
                && let Some((_, v)) = &r.also
            {
                let _ = tx.copy_secret(v.expose().to_owned(), COPY_CLEAR);
                r.also_copied = true;
            }
        })
        .build(k)
        .key("secret_reveal/copy-also");
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(label(&what))
                .child(value_box(
                    text("Contains the password · copy only")
                        .font(k.ty.ui)
                        .color(c.text_muted)
                        .truncate()
                        .shrink(),
                ))
                .child(copy_also),
        );
    }
    body = body.child(keychain);
    if let Save::Failed(e) = &r.save {
        body = body.child(
            text(format!("Couldn't save it: {e}"))
                .key("secret_reveal/error")
                .role("alert")
                .font(k.ty.ui)
                .color(c.danger.fg)
                .wrap(),
        );
    }
    if r.confirming {
        body = body.child(
            col()
                .key("secret_reveal/confirm")
                .role("alert")
                .label(LOSE_IT)
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .radius(6.0)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .child(
                    text(LOSE_IT)
                        .font(k.ty.ui)
                        .color(c.text_base)
                        .wrap()
                        .a11y_hidden(),
                )
                .child(
                    row()
                        .gap(8.0)
                        .child(spacer())
                        .child(
                            Button::new("Go back")
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut AppState| {
                                    with(s, access, |r| r.confirming = false)
                                })
                                .build(k)
                                .key("secret_reveal/confirm/back"),
                        )
                        .child(
                            Button::new("Close without saving")
                                .variant(ButtonVariant::Danger)
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut AppState| *access(s) = None)
                                .build(k)
                                .key("secret_reveal/confirm/discard"),
                        ),
                ),
        );
    } else {
        body = body.child(
            row().w_full().child(spacer()).child(
                Button::new("Done")
                    .variant(ButtonVariant::Submit)
                    .on_press(move |s: &mut AppState| done(s, access))
                    .build(k)
                    .key("secret_reveal/done"),
            ),
        );
    }
    Dialog::new(KEY, format!("Save the password for {}", r.name))
        .open(true)
        .fit()
        .width(480.0)
        .click_outside(false)
        .on_close(move |s: &mut AppState| done(s, access))
        .child(body)
        .mount(k, vcx.layer);
}
