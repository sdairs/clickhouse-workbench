//! `live` (WB-047, D-20, D-22): drives `wb_core::live::LiveRefresh` from the UI poll loop,
//! debounces derived refreshes, applies narrow scheduler/cache updates, and broadcasts
//! [`LiveBusEvent`]s to downstream features.
//!
//! - **Watchers**: started lazily in `poll` once a real window runtime is active (never headless,
//!   never on fake chctl, never in unit tests), synced automatically whenever open projects change.
//! - **Debouncing**: every [`LiveEvent`] is mapped via [`wb_core::live::derive`] and pushed into
//!   [`Debouncer`] (250 ms trailing / 1 s max wait, held while hidden and flushed on focus).
//! - **Schema fingerprinting (strict D-20)**: `Derived::SchemaCheck` runs ONLY on targets passing
//!   [`is_eligible_for_auto_fingerprint`] and ONLY over `Route::Http` with `!r.wakes` — never on
//!   `prod`-tagged targets, never on idle/stopped services, and never via `ChctlQueryApi`.

pub mod indicator;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use rune::Tx;
use wb_chctl::models::cloud_use::CloudUse;
use wb_core::activity::sources::journal as journal_src;
use wb_core::live::{
    COLUMNS_FINGERPRINT_SQL, ColumnFingerprintRow, Debouncer, Derived, FINGERPRINT_CLOUD_SECS,
    FINGERPRINT_LOCAL_SECS, FINGERPRINT_REMOTE_SECS, FingerprintTracker, LiveBus, LiveBusEvent,
    LiveEvent, LiveRefresh, QUERY_LOG_FLUSH_DELAY_SECS, SchemaFingerprint, TABLES_FINGERPRINT_SQL,
    TableFingerprintRow, WatchStatus, derive, is_eligible_for_auto_fingerprint,
};
use wb_core::{AppTime, Location, RefreshKind, Target, TargetId, Visibility};
use wb_query::transport::{QueryRequest, Route, collect};

use crate::feature::Feature;
use crate::state::AppState;

/// Registered in `features::FEATURES`: polls OS watchers, drains debounced refreshes, and
/// schedules wakes before `services::FEATURE` ticks the inventory.
pub static FEATURE: Feature = Feature {
    id: "live",
    poll: Some(poll),
    ..Feature::NONE
};

struct FingerprintMsg {
    target: TargetId,
    result: Result<SchemaFingerprint, ()>,
}

/// `AppState::live`.
pub struct State {
    watcher: Option<LiveRefresh>,
    rx: Option<mpsc::Receiver<LiveEvent>>,
    pub debouncer: Debouncer,
    pub fingerprints: FingerprintTracker,
    pub bus: LiveBus,
    pub statuses: Vec<WatchStatus>,
    /// Whether live filesystem/journal watching is enabled (`true` by default; OS watchers are
    /// never started in headless mode).
    pub enabled: bool,
    pub last_projects: Vec<PathBuf>,
    /// D-20 opt-in for automatic background fingerprinting of running, non-prod Cloud/Remote
    /// targets over `HttpDirect`. Strictly defaults to `false`.
    pub allow_non_prod_cloud_fingerprint: bool,
    fp_tx: mpsc::Sender<FingerprintMsg>,
    fp_rx: mpsc::Receiver<FingerprintMsg>,
    fingerprints_in_flight: BTreeSet<TargetId>,
    followup_checks: BTreeMap<TargetId, AppTime>,
}

impl Default for State {
    fn default() -> Self {
        let (fp_tx, fp_rx) = mpsc::channel();
        Self {
            watcher: None,
            rx: None,
            debouncer: Debouncer::new(),
            fingerprints: FingerprintTracker::new(),
            bus: LiveBus::default(),
            statuses: Vec::new(),
            enabled: true,
            last_projects: Vec::new(),
            allow_non_prod_cloud_fingerprint: false,
            fp_tx,
            fp_rx,
            fingerprints_in_flight: BTreeSet::new(),
            followup_checks: BTreeMap::new(),
        }
    }
}

impl State {
    /// Whether a real OS filesystem watcher is currently active.
    #[cfg_attr(not(test), allow(dead_code, reason = "inspected by tests"))]
    pub fn has_active_watcher(&self) -> bool {
        self.watcher.is_some()
    }

