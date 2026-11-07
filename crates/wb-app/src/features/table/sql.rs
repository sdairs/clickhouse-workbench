//! The Table page's SQL, all pure (WB-033 "Data and commands"): the Data tab's page and count
//! ([`build_select`], [`build_count`]), the metadata reads of the other tabs, the top-level `TTL`
//! clause of a create query ([`ttl_clause`]) and which engines may be read directly
//! ([`data_policy`]).
//!
//! Filter values are query parameters `{f<i>:<T>}`, `T` the column's type without
//! `LowCardinality` (`Array(T)` for `IN`, `String` for the `LIKE` family), sent as `param_f<i>` in
//! the text form ClickHouse parses for that type (escaped like a TSV field; an `IN` list is an
//! array literal, `['a', 'b']`). Over the Query API, which takes no parameters, the same values
//! are inlined as `CAST(<string literal> AS <T>)`. Every app query is tagged `/* chwb:table */`.

use std::collections::BTreeMap;

use rune_kit::SortDir;
use wb_query::catalog::queries::{escape_param, inline, qualified};
use wb_query::catalog::{ColumnInfo, ObjectKind, TableInfo, base_engine};
use wb_query::lex::{Tok, quote_ident, quote_string, tokens};
use wb_query::transport::{Caps, QueryRequest};
use wb_query::types::ChType;

/// The marker kind of every Table page query.
pub const TAG: &str = "table";
/// Page sizes the Data tab offers, and its default.
pub const PAGE_SIZES: [u32; 4] = [100, 200, 500, 1000];
pub const DEFAULT_PAGE_SIZE: u32 = 200;
/// Offsets past this warn that a deep page reads every skipped row.
pub const DEEP_OFFSET: u64 = 1_000_000;
/// Parts listed at most (the query asks one more, to tell when it was cut).
pub const PARTS_CAP: usize = 10_000;
/// The SAMPLE ratio's range.
pub const SAMPLE_RANGE: (f64, f64) = (0.001, 1.0);

/// One filter operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Like,
    ILike,
    NotLike,
    In,
    IsNull,
    IsNotNull,
    /// A free-form `WHERE` expression (the column is ignored).
    Expr,
}

impl FilterOp {
    pub const ALL: [FilterOp; 13] = [
        FilterOp::Eq,
        FilterOp::Ne,
        FilterOp::Lt,
        FilterOp::Le,
        FilterOp::Gt,
        FilterOp::Ge,
        FilterOp::Like,
        FilterOp::ILike,
        FilterOp::NotLike,
        FilterOp::In,
        FilterOp::IsNull,
        FilterOp::IsNotNull,
        FilterOp::Expr,
    ];

    /// The SQL operator (and the chip's and picker's label); `WHERE` for an expression.
    pub fn label(self) -> &'static str {
        match self {
            FilterOp::Eq => "=",
            FilterOp::Ne => "!=",
            FilterOp::Lt => "<",
            FilterOp::Le => "<=",
            FilterOp::Gt => ">",
            FilterOp::Ge => ">=",
            FilterOp::Like => "LIKE",
            FilterOp::ILike => "ILIKE",
            FilterOp::NotLike => "NOT LIKE",
            FilterOp::In => "IN",
            FilterOp::IsNull => "IS NULL",
            FilterOp::IsNotNull => "IS NOT NULL",
            FilterOp::Expr => "WHERE",
        }
    }

    pub fn from_label(l: &str) -> Option<FilterOp> {
        FilterOp::ALL.into_iter().find(|o| o.label() == l)
    }

    /// Whether it reads a value (everything but the `NULL` tests).
    pub fn takes_value(self) -> bool {
        !matches!(self, FilterOp::IsNull | FilterOp::IsNotNull)
    }
}

/// The operators a column of type `ty` offers: comparisons and `IN` on scalars, the `LIKE`
/// family on strings, the `NULL` tests on `Nullable`, and the expression always.
pub fn ops_for(ty: &ChType) -> Vec<FilterOp> {
    let (base, nullable) = ty.base();
    let scalar = !matches!(
        base,
        ChType::Array(_)
            | ChType::Map(..)
            | ChType::Tuple(_)
            | ChType::Nested(_)
            | ChType::Json(_)
            | ChType::Object(_)
            | ChType::Dynamic(_)
            | ChType::Variant(_)
            | ChType::AggregateFunction(_)
            | ChType::Geo(_)
    );
    let stringy = matches!(base, ChType::String | ChType::FixedString(_));
    let mut v = Vec::new();
    if scalar {
        v.extend([
            FilterOp::Eq,
            FilterOp::Ne,
            FilterOp::Lt,
            FilterOp::Le,
            FilterOp::Gt,
            FilterOp::Ge,
        ]);
    }
    if stringy {
        v.extend([FilterOp::Like, FilterOp::ILike, FilterOp::NotLike]);
    }
    if scalar {
        v.push(FilterOp::In);
    }
    if nullable {
        v.extend([FilterOp::IsNull, FilterOp::IsNotNull]);
    }
    v.push(FilterOp::Expr);
    v
}

