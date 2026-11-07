//! The schema tree's model: node ids, what each node shows, and building a `TreeModel` from a
//! target's loaded catalog.
//!
//! Ids are `/`-joined, percent-encoded components (`%` and `/` are encoded, so names with `.`,
//! `/` and spaces round-trip):
//!
//! | Level | Id | Label | Trailing |
//! | --- | --- | --- | --- |
//! | system group | `sys` | `System` | — |
//! | database | `db/<db>` | name | size |
//! | group | `grp/<db>/<tables\|views\|mvs\|dicts>` | `Tables 12` | — |
//! | object | `obj/<db>/<name>` | name | badge + compressed size |
//! | column | `col/<db>/<name>/<column>` | name | type, key marker |
//! | placeholder | `load/<parent id>` | `Loading…` / the error (with Retry) | — |
//!
//! Building is pure (a [`BuildInput`] in, a model out), so a huge schema builds off the UI thread.

use std::collections::{BTreeMap, HashSet};

use rune_kit::TreeModel;
use wb_query::catalog::{CatalogSnapshot, ObjectKind, SearchHit};

/// Databases shown under the collapsed "System" group.
pub const SYSTEM_DBS: [&str; 3] = ["system", "INFORMATION_SCHEMA", "information_schema"];

/// The id of the "System" group.
pub const SYSTEM_ID: &str = "sys";

/// One id component, `%`- and `/`-encoded.
pub fn enc(part: &str) -> String {
    let mut out = String::with_capacity(part.len());
    for c in part.chars() {
        match c {
            '%' => out.push_str("%25"),
            '/' => out.push_str("%2F"),
            c => out.push(c),
        }
    }
    out
}

/// [`enc`] undone; `None` for a malformed escape.
pub fn dec(part: &str) -> Option<String> {
    let mut out = String::with_capacity(part.len());
    let mut rest = part;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let code = rest.get(i + 1..i + 3)?;
        out.push(match code {
            "25" => '%',
            "2F" | "2f" => '/',
            _ => return None,
        });
        rest = &rest[i + 3..];
    }
    out.push_str(rest);
    Some(out)
}

/// A database's four object groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Group {
    Tables,
    Views,
    Mvs,
    Dicts,
}

impl Group {
    pub const ALL: [Group; 4] = [Group::Tables, Group::Views, Group::Mvs, Group::Dicts];

    pub fn of(kind: ObjectKind) -> Group {
        match kind {
            ObjectKind::Table => Group::Tables,
            ObjectKind::View => Group::Views,
            ObjectKind::MaterializedView => Group::Mvs,
            ObjectKind::Dictionary => Group::Dicts,
        }
    }

    pub fn id_part(self) -> &'static str {
        match self {
            Group::Tables => "tables",
            Group::Views => "views",
            Group::Mvs => "mvs",
            Group::Dicts => "dicts",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Group::Tables => "Tables",
            Group::Views => "Views",
            Group::Mvs => "Materialized views",
            Group::Dicts => "Dictionaries",
        }
    }

    fn parse(s: &str) -> Option<Group> {
        Group::ALL.into_iter().find(|g| g.id_part() == s)
    }
}

/// A node id, parsed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NodeId {
    System,
    Database(String),
    Group(String, Group),
    Object(String, String),
    Column(String, String, String),
    /// The placeholder under this parent.
    Load(Box<NodeId>),
}

impl NodeId {
    pub fn id(&self) -> String {
        match self {
            NodeId::System => SYSTEM_ID.to_owned(),
            NodeId::Database(d) => format!("db/{}", enc(d)),
            NodeId::Group(d, g) => format!("grp/{}/{}", enc(d), g.id_part()),
            NodeId::Object(d, n) => format!("obj/{}/{}", enc(d), enc(n)),
            NodeId::Column(d, n, c) => format!("col/{}/{}/{}", enc(d), enc(n), enc(c)),
            NodeId::Load(p) => format!("load/{}", p.id()),
        }
    }

    pub fn parse(id: &str) -> Option<NodeId> {
        if id == SYSTEM_ID {
            return Some(NodeId::System);
        }
        if let Some(rest) = id.strip_prefix("load/") {
            return Some(NodeId::Load(Box::new(NodeId::parse(rest)?)));
        }
        let parts: Vec<&str> = id.split('/').collect();
        match parts.as_slice() {
            ["db", d] => Some(NodeId::Database(dec(d)?)),
            ["grp", d, g] => Some(NodeId::Group(dec(d)?, Group::parse(g)?)),
            ["obj", d, n] => Some(NodeId::Object(dec(d)?, dec(n)?)),
            ["col", d, n, c] => Some(NodeId::Column(dec(d)?, dec(n)?, dec(c)?)),
            _ => None,
        }
    }
}

