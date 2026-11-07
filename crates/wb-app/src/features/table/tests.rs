//! `rune::Runtime` tests of the Table page (WB-033) on `FakeClickHouse` with the captured
//! `table-*` cassettes over `HttpDirect`, m0-demo's `default`: a filter goes out as `param_f0`,
//! Next asks `OFFSET 200`, a header click orders on the server from page 1; ⌘E on the schema
//! tree's object opens one tab and re-activates it; the page saves and restores.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_query::fake::{FakeClickHouse, RecordedRequest, cassette};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::transport::{Resolved, Route};

use super::sql::FilterOp;
use super::{KIND, Load, SubTab, Total, open};
use crate::feature::Selection;
use crate::shell::TabId;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

struct Rig {
    rt: Runtime<AppState>,
    /// The app clock: frames only move forward.
    t: f64,
    fake: FakeClickHouse,
    _tokio: tokio::runtime::Runtime,
}

fn cassettes() -> Vec<wb_query::fake::Cassette> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/http/26.9");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.starts_with("table-")
                    && n != "table-merges-events.json"
                    && n != "table-mutations-events.json"
            })
        })
        .collect();
    files.sort();
    files
        .iter()
        .flat_map(|f| cassette::load(f).unwrap())
        .collect()
}

/// m0-demo with every query going to a `FakeClickHouse` over `HttpDirect`; `setup` runs before
/// the first frame.
fn rig(setup: impl FnOnce(&mut AppState)) -> Rig {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let fake = tokio.block_on(FakeClickHouse::with(cassettes()));
    let http = Arc::new(HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap());
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", super::scenes::PROJECT).unwrap();
    s.query.resolver = Arc::new(move |_t| {
        Ok(Resolved {
            transport: http.clone(),
            route: Route::Http,
            wakes: false,
        })
    });
    s.table.exec = Some(tokio.handle().clone());
    s.query.active_target = Some(default(&s));
    setup(&mut s);
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    Rig {
        rt,
        t: 0.0,
        fake,
        _tokio: tokio,
    }
}

fn default(s: &AppState) -> wb_core::TargetId {
    s.inventory
        .store
        .iter()
        .find(|t| t.display_name == "default")
        .map(|t| t.id.clone())
        .unwrap()
}

impl Rig {
    fn frame(&mut self) {
        self.t += DT;
        self.rt.frame(self.t);
    }

