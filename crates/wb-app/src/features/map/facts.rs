//! The map's facts (WB-036 "Fetching", FU-21), fetched only while the Map tab is visible and
//! Cloud isn't dormant, for the targets the Map shows (Local, Remote, and the active
//! organization's Cloud services):
//!
//! - only *running* ClickHouse targets get facts; idle, stopped, unreachable and Postgres targets
//!   get none (a query or a read would wake or bill them) and keep their last facts, drawn stale
//!   with "as of HH:MM";
//! - running Cloud services are capped: the first [`PAGE`] by name, "Load 20 more" adds the next
//!   [`PAGE`] (reset each time the tab opens);
//! - a running Cloud service first reads its ClickPipes (`clickhousectl cloud clickpipe list`)
//!   into the shared `wb_core::FactsCache`, then its lineage graph (WB-035's cache when younger
//!   than 60 s, else a fetch through WB-035's source, which takes the cached ClickPipes and reads
//!   none) and, when the graph has `Routes` edges, its `system.clusters` rows;
//! - facts stay fresh for [`FRESH_FOR`] (10 minutes, the cache's TTL): reopening the Map within
//!   it reads nothing, it refreshes itself when they expire, and Refresh drops them.
//!
//! At most four targets fetch at once. A failure marks that target's facts stale; the map never
//! waits on one target.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use wb_chctl::{Chctl, ChctlError};
use wb_core::{Engine, FactKind, Location, Status, Target, TargetId};
use wb_lineage::infra::{ClusterRow, ConsumerLink, InfraInputs, InfraTarget, Lane, PairLink};
use wb_lineage::{ClickPipeRow, EdgeKind, ExtractOptions, Graph, extract};
use wb_query::transport::{QueryRequest, QueryTransport, collect};

use crate::features::lineage::source::{self, FetchWarning, LineageSource, PipesFact, PipesFetch};
use crate::state::AppState;

/// Facts younger than this are not fetched again (the shared cache's 10 minutes).
pub const FRESH_FOR: f64 = wb_core::facts_cache::TTL;
/// WB-035's own lineage cache is used when younger than this.
pub const LINEAGE_FRESH_FOR: f64 = 60.0;
/// Targets fetching at once.
pub const MAX_INFLIGHT: usize = 4;
/// Running Cloud services that get facts per open, and per "Load 20 more".
pub const PAGE: usize = 20;

/// One target's facts.
#[derive(Clone, Default)]
pub struct Entry {
    pub graph: Option<Arc<Graph>>,
    pub clusters: Vec<ClusterRow>,
    /// `clickpipe list` rows read on their own (a Cloud service that isn't queried).
    pub pipes: Option<Vec<ClickPipeRow>>,
    /// App time of the last landed fetch.
    pub fetched_at: Option<f64>,
    /// "12:04": the wall-clock time (UTC) of the last fetch that brought facts.
    pub as_of: Option<String>,
    /// The last fetch failed: its message.
    pub error: Option<String>,
    /// `clickpipe list` exited 4.
    pub pipes_need_sign_in: bool,
    pub loading: bool,
    /// Bumped by Refresh: a fetch that started before it lands but doesn't count as fresh.
    pub epoch: u64,
}

impl Entry {
    pub fn has_facts(&self) -> bool {
        self.graph.is_some() || self.pipes.is_some()
    }
}

/// What a fetch brought back.
pub struct Landed {
    pub target: TargetId,
    pub epoch: u64,
    pub graph: Option<Result<Arc<Graph>, String>>,
    pub clusters: Option<Result<Vec<ClusterRow>, String>>,
    /// `clickpipe list` on its own.
    pub pipes: Option<Result<Vec<ClickPipeRow>, ChctlError>>,
    /// The lineage fetch's ClickPipes said exit 4.
    pub pipes_need_sign_in: bool,
    /// Other ClickPipes failures, for a toast.
    pub pipes_failed: Option<String>,
}

/// `AppState::map.facts`.
pub struct Facts {
    pub entries: BTreeMap<TargetId, Entry>,
    /// Bumped whenever an entry changes (the map re-derives).
    pub generation: u64,
    tx: Sender<Landed>,
    rx: Mutex<Receiver<Landed>>,
}

impl Default for Facts {
    fn default() -> Self {
        let (tx, rx) = channel();
        Facts {
            entries: BTreeMap::new(),
            generation: 0,
            tx,
            rx: Mutex::new(rx),
        }
    }
}

