//! `cloud_auth` (WB-016): which ClickHouse Cloud credentials clickhousectl will use and whether
//! they can write; OAuth device sign-in (read-only) and API-key sign-in (read and write, the
//! secret never in argv); sign-out; and exit 4 from every Cloud command handled in one place.
//!
//! - [`cloud_cwd`] is where every Cloud invocation runs: the active project, else
//!   `~/.clickhouse/workbench/home/` (created before a real run hands it out: [`watch`]). `poll`
//!   keeps `Inventory::cloud_cwd` on it.
//! - `cloud auth status --json` runs after the first frame, on a project switch, after login and
//!   logout, after an exit 4, on the person's Refresh or Retry, and on focus when the last check
//!   is older than 5 min or wasn't signed in. While not signed in it also runs when
//!   `~/.clickhouse/tokens.json` or the cwd's `.clickhouse/credentials.json` changes (a login in a
//!   terminal); a usable answer after an unusable one resumes Cloud and refreshes every list.
//! - A check that can't run (chctl missing, bad cwd) shows "Couldn't run clickhousectl" with the
//!   reason and Retry in the chip's popover and the sidebar's Cloud section, which also carries
//!   Sign in whenever the state isn't signed in ([`section`]).
//! - Exit 4: a refresh failure pauses Cloud kinds (WB-006) and a job fails with `auth_required`
//!   (WB-010); one-off invocations through [`auth_aware::AuthAware`] report it. A write refused
//!   under OAuth toasts "This needs an API key"; anything else turns the state to "sign in again"
//!   with one banner, re-checks once, and Cloud stays paused until a login (or a check that wasn't
//!   the automatic one) comes back usable, which calls `Scheduler::resume_cloud`.
//! - No modal ever opens on start: signed out shows the "Cloud" sidebar section.
//!
//! Keys: `cloud_auth/chip`, `cloud_auth/popover` (`…/signin`, `…/use-key`, `…/refresh`, `…/copy`,
//! `…/command`, `…/error`, `…/orgs`), `cloud_auth/logout` (`…/menu`, `…/all`, `…/oauth`,
//! `…/api-keys`), `cloud_auth/section` (`…/panel`, `…/message`, `…/details`, `…/retry`,
//! `…/orgs`, `…/orgs-retry`), `cloud_auth/signin`, `cloud_auth/use-key`,
//! `cloud_auth/banner` (`…/signin`, `…/use-key`), `cloud_auth/oauth` (`…/code`, `…/url`,
//! `…/copy`, `…/open`, `…/waiting`, `…/output`, `…/error`, `…/retry`, `…/cancel`),
//! `cloud_auth/key` (`…/id`, `…/secret`, `…/where`, `…/docs`, `…/error`, `…/cancel`,
//! `…/submit`). Toasts: `cloud_auth-needs-key`, `cloud_auth-signed-in`, `cloud_auth-key-saved`,
//! `cloud_auth-signed-out`.

pub mod api_key;
pub mod auth_aware;
pub mod chip;
pub mod key_dialog;
pub mod oauth;
pub mod org_pin;
pub mod paste;
pub mod scenes;
pub mod section;
pub mod state;
pub mod status;
pub mod watch;

use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{Cx, Tx};
use serde::Deserialize;
use wb_chctl::Invocation;
use wb_chctl::models::cloud_auth::AuthState;
use wb_core::{JobState, Visibility};

#[allow(unused_imports, reason = "re-exported for callers outside cloud_auth")]
pub use paste::parse_key_paste;
use state::{Check, Logout, Reason};
pub use state::{CloudAuthState, WriteAbility};

use crate::action::Action;
use crate::feature::{Feature, ToolbarSlot, ToolbarSpec, ViewCtx};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;

/// ClickHouse Cloud Console URL opened from the top-right Cloud popover.
pub const CLOUD_CONSOLE_URL: &str = "https://clickhouse.cloud";

/// Opens the top-right ClickHouse Cloud account popover.
///
/// All sign-in, account creation, credential diagnostics, and sign-out live in the top-right
/// toolbar chip (`cloud_auth/chip`); other views call this to guide the user there rather than
/// duplicating auth controls.
pub fn open_popover(s: &mut AppState) {
    s.cloud_auth.popover_open = true;
    s.cloud_auth.logout_open = false;
    s.cloud_auth.changed();
}

pub static FEATURE: Feature = Feature {
    id: "cloud_auth",
    toolbar: &[ToolbarSpec {
        slot: ToolbarSlot::Trailing,
        // Before the jobs indicator (100): the chip's width changes as checks land, and items
        // to its right would move under a pointer.
        order: 50,
        build: chip::chip,
    }],
    overlays: Some(overlays),
    poll: Some(poll),
    ..Feature::NONE
};

