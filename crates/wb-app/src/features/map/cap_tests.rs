//! FU-21's Map tests on `cloud-nine-orgs`: one organization's lane, at most 20 running services
//! read per open, "Load 20 more", the 10-minute cache, Refresh, and no facts for idle or stopped
//! services. Lineage comes from a fixture source, so only `cloud clickpipe list` reaches chctl.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "a test without its view has already failed"
)]

use std::sync::Arc;
use std::time::Duration;

use rune::Runtime;
use wb_core::{FactKind, Status, TargetId};

use super::facts::{self, PAGE};
use crate::features::cloud_services::org_tests::{ALPHA, BETA, cloud_calls, nine_orgs};
use crate::features::lineage::source::{FixtureLineageSource, LineageSource};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn pipes_reads(rt: &Runtime<AppState>) -> usize {
    cloud_calls(rt, &["cloud", "clickpipe", "list"]).len()
}

/// Frames until no fact fetch is in flight (fetches land from worker threads).
fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..2000 {
        rt.frame(DT);
        if rt.state.map.facts.inflight() == 0 {
            rt.frame(DT);
            if rt.state.map.facts.inflight() == 0 {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("map fetches never settled");
}

fn on_map() -> Runtime<AppState> {
    let mut rt = nine_orgs();
    rt.state.lineage.source = Arc::new(|_, _| {
        Arc::new(FixtureLineageSource::named("clickpipes-cloud.json")) as Arc<dyn LineageSource>
    });
    super::open(&mut rt.state);
    settle(&mut rt);
    rt
}

#[test]
fn the_map_reads_twenty_running_services_then_twenty_more_and_caches_them() {
    let mut rt = on_map();
    assert_eq!(facts::running_cloud(&rt.state).len(), 100);
    assert_eq!(pipes_reads(&rt), PAGE, "at most 20 per open");
    let read: Vec<Vec<String>> = cloud_calls(&rt, &["cloud", "clickpipe", "list"]);
    assert!(
        read.iter().all(|a| a.iter().any(|x| x == ALPHA)),
        "the active organization only"
    );
    assert!(rt.find("map/load-more").is_some());
    assert!(rt.find("map/capped").is_some());

    let (x, y) = rt.find("map/load-more").unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert_eq!(pipes_reads(&rt), 2 * PAGE, "Load 20 more adds 20");

    // Close and reopen within 10 minutes: nothing is read again.
    let tab = rt.state.map.tab.unwrap();
    rt.state.shell.tabs.close(tab);
    for _ in 0..30 {
        rt.frame(1.0);
    }
    super::open(&mut rt.state);
    settle(&mut rt);
    assert_eq!(pipes_reads(&rt), 2 * PAGE, "cached for 10 minutes");
    assert_eq!(
        rt.state.map.limit, PAGE,
        "a new open shows the first page again"
    );

    // Refresh reads the shown page again.
    let (x, y) = rt.find("map/refresh").unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert_eq!(pipes_reads(&rt), 3 * PAGE, "Refresh refetches");
}

#[test]
fn the_map_refreshes_itself_after_ten_minutes_while_visible() {
    let mut rt = on_map();
    assert_eq!(pipes_reads(&rt), PAGE);
    for _ in 0..590 {
        rt.frame(1.0);
    }
    assert_eq!(pipes_reads(&rt), PAGE, "fresh for 10 minutes");
    for _ in 0..20 {
        rt.frame(1.0);
    }
    settle(&mut rt);
    assert_eq!(pipes_reads(&rt), 2 * PAGE, "the slow auto refresh");
}

#[test]
fn idle_and_stopped_services_get_no_per_service_facts() {
    let mut rt = nine_orgs();
    rt.state.lineage.source = Arc::new(|_, _| {
        Arc::new(FixtureLineageSource::named("clickpipes-cloud.json")) as Arc<dyn LineageSource>
    });
    // Beta Labs: one running, one idle, one stopped.
    rt.state.inventory.set_active_org(BETA);
    for _ in 0..5 {
        rt.frame(DT);
    }
    super::open(&mut rt.state);
    settle(&mut rt);
    let beta: Vec<_> = facts::shown_targets(&rt.state)
        .into_iter()
        .filter(|t| matches!(&t.id, TargetId::CloudService { org, .. } if org == BETA))
        .cloned()
        .collect();
    assert_eq!(beta.len(), 3);
    for t in &beta {
        let TargetId::CloudService { id, .. } = &t.id else {
            unreachable!()
        };
        let named = cloud_calls(&rt, &["cloud", "clickpipe", "list", id]).len();
        let cached = rt
            .state
            .inventory
            .facts
            .get::<crate::features::lineage::source::PipesFact>(&t.id, FactKind::ClickPipes);
        if t.status == Status::Running {
            assert_eq!(named, 1, "{}", t.display_name);
            assert!(cached.is_some());
            assert!(
                rt.state
                    .map
                    .facts
                    .entries
                    .get(&t.id)
                    .unwrap()
                    .graph
                    .is_some()
            );
        } else {
            assert_eq!(named, 0, "{} is {:?}", t.display_name, t.status);
            assert!(cached.is_none());
            assert!(
                rt.state
                    .map
                    .facts
                    .entries
                    .get(&t.id)
                    .is_none_or(|e| !e.has_facts())
            );
        }
    }
}

#[test]
fn the_maps_clickpipes_land_in_the_shared_cache_for_lineage() {
    let rt = on_map();
    let first = facts::running_cloud(&rt.state)[0].id.clone();
    let known = rt
        .state
        .inventory
        .facts
        .fresh::<crate::features::lineage::source::PipesFact>(
            &first,
            FactKind::ClickPipes,
            rt.state.map.now,
        )
        .expect("the Map's read is in the shared cache");
    assert!(!known.rows.is_empty());
}

#[test]
fn a_lineage_fetch_that_reuses_the_maps_clickpipes_keeps_their_read_time() {
    let mut rt = on_map();
    let first = facts::running_cloud(&rt.state)[0].id.clone();
    let read_at = rt
        .state
        .inventory
        .facts
        .fetched_at(&first, FactKind::ClickPipes)
        .expect("the Map read them");
    // Five minutes on, Lineage reuses them (no new read) and must not stamp them fresh again.
    rt.frame(300.0);
    let reads = pipes_reads(&rt);
    crate::features::lineage::open_at(&mut rt.state, first.clone(), None, None);
    for _ in 0..2000 {
        rt.frame(DT);
        if rt
            .state
            .lineage
            .cache
            .get(&first)
            .is_some_and(|c| !c.loading && c.data.is_some())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(rt.state.lineage.cache.get(&first).unwrap().data.is_some());
    assert_eq!(pipes_reads(&rt), reads);
    assert_eq!(
        rt.state
            .inventory
            .facts
            .fetched_at(&first, FactKind::ClickPipes),
        Some(read_at)
    );
}
