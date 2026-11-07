//! `rune::Runtime` and unit tests of the Map tab (WB-036): a target card opens its Service page,
//! the compare chip opens Compare on the pair, an idle Cloud service is never queried (its own
//! `FakeClickHouse` sees nothing, `FakeChctl` only `clickpipe list`), stale facts draw at 40% with
//! "as of", lanes filter, and the Mermaid source is supported and draws.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "a test without its view has already failed"
)]

use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Runtime};
use wb_core::TargetId;
use wb_lineage::infra::{self, InfraEdgeKind, InfraNodeKind, Lane};
use wb_query::fake::FakeClickHouse;
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::transport::{Resolved, Route};

use super::*;
use crate::features::lineage::cards::key_part;

const DT: f64 = 1.0 / 60.0;

fn runtime_on(s: AppState) -> Runtime<AppState> {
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
    runtime_on(s)
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
    rt.frame(DT);
}

fn node_key(t: &TargetId) -> String {
    view::node_key(infra::target_node(&t.key()).as_str())
}

fn active_kind(rt: &Runtime<AppState>) -> &'static str {
    let s = &rt.state;
    let id = s.shell.tabs.active().expect("a tab");
    s.shell.tabs.get(id).expect("its entry").kind
}

#[test]
fn mermaid_is_supported_and_draws() {
    let rt = runtime(scenes::populated);
    let src = mermaid(&rt.state);
    assert!(src.starts_with("flowchart LR"), "{src}");
    assert!(src.contains("subgraph cloud [Cloud]"), "{src}");
    assert!(src.contains("-.->"), "{src}");
    assert!(rune_kit::mermaid::supported(&src), "{src}");
    let style = rune_kit::MarkdownStyle::from_kit(crate::theme::kit());
    assert!(rune_kit::mermaid::render(&src, &style).is_some());
}

#[test]
fn the_fleet_scene_draws_every_kind_of_edge() {
    let rt = runtime(scenes::populated);
    let sh = rt.state.map.shown.clone().expect("a derived map");
    let kinds: Vec<&InfraEdgeKind> = sh.graph.edges.iter().map(|e| &e.kind).collect();
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InfraEdgeKind::ClickPipe { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InfraEdgeKind::Distributed { .. }))
    );
    assert!(kinds.contains(&&InfraEdgeKind::Consumer));
    assert!(kinds.contains(&&InfraEdgeKind::ComparePair));
    assert!(
        sh.graph
            .nodes
            .iter()
            .any(|n| n.kind == InfraNodeKind::UnknownHost)
    );
    for t in [
        scenes::local(),
        scenes::prod_eu(),
        scenes::shard(crate::features::remotes::scenes::SHARD_A),
    ] {
        assert!(rt.find(&node_key(&t)).is_some(), "no card for {t:?}");
    }
    assert!(rt.find("map/lane/remote").is_some());
}

#[test]
fn pressing_prod_eu_opens_its_service_page() {
    let mut rt = runtime(scenes::populated);
    click(&mut rt, &node_key(&scenes::prod_eu()));
    assert_eq!(
        active_kind(&rt),
        crate::features::cloud_services::page::KIND
    );
    let s = &rt.state;
    let id = s.shell.tabs.active().unwrap();
    assert_eq!(
        s.cloud_services.pages.get(&id).map(|p| &p.target),
        Some(&scenes::prod_eu())
    );
}

#[test]
fn pressing_the_compare_chip_opens_compare_with_the_pair() {
    let mut rt = runtime(scenes::populated);
    let sh = rt.state.map.shown.clone().unwrap();
    let e = sh
        .graph
        .edges
        .iter()
        .find(|e| e.kind == InfraEdgeKind::ComparePair)
        .expect("the pair's edge")
        .clone();
    click(&mut rt, &view::edge_key(&e.id.0));
    assert_eq!(active_kind(&rt), crate::features::compare::KIND);
    let d = &rt.state.compare.draft;
    assert_eq!(d.left.as_ref(), Some(&scenes::local()));
    assert_eq!(d.right.as_ref(), Some(&scenes::prod_eu()));
}

#[test]
fn a_clickpipe_chip_fills_the_inspector_with_its_get_command() {
    let mut rt = runtime(scenes::populated);
    let sh = rt.state.map.shown.clone().unwrap();
    let e = sh
        .graph
        .edges
        .iter()
        .find(|e| matches!(e.kind, InfraEdgeKind::ClickPipe { .. }))
        .unwrap()
        .clone();
    click(&mut rt, &view::edge_key(&e.id.0));
    assert_eq!(rt.state.map.selected_edge.as_ref(), Some(&e.id));
    assert!(rt.find("inspector/map/pipe").is_some());
}

