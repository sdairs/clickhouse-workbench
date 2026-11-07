//! The refresh scheduler: sans-IO, stepped from `poll` with `AppTime` (virtual when headless).
//!
//! Each watched [`RefreshKind`] runs one or more [`Lane`]s, one per chctl command. A project runs
//! two (`local clickhouse list` and `local postgres list`), each with its own in-flight flag and
//! backoff, so a failing Postgres list never slows the ClickHouse one. Due times are computed from
//! the last completion and the current visibility, so a focus change retimes everything at once.

use std::collections::BTreeMap;
use std::path::PathBuf;

use uuid::Uuid;
use wb_chctl::ChctlError;

use crate::model::{AppTime, Engine};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RefreshKind {
    LocalProject(PathBuf),
    LocalGlobal,
    CloudOrgs,
    CloudServices {
        org: String,
    },
    /// `cloud postgres list --org-id <org>` (WB-020; watched by the `cloud_postgres` feature).
    CloudPostgres {
        org: String,
    },
    Remote(Uuid),
}

impl RefreshKind {
    pub fn is_cloud(&self) -> bool {
        matches!(
            self,
            Self::CloudOrgs | Self::CloudServices { .. } | Self::CloudPostgres { .. }
        )
    }

    /// The lanes this kind runs: two for a project, one otherwise.
    pub fn lanes(&self) -> Vec<Lane> {
        match self {
            Self::LocalProject(_) => [Engine::ClickHouse, Engine::Postgres]
                .into_iter()
                .map(|e| Lane {
                    kind: self.clone(),
                    engine: Some(e),
                })
                .collect(),
            _ => vec![Lane {
                kind: self.clone(),
                engine: None,
            }],
        }
    }
}

/// One command of a [`RefreshKind`]: `engine` is set for `LocalProject` lanes only.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lane {
    pub kind: RefreshKind,
    pub engine: Option<Engine>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Focused,
    Visible,
    Hidden,
}

/// Intervals in seconds (WB-006's cadence table).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cadence {
    pub local: f64,
    pub local_unfocused: f64,
    /// `local clickhouse list --global` (process discovery takes seconds): WB-012.
    pub global: f64,
    pub global_unfocused: f64,
    pub cloud: f64,
    pub cloud_unfocused: f64,
    pub boost_min: f64,
    pub boost_max: f64,
    pub local_backoff_cap: f64,
    pub cloud_backoff_cap: f64,
}

impl Default for Cadence {
    fn default() -> Self {
        Self {
            local: 5.0,
            local_unfocused: 15.0,
            global: 15.0,
            global_unfocused: 60.0,
            cloud: 30.0,
            cloud_unfocused: 90.0,
            boost_min: 2.0,
            boost_max: 5.0,
            local_backoff_cap: 60.0,
            cloud_backoff_cap: 300.0,
        }
    }
}

/// An unfocused window stops every background Cloud loop after this long (seconds; FU-21, D-18).
pub const DORMANT_AFTER: f64 = 60.0;

/// The Postgres lane's backoff cap while Docker is down (WB-015).
pub const DOCKER_BACKOFF_CAP: f64 = 30.0;
/// Each boosted run lengthens the next interval by this factor, up to `boost_max`.
pub const BOOST_GROWTH: f64 = 1.5;
/// chctl's code when Docker isn't running.
pub const DOCKER_UNAVAILABLE: &str = "docker_unavailable";

#[derive(Clone, Debug, Default)]
struct LaneState {
    last: Option<AppTime>,
    failures: u32,
    docker_down: bool,
    in_flight: bool,
    forced: bool,
    boost_until: Option<AppTime>,
    boost_runs: u32,
}

#[derive(Clone, Debug)]
pub struct Scheduler {
    cadence: Cadence,
    visibility: Visibility,
    lanes: BTreeMap<Lane, LaneState>,
    cloud_paused: bool,
    /// Per-kind base intervals that replace the cadence table's (WB-017: orgs every 10 min).
    intervals: BTreeMap<RefreshKind, f64>,
    /// When the window stopped being focused (FU-21's dormancy).
    unfocused_since: Option<AppTime>,
    /// The latest time the scheduler saw (`due_lanes`, `set_visibility`).
    now: AppTime,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new(Cadence::default())
    }
}

impl Scheduler {
    /// Starts `Focused` (headless runs never change it).
    pub fn new(c: Cadence) -> Self {
        Self {
            cadence: c,
            visibility: Visibility::Focused,
            lanes: BTreeMap::new(),
            cloud_paused: false,
            intervals: BTreeMap::new(),
            unfocused_since: None,
            now: 0.0,
        }
    }

