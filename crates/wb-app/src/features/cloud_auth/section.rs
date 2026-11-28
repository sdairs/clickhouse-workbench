//! The sidebar's "Cloud" section (`cloud_auth/section`), shown whenever Cloud isn't usable so
//! Sign in is always one press away (FU-13):
//!
//! - signed out or login required: a panel with the reason (chctl's `oauth_warning` when the
//!   saved OAuth login can't be used), **Sign in to Cloud** (`cloud_auth/signin`, the OAuth
//!   device dialog) and **Use API key…** (`cloud_auth/use-key`);
//! - the check couldn't run: "Couldn't run clickhousectl" (or "Couldn't check Cloud
//!   credentials"), the reason under it, Retry (`cloud_auth/section/retry`) and both sign-ins;
//! - an exit 4 while signed in: the "sign in again" banner (`cloud_auth/banner`);
//! - signed in but `cloud org list` failed before any org landed: "Couldn't load organizations"
//!   with the error code and Retry (`cloud_auth/section/orgs-retry`). Once orgs exist,
//!   WB-017's org sections show their own "Couldn't refresh" rows.

use std::time::Duration;

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, SidebarSection};
use wb_chctl::models::cloud_auth::AuthState;
use wb_core::{RefreshKind, ScopeHealth};

use super::chip::{refresh, sign_in, use_key};
use crate::feature::ViewCtx;
use crate::state::AppState;

/// The panel's headline when signed out (FU-18 13: one wording in the popover, sidebar, Fleet).
pub const SIGNED_OUT: &str = "Not signed in to ClickHouse Cloud";
/// The heading when Cloud refused the credentials.
pub const REJECTED: &str = "Cloud needs you to sign in again";
/// The two sign-in buttons' labels, everywhere ("…": Use API key opens a dialog).
pub const SIGN_IN: &str = "Sign in to Cloud";
pub const USE_KEY: &str = "Use API key…";
/// Secondary button label to open ClickHouse Cloud sign-up when signed out.
pub const CREATE_ACCOUNT: &str = "Create account";
/// The line under the sign-in buttons.
pub const SIGN_IN_NOTE: &str =
    "Browser sign-in is read-only. An API key can also start, stop and create services.";
/// The headline when the first `cloud org list` failed.
pub const ORGS_FAILED: &str = "Couldn't load organizations";

/// The section, or nothing while signed in and the org list is fine.
pub fn sections(s: &AppState, vcx: &mut ViewCtx<'_>) -> Vec<SidebarSection> {
    let ca = &s.cloud_auth;
    let k = vcx.th.kit;
    let section = SidebarSection::new("Cloud").key("cloud_auth/section");
    if let Some(AuthState::NeedsSignIn { message, .. }) = ca.state() {
        let key_first = key_rejected(ca.state());
        return vec![section.row(banner(k, message, key_first, ca.details_open))];
    }
    if let Some(f) = ca.failure() {
        // clickhousectl never started (FU-18 12): Retry and the nochctl page's Locate…, the
        // only things that can work; no sign-in, which would need it too.
        let spawn = f.title == super::state::COULDNT_RUN;
        let mut row_ = buttons_row().child(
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
            .key("cloud_auth/section/retry"),
        );
        if spawn {
            row_ = row_.child(locate_button(k, "cloud_auth/section/locate"));
        }
        let p = panel(k, true)
            .child(headline(k, &f.title, true))
            .child(details(k, &f.details))
            .child(row_);
        return vec![section.row(p.label(f.title.clone()).description(f.details.clone()))];
    }
    if ca.needs_sign_in() {
        let signed_out = matches!(ca.state(), Some(AuthState::SignedOut));
        let message = match ca.state() {
            Some(AuthState::LoginRequired { message }) => message.as_str(),
            _ => SIGNED_OUT,
        };
        let mut action_buttons = buttons(k);
        if signed_out {
            action_buttons = action_buttons.child(create_account_button(k, "cloud_auth/signup"));
        }
        let p = panel(k, false)
            .child(
                text(message.to_owned())
                    .key("cloud_auth/section/message")
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .wrap(),
            )
            .child(action_buttons)
            .child(
                text(SIGN_IN_NOTE)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .wrap(),
            );
        return vec![section.row(p.label("Sign in to ClickHouse Cloud"))];
    }
    let inv = &s.inventory;
    if ca.signed_in()
        && inv.orgs.is_empty()
        && let ScopeHealth::Stale { code, .. } = &inv.orgs_health
    {
        // The shared error envelope (FU-18 14): a message, the code behind Details, Retry.
        let retry = Button::new("Retry")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                s.inventory.scheduler.refresh_now(&RefreshKind::CloudOrgs);
                tx.wake_after(Duration::ZERO);
            })
            .build(k)
            .key("cloud_auth/section/orgs-retry");
        let message = crate::features::cloud_services::inspector::code_message(code);
        let env = crate::widgets::error_envelope::build(
            k,
            crate::widgets::error_envelope::Envelope {
                key: "cloud_auth/section/orgs/error",
                title: ORGS_FAILED,
                message,
                details: Some(code),
                guidance: &[],
                open: ca.details_open,
            },
            toggle_details,
            vec![retry],
        );
        let p = col()
            .key("cloud_auth/section/orgs")
            .role("group")
            .mx(8.0)
            .child(env);
        return vec![section.row(p.label(ORGS_FAILED).description(message))];
    }
    Vec::new()
}

