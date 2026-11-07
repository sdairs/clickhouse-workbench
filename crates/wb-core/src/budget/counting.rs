//! [`Counting`]: a `Chctl` that records every invocation that reaches it with its budget token,
//! placed between the budget and the fake in tests so they see exactly what was spawned.

use std::sync::{Arc, Mutex, PoisonError};

use wb_chctl::{BudgetTicket, Chctl, ChctlError, Invocation, LineStream, Output};

/// One invocation that reached the spawner.
#[derive(Clone, Debug, PartialEq)]
pub struct Spawned {
    pub args: Vec<String>,
    pub ticket: Option<BudgetTicket>,
}

impl Spawned {
    pub fn is_cloud(&self) -> bool {
        self.args.first().is_some_and(|a| a == "cloud")
    }
}

/// Records, then forwards to `inner`.
pub struct Counting {
    inner: Arc<dyn Chctl>,
    spawned: Mutex<Vec<Spawned>>,
}

impl Counting {
    pub fn new(inner: Arc<dyn Chctl>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            spawned: Mutex::new(Vec::new()),
        })
    }

    /// Every invocation so far, in order.
    pub fn spawned(&self) -> Vec<Spawned> {
        self.spawned
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Cloud invocations that arrived without a token: the budget was bypassed.
    pub fn unbudgeted(&self) -> Vec<Spawned> {
        self.spawned()
            .into_iter()
            .filter(|s| s.is_cloud() && s.ticket.is_none())
            .collect()
    }

    fn note(&self, inv: &Invocation) {
        self.spawned
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Spawned {
                args: inv.redacted_args(),
                ticket: inv.budget,
            });
    }
}

#[async_trait::async_trait]
impl Chctl for Counting {
    async fn run(&self, inv: Invocation) -> Result<Output, ChctlError> {
        self.note(&inv);
        self.inner.run(inv).await
    }

    async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError> {
        self.note(&inv);
        self.inner.stream_lines(inv).await
    }

    fn version(&self) -> &semver::Version {
        self.inner.version()
    }
}

/// The most Cloud spawns in any window of `secs` seconds, by grant time.
pub fn max_in_window(spawned: &[Spawned], secs: f64) -> usize {
    let mut at: Vec<f64> = spawned
        .iter()
        .filter_map(|s| s.ticket.map(|t| t.granted_at))
        .collect();
    at.sort_by(f64::total_cmp);
    let mut best = 0;
    let mut lo = 0;
    for hi in 0..at.len() {
        while at[hi] - at[lo] >= secs {
            lo += 1;
        }
        best = best.max(hi - lo + 1);
    }
    best
}
