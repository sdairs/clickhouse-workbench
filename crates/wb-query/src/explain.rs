//! EXPLAIN for one statement (WB-031): the SQL each view sends ([`explain_sql`]), mapping an
//! error's position back to the statement ([`unprefix`]), and parsers for what comes back: the
//! `EXPLAIN PLAN json = 1` tree ([`parse_plan_json`]) with the index analysis it carries
//! ([`indexes`]), the `EXPLAIN PIPELINE` text ([`parse_pipeline`]) and `EXPLAIN ESTIMATE` rows
//! ([`estimate_rows`]). No IO.
//!
//! EXPLAIN output arrives as rows of one `explain` String column; [`explain_text`] joins them
//! with `\n`. Plain-text `EXPLAIN PLAN` is never parsed: its layout changed between 24.10
//! (indented) and 26.9 (tree glyphs, an `Output:` header). Only `json = 1` is stable. The plan's
//! index type is `MinMax` up to 24.x and `Min-Max` on 26.x ([`IndexUse::kind`] reads both as
//! `Min-Max`); 26.x adds a `Statistics` row when a table has automatic statistics.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::error::QueryError;
use crate::result::{CellRef, ResultSet};
use crate::transport::QueryRequest;

/// The marker kind of every EXPLAIN request (`/* chwb:explain */`).
pub const TAG: &str = "explain";

/// The views that send a query (Indexes reads the Plan's JSON).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExplainKind {
    Plan,
    Pipeline,
    Estimate,
}

impl ExplainKind {
    /// The clause put before the statement. `description = 1` is the default but spelled out,
    /// so a server default change cannot drop it.
    pub fn prefix(self) -> &'static str {
        match self {
            ExplainKind::Plan => {
                "EXPLAIN PLAN json = 1, actions = 1, indexes = 1, description = 1 "
            }
            ExplainKind::Pipeline => "EXPLAIN PIPELINE ",
            ExplainKind::Estimate => "EXPLAIN ESTIMATE ",
        }
    }
}

/// Why EXPLAIN output could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplainError {
    /// Not JSON, or not the `[{"Plan": …}]` shape.
    Json(String),
}

impl std::fmt::Display for ExplainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExplainError::Json(e) => write!(f, "unreadable EXPLAIN output: {e}"),
        }
    }
}

impl std::error::Error for ExplainError {}

/// `stmt` with `kind`'s EXPLAIN clause before it, and the clause's length in bytes. A trailing
/// `;` and whitespace are dropped (they would end the EXPLAIN early on some servers).
pub fn explain_sql(kind: ExplainKind, stmt: &str) -> (String, usize) {
    let body = stmt.trim_end().trim_end_matches(';').trim_end();
    let prefix = kind.prefix();
    (format!("{prefix}{body}"), prefix.len())
}

/// The request for `kind` over `stmt`: an app query (`/* chwb:explain */`), sessionless.
/// Returns the prefix length to give [`unprefix`].
pub fn request(kind: ExplainKind, stmt: &str) -> (QueryRequest, usize) {
    let (sql, prefix) = explain_sql(kind, stmt);
    (
        QueryRequest::internal(sql, BTreeMap::new()).tag(TAG),
        prefix,
    )
}

/// Maps a server error's position from the EXPLAIN text back to the statement: byte `n` of the
/// EXPLAIN text is byte `n − prefix` of the statement (a position inside the clause is dropped).
/// Transports already shifted it past the `/* chwb:… */` marker.
pub fn unprefix(e: QueryError, prefix: usize) -> QueryError {
    match e {
        QueryError::Server(s) => QueryError::Server(s.unshift(prefix)),
        e => e,
    }
}

/// The `explain` column's rows joined with `\n` (the first column, whatever its name).
pub fn explain_text(rs: &ResultSet) -> String {
    let mut out = String::new();
    for r in 0..rs.len() {
        if r > 0 {
            out.push('\n');
        }
        out.push_str(&cell_text(rs.cell(r, 0)));
    }
    out
}

