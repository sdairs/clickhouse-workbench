//! "Use an API key": Key ID and a masked Secret, where chctl will save them, and the PTY login
//! ([`super::api_key`]) behind Sign in. Exit 4 shows `cloud_auth/key/error` and changes nothing;
//! success closes the dialog and re-checks the status.

use std::path::Path;
use std::time::Duration;

use rune::{TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Spinner, TextInput};
use wb_chctl::Secret;
use wb_chctl::models::cloud_auth::Whoami;

use super::api_key::{
    DirectKeyLogin, KeyOutcome, KeyRequest, LoginDriver, PtyLogin, RealSpawner, ScriptedSpawner,
};
use super::state::Reason;
use super::status::{Backend, app_cloud_cwd};
use crate::feature::ViewCtx;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

/// Where API keys come from.
pub const DOCS_URL: &str = "https://clickhouse.com/docs/cloud/manage/openapi";

/// The dialog's state (`CloudAuthState::key`). The fields exist while it is closed, so the
/// inputs always have something to edit.
pub struct KeyDialog {
    pub open: bool,
    pub key_id: TextEdit,
    /// Secure: no undo, copy, IME or accessibility value; wiped on drop.
    pub secret: TextEdit,
    pub error: Option<String>,
    pub driver: Option<Box<dyn LoginDriver>>,
    /// When true on a real `Backend::Tokio`, fall back to the legacy interactive PTY login.
    pub use_pty: bool,
}

impl Default for KeyDialog {
    fn default() -> Self {
        KeyDialog {
            open: false,
            key_id: TextEdit::new(""),
            secret: TextEdit::new("").secure(),
            error: None,
            driver: None,
            use_pty: false,
        }
    }
}

impl KeyDialog {
    pub fn busy(&self) -> bool {
        self.driver.as_ref().is_some_and(|d| d.running())
    }
}

/// Opens the dialog.
pub fn open(s: &mut AppState) {
    s.cloud_auth.popover_open = false;
    let k = &mut s.cloud_auth.key;
    k.open = true;
    k.error = None;
    s.cloud_auth.changed();
}

/// Closes it: kills a running login, wipes the secret.
pub fn close(s: &mut AppState) {
    let k = &mut s.cloud_auth.key;
    if let Some(d) = k.driver.as_mut() {
        d.cancel();
    }
    k.driver = None;
    k.open = false;
    k.error = None;
    k.secret = TextEdit::new("").secure();
    s.cloud_auth.changed();
}

/// The driver for this app: a scripted PTY on a fake (keeping existing scenario fixtures
/// passing), else [`DirectKeyLogin`] over `Chctl` (or [`PtyLogin`] when `use_pty` is set).
fn driver(s: &AppState) -> Result<Box<dyn LoginDriver>, String> {
    let none = || "clickhousectl isn't available yet.".to_owned();
    if let Some(fake) = s.services.fake() {
        let wake = crate::services::wake(&s.services);
        return Ok(Box::new(PtyLogin::new(
            Box::new(ScriptedSpawner(fake.clone())),
            "clickhousectl".into(),
            Some(crate::services::sink(s)),
            wake,
        )));
    }
    match s.cloud_auth.backend.as_ref() {
        Some(Backend::Tokio {
            rt,
            chctl,
            bin,
            wake,
            sink,
        }) => {
            if s.cloud_auth.key.use_pty {
                let Some(bin) = bin else {
                    return Err(none());
                };
                Ok(Box::new(PtyLogin::new(
                    Box::new(crate::services::budgeted_spawner(s, RealSpawner)),
                    bin.clone(),
                    Some(sink.clone()),
                    wake.clone(),
                )))
            } else {
                Ok(Box::new(DirectKeyLogin::new(
                    rt.clone(),
                    chctl.clone(),
                    wake.clone(),
                )))
            }
        }
        _ => Err(none()),
    }
}

