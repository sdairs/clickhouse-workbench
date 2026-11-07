//! `QueryLineageSource` over WB-024-a's `ScriptedTransport` (bodies decoded by the real
//! `RowDecoder` from WB-034's recorded rows) and WB-005's `FakeChctl`.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use wb_chctl::FakeChctl;
use wb_chctl::fake::Scenario;
use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::error::{QueryError, parse_exception};
use wb_query::scripted::{Script, ScriptedTransport};
use wb_query::transport::{Caps, QueryEvent, QueryTransport};

use super::*;

const TABLE_COLS: &[(&str, &str)] = &[
    ("database", "String"),
    ("name", "String"),
    ("uuid", "String"),
    ("engine", "String"),
    ("engine_full", "String"),
    ("create_table_query", "String"),
    ("as_select", "String"),
    ("dependencies_database", "Array(String)"),
    ("dependencies_table", "Array(String)"),
    ("loading_dependencies_database", "Array(String)"),
    ("loading_dependencies_table", "Array(String)"),
    ("target_database", "String"),
    ("target_table", "String"),
    ("total_rows", "Nullable(UInt64)"),
    ("total_bytes", "Nullable(UInt64)"),
    ("metadata_modification_time", "String"),
    ("comment", "String"),
];

fn fixture(name: &str) -> Value {
    let text = std::fs::read_to_string(fixtures_dir().join(name)).unwrap_or_else(|e| panic!("{e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"))
}

/// A `JSONCompactEachRowWithNamesAndTypes` body of `rows` (objects) over `cols`, decoded into
/// the events a transport streams. 64-bit integers are quoted, as servers send them.
fn script(cols: &[(&str, &str)], rows: &[Value]) -> Script {
    let names: Vec<&str> = cols.iter().map(|c| c.0).collect();
    let types: Vec<&str> = cols.iter().map(|c| c.1).collect();
    let mut body = format!("{}\n{}\n", json!(names), json!(types));
    for r in rows {
        let cells: Vec<Value> = cols
            .iter()
            .map(|(n, t)| match &r[*n] {
                Value::Number(x) if t.contains("Int64") => Value::String(x.to_string()),
                v => v.clone(),
            })
            .collect();
        body.push_str(&json!(cells).to_string());
        body.push('\n');
    }
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, MAX_ROWS);
    let mut events = d.feed(body.as_bytes());
    events.extend(d.finish());
    events.into_iter().map(|e| (Duration::ZERO, e)).collect()
}

fn failed(text: &str) -> Script {
    let e = parse_exception(text).unwrap_or_else(|| panic!("not an exception: {text}"));
    vec![(Duration::ZERO, QueryEvent::Failed(QueryError::Server(e)))]
}

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v[k].as_array().cloned().unwrap_or_default()
}

/// The five scripted answers for `name`: probe, tables, databases, dictionaries, refreshes.
fn transport(name: &str, with_targets: bool, refreshes: Option<Script>) -> Arc<ScriptedTransport> {
    let f = fixture(name);
    let probe: Vec<Value> = if with_targets {
        vec![
            json!({"name": "target_database"}),
            json!({"name": "target_table"}),
        ]
    } else {
        Vec::new()
    };
    let cols: Vec<(&str, &str)> = TABLE_COLS
        .iter()
        .copied()
        .filter(|(n, _)| with_targets || !n.starts_with("target_"))
        .collect();
    let refreshes = refreshes.unwrap_or_else(|| {
        script(
            &[
                ("database", "String"),
                ("view", "String"),
                ("status", "String"),
                ("last_success_time", "Nullable(String)"),
                ("next_refresh_time", "Nullable(String)"),
                ("exception", "String"),
            ],
            &arr(&f, "view_refreshes"),
        )
    });
    Arc::new(
        ScriptedTransport::new(script(&[("name", "String")], &probe), Caps::HTTP)
            .then(script(&cols, &arr(&f, "tables")))
            .then(script(
                &[
                    ("name", "String"),
                    ("engine", "String"),
                    ("engine_full", "String"),
                ],
                &arr(&f, "databases"),
            ))
            .then(script(
                &[
                    ("database", "String"),
                    ("name", "String"),
                    ("status", "String"),
                    ("origin", "String"),
                    ("type", "String"),
                    ("source", "String"),
                    ("last_exception", "String"),
                    ("element_count", "UInt64"),
                ],
                &arr(&f, "dictionaries"),
            ))
            .then(refreshes),
    )
}