impl Facts {
    pub fn inflight(&self) -> usize {
        self.entries.values().filter(|e| e.loading).count()
    }

    fn take(&self) -> Vec<Landed> {
        let rx = self.rx.lock().unwrap_or_else(PoisonError::into_inner);
        rx.try_iter().collect()
    }
}

/// What the map does with a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// ClickPipes (a Cloud service), then lineage and clusters over its transport.
    Query,
    /// Nothing (Postgres, idle, stopped, unreachable, unknown): last facts stay, stale.
    Skip,
}

/// Only running ClickHouse targets get facts (FU-21: never idle or stopped Cloud services).
pub fn plan(t: &Target) -> Plan {
    match (t.kind, t.status) {
        (Engine::Postgres, _) => Plan::Skip,
        (_, Status::Running) => Plan::Query,
        _ => Plan::Skip,
    }
}

/// The targets the Map shows: every non-Cloud target and the active organization's Cloud ones,
/// by id.
pub fn shown_targets(s: &AppState) -> Vec<&Target> {
    let mut v: Vec<&Target> = s
        .inventory
        .store
        .iter()
        .filter(|t| s.inventory.in_active_scope(t))
        .collect();
    v.sort_by(|a, b| a.id.cmp(&b.id));
    v
}

/// The active organization's running Cloud services, by name: what the cap counts.
pub fn running_cloud(s: &AppState) -> Vec<&Target> {
    let mut v: Vec<&Target> = shown_targets(s)
        .into_iter()
        .filter(|t| matches!(t.id, TargetId::CloudService { .. }) && plan(t) == Plan::Query)
        .collect();
    v.sort_by(|a, b| (&a.display_name, a.id.key()).cmp(&(&b.display_name, b.id.key())));
    v
}

/// The targets whose facts the Map reads now: running local and remote targets, and the first
/// `limit` running Cloud services.
pub fn wanted(s: &AppState) -> Vec<Target> {
    let mut v: Vec<Target> = shown_targets(s)
        .into_iter()
        .filter(|t| plan(t) == Plan::Query && !matches!(t.id, TargetId::CloudService { .. }))
        .cloned()
        .collect();
    v.extend(running_cloud(s).into_iter().take(s.map.limit).cloned());
    v
}

/// Whether `t`'s ClickPipes are in the shared cache and fresh.
fn pipes_fresh(s: &AppState, t: &TargetId) -> bool {
    s.inventory
        .facts
        .is_fresh(t, FactKind::ClickPipes, s.map.now)
}

/// Whether `t`'s lineage facts are fresh: in the shared cache, or a failed fetch not yet
/// [`FRESH_FOR`] old.
fn query_fresh(s: &AppState, t: &TargetId) -> bool {
    let now = s.map.now;
    s.inventory.facts.is_fresh(t, FactKind::Lineage, now)
        || s.map
            .facts
            .entries
            .get(t)
            .and_then(|e| e.fetched_at)
            .is_some_and(|at| now - at < FRESH_FOR)
}

/// When the first wanted target's facts stop being fresh (the Map's slow auto refresh).
pub fn next_expiry(s: &AppState) -> Option<f64> {
    let cache = &s.inventory.facts;
    wanted(s)
        .iter()
        .flat_map(|t| {
            let entry = s
                .map
                .facts
                .entries
                .get(&t.id)
                .and_then(|e| e.fetched_at)
                .map(|at| at + FRESH_FOR);
            let pipes = cache
                .fetched_at(&t.id, FactKind::ClickPipes)
                .map(|at| at + FRESH_FOR);
            [entry, pipes]
        })
        .flatten()
        .reduce(f64::min)
}

/// Refresh: drops the shown targets' cached facts, so the next poll reads them again.
pub fn refresh(s: &mut AppState) {
    let ids: Vec<TargetId> = shown_targets(s).iter().map(|t| t.id.clone()).collect();
    for id in ids {
        s.inventory.facts.invalidate(&id);
        if let Some(e) = s.map.facts.entries.get_mut(&id) {
            e.fetched_at = None;
            e.epoch += 1;
            e.loading = false;
        }
        if let Some(c) = s.lineage.cache.get_mut(&id) {
            c.stale = true;
        }
    }
    s.map.facts.generation += 1;
}

/// "Load 20 more": the next [`PAGE`] running Cloud services.
pub fn load_more(s: &mut AppState) {
    s.map.limit += PAGE;
}

