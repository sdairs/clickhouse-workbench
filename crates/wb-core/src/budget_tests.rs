#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use wb_chctl::fake::Scenario;
use wb_chctl::{Chctl, FakeChctl, Invocation, Secret, VecSink};

use super::*;

fn ids(g: &[Grant]) -> Vec<u64> {
    g.iter().map(|g| g.id).collect()
}

fn full(b: &mut CloudBudget, lane: Lane, n: usize, now: f64) -> Vec<u64> {
    (0..n).map(|_| b.enqueue(lane, now)).collect()
}

#[test]
fn burst_then_the_steady_rate() {
    let mut b = CloudBudget::new(BudgetConfig::default(), 0.0);
    full(&mut b, Lane::Background, 20, 0.0);
    assert_eq!(b.grant(0.0).len(), 8, "the burst");
    assert!(b.grant(0.4).is_empty(), "less than one token refilled");
    let one = b.grant(0.5);
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].ticket.queued_ms, 500);
    assert_eq!(one[0].ticket.granted_at, 0.5);
    assert_eq!(b.next_due(0.5), Some(1.0));
    // Ten seconds idle refill only up to the burst.
    assert_eq!(b.grant(10.5).len(), 8);
    assert_eq!(b.state(10.5), BudgetState::Open { queued: 3 });
    // Steady: two a second.
    let mut n = 0;
    let mut t = 10.5;
    while t < 12.0 {
        t += 0.25;
        n += b.grant(t).len();
    }
    assert_eq!(n, 3);
    assert_eq!(b.next_due(12.0), None, "nothing waits");
}

#[test]
fn writes_then_people_then_background() {
    let mut b = CloudBudget::new(BudgetConfig::default(), 0.0);
    full(&mut b, Lane::Background, 8, 0.0);
    b.grant(0.0);
    let bg = full(&mut b, Lane::Background, 2, 0.0);
    let person = b.enqueue(Lane::Person, 0.1);
    let write = b.enqueue(Lane::Mutating, 0.2);
    assert_eq!(ids(&b.grant(0.5)), [write]);
    assert_eq!(ids(&b.grant(1.0)), [person]);
    assert_eq!(ids(&b.grant(2.0)), bg);
    // A person merging with a background read lifts it.
    full(&mut b, Lane::Background, 1, 2.0);
    let late = b.enqueue(Lane::Background, 2.0);
    b.promote(late, Lane::Person);
    assert_eq!(ids(&b.grant(2.5)), [late]);
}

#[test]
fn a_429_pauses_every_lane_and_honours_retry_after() {
    let mut b = CloudBudget::new(BudgetConfig::default(), 0.0);
    let first = b.enqueue(Lane::Background, 0.0);
    b.grant(0.0);
    full(&mut b, Lane::Background, 3, 0.0);
    let write = b.enqueue(Lane::Mutating, 0.0);
    // `first` was in the air; the rest waited for the bucket only because of the pause.
    let until = b.rate_limited(first, Some(40.0), 0.0);
    assert_eq!(until, 40.0);
    assert_eq!(
        b.state(1.0),
        BudgetState::Paused {
            until: 40.0,
            queued: 4
        }
    );
    assert_eq!(b.state(1.0).retry_in_secs(1.0), Some(39));
    for t in [0.0, 10.0, 39.9] {
        assert!(b.grant(t).is_empty(), "nothing during the pause ({t})");
    }
    assert_eq!(b.next_due(5.0), Some(40.0));
    // After the pause one call probes, writes first; the rest wait for its answer.
    let probe = b.grant(41.0);
    assert_eq!(ids(&probe), [write]);
    assert!(b.grant(45.0).is_empty(), "the probe's answer is not in yet");
    assert_eq!(b.next_due(45.0), None);
    b.landed(write);
    assert_eq!(b.grant(45.0).len(), 3, "a success lets the queue go");
    assert_eq!(b.failures(), 0);
}

