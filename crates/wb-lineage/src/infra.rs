//! The infrastructure map (WB-036, 02-ux "Infrastructure map"): every target as a node in one of
//! three lanes (Local, Cloud, Remote), external sources on the left, client groups on the right,
//! and edges for what connects them. Pure: wb-app maps its `Target`s into [`InfraTarget`]s and
//! hands over each target's lineage [`Graph`], `system.clusters` rows, ClickPipes, pinned
//! consumers and compare pairs; [`extract`] joins them, [`layout`] places them (WB-035's types)
//! and [`to_mermaid`] writes "Copy as Mermaid".
//!
//! Edges and where they come from:
//!
//! - ClickPipes (`source → Cloud target`): the target's `clickpipe list` rows when given, else the
//!   `ClickPipe` nodes of its graph. One edge per pipe, labelled `<name> · <state>`.
//! - Engines (`source → target`): `Endpoint` and `TableFunction` nodes of the target's graph.
//!   Kafka, RabbitMQ and NATS feeding a stream table are `StreamEngine`, object storage feeding
//!   `S3Queue`/`AzureQueue` is `QueueEngine`, the rest `ExternalEngine`. One source node per
//!   broker set, bucket prefix or database host, shared across targets.
//! - Postgres / MySQL endpoints whose host and port match a target become `target → target`.
//! - Distributed (`target → target`): the graph's `Routes` clusters joined to that target's
//!   `system.clusters` rows; `is_local` rows and hosts resolving to the target itself give no
//!   edge, and neither does a Cloud service's own cluster (a local row, no other target). A host
//!   matching no target is an `UnknownHost` node.
//! - `remote()` / `remoteSecure()` (`target → target`): `x:ch:` endpoints, matched the same way.
//! - Consumers (`target → client`) and compare pairs (`left ⇢ right`) as given.
//!
//! Host matching: lower-case, no trailing dot, `localhost` / `127.0.0.1` / `::1` as one host;
//! host and port against every endpoint of every target, then host alone for Cloud services and
//! remotes (a remote registered with only its HTTP port still matches its native-port rows).

mod mermaid;
mod place;

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::model::{
    ClickPipeRow, EdgeId, EdgeKind, ExtractOptions, Graph, Inputs, NodeId, NodeKind,
};

pub use mermaid::to_mermaid;
pub use place::{LaneBand, MapLayout, layout, layout_full};

/// The three target lanes, top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lane {
    Local,
    Cloud,
    Remote,
}

impl Lane {
    pub const ALL: [Lane; 3] = [Lane::Local, Lane::Cloud, Lane::Remote];

    /// `local`, `cloud`, `remote`: element keys and Mermaid subgraph ids.
    pub fn key(self) -> &'static str {
        match self {
            Lane::Local => "local",
            Lane::Cloud => "cloud",
            Lane::Remote => "remote",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Lane::Local => "Local",
            Lane::Cloud => "Cloud",
            Lane::Remote => "Remote",
        }
    }
}

/// One inventory target. `key` is wb-core's `TargetId::key()`; `endpoints` are `(host, port)`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InfraTarget {
    pub key: String,
    pub label: String,
    pub lane: Lane,
    #[serde(default)]
    pub env: Option<String>,
    #[serde(default)]
    pub postgres: bool,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub endpoints: Vec<(String, u16)>,
}

/// One `system.clusters` row.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default)]
pub struct ClusterRow {
    pub cluster: String,
    pub shard_num: u32,
    pub replica_num: u32,
    pub host_name: String,
    pub port: u16,
    #[serde(deserialize_with = "flag")]
    pub is_local: bool,
}

/// `is_local` arrives as `0`/`1` from ClickHouse and as a bool from hand-written fixtures.
fn flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Flag {
        Bool(bool),
        Num(u64),
        Text(String),
    }
    Ok(match Flag::deserialize(d)? {
        Flag::Bool(b) => b,
        Flag::Num(n) => n != 0,
        Flag::Text(t) => t == "1" || t.eq_ignore_ascii_case("true"),
    })
}

/// A pinned consumer (wb-core `ConsumerPin`): `target` is a target key, `client` its client group.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
pub struct ConsumerLink {
    pub target: String,
    pub name: String,
    pub client: String,
}

