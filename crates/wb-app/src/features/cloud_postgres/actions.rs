//! Restart, delete and reset password for a Cloud Postgres service (there is no start or stop),
//! the jobs they start ([`pg_job_for`]) and how those jobs end.
//!
//! - **Restart** (`running`): confirm (typed on prod), then a job: `Run` `cloud postgres restart`,
//!   `PollUntil` `/state` done `running`, failed `unavailable`, 15 min. The poll may see `running`
//!   before the restart begins, so the job ends with [`RESTART_NOTE`].
//! - **Delete** (any state but `deleting`): the typed name, always; then `Run` `cloud postgres
//!   delete` and `PollUntil` `get` until `resource_not_found` (20 min). Done deletes the keychain
//!   entry (WB-048); a failure keeps the envelope's message for the inspector.
//! - **Reset password**: confirm (typed on prod), then one mutating call `cloud postgres
//!   reset-password ID --generate` (never `--password`, which puts a secret in argv) whose
//!   `{ password }` opens WB-018's `secret_reveal`.
//! - Every one is disabled with WB-016's tooltip when the credentials can't write, and while a job
//!   runs on the service. No mutation is retried (contract rule 3).

use std::path::PathBuf;
use std::time::Duration;

use rune::{El, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_chctl::models::cloud_postgres::PostgresPassword;
use wb_chctl::{ChctlError, Invocation};
use wb_core::jobs::{Check, InvocationSpec, NotFound, StepSpec};
use wb_core::secrets::SecretKind;
use wb_core::{ActionKind, Confirmation, JobSpec, JobState, Location, Scope, TargetId, Update};

use super::{Followed, can_write, page, selected, source, status};
use crate::action::Action;
use crate::feature::ViewCtx;
use crate::features::cloud_auth::status::{Backend, Call};
use crate::features::env_tags::confirm::{self, ConfirmRequest};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;
use crate::widgets::secret_reveal::SecretReveal;

/// What a job does to a Postgres service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PgAction {
    Create,
    Restart,
    Delete,
}

/// Poll timeouts: create 30 min, restart 15 min, delete 20 min.
pub const CREATE_TIMEOUT_SECS: u64 = 30 * 60;
pub const RESTART_TIMEOUT_SECS: u64 = 15 * 60;
pub const DELETE_TIMEOUT_SECS: u64 = 20 * 60;
/// The reset call's timeout.
pub const RESET_TIMEOUT: Duration = Duration::from_secs(60);

/// How every restart job ends (from `cloud postgres restart --help`).
pub const RESTART_NOTE: &str = "Restart accepted. `state = running` alone does not prove the \
     server restarted; compare `pg_postmaster_start_time()` before and after.";
/// What a delete loses.
pub const DELETE_LOSS: &str = "The service and its data cannot be recovered. Postgres services \
     are deleted from any state, including running.";
pub const RESET_WARNING: &str =
    "Existing connections that use the old password will fail to authenticate.";

fn args(verb: &[&str], org: &str, id: &str) -> Vec<String> {
    let mut a: Vec<String> = ["cloud", "postgres"].map(str::to_owned).to_vec();
    a.extend(verb.iter().map(|s| (*s).to_owned()));
    a.push(id.to_owned());
    a.extend(["--org-id", org, "--json"].map(str::to_owned));
    a
}

pub fn restart_args(org: &str, id: &str) -> Vec<String> {
    args(&["restart"], org, id)
}

pub fn delete_args(org: &str, id: &str) -> Vec<String> {
    args(&["delete"], org, id)
}

/// `cloud postgres reset-password <id> --generate --org-id <org> --json`: chctl generates the
/// password, so none is ever in argv.
pub fn reset_args(org: &str, id: &str) -> Vec<String> {
    let mut a = args(&["reset-password"], org, id);
    a.insert(4, "--generate".to_owned());
    a
}

