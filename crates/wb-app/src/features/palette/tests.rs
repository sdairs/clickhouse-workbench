//! `rune::Runtime` tests of the palette: opening, ranking, choosing, disabled rows, focus,
//! and async providers' `Latest` semantics.

use std::time::{Duration, Instant};

use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};

use super::*;
use crate::shell::{on_key, poll};

const DT: f64 = 1.0 / 60.0;

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(on_key);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..30 {
        rt.frame(DT);
    }
}

fn key(rt: &mut Runtime<AppState>, key: Key, f: impl FnOnce(&mut Mods)) {
    let mut mods = Mods::default();
    f(&mut mods);
    rt.key(KeyEvent { key, mods });
    settle(rt);
}

fn cmd_k(rt: &mut Runtime<AppState>) {
    key(rt, Key::Command('k'), |m| m.cmd = true);
}

fn type_text(rt: &mut Runtime<AppState>, text: &str) {
    for c in text.chars() {
        rt.key(KeyEvent {
            key: Key::Text(c.to_string()),
            mods: Mods::default(),
        });
        rt.frame(DT);
    }
    settle(rt);
}

/// The path of the focused element, if any.
fn focused(rt: &Runtime<AppState>) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.focused)
        .map(|e| e.path)
}

fn first(rt: &Runtime<AppState>) -> Option<(&'static str, String)> {
    rt.state
        .palette
        .results
        .first()
        .map(|it| (it.provider, it.id.clone()))
}

fn prime_m0_demo(s: &mut AppState) {
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", "/home/user/acme") {
        panic!("m0-demo: {e}");
    }
}

fn tabs_scene() -> AppState {
    let mut s = AppState::default();
    crate::scenes::shell::tabs(&mut s);
    s
}

#[test]
fn cmd_k_opens_focused_and_tog_dock_return_toggles_the_dock() {
    let mut rt = runtime(tabs_scene());
    settle(&mut rt);
    assert!(rt.find("palette/field").is_some(), "no toolbar field");
    assert!(rt.find("palette/root").is_none());

    cmd_k(&mut rt);
    assert!(rt.state.palette.open);
    assert!(rt.find("palette/root").is_some(), "the palette didn't open");
    let f = focused(&rt).unwrap_or_default();
    let input_seg = rune::path_segment("palette/input");
    let input_seg: &str = &input_seg;
    assert!(f.contains(input_seg), "focus is on {f:?}");

    type_text(&mut rt, "tog dock");
    assert_eq!(rt.state.palette.edit.text, "tog dock");
    assert_eq!(
        first(&rt),
        Some(("actions", "shell.toggle-dock".to_owned()))
    );
    assert_eq!(rt.state.palette.active, Some(0));
    assert!(rt.find("palette/item/actions/shell.toggle-dock").is_some());

    let dock = rt.state.shell.dock.open;
    key(&mut rt, Key::Enter, |_| {});
    assert_eq!(
        rt.state.shell.dock.open, !dock,
        "Return didn't toggle the dock"
    );
    assert!(!rt.state.palette.open);
    assert!(rt.find("palette/root").is_none(), "the palette stayed");
    assert_eq!(rt.state.palette.mru, ["actions:shell.toggle-dock"]);
}

#[test]
fn escape_closes_and_gives_focus_back() {
    let mut rt = runtime(tabs_scene());
    settle(&mut rt);
    key(&mut rt, Key::Tab, |_| {});
    let before = focused(&rt);
    assert!(before.is_some(), "Tab focused nothing");

    cmd_k(&mut rt);
    let input_seg = rune::path_segment("palette/input");
    let input_seg: &str = &input_seg;
    assert!(focused(&rt).is_some_and(|f| f.contains(input_seg)));
    key(&mut rt, Key::Escape, |_| {});
    assert!(!rt.state.palette.open);
    assert!(rt.find("palette/root").is_none());
    assert_eq!(focused(&rt), before, "focus wasn't restored");

    // ⌘K toggles it closed too, and while it's open other shortcuts don't run.
    cmd_k(&mut rt);
    let sidebar = rt.state.shell.sidebar.is_open();
    key(&mut rt, Key::Command('b'), |m| {
        (m.cmd, m.shift) = (true, true)
    });
    assert_eq!(
        rt.state.shell.sidebar.is_open(),
        sidebar,
        "a shortcut ran under the palette"
    );
    cmd_k(&mut rt);
    assert!(!rt.state.palette.open);
}

