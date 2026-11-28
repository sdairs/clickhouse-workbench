//! Bottom Sidebar Account section (`SidebarSpec { order: 900 }`, `design/07-ux-v2.md` "Sidebar").
//!
//! - When signed out: `"Sign in to ClickHouse Cloud"` (triggers OAuth login) and `"Create account"`
//!   (`cloud_auth::start_signup`).
//! - When signed in: displays the account/identity label, `"Open Cloud console"`
//!   (`https://clickhouse.cloud`), and `"Sign out"`.

use std::time::Duration;

use rune::Tx;
use rune_kit::{SidebarRow, SidebarSection};
use wb_chctl::models::cloud_auth::{Active, AuthState, Verification, Whoami};
use wb_core::Confirmation;

use crate::feature::{Feature, SidebarSpec, ViewCtx};
use crate::features::cloud_auth::state::Logout;
use crate::features::cloud_auth::{self, chip};
use crate::features::env_tags::confirm::{self, ConfirmRequest};
use crate::shell;
use crate::state::AppState;
use crate::theme::{self, StatusHue};

/// ClickHouse Cloud Console URL opened by `"Open Cloud console"`.
pub const CLOUD_CONSOLE_URL: &str = "https://clickhouse.cloud";

/// Element key for the Account section.
pub const SECTION_KEY: &str = "sidebar-v2/account";
pub const SIGN_IN_KEY: &str = "sidebar-v2/account/sign-in";
pub const CREATE_ACCOUNT_KEY: &str = "sidebar-v2/account/create-account";
pub const IDENTITY_KEY: &str = "sidebar-v2/account/identity";
pub const CONSOLE_KEY: &str = "sidebar-v2/account/console";
pub const SIGN_OUT_KEY: &str = "sidebar-v2/account/sign-out";

/// Dedicated sub-feature so the Account section sorts at the bottom of the sidebar (`order: 900`)
/// while the Projects & Unassigned sections sit at the top (`order: 50`).
pub static FEATURE: Feature = Feature {
    id: "sidebar_v2_account",
    sidebar: Some(SidebarSpec {
        order: 900,
        sections,
    }),
    ..Feature::NONE
};

/// Human-readable identity label shown in the signed-in Account row.
pub fn identity_label(active: &Active) -> String {
    match active.identity.as_ref() {
        Some(Whoami::User(u)) => u
            .email
            .clone()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| u.name.clone().filter(|v| !v.trim().is_empty()))
            .unwrap_or_else(|| "ClickHouse Cloud".to_owned()),
        Some(Whoami::ApiKey(a)) => a
            .name
            .clone()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| a.key_id.clone().filter(|v| !v.trim().is_empty()))
            .unwrap_or_else(|| "API key".to_owned()),
        Some(Whoami::Other(_)) | None => "ClickHouse Cloud".to_owned(),
    }
}

/// Builds the bottom `"Account"` sidebar section.
pub fn sections(s: &AppState, vcx: &mut ViewCtx<'_>) -> Vec<SidebarSection> {
    let th = vcx.th;
    let k = th.kit;
    let mut sec = SidebarSection::new("Account").key(SECTION_KEY);

    if let Some(AuthState::Active(active)) = s.cloud_auth.state() {
        let who = identity_label(active);
        let hue = match active.verification {
            Verification::Unavailable => StatusHue::Unknown,
            _ => StatusHue::Running,
        };
        let identity_row = SidebarRow::new(who.clone())
            .avatar(theme::status_dot(th.t, hue, false))
            .title_style(k.ty.ui_medium)
            .build(k);
        let console_row = SidebarRow::new("Open Cloud console")
            .on_select(|_: &mut AppState, tx: &mut Tx| {
                if let Err(e) = tx.open_url(CLOUD_CONSOLE_URL) {
                    log::warn!("sidebar_v2: couldn't open Cloud console URL: {e}");
                }
            })
            .build(k);
        let sign_out_row = SidebarRow::new("Sign out")
            .on_select(|s: &mut AppState, tx: &mut Tx| {
                ask_sign_out(s);
                tx.wake_after(Duration::ZERO);
            })
            .build(k);

        sec = sec
            .row(
                shell::sidebar_row(th, identity_row, false)
                    .key(IDENTITY_KEY)
                    .help(format!("Signed in as {who}")),
            )
            .row(
                shell::sidebar_row(th, console_row, false)
                    .key(CONSOLE_KEY)
                    .help(CLOUD_CONSOLE_URL),
            )
            .row(
                shell::sidebar_row(th, sign_out_row, false)
                    .key(SIGN_OUT_KEY)
                    .help("Sign out of ClickHouse Cloud"),
            );
    } else {
        let sign_in_row = SidebarRow::new("Sign in to ClickHouse Cloud")
            .on_select(chip::sign_in)
            .build(k);
        let create_row = SidebarRow::new("Create account")
            .on_select(|s: &mut AppState, tx: &mut Tx| {
                cloud_auth::start_signup(s);
                tx.wake_after(Duration::ZERO);
            })
            .build(k);

        sec = sec
            .row(
                shell::sidebar_row(th, sign_in_row, false)
                    .key(SIGN_IN_KEY)
                    .help("Sign in via OAuth (read-only)"),
            )
            .row(
                shell::sidebar_row(th, create_row, false)
                    .key(CREATE_ACCOUNT_KEY)
                    .help("Open ClickHouse Cloud sign-up in your browser"),
            );
    }

    vec![sec]
}

fn ask_sign_out(s: &mut AppState) {
    confirm::request(
        s,
        ConfirmRequest {
            title: "Sign out of ClickHouse Cloud?".to_owned(),
            body: vec![
                "This removes the OAuth login for every project and the API key saved for this \
                 project."
                    .to_owned(),
            ],
            commands: vec![chip::logout_command(Logout::Everywhere)],
            confirm_label: "Sign out".to_owned(),
            ..ConfirmRequest::new(Confirmation::Simple, "", move |s, ok| {
                if ok {
                    cloud_auth::logout(s, Logout::Everywhere);
                }
            })
        },
    );
}