fn source(t: Arc<ScriptedTransport>, pipes: Option<PipesFetch>) -> QueryLineageSource {
    let tr: Arc<dyn QueryTransport> = t;
    QueryLineageSource {
        known_pipes: None,
        resolve: Arc::new(move || Ok(tr.clone())),
        cloud: pipes.is_some(),
        pipes,
    }
}

fn block<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("{e}"))
        .block_on(f)
}

fn local() -> TargetId {
    TargetId::LocalClickHouse {
        project: "/home/user/acme".into(),
        name: "default".into(),
    }
}

fn expected(name: &str) -> Inputs {
    serde_json::from_value(fixture(name)).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn rows_map_to_wb034_rows_by_column_name() {
    let t = transport("seed-26.9.json", true, None);
    let got = block(source(t.clone(), None).fetch(&local())).unwrap_or_else(|e| panic!("{e:?}"));
    let want = expected("seed-26.9.json");
    assert_eq!(got.inputs.tables, want.tables);
    assert_eq!(got.inputs.databases, want.databases);
    assert_eq!(got.inputs.dictionaries, want.dictionaries);
    assert_eq!(got.inputs.refreshes, want.refreshes);
    assert!(got.warnings.is_empty());
    let reqs = t.requests();
    let sqls: Vec<&str> = reqs.iter().map(|r| r.sql.as_str()).collect();
    assert_eq!(
        sqls,
        [
            PROBE_SQL,
            &tables_sql(true),
            DATABASES_SQL,
            DICTIONARIES_SQL,
            REFRESHES_SQL
        ]
    );
    for r in &reqs {
        assert!(r.readonly && r.max_rows == MAX_ROWS && r.tag == Some("lineage"));
        assert!(r.session.is_none());
    }
}

#[test]
fn older_servers_omit_target_columns_and_view_refreshes() {
    let t = transport(
        "seed-25.12.json",
        false,
        Some(failed(
            "Code: 60. DB::Exception: Unknown table expression identifier 'system.view_refreshes' in scope SELECT. (UNKNOWN_TABLE) (version 24.3.1.1)",
        )),
    );
    let got = block(source(t.clone(), None).fetch(&local())).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(got.inputs.refreshes.is_empty());
    assert_eq!(got.inputs.tables, expected("seed-25.12.json").tables);
    let tables = &t.requests()[1].sql;
    assert!(!tables.contains("target_database") && tables.contains("FROM system.tables"));
}

#[test]
fn a_failed_tables_query_is_the_error() {
    let t = Arc::new(
        ScriptedTransport::new(script(&[("name", "String")], &[]), Caps::HTTP).then(failed(
            "Code: 497. DB::Exception: default: Not enough privileges. To execute this query, it's necessary to have the grant SHOW TABLES ON *.*. (ACCESS_DENIED) (version 26.9.1.1)",
        )),
    );
    let err = block(source(t, None).fetch(&local())).err();
    let Some(LineageError::Query { message, .. }) = err else {
        panic!("{err:?}");
    };
    assert!(message.starts_with("Code 497 ACCESS_DENIED"), "{message}");
}

fn cloud() -> TargetId {
    TargetId::CloudService {
        org: "00000000-0000-4000-8000-00000000000a".into(),
        id: "00000000-0000-4000-8000-0000000000f0".into(),
    }
}

fn pipes(scenario: &str) -> (PipesFetch, Arc<FakeChctl>) {
    let root = wb_chctl::fake::fixtures_dir();
    let sc = Scenario::parse(scenario, &root).unwrap_or_else(|e| panic!("{e}"));
    let fake = Arc::new(FakeChctl::new(sc, wb_chctl::VecSink::new()));
    let TargetId::CloudService { org, id } = cloud() else {
        unreachable!()
    };
    (
        PipesFetch {
            chctl: fake.clone(),
            org,
            service: id,
            cwd: None,
        },
        fake,
    )
}

const LIST_ARGV: &str = r#"argv = ["cloud", "clickpipe", "list", "00000000-0000-4000-8000-0000000000f0", "--org-id", "00000000-0000-4000-8000-00000000000a", "--json"]"#;

#[test]
fn clickpipe_list_fixture_decodes_and_joins_the_graph() {
    let text = std::fs::read_to_string(
        wb_chctl::fake::fixtures_dir().join("chctl/cloud-clickpipe-list.json"),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let rows: Vec<ClickPipeRow> = wb_chctl::decode(&text).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].name.as_deref(), Some("events-kafka"));
    let (p, fake) = pipes(&format!(
        "name = \"t\"\nchctl_version = \"0.5.0\"\n[[rule]]\n{LIST_ARGV}\nstdout = \"chctl/cloud-clickpipe-list.json\"\n"
    ));
    let got =
        block(source(transport("clickpipes-cloud.json", true, None), Some(p)).fetch(&cloud()))
            .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        got.inputs.clickpipes,
        expected("clickpipes-cloud.json").clickpipes
    );
    assert!(got.inputs.server.cloud && got.warnings.is_empty());
    assert!(fake.unmatched().is_empty(), "{:?}", fake.calls());
}

