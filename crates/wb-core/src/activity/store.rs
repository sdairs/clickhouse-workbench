//! [`ActivityStore`]: every source record by identity, the events derived from them, and each
//! source instance's health. The Activity tab, the Service page's Activity tab and the Fleet's
//! "Recent activity" strip all read one store (in `wb-app`'s `AppState::activity`).
//!
//! Each [`ActivityStore::ingest`] stores the batch's records (a record with a known identity
//! replaces the old one: a journal `end` line replaces its `start`), re-derives the events with
//! [`super::dedup::derive`], and bumps the revision [`ActivityStore::subscribe`] hands out (views
//! and WB-047 wait on it).

use std::collections::{BTreeMap, HashMap, HashSet};

use tokio::sync::watch;

use super::dedup::{Summarize, default_summary, derive};
use super::{
    ActivityEvent, ActivityFilter, CAPACITY, Context, EventId, SourceBatch, SourceHealth,
    SourceKind, SourceRecord,
};

/// What an ingest changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IngestOutcome {
    /// Events that weren't there before.
    pub new: Vec<EventId>,
    /// Events that gained a source record or a child.
    pub merged: Vec<EventId>,
}

pub struct ActivityStore {
    records: BTreeMap<(SourceKind, String), SourceRecord>,
    events: Vec<ActivityEvent>,
    index: HashMap<EventId, usize>,
    health: BTreeMap<String, SourceHealth>,
    ctx: Context,
    summarize: Summarize,
    capacity: usize,
    revision: u64,
    tx: watch::Sender<u64>,
}

impl Default for ActivityStore {
    fn default() -> Self {
        Self::new(CAPACITY)
    }
}

impl std::fmt::Debug for ActivityStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActivityStore")
            .field("records", &self.records.len())
            .field("events", &self.events.len())
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

impl ActivityStore {
    /// A store keeping at most `capacity` events (the oldest drop).
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = watch::channel(0);
        ActivityStore {
            records: BTreeMap::new(),
            events: Vec::new(),
            index: HashMap::new(),
            health: BTreeMap::new(),
            ctx: Context::default(),
            summarize: default_summary,
            capacity: capacity.max(1),
            revision: 0,
            tx,
        }
    }

    /// How command records are summarized (the app passes the Fleet's phrasing).
    pub fn set_summarizer(&mut self, f: Summarize) {
        self.summarize = f;
        self.rederive();
    }

    pub fn context(&self) -> &Context {
        &self.ctx
    }

    /// Replaces what attribution knows (sessions, the app's query ids, the machine, names) and
    /// re-derives when it changed.
    pub fn set_context(&mut self, ctx: Context) -> bool {
        let same = self.ctx.sessions == ctx.sessions
            && self.ctx.app_query_ids == ctx.app_query_ids
            && self.ctx.host_name == ctx.host_name
            && self.ctx.os_user == ctx.os_user
            && self.ctx.names == ctx.names;
        if same {
            return false;
        }
        self.ctx = ctx;
        self.rederive();
        true
    }

    /// Adds `query_id`s the SQL editor ran (rule 3).
    pub fn note_app_queries(&mut self, ids: impl IntoIterator<Item = String>) -> bool {
        let before = self.ctx.app_query_ids.len();
        self.ctx.app_query_ids.extend(ids);
        if self.ctx.app_query_ids.len() == before {
            return false;
        }
        self.rederive();
        true
    }

    /// Stores `batch` and re-derives. Records beyond twice the capacity drop, oldest first.
    pub fn ingest(&mut self, batch: SourceBatch) -> IngestOutcome {
        let before: HashMap<EventId, (usize, usize)> = self
            .events
            .iter()
            .map(|e| (e.id.clone(), (e.sources.len(), e.children.len())))
            .collect();
        let mut touched = false;
        if let Some((kind, prefix)) = &batch.replace {
            let n = self.records.len();
            self.records
                .retain(|(k, key), _| !(k == kind && key.starts_with(prefix.as_str())));
            touched |= n != self.records.len();
        }
        for r in batch.records {
            let id = (r.kind(), r.key());
            if self.records.get(&id) != Some(&r) {
                self.records.insert(id, r);
                touched = true;
            }
        }
        let limit = self.capacity.saturating_mul(2);
        if self.records.len() > limit {
            let mut by_age: Vec<((SourceKind, String), i64)> = self
                .records
                .iter()
                .map(|(k, r)| (k.clone(), r.at()))
                .collect();
            by_age.sort_by_key(|(_, at)| *at);
            for (k, _) in by_age.into_iter().take(self.records.len() - limit) {
                self.records.remove(&k);
            }
        }
        if let Some(h) = batch.health {
            touched |= self.set_health(h);
        }
        if touched {
            self.rederive();
        }
        let mut out = IngestOutcome::default();
        for e in &self.events {
            match before.get(&e.id) {
                None => out.new.push(e.id.clone()),
                Some(&(s, c)) if e.sources.len() > s || e.children.len() > c => {
                    out.merged.push(e.id.clone());
                }
                Some(_) => {}
            }
        }
        out
    }

    /// Sets one source instance's health; true when it changed. Bumps the revision itself.
    pub fn set_health(&mut self, h: SourceHealth) -> bool {
        if self.health.get(&h.name) == Some(&h) {
            return false;
        }
        self.health.insert(h.name.clone(), h);
        self.bump();
        true
    }

    /// Forgets a source instance's health (a target that left the inventory).
    pub fn remove_health(&mut self, name: &str) -> bool {
        let gone = self.health.remove(name).is_some();
        if gone {
            self.bump();
        }
        gone
    }

    fn rederive(&mut self) {
        let records: Vec<&SourceRecord> = self.records.values().collect();
        self.events = derive(&records, &self.ctx, self.summarize, self.capacity);
        self.index = self
            .events
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect();
        self.bump();
    }

    fn bump(&mut self) {
        self.revision += 1;
        self.tx.send_replace(self.revision);
    }

    /// Top-level events passing `f`, newest first (children are listed under their parent).
    pub fn query(&self, f: &ActivityFilter) -> Vec<&ActivityEvent> {
        self.events
            .iter()
            .filter(|e| e.parent.is_none())
            .filter(|e| f.matches(e, &self.children(e)))
            .collect()
    }

    /// `e`'s children, oldest first.
    pub fn children(&self, e: &ActivityEvent) -> Vec<&ActivityEvent> {
        let mut v: Vec<&ActivityEvent> = e.children.iter().filter_map(|c| self.get(c)).collect();
        v.sort_by_key(|c| c.at);
        v
    }

    pub fn get(&self, id: &str) -> Option<&ActivityEvent> {
        self.index.get(id).and_then(|&i| self.events.get(i))
    }

    /// Every event, children included, newest first.
    pub fn events(&self) -> &[ActivityEvent] {
        &self.events
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Every source instance, by name.
    pub fn health(&self) -> Vec<SourceHealth> {
        self.health.values().cloned().collect()
    }

    pub fn health_of(&self, name: &str) -> Option<&SourceHealth> {
        self.health.get(name)
    }

    /// The names of the source instances that hold records or health.
    pub fn source_names(&self) -> HashSet<String> {
        self.health.keys().cloned().collect()
    }

    /// Changes on every ingest that changed something.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The revision counter, for views and WB-047's watcher.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.tx.subscribe()
    }

    /// Forgets every record of `kind` (a wider first load re-reads them).
    pub fn forget(&mut self, kind: SourceKind) {
        let n = self.records.len();
        self.records.retain(|(k, _), _| *k != kind);
        if n != self.records.len() {
            self.rederive();
        }
    }
}