/// The job for `action` on `id` (a `TargetId::CloudPostgres`), named after `name`.
pub fn pg_job_for(
    action: PgAction,
    id: &TargetId,
    name: &str,
    cwd: Option<PathBuf>,
) -> Option<JobSpec> {
    let TargetId::CloudPostgres { org, id: pg } = id else {
        return None;
    };
    let get = InvocationSpec::read(source::get_args(org, pg)).cwd(cwd.clone());
    let running = Check::state(&["running"], &["unavailable"]);
    let (title, steps) = match action {
        PgAction::Create => (
            format!("Create Postgres {name}"),
            vec![StepSpec::PollUntil {
                label: "Wait for running".into(),
                inv: get,
                check: running,
                timeout_secs: CREATE_TIMEOUT_SECS,
            }],
        ),
        PgAction::Restart => (
            format!("Restart {name}"),
            vec![
                StepSpec::Run {
                    label: "Restart".into(),
                    inv: InvocationSpec::mutating(restart_args(org, pg)).cwd(cwd),
                },
                StepSpec::PollUntil {
                    label: "Wait for running".into(),
                    inv: get,
                    check: running,
                    timeout_secs: RESTART_TIMEOUT_SECS,
                },
            ],
        ),
        PgAction::Delete => (
            format!("Delete {name}"),
            vec![
                StepSpec::Run {
                    label: "Delete".into(),
                    inv: InvocationSpec::mutating(delete_args(org, pg)).cwd(cwd),
                },
                StepSpec::PollUntil {
                    label: "Wait until gone".into(),
                    inv: get,
                    check: Check {
                        pointer: "/state".into(),
                        not_found: NotFound::Done,
                        ..Check::default()
                    },
                    timeout_secs: DELETE_TIMEOUT_SECS,
                },
            ],
        ),
    };
    Some(JobSpec {
        title,
        target: Some(id.key()),
        steps,
    })
}

/// Whether an unfinished job acts on `id`.
pub fn job_running(s: &AppState, id: &TargetId) -> bool {
    let key = id.key();
    s.jobs
        .runner
        .jobs()
        .any(|j| !j.state.is_finished() && j.spec.target.as_deref() == Some(key.as_str()))
}

/// What a button or action can do on `id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Restart,
    ResetPassword,
    Delete,
}

impl Verb {
    pub const ALL: [Verb; 3] = [Verb::Restart, Verb::ResetPassword, Verb::Delete];

    pub fn title(self) -> &'static str {
        match self {
            // Each asks first, so each ends in "…", as the ClickHouse service actions do.
            Verb::Restart => "Restart…",
            Verb::ResetPassword => "Reset password…",
            Verb::Delete => "Delete…",
        }
    }

    /// Reset password and Delete: drawn last and outlined.
    pub fn destructive(self) -> bool {
        matches!(self, Verb::ResetPassword | Verb::Delete)
    }

    /// The key part: `cloud_postgres/<part>`.
    pub fn key(self) -> &'static str {
        match self {
            Verb::Restart => "restart",
            Verb::ResetPassword => "reset-password",
            Verb::Delete => "delete",
        }
    }
}

/// `Ok` when `verb` can run on `id` now, else why not.
pub fn enabled_for(s: &AppState, verb: Verb, id: &TargetId) -> Result<(), &'static str> {
    let t = s
        .inventory
        .store
        .get(id)
        .ok_or("Select a Cloud Postgres service first")?;
    can_write(s)?;
    if job_running(s, id) {
        return Err("A job is running on this service");
    }
    let st = status::state(t);
    match verb {
        Verb::Restart if st != "running" => Err("Restart needs a running service"),
        Verb::ResetPassword if s.cloud_postgres.resetting.is_some() => {
            Err("A password reset is in flight")
        }
        Verb::ResetPassword | Verb::Delete if st == "deleting" => {
            Err("The service is being deleted")
        }
        _ => Ok(()),
    }
}

