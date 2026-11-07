//! The app-wide Cloud request budget (D-18, FU-20): one token bucket every `cloud …` invocation
//! takes a token from before it is spawned, priorities, merged identical reads and one shared
//! pause when ClickHouse Cloud answers 429.
//!
//! [`CloudBudget`] is the pure state machine, on a clock the caller passes in (seconds, like the
//! app's `poll` time), so tests run it on virtual time. [`SharedBudget`] puts it behind a lock
//! for async callers and [`Budgeted`] wraps any [`Chctl`](wb_chctl::Chctl): the app builds every
//! Cloud-capable `Chctl` through it, and its runner refuses Cloud invocations without a token
//! (`RunnerConfig::require_budget`), so the budget is the one Cloud spawn path. Local commands
//! pass straight through.
//!
//! - **Bucket**: `burst` tokens (default 8), refilled at `per_second` (default 2), both from
//!   `settings.toml`'s `[cloud]` table and clamped. Waiting for a token is not part of an
//!   invocation's timeout: the runner starts that clock at spawn.
//! - **Lanes**: [`Lane::Mutating`] before [`Lane::Person`] before [`Lane::Background`], first come
//!   first served within a lane.
//! - **Pause**: a `rate_limited` result pauses every lane until Retry-After (when the envelope
//!   carries one) or an exponential backoff (5 s doubling to 2 min, ±10 % jitter), reset by the
//!   next success. When the pause ends one call goes first as a probe; the rest wait for its
//!   answer. Queued calls are never failed by a pause.

mod counting;
mod shared;

use std::collections::BTreeSet;

use wb_chctl::{BudgetTicket, ChctlError, Invocation};

pub use counting::{Counting, Spawned, max_in_window};
pub use shared::{Budgeted, Clock, ManualClock, RealClock, SharedBudget, merge_key};

/// Tokens the bucket holds when full.
pub const DEFAULT_BURST: u32 = 8;
/// Tokens added per second.
pub const DEFAULT_RATE: f64 = 2.0;
/// The burst a setting may ask for.
pub const BURST_RANGE: (u32, u32) = (1, 32);
/// The steady rate a setting may ask for, per second.
pub const RATE_RANGE: (f64, f64) = (0.2, 10.0);
/// The first backoff after a 429 without Retry-After, in seconds; it doubles per 429.
pub const BACKOFF_START: f64 = 5.0;
/// The longest backoff.
pub const BACKOFF_MAX: f64 = 120.0;
/// The longest Retry-After honoured.
pub const RETRY_AFTER_MAX: f64 = 600.0;
/// Attempts a read makes through rate-limit pauses before its caller sees `rate_limited`.
/// Writes make one: they are never retried automatically.
pub const READ_ATTEMPTS: u32 = 6;

/// The bucket's size and rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BudgetConfig {
    pub burst: u32,
    pub per_second: f64,
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            burst: DEFAULT_BURST,
            per_second: DEFAULT_RATE,
        }
    }
}

impl BudgetConfig {
    /// Within [`BURST_RANGE`] and [`RATE_RANGE`]; a rate that is not a number is the default.
    pub fn clamped(self) -> Self {
        let rate = if self.per_second.is_finite() {
            self.per_second.clamp(RATE_RANGE.0, RATE_RANGE.1)
        } else {
            DEFAULT_RATE
        };
        Self {
            burst: self.burst.clamp(BURST_RANGE.0, BURST_RANGE.1),
            per_second: rate,
        }
    }

    /// `settings.toml`'s `[cloud]` table (`burst = 8`, `rate = 2.0`), read from the settings'
    /// unknown keys; missing or mistyped values keep the default. Always clamped.
    pub fn from_settings(extra: &toml::Table) -> Self {
        let mut c = Self::default();
        let Some(cloud) = extra.get("cloud").and_then(toml::Value::as_table) else {
            return c;
        };
        if let Some(b) = cloud.get("burst").and_then(toml::Value::as_integer) {
            c.burst = u32::try_from(b.max(0)).unwrap_or(u32::MAX);
        }
        match cloud.get("rate") {
            Some(toml::Value::Float(r)) => c.per_second = *r,
            Some(toml::Value::Integer(r)) => c.per_second = *r as f64,
            _ => {}
        }
        c.clamped()
    }
}

/// Who waits first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lane {
    /// A write: queues at the front, never merged, never retried automatically.
    Mutating,
    /// A read a person asked for (a button, Run, Refresh).
    Person,
    /// A poll or prefetch.
    Background,
}

impl Lane {
    /// `inv`'s lane: writes are [`Lane::Mutating`], `Invocation::background` reads
    /// [`Lane::Background`], other reads `default` (the lane of the `Chctl` they came through).
    pub fn of(inv: &Invocation, default: Lane) -> Lane {
        if inv.mutating {
            Lane::Mutating
        } else if inv.background {
            Lane::Background
        } else {
            default
        }
    }
}

