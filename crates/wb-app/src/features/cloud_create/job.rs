//! Create, in two parts (WB-010's steps can't take the new id from an earlier step):
//!
//! 1. [`create`] runs `cloud service create … --json` itself (mutating, 120 s, in the command log
//!    like every invocation; stdout, and so the password, is never logged). [`land`] inserts the
//!    new service into the inventory at once, selects it, opens the password dialog, closes the
//!    wizard and starts the job.
//! 2. The job "Create <name>" polls `cloud service get <id> --org-id <org> --json` until `running`
//!    (`failed`/`terminated` fail it; `degraded` and `partially_running` keep polling) for up to
//!    20 min. WB-010 applies each poll to the inventory. When it succeeds its toast becomes
//!    "<name> is running" with "Open service".
//!
//! Failures (contract rule 3, never retry a write blindly): an envelope returns to Review with
//! its message; `timeout`/`transport` (or a timed-out, crashed or unreadable run) may have been
//! accepted, so Create hides until "Refresh list" has run; exit 4 goes to WB-016 with the form
//! kept; exit 2 is an app bug, the form kept.

use std::time::Duration;

use rune::Tx;
use wb_chctl::models::cloud_service_create::ServiceCreated;
use wb_chctl::models::cloud_services::Service;
use wb_chctl::{ChctlError, Invocation, Output};
use wb_core::jobs::{CREATE_TIMEOUT_SECS, Check, InvocationSpec, StepSpec};
use wb_core::{JobSpec, JobState, Scope, TargetId, Update, map};

use super::args::create_args;
use super::{CreateError, ErrorKind, Followed};
use crate::feature::Selection;
use crate::features::cloud_auth::status::{Backend, Call};
use crate::features::cloud_services;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;
use crate::widgets::secret_reveal::{SecretReveal, cloud_username};

/// `cloud service create`'s timeout.
pub const CREATE_TIMEOUT: Duration = Duration::from_secs(120);
/// The message when a create may have gone through.
pub const MAYBE_ACCEPTED: &str =
    "The request may have been accepted. Check the service list before creating again.";

/// How the wizard runs chctl: inline on the fake (headless, scenes, tests), else on the worker
/// runtime through WB-016's `aware_chctl()`, so an exit 4 reaches the auth feature.
pub fn backend(s: &AppState) -> Option<Backend> {
    let sv = &s.services;
    if let (Some(rt), Some(chctl)) = (
        sv.runtime_handle(),
        crate::features::cloud_auth::aware_chctl(s),
    ) {
        return Some(Backend::Tokio {
            rt,
            chctl,
            bin: None,
            wake: crate::services::wake(sv),
            sink: crate::services::sink(s),
        });
    }
    sv.fake().map(|f| Backend::Inline(f.clone()))
}

/// `cloud service get <id> --org-id <org> --json`.
pub fn get_args(org: &str, id: &str) -> Vec<String> {
    cloud_services::page::get_args(org, id)
}

/// `cloud service list --org-id <org> --json`.
pub fn list_args(org: &str) -> Vec<String> {
    ["cloud", "service", "list", "--org-id", org, "--json"]
        .map(str::to_owned)
        .to_vec()
}

/// The job that follows a new service until it runs.
pub fn job_spec(name: &str, id: &TargetId, cwd: Option<std::path::PathBuf>) -> Option<JobSpec> {
    let TargetId::CloudService { org, id: svc } = id else {
        return None;
    };
    Some(JobSpec {
        title: format!("Create {name}"),
        target: Some(id.key()),
        steps: vec![StepSpec::PollUntil {
            label: "Wait for running".into(),
            inv: InvocationSpec::read(get_args(org, svc)).cwd(cwd),
            check: Check::state(&["running"], &["failed", "terminated"]),
            timeout_secs: CREATE_TIMEOUT_SECS,
        }],
    })
}

