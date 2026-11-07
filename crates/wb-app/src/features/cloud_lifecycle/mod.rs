//! `cloud_lifecycle` (WB-019): start, stop, wake, scale, update, delete and reset the password of
//! a ClickHouse Cloud service. Each runs its clickhousectl mutation, then follows the service with
//! a WB-010 job polling `cloud service get` until the intended state, a failure state or a timeout
//! (contract rule 2); [`jobs::job_for`] is the one source of every plan.
//!
//! - Actions ([`actions`]) in section "Cloud service": the palette, the Cloud row's context menu
//!   (`cloud_lifecycle/menu`, right-click or ⇧F10) and the inspector's extra row; Start, Wake,
//!   Stop and Scale are also in WB-017's page header (`HEADER_ACTIONS`). Each is enabled per the
//!   service's raw state, never while a job runs on it, and never without write access
//!   ("Needs an API key — OAuth is read-only").
//! - Confirmations are WB-022's (`env_tags/confirm`): stop, scale, update and reset simple
//!   (typed for prod), delete always typed.
//! - The mutation's own JSON lands in the inventory at once ([`jobs::Tap`]); the job's `get`s
//!   land through WB-010. A job's "Stop watching" ends the polling only.
//! - Failures follow rule 3: a refused mutation fails with its message; `timeout`/`transport`
//!   (or a timed-out run) shows "Unknown — re-check", whose Re-check runs one `get` and resumes
//!   watching if the change was accepted, never re-sending the mutation; `resource_not_found`
//!   removes the service.
//! - Reset password is a direct call ([`reset_password`]); its password opens WB-018's
//!   `secret_reveal`. A delete that succeeds also deletes the service's keychain entry (WB-048).
//!
//! Keys: `cloud_lifecycle/menu`, `cloud_lifecycle/inspector` (`…/actions`, `…/<verb>`,
//! `…/use-key`), `cloud_lifecycle/job/<target key>` (`…/status`, `…/warning`, `…/cancel`,
//! `…/recheck`), `cloud_lifecycle/scale-dialog` (`…/{mode,min-mem,max-mem,replicas,min-replicas,
//! max-replicas,idle,idle-timeout,profile,command,apply,cancel,loading,error}`),
//! `cloud_lifecycle/update-dialog` (`…/{name,ip-add,ip-add/description,ip-remove/<i>,channel,
//! tag-add,tag-remove/<i>,mysql,ip-empty,command,apply,cancel}`); confirmations are
//! `env_tags/confirm` (`…/typed`, `…/ok`), the password `secret_reveal`.

pub mod actions;
pub mod delete;
pub mod jobs;
pub mod reset_password;
pub mod scale;
pub mod scenes;
pub mod ui;
pub mod update;

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::Duration;

use rune::{Cx, TextEdit, Tx};
use wb_chctl::models::cloud_services::{CloudState, Service};
use wb_chctl::{Invocation, Output};
use wb_core::secrets::SecretKind;
use wb_core::{Confirmation, JobId, JobState, Scope, Target, TargetId, Update, map};

use crate::feature::{Feature, ViewCtx};
use crate::features::cloud_auth::status::Call;
use crate::features::env_tags::confirm::{self, ConfirmRequest};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::features::local_servers::MenuOpen;
use crate::state::AppState;
use crate::widgets::secret_reveal::{self, SecretReveal};

pub use actions::{DELETE, RESET_PASSWORD, SCALE, START, STOP, UPDATE, WAKE};
use jobs::Lifecycle;

pub const FEATURE_ID: &str = "cloud_lifecycle";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    inspector: Some(actions::inspect),
    overlays: Some(overlays),
    poll: Some(poll),
    on_key: Some(actions::on_key),
    ..Feature::NONE
};

/// A job this feature started.
#[derive(Clone, Debug, PartialEq)]
pub struct Tracked {
    pub op: Lifecycle,
    pub target: TargetId,
    pub name: String,
    /// A scale's flags, for the mismatch check.
    pub flags: Vec<String>,
    /// The job's state signature when last looked at.
    seen: Option<(String, usize)>,
}