/// One Data-tab filter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    pub column: String,
    pub op: FilterOp,
    pub value: String,
}

impl Filter {
    /// The chip's text: `status = 'paid'`, `ts >= 2026-11-01`, `note IS NULL`, `(expr)`.
    pub fn chip(&self, numeric: bool) -> String {
        match self.op {
            FilterOp::Expr => self.value.clone(),
            FilterOp::IsNull | FilterOp::IsNotNull => {
                format!("{} {}", self.column, self.op.label())
            }
            FilterOp::In => format!("{} IN ({})", self.column, self.value.trim()),
            op if numeric => format!("{} {} {}", self.column, op.label(), self.value),
            op => format!("{} {} '{}'", self.column, op.label(), self.value),
        }
    }
}

/// What the Data tab reads: filters (combined with `AND`), the server-side order, the page.
#[derive(Clone, Debug, PartialEq)]
pub struct DataQuery {
    pub filters: Vec<Filter>,
    /// `None`: the sorting key's order (or none, without one).
    pub order: Option<(String, SortDir)>,
    pub page_size: u32,
    /// Zero-based.
    pub page: u64,
    pub sample: Option<f64>,
    pub final_: bool,
}

impl Default for DataQuery {
    fn default() -> Self {
        DataQuery {
            filters: Vec::new(),
            order: None,
            page_size: DEFAULT_PAGE_SIZE,
            page: 0,
            sample: None,
            final_: false,
        }
    }
}

impl DataQuery {
    pub fn offset(&self) -> u64 {
        self.page * u64::from(self.page_size)
    }
}

/// `ty` with every `LowCardinality` removed (a `Nullable` stays).
pub fn strip_low_cardinality(ty: &ChType) -> ChType {
    match ty {
        ChType::LowCardinality(t) => strip_low_cardinality(t),
        ChType::Nullable(t) => ChType::Nullable(Box::new(strip_low_cardinality(t))),
        t => t.clone(),
    }
}

/// Whether values of `ty` are written bare (numbers, booleans) rather than quoted.
fn bare(ty: &ChType) -> bool {
    ty.is_numeric() || matches!(ty.base().0, ChType::Bool)
}

/// An `IN` list (`a, b`) as an array literal in the column's text form: `['a', 'b']`, `[1, 2]`.
pub fn array_literal(list: &str, ty: &ChType) -> String {
    let items: Vec<String> = list
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| {
            if bare(ty) {
                v.to_owned()
            } else {
                quote_string(v)
            }
        })
        .collect();
    format!("[{}]", items.join(", "))
}

/// The object a Data page reads: a materialized view's `TO` target, else the object itself.
pub fn source(t: &TableInfo) -> (String, String) {
    match (&t.kind, &t.mv_target) {
        (ObjectKind::MaterializedView, Some((db, name))) => (db.clone(), name.clone()),
        _ => (t.database.clone(), t.name.clone()),
    }
}

/// Whether `engine` (or its `Replicated…` / `Shared…` form) merges rows on read with `FINAL`.
pub fn supports_final(engine: &str) -> bool {
    matches!(
        base_engine(engine),
        "ReplacingMergeTree"
            | "CollapsingMergeTree"
            | "VersionedCollapsingMergeTree"
            | "SummingMergeTree"
            | "AggregatingMergeTree"
    )
}

/// The sorting key when it orders anything (not empty, not `tuple()`).
pub fn sorting_key(t: &TableInfo) -> Option<&str> {
    let k = t.sorting_key.trim();
    (!k.is_empty() && k != "tuple()").then_some(k)
}

fn fmt_ratio(k: f64) -> String {
    let k = k.clamp(SAMPLE_RANGE.0, SAMPLE_RANGE.1);
    format!("{k}")
}

