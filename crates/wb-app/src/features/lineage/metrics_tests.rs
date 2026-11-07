//! WB-038 tests: the metric SQL (Cloud reads through `clusterAllReplicas`), the scenes' trees
//! (labels, the danger edge, the legend with logs off, no toast), labels fading below zoom 0.5, the
//! `M` toggle and its persistence, and over `FakeClickHouse` polling that stops while the tab is
//! hidden and a runtime failure that turns a basis off without a toast.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "a test without its view has already failed"
)]

use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_lineage::{EdgeId, MetricBasis};
use wb_query::fake::{FakeClickHouse, cassette::Cassette};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::transport::{Caps, Resolved, Route};

use super::super::{metrics_scenes, metrics_view, scenes};
use super::*;

const DT: f64 = 1.0 / 60.0;

fn runtime_of(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    for _ in 0..30 {
        rt.frame(DT);
    }
    rt
}

fn runtime(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    scene(&mut s);
    runtime_of(s)
}

fn tab_id(rt: &Runtime<AppState>) -> TabId {
    super::super::active(&rt.state).expect("a lineage tab")
}

/// Every label chip's accessible label.
fn chip_labels(rt: &Runtime<AppState>) -> Vec<String> {
    rt.elements()
        .iter()
        .filter(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("lineage/edge-label/"))
        })
        .map(|e| e.label.clone().unwrap_or_default())
        .collect()
}

fn label_of(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    rt.elements()
        .iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k.ends_with(key)))
        .and_then(|e| e.label.clone())
}

#[test]
fn cloud_reads_go_through_cluster_all_replicas_and_local_reads_do_not() {
    for w in Window::ALL {
        for q in sql::all(true, w.minutes()) {
            assert!(
                q.contains("FROM clusterAllReplicas('default', system."),
                "{q}"
            );
            let plain = q
                .replace("clusterAllReplicas('default', system.", "")
                .contains("system.");
            assert!(!plain, "a system table read directly on Cloud: {q}");
        }
        for q in sql::all(false, w.minutes()) {
            assert!(!q.contains("clusterAllReplicas"), "{q}");
            assert!(q.contains("FROM system."), "{q}");
        }
    }
    assert!(sql::parts(false, 5).contains("toIntervalMinute(5)"));
    assert!(sql::views(true, 60).contains("toIntervalMinute(60)"));
    // The probe reads the local node's catalogue on every target.
    assert!(!sql::PROBE_TABLES.contains("clusterAllReplicas"));
}

#[test]
fn reads_are_tagged_read_only_and_carry_log_comment_where_settings_reach() {
    let q = request(sql::parts(false, 15), &Caps::HTTP);
    assert!(q.readonly && q.session.is_none());
    assert!(
        q.wire_sql()
            .starts_with("/* chwb:lineage-metrics */ SELECT database")
    );
    assert_eq!(
        q.settings.get("log_comment").map(String::as_str),
        Some("chwb:lineage-metrics")
    );
    assert!(
        request(sql::kafka(true), &Caps::QUERY_API)
            .settings
            .is_empty()
    );
}

#[test]
fn the_traffic_scene_labels_edges_at_zoom_one() {
    let rt = runtime(metrics_scenes::traffic);
    let labels = chip_labels(&rt);
    assert!(labels.len() >= 10, "{labels:?}");
    let land = label_of(
        &rt,
        &metrics_view::label_key(&EdgeId("t:raw.events_in->t:raw.mv_land:Triggers".into())),
    )
    .expect("the mv_land trigger's label");
    assert!(land.starts_with("333/s"), "{land}");
    assert!(
        rt.find("lineage/metrics/legend").is_some(),
        "the legend shows"
    );
    assert_eq!(tab(&rt).cam.zoom, 1.0);
    assert_eq!(tab(&rt).cam.labels.get(), 1.0);
}

fn tab(rt: &Runtime<AppState>) -> &super::super::LineageTab {
    rt.state.lineage.tabs.get(&tab_id(rt)).expect("its state")
}

#[test]
fn a_failing_mv_draws_in_danger_with_its_count_and_exception_in_the_inspector() {
    let rt = runtime(metrics_scenes::errors);
    let id = tab_id(&rt);
    let e = EdgeId("t:raw.mv_geo->t:mart.events_geo:WritesTo".into());
    let label = label_of(&rt, &metrics_view::label_key(&e)).expect("its label chip");
    assert!(label.starts_with("0/s · 3 err"), "{label}");
    let ov = shown_overlay(&rt.state, id).expect("an overlay");
    let m = &ov.edges[&e];
    assert_eq!((m.errors, m.basis), (3, MetricBasis::ViewsLog));
    assert_eq!(
        metrics_view::edge_style(Some(&ov), &e).map(|s| s.1),
        Some(true)
    );
    // The healthy edge beside it stays in its kind's colour.
    let ok = EdgeId("t:raw.mv_land->t:raw.events:WritesTo".into());
    assert_eq!(
        metrics_view::edge_style(Some(&ov), &ok).map(|s| s.1),
        Some(false)
    );
    // The chip's press put the edge in the inspector, exception and all.
    assert!(rt.find("inspector/lineage/edge").is_some());
    let errors = rt
        .elements()
        .into_iter()
        .find(|x| x.key.as_deref() == Some("inspector/lineage/edge/errors"))
        .and_then(|x| x.text)
        .unwrap_or_default();
    assert_eq!(errors, "3");
    assert!(rt.find("inspector/lineage/edge/exception").is_some());
}