/// A Scale or Update dialog: the service's `get` first, then the form.
pub struct Editing<F> {
    pub target: TargetId,
    pub org: String,
    pub name: String,
    pub call: Option<Call>,
    pub current: Option<Service>,
    pub form: Option<F>,
    pub error: Option<String>,
}

/// A reset-password call in flight.
pub struct Resetting {
    pub target: TargetId,
    pub name: String,
    pub username: String,
    pub call: Call,
}

/// `AppState::cloud_lifecycle`.
#[derive(Default)]
pub struct State {
    pub tap: jobs::Tap,
    pub tracked: BTreeMap<JobId, Tracked>,
    /// A finished scale whose service reports other values than asked.
    pub warnings: BTreeMap<JobId, String>,
    pub scale: Option<Editing<scale::ScaleForm>>,
    pub update: Option<Editing<update::UpdateForm>>,
    pub resetting: Option<Resetting>,
    pub reveal: Option<SecretReveal>,
    /// Whether the keychain already holds a password for the reveal's target.
    replace_check: Option<mpsc::Receiver<bool>>,
    pub menu: Option<MenuOpen>,
    /// An edit target for a field drawn while its dialog is gone (never shown).
    pub scratch: TextEdit,
    pub now: f64,
    generation: u64,
    seen: u64,
}

impl State {
    pub fn changed(&mut self) {
        self.generation += 1;
    }
}

/// The org and service id of a Cloud service target.
pub fn ids(id: &TargetId) -> Option<(&str, &str)> {
    match id {
        TargetId::CloudService { org, id } => Some((org, id)),
        _ => None,
    }
}

/// The raw state chctl last reported for `t`.
pub fn state_of(t: &Target) -> &str {
    t.facts.cloud_state.as_deref().unwrap_or("")
}

/// A `Service` standing in for `t` (id, name, state): enough for every plan but Scale's and
/// Update's, which read the service's own `get`.
pub fn service_of(t: &Target) -> Service {
    let id = ids(&t.id).map(|(_, i)| i.to_owned()).unwrap_or_default();
    Service {
        id,
        name: t.display_name.clone(),
        state: CloudState::parse(state_of(t)),
        ..Service::default()
    }
}

/// The running job on target `key`, if any (this feature's or another's, such as a create).
pub fn busy_job(s: &AppState, key: &str) -> Option<JobId> {
    s.jobs
        .runner
        .jobs()
        .filter(|j| !j.state.is_finished() && j.spec.target.as_deref() == Some(key))
        .map(|j| j.id)
        .last()
}

/// The newest job this feature started on `id`.
pub fn job_of(s: &AppState, id: &TargetId) -> Option<JobId> {
    let key = id.key();
    s.jobs
        .runner
        .jobs()
        .filter(|j| j.spec.target.as_deref() == Some(key.as_str()))
        .filter(|j| s.cloud_lifecycle.tracked.contains_key(&j.id) || !j.state.is_finished())
        .map(|j| j.id)
        .last()
}

/// Starts `op` on `t` as a job this feature follows.
pub fn launch(
    s: &mut AppState,
    op: Lifecycle,
    t: &Target,
    svc: &Service,
    flags: Vec<String>,
) -> Option<JobId> {
    let (org, _) = ids(&t.id)?;
    let cwd = crate::features::cloud_auth::cloud_cwd(s);
    let spec = jobs::job_for(op, org, svc, &flags, cwd)?;
    start_tracked(s, spec, op, t.id.clone(), t.display_name.clone(), flags)
}

fn start_tracked(
    s: &mut AppState,
    spec: wb_core::JobSpec,
    op: Lifecycle,
    target: TargetId,
    name: String,
    flags: Vec<String>,
) -> Option<JobId> {
    s.cloud_lifecycle.tap.attach(&mut s.services);
    let id = s.jobs.runner.start(spec);
    s.cloud_lifecycle.tracked.insert(
        id,
        Tracked {
            op,
            target,
            name,
            flags,
            seen: None,
        },
    );
    s.cloud_lifecycle.changed();
    Some(id)
}

