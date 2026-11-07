//! A [`Driver`] wrapper on the job runner's driver that keeps the stdout (or the envelope) of each
//! `local postgres start|stop|stop-all|remove|dotenv` run, because the runner keeps no command
//! output and this feature needs `start`'s password and `dotenv`'s vars. WB-013's tap does the same
//! for ClickHouse; the two (and WB-014's) compose in any order, each passing the rest on.
//!
//! The stdout of a start holds the generated password in plaintext: [`Tap::take`] hands it over
//! once and drops it, and the feature decodes it straight into a `Secret`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use wb_chctl::ErrorEnvelope;
use wb_core::driver::{Completion, Driver, Request};

use crate::services::Services;

/// Stdout on success; the envelope (if any) on failure.
pub type Outcome = Result<String, Option<Box<ErrorEnvelope>>>;

/// One tapped run.
#[derive(Clone, Debug, PartialEq)]
pub struct Tapped {
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub result: Outcome,
}

type Shared = Arc<Mutex<Vec<Tapped>>>;

fn lock(m: &Shared) -> MutexGuard<'_, Vec<Tapped>> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The feature's half: what the wrapper on the driver tapped.
#[derive(Clone, Default)]
pub struct Tap {
    inner: Option<Shared>,
}

/// Whether `args` is a Postgres lifecycle command.
pub fn wanted(args: &[String]) -> bool {
    let at = |i: usize, w: &str| args.get(i).is_some_and(|a| a == w);
    at(0, "local")
        && at(1, "postgres")
        && ["start", "stop", "stop-all", "remove", "dotenv"]
            .iter()
            .any(|v| at(2, v))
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
        let shared = self.inner.take().unwrap_or_default();
        sv.jobs_driver = Some(Box::new(TapDriver {
            inner,
            pending: BTreeMap::new(),
            shared: shared.clone(),
        }));
        self.inner = Some(shared);
        true
    }

    /// Takes the newest tapped run of `args` in `cwd`, dropping older ones of it.
    pub fn take(&mut self, args: &[String], cwd: Option<&PathBuf>) -> Option<Tapped> {
        let m = self.inner.as_ref()?;
        let mut found = None;
        lock(m).retain(|t| {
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
    shared: Shared,
}

impl Driver for TapDriver {
    fn submit(&mut self, r: Request) {
        if wanted(&r.inv.args) {
            self.pending
                .insert(r.id, (r.inv.args.clone(), r.inv.cwd.clone()));
        }
        self.inner.submit(r);
    }

    fn drain(&mut self) -> Vec<Completion> {
        let done = self.inner.drain();
        for c in &done {
            if let Some((args, cwd)) = self.pending.remove(&c.id) {
                let result = match &c.result {
                    Ok(o) => Ok(o.stdout.clone()),
                    Err(e) => Err(e.envelope().map(Box::new)),
                };
                lock(&self.shared).push(Tapped { args, cwd, result });
            }
        }
        done
    }

    fn cancel(&mut self, id: u64) {
        self.pending.remove(&id);
        self.inner.cancel(id);
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use wb_chctl::fake::{Scenario, scenarios_dir};
    use wb_chctl::{FakeChctl, Invocation, VecSink};
    use wb_core::InlineDriver;

    #[test]
    fn postgres_lifecycle_output_is_kept_once_and_passed_on() {
        let sc = Scenario::load(&scenarios_dir().join("local-pg-mixed.toml")).unwrap();
        let mut sv = Services::default();
        sv.jobs_driver = Some(Box::new(InlineDriver::new(Arc::new(FakeChctl::new(
            sc,
            VecSink::new(),
        )))));
        let mut t = Tap::default();
        assert!(t.attach(&mut sv));
        assert!(!t.attach(&mut sv), "already on it");
        let a: Vec<String> = [
            "local",
            "postgres",
            "stop",
            "default",
            "--version",
            "18",
            "--json",
        ]
        .map(String::from)
        .into();
        let mut inv = Invocation::new(a.clone()).mutating();
        inv.cwd = Some("/fixture/acme".into());
        let d = sv.jobs_driver.as_mut().unwrap();
        d.submit(Request { id: 7, inv });
        assert_eq!(d.drain().len(), 1);
        let cwd = Some(PathBuf::from("/fixture/acme"));
        assert!(t.take(&a, cwd.as_ref()).unwrap().result.is_ok());
        assert!(t.take(&a, cwd.as_ref()).is_none());
        let list: Vec<String> = ["local", "postgres", "list", "--json"]
            .map(String::from)
            .into();
        assert!(!wanted(&list));
    }
}