/// Whether `t`'s facts are from an older fetch: it isn't answering now, or its last fetch failed.
pub fn is_stale(t: &Target, e: &Entry) -> bool {
    e.has_facts() && (e.error.is_some() || plan(t) != Plan::Query)
}

/// The `system.clusters` read for `clusters`.
pub fn clusters_sql(clusters: &[String]) -> String {
    let list: Vec<String> = clusters
        .iter()
        .map(|c| format!("'{}'", c.replace('\\', "\\\\").replace('\'', "\\'")))
        .collect();
    format!(
        "SELECT cluster, shard_num, replica_num, host_name, port, is_local FROM system.clusters \
         WHERE cluster IN ({})",
        list.join(", ")
    )
}

/// The clusters a graph's Distributed tables route through.
pub fn routed_clusters(g: &Graph) -> Vec<String> {
    let set: BTreeSet<String> = g
        .edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Routes)
        .filter_map(|e| e.label.clone().filter(|c| !c.is_empty()))
        .collect();
    set.into_iter().collect()
}

/// The wall-clock "HH:MM" (UTC, as the Fleet shows times).
fn hhmm(t: SystemTime) -> String {
    let hms = wb_core::command_log::utc_hms(t);
    hms.get(..5).unwrap_or(&hms).to_owned()
}

/// Starts fetches for every [`wanted`] target whose facts are missing or older than
/// [`FRESH_FOR`], up to [`MAX_INFLIGHT`] at once; nothing while Cloud is dormant (hidden, or
/// unfocused past a minute). Returns whether it started any.
pub fn schedule(s: &mut AppState) -> bool {
    if s.inventory.scheduler.background_paused() {
        return false;
    }
    let mut started = false;
    for t in wanted(s) {
        if s.map.facts.inflight() >= MAX_INFLIGHT {
            break;
        }
        if s.map.facts.entries.get(&t.id).is_some_and(|e| e.loading) {
            continue;
        }
        if matches!(t.id, TargetId::CloudService { .. }) && !pipes_fresh(s, &t.id) {
            start_pipes(s, &t);
            started = true;
        } else if !query_fresh(s, &t.id) {
            start_query(s, &t);
            started = true;
        }
    }
    started
}

/// WB-035's cached graph for `t`, when younger than [`LINEAGE_FRESH_FOR`] and not marked stale.
fn lineage_cached(s: &AppState, t: &TargetId) -> Option<(Arc<Graph>, Vec<FetchWarning>)> {
    let c = s.lineage.cache.get(t)?;
    let d = c.data.as_ref()?;
    (!c.stale && s.lineage.now - c.fetched_at < LINEAGE_FRESH_FOR)
        .then(|| (d.graph.clone(), d.warnings.clone()))
}

/// The chctl the map reads ClickPipes with: the auth-aware runner, else the scenario's fake.
fn chctl(s: &AppState) -> Option<Arc<dyn Chctl>> {
    crate::features::cloud_auth::aware_chctl(s)
        .or_else(|| s.services.fake().map(|f| f.clone() as Arc<dyn Chctl>))
}

fn empty_landed(target: TargetId, epoch: u64) -> Landed {
    Landed {
        target,
        epoch,
        graph: None,
        clusters: None,
        pipes: None,
        pipes_need_sign_in: false,
        pipes_failed: None,
    }
}

/// Runs `job` on the worker runtime (or a one-off one) and sends what it brings back.
fn spawn<F>(s: &AppState, job: F)
where
    F: std::future::Future<Output = Landed> + Send + 'static,
{
    let handle = s.services.runtime_handle();
    let tx = s.map.facts.tx.clone();
    let waker = s.services.waker();
    std::thread::spawn(move || {
        let landed = match handle {
            Some(h) => h.block_on(job),
            None => match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt.block_on(job),
                Err(e) => {
                    log::warn!("map: no runtime: {e}");
                    return;
                }
            },
        };
        if tx.send(landed).is_ok()
            && let Some(w) = waker
        {
            w();
        }
    });
}

/// A running Cloud service's ClickPipes, into the shared cache.
fn start_pipes(s: &mut AppState, t: &Target) {
    let TargetId::CloudService { org, id } = &t.id else {
        return;
    };
    let Some(chctl) = chctl(s) else {
        // No chctl: nothing to read them with; the lineage fetch goes without.
        let now = s.map.now;
        s.inventory
            .facts
            .put(&t.id, FactKind::ClickPipes, PipesFact::default(), now);
        return;
    };
    let fetch = PipesFetch {
        chctl,
        org: org.clone(),
        service: id.clone(),
        cwd: crate::features::cloud_auth::cloud_cwd(s),
    };
    let entry = s.map.facts.entries.entry(t.id.clone()).or_default();
    entry.loading = true;
    let mut out = empty_landed(t.id.clone(), entry.epoch);
    spawn(s, async move {
        out.pipes = Some(
            wb_chctl::json::<Vec<ClickPipeRow>>(fetch.chctl.as_ref(), fetch.invocation()).await,
        );
        out
    });
}

