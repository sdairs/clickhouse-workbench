//! `rune::Runtime` tests of completion (WB-030) on `FakeClickHouse` with WB-029's captured
//! `catalog-*` and the 26.9 `completion-*` cassettes, over the `m0-demo` inventory: the popup
//! opening from typing with the editor keeping focus, keys moving and accepting, Esc and ⌃Space.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_query::complete::ItemKind;
use wb_query::fake::{Cassette, FakeClickHouse, cassette};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::transport::{Resolved, Route};

use super::Base;
use crate::shell::TabId;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

struct Rig {
    rt: Runtime<AppState>,
    fake: FakeClickHouse,
    tab: TabId,
    t: f64,
    _tokio: tokio::runtime::Runtime,
}

fn cassettes() -> Vec<Cassette> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/http/26.9");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("catalog-") || n.starts_with("completion-"))
        })
        .collect();
    files.sort();
    files
        .iter()
        .flat_map(|f| cassette::load(f).unwrap())
        .collect()
}

/// m0-demo with a query tab on `default` (database `analytics`, side pane closed), every query
/// going to a `FakeClickHouse` over `HttpDirect`, the editor clicked into focus.
fn rig() -> Rig {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let fake = tokio.block_on(FakeClickHouse::with(cassettes()));
    let http = Arc::new(HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap());
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", "/home/user/acme").unwrap();
    s.query.resolver = Arc::new(move |_t| {
        Ok(Resolved {
            transport: http.clone(),
            route: Route::Http,
            wakes: false,
        })
    });
    s.schema.exec = Some(tokio.handle().clone());
    s.query.active_target = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == "default")
        .map(|t| t.id.clone());
    let tab = crate::features::query::new_tab(&mut s);
    s.query.tab_mut(tab).database = Some("analytics".into());
    // Typing tests close WB-029's side pane (open by default) first.
    let pane = &mut s.query.tab_mut(tab).side.pane;
    if pane.is_open() {
        pane.toggle();
    }
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(DT);
    let mut r = Rig {
        rt,
        fake,
        tab,
        t: DT,
        _tokio: tokio,
    };
    r.click("query/editor-input");
    r
}

impl Rig {
    fn frame(&mut self) {
        self.t += DT;
        self.rt.frame(self.t);
    }

    fn click(&mut self, k: &str) {
        let (x, y) = self.rt.find(k).unwrap_or_else(|| panic!("no {k}"));
        self.rt.pointer_down(x, y);
        self.frame();
        self.rt.pointer_up(x, y);
        self.frame();
    }

    fn key(&mut self, key: Key, f: impl FnOnce(&mut Mods)) {
        let mut mods = Mods::default();
        f(&mut mods);
        self.rt.key(KeyEvent { key, mods });
        self.frame();
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.key(Key::Text(c.to_string()), |_| {});
        }
    }

    /// Frames (and real time, for the workers) until `f` holds.
    fn until(&mut self, what: &str, f: impl Fn(&AppState) -> bool) {
        for _ in 0..600 {
            self.frame();
            if f(&self.rt.state) {
                self.frame();
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never reached: {what}");
    }

    fn text(&self) -> String {
        self.rt.state.query.tabs[&self.tab].edit.text.clone()
    }

    fn focused_key(&self) -> Option<String> {
        self.rt
            .elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key)
    }

    fn labels(&self) -> Vec<String> {
        self.rt
            .state
            .completion
            .items
            .iter()
            .map(|c| c.label.clone())
            .collect()
    }

    fn popup_shown(&self) -> bool {
        self.rt.find("completion/popup-content").is_some()
    }
}