/// Create: runs the form's argv. Nothing happens while the form has errors, a create is in
/// flight, or a possibly-accepted create hasn't been checked yet.
pub fn create(s: &mut AppState, tx: &mut Tx) {
    if start_create(s) {
        tx.wake_after(Duration::ZERO);
    }
}

/// [`create`] without the wake (scenes and tests): true when the create started.
pub fn start_create(s: &mut AppState) -> bool {
    if super::can_write(s).is_err() {
        return false;
    }
    let cwd = crate::features::cloud_auth::cloud_cwd(s);
    let b = backend(s);
    let Some(w) = s.cloud_create.wizard.as_mut() else {
        return false;
    };
    if w.creating.is_some() || w.uncertain {
        return false;
    }
    let args = match create_args(&w.form) {
        Ok(a) => a,
        Err(errs) => {
            let mut needs_advanced = false;
            for e in errs {
                let st = e.field.step();
                w.shown.insert(st);
                if matches!(
                    st,
                    super::form::Step::Idle
                        | super::form::Step::Network
                        | super::form::Step::Options
                ) {
                    needs_advanced = true;
                }
            }
            if w.compact_form && needs_advanced {
                w.advanced_open = true;
            }
            s.cloud_create.changed();
            return false;
        }
    };
    let Some(b) = b else {
        w.error = Some(CreateError {
            kind: ErrorKind::Refused,
            message: "clickhousectl isn't available yet.".into(),
        });
        return false;
    };
    let mut inv = Invocation::new(args)
        .mutating()
        .timeout(CREATE_TIMEOUT)
        .label(format!("Create service {}", w.form.name()));
    if let Some(d) = cwd {
        inv = inv.cwd(d);
    }
    w.error = None;
    w.found = None;
    w.creating = Some(b.run(inv));
    s.cloud_create.changed();
    true
}

/// "Refresh list": the org's `cloud service list`, after a create that may have gone through.
pub fn refresh_list(s: &mut AppState, tx: &mut Tx) {
    let cwd = crate::features::cloud_auth::cloud_cwd(s);
    let b = backend(s);
    let Some(w) = s.cloud_create.wizard.as_mut() else {
        return;
    };
    let (Some(b), Some(org)) = (b, w.form.org.clone()) else {
        return;
    };
    if w.refresh.is_some() {
        return;
    }
    let mut inv = Invocation::new(list_args(&org)).label("Refresh services");
    if let Some(d) = cwd {
        inv = inv.cwd(d);
    }
    w.refresh = Some(b.run(inv));
    s.cloud_create.changed();
    tx.wake_after(Duration::ZERO);
}

fn take(call: &mut Option<Call>) -> Option<Result<Output, ChctlError>> {
    let r = call.as_mut()?.take()?;
    *call = None;
    Some(r)
}

/// Lands a finished create or list refresh. True when something changed.
pub fn land(s: &mut AppState, now: f64) -> bool {
    let mut changed = false;
    if let Some(r) = s
        .cloud_create
        .wizard
        .as_mut()
        .and_then(|w| take(&mut w.creating))
    {
        land_create(s, r, now);
        changed = true;
    }
    if let Some(r) = s
        .cloud_create
        .wizard
        .as_mut()
        .and_then(|w| take(&mut w.refresh))
    {
        land_refresh(s, r, now);
        changed = true;
    }
    if changed {
        s.cloud_create.changed();
    }
    changed
}

fn fail(s: &mut AppState, kind: ErrorKind, message: String) {
    if let Some(w) = s.cloud_create.wizard.as_mut() {
        w.uncertain = kind == ErrorKind::Uncertain;
        w.found = None;
        w.error = Some(CreateError { kind, message });
    }
}