#[test]
fn with_logs_off_every_edge_shows_a_dash_the_legend_says_why_and_nothing_toasts() {
    let rt = runtime(metrics_scenes::logs_off);
    let labels = chip_labels(&rt);
    assert!(!labels.is_empty());
    for l in &labels {
        assert!(l.starts_with("—"), "{l}");
    }
    for chip in ["part_log", "query_views_log", "kafka_consumers", "s3queue"] {
        let k = format!("lineage/metrics/legend/{chip}");
        assert!(rt.find(&k).is_some(), "no {k}");
    }
    assert_eq!(
        label_of(&rt, "lineage/metrics/legend/part_log").as_deref(),
        Some("part_log off")
    );
    assert_eq!(rt.state.toasts.len(), 0);
}

#[test]
fn kafka_edges_rate_from_the_second_sample() {
    let rt = runtime(metrics_scenes::kafka);
    let ov = shown_overlay(&rt.state, tab_id(&rt)).expect("an overlay");
    let (_, m) = ov
        .edges
        .iter()
        .find(|(e, _)| e.0.ends_with("->t:raw.kafka_events:Consumes"))
        .expect("the Consumes edge");
    assert_eq!(m.label(), "12k/s");
}

#[test]
fn labels_fade_below_half_zoom_while_edges_stay() {
    let mut rt = runtime(metrics_scenes::traffic);
    let id = tab_id(&rt);
    {
        let t = rt.state.lineage.tabs.get_mut(&id).unwrap();
        let pan = t.cam.pan;
        t.cam.set(pan, 0.4);
    }
    for _ in 0..30 {
        rt.frame(DT);
    }
    assert_eq!(tab(&rt).cam.labels.get(), 0.0);
    assert!(rt.find("lineage/edges").is_some(), "the edges stay");
    let t = rt.state.lineage.tabs.get_mut(&id).unwrap();
    let pan = t.cam.pan;
    t.cam.set(pan, 0.5);
    assert_eq!(t.cam.labels.get(), 1.0);
}

#[test]
fn m_toggles_metrics_and_the_tab_remembers() {
    let mut rt = runtime(scenes::seed);
    let id = tab_id(&rt);
    assert!(!is_on(&rt.state, id), "off by default");
    assert!(rt.find("lineage/metrics/legend").is_none());
    rt.key(KeyEvent {
        key: Key::Text("m".into()),
        mods: Mods::default(),
    });
    for _ in 0..5 {
        rt.frame(DT);
    }
    assert!(is_on(&rt.state, id));
    assert!(rt.find("lineage/metrics/legend").is_some());
    let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
    assert!(
        keys.iter().any(|k| k.contains("lineage/metrics/window")),
        "no window select in {:?}",
        keys.iter()
            .filter(|k| k.contains("metrics"))
            .collect::<Vec<_>>()
    );
    set_window(&mut rt.state, id, Window::H1);
    let spec = crate::feature::tab_spec(super::super::KIND).unwrap();
    let saved = (spec.save)(&rt.state, id).unwrap();
    let mut s = AppState::default();
    let fresh = s.shell.tabs.open(super::super::KIND);
    assert!((spec.restore)(&mut s, fresh, &saved));
    let t = s.lineage_metrics.tab(fresh).unwrap();
    assert!(t.on);
    assert_eq!(t.window, Window::H1);
}

/// A `JSONCompactEachRowWithNamesAndTypes` answer to SQL matching `re`.
fn cassette(case: &str, re: &str, body: &str) -> serde_json::Value {
    serde_json::json!({
        "server_version": "handwritten",
        "case": case,
        "request": { "sql_regex": re },
        "response": {
            "status": 200,
            "headers": [["X-ClickHouse-Format", "JSONCompactEachRowWithNamesAndTypes"],
                        ["Content-Type", "text/plain; charset=UTF-8"]],
            "chunks": [{ "delay_ms": 0, "body": body }]
        }
    })
}

fn http_error(case: &str, re: &str, code: u32, name: &str) -> serde_json::Value {
    serde_json::json!({
        "server_version": "handwritten",
        "case": case,
        "request": { "sql_regex": re },
        "response": {
            "status": 404,
            "headers": [["X-ClickHouse-Exception-Code", code.to_string()],
                        ["Content-Type", "text/plain; charset=UTF-8"]],
            "chunks": [{ "delay_ms": 0,
                         "body": format!("Code: {code}. DB::Exception: Not enough privileges. ({name}) (version 26.9.1.1312 (official build))\n") }]
        }
    })
}

