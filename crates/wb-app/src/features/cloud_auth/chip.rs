//! The toolbar chip (`cloud_auth/chip`) and its popover (`cloud_auth/popover`). The sidebar's
//! "Cloud" section is [`super::section`].

use std::time::Duration;

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Placement, Popover};
use wb_chctl::models::cloud_auth::{AuthScope, AuthSource, AuthState, Verification, Whoami};
use wb_core::{Confirmation, RefreshKind, ScopeHealth};

use super::key_dialog::{self, display_path};
use super::state::{Check, Logout, Reason, chip_label};
use super::{oauth, status};
use crate::feature::ViewCtx;
use crate::features::env_tags::confirm::{self, ConfirmRequest};
use crate::shell;
use crate::state::AppState;
use crate::theme::{self, StatusHue};

/// The command the popover shows.
pub const STATUS_COMMAND: &str = "clickhousectl cloud auth status --json";

fn toggle(s: &mut AppState) {
    let ca = &mut s.cloud_auth;
    ca.popover_open = !ca.popover_open;
    ca.logout_open = false;
    ca.changed();
}

fn close(s: &mut AppState) {
    s.cloud_auth.popover_open = false;
    s.cloud_auth.logout_open = false;
    s.cloud_auth.changed();
}

/// Starts the OAuth sign-in from a press.
pub fn sign_in(s: &mut AppState, tx: &mut Tx) {
    let now = s.cloud_auth.now;
    oauth::start(s, now);
    tx.wake_after(Duration::ZERO);
}

pub(super) fn use_key(s: &mut AppState, tx: &mut Tx) {
    key_dialog::open(s);
    tx.wake_after(Duration::ZERO);
}

pub(super) fn refresh(s: &mut AppState, tx: &mut Tx) {
    status::request(s, Reason::User);
    tx.wake_after(Duration::ZERO);
}

/// FU-20: "Retry now" on the rate-limited note: ends the Cloud budget's pause.
fn retry_now(s: &mut AppState, tx: &mut Tx) {
    s.services.budget.retry_now();
    tx.wake_after(Duration::ZERO);
}

/// FU-20: the popover's note while the Cloud request budget is paused by a 429, `?`-style and
/// faint (not a failure: queued calls resume on their own), with Retry now.
fn rate_limited_note(t: &theme::WbTokens, k: &Kit, secs: u64) -> El {
    col()
        .key("cloud_auth/popover/rate-limited")
        .gap(6.0)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(theme::status_dot(t, StatusHue::Unknown, false))
                .child(
                    text(rate_limited_text(secs))
                        .key("cloud_auth/popover/rate-limited/text")
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .wrap(),
                ),
        )
        .child(
            row().gap(6.0).flex_wrap().child(
                Button::new("Retry now")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press_tx(retry_now)
                    .build(k)
                    .key("cloud_auth/popover/retry-now"),
            ),
        )
}

/// "Cloud API rate-limited · retrying in 40 s".
pub fn rate_limited_text(secs: u64) -> String {
    format!("Cloud API rate-limited · retrying in {secs} s")
}

/// When signed in but the first `cloud org list` failed before any org landed.
pub(super) fn orgs_failed(s: &AppState) -> Option<&str> {
    if !s.cloud_auth.signed_in() || !s.inventory.orgs.is_empty() {
        return None;
    }
    match &s.inventory.orgs_health {
        ScopeHealth::Stale { code, .. } => Some(code.as_str()),
        _ => None,
    }
}

