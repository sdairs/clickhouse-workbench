//! FU-13: the Cloud cwd always exists before a Cloud invocation runs, and a login or logout made
//! outside the app (`clickhousectl cloud auth login` in a terminal) is noticed.
//!
//! - [`ensure_dir`] creates `<workbench root>/home/` the first time a real run hands it out
//!   ([`super::status::app_cloud_cwd`]), so the scheduler's first `cloud org list`, the status
//!   check, login, logout and every one-off invocation find it.
//! - While not signed in, [`poll`] compares the modification times of `~/.clickhouse/tokens.json`
//!   and `<cloud cwd>/.clickhouse/credentials.json` with the ones seen when the last check was
//!   issued, every [`WATCH_SECS`]; a change re-checks (`Reason::Credentials`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use super::state::Reason;
use super::status;
use crate::state::AppState;

/// How often the credential files are looked at while not signed in.
pub const WATCH_SECS: f64 = 2.0;

/// The workbench root and the OAuth token file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dirs {
    /// `$WB_HOME`, else `~/.clickhouse/workbench`.
    pub wb_root: Option<PathBuf>,
    /// `~/.clickhouse/tokens.json` (chctl's OAuth store, global).
    pub tokens: Option<PathBuf>,
}

impl Dirs {
    pub fn from_env() -> Dirs {
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty());
        Dirs {
            wb_root: wb_core::persist::Paths::from_env().map(|p| p.root),
            tokens: home.map(|h| PathBuf::from(h).join(".clickhouse").join("tokens.json")),
        }
    }
}

/// The app's [`Dirs`]: the test override, else the environment.
pub fn dirs(s: &AppState) -> Dirs {
    s.cloud_auth.dirs.clone().unwrap_or_else(Dirs::from_env)
}

/// Folders already made this process: [`ensure_dir`] runs from views, so it touches the disk
/// once per path.
static MADE: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Creates `d` (and its parents) once per process. A failure is logged; the invocation that
/// then runs there fails to spawn, and the Cloud section shows it.
pub fn ensure_dir(d: &Path) {
    let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
    if made.contains(d) {
        return;
    }
    if let Err(e) = std::fs::create_dir_all(d) {
        log::warn!("cloud_auth: can't create {}: {e}", d.display());
    }
    made.insert(d.to_owned());
}

/// A real run: a window's runtime on a chctl that isn't the fake. Headless runs, scenes and
/// tests on the fake never touch the disk.
pub fn real_run(s: &AppState) -> bool {
    !s.services.is_fake() && s.services.runtime_handle().is_some()
}

/// The credential files' modification times (`None`: missing).
pub type Stamps = Vec<Option<SystemTime>>;

#[derive(Default)]
pub struct Watch {
    /// When the last check was issued.
    pub seen: Option<Stamps>,
    /// The next look.
    pub next_at: f64,
}

/// The files a login or logout writes: the OAuth tokens and the Cloud cwd's saved API key.
pub fn files(s: &AppState) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = dirs(s).tokens.into_iter().collect();
    if let Some(d) = status::app_cloud_cwd(s) {
        out.push(d.join(".clickhouse").join("credentials.json"));
    }
    out
}

pub fn stamps(s: &AppState) -> Stamps {
    files(s)
        .iter()
        .map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
        .collect()
}

/// Records what the files looked like when a check was issued.
pub fn note_check(s: &mut AppState) {
    s.cloud_auth.watch.seen = Some(stamps(s));
}

/// Looks at the files while not signed in; a change asks for a check. Returns the next look's
/// time while watching.
pub fn poll(s: &mut AppState, now: f64) -> Option<f64> {
    let ca = &s.cloud_auth;
    if ca.backend.is_none() || ca.signed_in() {
        return None;
    }
    if ca.checking() || ca.watch.seen.is_none() {
        return Some(now + WATCH_SECS);
    }
    if now < ca.watch.next_at {
        return Some(ca.watch.next_at);
    }
    let current = stamps(s);
    let ca = &mut s.cloud_auth;
    ca.watch.next_at = now + WATCH_SECS;
    if ca.watch.seen.as_ref() != Some(&current) {
        ca.watch.seen = Some(current);
        status::request(s, Reason::Credentials);
    }
    Some(s.cloud_auth.watch.next_at)
}
