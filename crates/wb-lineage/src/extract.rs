//! `extract`: rows in, `Graph` out. Pure and deterministic: inputs are sorted first, output collections are
//! `BTreeMap`/`BTreeSet`, so shuffled rows give an equal graph. Never panics on a row.

use std::collections::{BTreeMap, BTreeSet};

use regex::{Regex, RegexBuilder};

use crate::engines::{self, DatabasePattern, Endpoint, TableLink};
use crate::ids;
use crate::model::{
    ClickPipeRow, DatabaseRow, Diagnostic, DictionaryRow, Edge, EdgeKind, ExtractOptions, Graph,
    Inputs, Node, NodeFlags, NodeId, NodeKind, NodeState, NodeStats, RefreshRow, Role, TableRow,
};
use crate::sql::{self, SelectRefs};

mod dictionaries;
mod pipes;
pub use pipes::pipe_state_word;

pub fn extract(inputs: &Inputs, opts: &ExtractOptions) -> Graph {
    let mut builder = Builder::new(inputs, opts);
    builder.table_nodes();
    builder.table_edges();
    builder.dictionaries();
    builder.external_databases();
    builder.clickpipes();
    builder.finish()
}

fn sorted<T: Ord + Clone>(rows: &[T]) -> Vec<T> {
    let mut rows = rows.to_vec();
    rows.sort();
    rows
}

fn is_temporary(name: &str) -> bool {
    name.starts_with(".tmp.inner")
}

fn is_inner(name: &str) -> bool {
    name.starts_with(".inner_id.") || name.starts_with(".inner.")
}

fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|value| !value.is_empty())
}

struct Builder<'a> {
    opts: &'a ExtractOptions,
    tables: Vec<TableRow>,
    databases: Vec<DatabaseRow>,
    dictionaries: Vec<DictionaryRow>,
    refreshes: BTreeMap<(String, String), RefreshRow>,
    pipes: Vec<ClickPipeRow>,
    nodes: BTreeMap<NodeId, Node>,
    edges: BTreeMap<crate::model::EdgeId, Edge>,
    diagnostics: BTreeSet<Diagnostic>,
    /// Hidden inner table → its MV.
    alias: BTreeMap<NodeId, NodeId>,
    /// `(db, inner table name)` → owning MV id.
    inner_of: BTreeMap<(String, String), NodeId>,
    /// MV id (`db`, `name`) → tables whose `dependencies_*` list it.
    triggered_by: BTreeMap<NodeId, BTreeSet<NodeId>>,
    /// Config-file dictionary names.
    config_dictionaries: BTreeSet<String>,
}

impl<'a> Builder<'a> {
    fn new(inputs: &Inputs, opts: &'a ExtractOptions) -> Self {
        let keep = |db: &str| opts.databases.as_ref().is_none_or(|set| set.contains(db));
        let mut tables = sorted(&inputs.tables);
        tables.dedup_by(|a, b| a.database == b.database && a.name == b.name);
        let mut hidden = 0usize;
        tables.retain(|row| {
            let temporary = is_temporary(&row.name);
            hidden += usize::from(temporary && keep(&row.database));
            keep(&row.database) && !temporary
        });
        let mut databases = sorted(&inputs.databases);
        databases.dedup_by(|a, b| a.name == b.name);
        databases.retain(|row| keep(&row.name));
        let mut dictionaries = sorted(&inputs.dictionaries);
        dictionaries.dedup_by(|a, b| a.database == b.database && a.name == b.name);
        dictionaries.retain(|row| row.database.is_empty() || keep(&row.database));
        let mut refreshes = BTreeMap::new();
        for row in sorted(&inputs.refreshes) {
            if keep(&row.database) {
                refreshes
                    .entry((row.database.clone(), row.view.clone()))
                    .or_insert(row);
            }
        }
        let config_dictionaries = dictionaries
            .iter()
            .filter(|row| row.database.is_empty())
            .map(|row| row.name.clone())
            .collect();
        let mut builder = Builder {
            opts,
            tables,
            databases,
            dictionaries,
            refreshes,
            pipes: sorted(&inputs.clickpipes),
            nodes: BTreeMap::new(),
            edges: BTreeMap::new(),
            diagnostics: BTreeSet::new(),
            alias: BTreeMap::new(),
            inner_of: BTreeMap::new(),
            triggered_by: BTreeMap::new(),
            config_dictionaries,
        };
        if hidden > 0 {
            builder
                .diagnostics
                .insert(Diagnostic::HiddenTemporary(hidden));
        }
        builder
    }