    /// The cadence table it runs on.
    pub fn cadence(&self) -> &Cadence {
        &self.cadence
    }

    /// Refreshes the Cloud kind `k` every `secs` (focused or not) in place of the cadence table's interval:
    /// unfocused it is never faster than the table's unfocused interval. Backoff and boosts
    /// still apply on top. Kept across `unwatch`/`watch`.
    pub fn set_interval(&mut self, k: RefreshKind, secs: f64) {
        self.intervals.insert(k, secs);
    }

    /// Starts refreshing `k`; a new kind is due at once.
    pub fn watch(&mut self, k: RefreshKind) {
        for lane in k.lanes() {
            self.lanes.entry(lane).or_insert_with(|| LaneState {
                forced: true,
                ..LaneState::default()
            });
        }
    }

    pub fn unwatch(&mut self, k: &RefreshKind) {
        self.lanes.retain(|l, _| &l.kind != k);
    }

    pub fn is_watched(&self, k: &RefreshKind) -> bool {
        self.lanes.keys().any(|l| &l.kind == k)
    }

    /// Whether the watched lane `l` has finished at least once (WB-012's "loading" rows).
    pub fn completed_once(&self, l: &Lane) -> bool {
        self.lanes.get(l).is_some_and(|s| s.last.is_some())
    }

    /// The watched kinds, in order.
    pub fn kinds(&self) -> Vec<RefreshKind> {
        let mut ks: Vec<_> = self.lanes.keys().map(|l| l.kind.clone()).collect();
        ks.dedup();
        ks
    }

    pub fn visibility(&self) -> Visibility {
        self.visibility
    }

    /// Hidden pauses everything; coming back from hidden makes every watched kind due at once.
    /// Unfocused for more than [`DORMANT_AFTER`] pauses Cloud (FU-21): focus then makes the
    /// organizations' lists due once (not the org list, which keeps its own 10 minutes).
    pub fn set_visibility(&mut self, v: Visibility, now: AppTime) {
        self.now = self.now.max(now);
        if self.visibility == Visibility::Hidden && v != Visibility::Hidden {
            for s in self.lanes.values_mut() {
                s.forced = true;
            }
        } else if v == Visibility::Focused && self.cloud_dormant(now) {
            for (l, s) in self.lanes.iter_mut() {
                if matches!(
                    l.kind,
                    RefreshKind::CloudServices { .. } | RefreshKind::CloudPostgres { .. }
                ) {
                    s.forced = true;
                }
            }
        }
        match v {
            Visibility::Focused => self.unfocused_since = None,
            // Shown again (unfocused): the minute starts now.
            _ if self.unfocused_since.is_none() || self.visibility == Visibility::Hidden => {
                self.unfocused_since = Some(now)
            }
            _ => {}
        }
        self.visibility = v;
    }

    /// Whether background Cloud work stops at `now`: the window is hidden, or unfocused for more
    /// than [`DORMANT_AFTER`]. Every background Cloud loop (inventory, activity, Map, lineage)
    /// follows it.
    pub fn cloud_dormant(&self, now: AppTime) -> bool {
        match self.visibility {
            Visibility::Hidden => true,
            Visibility::Focused => false,
            Visibility::Visible => self
                .unfocused_since
                .is_some_and(|t| now - t > DORMANT_AFTER),
        }
    }

    /// [`cloud_dormant`](Self::cloud_dormant) at the latest time the scheduler saw.
    pub fn background_paused(&self) -> bool {
        self.cloud_dormant(self.now)
    }

    /// Refreshes `k` at the boost cadence (2 s rising to 5 s) until `until`.
    pub fn boost(&mut self, k: RefreshKind, until: AppTime) {
        for (_, s) in self.lanes.iter_mut().filter(|(l, _)| l.kind == k) {
            s.boost_until = Some(until);
            s.boost_runs = 0;
        }
    }

    /// The kinds with a lane due at `now`, each once. Their due lanes are now in flight.
    pub fn due(&mut self, now: AppTime) -> Vec<RefreshKind> {
        let mut ks: Vec<_> = self.due_lanes(now).into_iter().map(|l| l.kind).collect();
        ks.dedup();
        ks
    }

