//! Input rows (as WB-035 fetches them) and the output graph.
//!
//! Every input type derives `Ord` so `extract` can sort its inputs first: shuffled rows give the same graph.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Everything `extract` reads. Deserializes from a `fixtures/lineage/*.json` file (extra keys are ignored).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Inputs {
    pub server: ServerFacts,
    pub databases: Vec<DatabaseRow>,
    pub tables: Vec<TableRow>,
    pub dictionaries: Vec<DictionaryRow>,
    #[serde(rename = "view_refreshes", alias = "refreshes")]
    pub refreshes: Vec<RefreshRow>,
    pub clickpipes: Vec<ClickPipeRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ServerFacts {
    pub version: String,
    pub cloud: bool,
}

/// One `system.tables` row.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default)]
pub struct TableRow {
    pub database: String,
    pub name: String,
    pub uuid: String,
    pub engine: String,
    pub engine_full: String,
    pub create_table_query: String,
    pub as_select: String,
    pub dependencies_database: Vec<String>,
    pub dependencies_table: Vec<String>,
    pub loading_dependencies_database: Vec<String>,
    pub loading_dependencies_table: Vec<String>,
    /// Present from ClickHouse 26.7; `''` for objects that are not MVs.
    pub target_database: Option<String>,
    pub target_table: Option<String>,
    pub total_rows: Option<u64>,
    pub total_bytes: Option<u64>,
    pub metadata_modification_time: String,
    pub comment: String,
}

/// One `system.databases` row.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default)]
pub struct DatabaseRow {
    pub name: String,
    pub engine: String,
    pub engine_full: String,
}

/// One `system.dictionaries` row. `source` is empty until the dictionary loads.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default)]
pub struct DictionaryRow {
    pub database: String,
    pub name: String,
    pub status: String,
    pub origin: String,
    pub r#type: String,
    pub source: String,
    pub last_exception: String,
    pub element_count: u64,
}

/// One `system.view_refreshes` row.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default)]
pub struct RefreshRow {
    pub database: String,
    pub view: String,
    pub status: String,
    pub last_success_time: Option<String>,
    pub next_refresh_time: Option<String>,
    pub exception: String,
}