/// A remembered compare pair (wb-core `ComparePair`), by target keys.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
pub struct PairLink {
    pub left: String,
    pub right: String,
}

/// Everything [`extract`] reads; maps are keyed by target key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfraInputs {
    pub targets: Vec<InfraTarget>,
    pub graphs: BTreeMap<String, Graph>,
    /// Targets whose facts are from an older fetch (stopped, idle, unreachable, failed).
    pub stale: BTreeSet<String>,
    pub clusters: BTreeMap<String, Vec<ClusterRow>>,
    pub clickpipes: BTreeMap<String, Vec<ClickPipeRow>>,
    /// Targets whose last `clickpipe list` failed: their pipe edges (from older rows) are drawn
    /// stale and labelled so (FU-19).
    pub stale_pipes: BTreeSet<String>,
    pub consumers: Vec<ConsumerLink>,
    pub pairs: Vec<PairLink>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum InfraNodeKind {
    Target(Lane),
    /// An external source: `scheme` is the endpoint scheme (`kafka`, `s3`, `pg`, …).
    Source {
        scheme: String,
    },
    Clients,
    /// A host a Distributed table or `remote()` reaches that no target matches.
    UnknownHost,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum InfraEdgeKind {
    ClickPipe { pipe_id: String, state: String },
    StreamEngine,
    QueueEngine,
    ExternalEngine,
    Distributed { cluster: String },
    RemoteFunction,
    Consumer,
    ComparePair,
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// A target node's `detail` is its env tag (empty when untagged); a source's its brokers,
/// prefix or host; a client's its client group.
pub struct InfraNode {
    pub id: NodeId,
    pub kind: InfraNodeKind,
    pub label: String,
    pub detail: String,
    /// A Postgres target (Mermaid suffixes its label "(PG)": FU-19).
    pub postgres: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfraEdge {
    pub id: EdgeId,
    pub from: NodeId,
    pub to: NodeId,
    pub kind: InfraEdgeKind,
    pub label: Option<String>,
    pub stale: bool,
    /// The table or pipe in the owning target's graph that defines the edge.
    pub defined_by: Option<NodeId>,
}

impl InfraEdge {
    /// The target whose facts the edge comes from (consumers and pairs: `None`).
    pub fn owner(&self) -> Option<&str> {
        match self.kind {
            InfraEdgeKind::Consumer | InfraEdgeKind::ComparePair => None,
            InfraEdgeKind::Distributed { .. } | InfraEdgeKind::RemoteFunction => {
                target_key(&self.from)
            }
            _ => target_key(&self.to),
        }
    }
}

/// Nodes and edges, each sorted by id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfraGraph {
    pub nodes: Vec<InfraNode>,
    pub edges: Vec<InfraEdge>,
}

impl InfraGraph {
    pub fn node(&self, id: &NodeId) -> Option<&InfraNode> {
        self.nodes
            .binary_search_by(|n| n.id.cmp(id))
            .ok()
            .and_then(|i| self.nodes.get(i))
    }

    pub fn edge(&self, id: &EdgeId) -> Option<&InfraEdge> {
        self.edges
            .binary_search_by(|e| e.id.cmp(id))
            .ok()
            .and_then(|i| self.edges.get(i))
    }
}

/// `tg:<key>`: a target node.
pub fn target_node(key: &str) -> NodeId {
    NodeId(format!("tg:{key}"))
}

/// The target key of a `tg:` node.
pub fn target_key(id: &NodeId) -> Option<&str> {
    id.as_str().strip_prefix("tg:")
}

/// `uh:<host>:<port>`: an unregistered host.
pub fn unknown_node(host: &str, port: u16) -> NodeId {
    NodeId(format!("uh:{}", host_port(host, port)))
}

/// The host and port of an `uh:` node, for "Register…".
pub fn unknown_host(id: &NodeId) -> Option<(String, u16)> {
    split_host_port(id.as_str().strip_prefix("uh:")?, 0)
}

/// Lower-case, no trailing dot, no brackets, and the loopback names as `localhost`.
pub fn norm_host(host: &str) -> String {
    let h = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    match h.as_str() {
        "127.0.0.1" | "::1" | "0:0:0:0:0:0:0:1" | "localhost" => "localhost".into(),
        _ => h,
    }
}

fn host_port(host: &str, port: u16) -> String {
    let h = norm_host(host);
    if h.contains(':') {
        format!("[{h}]:{port}")
    } else {
        format!("{h}:{port}")
    }
}

/// `host[:port]` (IPv6 in brackets) with `default` when the port is missing; `None` for no host.
pub fn split_host_port(text: &str, default: u16) -> Option<(String, u16)> {
    let text = text.trim();
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (h, tail) = rest.split_once(']')?;
        (h, tail.strip_prefix(':'))
    } else if text.matches(':').count() == 1 {
        let (h, p) = text.split_once(':')?;
        (h, Some(p))
    } else {
        (text, None)
    };
    if host.is_empty() {
        return None;
    }
    let port = port.and_then(|p| p.parse().ok()).unwrap_or(default);
    Some((norm_host(host), port))
}

/// Every target endpoint, for matching hosts.
struct Hosts<'a> {
    exact: BTreeMap<(String, u16), &'a str>,
    cloud: BTreeMap<String, &'a str>,
}