    fn row_exists(&self, database: &str, name: &str) -> bool {
        self.tables
            .binary_search_by(|row| {
                (row.database.as_str(), row.name.as_str()).cmp(&(database, name))
            })
            .is_ok()
    }

    /// The inner table name of an MV: the row that exists, else the name its database engine would use.
    fn inner_name(&self, row: &TableRow) -> String {
        let by_uuid = format!(".inner_id.{}", row.uuid);
        let by_name = format!(".inner.{}", row.name);
        let usable_uuid = !row.uuid.is_empty() && row.uuid.chars().any(|c| c != '0' && c != '-');
        if usable_uuid && self.row_exists(&row.database, &by_uuid) {
            by_uuid
        } else if self.row_exists(&row.database, &by_name) || !usable_uuid {
            by_name
        } else {
            by_uuid
        }
    }

    fn table_nodes(&mut self) {
        for row in self.tables.clone() {
            if row.engine == "MaterializedView" {
                let id = ids::table(&row.database, &row.name);
                let mut inner = vec![self.inner_name(&row)];
                if let Some(target) = non_empty(&row.target_table).filter(|target| is_inner(target))
                {
                    inner.push(target.to_string());
                }
                for name in inner {
                    let database = non_empty(&row.target_database)
                        .unwrap_or(&row.database)
                        .to_string();
                    self.inner_of
                        .entry((database, name))
                        .or_insert_with(|| id.clone());
                }
            }
        }
        for row in self.tables.clone() {
            let id = ids::table(&row.database, &row.name);
            let owner = self
                .inner_of
                .get(&(row.database.clone(), row.name.clone()))
                .cloned();
            if let Some(owner) = owner.clone()
                && !self.opts.show_inner_tables
            {
                self.alias.insert(id, owner);
                continue;
            }
            let kind = match engines::table_kind(&row.engine) {
                Some(NodeKind::MaterializedView)
                    if sql::view_header(&row.create_table_query).refresh.is_some() =>
                {
                    NodeKind::RefreshableView
                }
                Some(kind) => kind,
                None => {
                    self.diagnostics.insert(Diagnostic::UnknownEngine {
                        node: id.clone(),
                        engine: row.engine.clone(),
                    });
                    NodeKind::Table
                }
            };
            let mut node = new_node(id.clone(), kind, Some(row.database.clone()), &row.name);
            node.engine = Some(row.engine.clone());
            node.flags.inner_table = owner.is_some();
            node.stats = NodeStats {
                rows: row.total_rows,
                bytes: row.total_bytes,
                modified: Some(row.metadata_modification_time.clone()).filter(|m| !m.is_empty()),
            };
            if kind == NodeKind::RefreshableView {
                self.refresh_state(&row, &mut node);
            }
            self.nodes.entry(id).or_insert(node);
        }
        // Hidden inner tables lend their size to their MV.
        for row in self.tables.clone() {
            let id = ids::table(&row.database, &row.name);
            if let Some(owner) = self.alias.get(&id).cloned()
                && let Some(node) = self.nodes.get_mut(&owner)
            {
                node.stats.rows = row.total_rows.or(node.stats.rows);
                node.stats.bytes = row.total_bytes.or(node.stats.bytes);
            }
        }
        for row in &self.tables {
            let source = self.resolve_known(&ids::table(&row.database, &row.name));
            for (database, table) in row
                .dependencies_database
                .iter()
                .zip(&row.dependencies_table)
            {
                let view = self.resolve_known(&ids::table(database, table));
                self.triggered_by
                    .entry(view)
                    .or_default()
                    .insert(source.clone());
            }
        }
    }