#[test]
fn stale_facts_draw_faint_with_an_as_of_label() {
    let rt = runtime(scenes::stale);
    let (_, o) = rt.presented("map/edges-stale").expect("the stale layer");
    assert!((o - view::STALE).abs() < 0.01, "{o}");
    let (_, o) = rt.presented("map/edges").expect("the fresh layer");
    assert!((o - 1.0).abs() < 0.01);
    let b = infra::target_node(&scenes::shard(crate::features::remotes::scenes::SHARD_B).key());
    assert!(
        rt.find(&format!("map/as-of/{}", key_part(b.as_str())))
            .is_some()
    );
    let sh = rt.state.map.shown.clone().unwrap();
    let stale = sh
        .graph
        .edges
        .iter()
        .find(|e| e.stale)
        .expect("a stale edge");
    let (_, o) = rt
        .presented(&view::edge_key(&stale.id.0))
        .expect("its chip");
    assert!((o - view::STALE).abs() < 0.01, "{o}");
    assert!(rt.find("map/warning/pipes-auth").is_some());
}

#[test]
fn hiding_a_lane_drops_its_targets_and_their_edges() {
    let mut rt = runtime(scenes::populated);
    click(&mut rt, "map/filter/lane/remote");
    let sh = rt.state.map.shown.clone().unwrap();
    assert!(!sh.graph.nodes.iter().any(|n| matches!(
        n.kind,
        InfraNodeKind::Target(Lane::Remote) | InfraNodeKind::UnknownHost
    )));
    assert!(
        !sh.graph
            .edges
            .iter()
            .any(|e| matches!(e.kind, InfraEdgeKind::Distributed { .. }))
    );
    click(&mut rt, "map/filter/lane/remote");
    assert!(
        rt.state
            .map
            .shown
            .as_ref()
            .unwrap()
            .graph
            .edges
            .iter()
            .any(|e| matches!(e.kind, InfraEdgeKind::Distributed { .. }))
    );
}

#[test]
fn register_prefills_the_remote_form_with_host_and_port() {
    let mut rt = runtime(scenes::populated);
    // The whole map in view, so the Remote band's cards are on screen.
    rt.state.map.cam.set([0.0, 0.0], 0.35);
    rt.state.map.moved = true;
    rt.frame(DT);
    let id = infra::unknown_node("ch-c.db.example.invalid", 9000);
    click(&mut rt, &format!("map/register/{}", key_part(id.as_str())));
    let f = rt.state.remotes.dialog.as_ref().expect("the form");
    assert_eq!(f.host.text, "ch-c.db.example.invalid");
    assert_eq!(f.native_port.text, "9000");
}

#[test]
fn an_idle_cloud_service_is_never_queried() {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let idle_fake = tokio.block_on(FakeClickHouse::with(Vec::new()));
    let other_fake = tokio.block_on(FakeClickHouse::with(Vec::new()));
    let mut s = AppState::default();
    scenes::populated(&mut s);
    // Fetch for real: nothing primed is fresh, every running target is queried.
    s.map.frozen = false;
    s.map.facts = facts::Facts::default();
    let staging = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == "staging")
        .map(|t| t.id.clone())
        .expect("staging");
    assert_eq!(
        s.inventory.store.get(&staging).map(|t| t.status),
        Some(wb_core::Status::Idle)
    );
    let idle_t = Arc::new(HttpDirect::new(HttpEndpoint::local(idle_fake.port())).unwrap());
    let other_t = Arc::new(HttpDirect::new(HttpEndpoint::local(other_fake.port())).unwrap());
    let idle_id = staging.clone();
    s.query.resolver = Arc::new(move |t| {
        let transport: Arc<dyn wb_query::transport::QueryTransport> = if t.id == idle_id {
            idle_t.clone()
        } else {
            other_t.clone()
        };
        Ok(Resolved {
            transport,
            route: Route::Http,
            wakes: false,
        })
    });
    s.services.set_runtime(tokio);
    let mut rt = runtime_on(s);
    for _ in 0..400 {
        rt.frame(DT);
        let done = rt
            .state
            .map
            .facts
            .entries
            .get(&staging)
            .is_some_and(|e| e.fetched_at.is_some() && !e.loading)
            && rt.state.map.facts.inflight() == 0;
        if done {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let e = rt
        .state
        .map
        .facts
        .entries
        .get(&staging)
        .expect("staging's facts");
    assert!(e.pipes.is_some(), "its ClickPipes came from chctl");
    assert!(e.graph.is_none());
    assert!(
        idle_fake.requests().is_empty(),
        "{:?}",
        idle_fake.requests()
    );
    assert!(
        !other_fake.requests().is_empty(),
        "running targets were queried"
    );
    let TargetId::CloudService { id, .. } = &staging else {
        unreachable!()
    };
    let calls = rt.state.services.fake().expect("the fake").calls();
    let about: Vec<&Vec<String>> = calls
        .iter()
        .map(|c| &c.args)
        .filter(|a| a.iter().any(|x| x == id))
        .collect();
    assert!(!about.is_empty());
    assert!(
        about
            .iter()
            .all(|a| a.starts_with(&["cloud".into(), "clickpipe".into(), "list".into()])),
        "{about:?}"
    );
}