/// Text of a cell as the user would read it.
pub(crate) fn cell_text(c: CellRef<'_>) -> String {
    match c {
        CellRef::Text(t)
        | CellRef::Temporal(t)
        | CellRef::Enum(t)
        | CellRef::Uuid(t)
        | CellRef::Ip(t)
        | CellRef::Big(t)
        | CellRef::BigDecimal(t)
        | CellRef::Json(t) => t.to_owned(),
        CellRef::Int(i) => i.to_string(),
        CellRef::UInt(u) => u.to_string(),
        CellRef::Bool(b) => b.to_string(),
        CellRef::Float(f) => f.to_string(),
        CellRef::Decimal { mantissa, .. } => mantissa.to_string(),
        CellRef::Null => String::new(),
    }
}

/// A cell as a non-negative integer (quoted 64-bit integers included).
pub(crate) fn cell_u64(c: CellRef<'_>) -> u64 {
    match c {
        CellRef::UInt(u) => u,
        CellRef::Int(i) => u64::try_from(i).unwrap_or(0),
        CellRef::Bool(b) => u64::from(b),
        CellRef::Float(f) if f >= 0.0 => f as u64,
        CellRef::Big(t) | CellRef::Text(t) => t.trim_matches('"').parse().unwrap_or(0),
        _ => 0,
    }
}

/// One step of the query plan.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanNode {
    /// `Node Type`: `Expression`, `ReadFromMergeTree`, …
    pub node_type: String,
    pub description: Option<String>,
    /// `Expression.Inputs` as `(Name, Type)`.
    pub inputs: Vec<(String, String)>,
    /// `Expression.Actions` as `Result Name : Result Type`.
    pub actions: Vec<String>,
    /// A `ReadFromMergeTree`'s index analysis, in plan order.
    pub indexes: Vec<IndexUse>,
    pub children: Vec<PlanNode>,
    /// Every other key, as the server sent it (`Parts`, `Granules`, `Read Type`, `Keys`, …).
    pub extra: Map<String, Value>,
}

impl PlanNode {
    /// A MergeTree read's granules after every index, and before the first: `(selected,
    /// initial)`. The node's own `Granules` is the final count; without it, the last index's.
    pub fn granules(&self) -> Option<(u64, u64)> {
        let first = self.indexes.first()?;
        let selected = self
            .extra
            .get("Granules")
            .and_then(as_u64)
            .or_else(|| self.indexes.last().map(|i| i.granules.0))?;
        Some((selected, first.granules.1))
    }

    /// This node and every node under it, depth first (plan order).
    pub fn walk(&self) -> Vec<&PlanNode> {
        let mut out = vec![self];
        for c in &self.children {
            out.extend(c.walk());
        }
        out
    }
}

/// One index a `ReadFromMergeTree` applied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndexUse {
    /// `Min-Max` (also for 24.x's `MinMax`), `Partition`, `PrimaryKey`, `Skip`, `Statistics`, …
    pub kind: String,
    /// A skip index's name.
    pub name: Option<String>,
    /// A skip index's type and granularity (`bloom_filter GRANULARITY 1`).
    pub description: Option<String>,
    pub keys: Vec<String>,
    pub condition: Option<String>,
    /// `(Selected Parts, Initial Parts)`.
    pub parts: (u64, u64),
    /// `(Selected Granules, Initial Granules)`.
    pub granules: (u64, u64),
    /// `Search Algorithm` (26.x, primary key: `binary search` or `generic exclusion search`).
    pub search: Option<String>,
    /// The read's table (`db.t`), from its node's `Description`.
    pub table: Option<String>,
}

impl IndexUse {
    /// The share of granules this index skipped, 0–1 (`None` when it saw none).
    pub fn skipped(&self) -> Option<f32> {
        let (sel, init) = self.granules;
        (init > 0).then(|| 1.0 - sel.min(init) as f32 / init as f32)
    }
}

