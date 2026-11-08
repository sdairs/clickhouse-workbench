//! What a side holds ([`SideInventory`], built from the rows `load` reads) and the comparison
//! itself ([`compare`]), pure: objects matched by name, normalized ([`super::normalize`]), put in
//! a [`Category`] with a short reason.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use wb_core::TargetId;
use wb_core::compare_pairs::ComparePair;

use super::normalize::{Expected, Normalized, canonical, normalize};

/// One `system.tables` row as `load` reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct TableRow {
    #[serde(default)]
    pub database: String,
    pub name: String,
    #[serde(default)]
    pub engine: String,
    /// `formatQueryOrNull(create_table_query)`: `None` when the server couldn't format it, or
    /// the function is unknown (the fallback query has no such column).
    #[serde(default)]
    pub ddl: Option<String>,
    #[serde(default)]
    pub create_table_query: String,
    #[serde(default)]
    pub total_rows: Option<u64>,
    #[serde(default)]
    pub total_bytes: Option<u64>,
    #[serde(default)]
    pub modified: String,
}

/// One `system.columns` row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ColumnDef {
    pub table: String,
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default)]
    pub position: u64,
    #[serde(default)]
    pub default_kind: String,
    #[serde(default)]
    pub default_expression: String,
    #[serde(default)]
    pub compression_codec: String,
    #[serde(default)]
    pub comment: String,
    #[serde(default)]
    pub is_in_partition_key: u8,
    #[serde(default)]
    pub is_in_sorting_key: u8,
    #[serde(default)]
    pub is_in_primary_key: u8,
}

/// A `name, value` row (`merge_tree_settings`, `settings`, `server_settings`, build options).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct NameValue {
    pub name: String,
    #[serde(default)]
    pub value: String,
}

/// One object of a side.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectDef {
    pub name: String,
    pub engine: String,
    /// The DDL normalization starts from (the formatted text, or a fallback's).
    pub ddl: String,
    /// `create_table_query` as stored.
    pub raw: String,
    pub total_rows: Option<u64>,
}

/// Everything compared on one side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SideInventory {
    pub target: TargetId,
    pub database: String,
    pub db_engine: String,
    pub version: String,
    pub objects: BTreeMap<String, ObjectDef>,
    pub columns: BTreeMap<String, Vec<ColumnDef>>,
    pub merge_tree_defaults: BTreeMap<String, String>,
}

impl SideInventory {
    /// A side from its rows. A table whose `ddl` is `None` takes `fallback_ddl`'s entry
    /// (`SHOW CREATE`), else its `create_table_query` with whitespace collapsed.
    #[allow(
        clippy::too_many_arguments,
        reason = "one argument per query a side reads"
    )]
    pub fn from_rows(
        target: TargetId,
        database: &str,
        db_engine: &str,
        version: &str,
        tables: Vec<TableRow>,
        columns: Vec<ColumnDef>,
        merge_tree: Vec<NameValue>,
        fallback_ddl: &BTreeMap<String, String>,
    ) -> SideInventory {
        let objects = tables
            .into_iter()
            .map(|t| {
                let ddl = t
                    .ddl
                    .clone()
                    .filter(|d| !d.trim().is_empty())
                    .or_else(|| fallback_ddl.get(&t.name).cloned())
                    .unwrap_or_else(|| {
                        super::normalize::collapse_whitespace(&t.create_table_query)
                    });
                (
                    t.name.clone(),
                    ObjectDef {
                        name: t.name,
                        engine: t.engine,
                        ddl,
                        raw: t.create_table_query,
                        total_rows: t.total_rows,
                    },
                )
            })
            .collect();
        let mut cols: BTreeMap<String, Vec<ColumnDef>> = BTreeMap::new();
        for c in columns {
            cols.entry(c.table.clone()).or_default().push(c);
        }
        for v in cols.values_mut() {
            v.sort_by_key(|c| c.position);
        }
        SideInventory {
            target,
            database: database.to_owned(),
            db_engine: db_engine.to_owned(),
            version: version.to_owned(),
            objects,
            columns: cols,
            merge_tree_defaults: merge_tree.into_iter().map(|r| (r.name, r.value)).collect(),
        }
    }
}

/// Where an object stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    OnlyLeft,
    OnlyRight,
    Different,
    ExpectedOnly,
    Same,
}

impl Category {
    pub const ALL: [Category; 5] = [
        Category::OnlyLeft,
        Category::OnlyRight,
        Category::Different,
        Category::ExpectedOnly,
        Category::Same,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::OnlyLeft => "only left",
            Category::OnlyRight => "only right",
            Category::Different => "different",
            Category::ExpectedOnly => "expected",
            Category::Same => "same",
        }
    }

    /// The summary row's glyph.
    pub fn glyph(self) -> &'static str {
        match self {
            Category::OnlyLeft => "◧",
            Category::OnlyRight => "◨",
            Category::Different => "≠",
            Category::ExpectedOnly => "≈",
            Category::Same => "=",
        }
    }

    /// Counts as drift (Generate migration has something to do).
    pub fn is_drift(self) -> bool {
        matches!(
            self,
            Category::OnlyLeft | Category::OnlyRight | Category::Different
        )
    }

    pub fn id(self) -> &'static str {
        match self {
            Category::OnlyLeft => "only-left",
            Category::OnlyRight => "only-right",
            Category::Different => "different",
            Category::ExpectedOnly => "expected",
            Category::Same => "same",
        }
    }
}

