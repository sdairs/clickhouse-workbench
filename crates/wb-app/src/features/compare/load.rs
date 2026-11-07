//! Reading one side (WB-039 "Loading" and "Data and commands"): the statements, the request they
//! go in (`readonly`, tagged `compare`, `log_comment = 'chwb:compare'` where the transport takes
//! settings), and the async read of a whole side through `wb_query::transport::collect`, with the
//! `formatQueryOrNull` fallbacks. Pure except [`read_side`] and [`count_rows`].
//!
//! `{db}` is `wb_query::lex::quote_string(db)`, inlined because `ChctlQueryApi` takes no params.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;
use wb_core::TargetId;
use wb_query::error::QueryError;
use wb_query::lex::{quote_ident, quote_string};
use wb_query::result::ResultSet;
use wb_query::transport::{Caps, QueryRequest, QueryTransport, collect};

use super::compare::{ColumnDef, NameValue, SideInventory, TableRow};
use crate::features::connections::ErrorView;

/// The tag every request carries (`/* chwb:compare */`).
pub const TAG: &str = "compare";
/// The `log_comment` where the transport takes settings.
pub const LOG_COMMENT: &str = "chwb:compare";
/// `SHOW CREATE` / `count()` statements in flight per side.
pub const PARALLEL: usize = 4;
/// ClickHouse's `UNKNOWN_FUNCTION`.
const UNKNOWN_FUNCTION: i32 = 46;

const TABLES: &str = "SELECT database, name, engine, formatQueryOrNull(create_table_query) AS ddl, create_table_query,
       total_rows, total_bytes, toString(metadata_modification_time) AS modified
FROM system.tables
WHERE database = {db} AND NOT is_temporary AND NOT startsWith(name, '.inner') AND NOT startsWith(name, '.tmp.')
ORDER BY name";

/// [`TABLES`] for servers without `formatQueryOrNull`.
const TABLES_PLAIN: &str = "SELECT database, name, engine, create_table_query,
       total_rows, total_bytes, toString(metadata_modification_time) AS modified
FROM system.tables
WHERE database = {db} AND NOT is_temporary AND NOT startsWith(name, '.inner') AND NOT startsWith(name, '.tmp.')
ORDER BY name";

const COLUMNS: &str = "SELECT table, name, type, position, default_kind, default_expression, compression_codec, comment,
       is_in_partition_key, is_in_sorting_key, is_in_primary_key
FROM system.columns WHERE database = {db} ORDER BY table, position";

const DATABASE: &str = "SELECT name, engine FROM system.databases WHERE name = {db}";
pub const MERGE_TREE: &str = "SELECT name, value FROM system.merge_tree_settings";
pub const VERSION: &str = "SELECT version() AS version, uptime() AS uptime, timezone() AS timezone";
pub const BUILD: &str = "SELECT name, value FROM system.build_options WHERE name IN ('VERSION_DESCRIBE', 'VERSION_GITHASH', 'BUILD_TYPE', 'SYSTEM')";
pub const SETTINGS: &str = "SELECT name, value FROM system.settings WHERE changed ORDER BY name";
pub const SERVER_SETTINGS: &str =
    "SELECT name, value FROM system.server_settings WHERE changed ORDER BY name";

fn with_db(sql: &str, db: &str) -> String {
    sql.replace("{db}", &quote_string(db))
}

pub fn tables_sql(db: &str) -> String {
    with_db(TABLES, db)
}

pub fn tables_plain_sql(db: &str) -> String {
    with_db(TABLES_PLAIN, db)
}

pub fn columns_sql(db: &str) -> String {
    with_db(COLUMNS, db)
}

pub fn database_sql(db: &str) -> String {
    with_db(DATABASE, db)
}

/// `SHOW CREATE TABLE <db>.<name>` (the per-object fallback).
pub fn show_create_sql(db: &str, name: &str) -> String {
    format!(
        "SHOW CREATE TABLE {}.{}",
        quote_ident(db),
        quote_ident(name)
    )
}

