//! `rune::Runtime` tests of Compare (WB-039) over the `connections-cloud` scenario: each side on
//! its own `FakeClickHouse` through `HttpDirect`, its cassettes built from
//! `fixtures/compare/*-seed.json`. They check that every statement is a listed read with
//! `readonly`, that selecting `events` scrolls the split diff to it, that one unreachable side
//! keeps the other visible with diff and Generate off, that "Count exactly" counts both sides,
//! and that pairs survive a restart in last-used order.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Runtime};
use serde_json::{Value, json};
use wb_core::TargetId;
use wb_core::compare_pairs::ComparePairStore;
use wb_core::persist::{MemoryStore, RawStore};
use wb_query::error::ResolveError;
use wb_query::fake::{FakeClickHouse, RecordedRequest, cassette};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::transport::{Resolved, Route};

use super::compare::Category;
use super::load::{self, SideRows};
use super::{Page, Side, SideState, open_pair, scenes};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

/// A query's columns, as the server would type them.
fn columns(sql: &str) -> &'static [(&'static str, &'static str)] {
    if sql.contains("FROM system.tables") {
        &[
            ("database", "String"),
            ("name", "String"),
            ("engine", "String"),
            ("ddl", "Nullable(String)"),
            ("create_table_query", "String"),
            ("total_rows", "Nullable(UInt64)"),
            ("total_bytes", "Nullable(UInt64)"),
            ("modified", "String"),
        ]
    } else if sql.contains("FROM system.columns") {
        &[
            ("table", "String"),
            ("name", "String"),
            ("type", "String"),
            ("position", "UInt64"),
            ("default_kind", "String"),
            ("default_expression", "String"),
            ("compression_codec", "String"),
            ("comment", "String"),
            ("is_in_partition_key", "UInt8"),
            ("is_in_sorting_key", "UInt8"),
            ("is_in_primary_key", "UInt8"),
        ]
    } else if sql.contains("system.databases") {
        &[("name", "String"), ("engine", "String")]
    } else if sql.starts_with("SELECT version()") {
        &[
            ("version", "String"),
            ("uptime", "UInt32"),
            ("timezone", "String"),
        ]
    } else if sql.starts_with("SELECT count()") {
        &[("count()", "UInt64")]
    } else {
        &[("name", "String"), ("value", "String")]
    }
}

/// One cassette answering `sql` exactly with `rows` (objects, by column name).
fn cassette_for(sql: &str, rows: &[Value]) -> Value {
    let cols = columns(sql);
    let names: Vec<&str> = cols.iter().map(|c| c.0).collect();
    let types: Vec<&str> = cols.iter().map(|c| c.1).collect();
    let mut body = format!("{}\n{}\n", json!(names), json!(types));
    for r in rows {
        let vals: Vec<Value> = names
            .iter()
            .map(|n| r.get(*n).cloned().unwrap_or(Value::Null))
            .collect();
        body.push_str(&json!(vals).to_string());
        body.push('\n');
    }
    json!({
        "server_version": "handwritten",
        "case": "compare",
        "request": { "sql": format!("/* chwb:compare */ {sql}") },
        "response": {
            "status": 200,
            "headers": [
                ["Content-Type", "text/plain; charset=UTF-8"],
                ["X-ClickHouse-Format", "JSONCompactEachRowWithNamesAndTypes"],
                ["X-ClickHouse-Timezone", "UTC"]
            ],
            "chunks": [{ "delay_ms": 0, "body": body }]
        }
    })
}