fn land_create(s: &mut AppState, r: Result<Output, ChctlError>, now: f64) {
    let inline = s.services.runtime_handle().is_none();
    let out = match r {
        Ok(out) => out,
        Err(e) => {
            let (kind, message) = classify(&e);
            if inline && let ChctlError::AuthRequired { message, .. } = &e {
                crate::features::cloud_auth::on_auth_required(s, true, message.clone());
            }
            if kind == ErrorKind::Bug {
                log::error!("cloud_create: clickhousectl refused the argv: {e}");
            }
            fail(s, kind, message);
            return;
        }
    };
    let created: ServiceCreated = match wb_chctl::decode(&out.stdout) {
        Ok(c) => c,
        Err(_) => return fail(s, ErrorKind::Uncertain, MAYBE_ACCEPTED.into()),
    };
    let ServiceCreated {
        password, service, ..
    } = created;
    let Some(svc) = service.filter(|svc| !svc.id.is_empty()) else {
        return fail(s, ErrorKind::Uncertain, MAYBE_ACCEPTED.into());
    };
    let Some(w) = s.cloud_create.wizard.take() else {
        return;
    };
    let Some(org) = w.form.org.clone() else {
        return;
    };
    let id = TargetId::CloudService {
        org: org.clone(),
        id: svc.id.clone(),
    };
    let name = if svc.name.is_empty() {
        w.form.name().to_owned()
    } else {
        svc.name.clone()
    };
    insert(s, &org, &svc, now);
    s.shell.selection = Selection::Item {
        feature: cloud_services::FEATURE_ID,
        id: id.key(),
    };
    match password {
        Some(pw) => {
            let store = super::secret_store(s);
            s.cloud_create.reveal = Some(SecretReveal::new(
                id.clone(),
                name.clone(),
                cloud_username(&svc.endpoints),
                pw,
                store,
            ));
        }
        None => s.toasts.push(ToastSpec {
            key: format!("cloud_create-no-password-{}", svc.id),
            title: format!("{name}: no password was returned"),
            body: Some("Reset it with Reset password to get one.".into()),
            kind: ToastKind::Info,
            action: None,
        }),
    }
    let cwd = crate::features::cloud_auth::cloud_cwd(s);
    if let Some(spec) = job_spec(&name, &id, cwd) {
        let job = s.jobs.runner.start(spec);
        s.cloud_create.followed.push(Followed {
            job,
            target: id,
            name,
        });
    }
}

/// Puts the created service in the inventory now (under its own `service get` scope).
fn insert(s: &mut AppState, org: &str, svc: &Service, now: f64) {
    let targets = map::cloud_service_get(org, svc, now).into_iter().collect();
    s.inventory.store.apply(Update {
        scope: Scope::CloudService {
            org: org.to_owned(),
            id: svc.id.clone(),
        },
        targets,
        at: now,
    });
}

/// What a failed create means for the wizard.
pub fn classify(e: &ChctlError) -> (ErrorKind, String) {
    match e {
        ChctlError::Runtime { code, .. } if code == "timeout" || code == "transport" => {
            (ErrorKind::Uncertain, MAYBE_ACCEPTED.into())
        }
        ChctlError::Runtime { message, .. } => (ErrorKind::Refused, message.clone()),
        ChctlError::AuthRequired { message, .. } => (
            ErrorKind::Auth,
            format!("ClickHouse Cloud refused the credentials. {message}"),
        ),
        ChctlError::Usage { .. } => (
            ErrorKind::Bug,
            "clickhousectl rejected the command line: this is a Workbench bug. Copy the command \
             to report it."
                .into(),
        ),
        ChctlError::Spawn(e) => (
            ErrorKind::Refused,
            format!("Couldn't run clickhousectl: {e}"),
        ),
        ChctlError::Timeout
        | ChctlError::Cancelled
        | ChctlError::Crashed { .. }
        | ChctlError::Decode { .. } => (ErrorKind::Uncertain, MAYBE_ACCEPTED.into()),
    }
}