    /// The lanes due at `now`, now in flight. A lane is never in flight twice.
    pub fn due_lanes(&mut self, now: AppTime) -> Vec<Lane> {
        self.now = self.now.max(now);
        let due: Vec<Lane> = self
            .lanes
            .iter()
            .filter(|(l, s)| self.due_at(l, s, now).is_some_and(|t| t <= now))
            .map(|(l, _)| l.clone())
            .collect();
        for l in &due {
            if let Some(s) = self.lanes.get_mut(l) {
                s.in_flight = true;
                s.forced = false;
            }
        }
        due
    }

    /// Every in-flight lane of `k` finished with `ok`.
    pub fn completed(&mut self, k: &RefreshKind, ok: Result<(), &ChctlError>, now: AppTime) {
        let lanes: Vec<Lane> = self
            .lanes
            .iter()
            .filter(|(l, s)| &l.kind == k && s.in_flight)
            .map(|(l, _)| l.clone())
            .collect();
        for l in lanes {
            self.completed_lane(&l, ok, now);
        }
    }

    /// One lane finished. Failure doubles its interval (capped); success resets it.
    /// `AuthRequired` from a Cloud lane pauses every Cloud lane until [`resume_cloud`].
    ///
    /// [`resume_cloud`]: Self::resume_cloud
    pub fn completed_lane(&mut self, l: &Lane, ok: Result<(), &ChctlError>, now: AppTime) {
        let Some(s) = self.lanes.get_mut(l) else {
            return; // unwatched while in flight
        };
        s.in_flight = false;
        s.last = Some(now);
        if s.boost_until.is_some_and(|u| now < u) {
            s.boost_runs = s.boost_runs.saturating_add(1);
        }
        match ok {
            Ok(()) => {
                s.failures = 0;
                s.docker_down = false;
            }
            Err(e) => {
                s.failures = s.failures.saturating_add(1);
                s.docker_down =
                    l.engine == Some(Engine::Postgres) && e.code() == Some(DOCKER_UNAVAILABLE);
                if l.kind.is_cloud() && matches!(e, ChctlError::AuthRequired { .. }) {
                    self.cloud_paused = true;
                }
            }
        }
    }

    /// Makes `k` due now, whatever its backoff.
    pub fn refresh_now(&mut self, k: &RefreshKind) {
        for (_, s) in self.lanes.iter_mut().filter(|(l, _)| &l.kind == k) {
            s.forced = true;
        }
    }

    pub fn cloud_paused(&self) -> bool {
        self.cloud_paused
    }

    /// Ends the `AuthRequired` pause (WB-016 calls it after login); every Cloud lane is due.
    pub fn resume_cloud(&mut self) {
        self.cloud_paused = false;
        for (_, s) in self.lanes.iter_mut().filter(|(l, _)| l.kind.is_cloud()) {
            s.forced = true;
            s.failures = 0;
        }
    }

    /// The earliest time a lane is due (never before `now`), for `Tx::wake_after`. `None` when
    /// hidden or nothing can come due.
    pub fn next_wake(&self, now: AppTime) -> Option<AppTime> {
        self.lanes
            .iter()
            .filter_map(|(l, s)| self.due_at(l, s, now))
            .map(|t| t.max(now))
            .reduce(f64::min)
    }

    /// The interval after the lane's last completion, as of `now`.
    pub fn interval(&self, l: &Lane, now: AppTime) -> Option<f64> {
        self.lanes.get(l).map(|s| self.interval_of(l, s, now))
    }

    fn due_at(&self, l: &Lane, s: &LaneState, now: AppTime) -> Option<AppTime> {
        if self.visibility == Visibility::Hidden
            || s.in_flight
            || (l.kind.is_cloud() && (self.cloud_paused || self.cloud_dormant(now)))
        {
            return None;
        }
        match s.last {
            Some(last) if !s.forced => Some(last + self.interval_of(l, s, now)),
            _ => Some(f64::NEG_INFINITY),
        }
    }