    /// Whether `target` currently has a fingerprint query in flight or a scheduled follow-up check.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "inspected by tests and diagnostics")
    )]
    pub fn has_pending_schema_check(&self, target: &TargetId) -> bool {
        self.followup_checks.contains_key(target) || self.fingerprints_in_flight.contains(target)
    }
}

/// The `FEATURE` poll: manages real OS watchers, syncs projects and visibility, drains events
/// through [`Debouncer`], applies due [`Derived`] actions, lands fingerprint results, and schedules
/// the next wake.
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let mut changed = sync_watcher_lifecycle(s);
    changed |= sync_projects(s);

    let vis = s.inventory.scheduler.visibility();
    s.live.debouncer.set_visibility(vis, now);

    let events = drain_watcher_events(s);
    ingest_events(s, events, now);

    let due = s.live.debouncer.due(now);
    changed |= apply_derived(s, due, now);

    if vis != Visibility::Hidden {
        run_due_followups(s, now);
    }
    changed |= land_fingerprints(s, now);

    if let Some(at) = next_wake(s, vis) {
        tx.wake_after(Duration::from_secs_f64((at - now).max(0.0)));
    }
    changed
}

/// Drives the full `derive` -> `Debouncer` -> inventory/bus/D-20 pipeline without starting real
/// FSEvents watchers, for integration and unit tests.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "integration tests drive live refresh without FSEvents"
    )
)]
pub fn apply_events_for_test(s: &mut AppState, events: Vec<LiveEvent>, now: AppTime) {
    let vis = s.inventory.scheduler.visibility();
    s.live.debouncer.set_visibility(vis, now);
    ingest_events(s, events, now);
    let due = s.live.debouncer.due(now);
    apply_derived(s, due, now);
    if vis != Visibility::Hidden {
        run_due_followups(s, now);
    }
    land_fingerprints(s, now);
}

/// Applies due [`Derived`] actions to the inventory scheduler, feature states, `FactsCache`,
/// and [`LiveBus`]. Returns `true` when any visible state changed.
pub fn apply_derived(s: &mut AppState, derived: Vec<Derived>, now: AppTime) -> bool {
    let mut changed = false;
    for action in derived {
        match action {
            Derived::Refresh(kind) => {
                s.inventory.scheduler.refresh_now(&kind);
                changed = true;
            }
            Derived::Boost(kind, duration_secs) => {
                s.inventory.scheduler.boost(kind, now + duration_secs);
                changed = true;
            }
            Derived::AuthStatus => {
                crate::features::cloud_auth::status::request(
                    s,
                    crate::features::cloud_auth::state::Reason::Credentials,
                );
                s.live.bus.publish(LiveBusEvent::AuthChanged);
                changed = true;
            }
            Derived::Versions => {
                s.versions.want_local();
                s.live.bus.publish(LiveBusEvent::VersionsChanged);
                changed = true;
            }
            Derived::ContextChanged { project } => {
                apply_context_changed(s, &project);
                s.live.bus.publish(LiveBusEvent::ContextChanged { project });
                changed = true;
            }
            Derived::SchemaChanged { target, databases } => {
                s.inventory.facts.invalidate(&target);
                crate::features::schema::reload_loaded(s, &target);
                crate::features::lineage::mark_stale(s, &target);
                s.live
                    .bus
                    .publish(LiveBusEvent::SchemaChanged { target, databases });
                changed = true;
            }
            Derived::PipesChanged { target } => {
                s.inventory.facts.invalidate(&target);
                crate::features::lineage::mark_stale(s, &target);
                s.live.bus.publish(LiveBusEvent::PipesChanged { target });
                changed = true;
            }
            Derived::SchemaCheck(target) => {
                handle_schema_check(s, &target, now, true);
            }
        }
    }
    changed
}

fn should_run_os_watcher(s: &AppState) -> bool {
    s.live.enabled
        && !rune::is_headless()
        && !cfg!(test)
        && !s.services.is_fake()
        && s.services.runtime_handle().is_some()
}

