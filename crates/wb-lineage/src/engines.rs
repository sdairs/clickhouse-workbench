//! Engine classification and engine-defined links: what a `Distributed`, `Buffer`, `Merge`, `Kafka`, `S3Queue`,
//! `PostgreSQL`, … table points at, and the endpoint a table function or database engine reads.
//!
//! Endpoint keys keep only allow-listed parts (host:port, database, schema, table, topic, consumer group, bucket
//! host and path prefix, cluster, collection). Credentials are dropped by position, never copied.

use std::collections::BTreeMap;

use crate::ids::{self, CleanUrl};
use crate::model::{NodeId, NodeKind};
use crate::sql::{Arg, EngineArgs};

/// Node kind of a `system.tables` engine; `None` for an engine this crate doesn't know.
pub fn table_kind(engine: &str) -> Option<NodeKind> {
    let kind = match engine {
        "MaterializedView" => NodeKind::MaterializedView,
        "View" | "LiveView" | "WindowView" => NodeKind::View,
        "Dictionary" => NodeKind::Dictionary,
        "Null" => NodeKind::NullTable,
        "Distributed" => NodeKind::Distributed,
        "Buffer" => NodeKind::Buffer,
        "Merge" => NodeKind::Merge,
        "Kafka" | "RabbitMQ" | "NATS" | "RedisStreams" => NodeKind::StreamSource,
        "S3Queue" | "AzureQueue" => NodeKind::QueueSource,
        "PostgreSQL"
        | "MySQL"
        | "MongoDB"
        | "S3"
        | "URL"
        | "File"
        | "HDFS"
        | "JDBC"
        | "ODBC"
        | "Hudi"
        | "Redis"
        | "SQLite"
        | "AzureBlobStorage"
        | "GCS"
        | "COSN"
        | "OSS"
        | "ExternalDistributed" => NodeKind::ExternalTable,
        e if e.starts_with("Iceberg") || e.starts_with("DeltaLake") => NodeKind::ExternalTable,
        e if e.ends_with("MergeTree") => NodeKind::Table,
        "Memory" | "Log" | "TinyLog" | "StripeLog" | "Set" | "Join" | "EmbeddedRocksDB"
        | "KeeperMap" | "GenerateRandom" | "TimeSeries" | "Loop" | "FileLog" | "Alias" => {
            NodeKind::Table
        }
        _ => return None,
    };
    Some(kind)
}

/// Database engines whose tables come from somewhere else.
pub fn is_external_database(engine: &str) -> bool {
    matches!(
        engine,
        "MaterializedPostgreSQL" | "MaterializedMySQL" | "PostgreSQL" | "MySQL"
    )
}

/// An outside thing: a Kafka topic, an S3 prefix, a Postgres table, a remote ClickHouse, a table function call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub id: NodeId,
    pub label: String,
    pub detail: BTreeMap<&'static str, String>,
}

impl Endpoint {
    fn new(scheme: &str, key: String) -> Self {
        Endpoint {
            id: ids::external(scheme, &key),
            label: format!("{scheme} {key}"),
            detail: BTreeMap::new(),
        }
    }

