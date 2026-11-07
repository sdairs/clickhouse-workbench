//! The password chctl generated for a Postgres instance, which `start` prints once.
//!
//! - **Fresh** instance (not in the last list): a dialog (`local_postgres/password`,
//!   `.click_outside(false)`) with the user, database and port, the masked password with Reveal
//!   and Copy, and "Save to keychain" (WB-048 `SecretStore::set(id, Password, ..)` under the
//!   target's id). It holds WB-018's [`SecretReveal`] (redaction while shown, masked value in the
//!   tree only after Reveal, secret copy, the save off the UI thread, "Done" asking first when
//!   nothing was kept); only the view is this feature's, because the wording is local, not Cloud.
//! - **Resumed** instance: no dialog. The start's toast offers "Save password to keychain"
//!   (`local_pg.save-password`) only once a keychain read says there is no entry for it.

use std::sync::mpsc;

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, Spinner,
};
use wb_chctl::models::local_postgres::PostgresStart;
use wb_core::secrets::{Backend, Redactor, Secret, SecretError, SecretKind};
use wb_core::{JobId, TargetId};

use super::toast_key;
use crate::feature::ViewCtx;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;
use crate::widgets::secret_reveal::{COPY_CLEAR, MASK, Save, SecretReveal};

pub const KEY: &str = "local_postgres/password";
/// What Done asks when the password was neither saved nor copied.
pub const LOSE_IT: &str =
    "You won't see this password here again. Write .env can still put it in a file later.";
/// The toast action that saves a resumed instance's password.
pub const SAVE_ACTION: &str = "local_pg.save-password";

/// The dialog's state: WB-018's reveal plus what the start reported.
pub struct Reveal {
    pub secret: SecretReveal,
    pub database: String,
    pub port: Option<u16>,
}

/// A resumed instance's password while the app asks the keychain whether it has one.
pub struct Resumed {
    pub job: JobId,
    pub target: TargetId,
    pub name: String,
    pub line: String,
    secret: Secret,
    check: Option<mpsc::Receiver<bool>>,
    saving: Option<mpsc::Receiver<Result<(), SecretError>>>,
    saved: bool,
    /// The keychain had none: the toast offers to save.
    pub offered: bool,
}

impl Drop for Resumed {
    fn drop(&mut self) {
        if !self.saved {
            Redactor::global().forget(&self.secret);
        }
    }
}

fn key(part: &str) -> String {
    format!("{KEY}/{part}")
}

/// Opens the dialog on a fresh instance's password (a toast says when chctl returned none).
pub fn open(s: &mut AppState, target: TargetId, name: String, started: PostgresStart) {
    let PostgresStart {
        password,
        user,
        database,
        port,
        ..
    } = started;
    let Some(pw) = password else {
        s.toasts.push(ToastSpec {
            key: format!("local_postgres-no-password-{}", target.key()),
            title: format!("Started {name}: no password was returned"),
            body: Some("Write .env puts its connection details in a file.".into()),
            kind: ToastKind::Info,
            action: None,
        });
        return;
    };
    let store = super::secret_store(s);
    let user = if user.is_empty() {
        "postgres".to_owned()
    } else {
        user
    };
    s.local_postgres.reveal = Some(Reveal {
        secret: SecretReveal::new(target, name, user, pw, store),
        database: if database.is_empty() {
            "postgres".to_owned()
        } else {
            database
        },
        port,
    });
}

/// A resumed start: asks the keychain (off the UI thread in a window) whether it holds a
/// password for `target`; [`poll_resumed`] then posts the toast.
pub fn resumed(s: &mut AppState, job: JobId, target: TargetId, name: String, st: PostgresStart) {
    let Some(secret) = st.password.clone() else {
        return;
    };
    Redactor::global().register(&secret);
    let store = super::secret_store(s);
    let (tx, rx) = mpsc::channel();
    let id = target.clone();
    let ask = move || {
        let has = matches!(store.get(&id, SecretKind::Password), Ok(Some(_)));
        let _ = tx.send(has);
    };
    match s.services.runtime_handle() {
        Some(rt) => {
            let wake = crate::services::wake(&s.services);
            rt.spawn_blocking(move || {
                ask();
                wake();
            });
        }
        None => ask(),
    }
    s.local_postgres.resumed = Some(Resumed {
        job,
        target,
        name,
        line: super::started_line(&st.major(), st.port),
        secret,
        check: Some(rx),
        saving: None,
        saved: false,
        offered: false,
    });
}

