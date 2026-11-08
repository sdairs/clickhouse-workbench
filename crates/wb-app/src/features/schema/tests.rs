//! `rune::Runtime` tests of the schema browser (WB-029) on `FakeClickHouse` with the captured
//! `catalog-*` cassettes, over the `m0-demo` inventory: lazy loading, the server search, refresh
//! after DDL, and inserting names into the editor.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_query::fake::{FakeClickHouse, RecordedRequest, cassette};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::split::StatementKind;
use wb_query::transport::{Resolved, Route};

use super::tree::NodeId;
use crate::features::query::state::{FinishedRun, RunOutcome};
use crate::shell::TabId;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

struct Rig {
    rt: Runtime<AppState>,
    fake: FakeClickHouse,
    tab: TabId,
    _tokio: tokio::runtime::Runtime,
}

fn cassettes() -> Vec<wb_query::fake::Cassette> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/http/26.9");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("catalog-"))
        })
        .collect();
    files.sort();
    files
        .iter()
        .flat_map(|f| cassette::load(f).unwrap())
        .collect()
}

/// m0-demo with a query tab on `default` (database `default`), its pane on Schema, every load
/// going to a `FakeClickHouse` over `HttpDirect`. Frames until the database list is in.
fn rig() -> Rig {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let fake = tokio.block_on(FakeClickHouse::with(cassettes()));
    let http = Arc::new(HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap());
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", "/home/user/acme").unwrap();
    s.query.resolver = Arc::new(move |_t| {
        Ok(Resolved {
            transport: http.clone(),
            route: Route::Http,
            wakes: false,
        })
    });
    s.schema.exec = Some(tokio.handle().clone());
    let default = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == "default")
        .map(|t| t.id.clone());
    s.query.active_target = default;
    let tab = crate::features::query::new_tab(&mut s);
    let t = s.query.tab_mut(tab);
    t.database = Some("default".into());
    t.side.selected = Some(super::ID.into());
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    let mut r = Rig {
        rt,
        fake,
        tab,
        _tokio: tokio,
    };
    r.until("the database list", |s| {
        s.schema.model().contains("db/analytics")
    });
    r
}