#[test]
fn a_disabled_action_shows_its_reason_and_return_does_nothing() {
    // No tabs: "Close tab" is disabled.
    let mut rt = runtime(AppState::default());
    cmd_k(&mut rt);
    type_text(&mut rt, "close tab");
    let row = rt
        .state
        .palette
        .results
        .iter()
        .find(|it| it.id == "shell.close-tab")
        .cloned();
    let row = row.unwrap_or_else(|| panic!("no close-tab row"));
    assert_eq!(row.disabled, Some("no tab is open"));
    assert!(
        rt.find("palette/item/actions/shell.close-tab").is_some(),
        "no close-tab row"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Unavailable: no tab is open")),
        "the reason isn't shown"
    );
    let active = rt
        .state
        .palette
        .active
        .map(|i| rt.state.palette.results[i].id.clone());
    assert_ne!(
        active.as_deref(),
        Some("shell.close-tab"),
        "a disabled row is highlighted"
    );

    // With nothing enabled matching, Return leaves everything as it was.
    rt.update(|s, _| {
        s.palette.edit = TextEdit::new("close tab");
        s.palette.edit.focused = true;
        refresh(s);
        s.palette.results.retain(|it| it.disabled.is_some());
        s.palette.active = None;
    });
    settle(&mut rt);
    key(&mut rt, Key::Enter, |_| {});
    assert!(
        rt.state.palette.open,
        "Return on a disabled row closed the palette"
    );
    assert!(rt.state.palette.mru.is_empty());
}

#[test]
fn an_empty_query_lists_recent_picks_first_then_enabled_actions_by_section() {
    let mut s = tabs_scene();
    s.palette.mru = vec!["actions:shell.toggle-inspector".into()];
    let mut rt = runtime(s);
    cmd_k(&mut rt);
    let r = &rt.state.palette.results;
    assert_eq!(r[0].id, "shell.toggle-inspector");
    assert!(
        r.iter().all(|it| it.disabled.is_none()),
        "a disabled action listed"
    );
    assert!(
        !r.iter().any(|it| it.id == "shell.tab-4"),
        "tab 4 of 3 listed"
    );
    let sections: Vec<_> = r[1..].iter().map(|it| it.subtitle.clone()).collect();
    let mut sorted = sections.clone();
    sorted.sort();
    assert_eq!(sections, sorted, "not grouped by section");

    // Down and Ctrl-N move; Up wraps back.
    key(&mut rt, Key::Down, |_| {});
    assert_eq!(rt.state.palette.active, Some(1));
    key(&mut rt, Key::Text("n".into()), |m| m.ctrl = true);
    assert_eq!(rt.state.palette.active, Some(2));
    key(&mut rt, Key::Up, |_| {});
    key(&mut rt, Key::Up, |_| {});
    key(&mut rt, Key::Up, |_| {});
    assert_eq!(
        rt.state.palette.active,
        Some(rt.state.palette.results.len() - 1)
    );
}