/// Runs `verb` on `id`: its confirmation, then the job or call.
pub fn run_for(s: &mut AppState, verb: Verb, id: &TargetId) {
    if enabled_for(s, verb, id).is_err() {
        return;
    }
    match verb {
        Verb::Restart => restart(s, id),
        Verb::Delete => delete(s, id),
        Verb::ResetPassword => reset(s, id),
    }
}

/// The action buttons for `id`, keyed `<prefix>/<verb>`; a disabled one carries its reason.
pub fn buttons(s: &AppState, id: &TargetId, prefix: &str, vcx: &ViewCtx<'_>) -> Vec<El> {
    let k = vcx.th.kit;
    Verb::ALL
        .iter()
        .map(|v| {
            let v = *v;
            let why = enabled_for(s, v, id).err();
            let target = id.clone();
            // The ClickHouse service style: destructive ones outlined, never red (the confirm
            // dialog carries the warning), the rest neutral.
            let mut b = Button::new(v.title())
                .variant(if v.destructive() {
                    ButtonVariant::Outline
                } else {
                    ButtonVariant::Neutral
                })
                .control_size(ControlSize::Small)
                .disabled(why.is_some());
            if let Some(w) = why {
                b = b.help(w);
            }
            b.on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                run_for(s, v, &target);
                tx.wake_after(Duration::ZERO);
            })
            .build(k)
            .key(format!("{prefix}/{}", v.key()))
        })
        .collect()
}

fn name_of(s: &AppState, id: &TargetId) -> String {
    s.inventory
        .store
        .get(id)
        .map(|t| t.display_name.clone())
        .unwrap_or_default()
}

/// At least a simple confirm: the policy's level for `kind` (typed on prod).
fn level(s: &AppState, kind: ActionKind, id: &TargetId) -> Confirmation {
    match s.inventory.store.get(id) {
        Some(t) => match s.env_tags.policy().confirmation_for(kind, t) {
            Confirmation::None => Confirmation::Simple,
            l => l,
        },
        None => Confirmation::Simple,
    }
}

fn start_job(s: &mut AppState, action: PgAction, id: &TargetId) {
    let name = name_of(s, id);
    let cwd = crate::features::cloud_auth::cloud_cwd(s);
    if let Some(spec) = pg_job_for(action, id, &name, cwd) {
        let job = s.jobs.runner.start(spec);
        s.cloud_postgres.followed.push(Followed {
            job,
            target: id.clone(),
            name,
            action,
        });
        s.cloud_postgres.notes.remove(&id.key());
        s.cloud_postgres.changed();
    }
}

fn restart(s: &mut AppState, id: &TargetId) {
    let TargetId::CloudPostgres { org, id: pg } = id else {
        return;
    };
    let name = name_of(s, id);
    let target = id.clone();
    let req = ConfirmRequest {
        title: format!("Restart {name}?"),
        body: vec![
            format!("Every connection to {name} drops while Postgres restarts."),
            "To check that it restarted, record `SELECT pg_postmaster_start_time()` first."
                .to_owned(),
        ],
        commands: vec![source::command(&restart_args(org, pg))],
        confirm_label: "Restart".to_owned(),
        ..ConfirmRequest::new(level(s, ActionKind::Stop, id), name, move |s, ok| {
            if ok {
                start_job(s, PgAction::Restart, &target);
            }
        })
    };
    confirm::request(s, req);
}

