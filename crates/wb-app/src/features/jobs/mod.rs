//! `jobs` (WB-010): long operations as `wb_core::JobRunner` jobs, shown in the dock's **Jobs**
//! tab, a toolbar indicator while any run, the inspector for the selected job, and a toast when
//! each one ends.
//!
//! Element keys: `jobs/table`, `jobs/row/<id>`, `jobs/row/<id>/cancel`, `jobs/row/<id>/recheck`,
//! `jobs/row/<id>/commands`, `jobs/empty`, `jobs/indicator`, `jobs/inspector`,
//! `jobs/inspector/details`, `toast/<key>`, `toast/<key>/close`, `toast/more-card`, `toast/more`.
//!
//! Actions (registered in `actions.rs`): `jobs.demo` ([`DEMO`]) runs [`demo`] (enabled only on a
//! fake chctl), `jobs.show` ([`SHOW`]) opens the dock on Jobs, `jobs.cancel-selected`
//! ([`CANCEL_SELECTED`]) cancels the selected job, killing its in-flight command,
//! `jobs.recheck` ([`RECHECK`]) re-checks the selected job of unknown outcome with one read-only
//! `get` ([`recheck`]; an unknown job's toast runs the same for its own job).
//!
//! The runner has its own driver (`Services::jobs_driver`). `persist::start` builds it on the
//! app's store, so `jobs.json` is read at start (pending jobs resume) and written on every
//! change.

mod dock;
mod indicator;
mod inspector;
mod toasts;

use std::time::{Duration, SystemTime};

use rune::{El, Icon, Tx, el, icon};
use wb_core::jobs::{Check, InvocationSpec, POLL_TIMEOUT_SECS, StepSpec};
use wb_core::{Driver, JobId, JobRunner, JobSpec, JobState, TargetId};

use crate::action::Action;
use crate::feature::{DockSpec, Feature, Selection, ToolbarSlot, ToolbarSpec};
use crate::state::AppState;
use crate::theme::{StatusHue, Theme};

pub use toasts::{ToastKind, ToastSpec, Toasts};

pub static FEATURE: Feature = Feature {
    id: "jobs",
    dock: Some(DockSpec {
        items: dock::items,
        view: dock::view,
    }),
    toolbar: &[ToolbarSpec {
        slot: ToolbarSlot::Trailing,
        order: 100,
        build: indicator::build,
    }],
    inspector: Some(inspector::inspector),
    overlays: Some(toasts::overlay),
    poll: Some(poll),
    ..Feature::NONE
};

/// The dock item id: also the `Selection` feature name.
pub const DOCK_ID: &str = "jobs";

/// `AppState::jobs`.
#[derive(Default)]
pub struct State {
    pub runner: JobRunner,
    /// Jobs whose error details are expanded in the inspector.
    pub details_open: Vec<JobId>,
    /// The whole seconds the open Jobs tab last drew for running jobs (the elapsed column).
    shown_second: Option<u64>,
    /// The app clock at the last poll: what the elapsed column reads.
    pub now: f64,
    /// Jobs whose command succeeded but whose result says part of the work failed (`stop-all`
    /// exits 0 with an entry that did not stop): shown as failed ([`mark_partly_failed`]).
    pub partly_failed: std::collections::BTreeMap<JobId, wb_core::jobs::JobError>,
}

/// `JobError::code` of a job [`mark_partly_failed`] marks.
pub const PARTLY_FAILED: &str = "partly_failed";

/// Shows a succeeded job as failed: its command exited 0, but its result says part of the work
/// did not happen. `message` is the one line the dock shows ("Partly failed: dev did not stop").
pub fn mark_partly_failed(s: &mut AppState, id: JobId, message: String, details: Option<String>) {
    s.jobs.partly_failed.insert(
        id,
        wb_core::jobs::JobError {
            code: PARTLY_FAILED.to_owned(),
            message,
            details,
            guidance: Vec::new(),
        },
    );
}