/// `FROM <src> [FINAL] [SAMPLE k] [WHERE …]`, with the parameters it binds.
fn from_where(
    t: &TableInfo,
    cols: &[ColumnInfo],
    q: &DataQuery,
    inline: bool,
) -> (String, BTreeMap<String, String>) {
    let (db, name) = source(t);
    let mut sql = format!("FROM {}", qualified(&db, &name));
    if q.final_ && supports_final(&t.engine) {
        sql.push_str(" FINAL");
    }
    if let Some(k) = q.sample.filter(|_| !t.sampling_key.trim().is_empty()) {
        sql.push_str(" SAMPLE ");
        sql.push_str(&fmt_ratio(k));
    }
    let mut params = BTreeMap::new();
    let mut parts = Vec::new();
    for (i, f) in q.filters.iter().enumerate() {
        if let Some(p) = condition(i, f, cols, inline, &mut params) {
            parts.push(p);
        }
    }
    if !parts.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&parts.join(" AND "));
    }
    (sql, params)
}

/// One filter's condition, binding its value as `f<i>` (or inlining it).
fn condition(
    i: usize,
    f: &Filter,
    cols: &[ColumnInfo],
    inline: bool,
    params: &mut BTreeMap<String, String>,
) -> Option<String> {
    if f.op == FilterOp::Expr {
        let e = f.value.trim();
        return (!e.is_empty()).then(|| format!("({e})"));
    }
    let ty = cols
        .iter()
        .find(|c| c.name == f.column)
        .map_or(ChType::String, |c| c.ty.clone());
    let col = quote_ident(&f.column);
    if !f.op.takes_value() {
        return Some(format!("{col} {}", f.op.label()));
    }
    let base = strip_low_cardinality(&ty);
    let (pty, value) = match f.op {
        FilterOp::In => (
            format!("Array({base})"),
            array_literal(&f.value, base.base().0),
        ),
        FilterOp::Like | FilterOp::ILike | FilterOp::NotLike => ("String".into(), f.value.clone()),
        _ => (base.to_string(), f.value.clone()),
    };
    let rhs = if inline {
        format!("CAST({} AS {pty})", quote_string(&value))
    } else {
        let name = format!("f{i}");
        let text = if f.op == FilterOp::In {
            // An array literal is parsed as written: its strings carry their own escapes.
            value
        } else {
            escape_param(&value)
        };
        params.insert(name.clone(), text);
        format!("{{{name}:{pty}}}")
    };
    Some(format!("{col} {} {rhs}", f.op.label()))
}

/// The ORDER BY a page uses: the chosen column, else the sorting key.
pub fn order_clause(t: &TableInfo, q: &DataQuery) -> Option<String> {
    match &q.order {
        Some((col, dir)) => Some(format!(
            "{} {}",
            quote_ident(col),
            match dir {
                SortDir::Ascending => "ASC",
                SortDir::Descending => "DESC",
            }
        )),
        None => sorting_key(t).map(str::to_owned),
    }
}

/// The Data tab's page: `SELECT * FROM … [FINAL] [SAMPLE k] [WHERE …] [ORDER BY …] LIMIT n
/// OFFSET m`, with its parameters (HTTP) or with the values inlined (`inline`, Query API).
pub fn build_select(
    t: &TableInfo,
    cols: &[ColumnInfo],
    q: &DataQuery,
    inline: bool,
) -> (String, BTreeMap<String, String>) {
    let (from, params) = from_where(t, cols, q, inline);
    let mut sql = format!("SELECT * {from}");
    if let Some(o) = order_clause(t, q) {
        sql.push_str(" ORDER BY ");
        sql.push_str(&o);
    }
    sql.push_str(&format!(" LIMIT {} OFFSET {}", q.page_size, q.offset()));
    (sql, params)
}

/// The page's SELECT without ORDER BY's paging: what export (WB-032) and "Open as query" run.
pub fn build_unpaged(t: &TableInfo, cols: &[ColumnInfo], q: &DataQuery) -> String {
    let (from, _) = from_where(t, cols, q, true);
    let mut sql = format!("SELECT * {from}");
    if let Some(o) = order_clause(t, q) {
        sql.push_str(" ORDER BY ");
        sql.push_str(&o);
    }
    sql
}

/// Whether the total needs a `count()` (filters, a sample or FINAL), not `total_rows`.
pub fn needs_count(t: &TableInfo, q: &DataQuery) -> bool {
    !q.filters.is_empty()
        || (q.sample.is_some() && !t.sampling_key.trim().is_empty())
        || (q.final_ && supports_final(&t.engine))
}

