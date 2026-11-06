//! The toolbar chip (`cloud_auth/chip`) and its popover (`cloud_auth/popover`), the signed-out
//! "Cloud" sidebar section (`cloud_auth/signin`, `cloud_auth/use-key`) and the "sign in again"
//! banner row (`cloud_auth/banner`).

use std::time::Duration;

use rune::{El, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, Placement, Popover, SidebarRow, SidebarSection,
};
use wb_chctl::models::cloud_auth::{AuthScope, AuthSource, AuthState, Verification, Whoami};
use wb_core::Confirmation;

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

fn use_key(s: &mut AppState, tx: &mut Tx) {
    key_dialog::open(s);
    tx.wake_after(Duration::ZERO);
}

fn refresh(s: &mut AppState, tx: &mut Tx) {
    status::request(s, Reason::User);
    tx.wake_after(Duration::ZERO);
}

/// The trailing toolbar item: `Cloud · read-only` and the rest, with the popover.
pub fn chip(s: &AppState, vcx: &mut ViewCtx<'_>) -> Option<El> {
    let k = vcx.th.kit;
    let ca = &s.cloud_auth;
    let label = format!("Cloud · {}", chip_label(&ca.check));
    // One chip for every state: the 02-ux status dot carries it, the label says it.
    let (hue, pulsing) = chip_status(&ca.check);
    let t = vcx.th.t;
    let shown = label.clone();
    let button = Button::new(label.clone())
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .label_with(move |font, ink| {
            row()
                .gap(6.0)
                .center_y()
                .child(theme::status_dot(t, hue, pulsing))
                .child(text(shown).font(font).color(ink))
        })
        .help("ClickHouse Cloud credentials")
        .on_press(toggle)
        .build(k)
        .key("cloud_auth/chip");
    let mut p = Popover::new("cloud_auth/popover-anchor")
        .label("ClickHouse Cloud credentials")
        .placement(Placement::BottomEnd)
        .open(ca.popover_open)
        .trigger(button)
        .on_close(close);
    if ca.popover_open {
        p = p.child(popover_body(s, k));
    }
    Some(p.build(k, vcx.layer))
}

/// The chip's dot: green once credentials are verified, ◐ while checking, ✕ when Cloud wants a
/// new sign-in, ○ signed out, ? when unverified (offline) or the check failed.
fn chip_status(c: &Check) -> (StatusHue, bool) {
    match c {
        Check::Unchecked => (StatusHue::Transition, true),
        Check::Failed(_) => (StatusHue::Unknown, false),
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

/// "OAuth, all projects", "API key saved in ~/acme", "Env vars from ~/acme/.env".
pub fn stored(s: &AppState, src: &AuthSource) -> String {
    match src {
        AuthSource::OAuth => "OAuth, all projects".to_owned(),
        AuthSource::ApiKey => match s.projects.active_path() {
            Some(p) => format!("API key saved in {}", display_path(p)),
            None => "API key saved in Workbench's home folder".to_owned(),
        },
        AuthSource::EnvFile(p) => format!("Env vars from {}", display_path(p)),
        AuthSource::EnvVars => "Env vars from the environment".to_owned(),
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

fn popover_body(s: &AppState, k: &Kit) -> El {
    let ca = &s.cloud_auth;
    let c = &k.c;
    let mut body = col().key("cloud_auth/popover").w(296.0).gap(12.0);
    match &ca.check {
        Check::Unchecked => body = body.child(line(k, "Checking credentials…")),
        Check::Failed(m) => {
            body = body.child(field(k, "Status", line(k, format!("Couldn't check: {m}"))));
        }
        Check::Known(AuthState::SignedOut) => {
            body = body.child(line(k, "Not signed in to ClickHouse Cloud."));
        }
        Check::Known(AuthState::LoginRequired { message }) => {
            body = body.child(line(k, message.clone()));
        }
        Check::Known(AuthState::NeedsSignIn { message, source }) => {
            if let Some(src) = source {
                body = body.child(field(k, "Source", line(k, stored(s, src))));
            }
            body = body.child(
                text(message.clone())
                    .key("cloud_auth/popover/error")
                    .font(k.ty.ui)
                    .color(c.danger.fg)
                    .wrap(),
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
        }
    }
    let mut actions = row().gap(6.0).wrap();
    let signed_in = matches!(ca.state(), Some(AuthState::Active(_)));
    let known = ca.state().is_some();
    if known && (!signed_in || ca.write_ability() == super::WriteAbility::NeedsApiKey) {
        if !signed_in {
            actions = actions.child(
                Button::new("Sign in")
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .on_press_tx(sign_in)
                    .build(k)
                    .key("cloud_auth/popover/signin"),
            );
        }
        actions = actions.child(
            Button::new("Use API key")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press_tx(use_key)
                .build(k)
                .key("cloud_auth/popover/use-key"),
        );
    }
    actions = actions.child(
        Button::new(if ca.checking() {
            "Checking…"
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
    let can_sign_out = matches!(
        ca.state(),
        Some(AuthState::Active(_))
            | Some(AuthState::NeedsSignIn { .. })
            | Some(AuthState::LoginRequired { .. })
    );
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

/// The "Cloud" sidebar section: only while signed out, login-required or needing sign-in.
pub fn sections(s: &AppState, vcx: &mut ViewCtx<'_>) -> Vec<SidebarSection> {
    let ca = &s.cloud_auth;
    if !ca.needs_sign_in() {
        return Vec::new();
    }
    let th = vcx.th;
    let k = th.kit;
    let section = SidebarSection::new("Cloud").key("cloud_auth/section");
    if let Some(AuthState::NeedsSignIn { message, .. }) = ca.state() {
        return vec![section.row(banner(k, message))];
    }
    let signin_note = match ca.state() {
        Some(AuthState::LoginRequired { .. }) => "Saved sign-in expired.",
        _ => "In the browser; view only.",
    };
    let signin = SidebarRow::new("Sign in (read-only)")
        .subtitle(signin_note)
        .on_select(sign_in)
        .build(k);
    let key = SidebarRow::new("Use API key (read and write)")
        .subtitle("Start, stop and create services.")
        .on_select(use_key)
        .build(k);
    vec![section.rows([
        shell::sidebar_row(th, signin, false).key("cloud_auth/signin"),
        shell::sidebar_row(th, key, false).key("cloud_auth/use-key"),
    ])]
}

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
                .wrap()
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