fn delete(s: &mut AppState, id: &TargetId) {
    let TargetId::CloudPostgres { org, id: pg } = id else {
        return;
    };
    let name = name_of(s, id);
    let place = match s.inventory.store.get(id).map(|t| &t.location) {
        Some(Location::Cloud { provider, region }) => format!(" in {provider}/{region}"),
        _ => String::new(),
    };
    let target = id.clone();
    let req = ConfirmRequest {
        title: format!("Delete {name}?"),
        body: vec![
            format!("Deletes {name} ({pg}){place} and all its data."),
            DELETE_LOSS.to_owned(),
        ],
        commands: vec![source::command(&delete_args(org, pg))],
        confirm_label: "Delete service".to_owned(),
        // Always typed, whatever the tag (WB-022's table for Cloud deletes).
        ..ConfirmRequest::new(Confirmation::TypedName, name, move |s, ok| {
            if ok {
                s.cloud_postgres.delete_errors.remove(&target.key());
                start_job(s, PgAction::Delete, &target);
            }
        })
    };
    confirm::request(s, req);
}

/// A reset-password call in flight.
pub struct Resetting {
    pub target: TargetId,
    pub name: String,
    pub call: Call,
}

fn reset(s: &mut AppState, id: &TargetId) {
    let TargetId::CloudPostgres { org, id: pg } = id else {
        return;
    };
    let name = name_of(s, id);
    let target = id.clone();
    let req = ConfirmRequest {
        title: format!("Reset the password of {name}?"),
        body: vec![
            RESET_WARNING.to_owned(),
            "clickhousectl generates the new password; it is shown once.".to_owned(),
        ],
        commands: vec![source::command(&reset_args(org, pg))],
        confirm_label: "Reset password".to_owned(),
        ..ConfirmRequest::new(
            level(s, ActionKind::ResetPassword, id),
            name,
            move |s, ok| {
                if ok {
                    start_reset(s, &target);
                }
            },
        )
    };
    confirm::request(s, req);
}

/// How this feature runs one-off calls: inline on the fake, else on the worker runtime through
/// WB-016's `aware_chctl()` (an exit 4 reaches the auth feature).
pub fn backend(s: &AppState) -> Option<Backend> {
    crate::features::cloud_create::job::backend(s)
}

/// Runs the reset itself (after the confirm).
pub fn start_reset(s: &mut AppState, id: &TargetId) -> bool {
    let TargetId::CloudPostgres { org, id: pg } = id else {
        return false;
    };
    if can_write(s).is_err() || s.cloud_postgres.resetting.is_some() {
        return false;
    }
    let Some(b) = backend(s) else {
        return false;
    };
    let name = name_of(s, id);
    let mut inv = Invocation::new(reset_args(org, pg))
        .mutating()
        .timeout(RESET_TIMEOUT)
        .label(format!("Reset password of {name}"))
        .target(id.key());
    if let Some(d) = crate::features::cloud_auth::cloud_cwd(s) {
        inv = inv.cwd(d);
    }
    s.cloud_postgres.resetting = Some(Resetting {
        target: id.clone(),
        name,
        call: b.run(inv),
    });
    s.cloud_postgres.changed();
    true
}

/// Lands a finished reset: the reveal dialog, or a toast saying why not.
pub fn land_reset(s: &mut AppState) -> bool {
    let Some(r) = s
        .cloud_postgres
        .resetting
        .as_mut()
        .and_then(|r| r.call.take())
    else {
        return false;
    };
    let Some(Resetting { target, name, .. }) = s.cloud_postgres.resetting.take() else {
        return false;
    };
    let inline = s.services.runtime_handle().is_none();
    let fail = |s: &mut AppState, body: String| {
        s.toasts.push(ToastSpec {
            key: format!("cloud_postgres-reset-{}", target.key()),
            title: format!("Reset password of {name} failed"),
            body: Some(body),
            kind: ToastKind::Failure,
            action: None,
        });
    };
    match r.and_then(|out| wb_chctl::decode::<PostgresPassword>(&out.stdout)) {
        Ok(PostgresPassword {
            password: Some(pw), ..
        }) => {
            let store = super::secret_store(s);
            let user = username(s, &target);
            s.cloud_postgres.reveal = Some(
                SecretReveal::new(target.clone(), name.clone(), user, pw, store)
                    .replacing()
                    .reset(),
            );
        }
        Ok(_) => fail(
            s,
            "No password came back. The reset may have applied: reset it again to get one.".into(),
        ),
        Err(e) => {
            if inline && let ChctlError::AuthRequired { message, .. } = &e {
                crate::features::cloud_auth::on_auth_required(s, true, message.clone());
            }
            let msg = match &e {
                ChctlError::Timeout | ChctlError::Crashed { .. } | ChctlError::Decode { .. } => {
                    "Unknown — re-check: the reset may have applied.".to_owned()
                }
                ChctlError::Runtime { code, .. } if code == "timeout" || code == "transport" => {
                    "Unknown — re-check: the reset may have applied.".to_owned()
                }
                other => other.to_string(),
            };
            fail(s, msg);
        }
    }
    s.cloud_postgres.changed();
    true
}

