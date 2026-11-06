//! Install, Use and Remove as WB-010 jobs: one mutating `Run` step each, so the Jobs dock and
//! the toasts show them like any other job. chctl hides install progress in JSON mode and has
//! no machine-readable progress (CHG-06), so a running job is an indeterminate spinner with its
//! elapsed time.
//!
//! When one of the page's jobs ends, [`sync`] reacts: the job's generic toast is replaced by a
//! precise one once the re-read lands ("Installed 26.10.1.1023"), `version_already_installed`
//! becomes an info toast, `invalid_version` goes inline under the exact-version field, and the
//! remove guards (`version_is_default`, `server_running`) move the remove dialog on. Any job
//! that installs, uses or removes a version, whoever started it, triggers a re-read.

use std::collections::BTreeSet;

use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::{Job, JobId, JobSpec, JobState};

use super::remove::Guard;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;

/// `local install` downloads a build: 15 minutes.
pub const INSTALL_TIMEOUT_SECS: u64 = 15 * 60;
/// `local use` of an installed version only switches a marker: 60 seconds.
pub const USE_TIMEOUT_SECS: u64 = 60;
/// `local remove` (with `--force` it stops servers first).
pub const REMOVE_TIMEOUT_SECS: u64 = 3 * 60;

/// The error codes the page reacts to (contract rule 4: codes, never messages).
pub const ALREADY_INSTALLED: &str = "version_already_installed";
pub const INVALID_VERSION: &str = "invalid_version";
pub const IS_DEFAULT: &str = "version_is_default";
pub const SERVER_RUNNING: &str = "server_running";

/// What one of the page's jobs does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Install { force: bool },
    Use { global: bool },
    Remove { force: bool },
}

/// A job this page started, while it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tracked {
    pub op: Op,
    /// The version argument as given (`26.10`, `stable`, `26.9.1.1312`).
    pub version: String,
    /// Started from the "Install exact version…" field: `invalid_version` shows inline.
    pub typed: bool,
}

/// A finished job whose toast waits for the re-read.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub job: JobId,
    pub op: Op,
    pub version: String,
    /// Installed builds before it ran.
    pub before: BTreeSet<String>,
    pub had_default: bool,
}

/// `local install <v> [--force] --json`.
pub fn install_args(version: &str, force: bool) -> Vec<String> {
    let mut a = vec!["local".to_owned(), "install".to_owned(), version.to_owned()];
    if force {
        a.push("--force".to_owned());
    }
    a.push("--json".to_owned());
    a
}

/// `local use <v> [--no-global] --json`: `global` false skips the `~/.local/bin/clickhouse` link.
pub fn use_args(version: &str, global: bool) -> Vec<String> {
    let mut a = vec!["local".to_owned(), "use".to_owned(), version.to_owned()];
    if !global {
        a.push("--no-global".to_owned());
    }
    a.push("--json".to_owned());
    a
}

/// `local remove <v> [--force] --json`.
pub fn remove_args(version: &str, force: bool) -> Vec<String> {
    let mut a = vec!["local".to_owned(), "remove".to_owned(), version.to_owned()];
    if force {
        a.push("--force".to_owned());
    }
    a.push("--json".to_owned());
    a
}

/// `local use` installs a missing version first, so it gets the install timeout unless the
/// version is known to be installed.
pub fn use_timeout(installed: bool) -> u64 {
    if installed {
        USE_TIMEOUT_SECS
    } else {
        INSTALL_TIMEOUT_SECS
    }
}

fn one_step(title: String, label: &str, args: Vec<String>, timeout: u64, s: &AppState) -> JobSpec {
    let mut inv = InvocationSpec::mutating(args).cwd(super::cwd(s));
    inv.timeout_secs = Some(timeout);
    JobSpec {
        title,
        target: None,
        steps: vec![StepSpec::Run {
            label: label.to_owned(),
            inv,
        }],
    }
}

fn track(s: &mut AppState, spec: JobSpec, t: Tracked) -> JobId {
    let id = s.jobs.runner.start(spec);
    s.versions.tracked.insert(id, t);
    id
}