#[test]
fn backoff_doubles_to_two_minutes_and_resets_after_a_success() {
    let mut b = CloudBudget::new(BudgetConfig::default(), 0.0);
    let mut now = 0.0;
    let mut delays = Vec::new();
    for _ in 0..8 {
        let id = b.enqueue(Lane::Background, now);
        // Wait out any pause, then the probe goes.
        let mut g = b.grant(now);
        while g.is_empty() {
            now = b.next_due(now).unwrap();
            g = b.grant(now);
        }
        assert_eq!(ids(&g), [id]);
        let until = b.rate_limited(id, None, now);
        delays.push(until - now);
        now = until;
    }
    let expected = [5.0, 10.0, 20.0, 40.0, 80.0, 120.0, 120.0, 120.0];
    for (d, e) in delays.iter().zip(expected) {
        assert!(
            *d >= e * 0.9 - 1e-9 && *d <= (e * 1.1).min(BACKOFF_MAX) + 1e-9,
            "{delays:?}"
        );
    }
    assert!(delays.windows(2).take(5).all(|w| w[1] > w[0]), "{delays:?}");
    // A success resets: the next 429 starts at 5 s again.
    let id = b.enqueue(Lane::Person, now);
    while b.grant(now).is_empty() {
        now = b.next_due(now).unwrap();
    }
    b.landed(id);
    let id = b.enqueue(Lane::Person, now);
    while b.grant(now).is_empty() {
        now = b.next_due(now).unwrap();
    }
    let d = b.rate_limited(id, None, now) - now;
    assert!((4.5..=5.5).contains(&d), "{d}");
}

#[test]
fn several_429s_in_one_pause_grow_the_backoff_once() {
    let mut b = CloudBudget::new(BudgetConfig::default(), 0.0);
    let a = full(&mut b, Lane::Background, 3, 0.0);
    b.grant(0.0);
    b.rate_limited(a[0], None, 0.0);
    b.rate_limited(a[1], None, 0.1);
    b.rate_limited(a[2], None, 0.2);
    assert_eq!(b.failures(), 1);
}

#[test]
fn retry_now_ends_the_pause_with_a_probe() {
    let mut b = CloudBudget::new(BudgetConfig::default(), 0.0);
    let a = b.enqueue(Lane::Background, 0.0);
    b.grant(0.0);
    b.rate_limited(a, Some(60.0), 0.0);
    full(&mut b, Lane::Background, 2, 1.0);
    b.retry_now(2.0);
    assert!(!b.state(2.0).is_paused());
    assert_eq!(b.grant(2.0).len(), 1, "one probe at once");
}

#[test]
fn settings_are_read_and_clamped() {
    let t = |s: &str| BudgetConfig::from_settings(&toml::from_str(s).unwrap());
    assert_eq!(t(""), BudgetConfig::default());
    assert_eq!(
        t("[cloud]\nburst = 4\nrate = 1"),
        BudgetConfig {
            burst: 4,
            per_second: 1.0
        }
    );
    assert_eq!(
        t("[cloud]\nburst = 1000\nrate = 0.0001"),
        BudgetConfig {
            burst: BURST_RANGE.1,
            per_second: RATE_RANGE.0
        }
    );
    assert_eq!(
        t("[cloud]\nburst = -3\nrate = \"fast\"").burst,
        BURST_RANGE.0
    );
    assert_eq!(t("cloud = 3"), BudgetConfig::default());
}

fn runtime_err(stderr: &str) -> ChctlError {
    wb_chctl::error::map_exit(Some(1), stderr).unwrap_err()
}