fn land_refresh(s: &mut AppState, r: Result<Output, ChctlError>, now: f64) {
    let Some(org) = s
        .cloud_create
        .wizard
        .as_ref()
        .and_then(|w| w.form.org.clone())
    else {
        return;
    };
    let list = r.and_then(|out| wb_chctl::decode::<Vec<Service>>(&out.stdout));
    let list = match list {
        Ok(l) => l,
        Err(e) => {
            if let Some(w) = s.cloud_create.wizard.as_mut() {
                w.error = Some(CreateError {
                    kind: ErrorKind::Uncertain,
                    message: format!("{MAYBE_ACCEPTED} The list didn't refresh: {e}"),
                });
            }
            return;
        }
    };
    let targets = list
        .iter()
        .filter_map(|svc| map::cloud_service(&org, svc, now))
        .collect();
    s.inventory.store.apply(Update {
        scope: Scope::CloudOrg(org.clone()),
        targets,
        at: now,
    });
    let Some(w) = s.cloud_create.wizard.as_mut() else {
        return;
    };
    let name = w.form.name().to_owned();
    w.uncertain = false;
    match list.iter().find(|svc| svc.name == name) {
        Some(svc) => {
            w.found = Some(TargetId::CloudService {
                org,
                id: svc.id.clone(),
            });
            w.error = Some(CreateError {
                kind: ErrorKind::Found,
                message: format!("{name} is in the list: the create went through."),
            });
        }
        None => {
            w.found = None;
            w.error = None;
        }
    }
}

/// "Open service" on a service the refresh found: closes the wizard.
pub fn open_found(s: &mut AppState, tx: &mut Tx) {
    let Some(id) = s.cloud_create.wizard.as_ref().and_then(|w| w.found.clone()) else {
        return;
    };
    s.cloud_create.wizard = None;
    open_service(s, &id, tx);
}

/// Selects `id` and opens its Service page.
pub fn open_service(s: &mut AppState, id: &TargetId, tx: &mut Tx) {
    s.shell.selection = Selection::Item {
        feature: cloud_services::FEATURE_ID,
        id: id.key(),
    };
    cloud_services::page::open(s, id);
    s.cloud_create.changed();
    tx.wake_after(Duration::ZERO);
}

/// Steps the jobs this wizard started (so their end lands in this frame) and turns a success
/// toast into "<name> is running" with "Open service". True when something changed.
pub fn follow(s: &mut AppState, now: f64) -> bool {
    if s.cloud_create.followed.is_empty() {
        return false;
    }
    let mut changed = false;
    let running = s.cloud_create.followed.iter().any(|f| {
        s.jobs
            .runner
            .job(f.job)
            .is_some_and(|j| !j.state.is_finished())
    });
    if running && let Some(mut d) = s.services.jobs_driver.take() {
        changed |= crate::features::jobs::step(s, now, d.as_mut());
        s.services.jobs_driver = Some(d);
    }
    let followed = std::mem::take(&mut s.cloud_create.followed);
    for f in followed {
        let state = s.jobs.runner.job(f.job).map(|j| j.state.clone());
        match state {
            Some(JobState::Succeeded) => {
                let t = s.inventory.store.get(&f.target);
                let body = t.map(|t| match &t.location {
                    wb_core::Location::Cloud { provider, region } => {
                        format!("{provider} · {region}")
                    }
                    _ => String::new(),
                });
                // The jobs feature's own toast for this job has this key: this one replaces it.
                s.toasts.push(ToastSpec {
                    key: format!("job-{}", f.job.0),
                    title: format!("{} is running", f.name),
                    body: body.filter(|b| !b.is_empty()),
                    kind: ToastKind::Success,
                    action: Some(("Open service", super::OPEN_CREATED.id)),
                });
                s.cloud_create.last_created = Some(f.target.clone());
                changed = true;
            }
            Some(s2) if s2.is_finished() => changed = true,
            None => changed = true,
            Some(_) => s.cloud_create.followed.push(f),
        }
    }
    changed
}
