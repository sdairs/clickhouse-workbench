//! The OAuth device login (`cloud auth login --json`, no TTY needed): a dialog that shows the
//! device code chctl prints before its JSON, waits while the person approves in the browser chctl
//! opened, and lands the trailing `{ saved, identity, verification }` report.
//!
//! Headless runs answer from the fake at once, then hold the exit for [`INLINE_APPROVAL_SECS`]
//! (virtual time), standing in for the person approving, so scenes and scripts see the code.

use std::sync::mpsc;
use std::time::Duration;

use rune::{El, TextStyle, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Spinner};
use wb_chctl::models::cloud_auth::{LoginReport, Whoami, parse_device_prompt, trailing_json};
use wb_chctl::{ChctlError, Invocation, StreamEvent};

use super::state::Reason;
use super::status::{Backend, app_cloud_cwd};
use crate::feature::ViewCtx;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

/// Invocation timeout: the device code lives for at most this long.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// With no `Code:` line by then, show what chctl printed.
pub const NO_CODE_SECS: f64 = 20.0;
/// Headless: how long the fake's answer waits, as if the person were approving.
pub const INLINE_APPROVAL_SECS: f64 = 3.0;

enum Event {
    Line(String),
    Exit(Result<(), ChctlError>),
}

enum Run {
    /// From the fake: the exit lands at `at`.
    Inline {
        exit: Option<Result<(), ChctlError>>,
        at: f64,
    },
    Tokio {
        rx: mpsc::Receiver<Event>,
        task: tokio::task::JoinHandle<()>,
    },
}

impl Drop for Run {
    /// Cancel: dropping the task drops the `LineStream`, which kills chctl; nothing is saved.
    fn drop(&mut self) {
        if let Run::Tokio { task, .. } = self {
            task.abort();
        }
    }
}

/// The dialog's state.
pub struct OAuthDialog {
    /// Every stdout line so far.
    pub lines: Vec<String>,
    /// The device code and URL, once printed.
    pub prompt: Option<(String, String)>,
    /// Exit 1 (or any failure): the message, with "Try again".
    pub error: Option<String>,
    pub started: f64,
    /// No code after [`NO_CODE_SECS`]: chctl's raw output shows.
    pub show_raw: bool,
    run: Option<Run>,
}

/// `cloud auth login --json` in the Cloud cwd.
pub fn invocation(s: &AppState) -> Invocation {
    let inv = Invocation::new(["cloud", "auth", "login"])
        .json()
        .timeout(LOGIN_TIMEOUT)
        .label("Sign in to ClickHouse Cloud");
    match app_cloud_cwd(s) {
        Some(d) => inv.cwd(d),
        None => inv,
    }
}

/// Opens the dialog and starts the login.
pub fn start(s: &mut AppState, now: f64) {
    s.cloud_auth.popover_open = false;
    let inv = invocation(s);
    let mut d = OAuthDialog {
        lines: Vec::new(),
        prompt: None,
        error: None,
        started: now,
        show_raw: false,
        run: None,
    };
    match s.cloud_auth.backend.as_ref() {
        None => d.error = Some("clickhousectl isn't available yet.".to_owned()),
        Some(Backend::Inline(fake)) => {
            let (lines, exit) = match fake.respond_now(&inv) {
                Ok(out) => (out.stdout.lines().map(str::to_owned).collect(), Ok(())),
                Err(e) => (Vec::new(), Err(e)),
            };
            d.prompt = parse_device_prompt(&lines);
            d.lines = lines;
            d.run = Some(Run::Inline {
                exit: Some(exit),
                at: now + INLINE_APPROVAL_SECS,
            });
        }
        Some(Backend::Tokio {
            rt, chctl, wake, ..
        }) => {
            let (tx, rx) = mpsc::channel();
            let (chctl, wake) = (chctl.clone(), wake.clone());
            let task = rt.spawn(async move {
                let send = |e: Event| {
                    let _ = tx.send(e);
                    wake();
                };
                match chctl.stream_lines(inv).await {
                    Err(e) => send(Event::Exit(Err(e))),
                    Ok(mut ls) => {
                        while let Some(ev) = ls.next().await {
                            match ev {
                                StreamEvent::Line(l) => send(Event::Line(l)),
                                StreamEvent::Exit(r) => {
                                    send(Event::Exit((*r).map(|_| ())));
                                    return;
                                }
                            }
                        }
                        send(Event::Exit(Err(ChctlError::Cancelled)));
                    }
                }
            });
            d.run = Some(Run::Tokio { rx, task });
        }
    }
    s.cloud_auth.oauth = Some(d);
    s.cloud_auth.changed();
}