    fn interval_of(&self, l: &Lane, s: &LaneState, now: AppTime) -> f64 {
        let c = &self.cadence;
        let focused = self.visibility == Visibility::Focused;
        let (base, cap) = if l.kind.is_cloud() {
            let base = match (self.intervals.get(&l.kind), focused) {
                (Some(&secs), true) => secs,
                (Some(&secs), false) => secs.max(c.cloud_unfocused),
                (None, true) => c.cloud,
                (None, false) => c.cloud_unfocused,
            };
            (base, c.cloud_backoff_cap)
        } else {
            let base = match (&l.kind, focused) {
                (RefreshKind::LocalGlobal, true) => c.global,
                (RefreshKind::LocalGlobal, false) => c.global_unfocused,
                (_, true) => c.local,
                (_, false) => c.local_unfocused,
            };
            let cap = if s.docker_down {
                DOCKER_BACKOFF_CAP
            } else {
                c.local_backoff_cap
            };
            (base, cap)
        };
        if s.failures > 0 {
            let exp = i32::try_from(s.failures.min(30)).unwrap_or(30);
            return (base * 2f64.powi(exp)).min(cap.max(base));
        }
        if s.boost_until.is_some_and(|u| now < u) {
            let exp = i32::try_from(s.boost_runs.min(30)).unwrap_or(30);
            return (c.boost_min * BOOST_GROWTH.powi(exp)).min(c.boost_max);
        }
        base
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn project() -> RefreshKind {
        RefreshKind::LocalProject("/home/user/acme".into())
    }

    fn services() -> RefreshKind {
        RefreshKind::CloudServices { org: "o".into() }
    }

    fn lane(k: &RefreshKind, e: Option<Engine>) -> Lane {
        Lane {
            kind: k.clone(),
            engine: e,
        }
    }

    fn sched(kinds: &[RefreshKind]) -> Scheduler {
        let mut s = Scheduler::default();
        for k in kinds {
            s.watch(k.clone());
        }
        s
    }

    /// Runs everything due at `now` and completes it with `ok`.
    fn run(s: &mut Scheduler, now: AppTime, ok: Result<(), &ChctlError>) -> Vec<Lane> {
        let due = s.due_lanes(now);
        for l in &due {
            s.completed_lane(l, ok, now);
        }
        due
    }

    fn runtime(code: &str) -> ChctlError {
        ChctlError::Runtime {
            code: code.into(),
            message: String::new(),
            details: None,
            raw: serde_json::Value::Null,
        }
    }

    fn auth() -> ChctlError {
        ChctlError::AuthRequired {
            code: "auth_required".into(),
            message: String::new(),
        }
    }

    #[test]
    fn a_project_runs_two_lanes_and_everything_new_is_due() {
        let mut s = sched(&[
            project(),
            RefreshKind::LocalGlobal,
            RefreshKind::CloudOrgs,
            services(),
        ]);
        assert_eq!(s.next_wake(0.0), Some(0.0));
        assert_eq!(s.due_lanes(0.0).len(), 5);
        assert_eq!(s.kinds().len(), 4);
    }

    #[test]
    fn cadence_table() {
        let kinds = [
            project(),
            RefreshKind::LocalGlobal,
            RefreshKind::CloudOrgs,
            services(),
        ];
        for (v, local, global, cloud) in [
            (Visibility::Focused, 5.0, 15.0, 30.0),
            (Visibility::Visible, 15.0, 60.0, 90.0),
        ] {
            let mut s = sched(&kinds);
            s.set_visibility(v, 0.0);
            run(&mut s, 0.0, Ok(()));
            for k in &kinds {
                for l in k.lanes() {
                    let want = match k {
                        RefreshKind::LocalGlobal => global,
                        k if k.is_cloud() => cloud,
                        _ => local,
                    };
                    assert_eq!(s.interval(&l, 0.0), Some(want), "{v:?} {l:?}");
                }
            }
            assert_eq!(s.next_wake(0.0), Some(local));
            assert!(s.due_lanes(local - 0.01).is_empty());
            let due = s.due(local);
            assert_eq!(
                due,
                [project()],
                "the global list runs on its own, slower cadence"
            );
            for k in &due {
                s.completed(k, Ok(()), local);
            }
            assert!(s.due(global).contains(&RefreshKind::LocalGlobal));
            s.completed(&RefreshKind::LocalGlobal, Ok(()), global);
            s.completed(&project(), Ok(()), global);
            let cloud_due = s.due(cloud);
            if v == Visibility::Focused {
                assert!(
                    cloud_due.contains(&RefreshKind::CloudOrgs) && cloud_due.contains(&services())
                );
            } else {
                // Unfocused past a minute: Cloud is dormant (FU-21).
                assert!(
                    !cloud_due.iter().any(RefreshKind::is_cloud),
                    "{cloud_due:?}"
                );
            }
        }
    }

    #[test]
    fn completed_once_is_false_until_a_lane_lands() {
        let mut s = sched(&[project()]);
        let ch = lane(&project(), Some(Engine::ClickHouse));
        assert!(!s.completed_once(&ch));
        s.due_lanes(0.0);
        assert!(!s.completed_once(&ch), "in flight is not landed");
        s.completed_lane(&ch, Err(&ChctlError::Timeout), 1.0);
        assert!(s.completed_once(&ch), "a failure counts");
    }

    #[test]
    fn boost_rises_from_two_to_five_seconds() {
        let mut s = sched(&[services()]);
        run(&mut s, 0.0, Ok(()));
        s.boost(services(), 100.0);
        let l = lane(&services(), None);
        let mut t = 0.0;
        let mut gaps = Vec::new();
        for _ in 0..5 {
            let next = s.next_wake(t).unwrap();
            gaps.push(next - t);
            t = next;
            assert_eq!(run(&mut s, t, Ok(())).len(), 1);
        }
        assert_eq!(gaps, [2.0, 3.0, 4.5, 5.0, 5.0]);
        assert_eq!(s.interval(&l, 101.0), Some(30.0), "boost ends");
    }

    #[test]
    fn hidden_runs_nothing_for_ten_minutes_and_showing_runs_everything() {
        let mut s = sched(&[project(), RefreshKind::CloudOrgs]);
        run(&mut s, 0.0, Ok(()));
        s.set_visibility(Visibility::Hidden, 1.0);
        let mut t = 1.0;
        while t <= 601.0 {
            assert!(s.due_lanes(t).is_empty(), "due while hidden at {t}");
            assert_eq!(s.next_wake(t), None);
            t += 0.5;
        }
        s.set_visibility(Visibility::Visible, 601.0);
        assert_eq!(s.next_wake(601.0), Some(601.0));
        assert_eq!(s.due_lanes(601.0).len(), 3);
    }

    #[test]
    fn backoff_doubles_caps_and_resets() {
        let mut s = sched(&[project()]);
        let ch = lane(&project(), Some(Engine::ClickHouse));
        let e = ChctlError::Timeout;
        let mut gaps = Vec::new();
        for i in 0..6 {
            let t = f64::from(i) * 1000.0;
            s.refresh_now(&project());
            s.due_lanes(t);
            s.completed_lane(&ch, Err(&e), t);
            s.completed_lane(&lane(&project(), Some(Engine::Postgres)), Ok(()), t);
            gaps.push(s.interval(&ch, t).unwrap());
        }
        assert_eq!(gaps, [10.0, 20.0, 40.0, 60.0, 60.0, 60.0]);
        s.refresh_now(&project());
        run(&mut s, 9000.0, Ok(()));
        assert_eq!(s.interval(&ch, 9000.0), Some(5.0));

        let mut cloud = sched(&[services()]);
        let l = lane(&services(), None);
        for i in 0..5 {
            cloud.refresh_now(&services());
            run(&mut cloud, f64::from(i), Err(&ChctlError::Timeout));
        }
        assert_eq!(cloud.interval(&l, 5.0), Some(300.0));
    }

    #[test]
    fn docker_unavailable_caps_postgres_at_thirty_and_leaves_clickhouse_alone() {
        let mut s = sched(&[project()]);
        let ch = lane(&project(), Some(Engine::ClickHouse));
        let pg = lane(&project(), Some(Engine::Postgres));
        let docker = runtime(DOCKER_UNAVAILABLE);
        for i in 0..5 {
            let t = f64::from(i) * 100.0;
            s.refresh_now(&project());
            s.due_lanes(t);
            s.completed_lane(&ch, Ok(()), t);
            s.completed_lane(&pg, Err(&docker), t);
        }
        assert_eq!(s.interval(&pg, 400.0), Some(30.0));
        assert_eq!(s.interval(&ch, 400.0), Some(5.0));
    }

    #[test]
    fn auth_required_pauses_cloud_until_resumed() {
        let mut s = sched(&[project(), RefreshKind::CloudOrgs, services()]);
        let a = auth();
        let due = s.due_lanes(0.0);
        for l in &due {
            let r = if l.kind.is_cloud() { Err(&a) } else { Ok(()) };
            s.completed_lane(l, r, 0.0);
        }
        assert!(s.cloud_paused());
        for t in [30.0, 300.0, 3000.0] {
            s.refresh_now(&RefreshKind::CloudOrgs);
            assert!(
                s.due(t).iter().all(|k| !k.is_cloud()),
                "cloud due while paused"
            );
            s.completed(&project(), Ok(()), t);
        }
        s.resume_cloud();
        let due = s.due(3000.0);
        assert!(due.contains(&RefreshKind::CloudOrgs) && due.contains(&services()));
    }

    #[test]
    fn never_in_flight_twice() {
        let mut s = sched(&[project()]);
        assert_eq!(s.due_lanes(0.0).len(), 2);
        s.refresh_now(&project());
        assert!(s.due_lanes(100.0).is_empty());
        assert_eq!(s.next_wake(100.0), None);
        s.completed(&project(), Ok(()), 100.0);
        // The refresh asked for while in flight runs once it lands, then the cadence resumes.
        assert_eq!(s.next_wake(100.0), Some(100.0));
        assert_eq!(s.due_lanes(100.0).len(), 2);
        s.completed(&project(), Ok(()), 100.0);
        assert_eq!(s.next_wake(100.0), Some(105.0));
    }

    #[test]
    fn refresh_now_skips_backoff_and_unwatch_forgets() {
        let mut s = sched(&[services()]);
        run(&mut s, 0.0, Err(&ChctlError::Timeout));
        assert!(s.due_lanes(1.0).is_empty());
        s.refresh_now(&services());
        assert_eq!(s.due_lanes(1.0).len(), 1);
        s.unwatch(&services());
        s.completed(&services(), Ok(()), 2.0);
        assert!(!s.is_watched(&services()));
        assert_eq!(s.next_wake(2.0), None);
    }

    #[test]
    fn an_interval_override_replaces_the_cloud_cadence() {
        let orgs = RefreshKind::CloudOrgs;
        let mut s = Scheduler::default();
        s.set_interval(orgs.clone(), 600.0);
        s.watch(orgs.clone());
        s.watch(services());
        assert_eq!(s.due(0.0).len(), 2);
        s.completed(&orgs, Ok(()), 0.0);
        s.completed(&services(), Ok(()), 0.0);
        assert_eq!(s.due(30.0), [services()], "services keep 30 s");
        assert!(s.due(599.0).is_empty());
        assert_eq!(s.due(600.0), std::slice::from_ref(&orgs));
        s.completed(&orgs, Ok(()), 600.0);
        s.set_visibility(Visibility::Visible, 600.0);
        assert_eq!(s.interval(&lane(&orgs, None), 600.0), Some(600.0));
        // A failure still backs off, capped at the override.
        s.set_visibility(Visibility::Focused, 1200.0);
        assert!(s.due(1200.0).contains(&orgs));
        let e = ChctlError::Timeout;
        s.completed(&orgs, Err(&e), 1200.0);
        assert_eq!(s.interval(&lane(&orgs, None), 1200.0), Some(600.0));
    }

    #[test]
    fn an_unfocused_minute_stops_cloud_and_focus_refreshes_the_org_lists_once() {
        let orgs = RefreshKind::CloudOrgs;
        let pg = RefreshKind::CloudPostgres { org: "o".into() };
        let mut s = sched(&[project(), orgs.clone(), services(), pg.clone()]);
        s.set_interval(orgs.clone(), 600.0);
        run(&mut s, 0.0, Ok(()));
        s.set_visibility(Visibility::Visible, 10.0);
        assert!(!s.cloud_dormant(70.0), "a minute is allowed");
        assert!(s.cloud_dormant(70.5));
        // Five unfocused minutes: local keeps its 15 s, Cloud runs nothing.
        let mut cloud = 0;
        let mut t = 10.0;
        while t <= 310.0 {
            for l in run(&mut s, t, Ok(())) {
                cloud += usize::from(l.kind.is_cloud());
            }
            t += 1.0;
        }
        assert_eq!(
            cloud, 0,
            "no Cloud call while unfocused (90 s unfocused cadence)"
        );
        assert!(s.background_paused());
        s.set_visibility(Visibility::Focused, 311.0);
        assert!(!s.background_paused());
        let due: Vec<RefreshKind> = s.due(311.0);
        assert!(due.contains(&services()) && due.contains(&pg), "{due:?}");
        assert!(!due.contains(&orgs), "the org list keeps its own cadence");
    }

    #[test]
    fn hidden_is_dormant_at_once() {
        let mut s = sched(&[services()]);
        run(&mut s, 0.0, Ok(()));
        s.set_visibility(Visibility::Hidden, 1.0);
        assert!(s.cloud_dormant(1.0));
        s.set_visibility(Visibility::Focused, 2.0);
        assert!(!s.cloud_dormant(2.0));
    }
}
