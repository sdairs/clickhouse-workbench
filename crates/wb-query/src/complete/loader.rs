//! Loading a target's version-level completion parts, one `/* chwb:completion */` statement per
//! system table (HTTP and the Query API alike): a probe of `system.columns` first (which tables
//! and optional columns this server has, and its version), then keywords, functions,
//! combinators, table functions, output formats, engines, settings and types.
//!
//! The probe decides the shape: without `system.keywords` the compiled-in keywords stay; the
//! function query asks only for the optional columns the server has (`syntax`, `description`,
//! `categories`; 24.10 has them, often empty, older servers don't). Descriptions are cut to
//! their first 200 characters on the server: completion shows one sentence. A part that fails
//! (a restricted user, a table an old server lacks) stays empty; only a failed probe fails the
//! load.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::error::QueryError;
use crate::result::{CellRef, ResultSet};
use crate::transport::{QueryRequest, QueryTransport, collect};

use super::index::{FunctionInfo, Index, Named, Parts, TypeInfo, first_sentence, is_parametric};

/// The marker kind of every completion query.
pub const TAG: &str = "completion";

pub const PROBE: &str = "SELECT table, name, version() AS version FROM system.columns WHERE database = 'system' AND table IN ('functions', 'keywords', 'aggregate_function_combinators') ORDER BY table, name";
pub const KEYWORDS: &str = "SELECT keyword FROM system.keywords ORDER BY keyword";
pub const COMBINATORS: &str =
    "SELECT name FROM system.aggregate_function_combinators WHERE NOT is_internal ORDER BY name";
pub const TABLE_FUNCTIONS: &str = "SELECT name, substringUTF8(description, 1, 200) AS description FROM system.table_functions ORDER BY name";
pub const FORMATS: &str = "SELECT name FROM system.formats WHERE is_output ORDER BY name";
pub const ENGINES: &str = "SELECT name FROM system.table_engines ORDER BY name";
pub const SETTINGS: &str = "SELECT name, substringUTF8(description, 1, 200) AS description FROM system.settings ORDER BY name";
pub const TYPES: &str = "SELECT name, alias_to FROM system.data_type_families ORDER BY name";

/// What the probe found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Probe {
    pub version: String,
    pub keywords: bool,
    pub combinators: bool,
    /// The columns `system.functions` has.
    pub function_columns: BTreeSet<String>,
}

impl Probe {
    pub fn from_rows(rs: &ResultSet) -> Probe {
        let r = Rows::new(rs);
        let mut p = Probe::default();
        for i in 0..rs.len() {
            if p.version.is_empty() {
                p.version = r.text(i, "version");
            }
            match r.text(i, "table").as_str() {
                "keywords" => p.keywords = true,
                "aggregate_function_combinators" => p.combinators = true,
                "functions" => {
                    p.function_columns.insert(r.text(i, "name"));
                }
                _ => {}
            }
        }
        p
    }

    /// The function query for this server: the optional columns it has.
    pub fn functions_sql(&self) -> String {
        let mut cols = vec!["name", "is_aggregate", "case_insensitive", "alias_to"];
        let has = |c: &str| self.function_columns.contains(c);
        if has("syntax") {
            cols.push("syntax");
        }
        if has("description") {
            cols.push("substringUTF8(description, 1, 200) AS description");
        }
        if has("categories") {
            cols.push("categories");
        }
        format!(
            "SELECT {} FROM system.functions ORDER BY name",
            cols.join(", ")
        )
    }
}

/// A completion request for `sql`.
pub fn request(sql: &str) -> QueryRequest {
    QueryRequest::internal(sql, BTreeMap::new()).tag(TAG)
}

/// Loads a target's [`Index`] (with no schema) over `t`.
pub struct IndexLoader<'t> {
    t: &'t dyn QueryTransport,
}

impl<'t> IndexLoader<'t> {
    pub fn new(t: &'t dyn QueryTransport) -> Self {
        IndexLoader { t }
    }

    async fn run(&self, sql: &str) -> Result<ResultSet, QueryError> {
        collect(self.t, request(sql)).await
    }

    /// A part's rows, or none when it fails.
    async fn part(&self, sql: &str) -> Option<ResultSet> {
        self.run(sql).await.ok()
    }

    pub async fn load(&self) -> Result<Index, QueryError> {
        Ok(Index::from_parts(self.load_parts().await?))
    }