#[test]
fn prefixes_narrow_to_one_provider_and_cmd_return_stays_open() {
    let mut s = tabs_scene();
    prime_m0_demo(&mut s);
    let mut rt = runtime(s);
    cmd_k(&mut rt);
    type_text(&mut rt, ":orders");
    assert!(
        rt.state
            .palette
            .results
            .iter()
            .all(|it| it.provider == "tabs")
    );
    assert_eq!(rt.state.palette.results[0].title, "orders.sql");

    rt.update(|s, _| {
        s.palette.edit = TextEdit::new(">toggle sidebar");
        s.palette.edit.focused = true;
        refresh(s);
    });
    settle(&mut rt);
    assert_eq!(
        first(&rt),
        Some(("actions", "shell.toggle-sidebar".to_owned()))
    );
    let open = rt.state.shell.sidebar.is_open();
    key(&mut rt, Key::Enter, |m| m.cmd = true);
    assert_ne!(rt.state.shell.sidebar.is_open(), open);
    assert!(rt.state.palette.open, "⌘Return closed the palette");
    key(&mut rt, Key::Enter, |m| m.cmd = true);
    assert_eq!(
        rt.state.shell.sidebar.is_open(),
        open,
        "a repeated action ran once"
    );
}

fn slow_tables(_: &AppState, q: &str) -> Option<AsyncJob> {
    if q.is_empty() {
        return None;
    }
    let q = q.to_owned();
    Some(Box::new(move || {
        match q.as_str() {
            "slow" => std::thread::sleep(Duration::from_millis(300)),
            // Longer than a keystroke burst takes to type, so the request is still out after it.
            "mid" => std::thread::sleep(Duration::from_millis(150)),
            _ => {}
        }
        vec![PaletteItem {
            id: q.clone(),
            title: format!("analytics.{q}"),
            subtitle: Some("table".into()),
            score: 1,
            provider: "tables",
            ..PaletteItem::default()
        }]
    }))
}

static TABLES: PaletteProvider = PaletteProvider {
    id: "tables",
    prefix: Some('#'),
    title: "Tables",
    query: ProviderQuery::Async(slow_tables),
    choose: |_, _, _| {},
};

static WITH_TABLES: &[&PaletteProvider] = &[&providers::ACTIONS, &TABLES];

/// Frames with real time passing, so `Latest`'s workers and debounce run.
fn run_for(rt: &mut Runtime<AppState>, d: Duration, mut each: impl FnMut(&Runtime<AppState>)) {
    let end = Instant::now() + d;
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(DT);
        each(rt);
    }
}

#[test]
fn async_rows_land_in_a_later_poll_and_a_superseded_answer_never_shows() {
    let mut s = AppState::default();
    s.palette.providers = WITH_TABLES;
    let mut rt = runtime(s);
    cmd_k(&mut rt);
    type_text(&mut rt, "#slow");
    assert!(rt.state.palette.is_pending());
    assert!(rt.find("palette/pending").is_some(), "no pending row");
    assert!(
        rt.find("palette/item/tables/slow").is_none(),
        "landed in the keystroke's frame"
    );

    // Let the slow request start (past the debounce), then supersede it.
    run_for(&mut rt, Duration::from_millis(120), |_| {});
    rt.update(|s, _| {
        s.palette.edit = TextEdit::new("#fast");
        s.palette.edit.focused = true;
        refresh(s);
    });
    let mut stale = false;
    run_for(&mut rt, Duration::from_millis(700), |rt| {
        stale |= rt.find("palette/item/tables/slow").is_some();
    });
    assert!(!stale, "the superseded answer showed");
    assert!(
        rt.find("palette/item/tables/fast").is_some(),
        "the answer never landed"
    );
    assert!(!rt.state.palette.is_pending());
    assert!(
        rt.find("palette/pending").is_none(),
        "the pending row stayed"
    );
}