    /// An endpoint from already allow-listed parts.
    pub fn named(scheme: &str, key: String, detail: &[(&'static str, &str)]) -> Self {
        detail
            .iter()
            .fold(Endpoint::new(scheme, key), |endpoint, (k, v)| {
                endpoint.with(k, v)
            })
    }

    fn with(mut self, key: &'static str, value: &str) -> Self {
        if !value.is_empty() {
            self.detail.insert(key, value.to_string());
        }
        self
    }
}

/// A link to another `system.tables` object that an engine defines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TableLink {
    /// Distributed → local table, labelled with the cluster.
    Routes {
        database: String,
        table: String,
        cluster: String,
    },
    /// Buffer → destination.
    Flushes { database: String, table: String },
    /// Merge: every table whose name matches `table_regex` in the matching databases.
    Unions {
        database: DatabasePattern,
        table_regex: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DatabasePattern {
    Exact(String),
    Regex(String),
}

/// What an engine row points at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineLinks {
    pub tables: Vec<TableLink>,
    /// Endpoints the table consumes (Kafka topic, S3 prefix, Postgres table, …).
    pub endpoints: Vec<Endpoint>,
    pub detail: BTreeMap<&'static str, String>,
}

/// The links of one table, from its parsed `engine_full`. `own_db` resolves `currentDatabase()` and `''`.
pub fn table_links(engine: &str, parsed: &EngineArgs, own_db: &str) -> EngineLinks {
    let mut out = EngineLinks::default();
    let args = &parsed.args;
    let name_at = |index: usize| -> String {
        match args.get(index) {
            Some(Arg::Str(text) | Arg::Ident(text)) if !text.is_empty() => text.clone(),
            _ => own_db.to_string(),
        }
    };
    match engine {
        "Distributed" => {
            let cluster = args
                .first()
                .and_then(Arg::as_name)
                .unwrap_or_default()
                .to_string();
            if let Some(table) = args.get(2).and_then(Arg::as_name) {
                out.detail.insert("cluster", cluster.clone());
                out.tables.push(TableLink::Routes {
                    database: name_at(1),
                    table: table.to_string(),
                    cluster,
                });
            }
        }
        "Buffer" => {
            if let Some(table) = args.get(1).and_then(Arg::as_name)
                && !table.is_empty()
            {
                out.tables.push(TableLink::Flushes {
                    database: name_at(0),
                    table: table.to_string(),
                });
            }
        }
        "Merge" => {
            let database = match args.first() {
                Some(Arg::Call(function, inner)) if function.eq_ignore_ascii_case("REGEXP") => {
                    DatabasePattern::Regex(
                        inner
                            .first()
                            .and_then(Arg::as_name)
                            .unwrap_or_default()
                            .to_string(),
                    )
                }
                _ => DatabasePattern::Exact(name_at(0)),
            };
            if let Some(regex) = args.get(1).and_then(Arg::as_str) {
                out.detail.insert("pattern", regex.to_string());
                out.tables.push(TableLink::Unions {
                    database,
                    table_regex: regex.to_string(),
                });
            }
        }
        _ => {
            if let Some(endpoint) = endpoint(engine, args, &parsed.settings) {
                out.detail.extend(endpoint.detail.clone());
                out.endpoints.push(endpoint);
            } else if engine == "Kafka" {
                out.endpoints
                    .extend(kafka_endpoints(args, &parsed.settings));
                if let Some(first) = out.endpoints.first() {
                    out.detail.extend(first.detail.clone());
                }
            }
        }
    }
    out
}

/// The endpoint a database engine (`PostgreSQL`, `MaterializedMySQL`, …) replicates from.
pub fn database_endpoint(engine: &str, parsed: &EngineArgs) -> Option<Endpoint> {
    let args = &parsed.args;
    if let [Arg::Ident(collection)] = args.as_slice() {
        return Some(Endpoint::new("named", collection.clone()).with("collection", collection));
    }
    let host = ids::strip_userinfo(args.first()?.as_str()?);
    let db = args.get(1).and_then(Arg::as_str).unwrap_or_default();
    match engine {
        "PostgreSQL" | "MaterializedPostgreSQL" => {
            // PostgreSQL('host:port', 'db', 'user', 'password'[, 'schema']).
            let schema = args.get(4).and_then(Arg::as_str).unwrap_or_default();
            let key = if schema.is_empty() {
                format!("{host}/{db}")
            } else {
                format!("{host}/{db}.{schema}")
            };
            Some(
                Endpoint::new("pg", key)
                    .with("host", host)
                    .with("database", db)
                    .with("schema", schema),
            )
        }
        "MySQL" | "MaterializedMySQL" => Some(
            Endpoint::new("mysql", format!("{host}/{db}"))
                .with("host", host)
                .with("database", db),
        ),
        _ => None,
    }
}

/// One endpoint per topic in `kafka_topic_list`; a named collection (`Kafka(coll)`) gives `x:named:coll`.
pub fn kafka_endpoints(args: &[Arg], settings: &BTreeMap<String, String>) -> Vec<Endpoint> {
    if let Some(Arg::Ident(collection)) = args.first() {
        return vec![Endpoint::new("named", collection.clone()).with("collection", collection)];
    }
    let positional = |index: usize| args.get(index).and_then(Arg::as_str).map(str::to_string);
    let brokers = settings
        .get("kafka_broker_list")
        .cloned()
        .or_else(|| positional(0))
        .unwrap_or_default();
    let topics = settings
        .get("kafka_topic_list")
        .cloned()
        .or_else(|| positional(1))
        .unwrap_or_default();
    let group = settings
        .get("kafka_group_name")
        .cloned()
        .or_else(|| positional(2))
        .unwrap_or_default();
    topics
        .split(',')
        .map(str::trim)
        .filter(|topic| !topic.is_empty())
        .map(|topic| kafka(&brokers, topic, &group))
        .collect()
}

/// A Kafka topic endpoint, shared by Kafka tables and Kafka ClickPipes.
pub fn kafka(brokers: &str, topic: &str, group: &str) -> Endpoint {
    let key = ids::kafka_key(brokers, topic);
    let brokers = key
        .rsplit_once('/')
        .map_or("", |(brokers, _)| brokers)
        .to_string();
    Endpoint::new("kafka", key)
        .with("topic", topic)
        .with("consumer_group", group)
        .with("brokers", &brokers)
}

/// An object-storage or URL endpoint from a raw location: scheme `s3`, `gcs`, `azure`, `hdfs`, `url`, `file`.
pub fn object(scheme: &str, raw: &str) -> Endpoint {
    let key = match ids::parse_url(raw) {
        Some(url) if scheme == "url" => format!("{}{}", url.host, url.path),
        Some(url) => ids::object_key(&url),
        None => {
            let raw = raw.split(['?', '#']).next().unwrap_or_default();
            ids::until_glob(ids::strip_userinfo(raw)).to_string()
        }
    };
    let (host, path) = key
        .split_once('/')
        .map_or((key.as_str(), ""), |(h, p)| (h, p));
    let endpoint = Endpoint::new(scheme, key.clone());
    if scheme == "file" {
        endpoint.with("path", &key)
    } else {
        endpoint.with("host", host).with("path", path)
    }
}

/// Azure: a storage account URL or connection string, a container and a blob path. Only the account host,
/// container and path prefix are kept; `AccountKey`/`SharedAccessSignature` never are.
fn azure(location: &str, container: &str, path: &str) -> Endpoint {
    let host = match ids::parse_url(location) {
        Some(CleanUrl { host, .. }) => host,
        None => location
            .split(';')
            .find_map(|part| {
                let (key, value) = part.split_once('=')?;
                match key.trim() {
                    "BlobEndpoint" => ids::parse_url(value).map(|url| url.host),
                    "AccountName" => Some(value.trim().to_string()),
                    _ => None,
                }
            })
            .unwrap_or_default(),
    };
    let key = format!("{host}/{container}/{}", ids::until_glob(path));
    Endpoint::new("azure", key)
        .with("host", &host)
        .with("path", &format!("{container}/{}", ids::until_glob(path)))
}

fn database_table(scheme: &str, host: &str, parts: &[&str]) -> Endpoint {
    let host = ids::strip_userinfo(host);
    let parts: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|part| !part.is_empty())
        .collect();
    let mut endpoint =
        Endpoint::new(scheme, format!("{host}/{}", parts.join("."))).with("host", host);
    if let Some(table) = parts.last() {
        endpoint = endpoint.with("table", table);
    }
    if parts.len() > 1 {
        endpoint = endpoint.with("database", parts[0]);
    }
    endpoint
}

/// The endpoint of an engine or table function call (`name` in any case). `None` when the call has no outside
/// location (`numbers`, `Memory`, …) or its arguments don't say where it points.
pub fn endpoint(name: &str, args: &[Arg], settings: &BTreeMap<String, String>) -> Option<Endpoint> {
    let lower = name.to_ascii_lowercase();
    // Cluster variants take the cluster name first.
    let (lower, args) = match lower.strip_suffix("cluster") {
        Some(base) if !base.is_empty() && !matches!(lower.as_str(), "cluster") => {
            (base.to_string(), args.get(1..)?)
        }
        _ => (lower, args),
    };
    let text = |index: usize| args.get(index).and_then(Arg::as_str).unwrap_or_default();
    // `S3(my_collection, …)`: only for engines and functions that point outside and take a location first.
    let takes_collection = matches!(
        lower.as_str(),
        "s3" | "s3queue"
            | "cosn"
            | "oss"
            | "hudi"
            | "gcs"
            | "url"
            | "hdfs"
            | "azureblobstorage"
            | "azurequeue"
            | "postgresql"
            | "mysql"
            | "mongodb"
            | "redis"
            | "rabbitmq"
            | "nats"
    ) || lower.starts_with("iceberg")
        || lower.starts_with("deltalake");
    if takes_collection && let Some(Arg::Ident(collection)) = args.first() {
        return Some(Endpoint::new("named", collection.clone()).with("collection", collection));
    }
    let endpoint = match lower.as_str() {
        "s3" | "s3queue" | "cosn" | "oss" | "hudi" => object("s3", text(0)),
        l if (l.starts_with("iceberg") || l.starts_with("deltalake"))
            && !l.contains("azure")
            && !l.contains("hdfs")
            && !l.contains("local") =>
        {
            object("s3", text(0))
        }
        "gcs" => object("gcs", text(0)),
        "url" => object("url", text(0)),
        "hdfs" | "iceberghdfs" => object("hdfs", text(0)),
        // File(format[, path]) as an engine, file(path, format) as a table function.
        "file" => object("file", if name == "File" { text(1) } else { text(0) }),
        "iceberglocal" | "deltalakelocal" => object("file", text(0)),
        "azureblobstorage" | "azurequeue" | "icebergazure" | "deltalakeazure" => {
            azure(text(0), text(1), text(2))
        }
        "postgresql" => {
            // PostgreSQL('host:port', 'db', 'table', 'user', 'password'[, 'schema']).
            let schema = match text(5) {
                "" => "public",
                schema => schema,
            };
            database_table("pg", text(0), &[text(1), schema, text(2)])
        }
        "mysql" => database_table("mysql", text(0), &[text(1), text(2)]),
        "mongodb" => match ids::parse_url(text(0)) {
            // MongoDB('mongodb://user:pw@host/db', 'collection').
            Some(url) => database_table(
                "mongo",
                &url.host,
                &[url.path.trim_start_matches('/'), text(1)],
            ),
            None => database_table("mongo", text(0), &[text(1), text(2)]),
        },
        "redis" => database_table(
            "redis",
            text(0),
            &[args.get(1).map_or("", |arg| match arg {
                Arg::Number(n) | Arg::Str(n) => n.as_str(),
                _ => "",
            })],
        ),
        "jdbc" | "odbc" => {
            // The data source is a connection string: never kept.
            let parts = [
                args.get(1).and_then(Arg::as_name).unwrap_or_default(),
                text(2),
            ];
            Endpoint::new(
                &lower,
                parts
                    .iter()
                    .filter(|p| !p.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join("."),
            )
        }
        "remote" | "remotesecure" => {
            let host = ids::strip_userinfo(text(0));
            let (db, table) = db_and_table(args.get(1..).unwrap_or_default());
            database_table("ch", host, &[&db, &table])
        }
        "cluster" | "clusterallreplicas" => {
            let cluster = args.first().and_then(Arg::as_name).unwrap_or_default();
            let (db, table) = db_and_table(args.get(1..).unwrap_or_default());
            database_table("cluster", cluster, &[&db, &table]).with("cluster", cluster)
        }
        "rabbitmq" => {
            let address = settings
                .get("rabbitmq_host_port")
                .map(|host| ids::strip_userinfo(host).to_string())
                .or_else(|| {
                    settings
                        .get("rabbitmq_address")
                        .and_then(|a| ids::parse_url(a))
                        .map(|url| url.host)
                })
                .unwrap_or_default();
            let exchange = settings
                .get("rabbitmq_exchange_name")
                .cloned()
                .unwrap_or_default();
            Endpoint::new("amqp", format!("{address}/{exchange}")).with("host", &address)
        }
        "nats" => {
            let url = settings
                .get("nats_url")
                .map(String::as_str)
                .unwrap_or_default();
            let host = ids::parse_url(url)
                .map_or_else(|| ids::strip_userinfo(url).to_string(), |url| url.host);
            let subjects = settings.get("nats_subjects").cloned().unwrap_or_default();
            Endpoint::new("nats", format!("{host}/{subjects}"))
                .with("host", &host)
                .with("topic", &subjects)
        }
        _ => return None,
    };
    let key = endpoint.id.0.splitn(3, ':').nth(2).unwrap_or_default();
    if key.is_empty() || key == "/" {
        None
    } else {
        Some(endpoint)
    }
}

/// `remote`/`cluster` table arguments: `db, table`, `'db.table'` or `db.table`.
fn db_and_table(args: &[Arg]) -> (String, String) {
    let first = args.first().and_then(Arg::as_name).unwrap_or_default();
    match args.get(1).and_then(Arg::as_name) {
        Some(table) if !matches!(args.get(1), Some(Arg::Str(t)) if t.is_empty()) => {
            (first.to_string(), table.to_string())
        }
        _ => match first.split_once('.') {
            Some((db, table)) => (db.to_string(), table.to_string()),
            None => (String::new(), first.to_string()),
        },
    }
}

/// A table function call inside a select: its endpoint when it points outside, else `x:fn:<name>`.
pub fn table_function(name: &str, args: &[Arg]) -> Endpoint {
    endpoint(name, args, &BTreeMap::new())
        .unwrap_or_else(|| Endpoint::new("fn", name.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::engine_args;

    fn links(engine_full: &str, own_db: &str) -> EngineLinks {
        let parsed = engine_args(engine_full);
        table_links(&parsed.name.clone(), &parsed, own_db)
    }

    fn ids_of(links: &EngineLinks) -> Vec<String> {
        links.endpoints.iter().map(|e| e.id.0.clone()).collect()
    }

    #[test]
    fn credentials_dropped_by_position() {
        let pg = links(
            "PostgreSQL('pg.invalid:5432', 'app', 'users', 'app', 'not-a-secret', 'public')",
            "raw",
        );
        assert_eq!(ids_of(&pg), ["x:pg:pg.invalid:5432/app.public.users"]);
        let s3 = links(
            "S3('https://b.invalid/p/*.csv', 'AKIAFAKEFAKEFAKEFAKE', 'secret', 'CSV')",
            "raw",
        );
        assert_eq!(ids_of(&s3), ["x:s3:b.invalid/p/"]);
        let mysql = links(
            "MySQL('my.invalid:3306', 'shop', 'orders', 'root', '[HIDDEN]')",
            "raw",
        );
        assert_eq!(ids_of(&mysql), ["x:mysql:my.invalid:3306/shop.orders"]);
        let azure = links(
            "AzureQueue('DefaultEndpointsProtocol=https;AccountName=acct;AccountKey=c2VjcmV0;', 'c', 'in/*.json')",
            "raw",
        );
        assert_eq!(ids_of(&azure), ["x:azure:acct/c/in/"]);
        let rabbit = links(
            "RabbitMQ SETTINGS rabbitmq_address = 'amqp://u:pw@mq.invalid:5672/', rabbitmq_exchange_name = 'ex'",
            "raw",
        );
        assert_eq!(ids_of(&rabbit), ["x:amqp:mq.invalid:5672/ex"]);
    }

    #[test]
    fn kafka_settings_and_collections() {
        let kafka = links(
            "Kafka SETTINGS kafka_broker_list = 'b.invalid:9092,a.invalid:9092', kafka_topic_list = 't1,t2', kafka_group_name = 'g'",
            "raw",
        );
        assert_eq!(
            ids_of(&kafka),
            [
                "x:kafka:a.invalid:9092,b.invalid:9092/t1",
                "x:kafka:a.invalid:9092,b.invalid:9092/t2"
            ]
        );
        assert_eq!(
            kafka.detail.get("consumer_group").map(String::as_str),
            Some("g")
        );
        assert_eq!(
            ids_of(&links("Kafka(my_kafka)", "raw")),
            ["x:named:my_kafka"]
        );
        assert_eq!(
            ids_of(&links("S3(my_s3, filename = 'x.csv')", "raw")),
            ["x:named:my_s3"]
        );
    }

    #[test]
    fn table_links_resolve_databases() {
        let dist = links("Distributed('wb_local', 'raw', 'events', rand())", "raw");
        assert_eq!(
            dist.tables,
            [TableLink::Routes {
                database: "raw".into(),
                table: "events".into(),
                cluster: "wb_local".into()
            }]
        );
        let dist = links("Distributed(c, currentDatabase(), events)", "own");
        assert_eq!(
            dist.tables,
            [TableLink::Routes {
                database: "own".into(),
                table: "events".into(),
                cluster: "c".into()
            }]
        );
        let merge = links("Merge(REGEXP('^r'), '^e')", "raw");
        assert_eq!(
            merge.tables,
            [TableLink::Unions {
                database: DatabasePattern::Regex("^r".into()),
                table_regex: "^e".into()
            }]
        );
    }

    #[test]
    fn table_functions() {
        let s3 = table_function(
            "s3Cluster",
            &[
                Arg::Str("c".into()),
                Arg::Str("s3://bkt/a/{1..3}.csv".into()),
            ],
        );
        assert_eq!(s3.id.0, "x:s3:bkt/a/");
        let remote = table_function(
            "remoteSecure",
            &[
                Arg::Str("u:p@ch.invalid:9440".into()),
                Arg::Ident("db.t".into()),
            ],
        );
        assert_eq!(remote.id.0, "x:ch:ch.invalid:9440/db.t");
        assert_eq!(
            table_function("numbers", &[Arg::Number("10".into())]).id.0,
            "x:fn:numbers"
        );
        assert_eq!(
            table_function("merge", &[Arg::Ident("db".into()), Arg::Str("^t".into())])
                .id
                .0,
            "x:fn:merge"
        );
        assert!(
            links("ReplacingMergeTree(_version) ORDER BY id", "raw")
                .endpoints
                .is_empty()
        );
        assert!(links("File(TabSeparated)", "raw").endpoints.is_empty());
        let url = table_function(
            "url",
            &[Arg::Str("https://u:p@h.invalid/a.csv?token=x".into())],
        );
        assert_eq!(url.id.0, "x:url:h.invalid/a.csv");
    }
}
