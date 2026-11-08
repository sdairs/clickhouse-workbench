//! FU-20: the Cloud request budget under load, in `rune::Runtime` on `cloud-scale.toml` (9
//! organizations, 150 services) with real async work on a virtual budget clock. A counting
//! `Chctl` sits between the budget and the fake, so the tests see every spawn and its token.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Runtime};
use wb_chctl::Outcome;
use wb_chctl::fake::{Scenario, scenarios_dir};
use wb_core::TargetId;
use wb_core::budget::{Counting, ManualClock, Spawned, max_in_window};

use super::*;
use crate::features::query::state::RunMode;

/// A coarse step: 4 frames a virtual second (debug frames over 150 services cost ~0.1 s, so
/// long idle stretches step coarser; the bucket's arithmetic is continuous either way).
const DT: f64 = 0.25;
const ORGS: usize = 9;
const ORG_1: &str = "00000000-0000-4000-8a00-000000000001";
/// `svc-1-01`: running, ClickPipes, no saved password (Query API).
const SVC_1_01: &str = "00000000-0000-4000-8b01-000000000001";

struct Load {
    rt: Runtime<AppState>,
    clock: Arc<ManualClock>,
    counting: Arc<Counting>,
    fake: Arc<FakeChctl>,
    t: f64,
}

impl Load {
    fn new() -> Self {
        let mut s = AppState::default();
        let clock = ManualClock::new(0.0);
        s.services.budget = Arc::new(SharedBudget::with_clock(
            BudgetConfig::default(),
            clock.clone(),
        ));
        let sc = Scenario::load(&scenarios_dir().join("cloud-scale.toml")).expect("scenario");
        let fake = Arc::new(FakeChctl::new(sc, sink(&s)));
        let counting = Counting::new(fake.clone());
        let workers = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let handle = workers.handle().clone();
        s.services.set_runtime(workers);
        crate::features::projects::use_fake_fs(&mut s);
        attach_chctl(&mut s, handle, counting.clone());
        s.services.fake = Some(fake.clone());
        s.completion.enabled = false;
        start_watching(&mut s);
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
        rt.on_key = Some(crate::shell::on_key);
        rt.poll = Some(crate::shell::poll);
        rt.frame(0.0);
        Self {
            rt,
            clock,
            counting,
            fake,
            t: 0.0,
        }
    }

    /// Lets worker tasks catch up with the virtual clock.
    fn settle(&mut self) {
        self.rt.state.services.budget.tick();
        std::thread::sleep(Duration::from_millis(1));
        self.rt.frame(0.0);
    }

    /// `secs` of virtual time, the budget clock in step with the app's.
    fn advance(&mut self, secs: f64) {
        self.advance_by(secs, DT);
    }