#[test]
fn clickpipes_exit_4_keeps_the_graph_with_a_sign_in_chip() {
    let (p, fake) = pipes(&format!(
        "name = \"t\"\nchctl_version = \"0.5.0\"\n[[rule]]\n{LIST_ARGV}\nexit = 4\nstderr = \"chctl/errors/auth-required.stderr\"\n"
    ));
    let got =
        block(source(transport("clickpipes-cloud.json", true, None), Some(p)).fetch(&cloud()))
            .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(got.warnings, [FetchWarning::PipesNeedSignIn]);
    assert_eq!(got.warnings[0].chip(), "ClickPipes need sign-in");
    assert!(got.inputs.clickpipes.is_empty());
    let g = wb_lineage::extract(&got.inputs, &wb_lineage::ExtractOptions::default());
    assert!(!g.nodes.is_empty(), "the graph still draws");
    assert_eq!(fake.calls().len(), 1);
    assert_eq!(fake.calls()[0].rule, Some(0));
}

/// FU-21: ClickPipes already in the shared cache are used as they are; chctl isn't asked.
#[test]
fn known_clickpipes_are_used_without_a_read() {
    let (p, fake) = pipes(&format!(
        "name = \"t\"\nchctl_version = \"0.5.0\"\n[[rule]]\n{LIST_ARGV}\nstdout = \"chctl/cloud-clickpipe-list.json\"\n"
    ));
    let want = expected("clickpipes-cloud.json").clickpipes;
    let mut src = source(transport("clickpipes-cloud.json", true, None), Some(p));
    src.known_pipes = Some(PipesFact {
        rows: want.clone(),
        ..PipesFact::default()
    });
    let got = block(src.fetch(&cloud())).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(got.inputs.clickpipes, want);
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    // A cached exit 4 keeps its chip.
    let mut src = source(transport("clickpipes-cloud.json", true, None), None);
    src.known_pipes = Some(PipesFact {
        need_sign_in: true,
        ..PipesFact::default()
    });
    let got = block(src.fetch(&cloud())).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(got.warnings, [FetchWarning::PipesNeedSignIn]);
    assert!(PipesFact::from_parts(&got.inputs.clickpipes, &got.warnings).need_sign_in);
}

#[test]
fn the_summary_drops_the_sentence_details_repeats() {
    let e = LineageError::Query {
        message: "Code 497 ACCESS_DENIED: default: Not enough privileges.".into(),
        details: Some("default: Not enough privileges. To execute this query, …".into()),
    };
    assert_eq!(e.summary(), "Code 497 ACCESS_DENIED");
    let short = LineageError::Query {
        message: "Code 60 UNKNOWN_TABLE: no table".into(),
        details: None,
    };
    assert_eq!(short.summary(), "Code 60 UNKNOWN_TABLE: no table");
}
