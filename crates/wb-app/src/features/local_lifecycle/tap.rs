//! A [`Driver`] wrapper on the job runner's driver that keeps what this feature needs from the
//! runs the runner itself keeps no output of: the JSON of each lifecycle command (`start`'s ports
//! and version, `stop`'s `already_stopped`, `stop-all`'s entries, `dotenv`'s file and vars) and
//! the envelope of a failure (its `command`), plus the feature's own read, `local clickhouse
//! configs --json`, whose completions it keeps out of the runner's way.
//!
//! The feature wraps `Services::jobs_driver` on its first poll and whenever `Services` replaced
//! it (the feature then holds the only reference to the shared state). It composes with the
//! Versions page's wrapper (WB-014) in either order: each passes the other's completions on.
//!
//! Scenes can pace it: with [`Tap::set_pace`], completions of mutating invocations are held for
//! that many seconds of app time, so a scripted walkthrough sees a job running.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use wb_chctl::{ErrorEnvelope, Invocation};
use wb_core::driver::{Completion, Driver, Request};

use crate::services::Services;

/// The feature's own request ids start here, above the runner's and the Versions page's.
pub const FIRST_ID: u64 = 1 << 50;

/// Stdout on success; the envelope (if any) on failure.
pub type Outcome = Result<String, Option<Box<ErrorEnvelope>>>;

/// One tapped run of a lifecycle command.
#[derive(Clone, Debug, PartialEq)]
pub struct Tapped {
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// Stdout on success; the envelope (if any) on failure.
    pub result: Outcome,
}

#[derive(Default)]
struct Inner {
    done: Vec<Tapped>,
    /// The feature's reads in flight, kept to send again on a replaced driver.
    reads: BTreeMap<u64, Invocation>,
    reads_done: Vec<(u64, Outcome)>,
    pace: Option<f64>,
    now: f64,
    paced: BTreeMap<u64, f64>,
    held: Vec<(f64, Completion)>,
    /// Reads the feature asked for before there was a driver to send them on.
    queued: Vec<Request>,
}