/// The shell line for `args`.
pub fn display(args: &[String]) -> String {
    wb_core::jobs::InvocationSpec::read(args.to_vec()).display()
}

/// Asks WB-022's confirmation for `op` on `t` (at least `floor`), then runs `go`.
pub fn ask(
    s: &mut AppState,
    op: Lifecycle,
    t: &Target,
    floor: Confirmation,
    req: (String, Vec<String>, Vec<String>, &str),
    go: impl FnOnce(&mut AppState) + 'static,
) {
    let (title, body, commands, label) = req;
    let level = s
        .env_tags
        .policy()
        .confirmation_for(op.kind(), t)
        .max(floor);
    confirm::request(
        s,
        ConfirmRequest {
            title,
            body,
            commands,
            confirm_label: label.to_owned(),
            ..ConfirmRequest::new(level, t.display_name.clone(), move |s, ok| {
                if ok {
                    go(s);
                }
            })
        },
    );
}

// ── the Scale and Update dialogs ─────────────────────────────────────────────

fn read_service(s: &AppState, org: &str, id: &str) -> Option<Call> {
    let b = crate::features::cloud_create::job::backend(s)?;
    let mut inv = Invocation::new(jobs::get_args(org, id)).label("Read service");
    if let Some(d) = crate::features::cloud_auth::cloud_cwd(s) {
        inv = inv.cwd(d);
    }
    Some(b.run(inv))
}

fn editing<F>(s: &AppState, t: &Target) -> Option<Editing<F>> {
    let (org, id) = ids(&t.id)?;
    let call = read_service(s, org, id);
    let error = call
        .is_none()
        .then(|| "clickhousectl isn't available yet.".to_owned());
    Some(Editing {
        target: t.id.clone(),
        org: org.to_owned(),
        name: t.display_name.clone(),
        call,
        current: None,
        form: None,
        error,
    })
}

/// Opens Scale… on `t` (its `get` first).
pub fn open_scale(s: &mut AppState, t: &Target) {
    s.cloud_lifecycle.scale = editing(s, t);
    s.cloud_lifecycle.changed();
}

/// Opens Update… on `t` (its `get` first).
pub fn open_update(s: &mut AppState, t: &Target) {
    s.cloud_lifecycle.update = editing(s, t);
    s.cloud_lifecycle.changed();
}

fn land_get(r: Result<Output, wb_chctl::ChctlError>) -> Result<Service, String> {
    r.and_then(|out| wb_chctl::decode::<Service>(&out.stdout))
        .map_err(|e| format!("Couldn't read the service: {e}"))
}

fn land_dialogs(s: &mut AppState) -> bool {
    let mut changed = false;
    let st = &mut s.cloud_lifecycle;
    if let Some(d) = st.scale.as_mut()
        && let Some(r) = d.call.as_mut().and_then(Call::take)
    {
        d.call = None;
        match land_get(r) {
            Ok(svc) => {
                d.form = Some(scale::ScaleForm::from_service(&svc));
                d.current = Some(svc);
            }
            Err(e) => d.error = Some(e),
        }
        changed = true;
    }
    if let Some(d) = st.update.as_mut()
        && let Some(r) = d.call.as_mut().and_then(Call::take)
    {
        d.call = None;
        match land_get(r) {
            Ok(svc) => {
                d.form = Some(update::UpdateForm::from_service(&svc));
                d.current = Some(svc);
            }
            Err(e) => d.error = Some(e),
        }
        changed = true;
    }
    changed
}