pub static AUTH_STATUS: Action = Action {
    id: "cloud.auth-status",
    title: "Check Cloud credentials",
    section: "Cloud",
    keywords: &["auth", "status", "whoami", "refresh"],
    command_preview: Some(|_| Some(chip::STATUS_COMMAND.to_owned())),
    run: |s, tx| {
        status::request(s, Reason::User);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

pub static SIGN_IN: Action = Action {
    id: "cloud.sign-in",
    title: "Sign in to ClickHouse Cloud (read-only)",
    section: "Cloud",
    keywords: &["login", "oauth", "browser"],
    command_preview: Some(|_| Some("clickhousectl cloud auth login --json".to_owned())),
    run: chip::sign_in,
    ..Action::BASE
};

pub static SIGN_OUT: Action = Action {
    id: "cloud.sign-out",
    title: "Sign out of ClickHouse Cloud…",
    section: "Cloud",
    keywords: &["logout", "credentials"],
    command_preview: Some(|_| Some(chip::logout_command(Logout::Everywhere))),
    run: |s, _| {
        s.cloud_auth.popover_open = true;
        s.cloud_auth.logout_open = true;
        s.cloud_auth.changed();
    },
    ..Action::BASE
};

pub static USE_API_KEY: Action = Action {
    id: "cloud.use-api-key",
    title: "Use a Cloud API key (read and write)…",
    section: "Cloud",
    keywords: &["login", "api key", "secret", "write"],
    command_preview: Some(|_| {
        Some(
            "clickhousectl cloud auth login --api-key '<redacted>' --api-secret '<redacted>' --json"
                .to_owned(),
        )
    }),
    run: |s, tx| {
        key_dialog::open(s);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

#[allow(dead_code, reason = "registered in actions.rs after Wave 3")]
pub static SIGNUP: Action = Action {
    id: "cloud-auth.signup",
    title: "Create ClickHouse Cloud account",
    section: "Cloud",
    keywords: &["signup", "register", "account", "new", "cloud"],
    command_preview: Some(|_| Some(signup_invocation().display())),
    run: |s, tx| {
        start_signup(s);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

/// `clickhousectl cloud auth signup --json`: opens the ClickHouse Cloud sign-up page in the
/// user's browser and reports `{ url, browser_opened }`.
pub fn signup_invocation() -> Invocation {
    Invocation::new(["cloud", "auth", "signup"])
        .json()
        .label("Create ClickHouse Cloud account")
}

#[derive(Default, Deserialize)]
struct SignupReport {
    #[serde(default)]
    url: String,
    #[serde(default)]
    browser_opened: Option<bool>,
}

/// Runs `clickhousectl cloud auth signup --json` via `Chctl` so the user's browser opens the
/// ClickHouse Cloud sign-up page, then toasts next steps to finish sign-up and sign in via OAuth.
pub fn start_signup(s: &mut AppState) {
    if s.cloud_auth.signup_call.is_some() {
        return;
    }
    if s.cloud_auth.backend.is_none() {
        s.cloud_auth.backend = status::backend(s);
    }
    let mut inv = signup_invocation();
    if let Some(d) = cloud_cwd(s) {
        inv = inv.cwd(d);
    }
    let Some(b) = s.cloud_auth.backend.as_ref() else {
        s.toasts.push(ToastSpec {
            key: "cloud_auth-signup".to_owned(),
            title: "Couldn't open ClickHouse Cloud sign-up".to_owned(),
            body: Some("clickhousectl isn't available yet.".to_owned()),
            kind: ToastKind::Failure,
            action: None,
        });
        s.cloud_auth.changed();
        return;
    };
    s.cloud_auth.popover_open = false;
    s.cloud_auth.signup_call = Some(b.run(inv));
    s.cloud_auth.changed();
}

fn land_signup(s: &mut AppState) -> bool {
    let Some(call) = s.cloud_auth.signup_call.as_mut() else {
        return false;
    };
    let Some(result) = call.take() else {
        return false;
    };
    s.cloud_auth.signup_call = None;
    let (kind, title, body, action) = match result {
        Ok(out) => {
            let report = wb_chctl::decode::<SignupReport>(&out.stdout).ok();
            match report {
                Some(r) if r.browser_opened == Some(false) && !r.url.is_empty() => (
                    ToastKind::Info,
                    "Create a ClickHouse Cloud account",
                    Some(format!(
                        "Open {} to finish sign-up, then sign in via OAuth.",
                        r.url
                    )),
                    Some((section::SIGN_IN, SIGN_IN.id)),
                ),
                _ => (
                    ToastKind::Info,
                    "Opened ClickHouse Cloud sign-up",
                    Some(
                        "Finish creating your account in the browser, then sign in via OAuth."
                            .to_owned(),
                    ),
                    Some((section::SIGN_IN, SIGN_IN.id)),
                ),
            }
        }
        Err(e) => (
            ToastKind::Failure,
            "Couldn't open ClickHouse Cloud sign-up",
            Some(e.to_string()),
            None,
        ),
    };
    s.toasts.push(ToastSpec {
        key: "cloud_auth-signup".to_owned(),
        title: title.to_owned(),
        body,
        kind,
        action,
    });
    s.cloud_auth.changed();
    true
}

/// Where every Cloud invocation runs: the active project, else `~/.clickhouse/workbench/home/`.
pub fn cloud_cwd(s: &AppState) -> Option<PathBuf> {
    status::app_cloud_cwd(s)
}

/// The chctl other features use for one-off Cloud invocations (dialogs, reads outside the
/// scheduler): exit 4 from any of them reaches [`on_auth_required`] through `AuthAware`.
/// `None` until a window has chctl; headless callers use the fake and report an
/// `AuthRequired` result with [`on_auth_required`] themselves.
#[allow(
    dead_code,
    reason = "WB-017–WB-020 run their one-off Cloud invocations through it"
)]
pub fn aware_chctl(s: &AppState) -> Option<std::sync::Arc<dyn wb_chctl::Chctl>> {
    let inner = s.services.chctl.clone()?;
    Some(std::sync::Arc::new(auth_aware::AuthAware::new(
        auth_aware::Shared(inner),
        s.cloud_auth.signals.clone(),
    )))
}

/// Shown when a write is refused under OAuth.
pub const NEEDS_KEY: &str =
    "This needs an API key (you are signed in with OAuth, which is read-only)";
/// The banner's message when the inventory's refresh was refused.
pub const REFUSED: &str = "ClickHouse Cloud refused the saved credentials.";

/// An exit 4 from any Cloud invocation.
pub fn on_auth_required(s: &mut AppState, mutating: bool, message: String) {
    if mutating && s.cloud_auth.write_ability() == WriteAbility::NeedsApiKey {
        s.toasts.push(ToastSpec {
            key: "cloud_auth-needs-key".to_owned(),
            title: NEEDS_KEY.to_owned(),
            body: None,
            kind: ToastKind::Failure,
            action: Some(("Use API key…", USE_API_KEY.id)),
        });
        return;
    }
    let ca = &mut s.cloud_auth;
    match ca.state() {
        // Already asking to sign in: no further toasts or banners.
        Some(AuthState::SignedOut)
        | Some(AuthState::LoginRequired { .. })
        | Some(AuthState::NeedsSignIn { .. }) => {}
        Some(AuthState::Active(a)) => {
            let source = Some(a.source.clone());
            ca.check = Check::Known(AuthState::NeedsSignIn { message, source });
            ca.hold = true;
            ca.changed();
            status::request(s, Reason::AfterExit4);
        }
        // Not known yet: the check decides.
        None => status::request(s, Reason::AfterExit4),
    }
}

/// `cloud auth logout [--oauth | --api-keys] --json` (text output; the exit code is the result).
pub fn logout(s: &mut AppState, which: Logout) {
    let mut args = vec!["cloud", "auth", "logout"];
    args.extend(which.flag());
    let mut inv = Invocation::new(args)
        .json()
        .mutating()
        .label("Sign out of ClickHouse Cloud");
    if let Some(d) = cloud_cwd(s) {
        inv = inv.cwd(d);
    }
    let Some(b) = s.cloud_auth.backend.as_ref() else {
        return;
    };
    s.cloud_auth.logout_call = Some((which, b.run(inv)));
    s.cloud_auth.changed();
}

fn land_logout(s: &mut AppState) -> bool {
    let Some((_, call)) = s.cloud_auth.logout_call.as_mut() else {
        return false;
    };
    let Some(result) = call.take() else {
        return false;
    };
    s.cloud_auth.logout_call = None;
    let (kind, title, body) = match result {
        Ok(_) => (ToastKind::Success, "Signed out of ClickHouse Cloud", None),
        Err(e) => (ToastKind::Failure, "Sign-out failed", Some(e.to_string())),
    };
    s.toasts.push(ToastSpec {
        key: "cloud_auth-signed-out".to_owned(),
        title: title.to_owned(),
        body,
        kind,
        action: None,
    });
    status::request(s, Reason::Logout);
    s.cloud_auth.changed();
    true
}

/// Keeps the inventory's Cloud cwd on [`cloud_cwd`] (which creates the workbench home in a real
/// run: this poll runs before the scheduler's first tick), and re-checks on a project switch.
fn follow_project(s: &mut AppState) {
    let cwd = cloud_cwd(s);
    if s.inventory.cloud_cwd != cwd {
        s.inventory.cloud_cwd = cwd;
    }
    let project = s.projects.active_path().map(Path::to_path_buf);
    let ca = &mut s.cloud_auth;
    if ca.project_seen.as_ref() != Some(&project) {
        let switched = ca.project_seen.is_some();
        ca.project_seen = Some(project);
        if switched {
            status::request(s, Reason::Project);
        }
    }
}

/// Re-checks on focus when the last check is older than 5 minutes, or at once when it wasn't
/// signed in (a login in a terminal, then back to the app).
fn follow_focus(s: &mut AppState, now: f64) {
    let v = s.inventory.scheduler.visibility();
    let ca = &mut s.cloud_auth;
    if ca.last_visibility == Some(v) {
        return;
    }
    let refocused = v == Visibility::Focused && ca.last_visibility.is_some();
    ca.last_visibility = Some(v);
    let stale = !ca.signed_in()
        || ca
            .last_check
            .is_none_or(|t| now - t >= status::FOCUS_RECHECK_SECS);
    if refocused && stale {
        status::request(s, Reason::Focus);
    }
}

/// Exit 4s from the refresh scheduler, from jobs and from `AuthAware`.
fn observe_exit4(s: &mut AppState) {
    let paused = s.inventory.scheduler.cloud_paused();
    if paused && !s.cloud_auth.seen_paused {
        s.cloud_auth.seen_paused = true;
        on_auth_required(s, false, REFUSED.to_owned());
    } else if !paused {
        s.cloud_auth.seen_paused = false;
    }
    let g = s.jobs.runner.generation();
    if g != s.cloud_auth.seen_jobs || !s.cloud_auth.jobs_primed {
        // Jobs that had already failed when the app started (restored) are not this session's.
        let first = !s.cloud_auth.jobs_primed;
        s.cloud_auth.jobs_primed = true;
        s.cloud_auth.seen_jobs = g;
        let mut refused = Vec::new();
        for j in s.jobs.runner.jobs() {
            let JobState::Failed {
                error,
                maybe_applied,
            } = &j.state
            else {
                continue;
            };
            if !error.is_auth() || !s.cloud_auth.handled_jobs.insert(j.id) {
                continue;
            }
            let step_writes = j
                .history
                .last()
                .and_then(|h| j.spec.steps.get(h.step))
                .is_some_and(|st| st.inv().mutating);
            if !first {
                refused.push((*maybe_applied || step_writes, error.message.clone()));
            }
        }
        for (mutating, message) in refused {
            on_auth_required(s, mutating, message);
        }
    }
    for sig in s.cloud_auth.signals.drain() {
        on_auth_required(s, sig.mutating, sig.message);
    }
}

/// chctl couldn't be found or started at all (`Services::error`, no backend): the check can't
/// run, so say so rather than "checking…" for ever.
fn no_chctl(s: &mut AppState) {
    let ca = &s.cloud_auth;
    if ca.backend.is_some() || ca.failure().is_some() {
        return;
    }
    let Some(e) = &s.services.error else {
        return;
    };
    let details = e.clone();
    let ca = &mut s.cloud_auth;
    ca.check = Check::Failed(state::Failure {
        title: state::COULDNT_RUN.to_owned(),
        details,
    });
    ca.changed();
}

/// The `FEATURE` poll.
fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.cloud_auth.now = now;
    // Toasts this feature raises are changes too.
    let before = (s.cloud_auth.generation, s.toasts.generation());
    if s.cloud_auth.backend.is_none() {
        s.cloud_auth.backend = status::backend(s);
        if s.cloud_auth.backend.is_some() && s.cloud_auth.last_check.is_none() {
            status::request(s, Reason::Startup);
        }
    }
    no_chctl(s);
    follow_project(s);
    follow_focus(s, now);
    observe_exit4(s);
    let mut changed = status::land(s);
    changed |= status::issue(s, now);
    // An inline answer is there at once.
    changed |= status::land(s);
    changed |= land_logout(s);
    changed |= land_signup(s);
    changed |= oauth::poll(s, now);
    changed |= key_dialog::poll(s, now);
    let watching = watch::poll(s, now);
    // A login or logout may have queued a check: start it in this frame.
    changed |= status::issue(s, now);
    changed |= status::land(s);
    let next = [oauth::deadline(s), key_dialog::deadline(s), watching]
        .into_iter()
        .flatten()
        .fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.min(t))));
    if let Some(at) = next {
        tx.wake_after(Duration::from_secs_f64((at - now).max(0.0)));
    }
    changed || (s.cloud_auth.generation, s.toasts.generation()) != before
}

fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    oauth::overlay(s, vcx);
    key_dialog::overlay(s, vcx);
}

#[cfg(test)]
mod labels_tests;
#[cfg(test)]
mod real_run_tests;
#[cfg(test)]
mod tests;