/// One object across both sides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectComparison {
    pub name: String,
    /// The engine (the left's when both have it).
    pub engine: String,
    pub category: Category,
    pub reason: String,
    pub left: Option<Normalized>,
    pub right: Option<Normalized>,
}

impl ObjectComparison {
    /// The kind word the summary shows (`table`, `MV`, `view`, `dictionary`).
    pub fn kind(&self) -> &'static str {
        match self.engine.as_str() {
            "MaterializedView" => "MV",
            "View" => "view",
            "Dictionary" => "dict",
            "LiveView" | "WindowView" => "view",
            _ => "table",
        }
    }
}

/// The whole comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub pair: ComparePair,
    pub left: SideInventory,
    pub right: SideInventory,
    /// In summary order: by category, then name.
    pub objects: Vec<ObjectComparison>,
}

impl Comparison {
    pub fn count(&self, c: Category) -> usize {
        self.objects.iter().filter(|o| o.category == c).count()
    }

    /// Anything to migrate.
    pub fn has_drift(&self) -> bool {
        self.objects.iter().any(|o| o.category.is_drift())
    }

    /// Objects that differ only in expected ways: the "≈ expected" chip's count, and the one
    /// number the migration header and its preview say (FU-19).
    pub fn expected_objects(&self) -> usize {
        self.count(Category::ExpectedOnly)
    }

    /// The expected differences in words, the database engine labelled apart so the count stays
    /// the chip's: "3 expected differences + database engine" (FU-19).
    pub fn expected_label(&self) -> String {
        expected_label(self.expected_objects(), self.database_engines_differ())
    }

    /// The databases' engines differ (shown once, in the header).
    pub fn database_engines_differ(&self) -> bool {
        !self.left.db_engine.is_empty()
            && !self.right.db_engine.is_empty()
            && self.left.db_engine != self.right.db_engine
    }

    /// The header's note when the databases' engines differ (an expected difference).
    pub fn database_note(&self) -> Option<String> {
        self.database_engines_differ().then(|| {
            format!(
                "{}: {} vs {}",
                Expected::DatabaseEngine.describe(),
                self.left.db_engine,
                self.right.db_engine
            )
        })
    }

    pub fn get(&self, name: &str) -> Option<&ObjectComparison> {
        self.objects.iter().find(|o| o.name == name)
    }
}

/// "3 expected differences", "+ database engine" when the databases' engines differ too: the one
/// wording Compare, the migration header and its preview share (FU-19).
pub fn expected_label(objects: usize, db_engine: bool) -> String {
    let mut out = format!(
        "{objects} expected difference{}",
        if objects == 1 { "" } else { "s" }
    );
    if db_engine {
        out.push_str(" + database engine");
    }
    out
}