#[test]
fn async_answers_wake_through_the_app_waker_not_a_16_ms_poll() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let wakes = Arc::new(AtomicUsize::new(0));
    let w = wakes.clone();
    let mut s = AppState::default();
    s.palette.providers = WITH_TABLES;
    s.services.set_waker(Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    }));
    let mut rt = runtime(s);
    cmd_k(&mut rt);
    // Keys without `settle`: the debounce and the answer run in real time, so the request is
    // still pending right after the keystrokes even on a loaded machine.
    for c in "#mid".chars() {
        rt.key(KeyEvent {
            key: Key::Text(c.to_string()),
            mods: Mods::default(),
        });
    }
    rt.frame(DT);
    assert!(rt.state.palette.is_pending());
    // Let the open and typing animations finish; '#mid' answers after the debounce plus 150 ms.
    settle(&mut rt);
    let end = Instant::now() + Duration::from_millis(1000);
    while Instant::now() < end && rt.state.palette.is_pending() {
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(DT);
    }
    rt.frame(DT);
    assert!(
        rt.find("palette/item/tables/mid").is_some(),
        "the answer never landed"
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 1, "one wake per answer");

    // Without a waker `palette::poll` polls every 16 ms while work is out; with one it asks for
    // no frame of its own. Test `poll` on an empty view so the pending `Spinner`'s own animation
    // frames don't populate `wake_deadline`.
    let soon = |rt: &Runtime<AppState>| rt.wake_deadline().is_some_and(|d| d - rt.clock < 0.05);
    let poll_only = |s: AppState| {
        let env = Env {
            system_dark: true,
            scale: 2.0,
        };
        let mut rt = Runtime::new(s, |_, _| rune::el(), (1280.0, 800.0), env);
        rt.poll = Some(poll);
        rt.frame(0.0);
        rt
    };
    let wakes2 = Arc::new(AtomicUsize::new(0));
    let w2 = wakes2.clone();
    let mut s = AppState::default();
    s.palette.providers = WITH_TABLES;
    s.services.set_waker(Arc::new(move || {
        w2.fetch_add(1, Ordering::SeqCst);
    }));
    open_with(&mut s, "#mid");
    let mut rt = poll_only(s);
    for _ in 0..60 {
        if !soon(&rt) {
            break;
        }
        rt.frame(DT);
    }
    assert!(rt.state.palette.is_pending());
    let mut asked = false;
    let end = Instant::now() + Duration::from_millis(400);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.0);
        asked |= rt.state.palette.is_pending() && soon(&rt);
    }
    assert!(!asked, "a pending provider asked for timed frames");
    assert!(!rt.state.palette.is_pending());
    assert!(
        rt.state
            .palette
            .results
            .iter()
            .any(|it| it.provider == "tables" && it.id == "mid"),
        "the answer never landed"
    );
    assert_eq!(wakes2.load(Ordering::SeqCst), 1, "one wake per answer");

    // The control: no waker, so it falls back to polling while pending.
    let mut s = AppState::default();
    s.palette.providers = WITH_TABLES;
    open_with(&mut s, "#slow");
    let mut rt = poll_only(s);
    rt.frame(DT);
    assert!(rt.state.palette.is_pending() && soon(&rt));
}

#[test]
fn at_lists_the_inventory_targets_and_follows_the_store() {
    let mut s = tabs_scene();
    assert!(
        s.inventory.store.is_empty(),
        "an empty inventory lists nothing"
    );
    open_with(&mut s, "@");
    assert!(s.palette.results.is_empty());

    prime_m0_demo(&mut s);
    open_with(&mut s, "@");
    let rows = &s.palette.results;
    assert_eq!(rows.len(), s.inventory.store.len());
    assert!(rows.iter().all(|it| it.provider == "targets"));
    for t in s.inventory.store.iter() {
        let row = rows
            .iter()
            .find(|it| it.id == t.id.key())
            .unwrap_or_else(|| panic!("no row for {}", t.id));
        assert!(row.status.is_some(), "{} has no status dot", t.id);
        assert!(!row.id.contains('/'), "a row key with /: {}", row.id);
    }
    open_with(&mut s, "@events");
    assert_eq!(
        s.palette.results.first().map(|it| it.title.as_str()),
        Some("events")
    );
}