/// If the Key ID input holds a pasted `.env` block or `KEY:SECRET` pair, populates both
/// fields and clears the raw pasted text from the visible Key ID field.
pub fn apply_paste(s: &mut AppState) -> bool {
    let Some((key, secret)) = super::paste::parse_key_paste(&s.cloud_auth.key.key_id.text) else {
        return false;
    };
    s.cloud_auth.key.key_id = TextEdit::new(key);
    s.cloud_auth.key.secret = TextEdit::new(secret.expose()).secure();
    s.cloud_auth.key.error = None;
    s.cloud_auth.changed();
    true
}

/// Sign in: takes the secret out of its field (the field is wiped) and starts the login.
pub fn submit(s: &mut AppState) {
    if s.cloud_auth.key.busy() {
        return;
    }
    apply_paste(s);
    let key = s.cloud_auth.key.key_id.text.trim().to_owned();
    if key.is_empty() {
        s.cloud_auth.key.error = Some("Enter the API key ID.".to_owned());
        return;
    }
    if s.cloud_auth.key.secret.text.is_empty() {
        s.cloud_auth.key.error = Some("Enter the API key secret.".to_owned());
        return;
    }
    let secret = Secret::new(std::mem::take(&mut s.cloud_auth.key.secret.text));
    s.cloud_auth.key.secret = TextEdit::new("").secure();
    let mut d = match driver(s) {
        Ok(d) => d,
        Err(e) => {
            s.cloud_auth.key.error = Some(e);
            return;
        }
    };
    let cwd = app_cloud_cwd(s);
    let now = s.cloud_auth.now;
    d.start(KeyRequest { key, secret, cwd }, now);
    let k = &mut s.cloud_auth.key;
    k.error = None;
    k.driver = Some(d);
    s.cloud_auth.changed();
}

/// Steps the login. True when the dialog changed.
pub fn poll(s: &mut AppState, now: f64) -> bool {
    let Some(d) = s.cloud_auth.key.driver.as_mut() else {
        return false;
    };
    let Some(outcome) = d.poll(now) else {
        return false;
    };
    s.cloud_auth.key.driver = None;
    match outcome {
        KeyOutcome::Saved(report) => {
            let name = match &report.identity {
                Some(Whoami::ApiKey(k)) => k.name.clone(),
                _ => None,
            };
            done(
                s,
                ToastKind::Success,
                "Signed in with an API key",
                format!(
                    "{} · read/write, this project only",
                    name.unwrap_or_else(|| "API key".to_owned())
                ),
            );
        }
        KeyOutcome::SavedUnverified { warning, .. } => {
            done(s, ToastKind::Info, "API key saved, not verified", warning);
        }
        KeyOutcome::Rejected { message } => {
            // chctl's message usually says it saved nothing; say it once.
            let lead = if message.contains("not saved") {
                "The API rejected this key."
            } else {
                "The API rejected this key. Nothing was saved."
            };
            s.cloud_auth.key.error = Some(format!("{lead}\n{}", message.trim_end()));
        }
        KeyOutcome::Failed { message } => s.cloud_auth.key.error = Some(message),
        KeyOutcome::NoResponse { last_line } => {
            s.cloud_auth.key.error = Some(if last_line.is_empty() {
                "Login did not respond.".to_owned()
            } else {
                format!("Login did not respond. Last output: {last_line}")
            });
        }
    }
    s.cloud_auth.changed();
    true
}

fn done(s: &mut AppState, kind: ToastKind, title: &str, body: String) {
    close(s);
    s.cloud_auth.key.key_id = TextEdit::new("");
    s.toasts.push(ToastSpec {
        key: "cloud_auth-key-saved".to_owned(),
        title: title.to_owned(),
        body: Some(body),
        kind,
        action: None,
    });
    super::status::request(s, Reason::Login);
}

/// When `poll` next needs a frame.
pub fn deadline(s: &AppState) -> Option<f64> {
    s.cloud_auth.key.driver.as_ref()?.deadline()
}

