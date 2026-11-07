//! Where Cloud commands run ([`cloud_cwd`]), how this feature runs chctl ([`Backend`]), and the
//! `cloud auth status` check: when it runs and how its answer lands.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use wb_chctl::models::cloud_auth::{AuthState, AuthStatus, parse_auth_status};
use wb_chctl::{Chctl, ChctlError, CommandSink, FakeChctl, Invocation, Output};
use wb_core::Wake;

use super::state::{Check, Failure, Reason, usable};
use crate::state::AppState;

/// `cloud auth status` timeout (it checks whoami with a 5 s timeout of its own).
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(15);
/// On window focus, re-check when the last check is older than this.
pub const FOCUS_RECHECK_SECS: f64 = 300.0;
/// The folder under the workbench root Cloud commands run in when no project is open.
pub const HOME_DIR: &str = "home";

/// Where every Cloud invocation runs: the active project (chctl reads API keys from
/// `<cwd>/.clickhouse/credentials.json` and `CLICKHOUSE_CLOUD_API_*` from `<cwd>/.env`), else
/// `<workbench root>/home/` (`~/.clickhouse/workbench/home/`). `None` only when there is no
/// root either (no `HOME`): the app's own cwd.
pub fn cloud_cwd(project: Option<&Path>, wb_root: Option<&Path>) -> Option<PathBuf> {
    match project {
        Some(p) => Some(p.to_owned()),
        None => wb_root.map(|r| r.join(HOME_DIR)),
    }
}

/// [`cloud_cwd`] for the app as it is now: the active project is WB-011's
/// (`AppState::projects.active_path()`); the root is `$WB_HOME`, else
/// `~/.clickhouse/workbench`. In a real run the workbench home is created before it is handed
/// out (FU-13: a missing cwd made every Cloud invocation fail to spawn).
pub fn app_cloud_cwd(s: &AppState) -> Option<PathBuf> {
    let root = super::watch::dirs(s).wb_root;
    let project = s.projects.active_path();
    let cwd = cloud_cwd(project, root.as_deref());
    if project.is_none()
        && super::watch::real_run(s)
        && let Some(d) = &cwd
    {
        super::watch::ensure_dir(d);
    }
    cwd
}

/// How this feature runs chctl: answered at once from the fake (headless, scenes, tests), or on
/// the worker runtime.
pub enum Backend {
    Inline(Arc<FakeChctl>),
    Tokio {
        rt: tokio::runtime::Handle,
        chctl: Arc<dyn Chctl>,
        /// The real binary, for the PTY login; `None` on a fake.
        bin: Option<PathBuf>,
        wake: Wake,
        sink: Arc<dyn CommandSink>,
    },
}

/// One invocation's result, now or later.
pub enum Call {
    Ready(Option<Box<Result<Output, ChctlError>>>),
    Waiting(mpsc::Receiver<Result<Output, ChctlError>>),
}

impl Call {
    /// The result once it has landed (taken once).
    pub fn take(&mut self) -> Option<Result<Output, ChctlError>> {
        match self {
            Call::Ready(r) => r.take().map(|b| *b),
            Call::Waiting(rx) => match rx.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(ChctlError::Cancelled)),
            },
        }
    }
}

impl Backend {
    pub fn run(&self, inv: Invocation) -> Call {
        match self {
            Backend::Inline(fake) => Call::Ready(Some(Box::new(fake.respond_now(&inv)))),
            Backend::Tokio {
                rt, chctl, wake, ..
            } => {
                let (tx, rx) = mpsc::channel();
                let (chctl, wake) = (chctl.clone(), wake.clone());
                rt.spawn(async move {
                    let _ = tx.send(chctl.run(inv).await);
                    wake();
                });
                Call::Waiting(rx)
            }
        }
    }
}

/// Builds the backend from `Services` once chctl is there; `None` until then.
pub fn backend(s: &AppState) -> Option<Backend> {
    let sv = &s.services;
    if let (Some(rt), Some(chctl)) = (sv.runtime_handle(), sv.chctl.clone()) {
        return Some(Backend::Tokio {
            rt,
            chctl,
            bin: sv.chctl_bin.clone(),
            wake: crate::services::wake(sv),
            sink: crate::services::sink(s),
        });
    }
    sv.fake().map(|f| Backend::Inline(f.clone()))
}