/// `SELECT count() FROM … [FINAL] [SAMPLE] [WHERE …]`, only when [`needs_count`].
pub fn build_count(
    t: &TableInfo,
    cols: &[ColumnInfo],
    q: &DataQuery,
    inline: bool,
) -> Option<(String, BTreeMap<String, String>)> {
    if !needs_count(t, q) {
        return None;
    }
    let (from, params) = from_where(t, cols, q, inline);
    Some((format!("SELECT count() {from}"), params))
}

/// The top-level `TTL …` clause of a `create_table_query`, without the keyword: from a `TTL` at
/// bracket depth 0 up to `SETTINGS`, `COMMENT` or the end. Column TTLs (inside the column list)
/// and `TTL` in strings, comments or quoted names don't count.
pub fn ttl_clause(create_table_query: &str) -> Option<String> {
    let sql = create_table_query;
    let mut depth = 0i32;
    let mut start = None;
    let mut end = sql.len();
    for (tok, r) in tokens(sql) {
        let word = &sql[r.clone()];
        match tok {
            Tok::Punct if word == "(" || word == "[" => depth += 1,
            Tok::Punct if word == ")" || word == "]" => depth -= 1,
            Tok::Keyword | Tok::Ident if depth == 0 => {
                if start.is_none() {
                    if word.eq_ignore_ascii_case("TTL") {
                        start = Some(r.end);
                    } else if word.eq_ignore_ascii_case("SELECT") {
                        return None;
                    }
                } else if word.eq_ignore_ascii_case("SETTINGS")
                    || word.eq_ignore_ascii_case("COMMENT")
                {
                    end = r.start;
                    break;
                }
            }
            _ => {}
        }
    }
    let s = start?;
    let clause = sql
        .get(s..end)?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!clause.is_empty()).then_some(clause)
}