/// Installs `version` ("Install 26.10"; with `force`, "Reinstall …").
pub fn install(s: &mut AppState, version: &str, force: bool, typed: bool) -> JobId {
    let title = if force {
        format!("Reinstall {version}")
    } else {
        format!("Install {version}")
    };
    let spec = one_step(
        title,
        "Download and install",
        install_args(version, force),
        INSTALL_TIMEOUT_SECS,
        s,
    );
    s.versions.exact_error = None;
    let op = Op::Install { force };
    let version = version.to_owned();
    track(s, spec, Tracked { op, version, typed })
}

/// Makes `version` the default, with the popover's symlink choice.
pub fn use_version(s: &mut AppState, version: &str) -> JobId {
    let global = s.versions.use_global;
    let timeout = use_timeout(s.versions.is_installed(version));
    let spec = one_step(
        format!("Use {version}"),
        "Set the default version",
        use_args(version, global),
        timeout,
        s,
    );
    s.versions.use_popover = None;
    let version = version.to_owned();
    let op = Op::Use { global };
    track(
        s,
        spec,
        Tracked {
            op,
            version,
            typed: false,
        },
    )
}

/// Removes `version`; only the dialog's explicit force button passes `force`.
pub fn remove(s: &mut AppState, version: &str, force: bool) -> JobId {
    let title = if force {
        format!("Remove {version} (force)")
    } else {
        format!("Remove {version}")
    };
    let spec = one_step(
        title,
        "Remove the version",
        remove_args(version, force),
        REMOVE_TIMEOUT_SECS,
        s,
    );
    let version = version.to_owned();
    let op = Op::Remove { force };
    track(
        s,
        spec,
        Tracked {
            op,
            version,
            typed: false,
        },
    )
}

/// The page's running job on `version` (as given), if any.
pub fn running_on(s: &AppState, version: &str) -> Option<JobId> {
    s.versions
        .tracked
        .iter()
        .find(|(_, t)| t.version == version)
        .map(|(id, _)| *id)
}

/// Whether a job installs, uses or removes a version (or starts a server, which may install
/// one): its end changes what this page shows.
pub fn touches_versions(j: &Job) -> bool {
    j.spec.steps.iter().any(|st| {
        let a = &st.inv().args;
        let at = |i: usize, w: &str| a.get(i).is_some_and(|x| x == w);
        at(0, "local")
            && (at(1, "install")
                || at(1, "use")
                || at(1, "remove")
                || (at(1, "clickhouse") && at(2, "start"))
                || (at(1, "server") && at(2, "start")))
    })
}

/// The toast key WB-010 gives a job, so the page's toast replaces the generic one.
fn toast_key(id: JobId) -> String {
    format!("job-{}", id.0)
}

/// Follows the runner: re-reads after version jobs end, and settles the page's own. True when
/// anything the page shows changed.
pub fn sync(s: &mut AppState) -> bool {
    let generation = s.jobs.runner.generation();
    if s.versions.seen_generation == Some(generation) {
        return false;
    }
    s.versions.seen_generation = Some(generation);
    let mut ended: Vec<(JobId, JobState, bool)> = Vec::new();
    let seeded = s.versions.seeded;
    for j in s.jobs.runner.jobs() {
        if !j.state.is_finished() || s.versions.finished.contains(&j.id) {
            continue;
        }
        ended.push((j.id, j.state.clone(), touches_versions(j)));
    }
    s.versions.seeded = true;
    let mut changed = !s.versions.tracked.is_empty();
    for (id, state, touches) in ended {
        s.versions.finished.insert(id);
        // Jobs that had already ended when the page first looked (restored from jobs.json)
        // change nothing now.
        if !seeded {
            continue;
        }
        if touches && super::is_open(s) {
            s.versions.want_local();
            changed = true;
        }
        if let Some(t) = s.versions.tracked.remove(&id) {
            finished(s, id, t, &state);
            changed = true;
        }
    }
    changed
}

