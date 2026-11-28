//! `rune::Runtime` and unit tests of the Lineage tab (WB-035): the camera stays live-only, the
//! selection lights the path, `/` search, the database filter, ⌘0 and the fetch cache.
//! The `clickpipe list` exit-4 scenario is in `source_tests.rs`.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "a test without its view has already failed"
)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use rune::{Env, Key, KeyEvent, MagnifyEvent, Mods, Runtime, WheelEvent};

use super::source::{Fetched, FixtureLineageSource, LineageError, LineageSource};
use super::*;

const DT: f64 = 1.0 / 60.0;

fn runtime(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    scene(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..30 {
        rt.frame(DT);
    }
}

fn tab_id(rt: &Runtime<AppState>) -> TabId {
    active(&rt.state).expect("a lineage tab is active")
}

fn tab(rt: &Runtime<AppState>) -> &LineageTab {
    rt.state.lineage.tabs.get(&tab_id(rt)).expect("its state")
}

fn ids(names: &[&str]) -> BTreeSet<NodeId> {
    names.iter().map(|n| NodeId(format!("t:{n}"))).collect()
}

fn lit(rt: &Runtime<AppState>) -> Option<BTreeSet<NodeId>> {
    tab(rt).lit.as_ref().map(|l| l.nodes.clone())
}

fn opacity(rt: &Runtime<AppState>, node: &str) -> f32 {
    rt.presented(&cards::key(node))
        .unwrap_or_else(|| panic!("no card {node}"))
        .1
}

fn press(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn key(rt: &mut Runtime<AppState>, k: Key, f: impl FnOnce(&mut Mods)) {
    let mut mods = Mods::default();
    f(&mut mods);
    rt.key(KeyEvent { key: k, mods });
    settle(rt);
}

fn text(t: &str) -> Key {
    Key::Text(t.to_owned())
}

#[test]
fn the_seed_renders_every_node_as_a_card() {
    let rt = runtime(scenes::seed);
    let sh = tab(&rt).shown.clone().expect("shown");
    assert!(sh.graph.nodes.len() > 10);
    for n in &sh.graph.nodes {
        assert!(rt.find(&cards::key(n.id.as_str())).is_some(), "{}", n.id);
    }
    for k in [
        "lineage/canvas",
        "lineage/world",
        "lineage/edges",
        "lineage/edges-lit",
    ] {
        assert!(rt.find(k).is_some(), "{k}");
    }
}

#[test]
fn wheel_pinch_and_drag_move_the_camera_without_a_commit() {
    let mut rt = runtime(scenes::seed);
    rt.check_live_only(false);
    let (cx, cy) = rt.find("lineage/canvas").expect("canvas");
    // A background point: below the fitted graph, inside the canvas.
    let (bx, by) = (cx, cy + 300.0);
    let node_seg = rune::path_segment("lineage/node/");
    let node_seg: &str = &node_seg;
    assert!(
        rt.element_at(bx, by)
            .is_none_or(|p| !p.path().contains(node_seg)),
        "the background point is off every card"
    );
    let (commits, live) = (rt.stats.commits, rt.live_only_events());
    let cam = |rt: &Runtime<AppState>| (tab(rt).cam.pan, tab(rt).cam.zoom);
    let before = cam(&rt);

    rt.wheel_event(WheelEvent::new(0.0, 40.0).at(bx, by));
    rt.frame(DT);
    let panned = cam(&rt);
    assert_ne!(panned.0, before.0, "the wheel pans");

    rt.magnify_event(MagnifyEvent::new(0.2).at(bx, by));
    rt.frame(DT);
    let zoomed = cam(&rt);
    assert!(zoomed.1 > panned.1, "a pinch zooms in");

    let cmd = Mods {
        cmd: true,
        ..Mods::default()
    };
    rt.wheel_event(WheelEvent::new(0.0, 30.0).at(bx, by).mods(cmd));
    rt.frame(DT);
    assert!(cam(&rt).1 < zoomed.1, "⌘ + wheel zooms");

    let at = cam(&rt).0;
    rt.pointer_down(bx, by);
    for i in 1..=6 {
        rt.pointer_move(bx + 10.0 * i as f32, by + 5.0 * i as f32);
        rt.frame(DT);
    }
    rt.pointer_up(bx + 60.0, by + 30.0);
    rt.frame(DT);
    assert_ne!(cam(&rt).0, at, "a background drag pans");

    assert!(
        rt.live_only_events() > live,
        "live-only events did not rise"
    );
    assert_eq!(rt.stats.commits, commits, "a camera move committed");
    assert!(tab(&rt).moved);
}

#[test]
fn pressing_mv_geo_lights_its_path_and_escape_clears() {
    let mut rt = runtime(scenes::seed);
    assert_eq!(lit(&rt), None);
    press(&mut rt, "lineage/node/t:raw.mv_geo");
    assert_eq!(tab(&rt).selected, Some(NodeId("t:raw.mv_geo".into())));
    let got = lit(&rt).expect("a lit set");
    let want = ids(&[
        "raw.mv_geo",
        "raw.events_in",
        "raw.dict_geo",
        "raw.geo",
        "mart.events_geo",
    ]);
    assert!(want.is_subset(&got), "{got:?}");
    for n in &got {
        assert_eq!(opacity(&rt, n.as_str()), 1.0, "{n} is lit");
    }
    for far in ["t:mart.daily", "t:raw.logs", "t:raw.pg_users"] {
        assert!(!got.contains(&NodeId(far.into())), "{far} is lit");
        assert!(
            (opacity(&rt, far) - cards::DIM).abs() < 0.01,
            "{far} not dimmed"
        );
    }
    assert!(matches!(
        &rt.state.shell.selection,
        Selection::Item { feature, .. } if *feature == KIND
    ));
    key(&mut rt, Key::Escape, |_| {});
    assert_eq!(tab(&rt).selected, None);
    assert_eq!(lit(&rt), None);
    assert_eq!(opacity(&rt, "t:raw.logs"), 1.0);
}

#[test]
fn arrows_step_to_neighbours() {
    let mut rt = runtime(scenes::selected);
    key(&mut rt, Key::Right, |_| {});
    assert_eq!(tab(&rt).selected, Some(NodeId("t:mart.events_geo".into())));
    key(&mut rt, Key::Left, |_| {});
    let up = tab(&rt).selected.clone().expect("a selection");
    let g = tab(&rt).shown.clone().expect("shown").graph.clone();
    assert!(
        g.edges
            .iter()
            .any(|e| e.from == up && e.to.as_str() == "t:mart.events_geo"),
        "{up} does not feed events_geo"
    );
}

#[test]
fn slash_geo_lights_four_and_enter_centres_the_next() {
    let mut rt = runtime(scenes::seed);
    key(&mut rt, text("/"), |_| {});
    assert!(
        rt.find("lineage/search").is_some(),
        "the search field opened"
    );
    for c in ["g", "e", "o"] {
        key(&mut rt, text(c), |_| {});
    }
    let got = lit(&rt).expect("a lit set");
    assert_eq!(
        got,
        ids(&["raw.geo", "raw.dict_geo", "raw.mv_geo", "mart.events_geo"])
    );
    let pan0 = tab(&rt).cam.pan;
    key(&mut rt, Key::Enter, |_| {});
    let first = tab(&rt).search.as_ref().and_then(|s| s.at);
    assert_eq!(first, Some(0));
    let pan1 = tab(&rt).cam.pan;
    assert_ne!(pan0, pan1, "Enter moved the camera");
    // The match is now at the viewport's centre.
    let m = tab(&rt).search.as_ref().unwrap().matches[0].clone();
    let (x, y) = rt.find(&cards::key(m.as_str())).expect("its card");
    let (cx, cy) = rt.find("lineage/canvas").expect("canvas");
    assert!(
        (x - cx).abs() < 2.0 && (y - cy).abs() < 2.0,
        "{x},{y} vs {cx},{cy}"
    );
    key(&mut rt, Key::Enter, |_| {});
    assert_eq!(tab(&rt).search.as_ref().and_then(|s| s.at), Some(1));
    assert_ne!(tab(&rt).cam.pan, pan1);
    key(&mut rt, Key::Enter, |m| m.shift = true);
    assert_eq!(tab(&rt).search.as_ref().and_then(|s| s.at), Some(0));
    key(&mut rt, Key::Escape, |_| {});
    assert!(tab(&rt).search.is_none());
    assert_eq!(lit(&rt), None);
}

#[test]
fn search_escape_restores_the_selections_dimming() {
    let mut rt = runtime(scenes::selected);
    let before = lit(&rt);
    key(&mut rt, text("/"), |_| {});
    key(&mut rt, text("l"), |_| {});
    assert_ne!(lit(&rt), before);
    key(&mut rt, Key::Escape, |_| {});
    assert_eq!(lit(&rt), before);
}

#[test]
fn the_mart_chip_leaves_mart_nodes_and_one_hop_context() {
    let mut rt = runtime(scenes::seed);
    let full = tab(&rt).shown.clone().expect("shown").graph.clone();
    press(&mut rt, "lineage/db/mart");
    let sh = tab(&rt).shown.clone().expect("shown");
    assert_eq!(sh.database.as_deref(), Some("mart"));
    let mart: BTreeSet<NodeId> = full
        .nodes
        .iter()
        .filter(|n| n.database.as_deref() == Some("mart"))
        .map(|n| n.id.clone())
        .collect();
    let mut hop = BTreeSet::new();
    for e in &full.edges {
        if mart.contains(&e.from) && !mart.contains(&e.to) {
            hop.insert(e.to.clone());
        }
        if mart.contains(&e.to) && !mart.contains(&e.from) {
            hop.insert(e.from.clone());
        }
    }
    assert!(!hop.is_empty(), "the seed's mart has inbound edges");
    assert_eq!(sh.context, hop);
    let shown: BTreeSet<NodeId> = sh.graph.nodes.iter().map(|n| n.id.clone()).collect();
    let want: BTreeSet<NodeId> = mart.union(&hop).cloned().collect();
    assert_eq!(shown, want);
    // The tree: mart cards opaque (missing ones faint as always), context cards faint, nothing
    // else drawn.
    for n in &full.nodes {
        let k = cards::key(n.id.as_str());
        if mart.contains(&n.id) {
            let o = rt.presented(&k).map(|p| p.1).expect("a mart card");
            if n.kind == wb_lineage::NodeKind::Missing {
                assert!(o < 1.0, "{k} missing card is not faint");
            } else {
                assert_eq!(o, 1.0, "{k}");
            }
        } else if hop.contains(&n.id) {
            let o = rt.presented(&k).map(|p| p.1).expect("a context card");
            assert!(o < 1.0, "{k} context card is not faint");
        } else {
            assert!(rt.find(&k).is_none(), "{k} drawn under the mart filter");
        }
    }
    press(&mut rt, "lineage/db/all");
    assert_eq!(
        tab(&rt).shown.as_ref().unwrap().graph.nodes.len(),
        full.nodes.len()
    );
}

fn world_fits(rt: &Runtime<AppState>) -> bool {
    let (w, _) = rt.presented("lineage/world").expect("world");
    let (c, _) = rt.presented("lineage/canvas").expect("canvas");
    let eps = 1.0;
    w[0] >= c[0] - eps
        && w[1] >= c[1] - eps
        && w[0] + w[2] <= c[0] + c[2] + eps
        && w[1] + w[3] <= c[1] + c[3] + eps
        && (w[2] >= 0.94 * c[2] || w[3] >= 0.94 * c[3] || tab(rt).cam.zoom == canvas::FIT_MAX)
}

#[test]
fn cmd_0_fits_the_world_into_the_viewport() {
    let mut rt = runtime(scenes::seed);
    // The first show opens readable, at the chips' zoom or more, panned rather than shrunk
    // (FU-19); ⌘0 still fits the whole world.
    crate::features::lineage::metrics::tests::assert_readable_fit(&rt);
    key(&mut rt, text("0"), |m| m.cmd = true);
    assert!(world_fits(&rt), "⌘0 fits");
    for _ in 0..4 {
        key(&mut rt, text("="), |m| m.cmd = true);
    }
    rt.wheel_event(WheelEvent::new(120.0, 200.0).at(300.0, 300.0));
    settle(&mut rt);
    assert!(!world_fits(&rt), "zoomed in, the world overflows");
    key(&mut rt, text("0"), |m| m.cmd = true);
    assert!(world_fits(&rt), "⌘0 fits again");
    assert!(!tab(&rt).moved);
}

#[test]
fn a_graph_too_big_to_fit_opens_readable_and_centred_on_content() {
    let rt = runtime(scenes::large);
    let t = tab(&rt);
    assert!(t.cam.zoom >= canvas::FIT_MIN, "{}", t.cam.zoom);
    let seen = canvas::visible(t);
    let sh = t.shown.as_ref().unwrap();
    let centres: Vec<[f32; 2]> = sh
        .layout
        .nodes
        .iter()
        .map(|b| {
            [
                sh.offset[0] + b.rect[0] + b.rect[2] / 2.0,
                sh.offset[1] + b.rect[1] + b.rect[3] / 2.0,
            ]
        })
        .collect();
    let on = |q: &[f32; 2]| {
        q[0] >= seen[0] && q[1] >= seen[1] && q[0] <= seen[0] + seen[2] && q[1] <= seen[1] + seen[3]
    };
    let n = centres.iter().filter(|q| on(q)).count();
    assert!(n >= 12, "a populated first view: {n} cards");
    // Centred on content: cards on both sides of the view's centre, on each axis.
    let mid = [seen[0] + seen[2] / 2.0, seen[1] + seen[3] / 2.0];
    for axis in 0..2 {
        assert!(
            centres
                .iter()
                .filter(|q| on(q))
                .any(|q| q[axis] < mid[axis])
        );
        assert!(
            centres
                .iter()
                .filter(|q| on(q))
                .any(|q| q[axis] > mid[axis])
        );
    }
}

/// A fixture source that counts its fetches.
struct Counting {
    inner: FixtureLineageSource,
    n: Arc<AtomicUsize>,
}

#[async_trait]
impl LineageSource for Counting {
    async fn fetch(&self, t: &TargetId) -> Result<Fetched, LineageError> {
        self.n.fetch_add(1, Ordering::SeqCst);
        self.inner.fetch(t).await
    }
}

fn wait_landed(rt: &mut Runtime<AppState>, t: &TargetId) {
    for _ in 0..400 {
        rt.frame(DT);
        if rt
            .state
            .lineage
            .cache
            .get(t)
            .is_some_and(|c| !c.loading && c.data.is_some())
        {
            settle(rt);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the fetch never landed");
}

#[test]
fn a_fresh_cache_is_reused_and_refresh_refetches() {
    let n = Arc::new(AtomicUsize::new(0));
    let mut s = AppState::default();
    if let Err(e) = crate::services::prime(&mut s, "m0-demo.toml", "/home/user/acme") {
        panic!("{e}");
    }
    let counter = n.clone();
    s.lineage.source = Arc::new(move |_, _| {
        Arc::new(Counting {
            inner: FixtureLineageSource::named("seed-26.9.json"),
            n: counter.clone(),
        }) as Arc<dyn LineageSource>
    });
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    let t = scenes::local();
    let target = t.clone();
    rt.update(move |s, _| {
        open_at(s, target, None, None);
    });
    wait_landed(&mut rt, &t);
    assert_eq!(n.load(Ordering::SeqCst), 1);
    assert!(tab(&rt).shown.is_some());

    // Close the tab and open it again inside 60 s: the cache serves it.
    let id = tab_id(&rt);
    rt.update(move |s, _| {
        s.shell.tabs.close(id);
        s.shell.sync();
    });
    settle(&mut rt);
    assert!(active(&rt.state).is_none());
    let target = t.clone();
    rt.update(move |s, _| {
        open_at(s, target, None, None);
    });
    settle(&mut rt);
    assert_eq!(n.load(Ordering::SeqCst), 1, "a fresh cache refetched");
    assert!(tab(&rt).shown.is_some(), "the cached graph shows at once");

    // ⟳ refetches.
    press(&mut rt, "lineage/refresh");
    wait_landed(&mut rt, &t);
    assert_eq!(n.load(Ordering::SeqCst), 2);

    // A stale mark refetches while the tab shows.
    let target = t.clone();
    rt.update(move |s, _| mark_stale(s, &target));
    wait_landed(&mut rt, &t);
    assert_eq!(n.load(Ordering::SeqCst), 3);
}

#[test]
fn every_lineage_scene_builds() {
    for (name, scene) in crate::scenes::SCENES
        .iter()
        .filter(|(n, _)| n.starts_with("lineage-"))
    {
        let rt = runtime(*scene);
        assert!(
            rt.find(&format!("lineage/tab/{}", tab_id(&rt).key()))
                .is_some(),
            "{name}"
        );
    }
}

#[test]
fn the_large_scene_builds_cards() {
    let rt = runtime(scenes::large);
    let sh = tab(&rt).shown.clone().expect("shown");
    assert_eq!(sh.graph.nodes.len(), 2_000);
    let built = rt
        .elements()
        .iter()
        .filter(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("lineage/node/"))
        })
        .count();
    assert!(built > 0 && built <= sh.graph.nodes.len(), "{built}");
}

#[test]
fn a_late_database_is_behind_more_and_filters() {
    let mut rt = runtime(scenes::large);
    // FU-19: the first five databases are chips; db19 is in the "+15 more" menu.
    assert!(rt.find("lineage/db/db04").is_some());
    assert!(rt.find("lineage/db/db19").is_none(), "db19 has no chip");
    press(&mut rt, "lineage/db/more/box");
    for _ in 0..10 {
        rt.frame(DT);
    }
    let more_seg = rune::path_segment("lineage/db/more-content");
    let more_seg: &str = &more_seg;
    let option = rt
        .elements()
        .iter()
        .find(|e| !e.exiting && e.path.contains(more_seg) && e.text.as_deref() == Some("db05"))
        .map(|e| e.rect)
        .unwrap_or_else(|| {
            let more: Vec<_> = rt
                .elements()
                .iter()
                .filter(|e| e.path.contains("more"))
                .map(|e| (e.path.clone(), e.text.clone(), tab(&rt).more_open))
                .collect();
            panic!("db05 in the More menu: {more:?}")
        });
    let (x, y) = (option[0] + option[2] / 2.0, option[1] + option[3] / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..4 {
        rt.frame(DT);
    }
    let sh = tab(&rt).shown.clone().expect("shown");
    assert_eq!(sh.database.as_deref(), Some("db05"));
    assert!(
        sh.graph
            .nodes
            .iter()
            .filter(|n| !sh.context.contains(&n.id))
            .all(|n| n.database.as_deref() == Some("db05")),
        "only db05 nodes outside the one-hop context"
    );
}

#[test]
fn the_inspector_names_edges_and_boxes_the_whole_ddl() {
    let rt = runtime(scenes::selected);
    let els = rt.elements();
    let edges: Vec<_> = els
        .iter()
        .filter(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("inspector/lineage/edge/"))
        })
        .collect();
    assert!(!edges.is_empty(), "mv_geo has edges");
    for e in &edges {
        let l = e.label.as_deref().expect("an edge label");
        assert!(!l.contains("t:"), "raw node id in {l}");
        assert!(l.contains("raw.") || l.contains("mart."), "{l}");
    }
    let rect = |k: &str| rt.presented(k).unwrap_or_else(|| panic!("no {k}")).0;
    let (b, t) = (
        rect("inspector/lineage/ddl/box"),
        rect("inspector/lineage/ddl/text"),
    );
    assert!(
        t[1] >= b[1] && t[1] + t[3] <= b[1] + b[3],
        "{t:?} outside {b:?}"
    );
}

#[test]
fn a_badged_card_is_wider_than_the_same_card_without_its_badge() {
    let rt = runtime(scenes::seed);
    let sh = tab(&rt).shown.clone().expect("shown");
    for name in ["mv_orphan", "rmv_s3"] {
        let n = sh
            .graph
            .nodes
            .iter()
            .find(|n| n.name == name)
            .expect(name)
            .clone();
        assert!(cards::badge(&n).is_some(), "{name}");
        let mut plain = n.clone();
        plain.state = wb_lineage::NodeState::Ok;
        plain.flags.missing_target = false;
        assert!(cards::badge(&plain).is_none(), "{name}");
        let (w, w0) = (cards::size(&n)[0], cards::size(&plain)[0]);
        assert!(w > w0, "{name}: {w} <= {w0}");
        assert!((cards::MIN_W..=cards::MAX_W).contains(&w), "{name}: {w}");
    }
}

#[test]
fn build_lineage_staged_item_captures_neighbors_and_clickpipes_and_button_renders() {
    let rt = runtime(scenes::selected);
    let id = tab_id(&rt);
    assert!(
        rt.find("lineage/send-to-agent").is_some(),
        "lineage/send-to-agent button missing when a node is selected"
    );

    let item = inspector::build_lineage_staged_item(&rt.state, id).expect("staged lineage item");
    let wb_bridge::StagedItem::Lineage {
        ref target,
        ref focus_node,
        ref upstream,
        ref downstream,
        ..
    } = item
    else {
        panic!("expected StagedItem::Lineage, got {item:?}");
    };
    assert_eq!(target, "default");
    assert_eq!(focus_node, "raw.mv_geo");
    assert!(
        upstream.iter().any(|u| u.contains("raw.events_in")),
        "{upstream:?}"
    );
    assert!(
        downstream.iter().any(|d| d.contains("mart.events_geo")),
        "{downstream:?}"
    );
    let md = wb_bridge::staged_context::render_markdown(&item);
    assert!(md.contains("# Lineage: `raw.mv_geo`"), "{md}");
    assert!(md.contains("raw.events_in"), "{md}");
    assert!(md.contains("mart.events_geo"), "{md}");

    // Cloud ClickPipes scene populates clickpipes when a node is selected.
    let mut rt_cloud = runtime(scenes::cloud_pipes);
    let cloud_id = tab_id(&rt_cloud);
    select(
        &mut rt_cloud.state,
        cloud_id,
        Some(NodeId("t:ingest.events".into())),
    );
    settle(&mut rt_cloud);
    let cloud_item =
        inspector::build_lineage_staged_item(&rt_cloud.state, cloud_id).expect("cloud lineage");
    let wb_bridge::StagedItem::Lineage {
        ref focus_node,
        ref clickpipes,
        ..
    } = cloud_item
    else {
        panic!("expected StagedItem::Lineage, got {cloud_item:?}");
    };
    assert_eq!(focus_node, "ingest.events");
    assert!(!clickpipes.is_empty(), "expected ClickPipes in staged item");
}