impl<'a> Hosts<'a> {
    fn new(targets: &'a [InfraTarget]) -> Self {
        let mut exact = BTreeMap::new();
        let mut cloud = BTreeMap::new();
        for t in targets {
            for (h, p) in &t.endpoints {
                exact.entry((norm_host(h), *p)).or_insert(t.key.as_str());
                if t.lane != Lane::Local {
                    cloud.entry(norm_host(h)).or_insert(t.key.as_str());
                }
            }
        }
        Hosts { exact, cloud }
    }

    fn find(&self, host: &str, port: u16) -> Option<&'a str> {
        let h = norm_host(host);
        self.exact
            .get(&(h.clone(), port))
            .or_else(|| self.cloud.get(&h))
            .copied()
    }
}

struct Builder<'a> {
    i: &'a InfraInputs,
    hosts: Hosts<'a>,
    by_key: BTreeMap<&'a str, &'a InfraTarget>,
    nodes: BTreeMap<NodeId, InfraNode>,
    edges: BTreeMap<EdgeId, InfraEdge>,
    /// Engine edges merged per `(from, to, kind)`: the defining tables, in id order.
    engine_tables: BTreeMap<EdgeId, BTreeSet<NodeId>>,
}

/// The map's nodes and edges.
pub fn extract(i: &InfraInputs) -> InfraGraph {
    let mut b = Builder {
        i,
        hosts: Hosts::new(&i.targets),
        by_key: i.targets.iter().map(|t| (t.key.as_str(), t)).collect(),
        nodes: BTreeMap::new(),
        edges: BTreeMap::new(),
        engine_tables: BTreeMap::new(),
    };
    for t in &i.targets {
        let id = target_node(&t.key);
        b.nodes.insert(
            id.clone(),
            InfraNode {
                id,
                kind: InfraNodeKind::Target(t.lane),
                label: t.label.clone(),
                detail: t.env.clone().unwrap_or_default(),
                postgres: t.postgres,
            },
        );
    }
    for t in &i.targets {
        let stale = i.stale.contains(&t.key);
        if let Some(g) = i.graphs.get(&t.key) {
            b.engines(t, g, stale);
            b.distributed(t, g, stale);
        }
        b.pipes(t, stale || i.stale_pipes.contains(&t.key));
    }
    b.consumers();
    b.pairs();
    b.finish()
}

/// `x:<scheme>:<key>` → `(scheme, key)`.
fn endpoint_parts(id: &NodeId) -> Option<(&str, &str)> {
    let rest = id.as_str().strip_prefix("x:")?;
    rest.split_once(':')
}

fn source_label(scheme: &str) -> &'static str {
    match scheme {
        "kafka" => "Kafka",
        "s3" => "S3",
        "gcs" => "GCS",
        "azure" => "Azure Blob",
        "hdfs" => "HDFS",
        "url" => "URL",
        "pg" => "PostgreSQL",
        "mysql" => "MySQL",
        "mongo" => "MongoDB",
        "amqp" => "RabbitMQ",
        "nats" => "NATS",
        "named" => "Named collection",
        "kinesis" => "Kinesis",
        "pubsub" => "Pub/Sub",
        _ => "Source",
    }
}