/// One element of `clickhousectl cloud clickpipe list <SERVICE_ID> --json`. Only allow-listed fields are read:
/// `authentication`, `caCertificate`, connection strings and the like are never deserialized.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ClickPipeRow {
    pub id: Option<String>,
    pub name: Option<String>,
    pub state: Option<String>,
    pub source: Option<PipeSource>,
    pub destination: Option<PipeDestination>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PipeSource {
    pub kafka: Option<PipeKafka>,
    pub object_storage: Option<PipeObjectStorage>,
    pub postgres: Option<PipeDatabase>,
    pub mysql: Option<PipeDatabase>,
    pub mongodb: Option<PipeMongo>,
    pub kinesis: Option<PipeKinesis>,
    pub pubsub: Option<PipePubSub>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PipeKafka {
    pub r#type: Option<String>,
    pub brokers: Option<String>,
    pub topics: Option<String>,
    pub consumer_group: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PipeObjectStorage {
    pub r#type: Option<String>,
    pub url: Option<String>,
    pub path: Option<String>,
    pub azure_container_name: Option<String>,
}

/// Postgres and MySQL CDC sources.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PipeDatabase {
    pub host: Option<String>,
    pub port: Option<i64>,
    pub database: Option<String>,
    pub table_mappings: Option<Vec<PipeTableMapping>>,
}

/// MongoDB CDC source. `uri` is reduced to its host before it is used.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PipeMongo {
    pub uri: Option<String>,
    pub table_mappings: Option<Vec<PipeTableMapping>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PipeKinesis {
    pub region: Option<String>,
    pub stream_name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PipePubSub {
    pub project_id: Option<String>,
    pub topic: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PipeTableMapping {
    pub source_schema_name: Option<String>,
    pub source_table: Option<String>,
    pub target_table: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PipeDestination {
    pub database: Option<String>,
    pub table: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtractOptions {
    /// Keep `.inner_id.*`/`.inner.*` tables as nodes, joined to their MV by `InnerStorage`.
    pub show_inner_tables: bool,
    /// Only rows from these databases become nodes; `None` keeps all.
    pub databases: Option<BTreeSet<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct NodeId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct EdgeId(pub String);

impl NodeId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::fmt::Display for EdgeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Nodes, edges and diagnostics, each sorted (nodes and edges by id).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Node {
    pub id: NodeId,
    pub kind: NodeKind,
    pub database: Option<String>,
    pub name: String,
    pub label: String,
    pub engine: Option<String>,
    pub role: Role,
    pub stats: NodeStats,
    pub state: NodeState,
    /// Allow-listed facts: `cluster`, `topic`, `consumer_group`, `schedule`, … Never credentials.
    pub detail: BTreeMap<&'static str, String>,
    pub flags: NodeFlags,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct NodeStats {
    pub rows: Option<u64>,
    pub bytes: Option<u64>,
    pub modified: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct NodeFlags {
    /// An MV or refreshable MV whose target is a `Missing` node.
    pub missing_target: bool,
    /// The select could not be tokenized; only dependency-array edges are shown.
    pub unparsed_select: bool,
    /// Member of a `Diagnostic::Cycle`.
    pub in_cycle: bool,
    /// An MV's inner table, kept because `show_inner_tables` is set.
    pub inner_table: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub enum NodeKind {
    Table,
    NullTable,
    MaterializedView,
    RefreshableView,
    View,
    Dictionary,
    Distributed,
    Buffer,
    Merge,
    StreamSource,
    QueueSource,
    ExternalTable,
    ExternalDatabase,
    Endpoint,
    TableFunction,
    ClickPipe,
    Missing,
}

/// Layout hint: the column WB-035 draws a node in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub enum Role {
    Source,
    Landing,
    Transform,
    Target,
    Serving,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum NodeState {
    Ok,
    Loading,
    Failed { message: String },
    Paused,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Edge {
    pub id: EdgeId,
    pub from: NodeId,
    pub to: NodeId,
    pub kind: EdgeKind,
    pub label: Option<String>,
}

/// Always in data-flow direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub enum EdgeKind {
    Triggers,
    WritesTo,
    Reads,
    Lookup,
    LoadsFrom,
    DependsOn,
    Consumes,
    Ingests,
    Routes,
    Flushes,
    Unions,
    Replicates,
    InnerStorage,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Diagnostic {
    MissingReference { from: NodeId, to: NodeId },
    HiddenTemporary(usize),
    UnparsedSelect(NodeId),
    UnknownEngine { node: NodeId, engine: String },
    Cycle(Vec<NodeId>),
    InvalidPattern(NodeId),
    DictionarySourceUnknown(NodeId),
}

impl Graph {
    pub fn node(&self, id: &NodeId) -> Option<&Node> {
        self.nodes
            .binary_search_by(|node| node.id.cmp(id))
            .ok()
            .and_then(|index| self.nodes.get(index))
    }

    /// Every node with a path to `id` (not `id` itself, even inside a cycle).
    pub fn upstream(&self, id: &NodeId) -> BTreeSet<NodeId> {
        self.reach(id, |edge| (&edge.to, &edge.from))
    }

    /// Every node reachable from `id` (not `id` itself, even inside a cycle).
    pub fn downstream(&self, id: &NodeId) -> BTreeSet<NodeId> {
        self.reach(id, |edge| (&edge.from, &edge.to))
    }

    /// Edges that start or end at `id`, in edge-id order.
    pub fn edges_of(&self, id: &NodeId) -> Vec<&Edge> {
        self.edges
            .iter()
            .filter(|edge| &edge.from == id || &edge.to == id)
            .collect()
    }

    fn reach<'a>(
        &'a self,
        id: &NodeId,
        step: impl Fn(&'a Edge) -> (&'a NodeId, &'a NodeId),
    ) -> BTreeSet<NodeId> {
        let mut adjacency: BTreeMap<&'a NodeId, Vec<&'a NodeId>> = BTreeMap::new();
        for edge in &self.edges {
            let (here, next) = step(edge);
            adjacency.entry(here).or_default().push(next);
        }
        let mut seen: BTreeSet<&'a NodeId> = BTreeSet::new();
        let mut stack: Vec<&NodeId> = vec![id];
        while let Some(current) = stack.pop() {
            for &next in adjacency.get(current).into_iter().flatten() {
                if seen.insert(next) {
                    stack.push(next);
                }
            }
        }
        seen.into_iter()
            .filter(|node| *node != id)
            .cloned()
            .collect()
    }
}

/// Fixed role per kind; tables and `Missing` nodes depend on what writes to them.
fn base_role(kind: NodeKind) -> Option<Role> {
    match kind {
        NodeKind::Endpoint
        | NodeKind::TableFunction
        | NodeKind::ExternalDatabase
        | NodeKind::ClickPipe
        | NodeKind::StreamSource
        | NodeKind::QueueSource
        | NodeKind::ExternalTable => Some(Role::Source),
        NodeKind::MaterializedView | NodeKind::RefreshableView | NodeKind::View => {
            Some(Role::Transform)
        }
        NodeKind::Dictionary | NodeKind::Distributed | NodeKind::Merge => Some(Role::Serving),
        NodeKind::NullTable | NodeKind::Buffer => Some(Role::Landing),
        NodeKind::Table | NodeKind::Missing => None,
    }
}

/// `Landing` for tables written by a `Source` node or by an MV triggered from one, and for tables nothing
/// writes; `Target` for other tables an MV or refreshable MV writes. A `Missing` node is `Target` when
/// something writes to it.
pub(crate) fn assign_roles(nodes: &mut BTreeMap<NodeId, Node>, edges: &BTreeMap<EdgeId, Edge>) {
    let is_source =
        |id: &NodeId| nodes.get(id).and_then(|node| base_role(node.kind)) == Some(Role::Source);
    let fed_by_source: BTreeSet<&NodeId> = edges
        .values()
        .filter(|edge| edge.kind == EdgeKind::Triggers && is_source(&edge.from))
        .map(|edge| &edge.to)
        .collect();
    let mut incoming: BTreeMap<&NodeId, Vec<&Edge>> = BTreeMap::new();
    for edge in edges.values().filter(|edge| {
        matches!(
            edge.kind,
            EdgeKind::WritesTo
                | EdgeKind::Ingests
                | EdgeKind::Consumes
                | EdgeKind::Replicates
                | EdgeKind::Flushes
                | EdgeKind::Routes
                | EdgeKind::InnerStorage
        )
    }) {
        incoming.entry(&edge.to).or_default().push(edge);
    }
    let mut roles = BTreeMap::new();
    for (id, node) in nodes.iter() {
        let role = base_role(node.kind).unwrap_or_else(|| {
            let writers: &[&Edge] = incoming.get(id).map(Vec::as_slice).unwrap_or(&[]);
            let from_view = writers
                .iter()
                .any(|edge| matches!(edge.kind, EdgeKind::WritesTo | EdgeKind::InnerStorage));
            if node.kind == NodeKind::Missing {
                return if from_view {
                    Role::Target
                } else {
                    Role::Landing
                };
            }
            let from_source = writers.iter().any(|edge| {
                is_source(&edge.from)
                    || (edge.kind == EdgeKind::WritesTo && fed_by_source.contains(&edge.from))
            });
            if from_source || writers.is_empty() || !from_view {
                Role::Landing
            } else {
                Role::Target
            }
        });
        roles.insert(id.clone(), role);
    }
    for (id, role) in roles {
        if let Some(node) = nodes.get_mut(&id) {
            node.role = role;
        }
    }
}

/// Strongly connected components with more than one member, each in id order (Kosaraju, iterative).
pub(crate) fn cycles(
    nodes: &BTreeMap<NodeId, Node>,
    edges: &BTreeMap<EdgeId, Edge>,
) -> Vec<Vec<NodeId>> {
    let mut forward: BTreeMap<&NodeId, Vec<&NodeId>> = BTreeMap::new();
    let mut backward: BTreeMap<&NodeId, Vec<&NodeId>> = BTreeMap::new();
    for edge in edges.values() {
        forward.entry(&edge.from).or_default().push(&edge.to);
        backward.entry(&edge.to).or_default().push(&edge.from);
    }
    let mut visited = BTreeSet::new();
    let mut order = Vec::new();
    for start in nodes.keys() {
        if !visited.insert(start) {
            continue;
        }
        let mut stack = vec![(start, 0usize)];
        while let Some((node, index)) = stack.pop() {
            match forward.get(node).and_then(|next| next.get(index)) {
                Some(&next) => {
                    stack.push((node, index + 1));
                    if visited.insert(next) {
                        stack.push((next, 0));
                    }
                }
                None => order.push(node),
            }
        }
    }
    let mut assigned = BTreeSet::new();
    let mut components = Vec::new();
    for &root in order.iter().rev() {
        if !assigned.insert(root) {
            continue;
        }
        let mut component = vec![root.clone()];
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            for &previous in backward.get(node).map(Vec::as_slice).unwrap_or_default() {
                if assigned.insert(previous) {
                    component.push(previous.clone());
                    stack.push(previous);
                }
            }
        }
        if component.len() > 1 {
            component.sort();
            components.push(component);
        }
    }
    components.sort();
    components
}