/// Whether the Data tab reads this engine directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataPolicy {
    Allowed,
    /// Read, with this banner above the grid.
    Banner(&'static str),
    /// Not read: this says why.
    Disabled(&'static str),
}

/// Engines whose reads consume messages.
pub const STREAM_ENGINES: &[&str] = &[
    "Kafka",
    "RabbitMQ",
    "NATS",
    "S3Queue",
    "AzureQueue",
    "FileLog",
    "RedisStreams",
];

/// Integration engines that read another system on every query.
pub const EXTERNAL_ENGINES: &[&str] = &[
    "MySQL",
    "PostgreSQL",
    "MaterializedPostgreSQL",
    "MongoDB",
    "Redis",
    "SQLite",
    "ODBC",
    "JDBC",
    "S3",
    "GCS",
    "OSS",
    "COSN",
    "URL",
    "HDFS",
    "Hive",
    "AzureBlobStorage",
    "Iceberg",
    "IcebergS3",
    "IcebergAzure",
    "IcebergHDFS",
    "IcebergLocal",
    "DeltaLake",
    "DeltaLakeS3",
    "DeltaLakeAzure",
    "DeltaLakeLocal",
    "Hudi",
    "ExternalDistributed",
    "ArrowFlight",
    "YTsaurus",
];

pub const STREAM_NOTE: &str =
    "Reading this table directly consumes messages; it is read by its materialized views.";
pub const VIEW_NOTE: &str = "A view computes its rows on read.";
pub const DISTRIBUTED_NOTE: &str = "A Distributed table reads every shard.";
pub const EXTERNAL_NOTE: &str = "This table reads the external source on every page.";

/// Whether the Data tab reads `engine`: stream engines never (a read consumes), views,
/// Distributed and integration engines with a banner, everything else plainly.
pub fn data_policy(engine: &str) -> DataPolicy {
    match engine {
        e if STREAM_ENGINES.contains(&e) => DataPolicy::Disabled(STREAM_NOTE),
        "View" | "LiveView" | "WindowView" => DataPolicy::Banner(VIEW_NOTE),
        "Distributed" => DataPolicy::Banner(DISTRIBUTED_NOTE),
        e if EXTERNAL_ENGINES.contains(&e) => DataPolicy::Banner(EXTERNAL_NOTE),
        _ => DataPolicy::Allowed,
    }
}

fn unquote(tok: Tok, w: &str) -> Option<String> {
    match tok {
        Tok::Ident | Tok::Keyword => Some(w.to_owned()),
        Tok::String | Tok::QuotedIdent if w.len() >= 2 => {
            let inner = &w[1..w.len() - 1];
            let mut out = String::with_capacity(inner.len());
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => out.extend(chars.next()),
                    c => out.push(c),
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// `Distributed(cluster, db, table, …)`'s cluster and local table, from `engine_full`.
pub fn distributed_local(engine_full: &str) -> Option<(String, String, String)> {
    let args: Vec<(Tok, &str)> = tokens(engine_full)
        .filter(|(t, _)| !matches!(t, Tok::Space | Tok::Comment))
        .map(|(t, r)| (t, &engine_full[r]))
        .collect();
    let open = args.iter().position(|(_, w)| *w == "(")?;
    if !args.get(..open)?.iter().any(|(_, w)| *w == "Distributed") {
        return None;
    }
    let mut vals = Vec::new();
    let mut i = open + 1;
    while vals.len() < 3 {
        let (t, w) = *args.get(i)?;
        vals.push(unquote(t, w)?);
        match args.get(i + 1).map(|(_, w)| *w) {
            Some(",") => i += 2,
            _ if vals.len() == 3 => break,
            _ => return None,
        }
    }
    let mut v = vals.into_iter();
    Some((v.next()?, v.next()?, v.next()?))
}

// ---- metadata reads --------------------------------------------------------------------------

/// The object's `system.tables` row, with its full create query and storage policy.
pub const INFO: &str = "SELECT name, engine, engine_full, uuid, is_temporary, total_rows, total_bytes, comment, partition_key, sorting_key, primary_key, sampling_key, metadata_modification_time, create_table_query, storage_policy FROM system.tables WHERE database = {db:String} AND name = {t:String}";
pub const SIZES: &str = "SELECT table, sum(rows) AS rows, sum(bytes_on_disk) AS bytes_on_disk, sum(data_compressed_bytes) AS compressed, sum(data_uncompressed_bytes) AS uncompressed, count() AS parts, max(modification_time) AS last_modified FROM system.parts WHERE active AND database = {db:String} AND table = {t:String} GROUP BY table";
pub const MERGES: &str = "SELECT result_part_name, elapsed, progress, num_parts, total_size_bytes_compressed FROM system.merges WHERE database = {db:String} AND table = {t:String}";
pub const MUTATIONS: &str = "SELECT mutation_id, command, create_time, parts_to_do, latest_fail_reason FROM system.mutations WHERE database = {db:String} AND table = {t:String} AND NOT is_done";
pub const COLUMNS: &str = "SELECT name, type, position, default_kind, default_expression, comment, compression_codec, is_in_partition_key, is_in_sorting_key, is_in_primary_key, is_in_sampling_key, data_compressed_bytes, data_uncompressed_bytes, marks_bytes FROM system.columns WHERE database = {db:String} AND table = {t:String} ORDER BY position";

/// The Parts tab's list (`active` only unless `inactive`), one row past the cap.
pub fn parts_sql(inactive: bool) -> String {
    format!(
        "SELECT partition, name, part_type, active, rows, bytes_on_disk, data_compressed_bytes, data_uncompressed_bytes, marks, level, modification_time, min_time, max_time, disk_name FROM system.parts WHERE database = {{db:String}} AND table = {{t:String}}{} ORDER BY partition, min_block_number LIMIT {}",
        if inactive { "" } else { " AND active" },
        PARTS_CAP + 1
    )
}

/// The Parts tab grouped by partition.
pub fn partitions_sql(inactive: bool) -> String {
    format!(
        "SELECT partition, count() AS parts, sum(rows) AS rows, sum(bytes_on_disk) AS bytes, max(modification_time) AS modified FROM system.parts WHERE database = {{db:String}} AND table = {{t:String}}{} GROUP BY partition ORDER BY partition",
        if inactive { "" } else { " AND active" }
    )
}

/// A metadata read of `db`.`t` shaped for `caps`: parameters over HTTP, inlined otherwise.
pub fn meta_request(caps: Caps, sql: &str, db: &str, t: &str) -> QueryRequest {
    let p = [("db", db), ("t", t)];
    if caps.params {
        let map = p
            .iter()
            .map(|(k, v)| ((*k).to_owned(), escape_param(v)))
            .collect();
        return QueryRequest::internal(sql, map).tag(TAG);
    }
    QueryRequest::internal(inline(sql, &p), BTreeMap::new()).tag(TAG)
}

/// A Data page (or count) request: sessionless, `readonly`, capped at `max_rows`.
pub fn page_request(
    sql: String,
    params: BTreeMap<String, String>,
    max_rows: usize,
) -> QueryRequest {
    let mut q = QueryRequest::internal(sql, params).tag(TAG);
    q.max_rows = max_rows;
    q
}

#[cfg(test)]
#[path = "sql_tests.rs"]
mod tests;
