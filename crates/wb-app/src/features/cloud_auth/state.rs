//! `AppState::cloud_auth`: what `cloud auth status` last said, the checks and logins in flight,
//! and what the chip, popover, sidebar and dialogs show.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use wb_chctl::models::cloud_auth::{AuthScope, AuthState, Verification};
use wb_core::{JobId, Visibility};

use super::auth_aware::AuthSignals;
use super::key_dialog::KeyDialog;
use super::oauth::OAuthDialog;
use super::status::{Backend, Call};

/// Whether Cloud writes can go ahead (WB-018/019/020 read it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteAbility {
    /// An API key or env vars: read and write.
    Yes,
    /// Signed in with OAuth, which is read-only: writes need "Use API key…".
    NeedsApiKey,
    /// No usable credentials.
    SignedOut,
    /// Not checked yet, or a scope chctl didn't name: allow, chctl decides.
    Unknown,
}

/// What the app knows about the credentials.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Check {
    /// No `cloud auth status` has landed yet.
    #[default]
    Unchecked,
    Known(AuthState),
    /// `cloud auth status` itself failed (couldn't start chctl, a crash, unreadable output).
    Failed(Failure),
}

/// Why `cloud auth status` itself failed, in the shared error envelope's shape: a headline
/// and the reason under "details".
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// "Couldn't run clickhousectl" (it never started) or "Couldn't check Cloud credentials".
    pub title: String,
    /// The error itself, e.g. the spawn's OS error.
    pub details: String,
}

/// Headline of a [`Failure`] where chctl never started (missing binary, bad cwd, permission).
pub const COULDNT_RUN: &str = "Couldn't run clickhousectl";
/// Headline of any other [`Failure`].
pub const COULDNT_CHECK: &str = "Couldn't check Cloud credentials";

impl Failure {
    pub fn of(e: &wb_chctl::ChctlError) -> Failure {
        let title = match e {
            wb_chctl::ChctlError::Spawn(_) => COULDNT_RUN,
            _ => COULDNT_CHECK,
        };
        Failure {
            title: title.to_owned(),
            details: e.to_string(),
        }
    }
}

/// Why a status check runs. Only a check after an exit 4 keeps Cloud paused when it comes back
/// usable (chctl's whoami can pass while the command was refused).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Startup,
    Project,
    Login,
    Logout,
    AfterExit4,
    Focus,
    User,
    /// `~/.clickhouse/tokens.json` or the Cloud cwd's `.clickhouse/credentials.json` changed
    /// (a login or logout outside the app).
    Credentials,
}

/// The sign-out choice (`cloud auth logout [--oauth | --api-keys]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Logout {
    Everywhere,
    OAuth,
    ApiKeys,
}

impl Logout {
    pub fn flag(self) -> Option<&'static str> {
        match self {
            Logout::Everywhere => None,
            Logout::OAuth => Some("--oauth"),
            Logout::ApiKeys => Some("--api-keys"),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Logout::Everywhere => "all",
            Logout::OAuth => "oauth",
            Logout::ApiKeys => "api-keys",
        }
    }
}

