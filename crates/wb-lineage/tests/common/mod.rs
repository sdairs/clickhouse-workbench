//! Proptest strategies shared by the WB-034 tests: every text field of `Inputs` gets arbitrary strings.

use proptest::prelude::*;
use serde_json::{Value, json};
use wb_lineage::{
    ClickPipeRow, DatabaseRow, DictionaryRow, Inputs, RefreshRow, ServerFacts, TableRow,
};

const FRAGMENTS: &[&str] = &[
    "SELECT ",
    " FROM ",
    " JOIN ",
    " ARRAY JOIN ",
    " IN ",
    "WITH c AS (",
    "(",
    ")",
    ", ",
    ".",
    "'",
    "`",
    "\"",
    "\\",
    "/*",
    "*/",
    "--",
    "\n",
    "dictGet('",
    "joinGet(",
    "s3('https://u:p@h.invalid/a/*",
    "remote(",
    "view(",
    "REFRESH EVERY 1 HOUR DEPENDS ON ",
    " TO ",
    " AS ",
    "SETTINGS kafka_broker_list = '",
    "kafka_topic_list = ",
    "SOURCE(CLICKHOUSE(TABLE '",
    "SOURCE(POSTGRESQL(HOST ",
    "REGEXP(",
    "currentDatabase()",
    ".inner_id.",
    ".inner.",
    ".tmp.inner_id.",
    "ClickHouse: ",
    "amqp://u:p@h/",
    "a",
    "b",
    "é",
    "\u{0}",
    "\u{10ffff}",
    "?",
    "@",
];

/// Arbitrary characters mixed with SQL-shaped fragments that reach deep into the tokenizer and engine parsers.
pub fn text() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        3 => prop::sample::select(FRAGMENTS).prop_map(str::to_string),
        1 => any::<char>().prop_map(String::from),
    ];
    prop::collection::vec(piece, 0..5).prop_map(|parts| parts.concat())
}

pub fn table_row() -> impl Strategy<Value = TableRow> {
    let engine = prop_oneof![
        Just("MaterializedView".to_string()),
        Just("View".to_string()),
        Just("Dictionary".to_string()),
        Just("Merge".to_string()),
        Just("Distributed".to_string()),
        Just("Buffer".to_string()),
        Just("Kafka".to_string()),
        Just("S3Queue".to_string()),
        Just("PostgreSQL".to_string()),
        Just("MergeTree".to_string()),
        text(),
    ];
    let names = prop_oneof![Just("a".to_string()), Just("b".to_string()), text()];
    (
        (
            names.clone(),
            names.clone(),
            text(),
            engine,
            text(),
            text(),
            text(),
        ),
        (
            prop::collection::vec(names.clone(), 0..3),
            prop::collection::vec(names.clone(), 0..3),
        ),
        (
            prop::collection::vec(text(), 0..2),
            prop::collection::vec(text(), 0..2),
        ),
        (
            prop::option::of(names.clone()),
            prop::option::of(names),
            any::<Option<u64>>(),
            text(),
            text(),
        ),
    )
        .prop_map(
            |(
                (database, name, uuid, engine, engine_full, create, select),
                (deps_db, deps_t),
                (load_db, load_t),
                (target_db, target_t, rows, modified, comment),
            )| TableRow {
                database,
                name,
                uuid,
                engine,
                engine_full,
                create_table_query: create,
                as_select: select,
                dependencies_database: deps_db,
                dependencies_table: deps_t,
                loading_dependencies_database: load_db,
                loading_dependencies_table: load_t,
                target_database: target_db,
                target_table: target_t,
                total_rows: rows,
                total_bytes: rows,
                metadata_modification_time: modified,
                comment,
            },
        )
}

fn opt_text() -> impl Strategy<Value = Option<String>> {
    prop::option::of(text())
}

fn mappings() -> impl Strategy<Value = Option<Vec<Value>>> {
    prop::option::of(prop::collection::vec(
        (opt_text(), opt_text(), opt_text()).prop_map(|(schema, source, target)| {
            json!({"sourceSchemaName": schema, "sourceTable": source, "targetTable": target})
        }),
        0..3,
    ))
}

