//! Catalog rows from [`ResultSet`]s: columns are found by name, so a server that adds or reorders
//! columns still decodes, and a missing column reads as empty / zero.

use std::collections::HashMap;

use crate::result::{CellRef, ResultSet};
use crate::types::parse_type;

use super::engine::{classify_engine, mv_target};
use super::{ColumnInfo, DatabaseInfo, DictionaryInfo, ObjectKind, PartsAgg, SearchHit, TableInfo};

/// One result's rows, read by column name.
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

    fn len(&self) -> usize {
        self.rs.len()
    }

    fn cell(&self, row: usize, col: &str) -> CellRef<'a> {
        match self.index.get(col) {
            Some(&c) => self.rs.cell(row, c),
            None => CellRef::Null,
        }
    }

    /// Text of a string-like cell; empty for `NULL` or a missing column.
    fn text(&self, row: usize, col: &str) -> String {
        match self.cell(row, col) {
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

    /// A non-negative integer cell; `None` for `NULL` or a missing column.
    fn opt_u64(&self, row: usize, col: &str) -> Option<u64> {
        match self.cell(row, col) {
            CellRef::UInt(u) => Some(u),
            CellRef::Int(i) => u64::try_from(i).ok(),
            CellRef::Bool(b) => Some(u64::from(b)),
            CellRef::Big(t) | CellRef::Text(t) => t.parse().ok(),
            CellRef::Float(f) if f >= 0.0 => Some(f as u64),
            _ => None,
        }
    }

    fn u64(&self, row: usize, col: &str) -> u64 {
        self.opt_u64(row, col).unwrap_or(0)
    }

    fn flag(&self, row: usize, col: &str) -> bool {
        self.u64(row, col) != 0
    }
}

/// `system.databases` (name, engine, comment); counts and sizes are filled by
/// [`merge_database_stats`].
pub fn databases(rs: &ResultSet) -> Vec<DatabaseInfo> {
    let r = Rows::new(rs);
    (0..r.len())
        .map(|i| DatabaseInfo {
            name: r.text(i, "name"),
            engine: r.text(i, "engine"),
            comment: r.text(i, "comment"),
            tables: 0,
            bytes: 0,
            rows: 0,
        })
        .collect()
}

/// Adds per-database object counts (`database, tables`) and active-part sizes
/// (`database, bytes, rows`) to `dbs`.
pub fn merge_database_stats(dbs: &mut [DatabaseInfo], counts: &ResultSet, sizes: &ResultSet) {
    let c = Rows::new(counts);
    let mut by_db: HashMap<String, u64> = HashMap::new();
    for i in 0..c.len() {
        by_db.insert(c.text(i, "database"), c.u64(i, "tables"));
    }
    let s = Rows::new(sizes);
    let mut size: HashMap<String, (u64, u64)> = HashMap::new();
    for i in 0..s.len() {
        size.insert(s.text(i, "database"), (s.u64(i, "bytes"), s.u64(i, "rows")));
    }
    for d in dbs {
        d.tables = by_db.get(&d.name).copied().unwrap_or(0);
        (d.bytes, d.rows) = size.get(&d.name).copied().unwrap_or((0, 0));
    }
}

/// `system.tables` rows of database `db`.
pub fn tables(db: &str, rs: &ResultSet) -> Vec<TableInfo> {
    let r = Rows::new(rs);
    (0..r.len())
        .map(|i| {
            let engine = r.text(i, "engine");
            let create = r.text(i, "create_table_query");
            let create = (!create.is_empty()).then_some(create);
            let (kind, badge) = classify_engine(&engine, create.as_deref());
            let refreshable = badge == "RMV";
            let mv = if kind == ObjectKind::MaterializedView {
                create.as_deref().and_then(|q| mv_target(q, db))
            } else {
                None
            };
            TableInfo {
                database: db.to_owned(),
                name: r.text(i, "name"),
                engine_full: r.text(i, "engine_full"),
                engine,
                kind,
                badge,
                uuid: r.text(i, "uuid"),
                total_rows: r.opt_u64(i, "total_rows"),
                total_bytes: r.opt_u64(i, "total_bytes"),
                comment: r.text(i, "comment"),
                partition_key: r.text(i, "partition_key"),
                sorting_key: r.text(i, "sorting_key"),
                primary_key: r.text(i, "primary_key"),
                sampling_key: r.text(i, "sampling_key"),
                refreshable,
                mv_target: mv,
                modified: r.text(i, "metadata_modification_time"),
            }
        })
        .collect()
}

/// Active-part aggregates per table (`table, rows, bytes_on_disk, compressed, uncompressed,
/// parts, last_modified`).
pub fn parts(rs: &ResultSet) -> HashMap<String, PartsAgg> {
    let r = Rows::new(rs);
    (0..r.len())
        .map(|i| {
            (
                r.text(i, "table"),
                PartsAgg {
                    rows: r.u64(i, "rows"),
                    bytes_on_disk: r.u64(i, "bytes_on_disk"),
                    compressed: r.u64(i, "compressed"),
                    uncompressed: r.u64(i, "uncompressed"),
                    parts: r.u64(i, "parts"),
                    last_modified: r.text(i, "last_modified"),
                },
            )
        })
        .collect()
}

/// `system.dictionaries` rows.
pub fn dictionaries(rs: &ResultSet) -> Vec<DictionaryInfo> {
    let r = Rows::new(rs);
    (0..r.len())
        .map(|i| DictionaryInfo {
            name: r.text(i, "name"),
            status: r.text(i, "status"),
            kind: r.text(i, "type"),
            elements: r.u64(i, "element_count"),
            bytes: r.u64(i, "bytes_allocated"),
            source: r.text(i, "source"),
            last_exception: r.text(i, "last_exception"),
        })
        .collect()
}

/// `system.columns` rows of one table, in position order.
pub fn columns(rs: &ResultSet) -> Vec<ColumnInfo> {
    let r = Rows::new(rs);
    (0..r.len())
        .map(|i| {
            let type_text = r.text(i, "type");
            ColumnInfo {
                name: r.text(i, "name"),
                ty: parse_type(&type_text),
                type_text,
                default_kind: r.text(i, "default_kind"),
                default_expression: r.text(i, "default_expression"),
                comment: r.text(i, "comment"),
                codec: r.text(i, "compression_codec"),
                in_partition_key: r.flag(i, "is_in_partition_key"),
                in_sorting_key: r.flag(i, "is_in_sorting_key"),
                in_primary_key: r.flag(i, "is_in_primary_key"),
                in_sampling_key: r.flag(i, "is_in_sampling_key"),
                compressed: r.u64(i, "data_compressed_bytes"),
                uncompressed: r.u64(i, "data_uncompressed_bytes"),
            }
        })
        .collect()
}

/// Object hits (`database, name, engine`).
pub fn object_hits(rs: &ResultSet) -> Vec<SearchHit> {
    let r = Rows::new(rs);
    (0..r.len())
        .map(|i| SearchHit {
            database: r.text(i, "database"),
            table: r.text(i, "name"),
            engine: r.text(i, "engine"),
            column: None,
        })
        .collect()
}

/// Column hits (`database, table, name, type`).
pub fn column_hits(rs: &ResultSet) -> Vec<SearchHit> {
    let r = Rows::new(rs);
    (0..r.len())
        .map(|i| SearchHit {
            database: r.text(i, "database"),
            table: r.text(i, "table"),
            engine: String::new(),
            column: Some((r.text(i, "name"), r.text(i, "type"))),
        })
        .collect()
}

/// The fingerprint row (`n`, `m`).
pub fn fingerprint(rs: &ResultSet) -> (u64, String) {
    let r = Rows::new(rs);
    if r.len() == 0 {
        return (0, String::new());
    }
    (r.u64(0, "n"), r.text(0, "m"))
}

/// The first cell of the first row (`SHOW CREATE`'s `statement`).
pub fn first_text(rs: &ResultSet) -> Option<String> {
    (!rs.is_empty() && !rs.schema().columns.is_empty())
        .then(|| Rows::new(rs).text(0, &rs.schema().columns[0].name))
}
