//! The command log scenes (WB-008), all on `fixtures/scenarios/m0-demo.toml`, the M0 demo "the
//! command log filling as fixtures refresh":
//!
//! - `commandlog-empty`: the tab before the first refresh lands.
//! - `commandlog-populated`: 30 records — the inventory refreshing every 5 s, the demo job's
//!   `service start` and polls, a failed `local clickhouse start dev` (`startup_exit`, from
//!   `jobs.toml`), a cancelled stop, an API-key login whose secret is the sentinel (shown
//!   `<redacted>`) and a command still running — with the failure selected in the inspector.
//! - `commandlog-filtered-failed`: the same log filtered to Failed.
//! - `commandlog-previous-session`: last session's records read back from `commands.jsonl`
//!   under a divider, then this session's.
//!
//! Records are pinned to fixed times and durations (`CommandLog::restamp`), so the snapshot
//! and the tree are the same on every run.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use uuid::Uuid;
use wb_chctl::fake::{Scenario, scenarios_dir};
use wb_chctl::{CommandRecord, CommandSink, CommandTracker, FakeChctl, Invocation, Outcome};
use wb_core::command_log::{CAPACITY, CommandLog, LogFilter};
use wb_core::persist::{JsonlFile, MemoryStore, RawStore, append_json};

use super::{land, open_dock, refilter, select};
use crate::features::jobs;
use crate::services;
use crate::state::AppState;

const PROJECT: &str = "/fixture/acme";
/// The sentinel the fixtures guard (WB-048) looks for: it must never show.
const SENTINEL: &str = "wb-sentinel-secret";
/// How many records the populated scene shows.
pub const POPULATED: usize = 30;

/// 2026-11-06T12:04:00Z, the first record's start.
fn base() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_793_966_640)
}

fn dock(s: &mut AppState) {
    open_dock(s);
    s.shell.dock.height = 340.0;
}

fn prime(s: &mut AppState) {
    if let Err(e) = services::prime(s, "m0-demo.toml", PROJECT) {
        s.services.error = Some(e.to_string());
    }
}

/// No commands yet: the tab as it is before the first refresh lands. The scene's log is a new
/// one, so the m0-demo refresh primed for the inventory doesn't show.
pub fn empty(s: &mut AppState) {
    prime(s);
    s.commandlog.log = CommandLog::new(None, CAPACITY);
    dock(s);
}

/// The log filling as m0-demo refreshes, with one of each ending; the failure selected.
pub fn populated(s: &mut AppState) {
    prime(s);
    fill(s);
    dock(s);
    land(s);
    let failed = s.commandlog.shown().find(|r| is_failed(r)).map(|r| r.id);
    if let Some(id) = failed {
        select(s, id);
        s.shell.inspector.set_open(true);
        s.shell.sync();
    }
}

/// The populated log, filtered to Failed.
pub fn filtered_failed(s: &mut AppState) {
    prime(s);
    fill(s);
    dock(s);
    land(s);
    s.commandlog.kind = LogFilter::Failed;
    refilter(s);
}