fn cdc_source() -> impl Strategy<Value = Option<Value>> {
    prop::option::of(
        (opt_text(), any::<Option<i64>>(), opt_text(), mappings()).prop_map(
            |(host, port, database, table_mappings)| {
                json!({"host": host, "port": port, "database": database, "tableMappings": table_mappings})
            },
        ),
    )
}

/// A `source` object with every allow-listed text field drawn independently; each source kind may be absent.
fn pipe_source() -> impl Strategy<Value = Option<Value>> {
    let kafka = prop::option::of((opt_text(), opt_text(), opt_text(), opt_text()).prop_map(
        |(kind, brokers, topics, group)| {
            json!({"type": kind, "brokers": brokers, "topics": topics, "consumerGroup": group})
        },
    ));
    let object_storage = prop::option::of((opt_text(), opt_text(), opt_text(), opt_text()).prop_map(
        |(kind, url, path, container)| {
            json!({"type": kind, "url": url, "path": path, "azureContainerName": container})
        },
    ));
    let mongodb = prop::option::of(
        (opt_text(), mappings())
            .prop_map(|(uri, table_mappings)| json!({"uri": uri, "tableMappings": table_mappings})),
    );
    let kinesis = prop::option::of(
        (opt_text(), opt_text())
            .prop_map(|(region, stream)| json!({"region": region, "streamName": stream})),
    );
    let pubsub = prop::option::of(
        (opt_text(), opt_text())
            .prop_map(|(project, topic)| json!({"projectId": project, "topic": topic})),
    );
    prop::option::of(
        (
            kafka,
            object_storage,
            cdc_source(),
            cdc_source(),
            mongodb,
            kinesis,
            pubsub,
        )
            .prop_map(
                |(kafka, object_storage, postgres, mysql, mongodb, kinesis, pubsub)| {
                    json!({"kafka": kafka, "objectStorage": object_storage, "postgres": postgres,
                       "mysql": mysql, "mongodb": mongodb, "kinesis": kinesis, "pubsub": pubsub})
                },
            ),
    )
}

fn pipe() -> impl Strategy<Value = ClickPipeRow> {
    let destination = prop::option::of(
        (opt_text(), opt_text())
            .prop_map(|(database, table)| json!({"database": database, "table": table})),
    );
    (opt_text(), opt_text(), opt_text(), pipe_source(), destination).prop_map(
        |(id, name, state, source, destination)| {
            let row = json!({"id": id, "name": name, "state": state, "source": source, "destination": destination});
            serde_json::from_value::<ClickPipeRow>(row).expect("generated pipe decodes")
        },
    )
}

pub fn inputs() -> impl Strategy<Value = Inputs> {
    let server =
        (text(), any::<bool>()).prop_map(|(version, cloud)| ServerFacts { version, cloud });
    let database = (text(), text(), text()).prop_map(|(name, engine, engine_full)| DatabaseRow {
        name,
        engine,
        engine_full,
    });
    let dictionary = (
        text(),
        text(),
        text(),
        text(),
        text(),
        text(),
        text(),
        any::<u64>(),
    )
        .prop_map(
            |(database, name, status, origin, kind, source, last_exception, element_count)| {
                DictionaryRow {
                    database,
                    name,
                    status,
                    origin,
                    r#type: kind,
                    source,
                    last_exception,
                    element_count,
                }
            },
        );
    let refresh = (text(), text(), text(), opt_text(), opt_text(), text()).prop_map(
        |(database, view, status, last_success_time, next_refresh_time, exception)| RefreshRow {
            database,
            view,
            status,
            last_success_time,
            next_refresh_time,
            exception,
        },
    );
    (
        server,
        prop::collection::vec(database, 0..3),
        prop::collection::vec(table_row(), 0..6),
        prop::collection::vec(dictionary, 0..3),
        prop::collection::vec(refresh, 0..3),
        prop::collection::vec(pipe(), 0..3),
    )
        .prop_map(
            |(server, databases, tables, dictionaries, refreshes, clickpipes)| Inputs {
                server,
                databases,
                tables,
                dictionaries,
                refreshes,
                clickpipes,
            },
        )
}