/// The trailing toolbar item: `Cloud · read-only` and the rest, with the popover.
///
/// This is the single home for ClickHouse Cloud auth status, sign-in, account creation, and
/// sign-out; signed-out and error states are highlighted on the chip itself so the sidebar does
/// not need duplicate auth panels.
pub fn chip(s: &AppState, vcx: &mut ViewCtx<'_>) -> Option<El> {
    let k = vcx.th.kit;
    let ca = &s.cloud_auth;
    let paused = s.services.budget_retry_in();
    let orgs_err = orgs_failed(s).is_some();
    let label = if paused.is_some() {
        "Cloud · rate-limited".to_owned()
    } else if orgs_err {
        "Cloud · orgs failed".to_owned()
    } else {
        format!("Cloud · {}", chip_label(&ca.check))
    };
    let (hue, pulsing) = if paused.is_some() {
        (StatusHue::Unknown, false)
    } else if orgs_err {
        (StatusHue::Failed, false)
    } else {
        chip_status(&ca.check)
    };
    let is_error = orgs_err
        || matches!(
            &ca.check,
            Check::Failed(_) | Check::Known(AuthState::NeedsSignIn { .. })
        );
    let is_signed_out = matches!(
        &ca.check,
        Check::Known(AuthState::SignedOut) | Check::Known(AuthState::LoginRequired { .. })
    );
    let variant = if is_signed_out {
        ButtonVariant::Outline
    } else {
        ButtonVariant::Ghost
    };
    let t = vcx.th.t;
    let shown = label.clone();
    let ink_override = is_error.then_some(k.c.danger.fg);
    let mut button = Button::new(label.clone())
        .variant(variant)
        .control_size(ControlSize::Small)
        .label_with(move |font, ink| {
            row()
                .gap(6.0)
                .center_y()
                .child(theme::status_dot(t, hue, pulsing))
                .child(text(shown).font(font).color(ink_override.unwrap_or(ink)))
        })
        .help(if is_signed_out {
            "Sign in or create a ClickHouse Cloud account"
        } else {
            "ClickHouse Cloud credentials"
        })
        .on_press(toggle)
        .build(k)
        .key("cloud_auth/chip");
    if is_error {
        button = button.fill(k.c.danger.bg).border(1.0, k.c.danger.border);
    }
    let mut p = Popover::new("cloud_auth/popover-anchor")
        .label("ClickHouse Cloud credentials")
        .placement(Placement::BottomEnd)
        .open(ca.popover_open)
        .trigger(button)
        .on_close(close);
    if ca.popover_open {
        p = p.child(popover_body(s, k, t));
    }
    Some(p.build(k, vcx.layer))
}

/// The chip's dot: green once credentials are verified, ◐ while checking, ✕ when Cloud wants a
/// new sign-in or the check failed (it couldn't start, or ran and failed: FU-15, the sidebar's
/// red card agrees), ○ signed out, ? when unverified (offline).
fn chip_status(c: &Check) -> (StatusHue, bool) {
    match c {
        Check::Unchecked => (StatusHue::Transition, true),
        Check::Failed(_) => (StatusHue::Failed, false),
        Check::Known(AuthState::SignedOut) | Check::Known(AuthState::LoginRequired { .. }) => {
            (StatusHue::Stopped, false)
        }
        Check::Known(AuthState::NeedsSignIn { .. }) => (StatusHue::Failed, false),
        Check::Known(AuthState::Active(a)) => match a.verification {
            Verification::Unavailable => (StatusHue::Unknown, false),
            _ => (StatusHue::Running, false),
        },
    }
}