/// The Scale dialog's Apply: asks (before → after), then runs the Scale job.
pub fn confirm_scale(s: &mut AppState) {
    let Some(d) = s.cloud_lifecycle.scale.as_ref() else {
        return;
    };
    let (Some(cur), Some(f)) = (d.current.clone(), d.form.as_ref()) else {
        return;
    };
    let Ok(flags) = scale::scale_flags(&cur, f) else {
        return;
    };
    if flags.is_empty() {
        return;
    }
    let Some(t) = s.inventory.store.get(&d.target).cloned() else {
        return;
    };
    let req = scale::ScaleRequest::from_flags(&flags);
    let body = scale::before_after(&cur, &req);
    let cmd = display(&jobs::args("scale", &d.org, &cur.id, &flags));
    scale::close(s);
    let title = format!("Scale {}?", t.display_name);
    let t2 = t.clone();
    ask(
        s,
        Lifecycle::Scale,
        &t,
        Confirmation::Simple,
        (title, body, vec![cmd], "Scale"),
        move |s| {
            launch(s, Lifecycle::Scale, &t2, &cur, flags);
        },
    );
}

/// The Update dialog's Apply: asks (what changes), then runs the Update job.
pub fn confirm_update(s: &mut AppState) {
    let Some(d) = s.cloud_lifecycle.update.as_ref() else {
        return;
    };
    let (Some(cur), Some(f)) = (d.current.clone(), d.form.as_ref()) else {
        return;
    };
    let Ok(flags) = update::update_flags(&cur, f) else {
        return;
    };
    if flags.is_empty() {
        return;
    }
    let Some(t) = s.inventory.store.get(&d.target).cloned() else {
        return;
    };
    let mut body = update::changes(&flags);
    if update::empties_allow_list(&cur, f) {
        body.push(update::EMPTY_ALLOW.to_owned());
    }
    let cmd = display(&jobs::args("update", &d.org, &cur.id, &flags));
    update::close(s);
    let title = format!("Update {}?", t.display_name);
    let t2 = t.clone();
    ask(
        s,
        Lifecycle::Update,
        &t,
        Confirmation::Simple,
        (title, body, vec![cmd], "Update"),
        move |s| {
            launch(s, Lifecycle::Update, &t2, &cur, flags);
        },
    );
}

// ── poll ─────────────────────────────────────────────────────────────────────

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let changed = step(s, now);
    if changed {
        tx.wake_after(Duration::ZERO);
    }
    let st = &mut s.cloud_lifecycle;
    let moved = st.generation != st.seen;
    st.seen = st.generation;
    changed || moved
}

/// One step of the poll (scenes call it after stepping the runner themselves).
pub fn step(s: &mut AppState, now: f64) -> bool {
    s.cloud_lifecycle.now = now;
    let mut changed = false;
    if !s.cloud_lifecycle.tracked.is_empty() {
        changed |= s.cloud_lifecycle.tap.attach(&mut s.services);
    }
    changed |= apply_mutations(s, now);
    changed |= land_dialogs(s);
    changed |= reset_password::land(s);
    changed |= land_replace_check(s);
    changed |= secret_reveal::poll(s, reveal_slot);
    changed |= follow(s, now);
    if let Some(m) = &s.cloud_lifecycle.menu
        && s.inventory.store.get(&m.target).is_none()
    {
        s.cloud_lifecycle.menu = None;
        changed = true;
    }
    changed
}

/// The service object a `start`/`stop`/`wake`/`scale`/`update` printed, into the inventory now.
fn apply_mutations(s: &mut AppState, now: f64) -> bool {
    let mut changed = false;
    for (args, stdout) in s.cloud_lifecycle.tap.take_mutations() {
        let Some(org) = args
            .iter()
            .position(|a| a == "--org-id")
            .and_then(|i| args.get(i + 1))
        else {
            continue;
        };
        let Ok(svc) = wb_chctl::decode::<Service>(&stdout) else {
            continue;
        };
        if svc.id != args[3] {
            continue;
        }
        changed |= !s
            .inventory
            .store
            .apply(Update {
                scope: Scope::CloudService {
                    org: org.clone(),
                    id: svc.id.clone(),
                },
                targets: map::cloud_service_get(org, &svc, now).into_iter().collect(),
                at: now,
            })
            .is_empty();
    }
    changed
}