/// "~/acme" for a path under `$HOME`; the path otherwise.
pub fn display_path(p: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty())
        && let Ok(rest) = p.strip_prefix(Path::new(&home))
    {
        return if rest.as_os_str().is_empty() {
            "~".to_owned()
        } else {
            format!("~/{}", rest.display())
        };
    }
    p.display().to_string()
}

/// Where chctl saves a key for this app as it is now.
pub fn where_saved(s: &AppState) -> String {
    match s.projects.active_path() {
        Some(p) => format!(
            "Saved by clickhousectl in {}/.clickhouse/credentials.json — this project only.",
            display_path(p)
        ),
        None => "Saved by clickhousectl in Workbench's home folder \
                 (~/.clickhouse/workbench/home) — used while no project is open."
            .to_owned(),
    }
}

/// The dialog, while open.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let kd = &s.cloud_auth.key;
    if !kd.open {
        return;
    }
    let k = vcx.th.kit;
    let c = &k.c;
    let busy = kd.busy();
    let label = |t: &str| {
        text(t.to_owned())
            .font(k.ty.small_medium)
            .color(c.text_base)
    };
    let id_input = TextInput::new(&kd.key_id)
        .label("Key ID")
        .placeholder("Key ID or paste .env")
        .on_edit(|s: &mut AppState| &mut s.cloud_auth.key.key_id)
        .on_change(|s: &mut AppState, _tx: &mut Tx| {
            apply_paste(s);
        })
        .build(k)
        .w_full()
        .key("cloud_auth/key/id");
    let secret_input = TextInput::new(&kd.secret)
        .label("Secret")
        .placeholder("Secret")
        .on_edit(|s: &mut AppState| &mut s.cloud_auth.key.secret)
        .on_submit(|s: &mut AppState, _: &mut Tx| submit(s))
        .build(k)
        .w_full()
        .key("cloud_auth/key/secret");
    let docs = Button::new("Create API keys")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press_tx(|_: &mut AppState, tx: &mut Tx| {
            if let Err(e) = tx.open_url(DOCS_URL) {
                log::warn!("cloud_auth: can't open {DOCS_URL}: {e}");
            }
        })
        .build(k)
        .key("cloud_auth/key/docs");
    let mut body = col()
        .key("cloud_auth/key")
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(
            text("An API key can read and write: start, stop, scale, create and delete services.")
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap(),
        )
        .child(col().gap(6.0).child(label("Key ID")).child(id_input))
        .child(col().gap(6.0).child(label("Secret")).child(secret_input))
        .child(
            text(where_saved(s))
                .key("cloud_auth/key/where")
                .font(k.ty.small)
                .color(c.text_faint)
                .wrap(),
        );
    if let Some(e) = &kd.error {
        body = body.child(
            col()
                .key("cloud_auth/key/error")
                .role("alert")
                .label(e.clone())
                .w_full()
                .padding(10.0)
                .radius(6.0)
                .fill(c.danger.bg)
                .border(1.0, c.danger.border)
                .children(e.lines().filter(|l| !l.trim().is_empty()).map(|l| {
                    text(l.to_owned())
                        .font(k.ty.ui)
                        .color(c.danger.fg)
                        .wrap()
                        .a11y_hidden()
                })),
        );
    }
    let cancel = Button::new("Cancel")
        .variant(ButtonVariant::Outline)
        .on_press(close)
        .build(k)
        .key("cloud_auth/key/cancel");
    let submit_btn = Button::new(if busy { "Signing in…" } else { "Sign in" })
        .variant(ButtonVariant::Submit)
        .disabled(busy)
        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
            submit(s);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key("cloud_auth/key/submit");
    let mut buttons = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(docs)
        .child(rune::spacer());
    if busy {
        buttons = buttons.child(Spinner::new().size(14.0).build(k));
    }
    body = body.child(buttons.child(cancel).child(submit_btn));
    Dialog::new("cloud_auth/key-dialog", "Use an API key")
        .open(true)
        .fit()
        .width(460.0)
        .click_outside(false)
        .on_close(close)
        .child(body)
        .mount(k, vcx.layer);
}
