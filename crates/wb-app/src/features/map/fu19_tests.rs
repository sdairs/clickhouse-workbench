//! FU-19's Map checks: the ClickPipes auth chip follows the real auth state and a failed pipe list
//! draws no live pipe edge (item 2), map and lineage word pipe states alike (item 5), no two edge
//! chips overlap in `map-stale` (item 13), and the Mermaid fallback names every target (item 12).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "a test without its view has already failed"
)]

use rune::{Env, Runtime};
use wb_lineage::infra::InfraEdgeKind;
use wb_lineage::{NodeKind, NodeState};

use super::*;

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

fn pipe_edges(rt: &Runtime<AppState>) -> Vec<wb_lineage::infra::InfraEdge> {
    rt.state
        .map
        .shown
        .as_ref()
        .expect("shown")
        .graph
        .edges
        .iter()
        .filter(|e| matches!(e.kind, InfraEdgeKind::ClickPipe { .. }))
        .cloned()
        .collect()
}

/// Item 2, signed in read/write (`map-fleet`'s API key): prod-eu's `clickpipe list` failing
/// (exit 4) shows no sign-in chip, and its pipe edges are stale, none live.
#[test]
fn signed_in_with_a_failed_pipe_list_has_no_sign_in_chip_and_no_live_pipe_edge() {
    let mut s = AppState::default();
    scenes::populated(&mut s);
    let e = s.map.facts.entries.get_mut(&scenes::prod_eu()).unwrap();
    e.pipes_need_sign_in = true;
    s.map.facts.generation += 1;
    let rt = runtime_on(s);
    assert_eq!(
        crate::features::lineage::pipes_auth::current(&rt.state),
        None,
        "the toolbar says read/write"
    );
    assert!(rt.find("map/warning/pipes-auth").is_none());
    let pipes = pipe_edges(&rt);
    assert!(!pipes.is_empty());
    assert!(pipes.iter().all(|e| e.stale), "{pipes:?}");
    assert!(
        pipes
            .iter()
            .all(|e| e.label.as_deref().is_some_and(|l| l.ends_with(" · stale")))
    );
}

/// Item 2 on `map-stale` (OAuth, read-only): the chip asks for an API key, not a sign-in, and
/// prod-eu's old pipe edges are drawn stale.
#[test]
fn map_stale_under_oauth_asks_for_an_api_key_and_draws_pipes_stale() {
    let rt = runtime(scenes::stale);
    let chip = rt
        .elements()
        .iter()
        .find(|e| e.key.as_deref() == Some("map/warning/pipes-auth"))
        .and_then(|e| e.label.clone());
    assert_eq!(chip.as_deref(), Some("ClickPipes need an API key"));
    let pipes = pipe_edges(&rt);
    assert!(!pipes.is_empty() && pipes.iter().all(|e| e.stale));
}

/// Item 5: one lowercase pipe vocabulary in the map's edge labels and lineage's cards, for the
/// same fixture pipes (logs-s3 is stopped in both).
#[test]
fn map_and_lineage_word_pipe_states_alike() {
    let rt = runtime(scenes::populated);
    let labels: Vec<String> = pipe_edges(&rt)
        .iter()
        .filter_map(|e| e.label.clone())
        .collect();
    assert!(
        labels.contains(&"orders-kafka · running".to_owned()),
        "{labels:?}"
    );
    assert!(
        labels.contains(&"logs-s3 · stopped".to_owned()),
        "{labels:?}"
    );
    let g = scenes::graph("clickpipes-cloud.json").expect("the lineage fixture");
    let by_name = |name: &str| {
        g.nodes
            .iter()
            .find(|n| n.kind == NodeKind::ClickPipe && n.label == name)
            .unwrap_or_else(|| panic!("{name}"))
    };
    let logs = by_name("logs-s3");
    assert_eq!(logs.state, NodeState::Paused);
    assert_eq!(
        crate::features::lineage::cards::badge(logs).map(|b| b.0),
        Some("stopped")
    );
    assert!(
        crate::features::lineage::cards::subtitle(by_name("events-kafka")).ends_with("running")
    );
    for (raw, word) in [
        ("Running", "running"),
        ("Paused", "paused"),
        ("Stopped", "stopped"),
        ("Failed", "failed"),
    ] {
        assert_eq!(wb_lineage::pipe_state_word(raw), word);
    }
}

/// Item 13 on `map-stale` at 1280×800: no two edge chips overlap (the stale `remote()` chip no
/// longer sits on the Distributed ones).
#[test]
fn map_stale_edge_chips_do_not_overlap() {
    let rt = runtime(scenes::stale);
    let sh = rt.state.map.shown.clone().unwrap();
    let rects: Vec<(String, [f32; 4])> = sh
        .graph
        .edges
        .iter()
        .filter(|e| e.label.is_some())
        .filter_map(|e| {
            let k = view::edge_key(&e.id.0);
            rt.presented(&k).map(|(r, _)| (k, r))
        })
        .collect();
    assert!(rects.len() >= 8, "{}", rects.len());
    for (i, (ka, a)) in rects.iter().enumerate() {
        for (kb, b) in &rects[i + 1..] {
            let over = a[0] < b[0] + b[2] - 0.5
                && b[0] < a[0] + a[2] - 0.5
                && a[1] < b[1] + b[3] - 0.5
                && b[1] < a[1] + a[3] - 0.5;
            assert!(!over, "{ka} {a:?} overlaps {kb} {b:?}");
        }
    }
}

/// Item 12: the fleet's Mermaid names every shown target in its lane, Postgres suffixed.
#[test]
fn the_fleet_mermaid_has_every_target_and_suffixes_postgres() {
    let rt = runtime(scenes::mermaid);
    let src = mermaid(&rt.state);
    for t in facts::shown_targets(&rt.state) {
        let label = if t.kind == wb_core::Engine::Postgres {
            format!("{} (PG)", t.display_name)
        } else {
            t.display_name.clone()
        };
        assert!(src.contains(&format!("[\"{label}\"]")), "{label}: {src}");
    }
    for lane in ["subgraph local", "subgraph cloud", "subgraph remote"] {
        assert!(src.contains(lane), "{lane}");
    }
}
