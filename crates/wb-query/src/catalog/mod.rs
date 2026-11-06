//! The catalog (WB-029): what a target's schema holds, read from `system.*` over any
//! [`QueryTransport`]. No UI: the schema browser, completion (WB-030), the Table page (WB-033) and
//! Compare (WB-039) all read it.
//!
//! [`Catalog`] runs the queries ([`queries`]) and decodes their rows ([`decode`]);
//! [`CatalogSnapshot`] is the cheap-to-clone cache a caller keeps per target. Sizes come from
//! active parts in `system.parts`; on a self-hosted multi-node target they are this node's.

pub mod decode;
pub mod engine;
pub mod queries;

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::QueryError;
use crate::transport::{QueryTransport, collect};
use crate::types::ChType;

pub use engine::{base_engine, classify_engine};

/// One database, with its object count and active-part totals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DatabaseInfo {
    pub name: String,
    pub engine: String,
    pub comment: String,
    pub tables: u64,
    pub bytes: u64,
    pub rows: u64,
}

/// Which group of a database an object is listed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ObjectKind {
    Table,
    View,
    MaterializedView,
    Dictionary,
}

/// One object of `system.tables`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableInfo {
    pub database: String,
    pub name: String,
    pub engine: String,
    pub engine_full: String,
    pub kind: ObjectKind,
    pub badge: &'static str,
    pub uuid: String,
    pub total_rows: Option<u64>,
    pub total_bytes: Option<u64>,
    pub comment: String,
    pub partition_key: String,
    pub sorting_key: String,
    pub primary_key: String,
    pub sampling_key: String,
    /// A materialized view with a `REFRESH` clause.
    pub refreshable: bool,
    /// A materialized view's `TO` target.
    pub mv_target: Option<(String, String)>,
    /// `metadata_modification_time` as the server printed it.
    pub modified: String,
}

/// Active parts of one table, summed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartsAgg {
    pub rows: u64,
    pub bytes_on_disk: u64,
    pub compressed: u64,
    pub uncompressed: u64,
    pub parts: u64,
    pub last_modified: String,
}

/// One column of `system.columns`.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnInfo {
    pub name: String,
    pub type_text: String,
    pub ty: ChType,
    pub default_kind: String,
    pub default_expression: String,
    pub comment: String,
    pub codec: String,
    pub in_partition_key: bool,
    pub in_sorting_key: bool,
    pub in_primary_key: bool,
    pub in_sampling_key: bool,
    pub compressed: u64,
    pub uncompressed: u64,
}

/// One row of `system.dictionaries`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DictionaryInfo {
    pub name: String,
    pub status: String,
    pub kind: String,
    pub elements: u64,
    pub bytes: u64,
    pub source: String,
    pub last_exception: String,
}

/// A server-side search hit: an object, or (with `column`) one of its columns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchHit {
    pub database: String,
    pub table: String,
    /// The object's engine (empty for a column hit).
    pub engine: String,
    /// `(name, type)` of a column hit.
    pub column: Option<(String, String)>,
}

/// A database's objects as loaded: tables with their parts and dictionaries.
///
/// Built by [`DbObjects::new`], which folds a materialized view's inner table
/// (`.inner_id.<uuid>` or `.inner.<name>`) into the view: the inner table is not listed and its
/// parts count as the view's. Refresh scratch tables (`.tmp.inner…`) are dropped too.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DbObjects {
    pub tables: Vec<TableInfo>,
    pub sizes: HashMap<String, PartsAgg>,
    pub dicts: Vec<DictionaryInfo>,
}

impl DbObjects {
    pub fn new(
        tables: Vec<TableInfo>,
        mut sizes: HashMap<String, PartsAgg>,
        dicts: Vec<DictionaryInfo>,
    ) -> Self {
        let by_uuid: HashMap<&str, &str> = tables
            .iter()
            .filter(|t| t.kind == ObjectKind::MaterializedView)
            .map(|t| (t.uuid.as_str(), t.name.as_str()))
            .collect();
        let mut moved = Vec::new();
        for t in &tables {
            let owner = if let Some(id) = t.name.strip_prefix(".inner_id.") {
                by_uuid.get(id).map(|n| (*n).to_owned())
            } else {
                t.name.strip_prefix(".inner.").map(str::to_owned)
            };
            if let Some(owner) = owner
                && let Some(p) = sizes.remove(&t.name)
            {
                moved.push((owner, p));
            }
        }
        for (owner, p) in moved {
            sizes.insert(owner, p);
        }
        let tables = tables.into_iter().filter(|t| !is_hidden(&t.name)).collect();
        DbObjects {
            tables,
            sizes,
            dicts,
        }
    }

    pub fn table(&self, name: &str) -> Option<&TableInfo> {
        self.tables.iter().find(|t| t.name == name)
    }

    pub fn dict(&self, name: &str) -> Option<&DictionaryInfo> {
        self.dicts.iter().find(|d| d.name == name)
    }
}

/// A materialized view's inner table or a refresh's scratch table: not listed on its own.
pub fn is_hidden(name: &str) -> bool {
    name.starts_with(".inner_id.") || name.starts_with(".inner.") || name.starts_with(".tmp.inner")
}

/// What has been read of one target's catalog. Cloning is cheap (the loaded parts are `Arc`s),
/// so completion and other readers take a copy.
#[derive(Clone, Debug, Default)]
pub struct CatalogSnapshot {
    databases: Option<Arc<Vec<DatabaseInfo>>>,
    objects: HashMap<String, Arc<DbObjects>>,
    columns: HashMap<(String, String), Arc<Vec<ColumnInfo>>>,
}