    fn until(&mut self, what: &str, f: impl Fn(&AppState) -> bool) {
        for _ in 0..800 {
            self.frame();
            if f(&self.rt.state) {
                self.frame();
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let dbg: Vec<String> = self
            .rt
            .state
            .table
            .pages
            .values()
            .map(|p| {
                format!(
                    "filters={:?} draft={} status={:?} stale={} total={:?} sql={}",
                    p.data.query.filters,
                    p.data.draft.is_some(),
                    p.data.status,
                    p.data.stale,
                    p.data.total,
                    p.data.sql
                )
            })
            .collect();
        panic!("never reached: {what}: {dbg:?}");
    }

    fn click(&mut self, k: &str) {
        let (x, y) = self.rt.find(k).unwrap_or_else(|| panic!("no {k}"));
        self.rt.pointer_move(x, y);
        self.frame();
        self.rt.pointer_down(x, y);
        self.frame();
        self.rt.pointer_up(x, y);
        self.frame();
    }

    fn pages(&self) -> Vec<RecordedRequest> {
        self.fake
            .requests()
            .into_iter()
            .filter(|r| r.body.contains("/* chwb:table */ SELECT * FROM"))
            .collect()
    }

    fn page(&self, tab: TabId) -> &super::TablePage {
        &self.rt.state.table.pages[&tab]
    }

    fn landed(&mut self, tab: TabId, what: &str, f: impl Fn(&super::TablePage) -> bool) {
        self.until(what, move |s| {
            s.table
                .pages
                .get(&tab)
                .is_some_and(|p| p.data.status == Load::Ready(()) && !p.data.stale && f(p))
        });
    }
}

#[test]
fn a_filter_binds_a_parameter_next_pages_and_a_header_click_orders_on_the_server() {
    let mut tab = TabId(0);
    let mut r = rig(|s| {
        let t = default(s);
        tab = open(s, t, "analytics", "events");
    });
    r.landed(tab, "the first page", |p| p.data.entry.is_some());
    assert_eq!(
        r.pages().last().map(|q| q.body.clone()).unwrap_or_default(),
        "/* chwb:table */ SELECT * FROM analytics.`events` ORDER BY kind, user_id, ts LIMIT 200 OFFSET 0"
    );
    assert!(matches!(r.page(tab).data.total, Total::Rows(4800)));
    // Every query but the transport's own probe is a Table page query.
    let untagged: Vec<String> = r
        .fake
        .requests()
        .iter()
        .filter(|q| {
            !q.body.starts_with("/* chwb:table */ ") && !q.body.starts_with("/* chwb:probe */ ")
        })
        .map(|q| q.body.clone())
        .collect();
    assert!(untagged.is_empty(), "{untagged:?}");

    // + Filter, status = paid, Add.
    r.click("table/data/add-filter");
    // The pickers are rune_kit Selects; the draft is set as their choices would set it.
    r.rt.update(|s, _| {
        let d = s.table.pages.get_mut(&tab).unwrap().data.draft.as_mut();
        let d = d.expect("the draft is open");
        d.column = "status".into();
        d.op = Some(FilterOp::Eq);
        d.value = rune::TextEdit::new("paid");
    });
    r.frame();
    r.click("table/data/draft/add");
    r.landed(tab, "the filtered page", |p| {
        p.data.sql.contains("WHERE") && p.data.total == Total::Rows(1600)
    });
    let filtered = r.pages();
    let q = filtered
        .iter()
        .rev()
        .find(|q| q.body.contains("WHERE"))
        .unwrap();
    assert_eq!(q.param("param_f0"), Some("paid"));
    assert!(
        q.body.ends_with(
            "SELECT * FROM analytics.`events` WHERE status = {f0:String} ORDER BY kind, user_id, ts LIMIT 200 OFFSET 0"
        ),
        "{}",
        q.body
    );
    assert!(
        r.fake.requests().iter().any(|q| q
            .body
            .contains("SELECT count() FROM analytics.`events` WHERE status = {f0:String}")
            && q.param("param_f0") == Some("paid")),
        "the filtered count"
    );
    assert!(r.rt.find("table/data/filter/0").is_some(), "the chip");

    // Next asks for OFFSET 200.
    r.click("table/data/next");
    r.landed(tab, "page 2", |p| p.data.query.page == 1);
    let last = r.pages().last().cloned().unwrap();
    assert!(last.body.ends_with("LIMIT 200 OFFSET 200"), "{}", last.body);
    assert_eq!(last.param("param_f0"), Some("paid"));

    // A header click orders on the server and goes back to page 1.
    let before = r.pages().len();
    r.click("header/c1");
    r.landed(tab, "the ordered page", |p| {
        p.data.query.order.is_some() && p.data.query.page == 0
    });
    let pages = r.pages();
    assert_eq!(pages.len(), before + 1, "one new page request");
    let last = pages.last().unwrap();
    assert!(
        last.body
            .ends_with("WHERE status = {f0:String} ORDER BY user_id ASC LIMIT 200 OFFSET 0"),
        "{}",
        last.body
    );
    assert_eq!(r.page(tab).data.query.page, 0);
}

#[test]
fn cmd_e_on_the_schema_tree_opens_one_table_tab_and_reactivates_it() {
    let mut query_tab = TabId(0);
    let mut r = rig(|s| {
        query_tab = crate::features::query::new_tab(s);
        let t = s.query.tab_mut(query_tab);
        t.side.selected = Some(crate::features::schema::ID.into());
    });
    r.until("the schema follows the query tab", |s| {
        s.schema.current.is_some()
    });
    r.rt.state.shell.selection = Selection::Item {
        feature: crate::features::schema::ID,
        id: "obj/analytics/events".into(),
    };
    let cmd_e = |r: &mut Rig| {
        r.rt.key(KeyEvent {
            key: Key::Command('e'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        r.frame();
    };
    let tables = |s: &AppState| s.shell.tabs.iter().filter(|t| t.kind == KIND).count();
    cmd_e(&mut r);
    assert_eq!(tables(&r.rt.state), 1);
    let id = super::active(&r.rt.state).expect("the table tab is active");
    let p = r.page(id);
    assert_eq!((p.db.as_str(), p.name.as_str()), ("analytics", "events"));
    assert_eq!(p.target, default(&r.rt.state));
    // Back on the query tab, ⌘E re-activates the same tab.
    r.rt.state.shell.tabs.activate(query_tab);
    r.until("the schema follows the query tab again", |s| {
        s.schema.current.is_some()
    });
    cmd_e(&mut r);
    assert_eq!(tables(&r.rt.state), 1, "still one table tab");
    assert_eq!(super::active(&r.rt.state), Some(id));
    // And the schema inspector's Open table does the same.
    let t = default(&r.rt.state);
    crate::features::table::open(&mut r.rt.state, t, "analytics", "events");
    assert_eq!(tables(&r.rt.state), 1);
}

#[test]
fn a_page_saves_and_restores_its_view() {
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", super::scenes::PROJECT).unwrap();
    let t = default(&s);
    let id = open(&mut s, t.clone(), "analytics", "events");
    {
        let p = s.table.pages.get_mut(&id).unwrap();
        p.subtab = SubTab::Parts;
        p.data.query.filters.push(super::sql::Filter {
            column: "status".into(),
            op: FilterOp::In,
            value: "paid, refunded".into(),
        });
        p.data.query.order = Some(("ts".into(), rune_kit::SortDir::Descending));
        p.data.query.page_size = 500;
        p.data.query.sample = Some(0.25);
        p.data.query.final_ = true;
    }
    let spec = crate::feature::tab_spec(KIND).unwrap();
    let v = (spec.save)(&s, id).unwrap();
    assert_eq!(v["database"], "analytics");
    assert_eq!(v["subtab"], "parts");
    let fresh = TabId(99);
    assert!((spec.restore)(&mut s, fresh, &v));
    let a = &s.table.pages[&id];
    let b = &s.table.pages[&fresh];
    assert_eq!(a.data.query, b.data.query);
    assert_eq!((b.target.clone(), b.subtab), (t, SubTab::Parts));
}