/// The username a reveal shows: the page's `get`, else the target's endpoint, else `postgres`.
pub fn username(s: &AppState, id: &TargetId) -> String {
    s.cloud_postgres
        .pages
        .values()
        .filter(|p| &p.target == id)
        .find_map(|p| p.service.as_ref().and_then(|svc| svc.username.clone()))
        .or_else(|| {
            s.inventory
                .store
                .get(id)
                .and_then(|t| t.endpoints.iter().find_map(|e| e.username.clone()))
        })
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "postgres".to_owned())
}

/// Steps the jobs this feature started (so their end lands in this frame) and handles their
/// endings. True when something changed.
pub fn follow(s: &mut AppState, now: f64) -> bool {
    if s.cloud_postgres.followed.is_empty() {
        return false;
    }
    let mut changed = false;
    let running = s.cloud_postgres.followed.iter().any(|f| {
        s.jobs
            .runner
            .job(f.job)
            .is_some_and(|j| !j.state.is_finished())
    });
    if running && let Some(mut d) = s.services.jobs_driver.take() {
        changed |= crate::features::jobs::step(s, now, d.as_mut());
        s.services.jobs_driver = Some(d);
    }
    let followed = std::mem::take(&mut s.cloud_postgres.followed);
    for f in followed {
        let state = s.jobs.runner.job(f.job).map(|j| j.state.clone());
        match state {
            Some(JobState::Succeeded) => {
                ended(s, &f, now);
                changed = true;
            }
            Some(JobState::Failed { error, .. }) => {
                if f.action == PgAction::Delete {
                    s.cloud_postgres
                        .delete_errors
                        .insert(f.target.key(), error.message.clone());
                }
                changed = true;
            }
            Some(st) if st.is_finished() => changed = true,
            None => changed = true,
            Some(_) => s.cloud_postgres.followed.push(f),
        }
    }
    if changed {
        s.cloud_postgres.changed();
    }
    changed
}

fn ended(s: &mut AppState, f: &Followed, now: f64) {
    // The sidebar catches up with what the job saw now, not at the next list.
    if let TargetId::CloudPostgres { org, .. } = &f.target {
        s.inventory.scheduler.refresh_now(&source::kind(org));
    }
    // The jobs feature's own toast for this job has this key: these replace it.
    let key = format!("job-{}", f.job.0);
    match f.action {
        PgAction::Restart => {
            s.cloud_postgres
                .notes
                .insert(f.target.key(), RESTART_NOTE.to_owned());
            s.toasts.push(ToastSpec {
                key,
                title: format!("Restart {}: accepted", f.name),
                // The page's note says how to check it; the toast doesn't say it twice.
                body: Some("How to check it is on its page.".to_owned()),
                kind: ToastKind::Success,
                action: None,
            });
        }
        PgAction::Create => s.toasts.push(ToastSpec {
            key,
            title: format!("{} is running", f.name),
            body: Some("Postgres · port 5432 · TLS required".to_owned()),
            kind: ToastKind::Success,
            action: None,
        }),
        PgAction::Delete => {
            forget_password(s, &f.target);
            if let TargetId::CloudPostgres { org, id } = &f.target {
                s.inventory.store.apply(Update {
                    scope: Scope::CloudPostgres {
                        org: org.clone(),
                        id: id.clone(),
                    },
                    targets: Vec::new(),
                    at: now,
                });
            }
            page::mark_gone(s, &f.target);
            s.toasts.push(ToastSpec {
                key,
                title: format!("{} deleted", f.name),
                body: Some("Its saved password was removed from the keychain.".to_owned()),
                kind: ToastKind::Success,
                action: None,
            });
        }
    }
}