impl CatalogSnapshot {
    pub fn databases(&self) -> Option<&[DatabaseInfo]> {
        self.databases.as_deref().map(Vec::as_slice)
    }

    pub fn set_databases(&mut self, dbs: Vec<DatabaseInfo>) {
        self.databases = Some(Arc::new(dbs));
    }

    pub fn objects(&self, db: &str) -> Option<&Arc<DbObjects>> {
        self.objects.get(db)
    }

    pub fn set_objects(&mut self, db: &str, o: DbObjects) {
        self.objects.insert(db.to_owned(), Arc::new(o));
    }

    /// Databases whose objects are loaded, sorted.
    pub fn loaded_databases(&self) -> Vec<String> {
        let mut v: Vec<String> = self.objects.keys().cloned().collect();
        v.sort();
        v
    }

    pub fn columns(&self, db: &str, table: &str) -> Option<&Arc<Vec<ColumnInfo>>> {
        self.columns.get(&(db.to_owned(), table.to_owned()))
    }

    pub fn set_columns(&mut self, db: &str, table: &str, c: Vec<ColumnInfo>) {
        self.columns
            .insert((db.to_owned(), table.to_owned()), Arc::new(c));
    }

    /// Drops a table's columns (they are read again when next needed).
    pub fn forget_columns(&mut self, db: &str, table: &str) {
        self.columns.remove(&(db.to_owned(), table.to_owned()));
    }

    /// Tables whose columns are loaded, sorted.
    pub fn loaded_columns(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = self.columns.keys().cloned().collect();
        v.sort();
        v
    }

    /// Forgets everything (a target whose catalog changed wholesale).
    pub fn clear(&mut self) {
        *self = CatalogSnapshot::default();
    }
}

/// Reads one target's catalog over `t`.
pub struct Catalog<'t> {
    t: &'t dyn QueryTransport,
}

impl<'t> Catalog<'t> {
    pub fn new(t: &'t dyn QueryTransport) -> Self {
        Catalog { t }
    }

    async fn run(
        &self,
        sql: &str,
        params: &[(&str, &str)],
    ) -> Result<crate::result::ResultSet, QueryError> {
        let q = queries::request(self.t.capabilities(), sql, params);
        collect(self.t, q).await
    }

    /// Every database with its object count and active-part totals (three queries).
    pub async fn databases(&self) -> Result<Vec<DatabaseInfo>, QueryError> {
        let names = self.run(queries::DATABASES, &[]).await?;
        let counts = self.run(queries::DB_TABLES, &[]).await?;
        let sizes = self.run(queries::DB_SIZES, &[]).await?;
        let mut dbs = decode::databases(&names);
        decode::merge_database_stats(&mut dbs, &counts, &sizes);
        Ok(dbs)
    }

    /// `db`'s objects, the active parts per table, and its dictionaries (three queries).
    pub async fn tables(
        &self,
        db: &str,
    ) -> Result<
        (
            Vec<TableInfo>,
            HashMap<String, PartsAgg>,
            Vec<DictionaryInfo>,
        ),
        QueryError,
    > {
        let p = [("db", db)];
        let tables = self.run(queries::TABLES, &p).await?;
        let parts = self.run(queries::PARTS, &p).await?;
        let dicts = self.run(queries::DICTIONARIES, &p).await?;
        Ok((
            decode::tables(db, &tables),
            decode::parts(&parts),
            decode::dictionaries(&dicts),
        ))
    }

    /// [`Self::tables`] folded into [`DbObjects`].
    pub async fn objects(&self, db: &str) -> Result<DbObjects, QueryError> {
        let (t, p, d) = self.tables(db).await?;
        Ok(DbObjects::new(t, p, d))
    }

    pub async fn columns(&self, db: &str, table: &str) -> Result<Vec<ColumnInfo>, QueryError> {
        let rs = self
            .run(queries::COLUMNS, &[("db", db), ("t", table)])
            .await?;
        Ok(decode::columns(&rs))
    }

    /// Objects whose name contains `q` (case-insensitive), and with `columns` also columns, at
    /// most [`queries::SEARCH_LIMIT`] of each.
    pub async fn search(&self, q: &str, columns: bool) -> Result<Vec<SearchHit>, QueryError> {
        let rs = self.run(queries::SEARCH_TABLES, &[("q", q)]).await?;
        let mut hits = decode::object_hits(&rs);
        if columns {
            let rs = self.run(queries::SEARCH_COLUMNS, &[("q", q)]).await?;
            hits.extend(decode::column_hits(&rs));
        }
        Ok(hits)
    }

    /// `(object count, last metadata change)`: when it changes, the catalog did.
    pub async fn fingerprint(&self) -> Result<(u64, String), QueryError> {
        let rs = self.run(queries::FINGERPRINT, &[]).await?;
        Ok(decode::fingerprint(&rs))
    }

    /// The object's DDL, as the server prints it.
    pub async fn show_create(
        &self,
        kind: ObjectKind,
        db: &str,
        name: &str,
    ) -> Result<String, QueryError> {
        let rs = self.run(&queries::show_create(kind, db, name), &[]).await?;
        Ok(decode::first_text(&rs).unwrap_or_default())
    }

    /// The database's DDL.
    pub async fn show_create_database(&self, db: &str) -> Result<String, QueryError> {
        let rs = self.run(&queries::show_create_database(db), &[]).await?;
        Ok(decode::first_text(&rs).unwrap_or_default())
    }
}
