//! `rune::Runtime` tests of the Command log tab: selection fills the inspector, ⌘C and the row
//! menu copy the runnable line, the filter narrows rows, an idle poll returns false, and the
//! M0 demo — the log filling as m0-demo refreshes through the app's one sink.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use rune::{Env, Key, KeyEvent, Mods, Runtime, Tx};
use wb_chctl::Outcome;
use wb_core::command_log;

use super::*;

const DT: f64 = 1.0 / 60.0;

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..60 {
        rt.frame(DT);
    }
}

fn scene(f: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    f(&mut s);
    let mut rt = runtime(s);
    settle(&mut rt);
    rt
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn copied(rt: &Runtime<AppState>) -> Option<String> {
    rt.copy_request
        .as_ref()
        .map(|c| c.content().text().to_owned())
}

fn label(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.label)
}

fn texts(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .iter()
        .flat_map(|e| [e.label.clone(), e.text.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}

/// The record with this args prefix.
fn find_record(s: &AppState, prefix: &[&str]) -> CommandRecord {
    s.commandlog
        .shown()
        .find(|r| {
            r.args
                .iter()
                .map(String::as_str)
                .take(prefix.len())
                .eq(prefix.iter().copied())
        })
        .cloned()
        .unwrap_or_else(|| panic!("no record {prefix:?}"))
}

#[test]
fn selecting_a_row_fills_the_inspector_and_cmd_c_copies_its_line() {
    let mut rt = scene(scenes::filtered_failed);
    let r = find_record(&rt.state, &["local", "clickhouse", "start", "dev"]);
    click(&mut rt, &format!("commandlog/row/{}", r.id));
    assert_eq!(selected(&rt.state), Some(r.id));
    assert!(rt.find("commandlog/inspector").is_some(), "inspector body");
    let line = command_log::shell_line(&r);
    assert_eq!(
        line,
        "cd /fixture/acme && clickhousectl local clickhouse start dev --json"
    );
    let shown = texts(&rt);
    assert!(
        shown.contains("clickhousectl local clickhouse start dev --json"),
        "{shown}"
    );
    assert!(shown.contains("startup_exit"), "the error code shows");

    rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    rt.frame(DT);
    assert_eq!(copied(&rt).as_deref(), Some(line.as_str()));
}

#[test]
fn the_row_menu_copies_the_command() {
    let mut rt = scene(scenes::populated);
    let r = find_record(&rt.state, &["cloud", "auth", "login"]);
    let id = r.id.to_string();
    rt.update(move |_, tx: &mut Tx| tx.scroll_into_view_in(ROOT_KEY, id));
    settle(&mut rt);
    let (x, y) = rt
        .find(&format!("commandlog/row/{}", r.id))
        .expect("login row");
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(DT);
    assert_eq!(
        selected(&rt.state),
        Some(r.id),
        "the right click selects the row"
    );
    assert!(rt.popup_menu().is_some(), "a context menu opened");
    rt.resolve_popup(Some("copy")).expect("pick");
    rt.frame(DT);
    let got = copied(&rt).expect("copied");
    assert_eq!(got, command_log::shell_line(&r));
    assert!(got.contains("--api-secret '<redacted>'"), "{got}");
    assert!(!got.contains("wb-sentinel-secret"));
}

#[test]
fn typing_in_the_filter_narrows_rows_and_an_idle_poll_is_false() {
    let mut rt = scene(scenes::populated);
    let before = rt.state.commandlog.shown().count();
    // The scene's 30, plus what features run on their first frame (WB-016's auth check).
    assert!(before >= scenes::POPULATED, "{before}");
    assert_eq!(before, rt.state.commandlog.log.len());
    click(&mut rt, "commandlog/filter");
    for c in "postgres".chars() {
        rt.key(KeyEvent {
            key: Key::Text(c.to_string()),
            mods: Mods::default(),
        });
        rt.frame(DT);
    }
    settle(&mut rt);
    assert_eq!(rt.state.commandlog.filter.text, "postgres");
    let after: Vec<_> = rt.state.commandlog.shown().cloned().collect();
    assert!(!after.is_empty() && after.len() < before, "{}", after.len());
    assert!(
        after
            .iter()
            .all(|r| r.args.contains(&"postgres".to_owned()))
    );

    // Nothing arrived: the poll lands nothing.
    let mut changed = true;
    rt.update(|s, tx: &mut Tx| changed = super::poll(s, 100.0, tx));
    assert!(!changed, "poll returned true with no new record");

    // One record arrives: the next poll lands it.
    let sink = crate::services::sink(&rt.state);
    let inv = wb_chctl::Invocation::new(["local", "postgres", "list", "--json"]);
    let rec = CommandRecord {
        outcome: Outcome::Ok,
        duration_ms: Some(5),
        ..CommandRecord::for_invocation(77_000, uuid::Uuid::new_v4(), &inv, "app:workbench")
    };
    sink.record(&rec);
    rt.update(|s, tx: &mut Tx| changed = super::poll(s, 101.0, tx));
    assert!(changed);
    assert_eq!(rt.state.commandlog.shown().count(), after.len() + 1);
}

#[test]
fn the_kind_filter_and_copy_as_script() {
    let mut rt = scene(scenes::filtered_failed);
    assert!(
        rt.state
            .commandlog
            .shown()
            .all(|r| command_log::is_failure(&r.outcome))
    );
    click(&mut rt, "commandlog/copy-script");
    let script = copied(&rt).expect("script copied");
    assert!(script.starts_with("#!/usr/bin/env bash\n"), "{script}");
    assert!(script.contains("set -euo pipefail"));
    assert!(script.contains("# cd /fixture/acme && clickhousectl local clickhouse start dev --json   # failed: startup_exit"), "{script}");
    assert!(!script.contains("wb-sentinel-secret"));
}

#[test]
fn the_empty_tab_teaches() {
    let rt = scene(scenes::empty);
    assert!(rt.find("commandlog/empty").is_some());
    assert!(texts(&rt).contains("Everything the app runs with clickhousectl appears here."));
}

#[test]
fn the_previous_session_sits_under_a_divider() {
    let rt = scene(scenes::previous_session);
    assert!(rt.find("commandlog/previous-session").is_some());
    assert!(rt.find("commandlog/this-session").is_some());
    let rows = &rt.state.commandlog.rows;
    assert_eq!(rows[0], Row::Previous);
    assert_eq!(rows.iter().position(|r| *r == Row::This), Some(4));
    // FU-17 item 6: the previous session's rows sort before this one's and carry their date.
    let at = |r: &Row| match r {
        Row::Record(r) => Some(r.started_at),
        _ => None,
    };
    let prev: Vec<_> = rows[1..4].iter().filter_map(at).collect();
    let this: Vec<_> = rows[5..].iter().filter_map(at).collect();
    assert!(prev.iter().all(|p| this.iter().all(|t| p < t)));
    for t in &prev {
        let shown = super::view::time_text(&rt.state, *t);
        assert!(shown.starts_with(&super::view::day_label(*t)), "{shown}");
    }
    assert!(!super::view::time_text(&rt.state, this[0]).contains(' '));
    let divider = label(&rt, "commandlog/previous-session").unwrap_or_default();
    assert!(
        divider.contains(&super::view::day_label(prev[0])),
        "{divider}"
    );
}

#[test]
fn no_scene_shows_the_sentinel() {
    for f in [
        scenes::empty,
        scenes::populated,
        scenes::filtered_failed,
        scenes::previous_session,
    ] {
        let rt = scene(f);
        let all = format!("{:?}", rt.elements());
        assert!(!all.contains("wb-sentinel-secret"));
        let records = serde_json::to_string(&rt.state.commandlog.log.records()).unwrap();
        assert!(!records.contains("wb-sentinel-secret"));
    }
}

/// The M0 demo: on m0-demo the app's one sink (`services::sink`) fills the log as fixtures
/// refresh, every record by `app:workbench`, and the open tab shows each one.
#[test]
fn the_log_fills_as_m0_demo_refreshes() {
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", "/home/user/acme").expect("prime");
    open_dock(&mut s);
    let mut rt = runtime(s);
    settle(&mut rt);
    let first = rt.state.commandlog.shown().count();
    assert!(first >= 3, "the first refresh is in the log: {first}");
    for _ in 0..(11.0 / DT) as usize {
        rt.frame(DT);
    }
    let all = rt.state.commandlog.log.records();
    assert!(
        all.len() > first,
        "refreshes add rows: {} → {}",
        first,
        all.len()
    );
    assert_eq!(rt.state.commandlog.shown().count(), all.len());
    assert!(all.iter().all(|r| r.actor == "app:workbench"));
    assert!(all.iter().all(|r| r.outcome == Outcome::Ok), "{all:?}");
    let newest = all.last().unwrap();
    assert!(
        rt.find(&format!("commandlog/row/{}", newest.id)).is_some(),
        "the table follows the newest row"
    );
}

/// FU-20: a Cloud call's wait for the request budget shows in the inspector past 100 ms.
#[test]
fn the_inspector_shows_a_budget_wait_over_100_ms() {
    let mut rt = scene(scenes::populated);
    let record = |id: u64, queued_ms: u64| {
        let ticket = wb_chctl::BudgetTicket {
            id,
            granted_at: 0.0,
            queued_ms,
        };
        let inv = wb_chctl::Invocation::new(["cloud", "org", "list", "--json"])
            .label(format!("budget {id}"))
            .with_ticket(ticket);
        let mut r = CommandRecord::for_invocation(
            id,
            uuid::Uuid::from_u128(u128::from(id)),
            &inv,
            "app:workbench",
        );
        r.outcome = Outcome::Ok;
        r.duration_ms = Some(40);
        r
    };
    for (id, queued) in [(9_001, 2_500), (9_002, 50)] {
        let r = record(id, queued);
        assert_eq!(r.queued_ms, Some(queued));
        rt.update(move |s, _| {
            crate::services::sink(s).record(&r);
            land(s);
            let label = format!("budget {id}");
            let shown = s
                .commandlog
                .shown()
                .find(|r| r.label.as_deref() == Some(label.as_str()));
            let shown = shown.map(|r| r.id).expect("the record is in the log");
            select(s, shown);
            s.shell.inspector.set_open(true);
            s.shell.sync();
        });
        settle(&mut rt);
        assert!(rt.find("commandlog/inspector").is_some());
        let shown = rt.find("commandlog/inspector/queued").is_some();
        assert_eq!(shown, queued > inspector::QUEUED_SHOWN_MS, "record {id}");
        if shown {
            assert!(texts(&rt).contains("2.50 s"), "{}", texts(&rt));
        }
    }
}