#[test]
fn rate_limits_are_recognised_by_code_or_status() {
    let plain = runtime_err(r#"{"error":{"code":"rate_limited","message":"slow down"}}"#);
    assert_eq!(rate_limit_of(&plain), Some(None));
    let after =
        runtime_err(r#"{"error":{"code":"rate_limited","message":"m","retry_after":"40"}}"#);
    assert_eq!(rate_limit_of(&after), Some(Some(40.0)));
    let status = runtime_err(r#"{"error":{"code":"http_4xx","message":"m","http_status":429}}"#);
    assert_eq!(rate_limit_of(&status), Some(None));
    let other = runtime_err(r#"{"error":{"code":"http_4xx","message":"429 in the text only"}}"#);
    assert_eq!(rate_limit_of(&other), None);
    assert_eq!(rate_limit_of(&ChctlError::Timeout), None);
}

#[test]
fn merge_keys_never_cover_writes_or_secrets() {
    let list = || Invocation::new(["cloud", "service", "list", "--org-id", "o"]).json();
    assert_eq!(merge_key(&list()), merge_key(&list()));
    assert!(merge_key(&list()).is_some());
    assert_ne!(merge_key(&list()), merge_key(&list().cwd("/fixture/b")));
    assert_eq!(merge_key(&list().mutating()), None);
    assert_eq!(
        merge_key(&list().secret_env("CLICKHOUSE_CLOUD_API_SECRET", Secret::from("x"))),
        None
    );
    assert_eq!(merge_key(&list().secret_arg(1)), None);
    assert_eq!(merge_key(&list().stdin_secret(Secret::from("x"))), None);
    let q = |group: &str, sql: &str| {
        Invocation::new(["cloud", group, "query", "s", "--queries-file", "-"])
            .stdin_secret(Secret::from(sql))
    };
    for group in ["service", "clickhouse", "ch"] {
        assert_eq!(
            merge_key(&q(group, "SELECT 1")),
            merge_key(&q(group, "SELECT 1"))
        );
        assert_ne!(
            merge_key(&q(group, "SELECT 1")),
            merge_key(&q(group, "SELECT 2"))
        );
        assert!(!merge_key(&q(group, "SELECT 1")).unwrap().contains("SELECT"));
    }
}

// ---- async, on a manual clock ----------------------------------------------------------------

const SCENARIO: &str = r#"
name = "budget"
chctl_version = "0.5.0"

[[rule]]
argv = ["cloud", "**"]
when = "limited"
exit = 1
stderr_inline = '{"error":{"code":"rate_limited","message":"Too many requests"}}'

[[rule]]
argv = ["cloud", "**"]
stdout_inline = '[]'

[[rule]]
argv = ["local", "**"]
stdout_inline = '{}'
"#;

struct Rig {
    clock: Arc<ManualClock>,
    budget: Arc<SharedBudget>,
    fake: Arc<FakeChctl>,
    counting: Arc<Counting>,
}

impl Rig {
    fn new() -> Self {
        let sc = Scenario::parse(SCENARIO, Path::new(".")).unwrap();
        let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
        let clock = ManualClock::new(0.0);
        let budget = Arc::new(SharedBudget::with_clock(
            BudgetConfig::default(),
            clock.clone(),
        ));
        let counting = Counting::new(fake.clone());
        Self {
            clock,
            budget,
            fake,
            counting,
        }
    }

    fn chctl(&self, lane: Lane) -> Arc<dyn Chctl> {
        Arc::new(Budgeted::new(
            self.counting.clone(),
            self.budget.clone(),
            lane,
        ))
    }

    /// Moves virtual time and lets tasks run.
    async fn at(&self, t: f64) {
        self.clock.set(t);
        self.budget.tick();
        settle().await;
    }
}

async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(2)).await;
}

fn list(org: &str) -> Invocation {
    Invocation::new(["cloud", "service", "list", "--org-id", org]).json()
}

#[tokio::test]
async fn identical_reads_share_one_spawn() {
    let r = Rig::new();
    let c = r.chctl(Lane::Background);
    let (a, b) = tokio::join!(c.run(list("o")), c.run(list("o")));
    assert_eq!(a.unwrap().stdout, "[]");
    assert_eq!(b.unwrap().stdout, "[]");
    assert_eq!(r.counting.spawned().len(), 1, "one spawn, two results");
    // Writes and secret-bearing reads never merge.
    let w = || list("o").mutating();
    let (a, b) = tokio::join!(c.run(w()), c.run(w()));
    assert!(a.is_ok() && b.is_ok());
    let s = || list("o").secret_env("CLICKHOUSE_CLOUD_API_SECRET", Secret::from("x"));
    let (a, b) = tokio::join!(c.run(s()), c.run(s()));
    assert!(a.is_ok() && b.is_ok());
    assert_eq!(r.counting.spawned().len(), 5);
    assert!(r.counting.unbudgeted().is_empty());
    // A local command takes no token.
    c.run(Invocation::new(["local", "list"])).await.unwrap();
    assert_eq!(r.counting.spawned().last().unwrap().ticket, None);
}

#[tokio::test]
async fn reads_wait_for_tokens_on_the_virtual_clock() {
    let r = Rig::new();
    let c = r.chctl(Lane::Background);
    let tasks: Vec<_> = (0..12)
        .map(|i| {
            let c = c.clone();
            tokio::spawn(async move { c.run(list(&format!("o{i}"))).await })
        })
        .collect();
    r.at(0.0).await;
    assert_eq!(r.counting.spawned().len(), 8);
    r.at(1.0).await;
    assert_eq!(r.counting.spawned().len(), 10);
    r.at(2.0).await;
    for t in tasks {
        assert!(t.await.unwrap().is_ok());
    }
    let spawned = r.counting.spawned();
    assert_eq!(spawned.len(), 12);
    let waited: Vec<u64> = spawned
        .iter()
        .map(|s| s.ticket.unwrap().queued_ms)
        .collect();
    assert_eq!(waited[..8], [0; 8]);
    assert_eq!(waited[8..], [1000, 1000, 2000, 2000]);
}

#[tokio::test]
async fn a_429_pauses_all_calls_and_the_429_counts_once() {
    let r = Rig::new();
    let bg = r.chctl(Lane::Background);
    r.fake.set_flag("limited");
    let first = {
        let c = bg.clone();
        tokio::spawn(async move { c.run(list("a")).await })
    };
    r.at(0.0).await;
    assert_eq!(r.counting.spawned().len(), 1);
    let st = r.budget.state();
    assert!(st.is_paused(), "{st:?}");
    // Calls made during the pause queue; none is spawned or failed.
    let others: Vec<_> = ["b", "c", "d"]
        .into_iter()
        .map(|o| {
            let c = bg.clone();
            tokio::spawn(async move { c.run(list(o)).await })
        })
        .collect();
    for t in [1.0, 2.0, 4.0] {
        r.at(t).await;
        assert_eq!(r.counting.spawned().len(), 1, "nothing spawned at {t}");
    }
    assert_eq!(r.budget.state().queued(), 4);
    // The limit lifts; the pause ends after the backoff (5 s ± 10 %): one probe, then the rest.
    r.fake.clear_flag("limited");
    for t in [6.0, 7.0, 8.0] {
        r.at(t).await;
    }
    assert!(
        first.await.unwrap().is_ok(),
        "the read was retried, not failed"
    );
    for t in others {
        assert!(t.await.unwrap().is_ok());
    }
    let calls = r.fake.calls();
    assert_eq!(
        calls.len(),
        5,
        "one 429, one probe, three after it: {calls:?}"
    );
    assert!(!r.budget.state().is_paused());
}

#[tokio::test]
async fn a_rate_limited_write_is_not_retried() {
    let r = Rig::new();
    let c = r.chctl(Lane::Person);
    r.fake.set_flag("limited");
    let e = c.run(list("a").mutating()).await.unwrap_err();
    assert_eq!(e.code(), Some("rate_limited"));
    assert_eq!(r.counting.spawned().len(), 1);
    assert!(r.budget.state().is_paused());
}

#[tokio::test]
async fn a_dropped_call_gives_its_place_up() {
    let r = Rig::new();
    let c = r.chctl(Lane::Background);
    r.budget.pause_for(30.0);
    let t = {
        let c = c.clone();
        tokio::spawn(async move { c.run(list("a")).await })
    };
    r.at(0.0).await;
    assert_eq!(r.budget.state().queued(), 1);
    t.abort();
    settle().await;
    assert_eq!(r.budget.state().queued(), 0);
    r.budget.retry_now();
    assert!(!r.budget.state().is_paused());
    assert!(c.run(list("b")).await.is_ok());
    assert_eq!(r.counting.spawned().len(), 1);
}

#[test]
fn a_call_that_cannot_wait_takes_a_token_or_none() {
    let mut b = CloudBudget::new(BudgetConfig::default(), 0.0);
    assert!(b.try_take(Lane::Mutating, 0.0).is_some());
    full(&mut b, Lane::Background, 7, 0.0);
    b.grant(0.0);
    assert!(
        b.try_take(Lane::Mutating, 0.1).is_none(),
        "the bucket is empty"
    );
    let waiting = b.enqueue(Lane::Person, 0.1);
    assert!(
        b.try_take(Lane::Person, 1.0).is_none(),
        "a person is already waiting"
    );
    assert_eq!(ids(&b.grant(1.0)), [waiting]);
    let a = b.try_take(Lane::Mutating, 2.0).unwrap();
    b.rate_limited(a.id, Some(10.0), 2.0);
    assert!(b.try_take(Lane::Mutating, 5.0).is_none(), "paused");
    assert!(b.try_take(Lane::Mutating, 12.5).is_some(), "the probe");
    assert!(
        b.try_take(Lane::Mutating, 20.0).is_none(),
        "the probe's answer is not in"
    );
}

#[test]
fn the_rate_limited_fixture_decodes_as_a_pause_without_retry_after() {
    let path = wb_chctl::fake::fixtures_dir().join("chctl/cloud-rate-limited.stderr");
    let stderr = std::fs::read_to_string(&path).unwrap();
    let e = wb_chctl::error::map_exit(Some(1), &stderr).unwrap_err();
    assert_eq!(e.code(), Some("rate_limited"));
    assert_eq!(rate_limit_of(&e), Some(None));
}