/// Removes a service from the inventory (it is gone).
pub fn remove(s: &mut AppState, id: &TargetId, now: f64) {
    if let Some((org, svc)) = ids(id) {
        s.inventory.store.apply(Update {
            scope: Scope::CloudService {
                org: org.to_owned(),
                id: svc.to_owned(),
            },
            targets: Vec::new(),
            at: now,
        });
    }
}

/// The toast key WB-010 gives a job, so this feature's toast replaces the generic one.
pub fn job_toast_key(id: JobId) -> String {
    format!("job-{}", id.0)
}

fn toast(s: &mut AppState, id: JobId, kind: ToastKind, title: String, body: Option<String>) {
    s.toasts.push(ToastSpec {
        key: job_toast_key(id),
        title,
        body,
        kind,
        action: None,
    });
}

/// Settles this feature's jobs as they end (and again after a Re-check). True when anything
/// shown changed.
pub fn follow(s: &mut AppState, now: f64) -> bool {
    let mut changed = false;
    let ids: Vec<JobId> = s.cloud_lifecycle.tracked.keys().copied().collect();
    for id in ids {
        let Some(j) = s.jobs.runner.job(id) else {
            s.cloud_lifecycle.tracked.remove(&id);
            changed = true;
            continue;
        };
        let sig = (j.state.key().to_owned(), j.history.len());
        let (state, last, rechecked) = (
            j.state.clone(),
            j.last_value.clone(),
            j.history
                .last()
                .is_some_and(|h| h.label.starts_with("Re-check")),
        );
        let Some(t) = s.cloud_lifecycle.tracked.get_mut(&id) else {
            continue;
        };
        if t.seen.as_ref() == Some(&sig) {
            continue;
        }
        t.seen = Some(sig);
        changed = true;
        if !state.is_finished() {
            continue;
        }
        let t = t.clone();
        settle(s, id, &t, &state, last.as_deref(), rechecked, now);
        if !state.can_recheck() {
            s.cloud_lifecycle.tracked.remove(&id);
        }
    }
    changed
}

fn settle(
    s: &mut AppState,
    id: JobId,
    t: &Tracked,
    state: &JobState,
    last: Option<&str>,
    rechecked: bool,
    now: f64,
) {
    let name = t.name.clone();
    match state {
        JobState::Succeeded => match t.op {
            Lifecycle::Delete => {
                remove(s, &t.target, now);
                forget_password(s, &t.target);
                toast(s, id, ToastKind::Success, format!("Deleted {name}"), None);
            }
            Lifecycle::Scale => {
                let got = ids(&t.target)
                    .and_then(|(_, svc)| s.cloud_lifecycle.tap.last_get(svc))
                    .and_then(|o| wb_chctl::decode::<Service>(&o).ok());
                let req = scale::ScaleRequest::from_flags(&t.flags);
                match got.as_ref().and_then(|g| scale::scale_mismatch(&req, g)) {
                    Some(w) => {
                        s.cloud_lifecycle.warnings.insert(id, w.clone());
                        toast(
                            s,
                            id,
                            ToastKind::Unknown,
                            format!("Scaled {name}, not as asked"),
                            Some(w),
                        );
                    }
                    None => toast(s, id, ToastKind::Success, format!("Scaled {name}"), None),
                }
            }
            Lifecycle::Start | Lifecycle::Wake => {
                toast(
                    s,
                    id,
                    ToastKind::Success,
                    format!("{name} is running"),
                    None,
                );
            }
            Lifecycle::Stop => {
                let word = last.unwrap_or("stopped");
                toast(s, id, ToastKind::Success, format!("{name} is {word}"), None);
            }
            Lifecycle::Update => toast(s, id, ToastKind::Success, format!("Updated {name}"), None),
            Lifecycle::ResetPassword => {}
        },
        JobState::Failed { error, .. } => {
            let gone = error.code == wb_core::jobs::check::NOT_FOUND || last == Some("not found");
            if gone {
                remove(s, &t.target, now);
                toast(
                    s,
                    id,
                    ToastKind::Failure,
                    format!("{name} no longer exists"),
                    Some(error.message.clone()),
                );
            } else if t.op == Lifecycle::Delete && error.code == "http_4xx" {
                toast(
                    s,
                    id,
                    ToastKind::Failure,
                    format!("Couldn't delete {name}"),
                    Some(format!("{} Stop it first.", error.message)),
                );
            }
        }
        // The change may have been accepted (chctl's `timeout`/`transport` envelope, or no
        // answer before the deadline): the runner says `Unknown`, and so does this toast.
        JobState::Unknown { reason } if !rechecked => {
            s.toasts.push(ToastSpec {
                key: job_toast_key(id),
                title: format!("{name}: unknown — re-check"),
                body: Some(format!(
                    "{reason} Re-check reads its state; it never sends the change again."
                )),
                kind: ToastKind::Unknown,
                action: Some(("Re-check", "jobs.recheck")),
            });
        }
        JobState::Unknown { .. } => {
            let accepted = last.is_some_and(|v| jobs::accepted(t.op, v));
            if accepted && let Some((org, svc)) = ids(&t.target) {
                let cwd = crate::features::cloud_auth::cloud_cwd(s);
                if let Some(spec) = jobs::resume_for(t.op, org, svc, &name, cwd) {
                    s.cloud_lifecycle.tracked.remove(&id);
                    s.toasts.close(&job_toast_key(id));
                    start_tracked(s, spec, t.op, t.target.clone(), name, t.flags.clone());
                }
            }
        }
        _ => {}
    }
}