/// Lands the keychain check and a save in flight. True when anything changed.
pub fn poll_resumed(s: &mut AppState) -> bool {
    let Some(r) = s.local_postgres.resumed.as_mut() else {
        return false;
    };
    if let Some(rx) = &r.check {
        let has = match rx.try_recv() {
            Ok(has) => has,
            Err(mpsc::TryRecvError::Empty) => return false,
            // No answer: offer the save, which replaces nothing worse than a missing entry.
            Err(mpsc::TryRecvError::Disconnected) => false,
        };
        r.check = None;
        if has {
            s.local_postgres.resumed = None;
            return true;
        }
        r.offered = true;
        let spec = ToastSpec {
            key: toast_key(r.job),
            title: format!("Started {}", r.name),
            body: Some(r.line.clone()),
            kind: ToastKind::Success,
            action: Some(("Save password to keychain", SAVE_ACTION)),
        };
        s.toasts.push(spec);
        return true;
    }
    if let Some(rx) = &r.saving {
        let res = match rx.try_recv() {
            Ok(res) => res,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(SecretError::Other("the save didn't finish".into()))
            }
        };
        let (job, name) = (r.job, r.name.clone());
        let spec = match res {
            Ok(()) => {
                r.saved = true;
                ToastSpec {
                    key: toast_key(job),
                    title: format!("Saved the password for {name}"),
                    body: None,
                    kind: ToastKind::Success,
                    action: None,
                }
            }
            Err(e) => ToastSpec {
                key: toast_key(job),
                title: format!("Couldn't save the password for {name}"),
                body: Some(e.to_string()),
                kind: ToastKind::Failure,
                action: None,
            },
        };
        s.local_postgres.resumed = None;
        s.toasts.push(spec);
        return true;
    }
    false
}

/// `local_pg.save-password`: whether a resumed password waits to be saved.
pub fn can_save(s: &AppState) -> Result<(), &'static str> {
    match &s.local_postgres.resumed {
        Some(r) if r.offered && r.saving.is_none() => Ok(()),
        _ => Err("No new password to save"),
    }
}

/// Saves the resumed instance's password under its target.
pub fn save_resumed(s: &mut AppState) {
    if can_save(s).is_err() {
        return;
    }
    let store = super::secret_store(s);
    let rt = s.services.runtime_handle();
    let wake = crate::services::wake(&s.services);
    let Some(r) = s.local_postgres.resumed.as_mut() else {
        return;
    };
    let (tx, rx) = mpsc::channel();
    let (id, secret) = (r.target.clone(), r.secret.clone());
    let save = move || {
        let _ = tx.send(store.set(&id, SecretKind::Password, &secret));
    };
    match rt {
        Some(rt) => {
            rt.spawn_blocking(move || {
                save();
                wake();
            });
        }
        None => save(),
    }
    r.saving = Some(rx);
}

fn with(s: &mut AppState, f: impl FnOnce(&mut Reveal)) {
    if let Some(r) = s.local_postgres.reveal.as_mut() {
        f(r);
    }
}

/// Done: closes, or asks first when the password was neither saved nor copied.
pub fn done(s: &mut AppState) {
    let slot = &mut s.local_postgres.reveal;
    match slot.as_mut() {
        Some(r) if !r.secret.kept() && !r.secret.confirming => r.secret.confirming = true,
        Some(_) => *slot = None,
        None => {}
    }
}

/// "Save to keychain".
pub fn save(s: &mut AppState) {
    let rt = s.services.runtime_handle();
    let wake = crate::services::wake(&s.services);
    with(s, |r| r.secret.start_save(rt, wake));
}

