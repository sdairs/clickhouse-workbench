//! Shared Cloud auth labels and action buttons used by the top-right `cloud_auth/chip` popover
//! and related flows.
//!
//! Cloud auth no longer mounts a separate sidebar box; all sign-in, account creation, error
//! details, and sign-out controls live in the top-right toolbar chip (`cloud_auth/chip`).

use std::time::Duration;

use rune::{El, Tx, row};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};
use wb_chctl::models::cloud_auth::AuthState;

use super::chip::{sign_in, use_key};
use crate::state::AppState;

/// The headline when signed out (shared by popover and Fleet).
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

/// The Details toggle every auth error shares.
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

/// **Sign in to Cloud** and **Use API key…**; `key_first` makes Use API key… primary, first.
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