fn sync_watcher_lifecycle(s: &mut AppState) -> bool {
    if !s.live.enabled {
        let had = s.live.watcher.is_some() || !s.live.statuses.is_empty();
        s.live.watcher = None;
        s.live.rx = None;
        s.live.statuses.clear();
        return had;
    }
    if s.live.watcher.is_some() || !should_run_os_watcher(s) {
        return false;
    }
    let Some(home) = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
    else {
        return false;
    };
    let journal = s
        .activity
        .journal_path
        .clone()
        .unwrap_or_else(|| journal_src::default_path(&home));
    let projects = open_project_paths(s);
    let (ev_tx, ev_rx) = mpsc::channel();
    let wake = crate::services::wake(&s.services);
    let watcher = LiveRefresh::start_with_wake(&projects, Some(journal), home, ev_tx, Some(wake));
    let statuses = watcher.status();
    s.live.watcher = Some(watcher);
    s.live.rx = Some(ev_rx);
    s.live.last_projects = projects;
    s.live.statuses = statuses;
    true
}

fn open_project_paths(s: &AppState) -> Vec<PathBuf> {
    s.projects
        .projects
        .open_projects()
        .iter()
        .map(|p| p.path.clone())
        .collect()
}

fn sync_projects(s: &mut AppState) -> bool {
    let projects = open_project_paths(s);
    let projects_changed = projects != s.live.last_projects;
    if projects_changed {
        s.live.last_projects = projects.clone();
    }
    let Some(watcher) = s.live.watcher.as_mut() else {
        return false;
    };
    if projects_changed {
        watcher.set_projects(&projects);
    } else {
        watcher.sync_watches();
    }
    let statuses = watcher.status();
    if statuses != s.live.statuses {
        s.live.statuses = statuses;
        true
    } else {
        false
    }
}

