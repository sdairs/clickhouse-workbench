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

/// The panel's headline when signed out.
pub const SIGNED_OUT: &str = "Not signed in to ClickHouse Cloud.";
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
        return vec![section.row(banner(k, message))];
    }
    if let Some(f) = ca.failure() {
        let p = panel(k, true)
            .child(headline(k, &f.title, true))
            .child(details(k, &f.details))
            .child(
                buttons(k).child(
                    Button::new(if ca.checking() {
                        "Checking…"
                    } else {
                        "Retry"
                    })
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .disabled(ca.checking())
                    .on_press_tx(refresh)
                    .build(k)
                    .key("cloud_auth/section/retry"),
                ),
            );
        return vec![section.row(p.label(f.title.clone()).description(f.details.clone()))];
    }
    if ca.needs_sign_in() {
        let message = match ca.state() {
            Some(AuthState::LoginRequired { message }) => message.as_str(),
            _ => SIGNED_OUT,
        };
        let p = panel(k, false)
            .child(
                text(message.to_owned())
                    .key("cloud_auth/section/message")
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .wrap(),
            )
            .child(buttons(k))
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
        let p = panel(k, true)
            .key("cloud_auth/section/orgs")
            .child(headline(k, ORGS_FAILED, true))
            .child(details(k, code))
            .child(
                row().gap(6.0).flex_wrap().child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                            s.inventory.scheduler.refresh_now(&RefreshKind::CloudOrgs);
                            tx.wake_after(Duration::ZERO);
                        })
                        .build(k)
                        .key("cloud_auth/section/orgs-retry"),
                ),
            );
        return vec![section.row(p.label(ORGS_FAILED).description(code.clone()))];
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

/// **Sign in to Cloud** and **Use API key…**, wrapping in a narrow sidebar.
fn buttons(k: &Kit) -> El {
    row()
        .gap(6.0)
        .flex_wrap()
        .child(
            Button::new("Sign in to Cloud")
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .on_press_tx(sign_in)
                .build(k)
                .key("cloud_auth/signin"),
        )
        .child(
            Button::new("Use API key…")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press_tx(use_key)
                .build(k)
                .key("cloud_auth/use-key"),
        )
}

/// The "sign in again" banner: an exit 4 while the credentials looked usable.
fn banner(k: &Kit, message: &str) -> El {
    let c = &k.c;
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
            text("Cloud needs you to sign in again")
                .font(k.ty.ui_medium)
                .color(c.danger.fg)
                .wrap(),
        )
        .child(
            text(message.to_owned())
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap(),
        )
        .child(
            row()
                .gap(6.0)
                .flex_wrap()
                .child(
                    Button::new("Sign in")
                        .variant(ButtonVariant::Submit)
                        .control_size(ControlSize::Small)
                        .on_press_tx(sign_in)
                        .build(k)
                        .key("cloud_auth/banner/signin"),
                )
                .child(
                    Button::new("Use API key")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press_tx(use_key)
                        .build(k)
                        .key("cloud_auth/banner/use-key"),
                ),
        )
}
