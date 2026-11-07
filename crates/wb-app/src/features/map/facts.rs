//! The map's facts (WB-036 "Fetching"), fetched only while the Map tab is visible: for each
//! running ClickHouse target, its lineage graph (WB-035's cache when younger than 60 s, else a
//! fetch through WB-035's source) and, when the graph has `Routes` edges, its `system.clusters`
//! rows; for each Cloud service that isn't queried (idle, stopped, …), its ClickPipes through
//! `clickhousectl cloud clickpipe list`. At most four targets fetch at once; idle Cloud services
//! are never queried (a query wakes them), and stopped or unreachable targets keep their last
//! facts, drawn stale with "as of HH:MM". A failure marks that target's facts stale; the map never
//! waits on one target.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use wb_chctl::{Chctl, ChctlError};
use wb_core::{Engine, Location, Status, Target, TargetId};
use wb_lineage::infra::{ClusterRow, ConsumerLink, InfraInputs, InfraTarget, Lane, PairLink};
use wb_lineage::{ClickPipeRow, EdgeKind, ExtractOptions, Graph, extract};
use wb_query::transport::{QueryRequest, QueryTransport, collect};

use crate::features::lineage::source::{self, FetchWarning, LineageSource, PipesFetch};
use crate::state::AppState;

/// Facts younger than this are not fetched again.
pub const FRESH_FOR: f64 = 60.0;
/// Targets fetching at once.
pub const MAX_INFLIGHT: usize = 4;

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
}

impl Entry {
    pub fn has_facts(&self) -> bool {
        self.graph.is_some() || self.pipes.is_some()
    }
}

/// What a fetch brought back.
pub struct Landed {
    pub target: TargetId,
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
    /// Lineage (and clusters) over its transport.
    Query,
    /// A Cloud service not to query: its ClickPipes through chctl only.
    PipesOnly,
    /// Nothing (Postgres, stopped, unreachable, unknown): last facts stay, stale.
    Skip,
}

/// Running ClickHouse targets are queried; other Cloud services get ClickPipes only.
pub fn plan(t: &Target) -> Plan {
    match (t.kind, &t.id, t.status) {
        (Engine::Postgres, _, _) => Plan::Skip,
        (_, _, Status::Running) => Plan::Query,
        (_, TargetId::CloudService { .. }, _) => Plan::PipesOnly,
        _ => Plan::Skip,
    }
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

/// Starts fetches for every target whose facts are missing or older than [`FRESH_FOR`], up to
/// [`MAX_INFLIGHT`] at once. Returns whether it started any.
pub fn schedule(s: &mut AppState) -> bool {
    let now = s.map.now;
    let mut started = false;
    let mut targets: Vec<Target> = s.inventory.store.iter().cloned().collect();
    targets.sort_by(|a, b| a.id.cmp(&b.id));
    for t in targets {
        if s.map.facts.inflight() >= MAX_INFLIGHT {
            break;
        }
        let p = plan(&t);
        if p == Plan::Skip {
            continue;
        }
        let e = s.map.facts.entries.get(&t.id);
        let fresh =
            e.is_some_and(|e| e.loading || e.fetched_at.is_some_and(|at| now - at < FRESH_FOR));
        if fresh {
            continue;
        }
        start(s, &t, p);
        started = true;
    }
    started
}

/// WB-035's cached graph for `t`, when younger than [`FRESH_FOR`] and not marked stale.
fn lineage_cached(s: &AppState, t: &TargetId) -> Option<(Arc<Graph>, Vec<FetchWarning>)> {
    let c = s.lineage.cache.get(t)?;
    let d = c.data.as_ref()?;
    (!c.stale && s.lineage.now - c.fetched_at < FRESH_FOR)
        .then(|| (d.graph.clone(), d.warnings.clone()))
}

/// The chctl the map reads ClickPipes with: the auth-aware runner, else the scenario's fake.
fn chctl(s: &AppState) -> Option<Arc<dyn Chctl>> {
    crate::features::cloud_auth::aware_chctl(s)
        .or_else(|| s.services.fake().map(|f| f.clone() as Arc<dyn Chctl>))
}

fn start(s: &mut AppState, t: &Target, p: Plan) {
    let target = t.id.clone();
    let entry = s.map.facts.entries.entry(target.clone()).or_default();
    entry.loading = true;
    let pipes = match (&t.id, p, chctl(s)) {
        (TargetId::CloudService { org, id }, Plan::PipesOnly, Some(chctl)) => Some(PipesFetch {
            chctl,
            org: org.clone(),
            service: id.clone(),
            cwd: crate::features::cloud_auth::cloud_cwd(s),
        }),
        _ => None,
    };
    let (cached, lineage): (_, Option<Arc<dyn LineageSource>>) = match p {
        Plan::Query => match lineage_cached(s, &t.id) {
            Some(c) => (Some(c), None),
            None => (None, Some((s.lineage.source)(s, &t.id))),
        },
        _ => (None, None),
    };
    let resolver = s.query.resolver.clone();
    let tt = t.clone();
    let transport = move || {
        resolver(&tt)
            .map(|r| r.transport)
            .map_err(|e| e.to_string())
    };
    let handle = s.services.runtime_handle();
    let tx = s.map.facts.tx.clone();
    let waker = s.services.waker();
    let job = async move {
        let mut out = Landed {
            target: target.clone(),
            graph: None,
            clusters: None,
            pipes: None,
            pipes_need_sign_in: false,
            pipes_failed: None,
        };
        if let Some(p) = pipes {
            out.pipes =
                Some(wb_chctl::json::<Vec<ClickPipeRow>>(p.chctl.as_ref(), p.invocation()).await);
        }
        if p != Plan::Query {
            return out;
        }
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
        let e = s.map.facts.entries.entry(l.target.clone()).or_default();
        e.loading = false;
        e.fetched_at = Some(now);
        e.error = None;
        let mut toast = l.pipes_failed.clone();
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
        e.pipes_need_sign_in = l.pipes_need_sign_in;
        match l.pipes {
            Some(Ok(rows)) => {
                e.pipes = Some(rows);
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
    let mut targets: Vec<&Target> = s.inventory.store.iter().collect();
    targets.sort_by(|a, b| a.id.cmp(&b.id));
    for t in targets {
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
        if let Some(p) = &e.pipes {
            i.clickpipes.insert(key.clone(), p.clone());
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
    s.inventory
        .store
        .iter()
        .filter_map(|t| {
            let e = s.map.facts.entries.get(&t.id)?;
            (is_stale(t, e))
                .then(|| e.as_of.clone())
                .flatten()
                .map(|a| (t.id.key(), a))
        })
        .collect()
}