/// Cancel: kills chctl (nothing is saved) and closes the dialog.
pub fn cancel(s: &mut AppState) {
    s.cloud_auth.oauth = None;
    s.cloud_auth.changed();
}

/// Lands lines and the exit. True when the dialog changed.
pub fn poll(s: &mut AppState, now: f64) -> bool {
    let Some(d) = s.cloud_auth.oauth.as_mut() else {
        return false;
    };
    let mut changed = false;
    let mut exit = None;
    match d.run.as_mut() {
        None => {}
        Some(Run::Inline { exit: e, at }) => {
            if now >= *at {
                exit = e.take();
            }
        }
        Some(Run::Tokio { rx, .. }) => {
            for ev in rx.try_iter() {
                match ev {
                    Event::Line(l) => {
                        d.lines.push(l);
                        changed = true;
                    }
                    Event::Exit(r) => exit = Some(r),
                }
            }
            if changed && d.prompt.is_none() {
                d.prompt = parse_device_prompt(&d.lines);
            }
        }
    }
    if d.prompt.is_none() && !d.show_raw && now - d.started >= NO_CODE_SECS {
        d.show_raw = true;
        changed = true;
    }
    let Some(result) = exit else {
        return changed;
    };
    d.run = None;
    match result {
        Ok(()) => succeed(s),
        Err(e) => {
            if let Some(d) = s.cloud_auth.oauth.as_mut() {
                d.error = Some(failure_message(&e));
            }
        }
    }
    true
}

/// When `poll` next needs a frame.
pub fn deadline(s: &AppState) -> Option<f64> {
    let d = s.cloud_auth.oauth.as_ref()?;
    match &d.run {
        Some(Run::Inline { at, .. }) => Some(*at),
        Some(Run::Tokio { .. }) if d.prompt.is_none() && !d.show_raw => {
            Some(d.started + NO_CODE_SECS)
        }
        _ => None,
    }
}

fn failure_message(e: &ChctlError) -> String {
    match e {
        ChctlError::Runtime { message, .. } | ChctlError::AuthRequired { message, .. } => {
            message.clone()
        }
        ChctlError::Timeout => "Sign-in timed out.".to_owned(),
        ChctlError::Cancelled => "Sign-in was cancelled.".to_owned(),
        other => other.to_string(),
    }
}

/// Exit 0: read the report, close, re-check.
fn succeed(s: &mut AppState) {
    let report = s.cloud_auth.oauth.as_ref().and_then(|d| {
        let v = trailing_json(&d.lines.join("\n"))?;
        serde_json::from_value::<LoginReport>(v).ok()
    });
    s.cloud_auth.oauth = None;
    let who = match report.as_ref().and_then(|r| r.identity.as_ref()) {
        Some(Whoami::User(u)) => u.email.clone().or_else(|| u.name.clone()),
        _ => None,
    };
    s.toasts.push(ToastSpec {
        key: "cloud_auth-signed-in".to_owned(),
        title: "Signed in to ClickHouse Cloud".to_owned(),
        body: Some(match who {
            Some(w) => format!("{w} · read-only (OAuth)"),
            None => "Read-only (OAuth)".to_owned(),
        }),
        kind: ToastKind::Success,
        action: None,
    });
    super::status::request(s, Reason::Login);
}