/// Expected items both sides hid identically are no difference: drop them from both.
fn unmirror(l: &mut Normalized, r: &mut Normalized) {
    let ls: BTreeSet<Expected> = l.expected.iter().map(|(_, e)| e.clone()).collect();
    let rs: BTreeSet<Expected> = r.expected.iter().map(|(_, e)| e.clone()).collect();
    l.expected.retain(|(_, e)| !rs.contains(e));
    r.expected.retain(|(_, e)| !ls.contains(e));
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("{n} {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// Why two objects differ: column changes first, then the clause lines that differ.
fn drift_reason(name: &str, l: &SideInventory, r: &SideInventory, ln: &str, rn: &str) -> String {
    let mut parts = Vec::new();
    let empty = Vec::new();
    let lc = l.columns.get(name).unwrap_or(&empty);
    let rc = r.columns.get(name).unwrap_or(&empty);
    let lmap: BTreeMap<&str, &str> = lc
        .iter()
        .map(|c| (c.name.as_str(), c.ty.as_str()))
        .collect();
    let rmap: BTreeMap<&str, &str> = rc
        .iter()
        .map(|c| (c.name.as_str(), c.ty.as_str()))
        .collect();
    let added = rmap.keys().filter(|k| !lmap.contains_key(*k)).count();
    let removed = lmap.keys().filter(|k| !rmap.contains_key(*k)).count();
    let retyped: Vec<(&str, &str, &str)> = lmap
        .iter()
        .filter_map(|(k, lt)| rmap.get(k).filter(|rt| *rt != lt).map(|rt| (*k, *lt, *rt)))
        .collect();
    if added > 0 {
        parts.push(format!("+{}", plural(added, "column")));
    }
    if removed > 0 {
        parts.push(format!("−{}", plural(removed, "column")));
    }
    match retyped.as_slice() {
        [] => {}
        [(c, a, b)] => parts.push(format!("{c}: {a} → {b}")),
        many => parts.push(format!("{} differ", plural(many.len(), "column type"))),
    }
    for clause in [
        "ENGINE",
        "PARTITION BY",
        "PRIMARY KEY",
        "ORDER BY",
        "SAMPLE BY",
        "TTL",
        "SETTINGS",
        "SQL SECURITY",
        "REFRESH",
    ] {
        let line = |t: &str| {
            t.lines()
                .find(|x| x.trim_start().starts_with(clause))
                .map(|x| x.trim().to_owned())
        };
        if line(ln) != line(rn) {
            parts.push(format!("{clause} differs"));
        }
    }
    if parts.is_empty() {
        parts.push(if ln.contains(" AS SELECT") || ln.contains("\nAS SELECT") {
            "query differs".to_owned()
        } else {
            "definition differs".to_owned()
        });
    }
    parts.join(", ")
}

/// Why only expected differences remain.
fn expected_reason(l: &Normalized, r: &Normalized, lo: &ObjectDef, ro: &ObjectDef) -> String {
    let mut parts: Vec<String> = Vec::new();
    let all = l.expected.iter().chain(r.expected.iter()).map(|(_, e)| e);
    let mut kinds = BTreeSet::new();
    for e in all {
        let p = match e {
            Expected::EngineFamily { .. } => {
                format!(
                    "engine: {} vs {}",
                    engine_word(&lo.ddl, &lo.engine),
                    engine_word(&ro.ddl, &ro.engine)
                )
            }
            Expected::DefaultSetting(_) => "default settings".to_owned(),
            Expected::DatabaseRenamed => "database name mapped".to_owned(),
            Expected::DatabaseEngine => "database engine".to_owned(),
            Expected::Definer(_) => "definer".to_owned(),
        };
        if kinds.insert(p.clone()) {
            parts.push(p);
        }
    }
    if parts.is_empty() {
        return "formatting only".to_owned();
    }
    format!("{} (expected)", parts.join(", "))
}

/// The engine name in `ENGINE = <name>`, else the `system.tables` engine.
fn engine_word(ddl: &str, fallback: &str) -> String {
    ddl.lines()
        .find_map(|l| l.trim_start().strip_prefix("ENGINE = "))
        .map(|e| e.split(['(', ' ']).next().unwrap_or(e).to_owned())
        .unwrap_or_else(|| fallback.to_owned())
}

/// Compares the two sides of `pair`. The right side's database name is mapped onto the left's.
pub fn compare(left: &SideInventory, right: &SideInventory, pair: &ComparePair) -> Comparison {
    let map =
        (pair.left_db != pair.right_db).then_some((pair.right_db.as_str(), pair.left_db.as_str()));
    let names: BTreeSet<&String> = left.objects.keys().chain(right.objects.keys()).collect();
    let mut objects: Vec<ObjectComparison> = names
        .into_iter()
        .map(|name| {
            let lo = left.objects.get(name);
            let ro = right.objects.get(name);
            let ln = lo.map(|o| normalize(&o.ddl, &left.merge_tree_defaults, None));
            let rn = ro.map(|o| normalize(&o.ddl, &right.merge_tree_defaults, map));
            let engine = lo.or(ro).map(|o| o.engine.clone()).unwrap_or_default();
            let (category, reason, ln, rn) = match (lo, ro, ln, rn) {
                (Some(_), None, l, _) => (Category::OnlyLeft, "only left".to_owned(), l, None),
                (None, Some(_), _, r) => (Category::OnlyRight, "only right".to_owned(), None, r),
                (Some(lo), Some(ro), Some(mut l), Some(mut r)) => {
                    unmirror(&mut l, &mut r);
                    if l.text != r.text {
                        let reason = drift_reason(name, left, right, &l.text, &r.text);
                        (Category::Different, reason, Some(l), Some(r))
                    } else if canonical(&lo.ddl) == canonical(&ro.ddl) && map.is_none() {
                        (Category::Same, String::new(), Some(l), Some(r))
                    } else {
                        let reason = expected_reason(&l, &r, lo, ro);
                        (Category::ExpectedOnly, reason, Some(l), Some(r))
                    }
                }
                _ => (Category::Same, String::new(), None, None),
            };
            ObjectComparison {
                name: name.clone(),
                engine,
                category,
                reason,
                left: ln,
                right: rn,
            }
        })
        .collect();
    objects.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| a.name.cmp(&b.name))
    });
    Comparison {
        pair: pair.clone(),
        left: left.clone(),
        right: right.clone(),
        objects,
    }
}

#[cfg(test)]
#[path = "compare_tests.rs"]
mod tests;
