//! Scenes over the `cloud-auth-*` scenarios (project `/fixture/acme`): one per status
//! (`signed-out`, `oauth`, `api-key`, `env`, `rejected`, `login-required`, `offline`), the check
//! in flight (`checking`), the popover, the OAuth dialog showing its code, and the API-key dialog
//! empty and after the API rejected the key. The status check lands in the first frame's `poll`.
//! FU-13: the check couldn't run (`spawn-failed`, and its popover) and the first org list failed
//! (`orgs-failed`). FU-15: the check ran and failed (`status-error`, exit 2).

use std::sync::mpsc;

use rune::TextEdit;

use super::state::{COULDNT_RUN, Check, Failure, Reason};
use super::status::{self, Call};
use super::{key_dialog, oauth};
use crate::state::AppState;

pub const PROJECT: &str = "/fixture/acme";
/// The fixture key's id (no secret is ever in a scene).
pub const KEY_ID: &str = "00000000-0000-4000-8000-000000000009";

fn on(s: &mut AppState, scenario: &str) {
    if let Err(e) = crate::services::prime(s, &format!("{scenario}.toml"), PROJECT) {
        s.services.error = Some(e.to_string());
    }
}

/// Primes `scenario` and lands its status now, for scenes that act on the result.
fn checked(s: &mut AppState, scenario: &str) {
    on(s, scenario);
    s.cloud_auth.backend = status::backend(s);
    status::request(s, Reason::Startup);
    status::issue(s, 0.0);
    status::land(s);
}

pub fn signed_out(s: &mut AppState) {
    on(s, "cloud-auth-signed-out");
}

pub fn oauth(s: &mut AppState) {
    on(s, "cloud-auth-oauth");
}

/// The popover open, so the source reads "API key (saved)" (FU-18 16).
pub fn api_key(s: &mut AppState) {
    checked(s, "cloud-auth-api-key");
    s.cloud_auth.popover_open = true;
}

/// The popover open, so the source reads "API key (environment)" (FU-18 16).
pub fn env(s: &mut AppState) {
    checked(s, "cloud-auth-env");
    s.cloud_auth.popover_open = true;
}

pub fn rejected(s: &mut AppState) {
    on(s, "cloud-auth-rejected");
}

pub fn login_required(s: &mut AppState) {
    on(s, "cloud-auth-login-required");
}

pub fn offline(s: &mut AppState) {
    checked(s, "cloud-auth-offline");
    s.cloud_auth.popover_open = true;
}

/// The first check still running: `Cloud · checking…`, the popover open.
pub fn checking(s: &mut AppState) {
    on(s, "cloud-auth-oauth");
    s.cloud_auth.backend = status::backend(s);
    let (tx, rx) = mpsc::channel();
    // The answer never comes: the scene stays on the check in flight.
    std::mem::forget(tx);
    s.cloud_auth.status_call = Some((Reason::Startup, Call::Waiting(rx)));
    s.cloud_auth.last_check = Some(0.0);
    s.cloud_auth.popover_open = true;
}

/// OAuth active, the popover open: identity, organizations, source, verification, command.
pub fn popover(s: &mut AppState) {
    checked(s, "cloud-auth-oauth");
    s.cloud_auth.popover_open = true;
}

/// Signed out, "Sign in" pressed: the dialog shows the device code while it waits.
pub fn oauth_dialog(s: &mut AppState) {
    checked(s, "cloud-auth-oauth-login");
    oauth::start(s, 0.0);
}

/// OAuth active, "Use API key" open with the key id typed.
pub fn key_dialog(s: &mut AppState) {
    checked(s, "cloud-auth-oauth");
    key_dialog::open(s);
    s.cloud_auth.key.key_id = TextEdit::new(KEY_ID);
}

/// [`key_dialog`] after Sign in: the API rejected the key (exit 4), nothing was saved.
pub fn key_dialog_error(s: &mut AppState) {
    key_dialog(s);
    s.cloud_auth.key.secret = TextEdit::new("scene-placeholder").secure();
    key_dialog::submit(s);
    // The scripted PTY answers at once; step past the prompts' settle.
    for t in [0.0, 0.2, 0.4] {
        key_dialog::poll(s, t);
    }
}

/// The spawn's error as chctl's runner reports it (no path: the fixture shape only).
pub const SPAWN_ERROR: &str =
    "could not start clickhousectl: No such file or directory (os error 2)";

/// `cloud auth status` couldn't start: "Couldn't run clickhousectl", the reason and Retry in
/// the sidebar's Cloud section.
pub fn spawn_failed(s: &mut AppState) {
    // A scenario whose Cloud lists don't exit 4 (an exit 4 would re-check and replace the
    // failure); the scene's check is replaced with the spawn failure.
    checked(s, "cloud-auth-orgs-failed");
    s.cloud_auth.check = Check::Failed(Failure {
        title: COULDNT_RUN.to_owned(),
        details: SPAWN_ERROR.to_owned(),
    });
}

/// `cloud auth status` ran and exited 2: the ✕ chip and "Couldn't check Cloud credentials" with
/// clap's reason and Retry in the sidebar.
pub fn status_error(s: &mut AppState) {
    on(s, "cloud-auth-status-error");
}

/// [`spawn_failed`] with the chip's popover open.
pub fn spawn_failed_popover(s: &mut AppState) {
    spawn_failed(s);
    s.cloud_auth.popover_open = true;
}

/// Signed in, but the first `cloud org list` failed: "Couldn't load organizations" with Retry.
pub fn orgs_failed(s: &mut AppState) {
    checked(s, "cloud-auth-orgs-failed");
}