fn lock(m: &Arc<Mutex<Inner>>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The shared state, held by the feature and by the wrapper on the driver.
#[derive(Clone, Default)]
pub struct Tap {
    inner: Option<Arc<Mutex<Inner>>>,
    next: u64,
}

/// Whether `args` is a command this feature reads the output of.
pub fn wanted(args: &[String]) -> bool {
    let at = |i: usize, w: &str| args.get(i).is_some_and(|a| a == w);
    let verb = |w: &str| at(2, w);
    (at(0, "local")
        && (at(1, "clickhouse") || at(1, "server"))
        && (verb("start") || verb("stop") || verb("stop-all") || verb("remove") || verb("dotenv")))
        || (at(0, "local") && at(1, "install"))
}

impl Tap {
    /// Wraps the jobs driver unless this tap already sits on it. Returns true when it wrapped.
    pub fn attach(&mut self, sv: &mut Services) -> bool {
        if let Some(m) = &self.inner
            && Arc::strong_count(m) > 1
        {
            return false;
        }
        let Some(inner) = sv.jobs_driver.take() else {
            return false;
        };
        // Reads in flight on a driver that has gone never land: send them again.
        let shared = match self.inner.take() {
            Some(old) => {
                let mut g = lock(&old);
                g.paced.clear();
                g.held.clear();
                g.queued = g
                    .reads
                    .iter()
                    .map(|(id, inv)| Request {
                        id: *id,
                        inv: inv.clone(),
                    })
                    .collect();
                drop(g);
                old
            }
            None => Arc::new(Mutex::new(Inner::default())),
        };
        let queued = std::mem::take(&mut lock(&shared).queued);
        let mut d = TapDriver {
            inner,
            pending: BTreeMap::new(),
            shared: shared.clone(),
        };
        for r in queued {
            d.inner.submit(r);
        }
        sv.jobs_driver = Some(Box::new(d));
        self.inner = Some(shared);
        true
    }

    fn shared(&mut self) -> &Arc<Mutex<Inner>> {
        self.inner
            .get_or_insert_with(|| Arc::new(Mutex::new(Inner::default())))
    }

    /// The app clock, for pacing.
    pub fn set_now(&mut self, now: f64) {
        lock(self.shared()).now = now;
    }

    /// Hold mutating completions `secs` (scenes only).
    pub fn set_pace(&mut self, secs: Option<f64>) {
        lock(self.shared()).pace = secs;
    }

    /// When the next held completion is released.
    pub fn next_release(&self) -> Option<f64> {
        let m = self.inner.as_ref()?;
        lock(m).held.iter().map(|(at, _)| *at).reduce(f64::min)
    }

    /// Runs `inv` as the feature's own read; its answer comes back from [`Tap::reads`] under the
    /// returned id. Before the tap is on a driver the read waits for [`Tap::attach`].
    pub fn read(&mut self, inv: Invocation) -> u64 {
        let id = FIRST_ID + self.next;
        self.next += 1;
        let m = self.shared().clone();
        let mut g = lock(&m);
        g.reads.insert(id, inv.clone());
        g.queued.push(Request { id, inv });
        id
    }

    /// The feature's reads that finished.
    pub fn reads(&mut self) -> Vec<(u64, Outcome)> {
        match &self.inner {
            Some(m) => std::mem::take(&mut lock(m).reads_done),
            None => Vec::new(),
        }
    }

    /// Takes the newest tapped run of `args` in `cwd`, dropping older ones of it.
    pub fn take(&mut self, args: &[String], cwd: Option<&PathBuf>) -> Option<Tapped> {
        let m = self.inner.as_ref()?;
        let mut g = lock(m);
        let mut found = None;
        g.done.retain(|t| {
            if t.args == args && t.cwd.as_ref() == cwd {
                found = Some(t.clone());
                false
            } else {
                true
            }
        });
        found
    }
}

struct TapDriver {
    inner: Box<dyn Driver>,
    pending: BTreeMap<u64, (Vec<String>, Option<PathBuf>)>,
    shared: Arc<Mutex<Inner>>,
}

fn outcome(c: &Completion) -> Outcome {
    match &c.result {
        Ok(o) => Ok(o.stdout.clone()),
        Err(e) => Err(e.envelope().map(Box::new)),
    }
}

impl Driver for TapDriver {
    fn submit(&mut self, r: Request) {
        if wanted(&r.inv.args) {
            self.pending
                .insert(r.id, (r.inv.args.clone(), r.inv.cwd.clone()));
        }
        {
            let mut g = lock(&self.shared);
            if r.inv.mutating
                && let Some(p) = g.pace
            {
                let at = g.now + p;
                g.paced.insert(r.id, at);
            }
        }
        self.inner.submit(r);
    }

    fn drain(&mut self) -> Vec<Completion> {
        let queued = std::mem::take(&mut lock(&self.shared).queued);
        for r in queued {
            self.inner.submit(r);
        }
        let done = self.inner.drain();
        let mut g = lock(&self.shared);
        let mut out = Vec::new();
        for c in done {
            if g.reads.remove(&c.id).is_some() {
                let r = outcome(&c);
                g.reads_done.push((c.id, r));
                continue;
            }
            if let Some((args, cwd)) = self.pending.remove(&c.id) {
                let result = outcome(&c);
                g.done.push(Tapped { args, cwd, result });
            }
            match g.paced.remove(&c.id) {
                Some(at) => g.held.push((at, c)),
                None => out.push(c),
            }
        }
        let now = g.now;
        let (ready, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut g.held)
            .into_iter()
            .partition(|(at, _)| *at <= now);
        g.held = wait;
        out.extend(ready.into_iter().map(|(_, c)| c));
        out
    }

    fn cancel(&mut self, id: u64) {
        self.pending.remove(&id);
        lock(&self.shared).paced.remove(&id);
        self.inner.cancel(id);
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use wb_chctl::fake::{Scenario, scenarios_dir};
    use wb_chctl::{FakeChctl, VecSink};
    use wb_core::InlineDriver;

    fn services(scenario: &str) -> Services {
        let sc = Scenario::load(&scenarios_dir().join(scenario)).expect("scenario");
        let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
        let mut sv = Services::default();
        sv.jobs_driver = Some(Box::new(InlineDriver::new(fake)));
        sv
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn lifecycle_output_is_kept_and_passed_on() {
        let mut sv = services("local-dotenv-ok.toml");
        let mut t = Tap::default();
        assert!(t.attach(&mut sv));
        assert!(!t.attach(&mut sv), "already on it");
        let a = args(&[
            "local",
            "clickhouse",
            "dotenv",
            "default",
            "--local",
            "--json",
        ]);
        let mut inv = Invocation::new(a.clone()).mutating();
        inv.cwd = Some("/fixture/acme".into());
        let d = sv.jobs_driver.as_mut().unwrap();
        d.submit(Request { id: 3, inv });
        let ids: Vec<u64> = d.drain().into_iter().map(|c| c.id).collect();
        assert_eq!(ids, [3]);
        let got = t.take(&a, Some(&"/fixture/acme".into())).expect("tapped");
        assert!(got.result.unwrap().contains(".env.local"));
        assert!(t.take(&a, Some(&"/fixture/acme".into())).is_none());
    }

    #[test]
    fn own_reads_never_reach_the_runner() {
        let mut sv = services("local-start-ok.toml");
        let mut t = Tap::default();
        let id = t.read(Invocation::new(["local", "clickhouse", "configs"]).json());
        t.attach(&mut sv);
        let runner = sv.jobs_driver.as_mut().unwrap().drain();
        assert!(runner.is_empty());
        let reads = t.reads();
        assert_eq!(reads.len(), 1);
        assert_eq!(reads[0].0, id);
        assert!(reads[0].1.as_ref().unwrap().contains("low-memory.xml"));
    }

    #[test]
    fn pacing_holds_mutating_completions() {
        let mut sv = services("local-start-ok.toml");
        let mut t = Tap::default();
        t.attach(&mut sv);
        t.set_pace(Some(1.0));
        let inv = Invocation::new(["local", "clickhouse", "start", "dev", "--json"]).mutating();
        sv.jobs_driver
            .as_mut()
            .unwrap()
            .submit(Request { id: 9, inv });
        assert!(sv.jobs_driver.as_mut().unwrap().drain().is_empty());
        assert_eq!(t.next_release(), Some(1.0));
        t.set_now(1.0);
        assert_eq!(sv.jobs_driver.as_mut().unwrap().drain().len(), 1);
    }

    #[test]
    fn a_replaced_driver_is_wrapped_again() {
        let mut sv = services("local-start-ok.toml");
        let mut t = Tap::default();
        t.attach(&mut sv);
        sv.jobs_driver = services("local-start-ok.toml").jobs_driver;
        assert!(t.attach(&mut sv));
        assert!(wanted(&args(&["local", "install", "25.12", "--json"])));
        assert!(!wanted(&args(&["local", "clickhouse", "list", "--json"])));
    }
}