/// The state a job is shown in: its runner state, unless a feature marked it partly failed.
pub fn shown_state(s: &AppState, j: &wb_core::Job) -> JobState {
    match (&j.state, s.jobs.partly_failed.get(&j.id)) {
        (JobState::Succeeded, Some(e)) => JobState::Failed {
            error: e.clone(),
            maybe_applied: false,
        },
        (st, _) => st.clone(),
    }
}

/// [`status_line`] of the state the job is shown in.
pub fn shown_line(s: &AppState, j: &wb_core::Job) -> String {
    match shown_state(s, j) {
        JobState::Failed { error, .. } if error.code == PARTLY_FAILED => error.message,
        _ => status_line(j),
    }
}

/// `jobs.cancel-selected`.
pub static CANCEL_SELECTED: Action = Action {
    id: "jobs.cancel-selected",
    title: "Cancel the selected job",
    section: "Jobs",
    keywords: &["jobs", "stop", "abort"],
    enabled: cancel_selected_enabled,
    run: cancel_selected,
    ..Action::BASE
};

/// `jobs.demo`.
pub static DEMO: Action = Action {
    id: "jobs.demo",
    title: "Debug: run a demo job",
    section: "Jobs",
    keywords: &["jobs", "start", "events"],
    enabled: demo_enabled,
    run: demo,
    ..Action::BASE
};

/// `jobs.recheck`.
pub static RECHECK: Action = Action {
    id: "jobs.recheck",
    title: "Re-check the selected job",
    section: "Jobs",
    keywords: &["jobs", "unknown", "refresh", "get"],
    enabled: recheck_enabled,
    run: recheck_selected,
    ..Action::BASE
};

/// `jobs.show`.
pub static SHOW: Action = Action {
    id: "jobs.show",
    title: "Show jobs",
    section: "Jobs",
    keywords: &["jobs", "dock", "running"],
    run: show,
    ..Action::BASE
};

/// The m0-demo scenario's org and its `events` service (stopped → starting ×2 → running).
pub const DEMO_ORG: &str = "00000000-0000-4000-8000-000000000001";
pub const DEMO_SERVICE: &str = "00000000-0000-4000-8000-000000000004";

/// `jobs.demo` runs only on a fake chctl: it issues a real `cloud service start`.
pub fn demo_enabled(s: &AppState) -> Result<(), &'static str> {
    if s.services.is_fake() {
        Ok(())
    } else {
        Err("Only on a fake chctl (WB_FAKE_CHCTL)")
    }
}

/// The demo job: `cloud service start` on `events`, then `service get` until `running`.
pub fn demo_spec(cloud_cwd: Option<std::path::PathBuf>) -> JobSpec {
    let id = |verb: &str| {
        [
            "cloud",
            "service",
            verb,
            DEMO_SERVICE,
            "--org-id",
            DEMO_ORG,
            "--json",
        ]
        .map(String::from)
    };
    JobSpec {
        title: "Start events".into(),
        target: Some(
            TargetId::CloudService {
                org: DEMO_ORG.into(),
                id: DEMO_SERVICE.into(),
            }
            .key(),
        ),
        steps: vec![
            StepSpec::Run {
                label: "Start the service".into(),
                inv: InvocationSpec::mutating(id("start")).cwd(cloud_cwd.clone()),
            },
            StepSpec::PollUntil {
                label: "Wait for running".into(),
                inv: InvocationSpec::read(id("get")).cwd(cloud_cwd),
                check: Check::state(&["running"], &["failed", "terminated", "softdeleted"]),
                timeout_secs: POLL_TIMEOUT_SECS,
            },
        ],
    }
}

/// `jobs.demo`.
pub fn demo(s: &mut AppState, _tx: &mut Tx) {
    if demo_enabled(s).is_ok() {
        let spec = demo_spec(s.inventory.cloud_cwd.clone());
        s.jobs.runner.start(spec);
    }
}

/// `jobs.show`: opens the dock on Jobs.
pub fn show(s: &mut AppState, _tx: &mut Tx) {
    open_dock(s);
}

pub fn open_dock(s: &mut AppState) {
    s.shell.dock.open = true;
    s.shell.dock.active = Some(DOCK_ID.to_owned());
    s.shell.sync();
}