fn field(k: &Kit, label: &str, value: El) -> El {
    col()
        .gap(2.0)
        .child(
            text(label.to_owned())
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
        .child(value)
}

fn line(k: &Kit, s: impl Into<String>) -> El {
    text(s.into()).font(k.ty.ui).color(k.c.text_base).wrap()
}

/// The credential source (FU-18 16): "OAuth · all projects", "API key (saved) · ~/acme",
/// "API key (environment) · ~/acme/.env", so a saved key and an environment one read apart.
pub fn stored(s: &AppState, src: &AuthSource) -> String {
    match src {
        AuthSource::OAuth => "OAuth · all projects".to_owned(),
        AuthSource::ApiKey => match s.projects.active_path() {
            Some(p) => format!("API key (saved) · {}", display_path(p)),
            None => "API key (saved) · Workbench's home folder".to_owned(),
        },
        AuthSource::EnvFile(p) => format!("API key (environment) · {}", display_path(p)),
        AuthSource::EnvVars => "API key (environment)".to_owned(),
        AuthSource::CliFlags => "CLI flags".to_owned(),
        AuthSource::Unknown(u) => u.clone(),
    }
}

fn identity(k: &Kit, w: &Whoami) -> El {
    let c = &k.c;
    match w {
        Whoami::User(u) => {
            let mut e = col().gap(2.0);
            if let Some(n) = &u.name {
                e = e.child(text(n.clone()).font(k.ty.ui_medium).color(c.text_strong));
            }
            if let Some(m) = &u.email {
                e = e.child(text(m.clone()).font(k.ty.ui).color(c.text_muted));
            }
            let orgs: Vec<String> = u
                .organizations
                .iter()
                .filter_map(|o| o.organization_name.clone().or(o.organization_id.clone()))
                .collect();
            if !orgs.is_empty() {
                e = e.child(
                    text(orgs.join(", "))
                        .key("cloud_auth/popover/orgs")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                );
            }
            e
        }
        Whoami::ApiKey(a) => {
            let mut e = col().gap(2.0);
            if let Some(n) = &a.name {
                e = e.child(text(n.clone()).font(k.ty.ui_medium).color(c.text_strong));
            }
            if let Some(id) = &a.key_id {
                e = e.child(text(id.clone()).font(k.ty.mono).color(c.text_muted));
            }
            e
        }
        Whoami::Other(v) => line(k, v.to_string()),
    }
}

fn popover_body(s: &AppState, k: &Kit, t: &theme::WbTokens) -> El {
    let ca = &s.cloud_auth;
    let c = &k.c;
    let mut body = col().key("cloud_auth/popover").w(296.0).gap(12.0);
    if let Some(secs) = s.services.budget_retry_in() {
        body = body.child(rate_limited_note(t, k, secs));
    }
    match &ca.check {
        // One spinner line, no disabled button under it (FU-18 13).
        Check::Unchecked => {
            body = body.child(
                row()
                    .key("cloud_auth/popover/checking")
                    .gap(8.0)
                    .center_y()
                    .child(rune_kit::Spinner::new().size(14.0).build(k))
                    .child(line(k, "Checking credentials…")),
            )
        }
        Check::Failed(f) => {
            body = body.child(
                field(
                    k,
                    "Status",
                    text(f.title.clone())
                        .font(k.ty.ui)
                        .color(c.danger.fg)
                        .wrap(),
                )
                .key("cloud_auth/popover/error"),
            );
            body = body.child(field(
                k,
                "Details",
                text(f.details.clone())
                    .key("cloud_auth/popover/details")
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .wrap(),
            ));
        }
        Check::Known(AuthState::SignedOut) => {
            body = body.child(line(k, super::section::SIGNED_OUT)).child(
                text(super::section::SIGN_IN_NOTE)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .wrap(),
            );
        }
        Check::Known(AuthState::LoginRequired { message }) => {
            body = body.child(line(k, message.clone())).child(
                text(super::section::SIGN_IN_NOTE)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .wrap(),
            );
        }
        Check::Known(AuthState::NeedsSignIn { message, source }) => {
            body = body.child(
                text(super::section::REJECTED)
                    .key("cloud_auth/popover/error")
                    .font(k.ty.ui_medium)
                    .color(c.danger.fg)
                    .wrap(),
            );
            if let Some(src) = source {
                body = body.child(field(k, "Source", line(k, stored(s, src))));
            }
            // The raw message behind Details (FU-18 15).
            body = body.child(
                rune_kit::Collapsible::new("Details", ca.details_open)
                    .child(
                        text(message.clone())
                            .key("cloud_auth/popover/details")
                            .font(k.ty.mono)
                            .color(c.text_muted)
                            .wrap(),
                    )
                    .on_toggle(super::section::toggle_details)
                    .build(k),
            );
        }
        Check::Known(AuthState::Active(a)) => {
            if let Some(w) = &a.identity {
                body = body.child(field(k, "Signed in as", identity(k, w)));
            }
            let scope = match &a.scope {
                AuthScope::ReadOnly => "read-only".to_owned(),
                AuthScope::ReadWrite => "read/write".to_owned(),
                AuthScope::Unknown(u) => u.clone(),
            };
            body = body.child(field(
                k,
                "Source",
                line(k, format!("{} · {scope}", stored(s, &a.source))),
            ));
            let verified = match &a.verification {
                Verification::Verified => "Verified".to_owned(),
                Verification::Unavailable => format!(
                    "Not verified (offline){}",
                    a.warning
                        .as_ref()
                        .map(|w| format!(": {w}"))
                        .unwrap_or_default()
                ),
                Verification::Unknown(v) => v.clone(),
            };
            body = body.child(field(k, "Verification", line(k, verified)));
            if let Some(code) = orgs_failed(s) {
                let retry = Button::new("Retry")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                        s.inventory.scheduler.refresh_now(&RefreshKind::CloudOrgs);
                        tx.wake_after(Duration::ZERO);
                    })
                    .build(k)
                    .key("cloud_auth/popover/orgs-retry");
                let message = crate::features::cloud_services::inspector::code_message(code);
                let env = crate::widgets::error_envelope::build(
                    k,
                    crate::widgets::error_envelope::Envelope {
                        key: "cloud_auth/popover/orgs/error",
                        title: super::section::ORGS_FAILED,
                        message,
                        details: Some(code),
                        guidance: &[],
                        open: ca.details_open,
                    },
                    super::section::toggle_details,
                    vec![retry],
                );
                body = body.child(
                    col()
                        .key("cloud_auth/popover/orgs-error")
                        .role("group")
                        .child(env),
                );
            }
        }
    }
    let mut actions = row().gap(6.0).flex_wrap();
    let signed_in = matches!(ca.state(), Some(AuthState::Active(_)));
    // clickhousectl never started (FU-18 12): Retry and Locate…, no sign-in.
    let spawn = ca
        .failure()
        .is_some_and(|f| f.title == super::state::COULDNT_RUN);
    // A failed check can't say who is signed in: offer the sign-ins too.
    let known = ca.state().is_some() || ca.failure().is_some();
    let key_first = super::section::key_rejected(ca.state());
    if spawn {
        actions = actions
            .child(
                Button::new(if ca.checking() {
                    "Checking…"
                } else {
                    "Retry"
                })
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .disabled(ca.checking())
                .on_press_tx(refresh)
                .build(k)
                .key("cloud_auth/popover/refresh"),
            )
            .child(super::section::locate_button(
                k,
                "cloud_auth/popover/locate",
            ));
    } else {
        if known && (!signed_in || ca.write_ability() == super::WriteAbility::NeedsApiKey) {
            if signed_in {
                actions = actions.child(
                    Button::new(super::section::USE_KEY)
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press_tx(use_key)
                        .build(k)
                        .key("cloud_auth/popover/use-key"),
                );
            } else {
                actions = actions.child(super::section::sign_in_buttons(
                    k,
                    "cloud_auth/popover/",
                    key_first,
                ));
                if matches!(ca.state(), Some(AuthState::SignedOut)) {
                    actions = actions.child(super::section::create_account_button(
                        k,
                        "cloud_auth/popover/signup",
                    ));
                }
            }
        }
        // Unchecked: the spinner line says it; no disabled button under it.
        if !matches!(ca.check, Check::Unchecked) {
            actions = actions.child(
                Button::new(if ca.checking() {
                    "Checking…"
                } else if ca.failure().is_some() {
                    "Retry"
                } else {
                    "Refresh"
                })
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(ca.checking())
                .on_press_tx(refresh)
                .build(k)
                .key("cloud_auth/popover/refresh"),
            );
        }
    }
    let can_sign_out = matches!(
        ca.state(),
        Some(AuthState::Active(_))
            | Some(AuthState::NeedsSignIn { .. })
            | Some(AuthState::LoginRequired { .. })
    );
    if signed_in {
        actions = actions.child(
            Button::new("Open Cloud console")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help(super::CLOUD_CONSOLE_URL)
                .on_press_tx(|_: &mut AppState, tx: &mut Tx| {
                    if let Err(e) = tx.open_url(super::CLOUD_CONSOLE_URL) {
                        log::warn!("cloud_auth: couldn't open Cloud console URL: {e}");
                    }
                })
                .build(k)
                .key("cloud_auth/popover/console"),
        );
    }
    if can_sign_out {
        actions = actions.child(
            Button::new("Sign out…")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .expanded(ca.logout_open)
                .disabled(ca.logout_call.is_some())
                .on_press(|s: &mut AppState| {
                    s.cloud_auth.logout_open ^= true;
                    s.cloud_auth.changed();
                })
                .build(k)
                .key("cloud_auth/logout"),
        );
    }
    body = body.child(actions);
    if ca.logout_open {
        body = body.child(logout_list(k));
    }
    body.child(
        shell::command_card(k, STATUS_COMMAND, "cloud_auth/popover/copy")
            .key("cloud_auth/popover/command"),
    )
}