    /// [`Self::load`]'s parts.
    pub async fn load_parts(&self) -> Result<Parts, QueryError> {
        let probe = Probe::from_rows(&self.run(PROBE).await?);
        let mut p = Parts::builtin();
        p.version = probe.version.clone();
        if probe.keywords
            && let Some(rs) = self.part(KEYWORDS).await
        {
            let kw = decode_names(&rs, "keyword");
            if !kw.is_empty() {
                p.keywords = kw;
                p.builtin_keywords = false;
            }
        }
        if let Some(rs) = self.part(&probe.functions_sql()).await {
            p.functions = decode_functions(&rs);
        }
        if probe.combinators
            && let Some(rs) = self.part(COMBINATORS).await
        {
            p.combinators = decode_names(&rs, "name");
        }
        if let Some(rs) = self.part(TABLE_FUNCTIONS).await {
            p.table_functions = decode_named(&rs);
        }
        if let Some(rs) = self.part(FORMATS).await {
            p.formats = decode_names(&rs, "name");
        }
        if let Some(rs) = self.part(ENGINES).await {
            p.engines = decode_names(&rs, "name");
        }
        if let Some(rs) = self.part(SETTINGS).await {
            p.settings = decode_named(&rs);
        }
        if let Some(rs) = self.part(TYPES).await {
            p.types = decode_types(&rs);
        }
        Ok(p)
    }
}

/// Rows read by column name (a missing column reads as empty).
struct Rows<'a> {
    rs: &'a ResultSet,
    index: HashMap<&'a str, usize>,
}

impl<'a> Rows<'a> {
    fn new(rs: &'a ResultSet) -> Self {
        let index = rs
            .schema()
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| (c.name.as_str(), i))
            .collect();
        Rows { rs, index }
    }

    fn cell(&self, row: usize, col: &str) -> CellRef<'a> {
        match self.index.get(col) {
            Some(&c) => self.rs.cell(row, c),
            None => CellRef::Null,
        }
    }

    fn text(&self, row: usize, col: &str) -> String {
        match self.cell(row, col) {
            CellRef::Text(t) | CellRef::Enum(t) | CellRef::Json(t) => t.to_owned(),
            CellRef::UInt(u) => u.to_string(),
            CellRef::Int(i) => i.to_string(),
            _ => String::new(),
        }
    }

    fn flag(&self, row: usize, col: &str) -> bool {
        match self.cell(row, col) {
            CellRef::UInt(u) => u != 0,
            CellRef::Int(i) => i != 0,
            CellRef::Bool(b) => b,
            _ => false,
        }
    }
}

/// One text column's values, in order, without empties.
pub fn decode_names(rs: &ResultSet, col: &str) -> Vec<String> {
    let r = Rows::new(rs);
    (0..rs.len())
        .map(|i| r.text(i, col))
        .filter(|s| !s.is_empty())
        .collect()
}

/// `name, description` rows.
pub fn decode_named(rs: &ResultSet) -> Vec<Named> {
    let r = Rows::new(rs);
    (0..rs.len())
        .map(|i| Named {
            name: r.text(i, "name"),
            doc: first_sentence(&r.text(i, "description")),
        })
        .filter(|n| !n.name.is_empty())
        .collect()
}

/// `system.functions` rows.
pub fn decode_functions(rs: &ResultSet) -> Vec<FunctionInfo> {
    let r = Rows::new(rs);
    (0..rs.len())
        .map(|i| {
            let name = r.text(i, "name");
            let syntax = r.text(i, "syntax");
            FunctionInfo {
                parametric: is_parametric(&name, &syntax),
                is_aggregate: r.flag(i, "is_aggregate"),
                case_insensitive: r.flag(i, "case_insensitive"),
                alias_to: r.text(i, "alias_to"),
                doc: first_sentence(&r.text(i, "description")),
                categories: r.text(i, "categories"),
                syntax,
                name,
            }
        })
        .filter(|f| !f.name.is_empty())
        .collect()
}

/// `system.data_type_families` rows.
pub fn decode_types(rs: &ResultSet) -> Vec<TypeInfo> {
    let r = Rows::new(rs);
    (0..rs.len())
        .map(|i| TypeInfo {
            name: r.text(i, "name"),
            alias_to: r.text(i, "alias_to"),
        })
        .filter(|t| !t.name.is_empty())
        .collect()
}