/// `AppState::cloud_auth`.
#[derive(Default)]
pub struct CloudAuthState {
    pub check: Check,
    /// When the last check was issued (poll time).
    pub last_check: Option<f64>,
    pub(super) status_call: Option<(Reason, Call)>,
    /// A check asked for while one was running.
    pub(super) queued: Option<Reason>,
    /// An exit 4 arrived while the credentials looked usable: Cloud stays paused until a login or
    /// a check the person (or a project switch, focus, logout) asked for comes back usable.
    pub hold: bool,
    pub popover_open: bool,
    /// A Details under an auth error (section, banner, popover) is open (FU-18 14, 15).
    pub details_open: bool,
    /// The sign-out choices are showing in the popover.
    pub logout_open: bool,
    pub(super) logout_call: Option<(Logout, Call)>,
    pub(super) signup_call: Option<Call>,
    pub oauth: Option<OAuthDialog>,
    pub key: KeyDialog,
    /// The active project last seen (`None`: no project), to re-check on a switch.
    pub(super) project_seen: Option<Option<PathBuf>>,
    pub(super) last_visibility: Option<Visibility>,
    /// `Scheduler::cloud_paused` last seen, so a pause is handled once.
    pub(super) seen_paused: bool,
    /// Job runner generation last scanned, and the failed jobs already handled.
    pub(super) seen_jobs: u64,
    pub(super) handled_jobs: BTreeSet<JobId>,
    pub(super) jobs_primed: bool,
    pub(super) backend: Option<Backend>,
    /// Exit 4s that `AuthAware` saw on other features' one-off invocations.
    pub signals: Arc<AuthSignals>,
    /// The last poll's time, for handlers that start something.
    pub(super) now: f64,
    /// Bumped when anything the views show changes.
    pub(super) generation: u64,
    /// Where the workbench root and the OAuth token file are; `None` reads the environment
    /// (`$WB_HOME`, `$HOME`). Tests point it at a temp dir.
    pub dirs: Option<super::watch::Dirs>,
    /// The credential files' modification times when the last check was issued, and when to
    /// look again (FU-13).
    pub(super) watch: super::watch::Watch,
}

impl CloudAuthState {
    /// The mapped status, once one has landed.
    pub fn state(&self) -> Option<&AuthState> {
        match &self.check {
            Check::Known(st) => Some(st),
            _ => None,
        }
    }

    /// Whether a Cloud write can go ahead. `Unknown` allows: chctl decides.
    pub fn write_ability(&self) -> WriteAbility {
        match self.state() {
            None => WriteAbility::Unknown,
            Some(AuthState::SignedOut)
            | Some(AuthState::LoginRequired { .. })
            | Some(AuthState::NeedsSignIn { .. }) => WriteAbility::SignedOut,
            Some(AuthState::Active(a)) => match a.scope {
                AuthScope::ReadWrite => WriteAbility::Yes,
                AuthScope::ReadOnly => WriteAbility::NeedsApiKey,
                AuthScope::Unknown(_) => WriteAbility::Unknown,
            },
        }
    }

    /// The Cloud section (sign-in rows or the banner) shows: signed out, login required or
    /// needing sign-in.
    pub fn needs_sign_in(&self) -> bool {
        matches!(
            self.state(),
            Some(AuthState::SignedOut)
                | Some(AuthState::LoginRequired { .. })
                | Some(AuthState::NeedsSignIn { .. })
        )
    }

    /// Whether the last check said usable credentials are active.
    pub fn signed_in(&self) -> bool {
        self.state().is_some_and(usable)
    }

    /// The failed check, if the last one failed.
    pub fn failure(&self) -> Option<&Failure> {
        match &self.check {
            Check::Failed(f) => Some(f),
            _ => None,
        }
    }

    /// Whether a status check is running.
    pub fn checking(&self) -> bool {
        self.status_call.is_some()
    }

    pub(super) fn changed(&mut self) {
        self.generation += 1;
    }
}

/// Usable credentials: an active source that wasn't rejected.
pub fn usable(st: &AuthState) -> bool {
    matches!(st, AuthState::Active(_))
}

/// The chip's text after `Cloud · `.
pub fn chip_label(c: &Check) -> String {
    match c {
        Check::Unchecked => "checking…".to_owned(),
        Check::Failed(f) if f.title == COULDNT_RUN => "couldn't run".to_owned(),
        Check::Failed(_) => "couldn't check".to_owned(),
        Check::Known(AuthState::SignedOut) | Check::Known(AuthState::LoginRequired { .. }) => {
            "signed out".to_owned()
        }
        Check::Known(AuthState::NeedsSignIn { .. }) => "sign in again".to_owned(),
        Check::Known(AuthState::Active(a)) => {
            let scope = match &a.scope {
                AuthScope::ReadOnly => "read-only".to_owned(),
                AuthScope::ReadWrite => "read/write".to_owned(),
                AuthScope::Unknown(s) => s.clone(),
            };
            match a.verification {
                Verification::Unavailable => format!("{scope} · offline"),
                _ => scope,
            }
        }
    }
}