/// What an outside endpoint resolves to on the map.
enum Far {
    /// A source node: `(scheme, key, label, detail)`.
    Source(String, String, String, String),
    /// A target matched by host and port.
    Target(String),
    /// A ClickHouse host no target matches.
    Unknown(String, u16),
}

impl Builder<'_> {
    /// Where endpoint `id` (with its node's `detail`) lands, or `None` for things the map skips
    /// (table functions over files, `numbers()`, JDBC, …).
    fn far(&self, id: &NodeId, brokers: Option<&str>) -> Option<Far> {
        let (scheme, key) = endpoint_parts(id)?;
        let before_slash = |k: &str| k.split('/').next().unwrap_or_default().to_string();
        let source = |key: String, detail: String| {
            let label = match scheme {
                "kafka" => match key.split(',').count() {
                    1 => "Kafka".to_string(),
                    n => format!("Kafka ×{n}"),
                },
                _ => source_label(scheme).to_string(),
            };
            Some(Far::Source(scheme.to_string(), key, label, detail))
        };
        match scheme {
            "kafka" => {
                let list = brokers
                    .map(str::to_string)
                    .unwrap_or_else(|| key.rsplit_once('/').map_or(key, |(b, _)| b).to_string());
                let mut set: Vec<String> = list
                    .split(',')
                    .filter_map(|b| split_host_port(b, 9092))
                    .map(|(h, p)| host_port(&h, p))
                    .collect();
                set.sort();
                set.dedup();
                if set.is_empty() {
                    return None;
                }
                let joined = set.join(",");
                source(joined, set.join(", "))
            }
            "s3" | "gcs" | "azure" | "hdfs" | "url" => {
                // The bucket prefix: up to the last `/` (the key already stops at a glob).
                let prefix = key.rfind('/').map_or(key, |at| &key[..=at]);
                source(prefix.to_string(), prefix.to_string())
            }
            "pg" | "mysql" => {
                let default = if scheme == "pg" { 5432 } else { 3306 };
                let (h, p) = split_host_port(&before_slash(key), default)?;
                match self.hosts.find(&h, p) {
                    Some(t) => Some(Far::Target(t.to_string())),
                    None => {
                        let hp = host_port(&h, p);
                        source(hp.clone(), hp)
                    }
                }
            }
            "mongo" | "amqp" | "nats" => {
                let host = before_slash(key);
                (!host.is_empty())
                    .then(|| source(host.clone(), host))
                    .flatten()
            }
            "named" | "kinesis" | "pubsub" => source(key.to_string(), key.to_string()),
            "ch" => {
                let (h, p) = split_host_port(&before_slash(key), 9000)?;
                match self.hosts.find(&h, p) {
                    Some(t) => Some(Far::Target(t.to_string())),
                    None => Some(Far::Unknown(h, p)),
                }
            }
            _ => None,
        }
    }

    /// The node for a far end, created on first use.
    fn far_node(&mut self, far: &Far) -> Option<NodeId> {
        match far {
            Far::Source(scheme, key, label, detail) => {
                let id = NodeId(format!("src:{scheme}:{key}"));
                self.nodes.entry(id.clone()).or_insert_with(|| InfraNode {
                    id: id.clone(),
                    kind: InfraNodeKind::Source {
                        scheme: scheme.clone(),
                    },
                    label: label.clone(),
                    detail: detail.clone(),
                    postgres: false,
                });
                Some(id)
            }
            Far::Target(key) => Some(target_node(key)),
            Far::Unknown(h, p) => Some(self.unknown(h, *p)),
        }
    }

    fn unknown(&mut self, host: &str, port: u16) -> NodeId {
        let id = unknown_node(host, port);
        self.nodes.entry(id.clone()).or_insert_with(|| InfraNode {
            id: id.clone(),
            kind: InfraNodeKind::UnknownHost,
            label: host_port(host, port),
            detail: "unregistered".into(),
            postgres: false,
        });
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn edge(
        &mut self,
        from: NodeId,
        to: NodeId,
        kind: InfraEdgeKind,
        tag: &str,
        label: Option<String>,
        stale: bool,
        defined_by: Option<NodeId>,
    ) -> Option<EdgeId> {
        if from == to {
            return None;
        }
        let id = EdgeId(format!("{from}->{to}:{tag}"));
        self.edges.entry(id.clone()).or_insert(InfraEdge {
            id: id.clone(),
            from,
            to,
            kind,
            label,
            stale,
            defined_by,
        });
        Some(id)
    }

    /// Engine and table-function endpoints in `t`'s graph (pipes come from [`Self::pipes`]).
    fn engines(&mut self, t: &InfraTarget, g: &Graph, stale: bool) {
        let me = target_node(&t.key);
        for e in &g.edges {
            let (Some(from), Some(to)) = (g.node(&e.from), g.node(&e.to)) else {
                continue;
            };
            if !matches!(from.kind, NodeKind::Endpoint | NodeKind::TableFunction)
                || to.kind == NodeKind::ClickPipe
            {
                continue;
            }
            let brokers = from.detail.get("brokers").map(String::as_str);
            let Some(far) = self.far(&from.id, brokers) else {
                continue;
            };
            let scheme = endpoint_parts(&from.id).map_or("", |p| p.0);
            let (kind, tag, out) = match (&far, scheme) {
                (Far::Target(_) | Far::Unknown(..), "ch") => {
                    (InfraEdgeKind::RemoteFunction, "remote", true)
                }
                _ => match to.kind {
                    NodeKind::StreamSource => (InfraEdgeKind::StreamEngine, "stream", false),
                    NodeKind::QueueSource => (InfraEdgeKind::QueueEngine, "queue", false),
                    _ => (InfraEdgeKind::ExternalEngine, "external", false),
                },
            };
            let Some(far_id) = self.far_node(&far) else {
                continue;
            };
            let (a, b) = if out {
                (me.clone(), far_id)
            } else {
                (far_id, me.clone())
            };
            if let Some(id) = self.edge(a, b, kind, tag, None, stale, Some(to.id.clone())) {
                self.engine_tables
                    .entry(id)
                    .or_default()
                    .insert(to.id.clone());
            }
        }
    }

    /// Distributed tables: their clusters' rows, matched to targets.
    fn distributed(&mut self, t: &InfraTarget, g: &Graph, stale: bool) {
        let me = target_node(&t.key);
        let mut clusters: BTreeMap<&str, &NodeId> = BTreeMap::new();
        for e in g.edges.iter().filter(|e| e.kind == EdgeKind::Routes) {
            if let Some(c) = e.label.as_deref().filter(|c| !c.is_empty()) {
                clusters.entry(c).or_insert(&e.from);
            }
        }
        let rows = self
            .i
            .clusters
            .get(&t.key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for (cluster, table) in clusters {
            let mine: Vec<&ClusterRow> = rows.iter().filter(|r| r.cluster == cluster).collect();
            let others: Vec<&ClusterRow> = mine.iter().copied().filter(|r| !r.is_local).collect();
            let resolved: Vec<(&ClusterRow, Option<&str>)> = others
                .iter()
                .map(|r| (*r, self.hosts.find(&r.host_name, r.port)))
                .collect();
            // A Cloud service's own cluster: a local row and no other target among the rest.
            if t.lane == Lane::Cloud
                && mine.iter().any(|r| r.is_local)
                && resolved.iter().all(|(_, m)| m.is_none_or(|k| k == t.key))
            {
                continue;
            }
            for (r, m) in resolved {
                let to = match m {
                    Some(k) if k == t.key => continue,
                    Some(k) => target_node(k),
                    None => self.unknown(&r.host_name, r.port),
                };
                self.edge(
                    me.clone(),
                    to,
                    InfraEdgeKind::Distributed {
                        cluster: cluster.to_string(),
                    },
                    &format!("dist:{cluster}"),
                    Some(format!("Distributed · {cluster}")),
                    stale,
                    Some(table.clone()),
                );
            }
        }
    }

    /// ClickPipes: the `clickpipe list` rows when given (read through [`crate::extract`], so
    /// their endpoints get the same ids as engine endpoints), else the graph's pipe nodes.
    fn pipes(&mut self, t: &InfraTarget, stale: bool) {
        let own;
        let g = match self.i.clickpipes.get(&t.key) {
            Some(rows) => {
                own = crate::extract(
                    &Inputs {
                        clickpipes: rows.clone(),
                        ..Inputs::default()
                    },
                    &ExtractOptions::default(),
                );
                &own
            }
            None => match self.i.graphs.get(&t.key) {
                Some(g) => g,
                None => return,
            },
        };
        let me = target_node(&t.key);
        for pipe in g.nodes.iter().filter(|n| n.kind == NodeKind::ClickPipe) {
            let pipe_id = pipe.id.as_str().trim_start_matches("p:").to_string();
            let state = pipe.detail.get("pipe_state").cloned().unwrap_or_default();
            let word = crate::pipe_state_word(&state);
            let pipes_stale = self.i.stale_pipes.contains(&t.key);
            for e in g.edges.iter().filter(|e| e.to == pipe.id) {
                let Some(from) = g.node(&e.from) else {
                    continue;
                };
                let brokers = from.detail.get("brokers").map(String::as_str);
                let Some(far) = self.far(&from.id, brokers) else {
                    continue;
                };
                let Some(far_id) = self.far_node(&far) else {
                    continue;
                };
                let mut label = if word.is_empty() {
                    pipe.label.clone()
                } else {
                    format!("{} · {word}", pipe.label)
                };
                if pipes_stale {
                    label.push_str(" · stale");
                }
                self.edge(
                    far_id,
                    me.clone(),
                    InfraEdgeKind::ClickPipe {
                        pipe_id: pipe_id.clone(),
                        state: state.clone(),
                    },
                    &format!("pipe:{pipe_id}"),
                    Some(label),
                    stale,
                    Some(pipe.id.clone()),
                );
            }
        }
    }

    fn consumers(&mut self) {
        let mut links = self.i.consumers.clone();
        links.sort();
        for c in links {
            if !self.by_key.contains_key(c.target.as_str()) {
                continue;
            }
            let id = NodeId(format!("cl:{}", c.name));
            self.nodes.entry(id.clone()).or_insert_with(|| InfraNode {
                id: id.clone(),
                kind: InfraNodeKind::Clients,
                label: c.name.clone(),
                detail: c.client.clone(),
                postgres: false,
            });
            self.edge(
                target_node(&c.target),
                id,
                InfraEdgeKind::Consumer,
                "consumer",
                Some(c.name.clone()),
                false,
                None,
            );
        }
    }

    fn pairs(&mut self) {
        let mut pairs = self.i.pairs.clone();
        pairs.sort();
        for p in pairs {
            if !self.by_key.contains_key(p.left.as_str())
                || !self.by_key.contains_key(p.right.as_str())
            {
                continue;
            }
            self.edge(
                target_node(&p.left),
                target_node(&p.right),
                InfraEdgeKind::ComparePair,
                "compare",
                Some("compare".into()),
                false,
                None,
            );
        }
    }

    fn finish(mut self) -> InfraGraph {
        for (id, tables) in &self.engine_tables {
            let Some(e) = self.edges.get_mut(id) else {
                continue;
            };
            let first = tables.iter().next().cloned();
            let name = first
                .as_ref()
                .map(|n| n.as_str().trim_start_matches("t:").to_string());
            e.label = name.map(|n| match tables.len() {
                1 => n,
                k => format!("{n} +{}", k - 1),
            });
            e.defined_by = first;
        }
        InfraGraph {
            nodes: self.nodes.into_values().collect(),
            edges: self.edges.into_values().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_normalise() {
        assert_eq!(norm_host("LOCALHOST."), "localhost");
        assert_eq!(norm_host("127.0.0.1"), "localhost");
        assert_eq!(norm_host("[::1]"), "localhost");
        assert_eq!(
            split_host_port("[::1]:19000", 9000),
            Some(("localhost".into(), 19000))
        );
        assert_eq!(
            split_host_port("Ch-C.example.invalid.", 9000),
            Some(("ch-c.example.invalid".into(), 9000))
        );
        assert_eq!(split_host_port("", 9000), None);
        assert_eq!(
            unknown_host(&unknown_node("ch-c.example.invalid", 9000)),
            Some(("ch-c.example.invalid".into(), 9000))
        );
    }
}
