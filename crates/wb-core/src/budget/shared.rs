//! The budget for async callers: [`SharedBudget`] (the machine behind a lock, a clock and a
//! wake-up) and [`Budgeted`], the `Chctl` every Cloud invocation goes through.

use std::collections::HashMap;
use std::io;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, watch};
use wb_chctl::{BudgetTicket, Chctl, ChctlError, Invocation, LineStream, Output};

use super::{BudgetConfig, BudgetState, CloudBudget, Lane, READ_ATTEMPTS, rate_limit_of};

/// The budget's clock, in seconds.
pub trait Clock: Send + Sync {
    fn now(&self) -> f64;
    /// A manual clock never passes by itself: waiters sleep until [`SharedBudget::tick`].
    fn is_manual(&self) -> bool {
        false
    }
}

/// Wall time since the clock was made.
pub struct RealClock(Instant);

impl Default for RealClock {
    fn default() -> Self {
        Self(Instant::now())
    }
}

impl Clock for RealClock {
    fn now(&self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }
}

/// Virtual time for tests and scenes: it moves only when told to (call
/// [`SharedBudget::tick`] after moving it).
#[derive(Default)]
pub struct ManualClock(Mutex<f64>);

impl ManualClock {
    pub fn new(at: f64) -> Arc<Self> {
        Arc::new(Self(Mutex::new(at)))
    }

    pub fn set(&self, t: f64) {
        let mut g = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *g = g.max(t);
    }

    pub fn advance(&self, dt: f64) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) += dt.max(0.0);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> f64 {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_manual(&self) -> bool {
        true
    }
}

type Shared = Arc<Result<Output, ChctlError>>;

struct Inner {
    budget: CloudBudget,
    /// Tokens granted and not yet picked up by their waiter.
    granted: HashMap<u64, BudgetTicket>,
    /// Reads in flight or queued, by [`merge_key`]: later identical reads wait on the leader.
    merges: HashMap<String, Merge>,
}

struct Merge {
    rx: watch::Receiver<Option<Shared>>,
    /// The leader's place in the queue while it waits for a token, so a person's identical
    /// read can lift a background leader to its own lane.
    waiting: Option<u64>,
}

/// One budget for the whole app: every Cloud-capable `Chctl` the app builds shares it.
pub struct SharedBudget {
    inner: Mutex<Inner>,
    notify: Notify,
    clock: Arc<dyn Clock>,
}

impl Default for SharedBudget {
    fn default() -> Self {
        Self::with_clock(BudgetConfig::default(), Arc::new(RealClock::default()))
    }
}

impl SharedBudget {
    pub fn new(cfg: BudgetConfig) -> Arc<Self> {
        Arc::new(Self::with_clock(cfg, Arc::new(RealClock::default())))
    }