    fn refresh_state(&self, row: &TableRow, node: &mut Node) {
        if let Some(schedule) = sql::view_header(&row.create_table_query).refresh {
            node.detail.insert("schedule", schedule);
        }
        let Some(refresh) = self
            .refreshes
            .get(&(row.database.clone(), row.name.clone()))
        else {
            node.state = NodeState::Unknown;
            return;
        };
        if let Some(time) = non_empty(&refresh.last_success_time) {
            node.detail.insert("last_success", time.to_string());
        }
        if let Some(time) = non_empty(&refresh.next_refresh_time) {
            node.detail.insert("next_refresh", time.to_string());
        }
        node.detail.insert("refresh_status", refresh.status.clone());
        // `status` stays `Scheduled` after a failed refresh; a non-empty exception is what says it failed.
        node.state = if !refresh.exception.trim().is_empty() {
            NodeState::Failed {
                message: ids::sanitize_text(&refresh.exception),
            }
        } else {
            match refresh.status.as_str() {
                "Running" | "RunningOnAnotherReplica" => NodeState::Loading,
                "Disabled" | "Cancelled" => NodeState::Paused,
                "Scheduled" | "WaitingForDependencies" | "Waiting" => NodeState::Ok,
                _ => NodeState::Unknown,
            }
        };
    }

    /// Alias-resolved id without creating anything.
    fn resolve_known(&self, id: &NodeId) -> NodeId {
        self.alias.get(id).cloned().unwrap_or_else(|| id.clone())
    }

    /// A reference to `db.name` from `from`: the visible node, the MV owning a hidden inner table, or a
    /// `Missing` node (with a `MissingReference`).
    fn resolve(&mut self, database: &str, name: &str, from: &NodeId) -> NodeId {
        let id = self.resolve_known(&ids::table(database, name));
        if !self.nodes.contains_key(&id) {
            let mut node = new_node(
                id.clone(),
                NodeKind::Missing,
                Some(database.to_string()),
                name,
            );
            node.state = NodeState::Unknown;
            self.nodes.insert(id.clone(), node);
        }
        if self
            .nodes
            .get(&id)
            .is_some_and(|node| node.kind == NodeKind::Missing)
        {
            self.diagnostics.insert(Diagnostic::MissingReference {
                from: from.clone(),
                to: id.clone(),
            });
        }
        id
    }

    fn edge(&mut self, from: &NodeId, to: &NodeId, kind: EdgeKind, label: Option<String>) {
        if from == to {
            return;
        }
        let id = ids::edge(from, to, kind);
        self.edges.entry(id.clone()).or_insert(Edge {
            id,
            from: from.clone(),
            to: to.clone(),
            kind,
            label,
        });
    }

    fn endpoint(&mut self, endpoint: Endpoint, kind: NodeKind) -> NodeId {
        let id = endpoint.id.clone();
        let entry = self.nodes.entry(id.clone()).or_insert_with(|| {
            let mut node = new_node(id.clone(), kind, None, &endpoint.label);
            node.name = id.0.splitn(3, ':').nth(2).unwrap_or_default().to_string();
            node
        });
        // An endpoint outranks a table function on the same location.
        if kind == NodeKind::Endpoint {
            entry.kind = NodeKind::Endpoint;
        }
        for (key, value) in endpoint.detail {
            entry.detail.entry(key).or_insert(value);
        }
        id
    }

    fn table_edges(&mut self) {
        for row in self.tables.clone() {
            let id = ids::table(&row.database, &row.name);
            let Some(kind) = self.nodes.get(&id).map(|node| node.kind) else {
                continue;
            };
            match kind {
                NodeKind::MaterializedView | NodeKind::RefreshableView | NodeKind::View => {
                    self.view(&row, &id, kind)
                }
                NodeKind::Dictionary => {}
                _ => self.engine_links(&row, &id),
            }
        }
    }