/// Deletes a deleted service's saved password (off the UI thread in a window).
fn forget_password(s: &mut AppState, id: &TargetId) {
    let store = crate::features::cloud_create::secret_store(s);
    let id = id.clone();
    match s.services.runtime_handle() {
        Some(rt) => {
            rt.spawn_blocking(move || {
                if let Err(e) = store.delete(&id, SecretKind::Password) {
                    log::warn!(
                        "cloud_lifecycle: couldn't forget a deleted service's password: {e}"
                    );
                }
            });
        }
        None => {
            if let Err(e) = store.delete(&id, SecretKind::Password) {
                log::warn!("cloud_lifecycle: couldn't forget a deleted service's password: {e}");
            }
        }
    }
}

/// Asks the keychain whether `id` already has a password (the reveal then says "Replace").
pub fn check_replace(s: &mut AppState, id: &TargetId) {
    let store = crate::features::cloud_create::secret_store(s);
    let id = id.clone();
    let has = move || {
        store
            .get(&id, SecretKind::Password)
            .ok()
            .flatten()
            .is_some()
    };
    match s.services.runtime_handle() {
        Some(rt) => {
            let (tx, rx) = mpsc::channel();
            let wake = crate::services::wake(&s.services);
            rt.spawn_blocking(move || {
                let _ = tx.send(has());
                wake();
            });
            s.cloud_lifecycle.replace_check = Some(rx);
        }
        None => {
            let found = has();
            if let Some(r) = s.cloud_lifecycle.reveal.as_mut() {
                r.replacing = found;
            }
        }
    }
}

fn land_replace_check(s: &mut AppState) -> bool {
    let st = &mut s.cloud_lifecycle;
    let Some(rx) = &st.replace_check else {
        return false;
    };
    let Ok(found) = rx.try_recv() else {
        return false;
    };
    st.replace_check = None;
    if let Some(r) = st.reveal.as_mut() {
        r.replacing = found;
    }
    true
}

fn reveal_slot(s: &mut AppState) -> &mut Option<SecretReveal> {
    &mut s.cloud_lifecycle.reveal
}

fn overlays(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    scale::overlay(s, vcx);
    update::overlay(s, vcx);
    if let Some(r) = &s.cloud_lifecycle.reveal {
        secret_reveal::overlay(r, reveal_slot, vcx);
    }
    actions::menu_overlay(s, cx, vcx);
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_flows;