fn as_u64(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn as_str(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a.iter().filter_map(|x| as_str(Some(x))).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

fn index_use(v: &Value, table: Option<&str>) -> Option<IndexUse> {
    let o = v.as_object()?;
    let n = |k: &str| o.get(k).and_then(as_u64).unwrap_or(0);
    let kind = as_str(o.get("Type")).unwrap_or_default();
    Some(IndexUse {
        kind: if kind == "MinMax" {
            "Min-Max".to_owned()
        } else {
            kind
        },
        name: as_str(o.get("Name")),
        description: as_str(o.get("Description")),
        keys: strings(o.get("Keys")),
        condition: as_str(o.get("Condition")),
        parts: (n("Selected Parts"), n("Initial Parts")),
        granules: (n("Selected Granules"), n("Initial Granules")),
        search: as_str(o.get("Search Algorithm")),
        table: table.map(str::to_owned),
    })
}

fn plan_node(v: &Value) -> Result<PlanNode, ExplainError> {
    let Value::Object(o) = v else {
        return Err(ExplainError::Json("a plan node is not an object".into()));
    };
    let mut node = PlanNode {
        node_type: as_str(o.get("Node Type")).unwrap_or_default(),
        description: as_str(o.get("Description")),
        ..PlanNode::default()
    };
    let table = (node.node_type.starts_with("ReadFrom"))
        .then(|| node.description.clone())
        .flatten();
    for (k, val) in o {
        match k.as_str() {
            "Node Type" | "Description" => {}
            "Expression" => {
                if let Some(e) = val.as_object() {
                    if let Some(Value::Array(ins)) = e.get("Inputs") {
                        node.inputs = ins
                            .iter()
                            .map(|i| {
                                (
                                    as_str(i.get("Name")).unwrap_or_default(),
                                    as_str(i.get("Type")).unwrap_or_default(),
                                )
                            })
                            .collect();
                    }
                    if let Some(Value::Array(acts)) = e.get("Actions") {
                        node.actions = acts
                            .iter()
                            .map(|a| {
                                format!(
                                    "{} : {}",
                                    as_str(a.get("Result Name")).unwrap_or_default(),
                                    as_str(a.get("Result Type")).unwrap_or_default()
                                )
                            })
                            .collect();
                    }
                }
            }
            "Indexes" => {
                if let Value::Array(a) = val {
                    node.indexes = a
                        .iter()
                        .filter_map(|i| index_use(i, table.as_deref()))
                        .collect();
                }
            }
            "Plans" => {
                if let Value::Array(a) = val {
                    node.children = a.iter().map(plan_node).collect::<Result<_, _>>()?;
                }
            }
            _ => {
                node.extra.insert(k.clone(), val.clone());
            }
        }
    }
    Ok(node)
}

/// The plan of `EXPLAIN PLAN json = 1, …`: one root per array element's `Plan` (a `UNION`
/// gives one root with children). Missing keys read as empty.
pub fn parse_plan_json(text: &str) -> Result<Vec<PlanNode>, ExplainError> {
    let v: Value = serde_json::from_str(text).map_err(|e| ExplainError::Json(e.to_string()))?;
    let items = match v {
        Value::Array(a) => a,
        o @ Value::Object(_) => vec![o],
        _ => return Err(ExplainError::Json("not an array of plans".into())),
    };
    items
        .iter()
        .map(|i| match i.get("Plan") {
            Some(p) => plan_node(p),
            None => plan_node(i),
        })
        .collect()
}

/// Every index use of every MergeTree read, in plan order (one row per index per read).
pub fn indexes(plan: &[PlanNode]) -> Vec<IndexUse> {
    plan.iter()
        .flat_map(|r| r.walk())
        .flat_map(|n| n.indexes.iter().cloned())
        .collect()
}

/// One line of `EXPLAIN PIPELINE`: a plan step `(Name)` or a processor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PipeNode {
    /// The step's name without parentheses, or the processor's name.
    pub label: String,
    pub is_step: bool,
    /// `× N`: the processor runs N times in parallel.
    pub parallel: Option<u32>,
    /// `A → B`: input and output ports.
    pub ports: Option<(u32, u32)>,
    pub children: Vec<PipeNode>,
}

fn pipe_line(line: &str) -> PipeNode {
    let t = line.trim();
    if t.starts_with('(') && t.ends_with(')') {
        return PipeNode {
            label: t[1..t.len() - 1].to_owned(),
            is_step: true,
            ..PipeNode::default()
        };
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    let mut label = Vec::new();
    let mut parallel = None;
    let mut ports = None;
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        if (w == "×" || w == "x")
            && i + 1 < words.len()
            && let Ok(n) = words[i + 1].parse()
        {
            parallel = Some(n);
            i += 2;
            continue;
        }
        if i + 2 < words.len()
            && words[i + 1] == "→"
            && let (Ok(a), Ok(b)) = (w.parse(), words[i + 2].parse())
        {
            ports = Some((a, b));
            i += 3;
            continue;
        }
        label.push(w);
        i += 1;
    }
    PipeNode {
        label: label.join(" "),
        is_step: false,
        parallel,
        ports,
        children: Vec::new(),
    }
}

/// The `EXPLAIN PIPELINE` text as a tree: each step `(Name)` holds the processors after it and
/// the steps indented deeper (a step's processors may sit deeper than the step itself).
pub fn parse_pipeline(text: &str) -> Vec<PipeNode> {
    // (indent, node) of the open steps, innermost last.
    let mut stack: Vec<(usize, PipeNode)> = Vec::new();
    let mut roots = Vec::new();
    fn close(stack: &mut Vec<(usize, PipeNode)>, roots: &mut Vec<PipeNode>) {
        if let Some((_, n)) = stack.pop() {
            match stack.last_mut() {
                Some((_, p)) => p.children.push(n),
                None => roots.push(n),
            }
        }
    }
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let node = pipe_line(line);
        if node.is_step {
            while stack.last().is_some_and(|(i, _)| *i >= indent) {
                close(&mut stack, &mut roots);
            }
            stack.push((indent, node));
        } else {
            while stack.last().is_some_and(|(i, _)| *i > indent) {
                close(&mut stack, &mut roots);
            }
            match stack.last_mut() {
                Some((_, p)) => p.children.push(node),
                None => roots.push(node),
            }
        }
    }
    while !stack.is_empty() {
        close(&mut stack, &mut roots);
    }
    roots
}