/// Deletes the service's keychain entry (WB-048), off the UI thread when a window runs.
fn forget_password(s: &mut AppState, id: &TargetId) {
    let store = super::secret_store(s);
    let id = id.clone();
    match s.services.runtime_handle() {
        Some(rt) => {
            rt.spawn_blocking(move || {
                let _ = store.delete(&id, SecretKind::Password);
            });
        }
        None => {
            let _ = store.delete(&id, SecretKind::Password);
        }
    }
}

macro_rules! target_action {
    ($name:ident, $id:literal, $title:literal, $verb:expr, $kw:expr, $args:path, $destructive:literal) => {
        pub static $name: Action = Action {
            id: $id,
            title: $title,
            section: "Cloud",
            keywords: $kw,
            destructive: $destructive,
            command_preview: Some(|s| {
                let TargetId::CloudPostgres { org, id } = selected(s)? else {
                    return None;
                };
                Some(source::command(&$args(&org, &id)))
            }),
            enabled: |s| match selected(s) {
                Some(id) => enabled_for(s, $verb, &id),
                None => Err("Select a Cloud Postgres service first"),
            },
            run: |s, tx| {
                if let Some(id) = selected(s) {
                    run_for(s, $verb, &id);
                    tx.wake_after(Duration::ZERO);
                }
            },
            ..Action::BASE
        };
    };
}

target_action!(
    RESTART,
    "cloud.pg.restart",
    "Restart Postgres service",
    Verb::Restart,
    &["postgres", "restart", "reboot", "cloud"],
    restart_args,
    true
);
target_action!(
    DELETE,
    "cloud.pg.delete",
    "Delete Postgres service…",
    Verb::Delete,
    &["postgres", "delete", "remove", "cloud"],
    delete_args,
    true
);
target_action!(
    RESET_PASSWORD,
    "cloud.pg.reset-password",
    "Reset Postgres password…",
    Verb::ResetPassword,
    &["postgres", "password", "reset", "credentials", "cloud"],
    reset_args,
    true
);

/// `cloud.pg.open`: the selected Postgres service's page.
pub static OPEN: Action = Action {
    id: "cloud.pg.open",
    title: "Open Postgres service page",
    section: "Cloud",
    keywords: &["postgres", "overview", "connection", "cloud"],
    command_preview: Some(|s| {
        let TargetId::CloudPostgres { org, id } = selected(s)? else {
            return None;
        };
        Some(source::command(&source::get_args(&org, &id)))
    }),
    enabled: |s| {
        selected(s)
            .map(|_| ())
            .ok_or("Select a Cloud Postgres service first")
    },
    run: |s, tx| {
        if let Some(id) = selected(s) {
            page::open(s, &id);
            tx.wake_after(Duration::ZERO);
        }
    },
    ..Action::BASE
};

/// `cloud.pg.create`: the create dialog.
pub static CREATE: Action = Action {
    id: "cloud.pg.create",
    title: "Create a Cloud Postgres service…",
    section: "Cloud",
    keywords: &["postgres", "new", "service", "cloud", "pg"],
    command_preview: Some(|_| {
        Some("clickhousectl cloud postgres create --name … --region … --size … --json".into())
    }),
    enabled: can_write,
    run: |s, tx| {
        super::create::open(s, None);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};