/// The job the inspector shows, if a job is selected.
pub fn selected(s: &AppState) -> Option<JobId> {
    match &s.shell.selection {
        Selection::Item { feature, id } if *feature == DOCK_ID => id.parse().ok().map(JobId),
        _ => None,
    }
}

pub fn select(s: &mut AppState, id: JobId) {
    s.shell.selection = Selection::Item {
        feature: DOCK_ID,
        id: id.0.to_string(),
    };
}

fn cancel_selected_enabled(s: &AppState) -> Result<(), &'static str> {
    match selected(s).and_then(|id| s.jobs.runner.job(id)) {
        Some(j) if !j.state.is_finished() => Ok(()),
        _ => Err("No running job is selected"),
    }
}

/// `jobs.cancel-selected`.
pub fn cancel_selected(s: &mut AppState, _tx: &mut Tx) {
    if let Some(id) = selected(s) {
        s.jobs.runner.cancel(id);
    }
}

fn recheck_enabled(s: &AppState) -> Result<(), &'static str> {
    match selected(s).and_then(|id| s.jobs.runner.job(id)) {
        Some(j) if j.state.can_recheck() => Ok(()),
        _ => Err("No job of unknown outcome is selected"),
    }
}

/// `jobs.recheck`.
pub fn recheck_selected(s: &mut AppState, tx: &mut Tx) {
    if let Some(id) = selected(s) {
        recheck(s, id, tx);
    }
}

/// Re-checks `id`: one read (its last poll, or a refresh of its target), never the change again
/// (WB-019's Re-check). The read goes out on the next poll, which this wakes now.
pub fn recheck(s: &mut AppState, id: JobId, tx: &mut Tx) {
    if s.jobs.runner.job(id).is_some_and(|j| j.state.can_recheck()) {
        s.jobs.runner.recheck(id);
        tx.wake_after(Duration::ZERO);
    }
}

/// Steps the runner on its own driver, hands what it saw to the inventory, raises a toast for
/// each finished job, and asks for a wake at the next poll, deadline or toast expiry.
fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let seen = (s.jobs.runner.generation(), s.toasts.generation());
    s.jobs.now = now;
    let mut changed = false;
    if let Some(mut d) = s.services.jobs_driver.take() {
        changed |= step(s, now, d.as_mut());
        s.services.jobs_driver = Some(d);
    }
    s.toasts.poll(now);
    // The open Jobs tab's elapsed column ticks once a second while a job runs; nothing else does.
    let ticking = dock::showing(s) && s.jobs.runner.running() > 0;
    let second = ticking.then(|| now.max(0.0) as u64);
    if second != s.jobs.shown_second {
        s.jobs.shown_second = second;
        changed |= ticking;
    }
    let wakes = [
        s.jobs.runner.next_wake(now),
        s.toasts.next_deadline(),
        second.map(|sec| sec as f64 + 1.0),
    ];
    if let Some(at) = wakes.into_iter().flatten().reduce(f64::min) {
        tx.wake_after(Duration::from_secs_f64((at - now).max(0.0)));
    }
    changed || seen != (s.jobs.runner.generation(), s.toasts.generation())
}

/// One runner step on `d`: tick, a toast per finished job, then the inventory hand-off. True
/// when the inventory changed. Scenes call it on their own drivers.
pub fn step(s: &mut AppState, now: f64, d: &mut dyn Driver) -> bool {
    s.jobs.now = now;
    let events = s.jobs.runner.tick(now, SystemTime::now(), d);
    for e in events {
        toasts::on_event(s, &e);
    }
    s.jobs.runner.sync_inventory(&mut s.inventory, now)
}

