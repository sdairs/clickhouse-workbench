//! The app's [`ContextProvider`]: the bridge's only way to IO. `schema` runs two fixed,
//! sessionless, `readonly` metadata reads (`system.tables`, `system.columns`) on the target's
//! query transport, the same resolver the query tabs use; nothing the caller writes reaches
//! the server except a database name, as a query parameter. `lineage` is `not_available` until
//! WB-035's fetch lands. Schemas are cached per target, so an idle target answers `stale`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use wb_bridge::snapshot::{ColumnSummary, DatabaseSummary, TableSummary};
use wb_bridge::{ContextProvider, ErrorCode, LineageSummary, SchemaSummary, ToolError};
use wb_core::{Target, TargetId};
use wb_query::result::{CellRef, ResultSet};
use wb_query::transport::{QueryRequest, collect};

use crate::features::query::state::Resolver;

/// The tables read, at most (one more than the bridge returns, so it knows it truncated).
const TABLE_LIMIT: usize = wb_bridge::policy::MAX_TABLES + 1;

pub const TABLES_SQL: &str = "SELECT database, name, engine, total_rows, total_bytes, create_table_query \
FROM system.tables \
WHERE NOT is_temporary AND database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') \
AND ({db:String} = '' OR database = {db:String}) \
ORDER BY database, name LIMIT 501";

pub const COLUMNS_SQL: &str = "SELECT database, table, name, type \
FROM system.columns \
WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') \
AND ({db:String} = '' OR database = {db:String}) \
ORDER BY database, table, position LIMIT 100000";

#[derive(Default)]
struct Inner {
    targets: HashMap<TargetId, Target>,
    resolver: Option<Resolver>,
    cache: HashMap<(TargetId, Option<String>), SchemaSummary>,
}

/// Fed by the UI thread on every publish ([`AppProvider::update`]); read from the bridge's tasks.
#[derive(Default)]
pub struct AppProvider {
    inner: Mutex<Inner>,
}

impl AppProvider {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The inventory's targets and the query tabs' resolver, as of now.
    pub fn update(&self, targets: impl Iterator<Item = Target>, resolver: Resolver) {
        let mut g = self.lock();
        g.targets = targets.map(|t| (t.id.clone(), t)).collect();
        g.resolver = Some(resolver);
    }

    /// The cached schema of `t` (any database filter), for the context file.
    pub fn cached_any(&self, t: &TargetId) -> Option<SchemaSummary> {
        let g = self.lock();
        g.cache
            .get(&(t.clone(), None))
            .or_else(|| g.cache.iter().find(|((id, _), _)| id == t).map(|(_, s)| s))
            .cloned()
    }
}

fn text(rs: &ResultSet, row: usize, col: usize) -> String {
    match rs.cell(row, col) {
        CellRef::Text(t) | CellRef::Enum(t) => t.to_owned(),
        CellRef::Null => String::new(),
        CellRef::UInt(u) => u.to_string(),
        CellRef::Int(i) => i.to_string(),
        other => format!("{other:?}"),
    }
}

fn uint(rs: &ResultSet, row: usize, col: usize) -> Option<u64> {
    match rs.cell(row, col) {
        CellRef::UInt(u) => Some(u),
        CellRef::Int(i) => u64::try_from(i).ok(),
        CellRef::Big(t) | CellRef::Text(t) => t.parse().ok(),
        _ => None,
    }
}

fn io_error(t: &Target, e: impl std::fmt::Display) -> ToolError {
    ToolError::new(
        ErrorCode::TargetUnreachable,
        format!("{}: {e}", t.display_name),
    )
}

/// Builds the summary from the two reads.
pub fn assemble(
    target: &TargetId,
    tables: &ResultSet,
    columns: &ResultSet,
    ddl: bool,
) -> SchemaSummary {
    let mut cols: HashMap<(String, String), Vec<ColumnSummary>> = HashMap::new();
    for r in 0..columns.len() {
        cols.entry((text(columns, r, 0), text(columns, r, 1)))
            .or_default()
            .push(ColumnSummary {
                name: text(columns, r, 2),
                ty: text(columns, r, 3),
            });
    }
    let mut dbs: BTreeMap<String, Vec<TableSummary>> = BTreeMap::new();
    let n = tables.len().min(TABLE_LIMIT - 1);
    for r in 0..n {
        let db = text(tables, r, 0);
        let name = text(tables, r, 1);
        let columns = cols.remove(&(db.clone(), name.clone())).unwrap_or_default();
        dbs.entry(db).or_default().push(TableSummary {
            name,
            engine: text(tables, r, 2),
            rows: uint(tables, r, 3),
            bytes: uint(tables, r, 4),
            columns,
            ddl: ddl.then(|| text(tables, r, 5)).filter(|d| !d.is_empty()),
        });
    }
    SchemaSummary {
        target: target.key(),
        databases: dbs
            .into_iter()
            .map(|(name, tables)| DatabaseSummary { name, tables })
            .collect(),
        truncated: tables.len() >= TABLE_LIMIT,
        ..SchemaSummary::default()
    }
}

#[async_trait]
impl ContextProvider for AppProvider {
    async fn schema(
        &self,
        t: &TargetId,
        db: Option<&str>,
        ddl: bool,
    ) -> Result<SchemaSummary, ToolError> {
        let (target, resolver) = {
            let g = self.lock();
            let target = g.targets.get(t).cloned().ok_or_else(|| {
                ToolError::new(
                    ErrorCode::NotFound,
                    format!("{} is not in the inventory", t.key()),
                )
            })?;
            let resolver = g
                .resolver
                .clone()
                .ok_or_else(|| ToolError::not_available("Querying"))?;
            (target, resolver)
        };
        let resolved = resolver(&target).map_err(|e| io_error(&target, format!("{e:?}")))?;
        let params: BTreeMap<String, String> =
            [("db".to_owned(), db.unwrap_or_default().to_owned())].into();
        let tables = collect(
            resolved.transport.as_ref(),
            QueryRequest::internal(TABLES_SQL, params.clone()).tag("bridge"),
        )
        .await
        .map_err(|e| io_error(&target, e))?;
        let columns = collect(
            resolved.transport.as_ref(),
            QueryRequest::internal(COLUMNS_SQL, params).tag("bridge"),
        )
        .await
        .map_err(|e| io_error(&target, e))?;
        let s = assemble(t, &tables, &columns, ddl);
        self.lock().cache.insert(
            (t.clone(), db.map(str::to_owned)),
            SchemaSummary { ..s.clone() },
        );
        Ok(s)
    }

    async fn lineage(&self, _t: &TargetId, _db: Option<&str>) -> Result<LineageSummary, ToolError> {
        Err(ToolError::not_available("The lineage summary (WB-035)"))
    }

    fn cached_schema(&self, t: &TargetId, db: Option<&str>) -> Option<SchemaSummary> {
        self.lock()
            .cache
            .get(&(t.clone(), db.map(str::to_owned)))
            .cloned()
    }
}