    /// [`Load::advance`] in steps of `dt` (coarse for long idle stretches).
    fn advance_by(&mut self, secs: f64, dt: f64) {
        let steps = (secs / dt).round() as usize;
        for _ in 0..steps {
            self.t += dt;
            self.clock.set(self.t);
            self.rt.state.services.budget.tick();
            self.rt.frame(dt);
            self.rt.state.services.budget.tick();
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    fn cloud(&self) -> Vec<Spawned> {
        self.counting
            .spawned()
            .into_iter()
            .filter(Spawned::is_cloud)
            .collect()
    }

    /// Cloud spawns granted in `[from, to)`.
    fn granted_in(&self, from: f64, to: f64) -> Vec<Spawned> {
        self.cloud()
            .into_iter()
            .filter(|s| {
                s.ticket
                    .is_some_and(|t| t.granted_at >= from && t.granted_at < to)
            })
            .collect()
    }

    /// Expands every organization in the sidebar (FU-21 fetches and polls only expanded ones):
    /// the worst case a person can make, every org's lists due at once.
    fn expand_all(&mut self) {
        self.rt.update(|s, _| {
            let orgs: Vec<String> = s.inventory.orgs.iter().map(|o| o.id.clone()).collect();
            for org in orgs {
                if !s.inventory.is_expanded(&org) {
                    crate::features::cloud_services::toggle_expanded(s, &org);
                }
            }
        });
        self.rt.frame(0.0);
        self.settle();
    }

    /// Every Cloud list again, as a background burst: services and Postgres per organization.
    fn refresh_all(&mut self) {
        self.rt.update(|s, _| {
            let orgs: Vec<String> = s.inventory.orgs.iter().map(|o| o.id.clone()).collect();
            for org in orgs {
                let sched = &mut s.inventory.scheduler;
                sched.refresh_now(&RefreshKind::CloudServices { org: org.clone() });
                sched.refresh_now(&RefreshKind::CloudPostgres { org });
            }
        });
        self.rt.frame(0.0);
        self.settle();
    }
}

/// D-18's bound: no rolling 10 s window holds more than burst + 10 × rate Cloud spawns.
const BOUND: usize = 8 + 20;

fn assert_bounded(l: &Load, phase: &str) {
    let cloud = l.cloud();
    let unbudgeted = l.counting.unbudgeted();
    assert!(unbudgeted.is_empty(), "{phase}: unbudgeted {unbudgeted:?}");
    let most = max_in_window(&cloud, 10.0);
    assert!(
        most <= BOUND,
        "{phase}: {most} Cloud spawns in 10 s (of {})",
        cloud.len()
    );
}

#[test]
fn cloud_scale_stays_inside_the_budget() {
    let mut l = Load::new();

    // Startup: org list, then only the active org's services and Postgres (FU-21).
    l.advance(20.0);
    assert_bounded(&l, "startup");
    assert_eq!(l.rt.state.inventory.orgs.len(), ORGS);
    let services = |l: &Load| {
        l.rt.state
            .inventory
            .store
            .iter()
            .filter(|t| matches!(t.id, TargetId::CloudService { .. }))
            .count()
    };
    assert!(services(&l) < 150, "collapsed organizations stay unfetched");

    // A person expands every organization: all nine orgs' lists come due together.
    l.expand_all();
    l.advance(20.0);
    assert_bounded(&l, "expand all");
    assert_eq!(services(&l), 150, "every organization's services landed");

    // Five virtual minutes idle: the 30 s Cloud polls.
    l.advance_by(300.0, 2.0);
    assert_bounded(&l, "idle");

    // The Map fans out over 150 services; then Lineage on one.
    l.rt.update(|s, _| {
        crate::features::map::open(s);
    });
    l.advance_by(60.0, 1.0);
    assert_bounded(&l, "map");
    l.rt.update(|s, _| {
        let svc = TargetId::CloudService {
            org: ORG_1.into(),
            id: SVC_1_01.into(),
        };
        crate::features::lineage::open_at(s, svc, None, None);
    });
    l.advance(30.0);
    assert_bounded(&l, "lineage");

    // ClickHouse Cloud answers 429 for 30 s while a burst is due.
    let from = l.t;
    l.fake.set_flag("limited");
    l.refresh_all();
    l.advance(30.0);
    let limited = l.granted_in(from, l.t);
    assert!(!limited.is_empty(), "the burst reached Cloud");
    let at: Vec<f64> = limited
        .iter()
        .map(|s| s.ticket.unwrap().granted_at)
        .collect();
    // The burst's first tokens went out together, before any 429 came back. After the first 429
    // nothing is spawned until its pause ends: one probe per pause.
    let burst = at.iter().filter(|t| **t == at[0]).count();
    assert!(burst <= 8, "{at:?}");
    let after: Vec<f64> = at[burst - 1..].to_vec();
    assert!(
        after.windows(2).all(|w| w[1] - w[0] >= 4.5),
        "spawns during the pause: {at:?}"
    );
    assert!(after.len() <= 4, "{at:?}");
    assert!(l.rt.state.services.budget_state().is_paused());
    let shown = l.rt.state.services.budget_retry_in();
    assert!(shown.is_some_and(|s| s >= 1), "{shown:?}");
    // The log counts each 429 once: at most one rate-limited record per spawn, none for the
    // queue. (A read granted at `from` on a loaded run can reach the fake before the flag does and
    // succeed, so this is a bound, not an equality.)
    let limited_records = l
        .rt
        .state
        .commandlog
        .log
        .records()
        .iter()
        .filter(
            |r| matches!(&r.outcome, Outcome::Failed { code: Some(c), .. } if c == "rate_limited"),
        )
        .count();
    assert!(limited_records >= 1, "no rate-limited record");
    assert!(
        limited_records <= limited.len(),
        "{limited_records} rate-limited records for {} spawns",
        limited.len()
    );

    // The limit lifts: the queue drains, still inside the bound, and nothing failed for it.
    l.fake.clear_flag("limited");
    l.advance_by(150.0, 1.0);
    assert!(!l.rt.state.services.budget_state().is_paused());
    assert_eq!(l.rt.state.services.budget_state().queued(), 0);
    assert_bounded(&l, "after the pause");
}

#[test]
fn a_persons_run_goes_before_queued_background_reads() {
    let mut l = Load::new();
    l.advance(20.0);
    l.expand_all();
    l.advance(20.0);
    let svc = TargetId::CloudService {
        org: ORG_1.into(),
        id: SVC_1_01.into(),
    };
    let tab = {
        let s = &mut l.rt.state;
        let id = crate::features::query::new_tab(s);
        crate::features::query::target_chip::set_target(s, id, svc);
        let t = s.query.tab_mut(id);
        t.set_text("SELECT 1");
        t.edit.focused = false;
        id
    };
    l.rt.frame(0.0);
    // A full bucket again, then a background burst bigger than it.
    l.advance(10.0);
    let before = l.cloud().len();
    l.refresh_all();
    let queued = l.rt.state.services.budget_state().queued();
    assert!(queued >= 2 * ORGS - 8, "the burst queued: {queued}");
    assert!(l.rt.update_if(|s, tx| crate::features::query::run::start(
        s,
        tab,
        RunMode::Current,
        tx
    )));
    l.settle();
    l.advance(10.0);
    let after: Vec<Spawned> = l.cloud().into_iter().skip(before).collect();
    let first_query = after
        .iter()
        .position(|s| {
            s.args
                .starts_with(&["cloud".into(), "service".into(), "query".into()])
        })
        .expect("the Run spawned");
    // Only the burst's first tokens went before it: the queued background reads wait.
    assert!(
        first_query <= 8,
        "the Run waited behind the background reads: {after:?}"
    );
    let run_at = after[first_query].ticket.unwrap().granted_at;
    let later_background = after[first_query + 1..]
        .iter()
        .filter(|s| s.ticket.unwrap().granted_at >= run_at)
        .count();
    assert!(later_background >= queued - 1, "{after:?}");
}

/// The real runner as `attach_runner` builds it (over WB-004's stub binary): Cloud calls through
/// `Services::chctl` carry a token, and the runner underneath refuses any that don't.
#[test]
fn the_windows_runner_spawns_cloud_calls_only_with_a_token() {
    let mut s = AppState::default();
    let workers = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let h = workers.handle().clone();
    s.services.set_runtime(workers);
    let stub =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../wb-chctl/tests/bin/stub-chctl");
    let located = Located {
        bin: stub,
        version: wb_chctl::MIN_VERSION,
    };
    attach_runner(&mut s, located.clone(), RunnerConfig::default());
    let chctl = s.services.chctl.clone().expect("attached");
    let inv =
        || wb_chctl::Invocation::new(["cloud", "org", "list", "--json"]).env("STUB_STDOUT", "[]");
    let out = h.block_on(chctl.run(inv())).expect("budgeted run");
    assert_eq!(out.record.queued_ms, Some(0), "the call carried a token");
    // The same runner config, driven directly: refused, nothing spawned.
    let cfg = RunnerConfig {
        require_budget: true,
        ..RunnerConfig::default()
    };
    let raw = ChctlRunner::new(located, cfg, sink(&s));
    match h.block_on(raw.run(inv())) {
        Err(wb_chctl::ChctlError::Spawn(e)) => {
            assert_eq!(e.to_string(), wb_chctl::runner::UNBUDGETED);
        }
        other => panic!("{other:?}"),
    }
}

/// The `cloud-rate-limited` scene: the chip and its popover say it once, and Retry now ends the
/// pause.
#[test]
fn the_chip_shows_the_pause_and_retry_now_ends_it() {
    let mut s = AppState::default();
    scene_rate_limited(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    let text = |rt: &Runtime<AppState>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.text.or(e.label))
            .unwrap_or_default()
    };
    assert!(text(&rt, "cloud_auth/chip").contains("Cloud · rate-limited"));
    assert_eq!(
        text(&rt, "cloud_auth/popover/rate-limited/text"),
        "Cloud API rate-limited · retrying in 40 s"
    );
    let (x, y) = rt.find("cloud_auth/popover/retry-now").expect("Retry now");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.services.budget_state().is_paused());
    assert!(rt.find("cloud_auth/popover/rate-limited").is_none());
    assert!(!text(&rt, "cloud_auth/chip").contains("rate-limited"));
}