/// What the UI shows: one state for every Cloud call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BudgetState {
    Open {
        queued: usize,
    },
    /// Rate-limited: nothing is spawned until `until` (budget clock seconds).
    Paused {
        until: f64,
        queued: usize,
    },
}

impl BudgetState {
    pub fn is_paused(&self) -> bool {
        matches!(self, Self::Paused { .. })
    }

    /// Whole seconds until the pause ends (at least 1 while paused), for "retrying in 40 s".
    pub fn retry_in_secs(&self, now: f64) -> Option<u64> {
        match self {
            Self::Paused { until, .. } => Some(((until - now).ceil().max(1.0)) as u64),
            Self::Open { .. } => None,
        }
    }

    /// Calls waiting for a token.
    pub fn queued(&self) -> usize {
        match self {
            Self::Open { queued } | Self::Paused { queued, .. } => *queued,
        }
    }
}

/// A token handed to waiting call `id`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grant {
    pub id: u64,
    pub ticket: BudgetTicket,
}

#[derive(Clone, Copy, Debug)]
struct Waiting {
    id: u64,
    lane: Lane,
    seq: u64,
    since: f64,
}

/// The token bucket, its queue and the shared pause, on the caller's clock.
#[derive(Debug)]
pub struct CloudBudget {
    cfg: BudgetConfig,
    tokens: f64,
    refilled_at: f64,
    queue: Vec<Waiting>,
    paused_until: Option<f64>,
    /// 429s since the last success.
    failures: u32,
    /// After a pause: grant one call at a time until one lands without a 429.
    probing: bool,
    /// The probe in flight.
    probe: Option<u64>,
    /// Granted calls not yet landed or withdrawn.
    flying: BTreeSet<u64>,
    next_id: u64,
    seq: u64,
    rng: u64,
}

impl CloudBudget {
    /// A full bucket at `now`.
    pub fn new(cfg: BudgetConfig, now: f64) -> Self {
        let cfg = cfg.clamped();
        Self {
            cfg,
            tokens: f64::from(cfg.burst),
            refilled_at: now,
            queue: Vec::new(),
            paused_until: None,
            failures: 0,
            probing: false,
            probe: None,
            flying: BTreeSet::new(),
            next_id: 1,
            seq: 0,
            rng: 0x2545_f491_4f6c_dd1d,
        }
    }

    pub fn config(&self) -> BudgetConfig {
        self.cfg
    }

    /// New limits from `now` on; the bucket keeps its tokens up to the new burst.
    pub fn set_config(&mut self, cfg: BudgetConfig, now: f64) {
        self.refill(now);
        self.cfg = cfg.clamped();
        self.tokens = self.tokens.min(f64::from(self.cfg.burst));
    }

    fn refill(&mut self, now: f64) {
        if now > self.refilled_at {
            let add = (now - self.refilled_at) * self.cfg.per_second;
            self.tokens = (self.tokens + add).min(f64::from(self.cfg.burst));
            self.refilled_at = now;
        }
    }