/// What a row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    System,
    Database,
    Group,
    Object(ObjectKind),
    Column,
    Loading,
    /// A failed load: the label is the error; Retry reloads the parent.
    Failed,
}

/// A dictionary's status dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dot {
    Loaded,
    Loading,
    Failed,
    NotLoaded,
}

impl Dot {
    pub fn of(status: &str) -> Dot {
        match status {
            "LOADED" | "LOADED_AND_RELOADING" => Dot::Loaded,
            "LOADING" => Dot::Loading,
            "FAILED" | "FAILED_AND_RELOADING" => Dot::Failed,
            _ => Dot::NotLoaded,
        }
    }
}

/// One tree node's data: everything its row draws.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub kind: NodeKind,
    pub label: String,
    /// The engine badge of an object.
    pub badge: Option<&'static str>,
    /// Faint mono text at the end: a size, or a column's type.
    pub trailing: String,
    /// A column's key marker (`PK`, `SK`, `PART`).
    pub marker: String,
    pub dot: Option<Dot>,
}

impl Node {
    fn new(kind: NodeKind, label: impl Into<String>) -> Node {
        Node {
            kind,
            label: label.into(),
            badge: None,
            trailing: String::new(),
            marker: String::new(),
            dot: None,
        }
    }

    pub fn label(n: &Node) -> &str {
        &n.label
    }
}

