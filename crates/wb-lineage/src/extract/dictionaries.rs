//! Dictionary nodes and their `LoadsFrom` sources.

use std::collections::BTreeMap;

use super::{Builder, new_node};
use crate::engines::{self, Endpoint};
use crate::ids;
use crate::model::{Diagnostic, DictionaryRow, EdgeKind, NodeId, NodeKind, NodeState, TableRow};
use crate::sql;

impl Builder<'_> {
    pub(super) fn dictionaries(&mut self) {
        let rows: BTreeMap<(String, String), DictionaryRow> = self
            .dictionaries
            .iter()
            .map(|row| ((row.database.clone(), row.name.clone()), row.clone()))
            .collect();
        for ((database, name), row) in &rows {
            let id = if database.is_empty() {
                ids::config_dictionary(name)
            } else {
                ids::table(database, name)
            };
            let node = self.nodes.entry(id.clone()).or_insert_with(|| {
                new_node(
                    id.clone(),
                    NodeKind::Dictionary,
                    Some(database.clone()),
                    name,
                )
            });
            if database.is_empty() {
                node.database = None;
            }
            node.state = dictionary_state(row);
            if !row.r#type.is_empty() {
                node.detail.insert("layout", row.r#type.clone());
            }
        }
        let table_dictionaries: Vec<TableRow> = self
            .tables
            .iter()
            .filter(|row| row.engine == "Dictionary")
            .cloned()
            .collect();
        for row in &table_dictionaries {
            let id = ids::table(&row.database, &row.name);
            let status = rows.get(&(row.database.clone(), row.name.clone()));
            if !self.dictionary_source(row, &id, status) {
                self.diagnostics
                    .insert(Diagnostic::DictionarySourceUnknown(id));
            }
        }
        for ((database, name), row) in &rows {
            let in_tables = !database.is_empty() && self.row_exists(database, name);
            if !in_tables {
                let id = if database.is_empty() {
                    ids::config_dictionary(name)
                } else {
                    ids::table(database, name)
                };
                if !self.source_from_status(&row.source, database, &id) {
                    self.diagnostics
                        .insert(Diagnostic::DictionarySourceUnknown(id));
                }
            }
        }
    }

    /// `LoadsFrom` edges for a dictionary in `system.tables`. False when nothing says where it loads from.
    fn dictionary_source(
        &mut self,
        row: &TableRow,
        id: &NodeId,
        status: Option<&DictionaryRow>,
    ) -> bool {
        let mut found = false;
        for (database, table) in row
            .loading_dependencies_database
            .iter()
            .zip(&row.loading_dependencies_table)
        {
            let source = self.resolve(database, table, id);
            self.edge(&source, id, EdgeKind::LoadsFrom, None);
            found = true;
        }
        if found {
            self.set_detail(id, "source", "ClickHouse");
            return true;
        }
        if let Some((kind, keys)) = sql::dictionary_source(&row.create_table_query) {
            let key = |name: &str| keys.get(name).map(String::as_str).unwrap_or_default();
            let host_port = if key("PORT").is_empty() {
                key("HOST").to_string()
            } else {
                format!("{}:{}", key("HOST"), key("PORT"))
            };
            self.set_detail(id, "source", &kind);
            if !key("NAME").is_empty() {
                let endpoint = engines::endpoint(
                    "named",
                    &[sql::Arg::Ident(key("NAME").to_string())],
                    &BTreeMap::new(),
                );
                return self.dictionary_endpoint(endpoint, id);
            }
            match kind.as_str() {
                "CLICKHOUSE" => {
                    let local = matches!(key("HOST"), "" | "localhost" | "127.0.0.1" | "::1");
                    let database = if key("DB").is_empty() {
                        row.database.clone()
                    } else {
                        key("DB").to_string()
                    };
                    if !key("TABLE").is_empty() && local {
                        let source = self.resolve(&database, key("TABLE"), id);
                        self.edge(&source, id, EdgeKind::LoadsFrom, None);
                        return true;
                    }
                    if !key("TABLE").is_empty() {
                        let args = [
                            sql::Arg::Str(host_port.clone()),
                            sql::Arg::Str(database),
                            sql::Arg::Str(key("TABLE").into()),
                        ];
                        return self.dictionary_endpoint(
                            engines::endpoint("remote", &args, &BTreeMap::new()),
                            id,
                        );
                    }
                    if let Ok(query) = sql::refs(key("QUERY"))
                        && !query.tables.is_empty()
                    {
                        for table in query.tables {
                            let db = table.database.unwrap_or_else(|| database.clone());
                            let source = self.resolve(&db, &table.name, id);
                            self.edge(&source, id, EdgeKind::LoadsFrom, None);
                        }
                        return true;
                    }
                }
                "POSTGRESQL" => {
                    let schema = if key("SCHEMA").is_empty() {
                        "public"
                    } else {
                        key("SCHEMA")
                    };
                    let args = [host_port.as_str(), key("DB"), key("TABLE"), "", "", schema];
                    let args: Vec<sql::Arg> = args
                        .iter()
                        .map(|a| sql::Arg::Str((*a).to_string()))
                        .collect();
                    return self.dictionary_endpoint(
                        engines::endpoint("postgresql", &args, &BTreeMap::new()),
                        id,
                    );
                }
                "MYSQL" | "MONGODB" | "REDIS" => {
                    let table = if kind == "MONGODB" {
                        key("COLLECTION")
                    } else {
                        key("TABLE")
                    };
                    let args = [host_port.as_str(), key("DB"), table];
                    let args: Vec<sql::Arg> = args
                        .iter()
                        .map(|a| sql::Arg::Str((*a).to_string()))
                        .collect();
                    return self.dictionary_endpoint(
                        engines::endpoint(&kind, &args, &BTreeMap::new()),
                        id,
                    );
                }
                "HTTP" => {
                    return self.dictionary_endpoint(Some(engines::object("url", key("URL"))), id);
                }
                "FILE" => {
                    return self
                        .dictionary_endpoint(Some(engines::object("file", key("PATH"))), id);
                }
                "NULL" => return true,
                _ => {}
            }
        }
        status.is_some_and(|status| self.source_from_status(&status.source, &row.database, id))
    }

    fn dictionary_endpoint(&mut self, endpoint: Option<Endpoint>, id: &NodeId) -> bool {
        let Some(endpoint) = endpoint else {
            return false;
        };
        let source = self.endpoint(endpoint, NodeKind::Endpoint);
        self.edge(&source, id, EdgeKind::LoadsFrom, None);
        true
    }

    /// `system.dictionaries.source` once loaded: `ClickHouse: db.table`.
    fn source_from_status(&mut self, source: &str, own_db: &str, id: &NodeId) -> bool {
        let Some(rest) = source.strip_prefix("ClickHouse: ") else {
            return false;
        };
        let rest = rest.trim();
        let (database, table) = rest.split_once('.').unwrap_or((own_db, rest));
        if table.is_empty() {
            return false;
        }
        let source = self.resolve(database, table, id);
        self.edge(&source, id, EdgeKind::LoadsFrom, None);
        true
    }

    fn set_detail(&mut self, id: &NodeId, key: &'static str, value: &str) {
        if let Some(node) = self.nodes.get_mut(id) {
            node.detail.insert(key, value.to_string());
        }
    }
}

fn dictionary_state(row: &DictionaryRow) -> NodeState {
    match row.status.as_str() {
        "LOADED" => NodeState::Ok,
        "LOADING" | "LOADED_AND_RELOADING" => NodeState::Loading,
        "FAILED" | "FAILED_AND_RELOADING" => NodeState::Failed {
            message: ids::sanitize_text(&row.last_exception),
        },
        // NOT_LOADED: lazily loaded dictionaries stay here until first use.
        _ => NodeState::Unknown,
    }
}