/// The section's one panel: neutral, or the danger tones for an error.
fn panel(k: &Kit, error: bool) -> El {
    let c = &k.c;
    let p = col()
        .key("cloud_auth/section/panel")
        .role("group")
        .mx(8.0)
        .padding(10.0)
        .gap(8.0)
        .radius(8.0);
    if error {
        p.role("alert")
            .fill(c.danger.bg)
            .border(1.0, c.danger.border)
    } else {
        p.border(1.0, c.border_muted)
    }
}

fn headline(k: &Kit, s: &str, error: bool) -> El {
    text(s.to_owned())
        .key("cloud_auth/section/message")
        .font(k.ty.ui_medium)
        .color(if error {
            k.c.danger.fg
        } else {
            k.c.text_strong
        })
        .wrap()
}

fn details(k: &Kit, s: &str) -> El {
    text(s.to_owned())
        .key("cloud_auth/section/details")
        .font(k.ty.small)
        .color(k.c.text_muted)
        .wrap()
}

/// The Details toggle every auth error here shares.
pub(super) fn toggle_details(s: &mut AppState) {
    s.cloud_auth.details_open ^= true;
    s.cloud_auth.changed();
}

fn buttons_row() -> El {
    row().gap(6.0).flex_wrap()
}

/// The nochctl page's Locate…: a native file dialog for the binary.
pub(super) fn locate_button(k: &Kit, key: &str) -> El {
    Button::new("Locate…")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .help("Point Workbench at a clickhousectl binary")
        .on_press_tx(crate::features::nochctl::locate_pick)
        .build(k)
        .key(key.to_owned())
}

/// Whether the refused credential was an API key (saved, or from the environment): then the
/// fix is a new key, not OAuth (FU-18 15).
pub fn key_rejected(state: Option<&AuthState>) -> bool {
    use wb_chctl::models::cloud_auth::AuthSource;
    matches!(
        state,
        Some(AuthState::NeedsSignIn {
            source: Some(AuthSource::ApiKey | AuthSource::EnvFile(_) | AuthSource::EnvVars),
            ..
        })
    )
}

/// **Sign in to Cloud** and **Use API key…**, wrapping in a narrow sidebar; `key_first` makes
/// Use API key… the primary one, first.
pub(super) fn sign_in_buttons(k: &Kit, prefix: &str, key_first: bool) -> El {
    let sign_in_b = Button::new(SIGN_IN)
        .variant(if key_first {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::Submit
        })
        .control_size(ControlSize::Small)
        .on_press_tx(sign_in)
        .build(k)
        .key(format!("{prefix}signin"));
    let key_b = Button::new(USE_KEY)
        .variant(if key_first {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Neutral
        })
        .control_size(ControlSize::Small)
        .on_press_tx(use_key)
        .build(k)
        .key(format!("{prefix}use-key"));
    let r = buttons_row();
    if key_first {
        r.child(key_b).child(sign_in_b)
    } else {
        r.child(sign_in_b).child(key_b)
    }
}

fn buttons(k: &Kit) -> El {
    sign_in_buttons(k, "cloud_auth/", false)
}

/// Secondary button that runs `clickhousectl cloud auth signup` to open Cloud account sign-up.
pub(super) fn create_account_button(k: &Kit, key: &str) -> El {
    Button::new(CREATE_ACCOUNT)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
            super::start_signup(s);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key(key.to_owned())
}

/// The "sign in again" banner: an exit 4 while the credentials looked usable. A refused API
/// key makes "Use API key…" primary; the raw message sits behind Details (FU-18 15).
fn banner(k: &Kit, message: &str, key_first: bool, open: bool) -> El {
    let c = &k.c;
    let short = if key_first {
        "The API key was refused. Enter a new key, or sign in with OAuth (read-only)."
    } else {
        "The saved login was refused."
    };
    col()
        .key("cloud_auth/banner")
        .role("alert")
        .label("Cloud credentials were refused")
        .description(message.to_owned())
        .mx(8.0)
        .padding(10.0)
        .gap(8.0)
        .radius(8.0)
        .fill(c.danger.bg)
        .border(1.0, c.danger.border)
        .child(
            text(REJECTED)
                .key("cloud_auth/banner/title")
                .font(k.ty.ui_medium)
                .color(c.danger.fg)
                .wrap(),
        )
        .child(
            text(short)
                .key("cloud_auth/banner/message")
                .font(k.ty.small)
                .color(c.text_base)
                .wrap(),
        )
        .child(
            rune_kit::Collapsible::new("Details", open)
                .child(
                    text(message.to_owned())
                        .key("cloud_auth/banner/details")
                        .font(k.ty.mono)
                        .color(c.text_muted)
                        .wrap()
                        .selectable(true)
                        .selection_color(k.selection()),
                )
                .on_toggle(toggle_details)
                .build(k),
        )
        .child(sign_in_buttons(k, "cloud_auth/banner/", key_first))
}