    fn view(&mut self, row: &TableRow, id: &NodeId, kind: NodeKind) {
        let header = sql::view_header(&row.create_table_query);
        let select = match sql::refs(&row.as_select) {
            Ok(select) => select,
            Err(sql::Unbalanced) => {
                self.diagnostics
                    .insert(Diagnostic::UnparsedSelect(id.clone()));
                if let Some(node) = self.nodes.get_mut(id) {
                    node.flags.unparsed_select = true;
                }
                SelectRefs::default()
            }
        };
        let mut readers_done = BTreeSet::new();
        if kind == NodeKind::MaterializedView {
            let sources = self.triggered_by.get(id).cloned().unwrap_or_default();
            if sources.is_empty() {
                if let Some(first) = &select.first_from {
                    let db = first
                        .database
                        .as_deref()
                        .unwrap_or(&row.database)
                        .to_string();
                    let source = self.resolve(&db, &first.name, id);
                    readers_done.insert(source.clone());
                    self.edge(&source, id, EdgeKind::Triggers, None);
                }
            } else {
                for source in sources {
                    if !self.nodes.contains_key(&source) {
                        continue;
                    }
                    readers_done.insert(source.clone());
                    self.edge(&source, id, EdgeKind::Triggers, None);
                }
            }
        }
        for table in &select.tables {
            let db = table
                .database
                .as_deref()
                .unwrap_or(&row.database)
                .to_string();
            let source = self.resolve(&db, &table.name, id);
            if !readers_done.contains(&source) {
                self.edge(&source, id, EdgeKind::Reads, None);
            }
        }
        for function in &select.functions {
            if function.name.eq_ignore_ascii_case("dictionary")
                && let Some(target) = function.args.first().and_then(sql::Arg::as_name)
            {
                let dictionary = self.lookup_target(target, &row.database, id);
                self.edge(&dictionary, id, EdgeKind::Lookup, None);
                continue;
            }
            let endpoint = engines::table_function(&function.name, &function.args);
            let source = self.endpoint(endpoint, NodeKind::TableFunction);
            self.edge(&source, id, EdgeKind::Reads, None);
        }
        for lookup in &select.lookups {
            let dictionary = self.lookup_target(&lookup.target, &row.database, id);
            self.edge(&dictionary, id, EdgeKind::Lookup, None);
        }
        if kind == NodeKind::RefreshableView {
            for dependency in &header.depends_on {
                let db = dependency
                    .database
                    .as_deref()
                    .unwrap_or(&row.database)
                    .to_string();
                let upstream = self.resolve(&db, &dependency.name, id);
                self.edge(&upstream, id, EdgeKind::DependsOn, None);
            }
        }
        if kind != NodeKind::View {
            self.target(row, id, &header);
        }
    }

    /// `WritesTo` (or `InnerStorage` to a shown inner table) from an MV or refreshable MV.
    fn target(&mut self, row: &TableRow, id: &NodeId, header: &sql::ViewHeader) {
        let (database, table) = match (
            non_empty(&row.target_database),
            non_empty(&row.target_table),
        ) {
            (database, Some(table)) => (
                database.unwrap_or(&row.database).to_string(),
                table.to_string(),
            ),
            _ => match &header.to {
                Some(to) => (
                    to.database.clone().unwrap_or_else(|| row.database.clone()),
                    to.name.clone(),
                ),
                None => (row.database.clone(), self.inner_name(row)),
            },
        };
        let inner_owner = self.inner_of.get(&(database.clone(), table.clone()));
        if inner_owner == Some(id) {
            let inner = ids::table(&database, &table);
            if self.opts.show_inner_tables && self.nodes.contains_key(&inner) {
                self.edge(id, &inner, EdgeKind::InnerStorage, None);
            }
            return;
        }
        let target = self.resolve(&database, &table, id);
        self.edge(id, &target, EdgeKind::WritesTo, None);
        if self
            .nodes
            .get(&target)
            .is_some_and(|node| node.kind == NodeKind::Missing)
            && let Some(node) = self.nodes.get_mut(id)
        {
            node.flags.missing_target = true;
        }
    }

    /// `dictGet('db.d', …)`, `dictGet('d', …)` and `joinGet('db.t', …)` targets.
    fn lookup_target(&mut self, target: &str, own_db: &str, from: &NodeId) -> NodeId {
        if self.config_dictionaries.contains(target) {
            return ids::config_dictionary(target);
        }
        match target.split_once('.') {
            Some((database, name)) if !database.is_empty() && !name.is_empty() => {
                self.resolve(database, name, from)
            }
            _ => self.resolve(own_db, target, from),
        }
    }

