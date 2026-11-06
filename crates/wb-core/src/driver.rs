//! Drivers run the scheduler's invocations. [`TokioDriver`] runs them on a Tokio runtime and wakes
//! the UI when one lands; [`InlineDriver`] answers synchronously from `FakeChctl::respond_now`
//! during `poll`, so headless scenes and scripts see the same tree on every run.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc;

use wb_chctl::{Chctl, ChctlError, FakeChctl, Invocation, Output};

pub struct Request {
    pub id: u64,
    pub inv: Invocation,
}

pub struct Completion {
    pub id: u64,
    pub result: Result<Output, ChctlError>,
}

pub trait Driver: Send {
    fn submit(&mut self, r: Request);
    /// Every completion since the last drain.
    fn drain(&mut self) -> Vec<Completion>;
    /// Stops request `id` if it is still running: [`TokioDriver`] aborts its task, which drops
    /// the `run` future and with it kills the child. Its completion never lands. Drivers that
    /// answer at once ([`InlineDriver`]) have nothing to stop.
    fn cancel(&mut self, id: u64) {
        let _ = id;
    }
}

/// Answers each request at once with `FakeChctl::respond_now` (delays ignored).
pub struct InlineDriver {
    fake: Arc<FakeChctl>,
    done: Vec<Completion>,
}

impl InlineDriver {
    pub fn new(fake: Arc<FakeChctl>) -> Self {
        Self {
            fake,
            done: Vec::new(),
        }
    }

    pub fn fake(&self) -> &Arc<FakeChctl> {
        &self.fake
    }
}

impl Driver for InlineDriver {
    fn submit(&mut self, r: Request) {
        let result = self.fake.respond_now(&r.inv);
        self.done.push(Completion { id: r.id, result });
    }

    fn drain(&mut self) -> Vec<Completion> {
        std::mem::take(&mut self.done)
    }
}

/// Called from a worker thread when a completion lands (the Rune waker).
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Runs each request as a task on `handle` and calls `wake` when it finishes.
pub struct TokioDriver {
    handle: tokio::runtime::Handle,
    chctl: Arc<dyn Chctl>,
    wake: Wake,
    tx: mpsc::Sender<Completion>,
    rx: mpsc::Receiver<Completion>,
    /// Requests submitted and not yet drained, for `cancel`.
    tasks: BTreeMap<u64, tokio::task::AbortHandle>,
    /// Requests cancelled whose task may still have sent before the abort: their completions
    /// are dropped in `drain`.
    cancelled: BTreeMap<u64, tokio::task::AbortHandle>,
}

impl TokioDriver {
    pub fn new(handle: tokio::runtime::Handle, chctl: Arc<dyn Chctl>, wake: Wake) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            handle,
            chctl,
            wake,
            tx,
            rx,
            tasks: BTreeMap::new(),
            cancelled: BTreeMap::new(),
        }
    }

    pub fn chctl(&self) -> &Arc<dyn Chctl> {
        &self.chctl
    }
}

impl Driver for TokioDriver {
    fn submit(&mut self, r: Request) {
        let (chctl, tx, wake) = (self.chctl.clone(), self.tx.clone(), self.wake.clone());
        let id = r.id;
        let task = self.handle.spawn(async move {
            let result = chctl.run(r.inv).await;
            // The receiver is gone only when the app is shutting down.
            let _ = tx.send(Completion { id: r.id, result });
            wake();
        });
        self.tasks.insert(id, task.abort_handle());
    }

    fn drain(&mut self) -> Vec<Completion> {
        let done: Vec<Completion> = self
            .rx
            .try_iter()
            .filter(|c| {
                self.tasks.remove(&c.id);
                self.cancelled.remove(&c.id).is_none()
            })
            .collect();
        // An aborted task never sends. (One that sent just before its abort and lands after
        // this prune reaches the caller as an id it no longer knows, which callers drop.)
        self.cancelled.retain(|_, t| !t.is_finished());
        done
    }

    fn cancel(&mut self, id: u64) {
        if let Some(t) = self.tasks.remove(&id) {
            t.abort();
            self.cancelled.insert(id, t);
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use wb_chctl::VecSink;
    use wb_chctl::fake::{Scenario, scenarios_dir};

    use super::*;

    fn fake() -> Arc<FakeChctl> {
        let s = Scenario::load(&scenarios_dir().join("m0-demo.toml")).expect("scenario");
        Arc::new(FakeChctl::new(s, VecSink::new()))
    }

    fn list() -> Invocation {
        Invocation::new(["local", "clickhouse", "list"]).json()
    }

    #[test]
    fn inline_answers_during_submit() {
        let mut d = InlineDriver::new(fake());
        d.submit(Request { id: 7, inv: list() });
        let done = d.drain();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].id, 7);
        assert!(
            done[0]
                .result
                .as_ref()
                .is_ok_and(|o| o.stdout.contains("\"dev\""))
        );
        assert!(d.drain().is_empty());
    }

    #[test]
    fn tokio_driver_runs_on_the_runtime_and_wakes() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let woken = Arc::new(AtomicUsize::new(0));
        let w = woken.clone();
        let mut d = TokioDriver::new(
            rt.handle().clone(),
            fake(),
            Arc::new(move || {
                w.fetch_add(1, Ordering::SeqCst);
            }),
        );
        d.submit(Request { id: 1, inv: list() });
        d.submit(Request {
            id: 2,
            inv: Invocation::new(["nope"]),
        });
        let mut done = Vec::new();
        for _ in 0..200 {
            done.extend(d.drain());
            if done.len() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        done.sort_by_key(|c| c.id);
        assert_eq!(done.len(), 2);
        assert!(done[0].result.is_ok());
        assert!(matches!(done[1].result, Err(ChctlError::Usage { .. })));
        assert_eq!(woken.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn tokio_cancel_aborts_the_run_and_its_completion_never_lands() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let text = "name = \"t\"\nchctl_version = \"0.5.0\"\n\
                    [[rule]]\nargv = [\"slow\"]\nstdout_inline = \"x\"\ndelay_ms = 200\n";
        let sc = Scenario::parse(text, &wb_chctl::fake::fixtures_dir()).expect("scenario");
        let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
        let woken = Arc::new(AtomicUsize::new(0));
        let w = woken.clone();
        let mut d = TokioDriver::new(
            rt.handle().clone(),
            fake.clone(),
            Arc::new(move || {
                w.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let slow = || Invocation::new(["slow"]);
        d.submit(Request { id: 1, inv: slow() });
        d.submit(Request { id: 2, inv: slow() });
        std::thread::sleep(Duration::from_millis(20));
        d.cancel(1);
        // Cancelling an unknown or finished id is a no-op.
        d.cancel(99);
        let mut done = Vec::new();
        for _ in 0..100 {
            done.extend(d.drain());
            std::thread::sleep(Duration::from_millis(5));
        }
        let ids: Vec<u64> = done.iter().map(|c| c.id).collect();
        assert_eq!(ids, [2], "the cancelled run landed");
        assert_eq!(woken.load(Ordering::SeqCst), 1, "only the kept run woke");
        assert!(d.tasks.is_empty() && d.cancelled.is_empty());
    }

    #[test]
    fn inline_cancel_is_a_no_op() {
        let mut d = InlineDriver::new(fake());
        d.submit(Request { id: 3, inv: list() });
        d.cancel(3);
        assert_eq!(d.drain().len(), 1, "an inline answer is already in");
    }
}
