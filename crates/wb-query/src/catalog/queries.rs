//! The catalog's SQL and how it is sent: every query is an app query (`/* chwb:schema */`),
//! sessionless and `readonly`. `{name:String}` parameters go as `param_<name>` where the
//! transport takes parameters (HTTP) and are inlined with [`quote_string`] where it does not
//! (the Query API). `SHOW CREATE` takes no parameters, so its names are quoted with
//! [`quote_ident`].

use std::collections::BTreeMap;

use crate::lex::{quote_ident, quote_string};
use crate::transport::{Caps, QueryRequest};

use super::ObjectKind;

/// The marker kind of every catalog query.
pub const TAG: &str = "schema";
/// Search hits kept per query.
pub const SEARCH_LIMIT: usize = 500;

pub const DATABASES: &str = "SELECT name, engine, comment FROM system.databases ORDER BY name";
pub const DB_TABLES: &str =
    "SELECT database, count() AS tables FROM system.tables GROUP BY database ORDER BY database";
pub const DB_SIZES: &str = "SELECT database, sum(bytes_on_disk) AS bytes, sum(rows) AS rows FROM system.parts WHERE active GROUP BY database ORDER BY database";
/// `create_table_query` only for MVs (to find `REFRESH` and `TO`); other DDL is read with
/// `SHOW CREATE` on demand.
pub const TABLES: &str = "SELECT name, engine, engine_full, uuid, is_temporary, total_rows, total_bytes, comment, partition_key, sorting_key, primary_key, sampling_key, metadata_modification_time, if(engine = 'MaterializedView', create_table_query, '') AS create_table_query FROM system.tables WHERE database = {db:String} ORDER BY name";
pub const PARTS: &str = "SELECT table, sum(rows) AS rows, sum(bytes_on_disk) AS bytes_on_disk, sum(data_compressed_bytes) AS compressed, sum(data_uncompressed_bytes) AS uncompressed, count() AS parts, max(modification_time) AS last_modified FROM system.parts WHERE active AND database = {db:String} GROUP BY table ORDER BY table";
pub const DICTIONARIES: &str = "SELECT name, status, type, element_count, bytes_allocated, source, last_exception FROM system.dictionaries WHERE database = {db:String} ORDER BY name";
pub const COLUMNS: &str = "SELECT name, type, position, default_kind, default_expression, comment, compression_codec, is_in_partition_key, is_in_sorting_key, is_in_primary_key, is_in_sampling_key, data_compressed_bytes, data_uncompressed_bytes FROM system.columns WHERE database = {db:String} AND table = {t:String} ORDER BY position";
pub const SEARCH_TABLES: &str = "SELECT database, name, engine FROM system.tables WHERE positionCaseInsensitive(name, {q:String}) > 0 ORDER BY database, name LIMIT 500";
pub const SEARCH_COLUMNS: &str = "SELECT database, table, name, type FROM system.columns WHERE positionCaseInsensitive(name, {q:String}) > 0 ORDER BY database, table, name LIMIT 500";
pub const FINGERPRINT: &str =
    "SELECT count() AS n, max(metadata_modification_time) AS m FROM system.tables";

/// A catalog request for `sql` with `String` parameters `params`, shaped for `caps`.
pub fn request(caps: Caps, sql: &str, params: &[(&str, &str)]) -> QueryRequest {
    if caps.params {
        let map: BTreeMap<String, String> = params
            .iter()
            .map(|(k, v)| ((*k).to_owned(), escape_param(v)))
            .collect();
        return QueryRequest::internal(sql, map).tag(TAG);
    }
    QueryRequest::internal(inline(sql, params), BTreeMap::new()).tag(TAG)
}

/// `sql` with each `{name:String}` replaced by its value as a string literal.
pub fn inline(sql: &str, params: &[(&str, &str)]) -> String {
    let mut out = sql.to_owned();
    for (k, v) in params {
        out = out.replace(&format!("{{{k}:String}}"), &quote_string(v));
    }
    out
}

/// A `param_<name>` value: ClickHouse reads parameter values in its escaped text form, so a
/// backslash, tab or newline in a name is escaped.
pub fn escape_param(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c => out.push(c),
        }
    }
    out
}

/// `db.name`, each part quoted when it needs it.
pub fn qualified(db: &str, name: &str) -> String {
    format!("{}.{}", quote_ident(db), quote_ident(name))
}

/// `SHOW CREATE TABLE|VIEW|DICTIONARY <db>.<name>`.
pub fn show_create(kind: ObjectKind, db: &str, name: &str) -> String {
    let what = match kind {
        ObjectKind::Table | ObjectKind::MaterializedView => "TABLE",
        ObjectKind::View => "VIEW",
        ObjectKind::Dictionary => "DICTIONARY",
    };
    format!("SHOW CREATE {what} {}", qualified(db, name))
}

/// `SHOW CREATE DATABASE <db>`.
pub fn show_create_database(db: &str) -> String {
    format!("SHOW CREATE DATABASE {}", quote_ident(db))
}