    /// Queues a call; [`CloudBudget::grant`] hands it a token in lane order.
    pub fn enqueue(&mut self, lane: Lane, now: f64) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.seq += 1;
        self.queue.push(Waiting {
            id,
            lane,
            seq: self.seq,
            since: now,
        });
        id
    }

    /// Moves waiting call `id` up to `lane` (a person merged with a background read).
    pub fn promote(&mut self, id: u64, lane: Lane) {
        if let Some(w) = self.queue.iter_mut().find(|w| w.id == id) {
            w.lane = w.lane.min(lane);
        }
    }

    /// A call gave up (its future was dropped): out of the queue, or out of the air.
    pub fn withdraw(&mut self, id: u64) {
        self.queue.retain(|w| w.id != id);
        self.flying.remove(&id);
        if self.probe == Some(id) {
            self.probe = None;
        }
    }

    /// Hands out every token that is due at `now`: none while paused, one probe right after a
    /// pause, otherwise as many as the bucket holds, writes first.
    pub fn grant(&mut self, now: f64) -> Vec<Grant> {
        self.refill(now);
        if let Some(until) = self.paused_until {
            if now < until {
                return Vec::new();
            }
            self.paused_until = None;
            self.probing = true;
        }
        let mut out = Vec::new();
        while !self.queue.is_empty() && self.tokens >= 1.0 {
            if self.probing && self.probe.is_some() {
                break;
            }
            let i = self
                .queue
                .iter()
                .enumerate()
                .min_by_key(|(_, w)| (w.lane, w.seq))
                .map_or(0, |(i, _)| i);
            let w = self.queue.remove(i);
            self.tokens -= 1.0;
            self.flying.insert(w.id);
            if self.probing {
                self.probe = Some(w.id);
            }
            let waited = ((now - w.since).max(0.0) * 1000.0).round();
            out.push(Grant {
                id: w.id,
                ticket: BudgetTicket {
                    id: w.id,
                    granted_at: now,
                    queued_ms: waited as u64,
                },
            });
        }
        out
    }

    /// A token for a call that cannot wait (a PTY spawned from a handler): `None` while paused,
    /// while a probe is out, when the bucket is empty, or when a call in the same or a higher
    /// lane is already waiting. The caller reports how it ended like any granted call.
    pub fn try_take(&mut self, lane: Lane, now: f64) -> Option<Grant> {
        self.refill(now);
        if self.paused_until.is_some_and(|u| now < u)
            || (self.probing && self.probe.is_some())
            || self.tokens < 1.0
            || self.queue.iter().any(|w| w.lane <= lane)
        {
            return None;
        }
        if self.paused_until.take().is_some() {
            self.probing = true;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.tokens -= 1.0;
        self.flying.insert(id);
        if self.probing {
            self.probe = Some(id);
        }
        Some(Grant {
            id,
            ticket: BudgetTicket {
                id,
                granted_at: now,
                queued_ms: 0,
            },
        })
    }

    /// Call `id` finished without a 429 (success or any other failure): the backoff resets and
    /// a probe lets the queue go.
    pub fn landed(&mut self, id: u64) {
        self.flying.remove(&id);
        self.failures = 0;
        if self.probe == Some(id) || self.probe.is_none() {
            self.probe = None;
            self.probing = false;
        }
    }

    /// Call `id` was rate-limited: pause everything until Retry-After or the next backoff.
    /// Further 429s from calls already in the air during the same pause don't grow the backoff.
    /// Returns when the pause ends.
    pub fn rate_limited(&mut self, id: u64, retry_after: Option<f64>, now: f64) -> f64 {
        self.flying.remove(&id);
        if self.probe == Some(id) {
            self.probe = None;
        }
        let already = self.paused_until.is_some_and(|u| now < u);
        if !already {
            self.failures = self.failures.saturating_add(1);
        }
        let delay = match retry_after.filter(|s| s.is_finite() && *s > 0.0) {
            Some(s) => s.clamp(1.0, RETRY_AFTER_MAX),
            None => self.backoff(),
        };
        let until = now + delay;
        let until = self.paused_until.map_or(until, |u| u.max(until));
        self.paused_until = Some(until);
        self.tokens = 0.0;
        self.refilled_at = until;
        until
    }

    /// The backoff for the current failure count, with jitter in ±10 %.
    fn backoff(&mut self) -> f64 {
        let exp = self.failures.saturating_sub(1).min(16);
        let base = (BACKOFF_START * f64::from(1u32 << exp)).min(BACKOFF_MAX);
        // xorshift64: deterministic, so virtual-time tests repeat.
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        let unit = (self.rng % 10_000) as f64 / 10_000.0;
        (base * (0.9 + 0.2 * unit)).min(BACKOFF_MAX)
    }

    /// "Retry now": ends the pause; the next call goes first as a probe.
    pub fn retry_now(&mut self, now: f64) {
        if self.paused_until.is_some_and(|u| now < u) {
            self.paused_until = Some(now);
            self.refilled_at = now;
            self.tokens = self.tokens.max(1.0);
        }
    }

    pub fn state(&self, now: f64) -> BudgetState {
        let queued = self.queue.len();
        match self.paused_until {
            Some(until) if now < until => BudgetState::Paused { until, queued },
            _ => BudgetState::Open { queued },
        }
    }

    /// When [`CloudBudget::grant`] could next hand out a token; `None` when nothing waits or
    /// only a probe's answer can unblock the queue.
    pub fn next_due(&self, now: f64) -> Option<f64> {
        if self.queue.is_empty() {
            return None;
        }
        if let Some(until) = self.paused_until.filter(|u| now < *u) {
            return Some(until);
        }
        if self.probing && self.probe.is_some() {
            return None;
        }
        let have = self.tokens + (now - self.refilled_at).max(0.0) * self.cfg.per_second;
        if have >= 1.0 {
            Some(now)
        } else {
            Some(now + (1.0 - have) / self.cfg.per_second)
        }
    }

    /// 429s since the last success.
    pub fn failures(&self) -> u32 {
        self.failures
    }
}

/// `Some(retry_after)` when `e` is ClickHouse Cloud rate-limiting (`rate_limited`, or HTTP 429
/// in the envelope). Retry-After comes from the envelope's `retry_after` (seconds, number or
/// numeric string) or a numeric `details`; chctl 0.5 sends neither, so the backoff applies.
pub fn rate_limit_of(e: &ChctlError) -> Option<Option<f64>> {
    let ChctlError::Runtime {
        code, details, raw, ..
    } = e
    else {
        return None;
    };
    let err = raw.get("error").unwrap_or(raw);
    let status_429 = ["http_status", "status"]
        .iter()
        .any(|k| err.get(*k).and_then(serde_json::Value::as_u64) == Some(429));
    if code != "rate_limited" && !status_429 {
        return None;
    }
    let num = |v: &serde_json::Value| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
    };
    let after = ["retry_after", "retry_after_secs", "retry_after_seconds"]
        .iter()
        .find_map(|k| err.get(*k).and_then(num))
        .or_else(|| details.as_deref().and_then(|d| d.trim().parse().ok()));
    Some(after)
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