fn drain_watcher_events(s: &mut AppState) -> Vec<LiveEvent> {
    let mut events = Vec::new();
    let mut disconnected = false;
    if let Some(rx) = s.live.rx.as_ref() {
        loop {
            match rx.try_recv() {
                Ok(ev) => events.push(ev),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
    }
    if disconnected {
        s.live.rx = None;
    }
    events
}

fn ingest_events(s: &mut AppState, events: Vec<LiveEvent>, now: AppTime) {
    for ev in events {
        let derived = derive(&ev, &s.inventory.store);
        for d in derived {
            s.live.debouncer.push(d, now);
        }
    }
}

fn apply_context_changed(s: &mut AppState, project: &Path) {
    if !s.projects.projects.fs().is_fake()
        && s.projects.active_path() == Some(project)
        && let Ok(raw) = std::fs::read_to_string(project.join(".clickhouse").join("context.json"))
        && let Ok(ctx) = serde_json::from_str::<CloudUse>(&raw)
        && let Some(pinned) = ctx.org
    {
        s.inventory.preferred_org = Some(pinned.id.clone());
        if s.inventory.orgs.iter().any(|o| o.id == pinned.id) {
            s.inventory.set_active_org(&pinned.id);
        }
    }
    s.inventory.scheduler.refresh_now(&RefreshKind::CloudOrgs);
    if let Some(org) = s.inventory.active_org().map(str::to_owned) {
        s.inventory
            .scheduler
            .refresh_now(&RefreshKind::CloudServices { org });
    }
}

/// Strict D-20 gate: only fingerprints running, non-prod targets passing
/// [`is_eligible_for_auto_fingerprint`], and only over `Route::Http` with `!r.wakes`.
fn handle_schema_check(
    s: &mut AppState,
    target_id: &TargetId,
    now: AppTime,
    schedule_followup: bool,
) {
    let Some(target) = s.inventory.store.get(target_id).cloned() else {
        return;
    };
    let env_tag = s.env_tags.tags.get(target_id);
    let allow_cloud = s.live.allow_non_prod_cloud_fingerprint;
    if !is_eligible_for_auto_fingerprint(&target, env_tag, allow_cloud) {
        return;
    }
    if schedule_followup {
        s.live
            .followup_checks
            .entry(target_id.clone())
            .or_insert(now + QUERY_LOG_FLUSH_DELAY_SECS);
    }
    if s.live.fingerprints_in_flight.contains(target_id) {
        return;
    }
    let Some(rt) = s.services.runtime_handle() else {
        return;
    };
    s.live.fingerprints_in_flight.insert(target_id.clone());
    spawn_fingerprint_task(s, rt, target);
}

fn spawn_fingerprint_task(s: &AppState, rt: tokio::runtime::Handle, target: Target) {
    let resolver = s.query.resolver.clone();
    let tx = s.live.fp_tx.clone();
    let wake = crate::services::wake(&s.services);
    let target_id = target.id.clone();
    rt.spawn(async move {
        let result = run_fingerprint_query(&resolver, &target).await;
        let _ = tx.send(FingerprintMsg {
            target: target_id,
            result,
        });
        wake();
    });
}

async fn run_fingerprint_query(
    resolver: &crate::features::query::state::Resolver,
    target: &Target,
) -> Result<SchemaFingerprint, ()> {
    let resolved = resolver(target).map_err(|_| ())?;
    // Strict D-20: never query through the Query API and never wake an idle Cloud service.
    if resolved.route != Route::Http || resolved.wakes {
        return Err(());
    }
    let tables_req = QueryRequest::internal(TABLES_FINGERPRINT_SQL.to_owned(), BTreeMap::new())
        .tag("live-fingerprint");
    let tables_rs = collect(resolved.transport.as_ref(), tables_req)
        .await
        .map_err(|_| ())?;
    let table_rows: Vec<TableFingerprintRow> =
        crate::features::lineage::source::decode(&tables_rs).map_err(|_| ())?;
    let mut fp = SchemaFingerprint::from_tables(&table_rows);
    if fp.should_fetch_columns() {
        let cols_req = QueryRequest::internal(COLUMNS_FINGERPRINT_SQL.to_owned(), BTreeMap::new())
            .tag("live-fingerprint");
        if let Ok(cols_rs) = collect(resolved.transport.as_ref(), cols_req).await
            && let Ok(col_rows) =
                crate::features::lineage::source::decode::<ColumnFingerprintRow>(&cols_rs)
        {
            fp = fp.with_columns(&col_rows);
        }
    }
    Ok(fp)
}

fn run_due_followups(s: &mut AppState, now: AppTime) {
    let due_targets: Vec<TargetId> = s
        .live
        .followup_checks
        .iter()
        .filter(|(_, due)| **due <= now)
        .map(|(t, _)| t.clone())
        .collect();
    for target_id in due_targets {
        s.live.followup_checks.remove(&target_id);
        handle_schema_check(s, &target_id, now, false);
    }
}

fn land_fingerprints(s: &mut AppState, now: AppTime) -> bool {
    let mut msgs = Vec::new();
    while let Ok(msg) = s.live.fp_rx.try_recv() {
        msgs.push(msg);
    }
    let mut changed = false;
    for msg in msgs {
        s.live.fingerprints_in_flight.remove(&msg.target);
        match msg.result {
            Ok(fp) => {
                let cadence = match s.inventory.store.get(&msg.target).map(|t| &t.location) {
                    Some(Location::Remote { .. }) => FINGERPRINT_REMOTE_SECS,
                    Some(Location::Cloud { .. }) => FINGERPRINT_CLOUD_SECS,
                    Some(Location::Local { .. }) | None => FINGERPRINT_LOCAL_SECS,
                };
                let changed_dbs = s
                    .live
                    .fingerprints
                    .record(msg.target.clone(), fp, now, cadence);
                if !changed_dbs.is_empty() {
                    changed |= apply_derived(
                        s,
                        vec![Derived::SchemaChanged {
                            target: msg.target,
                            databases: changed_dbs,
                        }],
                        now,
                    );
                }
            }
            Err(()) => {
                s.live.fingerprints.record_failure(&msg.target, now);
            }
        }
    }
    changed
}

fn next_wake(s: &AppState, vis: Visibility) -> Option<AppTime> {
    let debouncer_wake = s.live.debouncer.next_wake();
    let followup_wake = if vis == Visibility::Hidden {
        None
    } else {
        s.live.followup_checks.values().copied().reduce(f64::min)
    };
    match (debouncer_wake, followup_wake) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    }
}