#[test]
fn typing_after_from_offers_the_tab_databases_tables_and_return_accepts() {
    let mut r = rig();
    let focus = r.focused_key();
    assert_eq!(focus.as_deref(), Some("query/editor-input"));
    r.type_text("SELECT * FROM ev");
    r.until("events offered", |s| {
        s.completion.open
            && s.completion
                .items
                .first()
                .is_some_and(|c| c.label == "events")
    });
    assert!(r.popup_shown(), "the popup is drawn");
    assert!(r.rt.find("completion/popup-option-0").is_some());
    // After FROM only row sources: tables, table functions (`eval` is one) and databases.
    let kinds: Vec<ItemKind> = r.rt.state.completion.items.iter().map(|c| c.kind).collect();
    assert!(
        kinds.iter().all(|k| matches!(
            k,
            ItemKind::Table | ItemKind::TableFunction | ItemKind::Database
        )),
        "{kinds:?}"
    );
    for c in &r.rt.state.completion.items {
        if c.kind == ItemKind::TableFunction {
            assert_eq!(super::popup::badge_word(c.kind), "tf", "{}", c.label);
        }
    }
    assert_eq!(r.focused_key(), focus, "the popup takes no focus");
    // The version-level index loaded once through the transport, marked as completion.
    let target = r.rt.state.query.tabs[&r.tab].target.clone().unwrap();
    r.until("the index", |s| {
        matches!(s.completion.bases.get(&target), Some(Base::Ready(_)))
    });
    let marked = r
        .fake
        .requests()
        .iter()
        .filter(|q| {
            q.body
                .starts_with("/* chwb:completion */ SELECT table, name")
        })
        .count();
    assert_eq!(marked, 1, "one probe");
    r.until("events still first", |s| {
        s.completion
            .items
            .first()
            .is_some_and(|c| c.label == "events")
    });
    r.key(Key::Down, |_| {});
    assert_eq!(r.rt.state.completion.active, Some(0));
    assert_eq!(r.focused_key(), focus);
    r.key(Key::Enter, |_| {});
    assert_eq!(r.text(), "SELECT * FROM events");
    assert!(!r.rt.state.completion.open, "accepting closes it");
    assert_eq!(r.focused_key(), focus, "the editor kept focus throughout");
    // It stays closed on the word it just completed.
    for _ in 0..10 {
        r.frame();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!r.rt.state.completion.open);
    assert!(!r.popup_shown());
}

#[test]
fn escape_closes_without_editing_and_ctrl_space_reopens() {
    let mut r = rig();
    r.type_text("SELECT tSOH");
    r.until("toStartOfHour offered", |s| {
        s.completion.open
            && s.completion
                .items
                .first()
                .is_some_and(|c| c.label == "toStartOfHour")
    });
    let detail = r.rt.state.completion.items[0].detail.clone();
    assert!(detail.starts_with("toStartOfHour(datetime) — "), "{detail}");
    r.key(Key::Escape, |_| {});
    assert!(!r.rt.state.completion.open);
    assert_eq!(r.text(), "SELECT tSOH");
    r.frame();
    assert!(!r.popup_shown());
    r.key(Key::Text(" ".into()), |m| m.ctrl = true);
    assert_eq!(r.text(), "SELECT tSOH", "⌃Space types nothing");
    r.until("reopened", |s| {
        s.completion.open && !s.completion.items.is_empty()
    });
    assert!(r.rt.state.completion.manual);
    // Tab accepts the first item: a function call with the caret inside.
    r.key(Key::Tab, |_| {});
    assert_eq!(r.text(), "SELECT toStartOfHour()");
    assert_eq!(r.rt.state.query.tabs[&r.tab].edit.focus, 21);
}

#[test]
fn a_qualifier_opens_columns_after_the_dot_and_loads_them() {
    let mut r = rig();
    // The FROM clause after the caret still says what `e` is.
    r.type_text("SELECT e. FROM events e");
    r.key(Key::Escape, |_| {});
    r.rt.state.query.tab_mut(r.tab).edit.set_caret(9);
    r.frame();
    r.key(Key::Text(" ".into()), |m| m.ctrl = true);
    r.until("events' columns", |s| {
        s.completion.items.iter().any(|c| c.label == "user_id")
    });
    assert_eq!(r.labels()[0], "ts");
    let cols = r
        .fake
        .requests()
        .iter()
        .filter(|q| {
            q.body
                .contains("FROM system.columns WHERE database = {db:String}")
        })
        .count();
    assert_eq!(cols, 1, "the columns loaded once");
}

#[test]
fn steps_wrap() {
    assert_eq!(super::step(None, 3, true), Some(0));
    assert_eq!(super::step(None, 3, false), Some(2));
    assert_eq!(super::step(Some(2), 3, true), Some(0));
    assert_eq!(super::step(Some(0), 3, false), Some(2));
    assert_eq!(super::step(None, 0, true), None);
}

#[test]
fn a_decimal_point_is_not_a_qualifier() {
    assert!(super::after_name_dot("SELECT e."));
    assert!(super::after_name_dot("SELECT `my t`."));
    assert!(!super::after_name_dot("SELECT 1."));
    assert!(!super::after_name_dot("SELECT ."));
}