    fn engine_links(&mut self, row: &TableRow, id: &NodeId) {
        let parsed = sql::engine_args(if row.engine_full.is_empty() {
            &row.engine
        } else {
            &row.engine_full
        });
        let links = engines::table_links(&row.engine, &parsed, &row.database);
        if let Some(node) = self.nodes.get_mut(id) {
            for (key, value) in &links.detail {
                node.detail.entry(key).or_insert_with(|| value.clone());
            }
        }
        for endpoint in links.endpoints {
            let source = self.endpoint(endpoint, NodeKind::Endpoint);
            self.edge(&source, id, EdgeKind::Consumes, None);
        }
        for link in links.tables {
            match link {
                TableLink::Routes {
                    database,
                    table,
                    cluster,
                } => {
                    let target = self.resolve(&database, &table, id);
                    self.edge(id, &target, EdgeKind::Routes, Some(cluster));
                }
                TableLink::Flushes { database, table } => {
                    let target = self.resolve(&database, &table, id);
                    self.edge(id, &target, EdgeKind::Flushes, None);
                }
                TableLink::Unions {
                    database,
                    table_regex,
                } => self.unions(id, &database, &table_regex),
            }
        }
    }

    fn unions(&mut self, id: &NodeId, database: &DatabasePattern, table_regex: &str) {
        let tables = compile(table_regex);
        let databases = match database {
            DatabasePattern::Exact(_) => None,
            DatabasePattern::Regex(pattern) => compile(pattern),
        };
        let invalid = tables.is_none()
            || (matches!(database, DatabasePattern::Regex(_)) && databases.is_none());
        let Some(tables) = tables.filter(|_| !invalid) else {
            self.diagnostics
                .insert(Diagnostic::InvalidPattern(id.clone()));
            return;
        };
        let matches_db = |db: &str| match (database, &databases) {
            (DatabasePattern::Exact(name), _) => db == name,
            (DatabasePattern::Regex(_), Some(regex)) => regex.is_match(db),
            (DatabasePattern::Regex(_), None) => false,
        };
        let members: Vec<NodeId> = self
            .tables
            .iter()
            .filter(|row| matches_db(&row.database) && tables.is_match(&row.name))
            .map(|row| self.resolve_known(&ids::table(&row.database, &row.name)))
            .filter(|member| member != id && self.nodes.contains_key(member))
            .collect();
        for member in members {
            self.edge(&member, id, EdgeKind::Unions, None);
        }
    }

    fn external_databases(&mut self) {
        for row in self.databases.clone() {
            if !engines::is_external_database(&row.engine) {
                continue;
            }
            let id = ids::database(&row.name);
            let mut node = new_node(
                id.clone(),
                NodeKind::ExternalDatabase,
                Some(row.name.clone()),
                &row.name,
            );
            node.engine = Some(row.engine.clone());
            self.nodes.entry(id.clone()).or_insert(node);
            let parsed = sql::engine_args(&row.engine_full);
            if let Some(endpoint) = engines::database_endpoint(&row.engine, &parsed) {
                let source = self.endpoint(endpoint, NodeKind::Endpoint);
                self.edge(&source, &id, EdgeKind::Consumes, None);
            }
            let members: Vec<NodeId> = self
                .tables
                .iter()
                .filter(|table| table.database == row.name)
                .map(|table| self.resolve_known(&ids::table(&table.database, &table.name)))
                .collect();
            for member in members {
                if self.nodes.contains_key(&member) {
                    self.edge(&id, &member, EdgeKind::Replicates, None);
                }
            }
        }
    }

    fn finish(mut self) -> Graph {
        crate::model::assign_roles(&mut self.nodes, &self.edges);
        for members in crate::model::cycles(&self.nodes, &self.edges) {
            for member in &members {
                if let Some(node) = self.nodes.get_mut(member) {
                    node.flags.in_cycle = true;
                }
            }
            self.diagnostics.insert(Diagnostic::Cycle(members));
        }
        Graph {
            nodes: self.nodes.into_values().collect(),
            edges: self.edges.into_values().collect(),
            diagnostics: self.diagnostics.into_iter().collect(),
        }
    }
}

/// Bounded regex compile: ClickHouse uses re2, which this mostly matches.
fn compile(pattern: &str) -> Option<Regex> {
    RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
        .ok()
}

fn new_node(id: NodeId, kind: NodeKind, database: Option<String>, name: &str) -> Node {
    Node {
        id,
        kind,
        database,
        name: name.to_string(),
        label: name.to_string(),
        engine: None,
        role: Role::Landing,
        stats: NodeStats::default(),
        state: NodeState::Ok,
        detail: BTreeMap::new(),
        flags: NodeFlags::default(),
    }
}