fn finished(s: &mut AppState, id: JobId, t: Tracked, state: &JobState) {
    let before: BTreeSet<String> = s
        .versions
        .installed
        .data
        .iter()
        .flat_map(|l| l.versions.iter().map(|v| v.version.clone()))
        .collect();
    let had_default = s.versions.which.data.is_some();
    let code = match state {
        JobState::Failed { error, .. } => Some(error.code.as_str()),
        _ => None,
    };
    match (&t.op, state, code) {
        (Op::Install { .. } | Op::Use { .. }, JobState::Succeeded, _) => {
            // Even with the page closed, so the toast can say what landed.
            s.versions.want_local();
            s.versions.pending.push(Pending {
                job: id,
                op: t.op.clone(),
                version: t.version.clone(),
                before,
                had_default,
            });
        }
        (Op::Install { .. }, _, Some(ALREADY_INSTALLED)) => {
            s.toasts.push(ToastSpec {
                key: toast_key(id),
                title: format!("{} is already installed", t.version),
                body: Some("Reinstall replaces it with a fresh download.".into()),
                kind: ToastKind::Info,
                action: None,
            });
        }
        (Op::Install { .. }, _, Some(INVALID_VERSION)) if t.typed => {
            if let JobState::Failed { error, .. } = state {
                s.versions.exact_error = Some(error.message.clone());
            }
            s.toasts.close(&toast_key(id));
        }
        (Op::Remove { .. }, JobState::Succeeded, _) => {
            let was_default = s
                .versions
                .installed
                .data
                .as_ref()
                .and_then(|l| l.default_version())
                == Some(t.version.as_str());
            if s.versions
                .remove
                .as_ref()
                .is_some_and(|d| d.version == t.version)
            {
                s.versions.remove = None;
            }
            s.versions.want_local();
            s.toasts.push(ToastSpec {
                key: toast_key(id),
                title: format!("Removed {}", t.version),
                body: was_default.then(|| {
                    "The default version and the ~/.local/bin/clickhouse symlink were cleared."
                        .to_owned()
                }),
                kind: ToastKind::Success,
                action: None,
            });
        }
        (Op::Remove { .. }, _, _) => removal_failed(s, id, &t, state),
        _ => {}
    }
}

/// A remove that didn't succeed: the guards move the dialog on; anything else shows in it.
fn removal_failed(s: &mut AppState, id: JobId, t: &Tracked, state: &JobState) {
    let Some(d) = s
        .versions
        .remove
        .as_mut()
        .filter(|d| d.version == t.version)
    else {
        // The dialog was closed: the generic toast stands.
        return;
    };
    d.running = false;
    match state {
        JobState::Failed { error, .. } if error.code == IS_DEFAULT => {
            d.guard = Some(Guard::IsDefault {
                message: error.message.clone(),
            });
        }
        JobState::Failed { error, .. } if error.code == SERVER_RUNNING => {
            d.guard = Some(Guard::InUse {
                message: error.message.clone(),
            });
        }
        JobState::Failed { error, .. } => d.error = Some(error.message.clone()),
        JobState::Unknown { reason } => d.error = Some(reason.clone()),
        JobState::Cancelled => {}
        JobState::Queued | JobState::Running { .. } | JobState::Succeeded => return,
    }
    // The dialog says it; a toast would say it twice.
    s.toasts.close(&toast_key(id));
}

/// Names what the finished installs and uses did, from the re-read.
pub fn resolve_pending(s: &mut AppState) {
    let after: Vec<String> = s
        .versions
        .installed
        .data
        .iter()
        .flat_map(|l| l.versions.iter().map(|v| v.version.clone()))
        .collect();
    let default = s.versions.which.data.as_ref().map(|w| w.version.clone());
    for p in std::mem::take(&mut s.versions.pending) {
        let toast = match p.op {
            Op::Install { .. } => {
                let fresh: Vec<&String> = after.iter().filter(|v| !p.before.contains(*v)).collect();
                let exact = fresh
                    .iter()
                    .find(|v| super::matches_spec(v, &p.version))
                    .or(fresh.first())
                    .map_or_else(|| p.version.clone(), |v| (*v).clone());
                let became_default = !p.had_default && default.as_deref() == Some(exact.as_str());
                ToastSpec {
                    key: toast_key(p.job),
                    title: format!("Installed {exact}"),
                    body: became_default.then(|| "Set as default".to_owned()),
                    kind: ToastKind::Success,
                    action: None,
                }
            }
            Op::Use { .. } => ToastSpec {
                key: toast_key(p.job),
                title: match &default {
                    Some(d) => format!(
                        "Default is now {} ({d})",
                        wb_chctl::models::local_versions::short_version(d)
                    ),
                    None => format!("Default set to {}", p.version),
                },
                body: Some("Running servers keep their version.".to_owned()),
                kind: ToastKind::Success,
                action: None,
            },
            Op::Remove { .. } => continue,
        };
        s.toasts.push(toast);
    }
}
