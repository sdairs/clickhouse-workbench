//! FU-21 / UX v2 `rune::Runtime` tests for Cloud Postgres: nesting under the attached project
//! and unfocused polling dormancy.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use rune::Runtime;
use wb_chctl::fake::FakeChctl;
use wb_core::projects::project_id;

use super::scenes::{PG_PROD, PG_REPLICA, PROJECT, pg};
use super::tests::{app, calls, run_for, runtime};
use super::*;
use crate::features::sidebar_v2::projects_section::{cloud_row_key, project_row_key};

/// The left edge of `key`'s content: its leftmost visible descendant.
fn content_x(rt: &Runtime<AppState>, key: &str) -> f32 {
    let els = rt.elements();
    let root = els
        .iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no {key}"));
    let under = format!("{}/", root.path);
    els.iter()
        .filter(|e| e.path.starts_with(&under) && e.rect[2] > 0.0)
        .map(|e| e.rect[0])
        .fold(f32::INFINITY, f32::min)
}

#[test]
fn postgres_rows_nest_under_their_attached_project() {
    let (s, _fake, _) = app("cloud-pg-mixed", "x");
    let rt = runtime(s);
    let proj = content_x(&rt, &project_row_key(&project_id(Path::new(PROJECT))));
    let service = content_x(&rt, &cloud_row_key(&pg(PG_PROD)));
    let replica = content_x(&rt, &cloud_row_key(&pg(PG_REPLICA)));
    assert!(service > proj + 8.0, "service {service} vs project {proj}");
    assert!((replica - service).abs() < 0.5, "{replica} vs {service}");
}

#[test]
fn an_open_page_stops_polling_while_the_window_is_unfocused() {
    let (mut s, fake, _) = app("cloud-pg-mixed", "x");
    page::open(&mut s, &pg(PG_PROD));
    let mut rt = runtime(s);
    let gets = |f: &FakeChctl| calls(f, &["cloud", "postgres", "get"]).len();
    assert_eq!(gets(&fake), 1);
    rt.state.services.set_unfocused(true);
    // The first minute unfocused still polls; then every background Cloud loop stops.
    run_for(&mut rt, 61.0);
    assert!(rt.state.inventory.scheduler.background_paused());
    let held = gets(&fake);
    run_for(&mut rt, 300.0);
    assert_eq!(gets(&fake), held, "no `cloud postgres get` while unfocused");
    rt.state.services.set_unfocused(false);
    run_for(&mut rt, 1.0);
    assert_eq!(gets(&fake), held + 1, "focus polls the page again");
}