/// A running target's lineage graph and clusters (its ClickPipes come from the cache).
fn start_query(s: &mut AppState, t: &Target) {
    let target = t.id.clone();
    let entry = s.map.facts.entries.entry(target.clone()).or_default();
    entry.loading = true;
    let epoch = entry.epoch;
    let (cached, lineage): (_, Option<Arc<dyn LineageSource>>) = match lineage_cached(s, &t.id) {
        Some(c) => (Some(c), None),
        None => (None, Some((s.lineage.source)(s, &t.id))),
    };
    let resolver = s.query.resolver.clone();
    let tt = t.clone();
    let transport = move || {
        resolver(&tt)
            .map(|r| r.transport)
            .map_err(|e| e.to_string())
    };
    let job = async move {
        let mut out = empty_landed(target.clone(), epoch);
        let (graph, warnings) = match (cached, lineage) {
            (Some((g, w)), _) => (g, w),
            (None, Some(src)) => match src.fetch(&target).await {
                Ok(f) => (
                    Arc::new(extract(&f.inputs, &ExtractOptions::default())),
                    f.warnings,
                ),
                Err(e) => {
                    out.graph = Some(Err(e.summary()));
                    return out;
                }
            },
            (None, None) => return out,
        };
        for w in &warnings {
            match w {
                FetchWarning::PipesNeedSignIn => out.pipes_need_sign_in = true,
                FetchWarning::PipesFailed(m) => out.pipes_failed = Some(m.clone()),
                FetchWarning::Capped(_) => {}
            }
        }
        let routed = routed_clusters(&graph);
        out.graph = Some(Ok(graph));
        if !routed.is_empty() {
            out.clusters = Some(match transport() {
                Ok(tr) => clusters(tr.as_ref(), &routed).await,
                Err(e) => Err(e),
            });
        }
        out
    };
    spawn(s, job);
}

async fn clusters(t: &dyn QueryTransport, names: &[String]) -> Result<Vec<ClusterRow>, String> {
    let q = QueryRequest::internal(clusters_sql(names), BTreeMap::new()).tag("map");
    let rs = collect(t, q).await.map_err(|e| e.to_string())?;
    source::decode::<ClusterRow>(&rs).map_err(|e| e.summary())
}

/// Lands finished fetches. Returns whether any did.
pub fn drain(s: &mut AppState) -> bool {
    let landed = s.map.facts.take();
    if landed.is_empty() {
        return false;
    }
    let now = s.map.now;
    let stamp = hhmm(s.map.clock.unwrap_or_else(SystemTime::now));
    for l in landed {
        let name = crate::features::lineage::target_name(s, &l.target);
        let current = s
            .map
            .facts
            .entries
            .get(&l.target)
            .is_none_or(|e| e.epoch == l.epoch);
        if !current {
            // Started before a Refresh: the refetch is already on its way.
            continue;
        }
        let mut toast = l.pipes_failed.clone();
        let pipes_phase = l.pipes.is_some();
        if let Some(r) = &l.pipes {
            let fact = PipesFact::of(r);
            s.inventory
                .facts
                .put(&l.target, FactKind::ClickPipes, fact, now);
        }
        if let Some(Ok(g)) = &l.graph {
            s.inventory
                .facts
                .put(&l.target, FactKind::Lineage, g.clone(), now);
        }
        if let Some(Ok(rows)) = &l.clusters {
            s.inventory
                .facts
                .put(&l.target, FactKind::Clusters, rows.clone(), now);
        }
        let e = s.map.facts.entries.entry(l.target.clone()).or_default();
        e.loading = false;
        if !pipes_phase {
            e.fetched_at = Some(now);
            e.error = None;
            e.pipes_need_sign_in = l.pipes_need_sign_in;
        }
        match l.graph {
            Some(Ok(g)) => {
                e.graph = Some(g);
                e.as_of = Some(stamp.clone());
            }
            Some(Err(m)) => e.error = Some(m),
            None => {}
        }
        match l.clusters {
            Some(Ok(rows)) => e.clusters = rows,
            Some(Err(m)) => e.error = Some(m),
            None => {}
        }
        match l.pipes {
            Some(Ok(rows)) => {
                e.pipes = Some(rows);
                e.pipes_need_sign_in = false;
                e.as_of = Some(stamp.clone());
            }
            Some(Err(ChctlError::AuthRequired { .. })) => e.pipes_need_sign_in = true,
            Some(Err(err)) => {
                e.error = Some(err.to_string());
                toast = Some(
                    err.envelope()
                        .map_or_else(|| err.to_string(), |env| env.message),
                );
            }
            None => {}
        }
        if let Some(body) = toast {
            s.toasts.push(crate::features::jobs::ToastSpec {
                key: format!("map-pipes-{}", l.target.key()),
                title: format!("Couldn't read ClickPipes for {name}"),
                body: Some(body),
                kind: crate::features::jobs::ToastKind::Failure,
                action: None,
            });
        }
    }
    s.map.facts.generation += 1;
    true
}

