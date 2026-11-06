//! The page's own chctl reads (`local which`, `local list`, `local list --remote`), on the job
//! runner's driver.
//!
//! `Services` owns two drivers (the inventory's and the jobs'), and each drains every completion
//! it holds, dropping ids it doesn't know. So the page wraps the jobs driver in a [`MuxDriver`]
//! the first time it polls: the runner keeps submitting and draining through it as before, and
//! completions of the page's requests (ids from [`FIRST_ID`]) are set aside for the page. When
//! `Services` replaces its jobs driver (chctl located, a scene restarting it) the wrapper is
//! dropped with it; the page notices (it holds the only other reference) and wraps the new one,
//! re-issuing whatever it had in flight.
//!
//! Scenes can pace the inline driver: with [`Reads::pace`] set, completions of mutating
//! invocations are held for that many seconds of app time, so a scripted walkthrough sees a job
//! running. Windows never set it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use wb_chctl::{ChctlError, Invocation, Output};
use wb_core::{Completion, Driver, Request};

use crate::services::Services;

/// The page's request ids start here, far above the runner's own.
pub const FIRST_ID: u64 = 1 << 48;
/// `local list --remote` probes builds.clickhouse.com: give up after this long.
pub const REMOTE_TIMEOUT: Duration = Duration::from_secs(30);

/// What the page reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Read {
    /// `local which --json`.
    Which,
    /// `local list --json`.
    Installed,
    /// `local list --remote --json`.
    Remote,
}

impl Read {
    /// The invocation, run in `cwd` (the active project, else the app home).
    pub fn invocation(self, cwd: Option<PathBuf>) -> Invocation {
        let (args, label): (&[&str], &str) = match self {
            Read::Which => (&["local", "which"], "Default ClickHouse version"),
            Read::Installed => (&["local", "list"], "Installed ClickHouse versions"),
            Read::Remote => (
                &["local", "list", "--remote"],
                "Downloadable ClickHouse versions",
            ),
        };
        let mut inv = Invocation::new(args.iter().copied()).json().label(label);
        inv.cwd = cwd;
        if self == Read::Remote {
            inv = inv.timeout(REMOTE_TIMEOUT);
        }
        inv
    }
}

struct MuxInner {
    inner: Box<dyn Driver>,
    mine: BTreeSet<u64>,
    mine_done: Vec<Completion>,
    others: Vec<Completion>,
    /// Mutating completions held until their release time (scene pacing).
    held: Vec<(f64, Completion)>,
    paced: BTreeMap<u64, f64>,
    pace: Option<f64>,
    now: f64,
}

impl MuxInner {
    fn pump(&mut self) {
        for c in self.inner.drain() {
            if self.mine.remove(&c.id) {
                self.mine_done.push(c);
            } else if let Some(at) = self.paced.remove(&c.id) {
                self.held.push((at, c));
            } else {
                self.others.push(c);
            }
        }
        let now = self.now;
        let (ready, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|(at, _)| *at <= now);
        self.held = wait;
        self.others.extend(ready.into_iter().map(|(_, c)| c));
    }
}

type Shared = Arc<Mutex<MuxInner>>;

fn lock(m: &Shared) -> MutexGuard<'_, MuxInner> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The jobs driver as the runner sees it once the page has wrapped it.
pub struct MuxDriver(Shared);

impl Driver for MuxDriver {
    fn submit(&mut self, r: Request) {
        let mut m = lock(&self.0);
        if r.inv.mutating
            && let Some(p) = m.pace
        {
            let at = m.now + p;
            m.paced.insert(r.id, at);
        }
        m.inner.submit(r);
    }

    fn drain(&mut self) -> Vec<Completion> {
        let mut m = lock(&self.0);
        m.pump();
        std::mem::take(&mut m.others)
    }
}

/// The page's reads in flight, on the shared driver.
#[derive(Default)]
pub struct Reads {
    mux: Option<Shared>,
    in_flight: BTreeMap<u64, Read>,
    next: u64,
    /// Scene pacing: hold mutating completions this many seconds (see the module docs).
    pub pace: Option<f64>,
}

