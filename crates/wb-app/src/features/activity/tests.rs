//! `rune::Runtime` tests of the Activity timeline (WB-046) over the `activity` scenes: degraded
//! sources show as chips and back off with no toast and no auth flow; days group in local time
//! and a live insert keeps the row at the top of the viewport; filters combine with one chip per
//! agent session; an idle Cloud service is never asked for its DDL; a row opens its statement in
//! the inspector.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::{Env, Runtime};
use wb_core::TargetId;
use wb_core::activity::sources::query_log;
use wb_core::activity::{
    ActorClass, DdlRow, HealthState, QueryLogRow, SECOND, SourceBatch, SourceRecord, system_of,
};

use super::{key_part, scenes};
use crate::feature::Selection;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(f: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    f(&mut s);
    runtime_of(s)
}

fn runtime_of(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..40 {
        rt.frame(DT);
    }
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn row_key(id: &str) -> String {
    format!("activity/row/{}", key_part(id))
}

fn label(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.label)
}

fn shown_events(s: &AppState) -> usize {
    s.activity.days.iter().map(|d| d.events.len()).sum()
}

fn activity_calls(s: &AppState) -> usize {
    s.services
        .fake()
        .map(|f| {
            f.calls()
                .iter()
                .filter(|c| c.args.get(1).map(String::as_str) == Some("activity"))
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn degraded_sources_show_as_chips_back_off_and_never_toast_or_start_auth() {
    let mut rt = runtime(scenes::sources_degraded);
    let org = format!(
        "activity/source/{}",
        key_part(&wb_core::activity::sources::cloud::name(scenes::ORG))
    );
    let cloud = label(&rt, &org).expect("the Cloud chip");
    // FU-17: the chip names what is missing, not the code; the paused state is the second part.
    assert!(
        cloud.contains(wb_core::activity::sources::cloud::PERMISSION),
        "{cloud}"
    );
    assert!(!cloud.contains("exit 4"), "{cloud}");
    assert!(cloud.contains("paused"), "{cloud}");
    let ddl = format!(
        "activity/source/{}",
        key_part(&query_log::name(&scenes::prod_eu()))
    );
    let ddl = label(&rt, &ddl).expect("the prod-eu DDL chip");
    assert!(
        ddl.contains("prod-eu") && ddl.contains("system.query_log"),
        "{ddl}"
    );
    assert!(!ddl.contains("497"), "{ddl}");
    let journal = label(&rt, "activity/source/journal").expect("the journal chip");
    assert!(journal.contains("not available (CHG-02)"), "{journal}");
    // The rest still shows: the command log and default's DDL.
    assert!(shown_events(&rt.state) > 0);

    // Ten minutes later, polling on: the held org is never asked again, prod-eu's DDL waits its
    // 5 min backoff, and nothing toasts or opens the sign-in flow.
    let before = activity_calls(&rt.state);
    rt.update(|s, _| {
        s.activity.paused = false;
        s.activity.clock = Some(system_of(scenes::clock() + 600 * SECOND));
    });
    for _ in 0..30 {
        rt.frame(1.0);
    }
    assert_eq!(activity_calls(&rt.state), before, "held until auth changes");
    assert!(rt.state.activity.poller.cloud[scenes::ORG].held);
    let slot = &rt.state.activity.poller.ddl[&scenes::prod_eu()];
    assert_eq!(slot.failures, 1);
    assert_eq!(rt.state.toasts.len(), 0, "never a toast");
    assert!(
        !rt.state.cloud_auth.hold,
        "no auth hold from a background poll"
    );
    assert!(rt.state.cloud_auth.oauth.is_none(), "no sign-in dialog");
}

#[test]
fn days_group_in_local_time_newest_first() {
    let mut rt = runtime(scenes::populated);
    let days: Vec<String> = rt
        .state
        .activity
        .days
        .iter()
        .map(|d| d.key.clone())
        .collect();
    assert_eq!(days, ["2026-11-06", "2026-11-05", "2026-11-04"]);
    assert!(rt.find("activity/day/2026-11-06").is_some());
    // Newest first inside a day.
    let today = &rt.state.activity.days[0].events;
    let ats: Vec<i64> = today
        .iter()
        .map(|id| rt.state.activity.store.get(id).unwrap().at)
        .collect();
    assert!(ats.windows(2).all(|w| w[0] >= w[1]));
    // Twelve hours east of UTC, the 12:04 UTC run is on the 7th, and that is today.
    rt.update(|s, _| s.activity.offset_secs = 12 * 3600);
    settle(&mut rt);
    let first = &rt.state.activity.days[0];
    assert_eq!(first.key, "2026-11-07");
    assert!(first.title.starts_with("Today"));
    assert!(rt.find("activity/day/2026-11-07").is_some());
}

#[test]
fn a_live_insert_keeps_the_viewports_top_row() {
    let mut rt = runtime(scenes::populated);
    // Failures listed too, so the timeline is taller than its viewport and scrolls.
    rt.update(|s, _| {
        s.activity.filter.include_failed = true;
        s.activity.version += 1;
    });
    settle(&mut rt);
    // Scrolled down to the oldest day.
    let oldest = rt
        .state
        .activity
        .days
        .last()
        .unwrap()
        .events
        .last()
        .unwrap()
        .clone();
    rt.update(|_, tx| tx.scroll_into_view(row_key(&oldest)));
    settle(&mut rt);
    // The row nearest the top of the list's viewport.
    let (list, _) = rt.presented("activity/list").unwrap();
    let top = rt
        .elements()
        .into_iter()
        .filter_map(|e| {
            let k = e.key.clone()?;
            k.starts_with("activity/row/").then_some(k)
        })
        .filter_map(|k| rt.presented(&k).map(|(r, _)| (k, r[1])))
        .filter(|(_, y)| *y >= list[1] + 28.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .expect("a row in view");
    let before = top.1;
    let listed = rt.state.activity.days[0].events.len();
    // A new statement lands on top of today.
    rt.update(|s, _| {
        let row = QueryLogRow {
            query_id: "00000000-0000-4000-8000-0000000dd9ff".into(),
            query_kind: "Create".into(),
            kind: "QueryFinish".into(),
            user: "default".into(),
            query: "CREATE TABLE analytics.live (x UInt8) ENGINE = Memory".into(),
            event_us: Some(scenes::clock() - 60 * SECOND),
            interface: Some(2),
            ..QueryLogRow::default()
        };
        s.activity.store.ingest(SourceBatch {
            records: vec![SourceRecord::Ddl(DdlRow {
                target: scenes::local_default(),
                row,
            })],
            ..SourceBatch::default()
        });
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.activity.days[0].events.len(),
        listed + 1,
        "the insert is listed"
    );
    let after = rt.presented(&top.0).expect("still mounted").0[1];
    assert!(
        (after - before).abs() < 1.0,
        "{} moved from {before} to {after}",
        top.0
    );
}

#[test]
fn filters_combine_and_the_agent_filter_has_one_chip_per_session() {
    let mut rt = runtime(scenes::populated);
    let all = shown_events(&rt.state);
    let sessions: Vec<String> = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .filter(|k| k.starts_with("activity/filter/session/"))
        .collect();
    assert_eq!(
        sessions,
        [
            format!("activity/filter/session/{}", scenes::CLAUDE),
            format!("activity/filter/session/{}", scenes::CODEX),
        ]
    );
    click(&mut rt, "activity/filter/actor/agent");
    assert_eq!(
        rt.state.activity.filter.actors,
        [ActorClass::Agent].into_iter().collect()
    );
    let agents = shown_events(&rt.state);
    assert!(agents > 0 && agents < all);
    // ∧ target.
    rt.update(|s, _| super::filters::set_target(s, Some(scenes::prod_eu())));
    settle(&mut rt);
    let on_prod = shown_events(&rt.state);
    assert!(on_prod > 0 && on_prod < agents, "{on_prod} of {agents}");
    // ∧ kind.
    click(&mut rt, "activity/filter/kind/auth");
    assert_eq!(shown_events(&rt.state), 1, "the agent's GRANT on prod-eu");
    // ∧ text.
    rt.update(|s, _| s.activity.search.replace_text("grant select"));
    settle(&mut rt);
    assert_eq!(shown_events(&rt.state), 1);
    rt.update(|s, _| s.activity.search.replace_text("no such statement"));
    settle(&mut rt);
    assert_eq!(shown_events(&rt.state), 0);
    assert!(rt.find("activity/empty").is_some());
    // The Codex session chip alone.
    rt.update(|s, _| {
        s.activity.search.replace_text("");
        s.activity.filter = Default::default();
    });
    settle(&mut rt);
    click(
        &mut rt,
        &format!("activity/filter/session/{}", scenes::CODEX),
    );
    assert_eq!(shown_events(&rt.state), 1, "the TRUNCATE run");
}

#[test]
fn an_idle_cloud_service_is_never_asked_for_its_ddl() {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut s = AppState::default();
    scenes::base(&mut s, "activity.toml");
    s.activity.paused = false;
    s.activity.warm = true;
    s.activity.exec = Some(tokio.handle().clone());
    let asked: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
    let seen = asked.clone();
    s.query.resolver = Arc::new(move |t| {
        *seen
            .lock()
            .unwrap()
            .entry(t.display_name.clone())
            .or_default() += 1;
        Err(wb_query::error::ResolveError::Unsupported)
    });
    let mut rt = runtime_of(s);
    for _ in 0..200 {
        rt.frame(DT);
        let n = asked.lock().unwrap().len();
        if n >= 3 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    settle(&mut rt);
    let asked = asked.lock().unwrap().clone();
    // Running non-prod ClickHouse targets are polled; prod-tagged, idle and stopped targets are
    // never background-polled for `system.query_log` DDL (D-20).
    for running in ["default", "orders-prod", "product-analytics"] {
        assert!(asked.contains_key(running), "{running} not read: {asked:?}");
    }
    assert!(
        !asked.contains_key("prod-eu"),
        "prod-tagged service must not be background-polled (D-20): {asked:?}"
    );
    assert!(!asked.contains_key("staging-eu"), "idle: {asked:?}");
    assert!(!asked.contains_key("dev"), "stopped: {asked:?}");
    let staging = TargetId::CloudService {
        org: scenes::ORG.into(),
        id: "00000000-0000-4000-8000-000000000013".into(),
    };
    let chip = rt
        .state
        .activity
        .store
        .health_of(&query_log::name(&staging))
        .unwrap();
    assert!(matches!(&chip.state, HealthState::Skipped(w) if w.contains("idle")));
}

#[test]
fn pressing_a_row_opens_its_statement_in_the_inspector() {
    let mut rt = runtime(scenes::populated);
    click(&mut rt, &row_key(&scenes::client_event()));
    assert_eq!(
        rt.state.shell.selection,
        Selection::Item {
            feature: super::KIND,
            id: scenes::client_event()
        }
    );
    assert!(rt.find("activity/inspector").is_some());
    let sql_seg = rune::path_segment("activity/inspector/sql");
    let sql_seg: &str = &sql_seg;
    let sql = rt
        .elements()
        .into_iter()
        .filter(|e| e.path.contains(sql_seg))
        .filter_map(|e| e.text)
        .collect::<String>();
    assert!(
        sql.contains("CREATE TABLE analytics.events_hourly"),
        "{sql}"
    );
    // "Open in query tab" opens it on default, not run.
    click(&mut rt, "activity/inspector/open-query");
    let tab = rt.state.shell.tabs.active().unwrap();
    let q = rt.state.query.tabs.get(&tab).expect("a query tab");
    assert_eq!(q.target, Some(scenes::local_default()));
    assert!(q.edit.text.contains("events_hourly"));
}