/// A scene's or test's facts for `t`, as a fetch that just landed at `as_of`.
pub fn prime(
    s: &mut AppState,
    t: &TargetId,
    graph: Option<Graph>,
    clusters: Vec<ClusterRow>,
    pipes: Option<Vec<ClickPipeRow>>,
    as_of: &str,
) {
    let e = s.map.facts.entries.entry(t.clone()).or_default();
    e.graph = graph.map(Arc::new);
    e.clusters = clusters;
    e.pipes = pipes;
    e.fetched_at = Some(s.map.now);
    e.as_of = Some(as_of.to_owned());
    e.error = None;
    e.loading = false;
    s.map.facts.generation += 1;
}

/// A target as the map reads it.
pub fn infra_target(t: &Target) -> InfraTarget {
    let lane = match t.location {
        Location::Local { .. } => Lane::Local,
        Location::Cloud { .. } => Lane::Cloud,
        Location::Remote { .. } => Lane::Remote,
    };
    InfraTarget {
        key: t.id.key(),
        label: t.display_name.clone(),
        lane,
        env: t.env.as_ref().map(|e| e.label().to_owned()),
        postgres: t.kind == Engine::Postgres,
        status: format!("{:?}", t.status).to_lowercase(),
        endpoints: t
            .endpoints
            .iter()
            .map(|e| (e.host.clone(), e.port))
            .collect(),
    }
}

/// Everything `infra::extract` reads, from the inventory, the facts, WB-037's pinned consumers
/// and WB-039's compare pairs.
pub fn inputs(s: &AppState) -> InfraInputs {
    let mut i = InfraInputs::default();
    for t in shown_targets(s) {
        let key = t.id.key();
        i.targets.push(infra_target(t));
        let Some(e) = s.map.facts.entries.get(&t.id) else {
            continue;
        };
        if let Some(g) = &e.graph {
            i.graphs.insert(key.clone(), (**g).clone());
        }
        if !e.clusters.is_empty() {
            i.clusters.insert(key.clone(), e.clusters.clone());
        }
        // `clickpipe list` rows win over a graph's own pipe nodes (`infra::extract`).
        if let Some(p) = &e.pipes {
            i.clickpipes.insert(key.clone(), p.clone());
        }
        // The last `clickpipe list` failed: pipe edges from older rows are drawn stale, as
        // the shared cache holds no live rows for them (FU-19).
        if e.pipes_need_sign_in {
            i.stale_pipes.insert(key.clone());
        }
        if is_stale(t, e) {
            i.stale.insert(key);
        }
    }
    let consumers = super::consumer_store(s);
    i.consumers = consumers
        .pins()
        .iter()
        .map(|p| ConsumerLink {
            target: p.target.key(),
            name: p.name.clone(),
            client: p.product.clone(),
        })
        .collect();
    let pairs = super::pair_store(s);
    i.pairs = pairs
        .pairs()
        .iter()
        .map(|p| PairLink {
            left: p.left.key(),
            right: p.right.key(),
        })
        .collect();
    i
}

/// "as of 12:04" per stale target key.
pub fn as_of(s: &AppState) -> BTreeMap<String, String> {
    shown_targets(s)
        .into_iter()
        .filter_map(|t| {
            let e = s.map.facts.entries.get(&t.id)?;
            (is_stale(t, e))
                .then(|| e.as_of.clone())
                .flatten()
                .map(|a| (t.id.key(), a))
        })
        .collect()
}