    /// On `clock` (a [`ManualClock`] in tests and scenes).
    pub fn with_clock(cfg: BudgetConfig, clock: Arc<dyn Clock>) -> Self {
        let now = clock.now();
        Self {
            inner: Mutex::new(Inner {
                budget: CloudBudget::new(cfg, now),
                granted: HashMap::new(),
                merges: HashMap::new(),
            }),
            notify: Notify::new(),
            clock,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn now(&self) -> f64 {
        self.clock.now()
    }

    pub fn config(&self) -> BudgetConfig {
        self.lock().budget.config()
    }

    pub fn set_config(&self, cfg: BudgetConfig) {
        let now = self.now();
        self.lock().budget.set_config(cfg, now);
        self.tick();
    }

    /// The one state the UI shows.
    pub fn state(&self) -> BudgetState {
        let now = self.now();
        self.lock().budget.state(now)
    }

    /// "Retry now": ends a pause; the next call probes.
    pub fn retry_now(&self) {
        let now = self.now();
        self.lock().budget.retry_now(now);
        self.tick();
    }

    /// A token now or never ([`CloudBudget::try_take`]), for a spawn that cannot wait; the call
    /// counts as landed at once (a PTY's 429 is not visible to the budget).
    pub fn try_take(&self, lane: Lane) -> Result<BudgetTicket, BudgetState> {
        let now = self.now();
        let mut g = self.lock();
        let Some(grant) = g.budget.try_take(lane, now) else {
            return Err(g.budget.state(now));
        };
        g.budget.landed(grant.id);
        Ok(grant.ticket)
    }

    /// Pauses for `secs` as a 429 with that Retry-After would (scenes, tests).
    pub fn pause_for(&self, secs: f64) {
        let now = self.now();
        self.lock().budget.rate_limited(0, Some(secs), now);
    }

    /// Hands out due tokens and wakes their waiters. Waiters on a real clock call it themselves;
    /// after moving a [`ManualClock`], call it.
    pub fn tick(&self) {
        let now = self.now();
        let mut g = self.lock();
        pump(&mut g, now);
        drop(g);
        self.notify.notify_waiters();
    }

    /// Waits for a token in `lane`. Dropping the future gives the place up.
    async fn acquire(self: &Arc<Self>, lane: Lane, key: Option<&str>) -> (BudgetTicket, Flight) {
        let id = {
            let now = self.now();
            let mut g = self.lock();
            let id = g.budget.enqueue(lane, now);
            if let Some(m) = key.and_then(|k| g.merges.get_mut(k)) {
                m.waiting = Some(id);
            }
            id
        };
        let mut flight = Flight {
            budget: self.clone(),
            id,
            done: false,
        };
        loop {
            let mut notified = pin!(self.notify.notified());
            notified.as_mut().enable();
            let now = self.now();
            let (ticket, due, woke) = {
                let mut g = self.lock();
                let woke = pump(&mut g, now);
                (g.granted.remove(&id), g.budget.next_due(now), woke)
            };
            if woke {
                self.notify.notify_waiters();
            }
            if let Some(t) = ticket {
                return (t, flight.take());
            }
            match due.filter(|_| !self.clock.is_manual()) {
                Some(at) => {
                    let wait = Duration::from_secs_f64((at - now).clamp(0.001, 3600.0));
                    tokio::select! {
                        () = notified => {}
                        () = tokio::time::sleep(wait) => {}
                    }
                }
                None => notified.await,
            }
        }
    }

    /// Joins an identical read already queued or in flight, or registers this one as leader.
    fn join_or_lead(
        self: &Arc<Self>,
        key: &str,
        lane: Lane,
    ) -> Result<Lead, watch::Receiver<Option<Shared>>> {
        let mut g = self.lock();
        if let Some(m) = g.merges.get(key)
            && m.rx.has_changed().is_ok()
        {
            let (rx, waiting) = (m.rx.clone(), m.waiting);
            if let Some(w) = waiting {
                g.budget.promote(w, lane);
            }
            return Err(rx);
        }
        let (tx, rx) = watch::channel(None);
        g.merges.insert(key.to_owned(), Merge { rx, waiting: None });
        Ok(Lead {
            budget: self.clone(),
            key: key.to_owned(),
            tx,
        })
    }
}

/// Grants what is due into `granted`. True when any was.
fn pump(g: &mut Inner, now: f64) -> bool {
    let grants = g.budget.grant(now);
    let any = !grants.is_empty();
    for gr in grants {
        g.granted.insert(gr.id, gr.ticket);
    }
    any
}

/// A call holding (or waiting for) a token: reports how it ended; dropped unfinished, it
/// withdraws.
struct Flight {
    budget: Arc<SharedBudget>,
    id: u64,
    done: bool,
}

impl Flight {
    /// The granted flight, as a fresh guard (the waiting one is defused).
    fn take(&mut self) -> Flight {
        self.done = true;
        Flight {
            budget: self.budget.clone(),
            id: self.id,
            done: false,
        }
    }

    fn landed(mut self) {
        self.done = true;
        self.budget.lock().budget.landed(self.id);
        self.budget.tick();
    }

    fn rate_limited(mut self, retry_after: Option<f64>) {
        self.done = true;
        let now = self.budget.now();
        self.budget
            .lock()
            .budget
            .rate_limited(self.id, retry_after, now);
        self.budget.tick();
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        if !self.done {
            let mut g = self.budget.lock();
            g.budget.withdraw(self.id);
            g.granted.remove(&self.id);
            drop(g);
            self.budget.tick();
        }
    }
}

/// The leader of a merged read: publishes its result to the followers; dropped, it frees the
/// key (followers then run on their own).
struct Lead {
    budget: Arc<SharedBudget>,
    key: String,
    tx: watch::Sender<Option<Shared>>,
}

impl Lead {
    fn publish(self, r: &Result<Output, ChctlError>) {
        let _ = self.tx.send(Some(Arc::new(clone_result(r))));
    }
}

impl Drop for Lead {
    fn drop(&mut self) {
        self.budget.lock().merges.remove(&self.key);
    }
}

/// The key two reads merge on, or `None` when `inv` must never merge: writes, secret env or
/// argv, and stdin on anything but `cloud service query` (where the SQL is part of the key).
pub fn merge_key(inv: &Invocation) -> Option<String> {
    if inv.mutating || !inv.secret_env.is_empty() || !inv.secret_args.is_empty() {
        return None;
    }
    let stdin = match &inv.stdin_secret {
        None => String::new(),
        Some(s)
            if inv
                .args
                .starts_with(&["cloud".into(), "service".into(), "query".into()]) =>
        {
            blake3::hash(s.expose().as_bytes()).to_hex().to_string()
        }
        Some(_) => return None,
    };
    let mut env: Vec<String> = inv.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
    env.sort();
    let key = serde_json::json!([inv.args, inv.cwd, env, stdin]);
    Some(key.to_string())
}

/// A copy of a result for a merged follower.
fn clone_result(r: &Result<Output, ChctlError>) -> Result<Output, ChctlError> {
    match r {
        Ok(o) => Ok(o.clone()),
        Err(e) => Err(clone_error(e)),
    }
}

fn clone_error(e: &ChctlError) -> ChctlError {
    match e {
        ChctlError::Usage { stderr } => ChctlError::Usage {
            stderr: stderr.clone(),
        },
        ChctlError::Runtime {
            code,
            message,
            details,
            raw,
        } => ChctlError::Runtime {
            code: code.clone(),
            message: message.clone(),
            details: details.clone(),
            raw: raw.clone(),
        },
        ChctlError::Cancelled => ChctlError::Cancelled,
        ChctlError::AuthRequired { code, message } => ChctlError::AuthRequired {
            code: code.clone(),
            message: message.clone(),
        },
        ChctlError::Spawn(e) => ChctlError::Spawn(io::Error::new(e.kind(), e.to_string())),
        ChctlError::Timeout => ChctlError::Timeout,
        ChctlError::Decode { stdout, err } => ChctlError::Decode {
            stdout: stdout.clone(),
            err: serde_json::Error::io(io::Error::other(err.to_string())),
        },
        ChctlError::Crashed {
            status,
            stderr_tail,
        } => ChctlError::Crashed {
            status: *status,
            stderr_tail: stderr_tail.clone(),
        },
    }
}

/// A `Chctl` whose Cloud invocations take a token from `budget` first; local ones pass
/// straight through. Reads that come through it without `Invocation::background` run in `lane`.
pub struct Budgeted {
    inner: Arc<dyn Chctl>,
    budget: Arc<SharedBudget>,
    lane: Lane,
}

impl Budgeted {
    pub fn new(inner: Arc<dyn Chctl>, budget: Arc<SharedBudget>, lane: Lane) -> Self {
        Self {
            inner,
            budget,
            lane,
        }
    }

    pub fn budget(&self) -> &Arc<SharedBudget> {
        &self.budget
    }

    /// Takes tokens until the call lands without a 429 (reads, up to [`READ_ATTEMPTS`]) or once
    /// (writes).
    async fn spend(&self, inv: &Invocation, key: Option<&str>) -> Result<Output, ChctlError> {
        let lane = Lane::of(inv, self.lane);
        let mut attempts = 0;
        loop {
            let (ticket, flight) = self.budget.acquire(lane, key).await;
            let r = self.inner.run(inv.clone().with_ticket(ticket)).await;
            match r.as_ref().err().and_then(rate_limit_of) {
                Some(after) => {
                    flight.rate_limited(after);
                    attempts += 1;
                    if inv.mutating || attempts >= READ_ATTEMPTS {
                        return r;
                    }
                }
                None => {
                    flight.landed();
                    return r;
                }
            }
        }
    }
}

#[async_trait::async_trait]
impl Chctl for Budgeted {
    async fn run(&self, inv: Invocation) -> Result<Output, ChctlError> {
        if !inv.is_cloud() {
            return self.inner.run(inv).await;
        }
        let Some(key) = merge_key(&inv) else {
            return self.spend(&inv, None).await;
        };
        loop {
            match self.budget.join_or_lead(&key, Lane::of(&inv, self.lane)) {
                Ok(lead) => {
                    let r = self.spend(&inv, Some(&key)).await;
                    lead.publish(&r);
                    return r;
                }
                Err(mut rx) => {
                    if let Ok(v) = rx.wait_for(Option::is_some).await
                        && let Some(r) = v.as_ref()
                    {
                        return clone_result(r);
                    }
                    // The leader gave up before landing: try again (maybe as leader).
                }
            }
        }
    }

    async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError> {
        if !inv.is_cloud() {
            return self.inner.stream_lines(inv).await;
        }
        let (ticket, flight) = self.budget.acquire(Lane::of(&inv, self.lane), None).await;
        let r = self.inner.stream_lines(inv.with_ticket(ticket)).await;
        match r.as_ref().err().and_then(rate_limit_of) {
            Some(after) => flight.rate_limited(after),
            None => flight.landed(),
        }
        r
    }

    fn version(&self) -> &semver::Version {
        self.inner.version()
    }
}