/// One row of `EXPLAIN ESTIMATE`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EstimateRow {
    pub database: String,
    pub table: String,
    pub parts: u64,
    pub rows: u64,
    pub marks: u64,
}

/// `EXPLAIN ESTIMATE`'s rows, read by column name.
pub fn estimate_rows(rs: &ResultSet) -> Vec<EstimateRow> {
    let col = |name: &str| rs.schema().columns.iter().position(|c| c.name == name);
    let (db, tb, parts, rows, marks) = (
        col("database"),
        col("table"),
        col("parts"),
        col("rows"),
        col("marks"),
    );
    let text = |r: usize, c: Option<usize>| c.map(|c| cell_text(rs.cell(r, c))).unwrap_or_default();
    let num = |r: usize, c: Option<usize>| c.map_or(0, |c| cell_u64(rs.cell(r, c)));
    (0..rs.len())
        .map(|r| EstimateRow {
            database: text(r, db),
            table: text(r, tb),
            parts: num(r, parts),
            rows: num(r, rows),
            marks: num(r, marks),
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    #[test]
    fn pipe_lines() {
        let n = pipe_line("        NumbersRange × 4 0 → 1");
        assert_eq!(n.label, "NumbersRange");
        assert_eq!((n.parallel, n.ports), (Some(4), Some((0, 1))));
        let s = pipe_line("  (ReadFromSystemNumbers)");
        assert!(s.is_step && s.label == "ReadFromSystemNumbers");
        let r = pipe_line("Resize 4 → 1");
        assert_eq!(
            (r.label.as_str(), r.parallel, r.ports),
            ("Resize", None, Some((4, 1)))
        );
    }

    #[test]
    fn plan_tolerates_missing_keys() {
        let p = parse_plan_json(
            r#"[{"Plan": {"Node Type": "ReadFromMergeTree", "Indexes": [{"Type": "MinMax"}]}}]"#,
        )
        .unwrap();
        assert_eq!(p[0].indexes[0].kind, "Min-Max");
        assert_eq!(p[0].indexes[0].granules, (0, 0));
        assert_eq!(p[0].indexes[0].skipped(), None);
        assert!(parse_plan_json("not json").is_err());
        assert!(parse_plan_json("[]").unwrap().is_empty());
    }
}