/// Last session's records under "Previous session", then this session's refresh.
pub fn previous_session(s: &mut AppState) {
    let store: Arc<dyn RawStore> = Arc::new(MemoryStore::default());
    for (i, (args, outcome, ms)) in [
        (
            &["local", "clickhouse", "start", "default", "--json"][..],
            Outcome::Ok,
            2_100,
        ),
        (
            &["local", "clickhouse", "list", "--json"][..],
            Outcome::Ok,
            40,
        ),
        (
            &["local", "clickhouse", "stop", "dev", "--json"][..],
            Outcome::Ok,
            600,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let id = i as u64 + 1;
        let mut inv = Invocation::new(args.iter().copied()).cwd(PROJECT);
        if args[2] != "list" {
            inv = inv.mutating();
        }
        let r = CommandRecord {
            outcome,
            duration_ms: Some(ms),
            // The day before, in the morning: earlier by date and by clock (FU-17).
            started_at: base() - Duration::from_secs(86_400 + 3 * 3_600 - 60 * id),
            ..CommandRecord::for_invocation(
                id,
                Uuid::from_u128(u128::from(id)),
                &inv,
                "app:workbench",
            )
        };
        append_json(&*store, &JsonlFile::Commands, &r);
    }
    s.commandlog.log.attach_store(store);
    s.commandlog
        .log
        .load_previous(wb_core::command_log::PREVIOUS);
    prime(s);
    let previous = s.commandlog.log.previous_len();
    s.commandlog.log.restamp(|i, r| {
        if i >= previous {
            pin(i - previous, r);
        }
    });
    dock(s);
    land(s);
    // Scrolled to the top, where the divider is (as after scrolling up).
    s.commandlog.follow = false;
}

fn is_failed(r: &CommandRecord) -> bool {
    matches!(r.outcome, Outcome::Failed { .. })
}

/// Fills the log to [`POPULATED`] records: refreshes, the demo job, then one of each ending.
fn fill(s: &mut AppState) {
    let sink = services::sink(s);
    let log = s.commandlog.log.clone();
    // The demo job's `cloud service start` and its first polls, on the jobs driver (no toasts).
    s.jobs.runner.start(jobs::demo_spec(None));
    let mut now = 0.0;
    // Refreshes add several records a tick; stop with room for the endings below.
    while log.len() < POPULATED - 12 {
        now += 5.0;
        if let Some(mut d) = s.services.jobs_driver.take() {
            s.inventory.tick(now, d.as_mut());
            s.jobs.runner.tick(now, SystemTime::now(), d.as_mut());
            s.services.jobs_driver = Some(d);
        } else {
            break;
        }
    }
    // A failed start, from the jobs scenario (exit 1, `startup_exit`).
    if let Ok(sc) = Scenario::load(&scenarios_dir().join("jobs.toml")) {
        let fake = FakeChctl::new(sc, sink.clone());
        let inv = Invocation::new(["local", "clickhouse", "start", "dev", "--json"])
            .cwd(PROJECT)
            .mutating()
            .label("Start dev");
        let _ = fake.respond_now(&inv);
    }
    hand_made(
        &sink,
        9_001,
        Invocation::new(["local", "clickhouse", "stop", "dev", "--json"])
            .cwd(PROJECT)
            .mutating()
            .label("Stop dev"),
        None,
    );
    hand_made(
        &sink,
        9_002,
        Invocation::new([
            "cloud",
            "auth",
            "login",
            "--api-key",
            SENTINEL,
            "--api-secret",
            SENTINEL,
        ])
        .mutating()
        .label("Sign in with an API key"),
        Some(Outcome::Ok),
    );
    let refresh = Invocation::new(["local", "clickhouse", "list", "--json"]).cwd(PROJECT);
    while log.len() < POPULATED - 1 {
        hand_made(
            &sink,
            9_100 + log.len() as u64,
            refresh.clone(),
            Some(Outcome::Ok),
        );
    }
    // Still running: `local list --remote` (it reads the network).
    let r = CommandRecord {
        outcome: Outcome::Running,
        ..CommandRecord::for_invocation(
            9_003,
            Uuid::from_u128(9_003),
            &Invocation::new(["local", "list", "--remote", "--json"]).cwd(PROJECT),
            "app:workbench",
        )
    };
    sink.record(&r);
    log.restamp(pin);
}

/// A record driven through queue → start → `end` (`None`: dropped, so `Cancelled`).
fn hand_made(sink: &Arc<dyn CommandSink>, id: u64, inv: Invocation, end: Option<Outcome>) {
    let r =
        CommandRecord::for_invocation(id, Uuid::from_u128(u128::from(id)), &inv, "app:workbench");
    let mut t = CommandTracker::queued(sink.clone(), r);
    t.running();
    match end {
        Some(o) => {
            t.finish(o);
        }
        None => drop(t),
    }
}

/// Fixed start times (two seconds apart) and durations by command, for stable snapshots.
fn pin(i: usize, r: &mut CommandRecord) {
    r.started_at = base() + Duration::from_secs(2 * i as u64);
    if r.outcome.is_finished() {
        let a: Vec<&str> = r.args.iter().map(String::as_str).collect();
        let ms = match a.as_slice() {
            ["local", "clickhouse", "list", "--global", ..] => 820,
            ["local", "clickhouse", "list", ..] => 40,
            ["local", "postgres", ..] => 65,
            ["local", "clickhouse", "start", ..] => 1_240,
            ["local", "clickhouse", "stop", ..] => 310,
            ["cloud", "auth", ..] => 180,
            ["cloud", "service", "start", ..] => 410,
            ["cloud", ..] => 290,
            _ => 30,
        };
        r.duration_ms = Some(ms);
    }
}