/// The dialog, while open.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(d) = &s.cloud_auth.oauth else {
        return;
    };
    let k = vcx.th.kit;
    let c = &k.c;
    let mut body = col()
        .key("cloud_auth/oauth")
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(14.0);
    if let Some(err) = &d.error {
        body = body.child(
            text(err.clone())
                .key("cloud_auth/oauth/error")
                .font(k.ty.ui)
                .color(c.danger.fg)
                .wrap(),
        );
        let retry = Button::new("Try again")
            .variant(ButtonVariant::Submit)
            .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                let now = s.cloud_auth.now;
                start(s, now);
                tx.wake_after(Duration::ZERO);
            })
            .build(k)
            .key("cloud_auth/oauth/retry");
        let close = Button::new("Close")
            .variant(ButtonVariant::Outline)
            .on_press(cancel)
            .build(k)
            .key("cloud_auth/oauth/cancel");
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(close)
                .child(retry),
        );
    } else {
        body = body.child(
            text("Sign-in with the browser is read-only: you can see organizations and services. To start, stop or create services, use an API key.")
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap(),
        );
        match &d.prompt {
            Some((code, url)) => body = body.child(code_block(k, code, url)),
            None if d.show_raw => {
                let lines = d
                    .lines
                    .iter()
                    .map(|l| text(l.clone()).font(k.ty.mono).color(c.text_base).wrap());
                body = body.child(
                    col()
                        .key("cloud_auth/oauth/output")
                        .w_full()
                        .gap(2.0)
                        .padding(10.0)
                        .radius(6.0)
                        .fill(c.bg_deep)
                        .border(1.0, c.border_muted)
                        .children(lines),
                );
            }
            None => {}
        }
        let waiting = if d.prompt.is_some() {
            "Waiting for approval in the browser…"
        } else {
            "Starting sign-in…"
        };
        body = body.child(
            row()
                .key("cloud_auth/oauth/waiting")
                .gap(8.0)
                .center_y()
                .child(Spinner::new().size(14.0).build(k))
                .child(text(waiting).font(k.ty.ui).color(c.text_muted)),
        );
        let cancel_btn = Button::new("Cancel")
            .variant(ButtonVariant::Outline)
            .on_press(cancel)
            .build(k)
            .key("cloud_auth/oauth/cancel");
        body = body.child(row().w_full().justify_end().child(cancel_btn));
    }
    Dialog::new("cloud_auth/oauth-dialog", "Sign in to ClickHouse Cloud")
        .open(true)
        .fit()
        .width(460.0)
        .click_outside(false)
        .on_close(cancel)
        .child(body)
        .mount(k, vcx.layer);
}

fn code_block(k: &rune_kit::Kit, code: &str, url: &str) -> El {
    let c = &k.c;
    let big = TextStyle::new(28.0, 600.0).mono().lh(34.0);
    let copy_code = code.to_owned();
    let copy = Button::new("Copy")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(copy_code.clone()))
        .build(k)
        .key("cloud_auth/oauth/copy");
    let open_url = url.to_owned();
    let open = Button::new("Open browser again")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
            if let Err(e) = tx.open_url(&open_url) {
                log::warn!("cloud_auth: can't open the sign-in page: {e}");
            }
        })
        .build(k)
        .key("cloud_auth/oauth/open");
    col()
        .w_full()
        .gap(10.0)
        .padding(14.0)
        .radius(8.0)
        .fill(c.bg_deep)
        .border(1.0, c.border_muted)
        .child(text("Your code").font(k.ty.small).color(c.text_faint))
        .child(
            text(code.to_owned())
                .key("cloud_auth/oauth/code")
                .font(big)
                .color(c.text_strong),
        )
        .child(
            text(url.to_owned())
                .key("cloud_auth/oauth/url")
                .font(k.ty.small)
                .color(c.text_muted)
                .truncate(),
        )
        .child(row().gap(8.0).child(copy).child(open))
}