/// "Count exactly"'s statement.
pub fn count_sql(db: &str, name: &str) -> String {
    format!(
        "SELECT count() FROM {}.{}",
        quote_ident(db),
        quote_ident(name)
    )
}

/// A compare read for `caps`: tagged, sessionless, read-only, with `log_comment` where settings
/// reach the server.
pub fn request(sql: impl Into<String>, caps: &Caps) -> QueryRequest {
    let mut q = QueryRequest::internal(sql, BTreeMap::new()).tag(TAG);
    if caps.settings {
        q.settings
            .insert("log_comment".to_owned(), LOG_COMMENT.to_owned());
    }
    q
}

/// `name, engine` of `system.databases`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct NameEngine {
    pub name: String,
    #[serde(default)]
    pub engine: String,
}

/// `version(), uptime(), timezone()`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct VersionRow {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub uptime: u64,
    #[serde(default)]
    pub timezone: String,
}

/// Which DDL source normalization started from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DdlSource {
    #[default]
    Formatted,
    /// `formatQueryOrNull` is unknown: `SHOW CREATE` per object.
    ShowCreate,
    /// `SHOW CREATE` failed too: the stored query, whitespace collapsed.
    Raw,
}

/// Every row a side reads, in the fixtures' shape (`fixtures/compare/*-seed.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct SideRows {
    #[serde(default)]
    pub database: Vec<NameEngine>,
    #[serde(default)]
    pub tables: Vec<TableRow>,
    #[serde(default)]
    pub columns: Vec<ColumnDef>,
    #[serde(default)]
    pub merge_tree_settings: Vec<NameValue>,
    #[serde(default)]
    pub version: Vec<VersionRow>,
    #[serde(default)]
    pub build_options: Vec<NameValue>,
    #[serde(default)]
    pub settings: Vec<NameValue>,
    #[serde(default)]
    pub server_settings: Vec<NameValue>,
    /// `SHOW CREATE` answers by object, when the fallback ran.
    #[serde(skip)]
    pub show_create: BTreeMap<String, String>,
    #[serde(skip)]
    pub source: DdlSource,
}

/// The version tab's facts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionFacts {
    pub version: String,
    pub uptime: u64,
    pub timezone: String,
    pub build: BTreeMap<String, String>,
}

/// One side, read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SideData {
    pub inv: SideInventory,
    pub facts: VersionFacts,
    pub session: Vec<NameValue>,
    pub server: Vec<NameValue>,
    pub source: DdlSource,
    /// `database` was not found on the server.
    pub missing_db: bool,
}

impl SideRows {
    /// The side these rows describe, for `target` and `database`.
    pub fn into_data(self, target: TargetId, database: &str) -> SideData {
        let v = self.version.into_iter().next().unwrap_or_default();
        let db = self.database.into_iter().next();
        let missing_db = db.is_none();
        let inv = SideInventory::from_rows(
            target,
            database,
            db.as_ref().map_or("", |d| d.engine.as_str()),
            &v.version,
            self.tables,
            self.columns,
            self.merge_tree_settings,
            &self.show_create,
        );
        SideData {
            inv,
            facts: VersionFacts {
                version: v.version,
                uptime: v.uptime,
                timezone: v.timezone,
                build: self
                    .build_options
                    .into_iter()
                    .map(|r| (r.name, r.value))
                    .collect(),
            },
            session: self.settings,
            server: self.server_settings,
            source: self.source,
            missing_db,
        }
    }
}

/// A result's rows as `T` (the lineage feature's column-name decoder).
fn rows<T: serde::de::DeserializeOwned>(rs: &ResultSet) -> Result<Vec<T>, ErrorView> {
    crate::features::lineage::source::decode(rs).map_err(|e| ErrorView::plain(e.message()))
}

fn unknown_function(e: &QueryError) -> bool {
    matches!(e, QueryError::Server(s) if s.code == UNKNOWN_FUNCTION)
}