impl Rig {
    /// Frames (and real time, for the workers) until `f` holds.
    fn until(&mut self, what: &str, f: impl Fn(&AppState) -> bool) {
        for i in 0..600 {
            self.rt.frame(i as f64 * DT);
            if f(&self.rt.state) && self.idle() {
                self.rt.frame(DT);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never reached: {what}");
    }

    fn idle(&self) -> bool {
        self.rt
            .state
            .schema
            .targets
            .values()
            .all(|t| !t.busy() && t.building.is_none())
    }

    fn settle(&mut self) {
        for _ in 0..30 {
            self.rt.frame(DT);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn sent(&self, f: impl Fn(&RecordedRequest) -> bool) -> usize {
        self.fake.requests().iter().filter(|r| f(r)).count()
    }

    fn table_loads(&self, db: &str) -> [usize; 3] {
        let q = |needle: &'static str| {
            self.sent(|r| r.body.contains(needle) && r.param("param_db") == Some(db))
        };
        [
            q("FROM system.tables WHERE database"),
            q("FROM system.parts WHERE active AND database"),
            q("FROM system.dictionaries WHERE database"),
        ]
    }

    fn key(&mut self, key: Key, f: impl FnOnce(&mut Mods)) {
        let mut mods = Mods::default();
        f(&mut mods);
        self.rt.key(KeyEvent { key, mods });
        self.rt.frame(DT);
    }

    fn click(&mut self, k: &str) {
        let (x, y) = self.rt.find(k).unwrap_or_else(|| panic!("no {k}"));
        self.rt.pointer_down(x, y);
        self.rt.frame(DT);
        self.rt.pointer_up(x, y);
        self.rt.frame(DT);
    }

    fn expand(&mut self, id: &str) {
        let id = id.to_owned();
        self.rt.update(move |s, _| {
            let m = s.schema.model_mut();
            m.set_expanded(&id, true);
            m.select(&id);
        });
    }

    fn editor(&self) -> String {
        self.rt.state.query.tabs[&self.tab].edit.text.clone()
    }
}

#[test]
fn expanding_a_database_loads_it_once() {
    let mut r = rig();
    assert!(r.rt.state.schema.model().contains("load/db/analytics"));
    assert_eq!(
        r.table_loads("analytics"),
        [0, 0, 0],
        "nothing loads until it opens"
    );
    r.expand("db/analytics");
    r.until("analytics' objects", |s| {
        s.schema.model().contains("grp/analytics/tables")
    });
    let m = r.rt.state.schema.model();
    assert!(
        !m.contains("load/db/analytics"),
        "the placeholder is replaced"
    );
    assert!(m.is_expanded("db/analytics"), "and the row stays open");
    for g in ["tables", "views", "mvs", "dicts"] {
        assert!(m.contains(&format!("grp/analytics/{g}")), "no {g} group");
    }
    assert_eq!(r.table_loads("analytics"), [1, 1, 1]);
    // Collapsing and opening again reads nothing.
    r.rt.update(|s, _| s.schema.model_mut().set_expanded("db/analytics", false));
    r.settle();
    r.expand("db/analytics");
    r.settle();
    assert_eq!(r.table_loads("analytics"), [1, 1, 1]);
    // Every catalog request is a marked, readonly, sessionless app query.
    for req in r.fake.requests() {
        if !req.body.starts_with("/* chwb:probe */") {
            assert!(req.body.starts_with("/* chwb:schema */ "), "{}", req.body);
            assert_eq!(req.param("readonly"), Some("2"));
            assert!(req.param("session_id").is_none());
        }
    }
    // A table opened the same way loads its columns.
    r.expand("grp/analytics/tables");
    r.expand("obj/analytics/events");
    r.until("events' columns", |s| {
        s.schema.model().contains("col/analytics/events/payload")
    });
    assert!(
        !r.rt
            .state
            .schema
            .model()
            .contains("load/obj/analytics/events")
    );
}

#[test]
fn typing_a_filter_searches_the_server_once_and_shows_the_hit() {
    let mut r = rig();
    r.click("schema/filter");
    for c in "req".chars() {
        r.rt.key(KeyEvent {
            key: Key::Text(c.to_string()),
            mods: Mods::default(),
        });
    }
    r.rt.frame(DT);
    assert_eq!(r.rt.state.schema.filter.text, "req");
    r.until("the server hit", |s| {
        s.schema.model().contains("obj/logs/requests")
    });
    let searches = r.sent(|q| q.body.contains("positionCaseInsensitive(name"));
    assert_eq!(searches, 1, "one search after the debounce");
    let q = r
        .fake
        .requests()
        .into_iter()
        .find(|q| q.body.contains("positionCaseInsensitive(name"))
        .unwrap();
    assert_eq!(q.param("param_q"), Some("req"));
    let s = &r.rt.state.schema;
    let t = s.cur().unwrap();
    assert!(
        !t.db_loaded("logs"),
        "logs stays unloaded (partially: the hit only)"
    );
    assert!(
        s.model().visible_row("obj/logs/requests").is_some(),
        "the hit shows"
    );
    assert_eq!(r.table_loads("logs"), [0, 0, 0]);
    // Esc clears the filter.
    r.click("schema/filter");
    r.key(Key::Escape, |_| {});
    assert_eq!(r.rt.state.schema.filter.text, "");
    assert!(!r.rt.state.schema.model().is_filtering());
}

#[test]
fn a_finished_create_reloads_the_open_databases_keeping_them_open() {
    let mut r = rig();
    r.expand("db/analytics");
    r.until("analytics", |s| {
        s.schema.model().contains("grp/analytics/tables")
    });
    r.expand("grp/analytics/tables");
    r.rt.frame(DT);
    assert_eq!(r.table_loads("analytics"), [1, 1, 1]);
    let target = r.rt.state.schema.current.clone().unwrap();
    let tab = r.tab;
    let target2 = target.clone();
    r.rt.update(move |s, _| {
        s.query.push_finished(FinishedRun {
            seq: 0,
            tab,
            target: target2,
            target_name: "default".into(),
            database: None,
            sql: "CREATE TABLE analytics.t2 (x UInt8) ENGINE = Memory".into(),
            kind: StatementKind::Create,
            route: Route::Http,
            query_id: None,
            outcome: RunOutcome::Ok,
            error: None,
            result_rows: None,
            read_rows: None,
            read_bytes: None,
            written_rows: None,
            elapsed: Duration::ZERO,
            file: None,
            started: SystemTime::UNIX_EPOCH,
        });
    });
    r.until("the reload", |_| true);
    r.until("the reload landed", |s| {
        s.schema.cur().is_some_and(|t| !t.busy())
    });
    assert_eq!(
        r.table_loads("analytics"),
        [2, 2, 2],
        "the open database reloads"
    );
    assert_eq!(r.table_loads("logs"), [0, 0, 0], "an unloaded one does not");
    let m = r.rt.state.schema.model();
    assert!(m.is_expanded("db/analytics") && m.is_expanded("grp/analytics/tables"));
    // A failed or read-only run does not.
    let target3 = target;
    r.rt.update(move |s, _| {
        let mut run = s.query.finished.back().cloned().unwrap();
        run.target = target3;
        run.kind = StatementKind::Select;
        s.query.push_finished(run);
    });
    r.settle();
    assert_eq!(r.table_loads("analytics"), [2, 2, 2]);
}

#[test]
fn alt_return_inserts_the_name_at_the_caret() {
    let mut r = rig();
    r.expand("db/analytics");
    r.until("analytics", |s| {
        s.schema.model().contains("grp/analytics/tables")
    });
    r.expand("grp/analytics/tables");
    r.rt.frame(DT);
    r.click("obj/analytics/events");
    assert_eq!(
        r.rt.state.schema.model().cursor(),
        Some("obj/analytics/events")
    );
    r.key(Key::Enter, |m| m.alt = true);
    assert_eq!(
        r.editor(),
        "analytics.events",
        "another database: qualified"
    );
    let tab = r.tab;
    r.rt.update(move |s, _| {
        let t = s.query.tab_mut(tab);
        t.set_text("");
        t.database = Some("analytics".into());
    });
    r.rt.frame(DT);
    r.click("obj/analytics/events");
    r.key(Key::Enter, |m| m.alt = true);
    assert_eq!(r.editor(), "events", "the tab's own database: bare");
    r.rt.update(move |s, _| s.query.tab_mut(tab).set_text("SELECT * FROM "));
    r.rt.update(move |s, _| {
        let t = s.query.tab_mut(tab);
        let end = t.edit.text.len();
        t.edit.set_caret(end);
    });
    r.rt.frame(DT);
    r.click(&NodeId::Object("analytics".into(), "my table".into()).id());
    r.key(Key::Enter, |m| m.alt = true);
    assert_eq!(
        r.editor(),
        "SELECT * FROM `my table`",
        "quoted when it needs it"
    );
}

#[test]
fn names_quote_and_qualify() {
    use super::{name_text, qualified_name};
    let obj = NodeId::Object("analytics".into(), "events".into());
    assert_eq!(
        name_text(&obj, Some("default")).as_deref(),
        Some("analytics.events")
    );
    assert_eq!(
        name_text(&obj, Some("analytics")).as_deref(),
        Some("events")
    );
    assert_eq!(name_text(&obj, None).as_deref(), Some("analytics.events"));
    let odd = NodeId::Column("my db".into(), "a.b".into(), "select".into());
    assert_eq!(name_text(&odd, None).as_deref(), Some("`select`"));
    assert_eq!(
        qualified_name(&odd).as_deref(),
        Some("`my db`.`a.b`.`select`")
    );
    assert_eq!(name_text(&NodeId::System, None), None);
}

#[test]
fn the_scene_tree_has_every_group_badge_and_size() {
    let mut s = AppState::default();
    super::scenes::expanded(&mut s);
    let t = s.schema.cur().unwrap();
    let m = &t.tree;
    let label = |id: &str| m.get(id).map(|n| n.label.clone()).unwrap();
    assert_eq!(label("grp/analytics/tables"), "Tables 9");
    assert_eq!(label("grp/analytics/views"), "Views 2");
    assert_eq!(label("grp/analytics/mvs"), "Materialized views 3");
    assert_eq!(label("grp/analytics/dicts"), "Dictionaries 1");
    let events = m.get("obj/analytics/events").unwrap();
    assert_eq!(events.badge, Some("MT"));
    assert_eq!(events.trailing, "382 KiB");
    assert_eq!(m.get("obj/analytics/rmv_daily").unwrap().badge, Some("RMV"));
    assert_eq!(
        m.get("obj/analytics/dict_geo").unwrap().dot,
        Some(super::tree::Dot::Loaded)
    );
    let ts = m.get("col/analytics/events/user_id").unwrap();
    assert_eq!((ts.trailing.as_str(), ts.marker.as_str()), ("UInt64", "PK"));
    assert!(m.get("db/analytics").unwrap().trailing.ends_with("KiB"));
    assert!(
        !m.contains("db/system"),
        "system databases are hidden by default"
    );
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p).round() as usize]
}

/// `schema-50k`: the tree mounts and scrolls 50 000 rows within budget (p95 ≤ 4 ms a frame).
/// `cargo test --profile perf -p wb-app -- --ignored --nocapture schema_50k_scrolls`
#[test]
#[ignore = "benchmark"]
fn schema_50k_scrolls() {
    use std::time::Instant;
    let mut s = AppState::default();
    super::scenes::big(&mut s);
    assert!(s.schema.model().visible_len() > 50_000);
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(DT);
    let (x, y) = rt.find("schema/tree").unwrap();
    let mut frames = Vec::new();
    for f in 2..=400 {
        rt.wheel(x, y, -48.0);
        let t = Instant::now();
        rt.frame(f as f64 / 120.0);
        frames.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let p95 = percentile(&mut frames, 0.95);
    println!(
        "schema 50k: scroll p50 {:.3} p95 {p95:.3} ms",
        percentile(&mut frames, 0.5)
    );
    assert!(p95 <= 4.0, "p95 {p95:.3} ms");
}

/// FU-14: a load that chctl refuses with 497 ACCESS_DENIED and then its update notice shows the
/// 497 in the Schema pane, Details open the inspector on the full exception, and Retry reloads.
#[test]
fn a_refused_load_shows_the_real_error_not_chctls_update_notice() {
    use wb_chctl::fake::{Scenario, scenarios_dir};
    use wb_chctl::{Chctl, FakeChctl};
    use wb_query::chctl::ChctlQueryApi;

    let mut r = rig();
    let sc = Scenario::load(&scenarios_dir().join("schema-error-notice.toml")).unwrap();
    let fake = Arc::new(FakeChctl::new(sc, crate::services::sink(&r.rt.state)));
    let chctl: Arc<dyn Chctl> = fake.clone();
    // From here on every load goes to the Query API on the refusing chctl.
    r.rt.update(move |s, _| {
        let api = Arc::new(ChctlQueryApi::new(
            chctl.clone(),
            "00000000-0000-4000-8000-0000000000aa",
            "00000000-0000-4000-8000-000000000002",
        ));
        s.query.resolver = Arc::new(move |_t| {
            Ok(Resolved {
                transport: api.clone(),
                route: Route::Http,
                wakes: false,
            })
        });
    });
    r.expand("db/logs");
    let failed = |s: &AppState| {
        s.schema.cur().and_then(|t| match t.db_marks.get("logs") {
            Some(super::tree::LoadMark::Failed(e)) => Some(e.clone()),
            _ => None,
        })
    };
    r.until("the logs load to fail", |s| failed(s).is_some());
    let e = failed(&r.rt.state).unwrap();
    assert!(e.message.starts_with("ACCESS_DENIED: "), "{}", e.message);
    assert!(!e.message.contains("new version"), "{}", e.message);
    assert!(
        e.details
            .as_deref()
            .is_some_and(|d| d.contains("Code: 497."))
    );
    let label =
        r.rt.state
            .schema
            .model()
            .get("load/db/logs")
            .map(|n| n.label.clone());
    // FU-18 17: the row's short label; the whole message is in the inspector.
    assert_eq!(label.as_deref(), Some("No access (497)"));
    let calls = fake.calls().len();
    assert!(calls > 0);

    r.click("details");
    assert!(
        r.rt.find("schema/inspector/error").is_some(),
        "no error card"
    );
    let details =
        r.rt.elements()
            .into_iter()
            .find(|el| el.key.as_deref() == Some("schema/inspector/error/details"))
            .and_then(|el| el.text.clone())
            .unwrap_or_default();
    assert!(details.contains("(ACCESS_DENIED)"), "{details}");

    // Let the inspector finish sliding in before clicking inside it.
    for i in 0..60 {
        r.rt.frame(1.0 + i as f64 * DT);
    }
    r.click("schema/inspector/error/retry");
    r.until("the retry to fail again", |s| failed(s).is_some());
    assert!(fake.calls().len() > calls, "Retry ran the load again");
}

/// FU-18 17: in `schema-error`, the failed row's label is short and unclipped inside the side
/// pane, beside Details and Retry.
#[test]
fn the_failed_row_label_is_short_and_fits_the_pane() {
    let mut s = AppState::default();
    super::scenes::error(&mut s);
    let env = rune::Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.poll = Some(crate::shell::poll);
    for i in 0..40 {
        rt.frame(i as f64 * DT);
    }
    let els = rt.elements();
    let label = els
        .iter()
        .find(|e| !e.exiting && e.text.as_deref() == Some("No access (497)"))
        .expect("the short label");
    let pane = els
        .iter()
        .filter(|e| !e.exiting && e.key.as_deref() == Some("schema/tree-keys"))
        .map(|e| e.rect)
        .next()
        .expect("the side pane");
    let (l, p) = (label.rect, pane);
    assert!(
        l[0] >= p[0] && l[0] + l[2] <= p[0] + p[2] + 0.5,
        "{l:?} in {p:?}"
    );
    // Unclipped: what its ancestors leave visible is the whole of it.
    let v = label.visible;
    assert!(
        (v[2] - l[2]).abs() < 0.5 && (v[3] - l[3]).abs() < 0.5,
        "clipped: {v:?} of {l:?}"
    );
    // And not truncated: the text element's own width holds the whole label.
    assert!(!els.iter().any(|e| {
        e.text
            .as_deref()
            .is_some_and(|t| t.starts_with("ACCESS_DENI"))
    }));
}