/// A fake server holding a seed file's side of [`scenes::DB`].
async fn fake_side(file: &str) -> FakeClickHouse {
    let raw: Value =
        serde_json::from_str(&std::fs::read_to_string(scenes::fixtures_dir().join(file)).unwrap())
            .unwrap();
    let rows = |k: &str| {
        raw.get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let db = scenes::DB;
    let mut cs = vec![
        cassette_for(&load::tables_sql(db), &rows("tables")),
        cassette_for(&load::columns_sql(db), &rows("columns")),
        cassette_for(&load::database_sql(db), &rows("database")),
        cassette_for(load::MERGE_TREE, &rows("merge_tree_settings")),
        cassette_for(load::VERSION, &rows("version")),
        cassette_for(load::BUILD, &rows("build_options")),
        cassette_for(load::SETTINGS, &rows("settings")),
        cassette_for(load::SERVER_SETTINGS, &rows("server_settings")),
    ];
    let seed: SideRows = serde_json::from_value(raw.clone()).unwrap();
    for t in &seed.tables {
        let n = (t.name.len() as u64) * 1000;
        cs.push(cassette_for(
            &load::count_sql(db, &t.name),
            &[json!({ "count()": n })],
        ));
    }
    let c = cassette::parse(&Value::Array(cs).to_string()).unwrap();
    FakeClickHouse::with(c).await
}

struct Rig {
    rt: Runtime<AppState>,
    left: FakeClickHouse,
    right: FakeClickHouse,
    _tokio: tokio::runtime::Runtime,
}

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    // Wide enough that each side of the diff fits the seed's longest shown DDL line (83 columns),
    // so it is split (`summary::fits_split`; at 1280 it reads unified, FU-10).
    let mut rt = Runtime::new(s, crate::view::view, (2800.0, 900.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt
}

/// `connections-cloud` on `store`, local `default` on one fake and `prod-eu` on the other
/// (`left_down`: the left's resolver fails, as an unreachable server does).
fn rig(store: Arc<dyn RawStore>, left_down: bool) -> Rig {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let left = tokio.block_on(fake_side("local-seed.json"));
    let right = tokio.block_on(fake_side("cloud-seed.json"));
    let mut s = AppState::default();
    crate::persist::start(&mut s, store);
    scenes::prime(&mut s);
    s.compare.store_loaded = false;
    let lh = Arc::new(HttpDirect::new(HttpEndpoint::local(left.port())).unwrap());
    let rh = Arc::new(HttpDirect::new(HttpEndpoint::local(right.port())).unwrap());
    s.query.resolver = Arc::new(move |t| match t.id {
        TargetId::CloudService { .. } => Ok(Resolved {
            transport: rh.clone(),
            route: Route::Http,
            wakes: false,
        }),
        _ if left_down => Err(ResolveError::NotReady(wb_core::Status::Unreachable)),
        _ => Ok(Resolved {
            transport: lh.clone(),
            route: Route::Http,
            wakes: false,
        }),
    });
    s.compare.exec = Some(tokio.handle().clone());
    Rig {
        rt: runtime(s),
        left,
        right,
        _tokio: tokio,
    }
}

impl Rig {
    fn until(&mut self, what: &str, f: impl Fn(&AppState) -> bool) {
        for _ in 0..800 {
            self.rt.frame(0.0);
            if f(&self.rt.state) {
                for _ in 0..20 {
                    self.rt.frame(DT);
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never reached: {what}");
    }

    fn click(&mut self, key: &str) {
        let (x, y) = self.rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.rt.frame(DT);
        self.rt.frame(DT);
    }

    fn targets(&self) -> (TargetId, TargetId) {
        let s = &self.rt.state;
        (
            scenes::find(s, "default").unwrap(),
            scenes::find(s, "prod-eu").unwrap(),
        )
    }

    fn compare(&mut self) {
        let (l, r) = self.targets();
        open_pair(&mut self.rt.state, l, r, scenes::DB, scenes::DB, None);
        self.until("both sides compared", |s| s.compare.comparison().is_some());
    }

    fn compare_requests(&self) -> Vec<RecordedRequest> {
        let mut v = self.left.requests();
        v.extend(self.right.requests());
        v.into_iter()
            .filter(|r| r.body.starts_with("/* chwb:compare */"))
            .collect()
    }
}

#[test]
fn every_statement_is_a_listed_read_with_readonly() {
    let mut r = rig(Arc::new(MemoryStore::default()), false);
    r.compare();
    let names: Vec<String> = scenes::rows("local-seed.json")
        .tables
        .iter()
        .map(|t| t.name.clone())
        .collect();
    // Count exactly too, so the per-table statements are in it.
    r.rt.state.compare.page = Page::Rows;
    r.rt.invalidate();
    r.rt.frame(DT);
    r.click("compare/count");
    r.until("counted", |s| {
        s.compare
            .run
            .as_ref()
            .is_some_and(|x| !x.counts.running && !x.counts.exact[1].is_empty())
    });
    let allowed = load::allowed_statements(scenes::DB, &names);
    let all: Vec<RecordedRequest> = {
        let mut v = r.left.requests();
        v.extend(r.right.requests());
        v
    };
    assert!(r.compare_requests().len() >= 16, "both sides read");
    for q in &all {
        // `HttpDirect`'s own connection probe is the only other request.
        if q.body.starts_with("/* chwb:probe */ ") {
            continue;
        }
        let sql = q
            .body
            .strip_prefix("/* chwb:compare */ ")
            .unwrap_or_else(|| panic!("untagged: {}", q.body));
        assert!(
            allowed.iter().any(|a| a == sql),
            "not a listed statement: {sql}"
        );
        assert!(
            sql.starts_with("SELECT ") || sql.starts_with("SHOW "),
            "{sql}"
        );
        assert_eq!(q.param("readonly"), Some("2"), "{sql}");
        assert_eq!(q.param("log_comment"), Some("chwb:compare"), "{sql}");
    }
    let run = r.rt.state.compare.run.as_ref().unwrap();
    let events = "events".len() as u64 * 1000;
    assert_eq!(run.counts.exact[0].get("events"), Some(&Ok(events)));
    assert_eq!(run.counts.exact[1].get("events"), Some(&Ok(events)));
    // Views and dictionaries are not counted.
    assert!(!run.counts.exact[0].contains_key("mv_land"));
    assert!(!run.counts.exact[0].contains_key("dict_geo"));
}

#[test]
fn selecting_events_scrolls_the_split_diff_to_it() {
    let mut r = rig(Arc::new(MemoryStore::default()), false);
    r.compare();
    let c = r.rt.state.compare.comparison().unwrap();
    assert_eq!(c.get("events").unwrap().category, Category::Different);
    assert_eq!(c.count(Category::ExpectedOnly), 3);
    assert!(r.rt.find("compare/diff").is_some());
    assert_eq!(
        r.rt.state.compare.diff.mode(),
        rune_kit::diff::DiffMode::Split,
        "diff pane {:?}",
        r.rt.state.compare.diff_w
    );
    // Selecting a row scrolls the diff to that object's file, and back.
    let settle = |r: &mut Rig| {
        for _ in 0..30 {
            r.rt.frame(DT);
        }
    };
    r.click("compare/summary/row/rmv_s3");
    settle(&mut r);
    let d = &r.rt.state.compare.diff;
    assert!(
        d.visible_file() > 0,
        "selecting rmv_s3 should scroll past the first file (got {})",
        d.files()[d.visible_file()].path()
    );
    r.click("compare/summary/row/events");
    assert_eq!(r.rt.state.compare.selected.as_deref(), Some("events"));
    settle(&mut r);
    let d = &r.rt.state.compare.diff;
    assert_eq!(d.files()[d.visible_file()].path(), "raw.events");
    // The engine line's annotation is on the right side.
    assert!(
        d.annotations()
            .iter()
            .any(|a| a.file == 0 && a.at.side == rune_kit::diff::Side::New),
        "{:?}",
        d.annotations()
    );
    // The category chip hides rows; the search filters by name.
    r.click("compare/chip/same");
    assert!(r.rt.find("compare/summary/row/mv_land").is_none());
    assert!(r.rt.find("compare/summary/row/events").is_some());
}

#[test]
fn an_unreachable_left_keeps_the_right_and_disables_the_diff() {
    let mut r = rig(Arc::new(MemoryStore::default()), true);
    let (l, rt) = r.targets();
    open_pair(&mut r.rt.state, l, rt, scenes::DB, scenes::DB, None);
    r.until("the right side read", |s| {
        s.compare
            .run
            .as_ref()
            .is_some_and(|x| x.sides[Side::Right.i()].data().is_some())
    });
    let run = r.rt.state.compare.run.as_ref().unwrap();
    assert!(matches!(run.sides[0], SideState::Failed(_)));
    assert!(run.comparison.is_none());
    assert!(r.rt.find("compare/side/left/error").is_some());
    assert!(r.rt.find("compare/diff-disabled").is_some());
    assert!(r.rt.find("compare/diff").is_none());
    assert!(r.rt.find("compare/inventory/right/events").is_some());
    assert!(r.left.requests().is_empty(), "the left was never queried");
    // Generate stays off: pressing it does nothing.
    let toasts = r.rt.state.toasts.len();
    r.click("compare/generate");
    assert_eq!(r.rt.state.toasts.len(), toasts);
}

#[test]
fn pairs_persist_across_restarts_in_last_used_order() {
    let mem: Arc<dyn RawStore> = Arc::new(MemoryStore::default());
    let mut r = rig(mem.clone(), false);
    r.compare();
    let (l, p) = r.targets();
    let staging = scenes::find(&r.rt.state, "staging-eu").unwrap();
    // A second, newer pair (its idle side waits for a wake; nothing is read there).
    open_pair(
        &mut r.rt.state,
        l.clone(),
        staging.clone(),
        "analytics",
        "analytics_prod",
        None,
    );
    for _ in 0..5 {
        r.rt.frame(DT);
    }
    assert!(matches!(
        r.rt.state.compare.run.as_ref().unwrap().sides[1],
        SideState::NeedsWake
    ));
    assert!(r.rt.find("compare/side/right/wake").is_some());
    r.rt.state.store.flush();
    drop(r);

    // A restart reads both, newest first.
    let back = ComparePairStore::load_from(mem.as_ref()).unwrap();
    assert_eq!(back.len(), 2);
    assert_eq!(back.pairs()[0].right, staging);
    assert_eq!(back.pairs()[0].right_db, "analytics_prod");
    assert_eq!(back.pairs()[1].right, p);

    // The picker lists them in that order; running the older one moves it to the front.
    let mut r = rig(mem.clone(), false);
    super::open(&mut r.rt.state);
    r.until("pairs loaded", |s| s.compare.store.len() == 2);
    assert!(r.rt.find("compare/pairs").is_some());
    r.click("compare/pair/1");
    r.until("compared", |s| s.compare.comparison().is_some());
    assert_eq!(r.rt.state.compare.store.pairs()[0].right, p);
    r.rt.state.store.flush();
    let back = ComparePairStore::load_from(mem.as_ref()).unwrap();
    assert_eq!(back.pairs()[0].right, p);
    assert_eq!(back.pairs()[1].right, staging);
    // ⌘K offers each pair.
    let items = super::pair_items(&r.rt.state, "Compare default");
    assert!(
        items
            .iter()
            .filter(|i| i.provider == "compare-pairs")
            .count()
            == 2,
        "{items:?}"
    );
}
