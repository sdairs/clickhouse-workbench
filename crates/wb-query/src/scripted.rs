//! [`ScriptedTransport`] (feature `fake`): replays scripted [`QueryEvent`]s with delays, so UI
//! issues can test query flows before `FakeClickHouse` (WB-024-b) exists.
//!
//! Delays use `tokio::time`, so tests with a paused clock (`#[tokio::test(start_paused = true)]`)
//! run them virtually. Each `execute` takes the next queued script; with none left it streams
//! `Finished` with no rows. `cancel` stops a running replay and sends
//! `Failed(Cancelled { may_complete: false })`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::task::JoinHandle;

use crate::error::QueryError;
use crate::transport::{Caps, Finish, QueryEvent, QueryRequest, QueryStream, QueryTransport};

/// One scripted query: events with the delay before each.
pub type Script = Vec<(Duration, QueryEvent)>;

#[derive(Default)]
struct Inner {
    scripts: VecDeque<Script>,
    requests: Vec<QueryRequest>,
    cancels: Vec<String>,
    running: HashMap<String, (JoinHandle<()>, tokio::sync::mpsc::Sender<QueryEvent>)>,
}

/// A transport that replays scripts. See the module docs.
pub struct ScriptedTransport {
    caps: Caps,
    inner: Arc<Mutex<Inner>>,
}

impl ScriptedTransport {
    pub fn new(script: Script, caps: Caps) -> Self {
        let t = ScriptedTransport {
            caps,
            inner: Arc::default(),
        };
        t.push_script(script);
        t
    }

    /// Queue a script for a later `execute`.
    pub fn push_script(&self, script: Script) {
        self.lock().scripts.push_back(script);
    }

    /// Builder form of [`push_script`](Self::push_script).
    pub fn then(self, script: Script) -> Self {
        self.push_script(script);
        self
    }

    /// Every request `execute` received, in order.
    pub fn requests(&self) -> Vec<QueryRequest> {
        self.lock().requests.clone()
    }

    /// Every query id `cancel` received, in order.
    pub fn cancels(&self) -> Vec<String> {
        self.lock().cancels.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl QueryTransport for ScriptedTransport {
    async fn execute(&self, q: QueryRequest) -> Result<QueryStream, QueryError> {
        let query_id = q.query_id.clone();
        let script = {
            let mut inner = self.lock();
            inner.requests.push(q);
            inner.scripts.pop_front()
        };
        let script = script
            .unwrap_or_else(|| vec![(Duration::ZERO, QueryEvent::Finished(Finish::default()))]);
        let (tx, stream) = QueryStream::channel(query_id.clone(), 64);
        let sender = tx.clone();
        let inner = self.inner.clone();
        let id = query_id.clone();
        // Hold the lock until the task is registered, so its own removal always comes after.
        let mut guard = self.lock();
        let task = tokio::spawn(async move {
            for (delay, ev) in script {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                if sender.send(ev).await.is_err() {
                    break;
                }
            }
            inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .running
                .remove(&id);
        });
        guard.running.insert(query_id, (task, tx));
        drop(guard);
        Ok(stream)
    }

    async fn cancel(&self, query_id: &str) -> Result<(), QueryError> {
        let running = {
            let mut inner = self.lock();
            inner.cancels.push(query_id.to_string());
            inner.running.remove(query_id)
        };
        if let Some((task, tx)) = running {
            task.abort();
            let _ = tx
                .send(QueryEvent::Failed(QueryError::Cancelled {
                    may_complete: false,
                }))
                .await;
        }
        Ok(())
    }

    fn capabilities(&self) -> Caps {
        self.caps
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use tokio::time::Instant;

    use super::*;
    use crate::result::Schema;
    use crate::transport::collect;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[tokio::test(start_paused = true)]
    async fn replays_in_order_with_virtual_delays() {
        let t = ScriptedTransport::new(
            vec![
                (ms(0), QueryEvent::Schema(Arc::new(Schema::default()))),
                (ms(500), QueryEvent::Capped { at: 7 }),
                (ms(1500), QueryEvent::Finished(Finish::default())),
            ],
            Caps::HTTP,
        );
        let t0 = Instant::now();
        let q = QueryRequest::internal("SELECT 1", BTreeMap::new());
        let mut s = t.execute(q.clone()).await.unwrap();
        assert_eq!(s.query_id, q.query_id);
        assert!(matches!(s.next().await, Some(QueryEvent::Schema(_))));
        assert!(matches!(s.next().await, Some(QueryEvent::Capped { at: 7 })));
        assert_eq!(t0.elapsed(), ms(500));
        assert!(matches!(s.next().await, Some(QueryEvent::Finished(_))));
        assert_eq!(t0.elapsed(), ms(2000));
        assert!(s.next().await.is_none());
        assert_eq!(t.requests(), vec![q]);
        assert_eq!(t.capabilities(), Caps::HTTP);
    }

    #[tokio::test(start_paused = true)]
    async fn queued_scripts_and_cancel() {
        let t = ScriptedTransport::new(
            vec![(ms(10_000), QueryEvent::Finished(Finish::default()))],
            Caps::QUERY_API,
        )
        .then(vec![(ms(1), QueryEvent::Capped { at: 1 })]);
        let a = QueryRequest::user("SELECT 1");
        let mut sa = t.execute(a.clone()).await.unwrap();
        t.cancel(&a.query_id).await.unwrap();
        assert_eq!(
            sa.next().await,
            Some(QueryEvent::Failed(QueryError::Cancelled {
                may_complete: false
            }))
        );
        assert_eq!(t.cancels(), vec![a.query_id.clone()]);
        let rs = collect(&t, QueryRequest::user("SELECT 2")).await.unwrap();
        assert!(rs.is_capped());
        // Scripts exhausted: an empty, finished result.
        let rs = collect(&t, QueryRequest::user("SELECT 3")).await.unwrap();
        assert_eq!(rs.len(), 0);
        assert_eq!(t.requests().len(), 3);
    }
}