/// `1.2 MiB` style sizes (binary units, one decimal under 10).
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else if v < 10.0 {
        format!("{v:.1} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

/// How a load stands, for the placeholder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadMark {
    Loading,
    Failed(super::state::LoadError),
}

/// Everything a build reads. Owned and cheap to clone (the catalog's parts are `Arc`s), so it
/// can move to a worker.
#[derive(Clone, Debug, Default)]
pub struct BuildInput {
    pub catalog: CatalogSnapshot,
    /// The database list failed to load.
    pub databases_failed: Option<super::state::LoadError>,
    /// Per database: a running or failed object load.
    pub db_marks: BTreeMap<String, LoadMark>,
    /// Per `(db, table)`: a running or failed column load.
    pub col_marks: BTreeMap<(String, String), LoadMark>,
    /// Server search hits in databases whose objects aren't loaded.
    pub partial: BTreeMap<String, Vec<SearchHit>>,
    pub show_system: bool,
    /// Ids open before the build, kept open.
    pub open: HashSet<String>,
    pub selected: Option<String>,
    /// The tree's element key.
    pub key: String,
}

fn placeholder(m: &mut TreeModel<Node>, parent: &NodeId, mark: Option<&LoadMark>) {
    let pid = parent.id();
    let node = match mark {
        Some(LoadMark::Failed(e)) => Node::new(NodeKind::Failed, e.message.clone()),
        _ => Node::new(NodeKind::Loading, "Loading…"),
    };
    m.insert(
        Some(&pid),
        NodeId::Load(Box::new(parent.clone())).id(),
        node,
    );
}

/// The key markers of a column: `PK`, `SK` (sorting, not primary), `PART`.
fn marker(c: &wb_query::catalog::ColumnInfo) -> String {
    let mut m = Vec::new();
    if c.in_primary_key {
        m.push("PK");
    } else if c.in_sorting_key {
        m.push("SK");
    }
    if c.in_partition_key {
        m.push("PART");
    }
    m.join(" ")
}

fn add_database(
    m: &mut TreeModel<Node>,
    parent: Option<&str>,
    b: &BuildInput,
    name: &str,
    size: u64,
) {
    let dbid = NodeId::Database(name.to_owned());
    let mut node = Node::new(NodeKind::Database, name);
    if size > 0 {
        node.trailing = bytes(size);
    }
    m.insert(parent, dbid.id(), node);
    let objects = b.catalog.objects(name);
    let hits = b.partial.get(name);
    // Objects grouped by kind: the loaded list, else the search hits.
    let mut groups: BTreeMap<Group, Vec<(String, ObjectKind, &'static str, u64)>> = BTreeMap::new();
    match (objects, hits) {
        (Some(o), _) => {
            for t in &o.tables {
                let size = o.sizes.get(&t.name).map_or(0, |p| p.compressed);
                groups.entry(Group::of(t.kind)).or_default().push((
                    t.name.clone(),
                    t.kind,
                    t.badge,
                    size,
                ));
            }
        }
        (None, Some(hits)) => {
            let mut seen = HashSet::new();
            for h in hits {
                if !seen.insert(h.table.clone()) {
                    continue;
                }
                let (kind, badge) = wb_query::catalog::classify_engine(&h.engine, None);
                groups
                    .entry(Group::of(kind))
                    .or_default()
                    .push((h.table.clone(), kind, badge, 0));
            }
        }
        (None, None) => {}
    }
    let full = objects.is_some();
    for (g, list) in &groups {
        let gid = NodeId::Group(name.to_owned(), *g);
        let label = if full {
            format!("{} {}", g.title(), list.len())
        } else {
            g.title().to_owned()
        };
        m.insert(
            Some(&dbid.id()),
            gid.id(),
            Node::new(NodeKind::Group, label),
        );
        for (obj, kind, badge, size) in list {
            let oid = NodeId::Object(name.to_owned(), obj.clone());
            let mut n = Node::new(NodeKind::Object(*kind), obj.clone());
            n.badge = Some(badge);
            if *size > 0 {
                n.trailing = bytes(*size);
            }
            if *kind == ObjectKind::Dictionary {
                let status = objects.and_then(|o| o.dict(obj)).map(|d| d.status.as_str());
                n.dot = status.map(Dot::of);
            }
            m.insert(Some(&gid.id()), oid.id(), n);
            add_columns(m, b, name, obj, &oid, hits);
        }
    }
    if !full {
        placeholder(m, &dbid, b.db_marks.get(name));
    }
}

fn add_columns(
    m: &mut TreeModel<Node>,
    b: &BuildInput,
    db: &str,
    table: &str,
    oid: &NodeId,
    hits: Option<&Vec<SearchHit>>,
) {
    let key = (db.to_owned(), table.to_owned());
    if let Some(cols) = b.catalog.columns(db, table) {
        for c in cols.iter() {
            let mut n = Node::new(NodeKind::Column, c.name.clone());
            n.trailing = c.type_text.clone();
            n.marker = marker(c);
            let cid = NodeId::Column(db.to_owned(), table.to_owned(), c.name.clone());
            m.insert(Some(&oid.id()), cid.id(), n);
        }
        return;
    }
    // Column hits from a search, before the table's columns load.
    for h in hits.into_iter().flatten().filter(|h| h.table == table) {
        if let Some((col, ty)) = &h.column {
            let mut n = Node::new(NodeKind::Column, col.clone());
            n.trailing = ty.clone();
            let cid = NodeId::Column(db.to_owned(), table.to_owned(), col.clone());
            m.insert(Some(&oid.id()), cid.id(), n);
        }
    }
    placeholder(m, oid, b.col_marks.get(&key));
}

/// The tree for `b`: databases (the system ones under "System" when shown), their groups,
/// objects and columns, with a placeholder wherever a level isn't loaded. Open ids and the
/// selection carry over.
pub fn build(b: &BuildInput) -> TreeModel<Node> {
    let mut m = TreeModel::new().key(b.key.clone());
    let Some(dbs) = b.catalog.databases() else {
        let node = match &b.databases_failed {
            Some(e) => Node::new(NodeKind::Failed, e.message.clone()),
            None => Node::new(NodeKind::Loading, "Loading…"),
        };
        m.insert(None, "load/root", node);
        return m;
    };
    let (system, user): (Vec<_>, Vec<_>) = dbs
        .iter()
        .partition(|d| SYSTEM_DBS.contains(&d.name.as_str()));
    for d in &user {
        add_database(&mut m, None, b, &d.name, d.bytes);
    }
    if b.show_system && !system.is_empty() {
        m.insert(None, SYSTEM_ID, Node::new(NodeKind::System, "System"));
        for d in &system {
            add_database(&mut m, Some(SYSTEM_ID), b, &d.name, d.bytes);
        }
    }
    for id in &b.open {
        m.set_expanded(id, true);
    }
    if let Some(sel) = &b.selected {
        m.select(sel);
    }
    m
}

/// Every open id of `m` (rows with children only).
pub fn open_ids(m: &TreeModel<Node>) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut stack: Vec<String> = m.children(None).map(str::to_owned).collect();
    while let Some(id) = stack.pop() {
        if m.has_children(&id) {
            if m.is_expanded(&id) {
                out.insert(id.clone());
            }
            stack.extend(m.children(Some(&id)).map(str::to_owned));
        }
    }
    out
}

/// Nodes in a build of `b`, roughly (decides whether to build off the UI thread).
pub fn size_of(b: &BuildInput) -> usize {
    let dbs = b.catalog.databases().map_or(0, <[_]>::len);
    let objs: usize = b
        .catalog
        .loaded_databases()
        .iter()
        .filter_map(|d| b.catalog.objects(d))
        .map(|o| o.tables.len() * 2)
        .sum();
    dbs + objs
}

/// The text inserting `node` puts in an editor whose database is `tab_db`: an object as
/// `db.name` (just `name` in its own database), a column or database by name, quoted as needed.
pub fn name_text(node: &NodeId, tab_db: Option<&str>) -> Option<String> {
    match node {
        NodeId::Database(d) => Some(quote_name(d)),
        NodeId::Object(d, n) if tab_db == Some(d.as_str()) => Some(quote_name(n)),
        NodeId::Object(d, n) => Some(qualified(d, n)),
        NodeId::Column(_, _, c) => Some(quote_name(c)),
        _ => None,
    }
}

/// Words that break a bare table or column name in a query (clause keywords). Other keywords
/// (`events`, `tables`, `type`, …) work as names, so they stay bare.
const CLAUSE_WORDS: &[&str] = &[
    "ALL",
    "AND",
    "ANY",
    "ARRAY",
    "AS",
    "ASC",
    "BETWEEN",
    "BY",
    "CASE",
    "CROSS",
    "DESC",
    "DISTINCT",
    "ELSE",
    "END",
    "EXCEPT",
    "FINAL",
    "FORMAT",
    "FROM",
    "FULL",
    "GLOBAL",
    "GROUP",
    "HAVING",
    "ILIKE",
    "IN",
    "INNER",
    "INTERSECT",
    "INTERVAL",
    "INTO",
    "IS",
    "JOIN",
    "LEFT",
    "LIKE",
    "LIMIT",
    "NOT",
    "NULL",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "PREWHERE",
    "QUALIFY",
    "RIGHT",
    "SAMPLE",
    "SELECT",
    "SETTINGS",
    "THEN",
    "TOP",
    "UNION",
    "USING",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
];

/// `name` as an identifier: bare when it is a plain word and not a clause keyword, else
/// backquoted with `lex::quote_ident`'s escapes.
pub fn quote_name(name: &str) -> String {
    let plain = name
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !CLAUSE_WORDS.iter().any(|w| w.eq_ignore_ascii_case(name));
    if plain {
        return name.to_owned();
    }
    let mut out = String::with_capacity(name.len() + 2);
    out.push('`');
    for c in name.chars() {
        if c == '`' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('`');
    out
}

/// `db.name`, each part quoted as needed.
pub fn qualified(db: &str, name: &str) -> String {
    format!("{}.{}", quote_name(db), quote_name(name))
}

/// `db.table[.column]`, quoted as needed (⌘C).
pub fn qualified_name(node: &NodeId) -> Option<String> {
    match node {
        NodeId::Database(d) => Some(quote_name(d)),
        NodeId::Object(d, n) => Some(qualified(d, n)),
        NodeId::Column(d, n, c) => Some(format!("{}.{}", qualified(d, n), quote_name(c))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_awkward_names() {
        for name in [
            "a.b",
            "a/b",
            "100%",
            "my table",
            "événements",
            "日本",
            "%2F",
            "/",
            "",
        ] {
            for id in [
                NodeId::Database(name.into()),
                NodeId::Group(name.into(), Group::Mvs),
                NodeId::Object("db".into(), name.into()),
                NodeId::Column(name.into(), name.into(), name.into()),
                NodeId::Load(Box::new(NodeId::Object(name.into(), "t".into()))),
            ] {
                let s = id.id();
                assert_eq!(NodeId::parse(&s), Some(id.clone()), "{s}");
                assert_eq!(s.matches('/').count(), id.id().matches('/').count());
            }
            assert_eq!(dec(&enc(name)).as_deref(), Some(name));
        }
        assert_eq!(NodeId::Object("a".into(), "x/y".into()).id(), "obj/a/x%2Fy");
        assert_eq!(
            NodeId::parse("load/db/analytics"),
            Some(NodeId::Load(Box::new(NodeId::Database("analytics".into()))))
        );
        assert_eq!(NodeId::parse("obj/a"), None);
        assert_eq!(dec("%zz"), None);
    }

    #[test]
    fn sizes_read_like_a_finder() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(390_875), "382 KiB");
        assert_eq!(bytes(5 << 30), "5.0 GiB");
    }
}
