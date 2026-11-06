//! A [`Driver`] wrapper that keeps a copy of the output of the few commands projects read but
//! don't issue themselves: `local init --json` (its `paths[]`, run as a WB-010 job whose runner
//! keeps no stdout) and `local clickhouse list --json` (its `project_scope.path`, chctl's own
//! spelling of the project, run by WB-006's refresh). Completions pass through unchanged.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use wb_core::driver::{Completion, Driver, Request};

/// One tapped successful run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tapped {
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub stdout: String,
}

/// What the drivers tapped since the last [`Tap::take`]; shared by the drivers and the state.
#[derive(Clone, Default)]
pub struct Tap(Arc<Mutex<Vec<Tapped>>>);

impl Tap {
    pub fn take(&self) -> Vec<Tapped> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn push(&self, t: Tapped) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(t);
    }

    /// `inner`, tapped into this.
    pub fn wrap(&self, inner: Box<dyn Driver>) -> Box<dyn Driver> {
        Box::new(TapDriver {
            inner,
            pending: BTreeMap::new(),
            tap: self.clone(),
        })
    }
}

/// `local init --json`.
pub const INIT: &[&str] = &["local", "init", "--json"];
/// `local clickhouse list --json` (not `--global`, which has no `project_scope`).
pub const LIST: &[&str] = &["local", "clickhouse", "list", "--json"];

fn wanted(args: &[String]) -> bool {
    [INIT, LIST].iter().any(|w| args.iter().eq(w.iter()))
}

struct TapDriver {
    inner: Box<dyn Driver>,
    pending: BTreeMap<u64, (Vec<String>, Option<PathBuf>)>,
    tap: Tap,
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
            if let Some((args, cwd)) = self.pending.remove(&c.id)
                && let Ok(out) = &c.result
            {
                self.tap.push(Tapped {
                    args,
                    cwd,
                    stdout: out.stdout.clone(),
                });
            }
        }
        done
    }

    fn cancel(&mut self, id: u64) {
        self.pending.remove(&id);
        self.inner.cancel(id);
    }
}