/// `cloud auth status --json` in the Cloud cwd.
pub fn status_invocation(cwd: Option<&Path>) -> Invocation {
    let inv = Invocation::new(["cloud", "auth", "status"])
        .json()
        .timeout(STATUS_TIMEOUT)
        .label("Check Cloud credentials");
    match cwd {
        Some(d) => inv.cwd(d),
        None => inv,
    }
}

/// Asks for a check; [`issue`] starts it once nothing else runs. A pending automatic re-check
/// (after an exit 4) gives way to any other reason.
pub fn request(s: &mut AppState, reason: Reason) {
    let st = &mut s.cloud_auth;
    if st.queued.is_none() || reason != Reason::AfterExit4 {
        st.queued = Some(reason);
    }
}

/// Issues a queued check when the backend is there. True when one started.
pub fn issue(s: &mut AppState, now: f64) -> bool {
    if s.cloud_auth.status_call.is_some() {
        return false;
    }
    let Some(reason) = s.cloud_auth.queued else {
        return false;
    };
    let cwd = app_cloud_cwd(s);
    let Some(b) = s.cloud_auth.backend.as_ref() else {
        return false;
    };
    let call = b.run(status_invocation(cwd.as_deref()));
    super::watch::note_check(s);
    let st = &mut s.cloud_auth;
    st.queued = None;
    st.last_check = Some(now);
    st.status_call = Some((reason, call));
    st.changed();
    true
}

/// Lands a finished check. True when it landed.
pub fn land(s: &mut AppState) -> bool {
    let Some((reason, call)) = s.cloud_auth.status_call.as_mut() else {
        return false;
    };
    let reason = *reason;
    let Some(result) = call.take() else {
        return false;
    };
    s.cloud_auth.status_call = None;
    match result.and_then(|out| wb_chctl::decode::<AuthStatus>(&out.stdout)) {
        Ok(st) => apply(s, parse_auth_status(&st), reason),
        Err(e) => {
            if !matches!(e, wb_chctl::ChctlError::Spawn(_)) {
                log::warn!("cloud_auth: status check failed: {e}");
            }
            s.cloud_auth.check = Check::Failed(Failure::of(&e));
        }
    }
    s.cloud_auth.changed();
    true
}

/// Applies a mapped status. After an exit 4 a usable answer keeps the "sign in again" state (the
/// command was refused whatever whoami says); any other usable answer ends the Cloud pause, and
/// one that follows a check that wasn't usable (signed out, a login made in a terminal, a
/// failed check) refreshes every Cloud list now.
pub fn apply(s: &mut AppState, st: AuthState, reason: Reason) {
    let ca = &mut s.cloud_auth;
    if reason == Reason::AfterExit4 && ca.hold && usable(&st) {
        return;
    }
    let ok = usable(&st);
    let was_unusable = match &ca.check {
        Check::Unchecked => false,
        Check::Known(prev) => !usable(prev),
        Check::Failed(_) => true,
    };
    ca.check = Check::Known(st);
    if ok {
        ca.hold = false;
        if s.inventory.scheduler.cloud_paused() || was_unusable {
            s.inventory.scheduler.resume_cloud();
            ca.seen_paused = false;
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn cloud_cwd_is_the_project_else_the_workbench_home() {
        let root = Path::new("/fixture/wb");
        assert_eq!(
            cloud_cwd(Some(Path::new("/fixture/acme")), Some(root)),
            Some(PathBuf::from("/fixture/acme"))
        );
        assert_eq!(
            cloud_cwd(None, Some(root)),
            Some(PathBuf::from("/fixture/wb/home"))
        );
        assert_eq!(cloud_cwd(None, None), None);
    }

    #[test]
    fn status_runs_with_json_a_timeout_and_the_cwd() {
        let inv = status_invocation(Some(Path::new("/fixture/acme")));
        assert_eq!(inv.args, ["cloud", "auth", "status", "--json"]);
        assert_eq!(inv.cwd.as_deref(), Some(Path::new("/fixture/acme")));
        assert_eq!(inv.timeout, Some(STATUS_TIMEOUT));
        assert!(!inv.mutating);
    }
}
