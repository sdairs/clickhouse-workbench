//! FU-21's `rune::Runtime` tests for the Postgres rows: org nesting and the unfocused pause.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use rune::Runtime;
use wb_chctl::fake::FakeChctl;

use super::scenes::{ORG, PG_PROD, PG_REPLICA, pg};
use super::tests::{app, calls, click, has, rect, run_for, runtime, shown};
use super::*;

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
fn the_read_replicas_group_nests_under_its_org_like_the_service_rows() {
    let (s, _fake, _) = app("cloud-pg-mixed", "x");
    let rt = runtime(s);
    let org = content_x(
        &rt,
        &crate::features::cloud_services::sidebar::org_row_key(ORG),
    );
    let service = content_x(&rt, &rows::row_key(&pg(PG_PROD)));
    let group = rect(&rt, &rows::replicas_key(ORG), Some("section-title"))[0];
    // One level under the org (FU-21), level with its service rows, not with the org row.
    assert!(
        (group - service).abs() < 0.5,
        "group {group} vs service {service}"
    );
    assert!(group > org + 8.0, "group {group} vs org {org}");
    // Its replicas sit at the same depth as the other service rows.
    let replica = content_x(&rt, &rows::row_key(&pg(PG_REPLICA)));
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

/// FU-18 10: an org without Postgres says "No Postgres services" and offers "+ Create
/// Postgres…", which opens the create dialog for that org.
#[test]
fn an_org_without_postgres_offers_to_create_one() {
    let (s, _, _) = app("cloud-pg-empty", "x");
    let mut rt = runtime(s);
    let key = rows::empty_key(scenes::ORG);
    assert!(
        shown(&rt, &key).contains("Create Postgres…"),
        "{}",
        shown(&rt, &key)
    );
    assert!(shown(&rt, &format!("{key}/note")).contains("No Postgres services"));
    click(&mut rt, &key);
    let d = rt.state.cloud_postgres.create.as_ref().expect("the dialog");
    assert_eq!(d.form.org.as_deref(), Some(scenes::ORG));
    // An org with Postgres has no such row.
    let (s, _, _) = app("cloud-pg-mixed", "x");
    let rt = runtime(s);
    assert!(!has(&rt, &key));
}