/// The dialog, while `r` is open.
pub fn overlay(r: &Reveal, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let c = &k.c;
    let sr = &r.secret;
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
            .min_w(0.0)
            .h(32.0)
            .px(10.0)
            .center_y()
            .radius(6.0)
            .fill(c.layer_01)
            .border(1.0, c.border_muted)
            .child(content)
    };
    let plain = |part: &str, name: &str, v: String| {
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(label(name))
            .child(value_box(
                text(v)
                    .key(key(part))
                    .font(k.ty.mono)
                    .color(c.text_base)
                    .selectable(true)
                    .selection_color(k.selection()),
            ))
    };
    let shown = if sr.revealed {
        text(sr.secret().expose().to_owned())
            .key(key("value"))
            .font(k.ty.mono)
            .color(c.text_strong)
            .selectable(true)
            .selection_color(k.selection())
            .wrap_anywhere()
            .shrink()
    } else {
        text(MASK)
            .key(key("value"))
            .label("Password hidden")
            .font(k.ty.mono)
            .color(c.text_muted)
    };
    let reveal = Button::new(if sr.revealed { "Hide" } else { "Reveal" })
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut AppState| with(s, |r| r.secret.revealed = !r.secret.revealed))
        .build(k)
        .key(key("reveal"));
    let copy = IconButton::new(if sr.copied {
        k.glyph.check_small
    } else {
        k.glyph.copy
    })
    .variant(IconButtonVariant::GhostMuted)
    .control_size(ControlSize::Small)
    .label("Copy password")
    .help("Copy password (cleared from the clipboard after a minute)")
    .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
        if let Some(r) = s.local_postgres.reveal.as_mut() {
            let _ = tx.copy_secret(r.secret.secret().expose().to_owned(), COPY_CLEAR);
            r.secret.copied = true;
            r.secret.confirming = false;
        }
    })
    .build(k)
    .key(key("copy"));
    let pass = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(label("Password"))
        .child(value_box(shown))
        .child(reveal)
        .child(copy);

    let mut keychain = row().w_full().gap(8.0).center_y();
    match &sr.save {
        Save::Saved(backend) => {
            let where_ = match backend {
                Backend::Keychain => "Saved in Keychain",
                Backend::Memory => "Saved for this session (memory store)",
            };
            keychain = keychain.child(
                row()
                    .key(key("saved"))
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
        state => {
            let busy = matches!(state, Save::Saving(_));
            keychain = keychain.child(
                Button::new(if busy {
                    "Saving…"
                } else {
                    "Save to keychain"
                })
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(save)
                .build(k)
                .key(key("keychain")),
            );
            if busy {
                keychain = keychain.child(Spinner::new().size(14.0).build(k));
            }
        }
    }
    let port = r
        .port
        .map_or_else(|| "chosen by clickhousectl".to_owned(), |p| p.to_string());
    let mut body = col()
        .key(KEY)
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(
            text(
                "clickhousectl generated this password and shows it once. Copy it or save it now.",
            )
            .font(k.ty.ui)
            .color(c.text_muted)
            .wrap(),
        )
        .child(plain("user", "User", sr.username.clone()))
        .child(plain("database", "Database", r.database.clone()))
        .child(plain("port", "Port", port))
        .child(pass)
        .child(keychain);
    if let Save::Failed(e) = &sr.save {
        body = body.child(
            text(format!("Couldn't save it: {e}"))
                .key(key("error"))
                .role("alert")
                .font(k.ty.ui)
                .color(c.danger.fg)
                .wrap(),
        );
    }
    body = body.child(if sr.confirming {
        confirm(vcx)
    } else {
        row().w_full().child(spacer()).child(
            Button::new("Done")
                .variant(ButtonVariant::Submit)
                .on_press(done)
                .build(k)
                .key(key("done")),
        )
    });
    Dialog::new(KEY, format!("Save the password for {}", sr.name))
        .open(true)
        .fit()
        .width(480.0)
        .click_outside(false)
        .on_close(done)
        .child(body)
        .build(k, vcx.layer);
}

fn confirm(vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let c = &k.c;
    col()
        .key(key("confirm"))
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
                        .on_press(|s: &mut AppState| with(s, |r| r.secret.confirming = false))
                        .build(k)
                        .key(key("confirm/back")),
                )
                .child(
                    Button::new("Close without saving")
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut AppState| s.local_postgres.reveal = None)
                        .build(k)
                        .key(key("confirm/discard")),
                ),
        )
}