fn logout_list(k: &Kit) -> El {
    let choice = |which: Logout, label: &str, detail: &str| {
        col()
            .gap(2.0)
            .child(
                Button::new(label.to_owned())
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| ask_logout(s, which))
                    .build(k)
                    .key(format!("cloud_auth/logout/{}", which.key())),
            )
            .child(
                text(detail.to_owned())
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .pl(8.0)
                    .wrap(),
            )
    };
    col()
        .key("cloud_auth/logout/menu")
        .w_full()
        .gap(6.0)
        .padding(8.0)
        .radius(6.0)
        .border(1.0, k.c.border_muted)
        .child(choice(
            Logout::Everywhere,
            "Sign out everywhere",
            "Removes the OAuth login (all projects) and this project's API key.",
        ))
        .child(choice(
            Logout::OAuth,
            "Remove OAuth login",
            "OAuth is global: every project signs out.",
        ))
        .child(choice(
            Logout::ApiKeys,
            "Remove this project's API key",
            "Only this project's saved key.",
        ))
}

/// The logout command for `which`.
pub fn logout_command(which: Logout) -> String {
    match which.flag() {
        Some(f) => format!("clickhousectl cloud auth logout {f} --json"),
        None => "clickhousectl cloud auth logout --json".to_owned(),
    }
}

/// A confirm that states the scope, then the logout.
fn ask_logout(s: &mut AppState, which: Logout) {
    s.cloud_auth.popover_open = false;
    s.cloud_auth.logout_open = false;
    let (title, body) = match which {
        Logout::Everywhere => (
            "Sign out of ClickHouse Cloud everywhere?",
            "This removes the OAuth login for every project and the API key saved for this \
             project.",
        ),
        Logout::OAuth => (
            "Remove the OAuth login?",
            "OAuth is global: every project, and agents in the terminal, sign out of the \
             browser login. Saved API keys stay.",
        ),
        Logout::ApiKeys => (
            "Remove this project's API key?",
            "Only the key saved for this project is removed. The OAuth login stays.",
        ),
    };
    confirm::request(
        s,
        ConfirmRequest {
            title: title.to_owned(),
            body: vec![body.to_owned()],
            commands: vec![logout_command(which)],
            confirm_label: "Sign out".to_owned(),
            ..ConfirmRequest::new(Confirmation::Simple, "", move |s, ok| {
                if ok {
                    super::logout(s, which);
                }
            })
        },
    );
}