/// ✓
static CHECK: Icon = Icon {
    name: "wb-job-check",
    view: 12.0,
    body: r#"<path d="M2.5 6.4L5 8.8L9.6 3.4" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
/// ✕
static CROSS: Icon = Icon {
    name: "wb-job-cross",
    view: 12.0,
    body: r#"<path d="M3 3L9 9M9 3L3 9" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};
/// ?
static QUESTION: Icon = Icon {
    name: "wb-job-question",
    view: 12.0,
    body: r#"<path d="M4 4.3C4 3.1 4.9 2.2 6 2.2C7.1 2.2 8 3 8 4.1C8 5.6 6 5.7 6 7.3" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" fill="none"/><circle cx="6" cy="9.6" r="0.9"/>"#,
};
/// ⊘
static CANCELLED: Icon = Icon {
    name: "wb-job-cancelled",
    view: 12.0,
    body: r#"<circle cx="6" cy="6" r="4.3" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="M3 9L9 3" stroke="currentColor" stroke-width="1.4"/>"#,
};
/// ⟳ for the toolbar indicator (Inter has no U+27F3).
static CYCLE: Icon = Icon {
    name: "wb-job-cycle",
    view: 12.0,
    body: r#"<path d="M9.6 6A3.6 3.6 0 1 1 8.5 3.4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" fill="none"/><path d="M7.4 1.6L9.6 3L8.2 5.2" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// A job state's dot hue in the 02-ux vocabulary: running amber, succeeded green, failed red,
/// unknown faint, cancelled grey.
pub fn hue(s: &JobState) -> StatusHue {
    match s {
        JobState::Queued | JobState::Running { .. } => StatusHue::Transition,
        JobState::Succeeded => StatusHue::Running,
        JobState::Failed { .. } => StatusHue::Failed,
        JobState::Unknown { .. } => StatusHue::Unknown,
        JobState::Cancelled => StatusHue::Stopped,
    }
}

/// The status glyph for a job state: a spinner while it runs, then ✓ ✕ ? ⊘. Named by the
/// state (`running`, `succeeded`, …) for screen readers and `--tree`.
pub fn status_icon(th: &Theme, s: &JobState) -> El {
    let color = th.t.status(hue(s));
    let glyph = match s {
        JobState::Queued | JobState::Running { .. } => rune_kit::Spinner::new()
            .size(12.0)
            .color(color)
            .build(th.kit),
        JobState::Succeeded => icon(&CHECK, 12.0).color(color),
        JobState::Failed { .. } => icon(&CROSS, 12.0).color(color),
        JobState::Unknown { .. } => icon(&QUESTION, 12.0).color(th.kit.c.text_muted),
        JobState::Cancelled => icon(&CANCELLED, 12.0).color(color),
    };
    el().role("image")
        .label(s.key())
        .size(12.0, 12.0)
        .center()
        .child(glyph.a11y_hidden())
}

/// "4s", "2m 05s", "1h 02m".
pub fn elapsed(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
    }
}

/// A job's target as people know it: the inventory's name, else the id from its key.
pub fn target_name(s: &AppState, key: &str) -> String {
    let Some(id) = TargetId::from_key(key) else {
        return key.to_owned();
    };
    if let Some(t) = s.inventory.store.get(&id) {
        return t.display_name.clone();
    }
    match id {
        TargetId::LocalClickHouse { name, .. } => name,
        TargetId::LocalPostgres { key, .. } => key,
        TargetId::CloudService { id, .. } | TargetId::CloudPostgres { id, .. } => id,
        TargetId::Remote { id } => id.to_string(),
    }
}

/// One line on where a job stands: its step and last value, or how it ended.
pub fn status_line(j: &wb_core::Job) -> String {
    match &j.state {
        JobState::Queued => "Queued".to_owned(),
        JobState::Running { .. } => {
            let step = j.step_label().unwrap_or("Running");
            match &j.last_value {
                Some(v) => format!("{step} · {v}"),
                None => step.to_owned(),
            }
        }
        JobState::Succeeded => "Done".to_owned(),
        JobState::Failed { error, .. } => error.message.clone(),
        JobState::Unknown { reason } => reason.clone(),
        JobState::Cancelled => j.note.clone().unwrap_or_else(|| "Cancelled".to_owned()),
    }
}

/// The CYCLE glyph, for the indicator.
fn cycle_icon(th: &Theme) -> El {
    icon(&CYCLE, 12.0).color(th.t.status(StatusHue::Transition))
}

#[cfg(test)]
mod tests;