impl Reads {
    /// Wraps the jobs driver if it isn't wrapped (any more). Returns the reads that were in
    /// flight on a driver that has gone, to be issued again.
    pub fn attach(&mut self, sv: &mut Services, now: f64) -> Vec<Read> {
        if let Some(m) = &self.mux
            && Arc::strong_count(m) > 1
        {
            let mut g = lock(m);
            g.now = now;
            g.pace = self.pace;
            return Vec::new();
        }
        self.mux = None;
        let lost: Vec<Read> = std::mem::take(&mut self.in_flight).into_values().collect();
        let Some(inner) = sv.jobs_driver.take() else {
            return lost;
        };
        let shared = Arc::new(Mutex::new(MuxInner {
            inner,
            mine: BTreeSet::new(),
            mine_done: Vec::new(),
            others: Vec::new(),
            held: Vec::new(),
            paced: BTreeMap::new(),
            pace: self.pace,
            now,
        }));
        sv.jobs_driver = Some(Box::new(MuxDriver(shared.clone())));
        self.mux = Some(shared);
        lost
    }

    /// Whether there is a driver to read on.
    pub fn ready(&self) -> bool {
        self.mux.is_some()
    }

    pub fn is_in_flight(&self, r: Read) -> bool {
        self.in_flight.values().any(|&x| x == r)
    }

    /// No read in flight.
    pub fn idle(&self) -> bool {
        self.in_flight.is_empty()
    }

    /// Issues `r` unless it is already in flight. False when there is no driver yet.
    pub fn submit(&mut self, r: Read, cwd: Option<PathBuf>) -> bool {
        if self.is_in_flight(r) {
            return true;
        }
        let Some(m) = &self.mux else {
            return false;
        };
        let id = FIRST_ID + self.next;
        self.next += 1;
        self.in_flight.insert(id, r);
        let mut g = lock(m);
        g.mine.insert(id);
        g.inner.submit(Request {
            id,
            inv: r.invocation(cwd),
        });
        true
    }

    /// The reads that finished since the last call.
    pub fn drain(&mut self) -> Vec<(Read, Result<Output, ChctlError>)> {
        let Some(m) = &self.mux else {
            return Vec::new();
        };
        let done = {
            let mut g = lock(m);
            g.pump();
            std::mem::take(&mut g.mine_done)
        };
        done.into_iter()
            .filter_map(|c| self.in_flight.remove(&c.id).map(|r| (r, c.result)))
            .collect()
    }

    /// When the next held (paced) completion is released.
    pub fn next_release(&self) -> Option<f64> {
        let m = self.mux.as_ref()?;
        lock(m).held.iter().map(|(at, _)| *at).reduce(f64::min)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use wb_chctl::fake::{Scenario, scenarios_dir};
    use wb_chctl::{FakeChctl, VecSink};
    use wb_core::InlineDriver;

    fn services() -> Services {
        let sc = Scenario::load(&scenarios_dir().join("versions-basic.toml")).expect("scenario");
        let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
        let mut sv = Services::default();
        sv.jobs_driver = Some(Box::new(InlineDriver::new(fake)));
        sv
    }

    #[test]
    fn page_reads_and_runner_completions_go_their_own_ways() {
        let mut sv = services();
        let mut r = Reads::default();
        assert!(r.attach(&mut sv, 0.0).is_empty());
        assert!(r.submit(Read::Installed, None));
        let d = sv.jobs_driver.as_mut().unwrap();
        d.submit(Request {
            id: 1,
            inv: Read::Which.invocation(None),
        });
        let runner: Vec<u64> = d.drain().into_iter().map(|c| c.id).collect();
        assert_eq!(runner, [1], "the runner sees only its own id");
        let mine = r.drain();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].0, Read::Installed);
        assert!(mine[0].1.is_ok());
        assert!(r.idle());
    }

    #[test]
    fn a_replaced_driver_is_wrapped_again_and_lost_reads_come_back() {
        let mut sv = services();
        let mut r = Reads::default();
        r.attach(&mut sv, 0.0);
        // Not drained yet: in flight when the driver goes.
        r.submit(Read::Remote, None);
        let fresh = services();
        sv.jobs_driver = fresh.jobs_driver;
        assert_eq!(r.attach(&mut sv, 1.0), [Read::Remote]);
        assert!(r.ready() && r.idle());
    }

    #[test]
    fn pacing_holds_mutating_completions_until_their_time() {
        let mut sv = services();
        let mut r = Reads {
            pace: Some(2.0),
            ..Reads::default()
        };
        r.attach(&mut sv, 0.0);
        let inv = Invocation::new(["local", "install", "26.10"])
            .json()
            .mutating();
        sv.jobs_driver
            .as_mut()
            .unwrap()
            .submit(Request { id: 7, inv });
        assert!(sv.jobs_driver.as_mut().unwrap().drain().is_empty());
        assert_eq!(r.next_release(), Some(2.0));
        r.attach(&mut sv, 2.5);
        let ids: Vec<u64> = sv
            .jobs_driver
            .as_mut()
            .unwrap()
            .drain()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, [7]);
    }
}