/// How far a side's read has got: `(step, of, what)`.
pub type Progress = Box<dyn Fn(usize, usize, &'static str) + Send + Sync>;

/// The steps of a side's read, for progress.
pub const STEPS: usize = 8;

async fn one<T: serde::de::DeserializeOwned>(
    t: &dyn QueryTransport,
    caps: &Caps,
    sql: String,
) -> Result<Vec<T>, ErrorView> {
    let rs = collect(t, request(sql, caps))
        .await
        .map_err(|e| ErrorView::from_query(&e))?;
    rows(&rs)
}

/// `SHOW CREATE` for every table, [`PARALLEL`] at a time; `None` once one fails.
async fn show_create_all(
    t: &Arc<dyn QueryTransport>,
    db: &str,
    names: &[String],
) -> Option<BTreeMap<String, String>> {
    let caps = t.capabilities();
    let mut out = BTreeMap::new();
    for chunk in names.chunks(PARALLEL) {
        let handles: Vec<_> = chunk
            .iter()
            .map(|n| {
                let (t, q, n) = (t.clone(), request(show_create_sql(db, n), &caps), n.clone());
                tokio::spawn(async move {
                    let rs = collect(t.as_ref(), q).await.ok()?;
                    Some((n, wb_query::catalog::decode::first_text(&rs)?))
                })
            })
            .collect();
        for h in handles {
            let (n, ddl) = h.await.ok().flatten()?;
            out.insert(n, ddl);
        }
    }
    Some(out)
}

/// Reads one side: tables (with the fallbacks), columns, the database, MergeTree defaults,
/// version, build options and changed settings. A failure of the tables read fails the side;
/// the facts reads after it fail it too (they come from the same server).
pub async fn read_side(
    transport: &Arc<dyn QueryTransport>,
    db: &str,
    progress: &Progress,
) -> Result<SideRows, ErrorView> {
    let t = transport.as_ref();
    let caps = t.capabilities();
    let mut out = SideRows::default();
    progress(1, STEPS, "tables");
    match collect(t, request(tables_sql(db), &caps)).await {
        Ok(rs) => out.tables = rows(&rs)?,
        Err(e) if unknown_function(&e) => {
            out.tables = one::<TableRow>(t, &caps, tables_plain_sql(db)).await?;
            let names: Vec<String> = out.tables.iter().map(|r| r.name.clone()).collect();
            match show_create_all(transport, db, &names).await {
                Some(m) => {
                    out.show_create = m;
                    out.source = DdlSource::ShowCreate;
                }
                None => out.source = DdlSource::Raw,
            }
        }
        Err(e) => return Err(ErrorView::from_query(&e)),
    }
    progress(2, STEPS, "columns");
    out.columns = one(t, &caps, columns_sql(db)).await?;
    progress(3, STEPS, "database");
    out.database = one(t, &caps, database_sql(db)).await?;
    progress(4, STEPS, "MergeTree defaults");
    out.merge_tree_settings = one(t, &caps, MERGE_TREE.to_owned()).await?;
    progress(5, STEPS, "version");
    out.version = one(t, &caps, VERSION.to_owned()).await?;
    progress(6, STEPS, "build options");
    out.build_options = one(t, &caps, BUILD.to_owned()).await?;
    progress(7, STEPS, "session settings");
    out.settings = one(t, &caps, SETTINGS.to_owned()).await?;
    progress(8, STEPS, "server settings");
    out.server_settings = one(t, &caps, SERVER_SETTINGS.to_owned()).await?;
    Ok(out)
}

/// One table's exact count.
pub type Count = (String, Result<u64, String>);

/// `SELECT count()` for each of `names`, [`PARALLEL`] at a time, until `stop` is set.
pub async fn count_rows(
    t: &Arc<dyn QueryTransport>,
    db: &str,
    names: &[String],
    stop: Arc<AtomicBool>,
    each: &(dyn Fn(Count) + Send + Sync),
) {
    let caps = t.capabilities();
    for chunk in names.chunks(PARALLEL) {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let handles: Vec<_> = chunk
            .iter()
            .map(|n| {
                let (t, q, n) = (t.clone(), request(count_sql(db, n), &caps), n.clone());
                tokio::spawn(async move {
                    let r = collect(t.as_ref(), q)
                        .await
                        .map(|rs| if rs.is_empty() { 0 } else { cell_u64(&rs) })
                        .map_err(|e| ErrorView::from_query(&e).message);
                    (n, r)
                })
            })
            .collect();
        for h in handles {
            let Ok(c) = h.await else {
                continue;
            };
            if stop.load(Ordering::Relaxed) {
                return;
            }
            each(c);
        }
    }
}

/// The first cell as a number.
pub fn cell_u64(rs: &ResultSet) -> u64 {
    use wb_query::result::CellRef;
    match rs.cell(0, 0) {
        CellRef::UInt(u) => u,
        CellRef::Int(i) => u64::try_from(i).unwrap_or(0),
        CellRef::Text(t) | CellRef::Big(t) => t.parse().unwrap_or(0),
        _ => 0,
    }
}

#[cfg(test)]
/// Every statement a compare can send, with `db` and `names` filled in (the request-shape test
/// checks the fake saw nothing else).
pub fn allowed_statements(db: &str, names: &[String]) -> Vec<String> {
    let mut v = vec![
        tables_sql(db),
        tables_plain_sql(db),
        columns_sql(db),
        database_sql(db),
        MERGE_TREE.to_owned(),
        VERSION.to_owned(),
        BUILD.to_owned(),
        SETTINGS.to_owned(),
        SERVER_SETTINGS.to_owned(),
    ];
    for n in names {
        v.push(show_create_sql(db, n));
        v.push(count_sql(db, n));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_quote_the_database_and_carry_the_tag() {
        assert!(tables_sql("it's").contains("WHERE database = 'it\\'s' AND NOT is_temporary"));
        assert_eq!(
            database_sql("raw"),
            "SELECT name, engine FROM system.databases WHERE name = 'raw'"
        );
        assert_eq!(
            show_create_sql("raw", "my table"),
            "SHOW CREATE TABLE raw.`my table`"
        );
        assert_eq!(count_sql("raw", "geo"), "SELECT count() FROM raw.geo");
        // `events` is a keyword, so it is quoted.
        assert_eq!(
            count_sql("raw", "events"),
            "SELECT count() FROM raw.`events`"
        );
        let q = request(VERSION, &Caps::HTTP);
        assert!(q.readonly && q.session.is_none());
        assert_eq!(
            q.wire_sql(),
            "/* chwb:compare */ SELECT version() AS version, uptime() AS uptime, timezone() AS timezone"
        );
        assert_eq!(
            q.settings.get("log_comment").map(String::as_str),
            Some("chwb:compare")
        );
        let q = request(SETTINGS, &Caps::QUERY_API);
        assert!(q.readonly && q.settings.is_empty());
    }

    #[test]
    fn seed_rows_build_a_side() {
        let rows: SideRows = serde_json::from_str(
            &std::fs::read_to_string(
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../fixtures/compare/local-seed.json"),
            )
            .unwrap_or_default(),
        )
        .unwrap_or_default();
        let t = TargetId::LocalClickHouse {
            project: "/fixture/acme".into(),
            name: "default".into(),
        };
        let d = rows.into_data(t, "raw");
        assert!(!d.missing_db);
        assert_eq!(d.inv.db_engine, "Atomic");
        assert_eq!(d.facts.version, "26.9.1.1312");
        assert!(d.inv.objects.contains_key("events"));
        assert_eq!(d.inv.columns.get("events").map(Vec::len), Some(4));
        assert_eq!(
            d.inv
                .merge_tree_defaults
                .get("index_granularity")
                .map(String::as_str),
            Some("8192")
        );
    }
}