struct Rig {
    rt: Runtime<AppState>,
    fake: FakeClickHouse,
    _tokio: tokio::runtime::Runtime,
}

/// The seed on m0-demo's local server with metrics on, every query going to a `FakeClickHouse`
/// whose probe finds part_log and query_views_log, and where query_views_log reads are denied.
fn rig() -> Rig {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let empty = "[\"database\"]\n[\"String\"]\n";
    let c: Vec<Cassette> = serde_json::from_value(serde_json::json!([
        cassette(
            "probe-tables",
            r"(?s)^/\* chwb:lineage-metrics \*/ SELECT name FROM system\.tables",
            "[\"name\"]\n[\"String\"]\n[\"part_log\"]\n[\"query_views_log\"]\n"
        ),
        cassette(
            "probe-setting",
            r"(?s)^/\* chwb:lineage-metrics \*/ SELECT value FROM system\.settings",
            "[\"value\"]\n[\"String\"]\n[\"1\"]\n"
        ),
        http_error(
            "views-denied",
            r"(?s)^/\* chwb:lineage-metrics \*/ .*FROM system\.query_views_log",
            497,
            "ACCESS_DENIED"
        ),
        cassette("any", r"(?s)^/\* chwb:lineage-metrics \*/ ", empty),
    ]))
    .unwrap();
    let fake = tokio.block_on(FakeClickHouse::with(c));
    let http = Arc::new(HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap());
    let mut s = AppState::default();
    let id = scenes::seed_tab(&mut s);
    s.lineage.source = Arc::new(|_, _| {
        Arc::new(super::super::source::FixtureLineageSource::named(
            "seed-26.9.json",
        ))
    });
    s.query.resolver = Arc::new(move |_t| {
        Ok(Resolved {
            transport: http.clone(),
            route: Route::Http,
            wakes: false,
        })
    });
    s.lineage_metrics.exec = Some(tokio.handle().clone());
    metrics_scenes::turn_on(&mut s, id);
    Rig {
        rt: runtime_of(s),
        fake,
        _tokio: tokio,
    }
}

impl Rig {
    fn count(&self, needle: &str) -> usize {
        self.fake
            .requests()
            .iter()
            .filter(|r| r.body.contains(needle))
            .count()
    }

    /// `secs` virtual seconds in 0.1 s frames, with real time for the workers.
    fn run(&mut self, secs: f64) {
        for _ in 0..(secs * 10.0) as usize {
            self.rt.frame(0.1);
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(50));
        self.rt.frame(0.0);
    }
}

#[test]
fn polling_stops_while_the_tab_is_hidden_and_resumes_on_show() {
    let mut r = rig();
    r.run(40.0);
    assert_eq!(r.count("FROM system.tables"), 1, "one probe per session");
    let shown = r.count("FROM system.view_refreshes");
    assert!((2..=4).contains(&shown), "{shown} reads in 40 s at 15 s");
    // Another tab in front: no reads.
    crate::features::query::new_tab(&mut r.rt.state);
    r.rt.frame(DT);
    std::thread::sleep(Duration::from_millis(50));
    let hidden_from = r.count("FROM system.view_refreshes");
    r.run(40.0);
    assert_eq!(r.count("FROM system.view_refreshes"), hidden_from);
    // Back in front: it reads again, without probing again.
    let id = *r.rt.state.lineage.tabs.keys().next().unwrap();
    r.rt.state.shell.tabs.activate(id);
    r.run(1.0);
    assert!(r.count("FROM system.view_refreshes") > hidden_from);
    assert_eq!(r.count("FROM system.tables"), 1);
}

#[test]
fn a_denied_log_turns_its_basis_off_for_the_session_without_a_toast() {
    let mut r = rig();
    r.run(35.0);
    assert_eq!(
        r.count("FROM system.query_views_log"),
        1,
        "not read again after it failed"
    );
    let t = scenes::local();
    let tm = r.rt.state.lineage_metrics.targets.get(&t).unwrap();
    assert!(tm.failed.contains_key("query_views_log"));
    let latest = tm.latest.clone().unwrap();
    assert!(latest.available.part_log && !latest.available.query_views_log);
    assert_eq!(r.rt.state.toasts.len(), 0);
    let logged =
        r.rt.state
            .commandlog
            .log
            .records()
            .into_iter()
            .filter(|c| {
                c.label
                    .as_deref()
                    .is_some_and(|l| l.contains("query_views_log"))
            })
            .count();
    assert_eq!(logged, 1, "one command log record");
    // Its edges show — and the legend says so.
    let ov = shown_overlay(&r.rt.state, tab_id(&r.rt)).unwrap();
    let e = &ov.edges[&EdgeId("t:raw.events_in->t:raw.mv_geo:Triggers".into())];
    assert_eq!(e.label(), "—");
    assert_eq!(
        label_of(&r.rt, "lineage/metrics/legend/query_views_log").as_deref(),
        Some("query_views_log off")
    );
}
