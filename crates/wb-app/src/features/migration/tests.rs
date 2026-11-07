//! `rune::Runtime` tests of WB-040 on the drift pair (`prod-eu` LEFT, local `default` RIGHT),
//! every target resolving to one `FakeClickHouse` that records requests: Generate → Save… → the
//! file and a query tab on the LEFT holding it, with no statement of it sent (only the new tab's
//! own read-only schema reads reach the server); Cancel in the Save dialog
//! writes and opens nothing; Copy only copies; and a prod LEFT opens its tab read-only (the
//! `migration-query-tab-prod` scene's tree).

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::sync::Arc;

use rune::{Env, Runtime};
use wb_core::TargetId;
use wb_query::fake::FakeClickHouse;
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::transport::{Resolved, Route};

use super::scenes;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

struct Rig {
    rt: Runtime<AppState>,
    fake: FakeClickHouse,
    left: TargetId,
    dir: tempfile::TempDir,
    _tokio: tokio::runtime::Runtime,
}

fn tokio_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1600.0, 900.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(DT);
    rt
}

/// The Compare tab on the drift pair, both sides landed, every query going to one fake server.
fn rig(prod: bool) -> Rig {
    let tokio = tokio_rt();
    let fake = tokio.block_on(FakeClickHouse::with(Vec::new()));
    let mut s = AppState::default();
    let left = scenes::drift_pair(&mut s, prod).expect("the drift pair");
    let http = Arc::new(HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap());
    s.query.resolver = Arc::new(move |_| {
        Ok(Resolved {
            transport: http.clone(),
            route: Route::Http,
            wakes: false,
        })
    });
    s.compare.exec = Some(tokio.handle().clone());
    s.services.set_runtime(tokio_rt());
    let dir = tempfile::tempdir().unwrap();
    Rig {
        rt: runtime(s),
        fake,
        left,
        dir,
        _tokio: tokio,
    }
}

impl Rig {
    fn click(&mut self, key: &str) {
        let (x, y) = self.rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.settle();
    }

    fn settle(&mut self) {
        for _ in 0..10 {
            self.rt.frame(DT);
        }
    }

    fn query_tabs(&self) -> usize {
        self.rt.state.query.tabs.len()
    }

    /// Generate, then Save…: the Save dialog is up.
    fn open_save_dialog(&mut self) {
        assert!(self.rt.state.compare.comparison().is_some());
        self.click("compare/generate");
        assert!(
            self.rt.state.migration.preview.is_some(),
            "Generate opens the preview"
        );
        assert!(self.rt.find("migration/preview").is_some());
        assert!(self.rt.find("migration/preview/counts").is_some());
        self.click("migration/save");
        let (kind, opts) = self.rt.file_dialog().expect("Save… asks where");
        assert_eq!(kind, rune::FileDialogKind::Save);
        let name = opts.file_name.clone().unwrap_or_default();
        assert!(
            name.starts_with("migrate-prod-eu-to-match-default-") && name.ends_with(".sql"),
            "{name}"
        );
        // Generating and previewing sent nothing at all.
        assert!(
            self.fake.requests().is_empty(),
            "{:?}",
            self.fake.requests()
        );
        // The active project's folder.
        assert_eq!(
            opts.directory.as_deref(),
            self.rt.state.projects.active_path()
        );
    }
}

#[test]
fn saving_opens_the_file_in_a_query_tab_on_the_left_and_sends_nothing() {
    let mut r = rig(false);
    let before = r.query_tabs();
    r.open_save_dialog();
    let path = r.dir.path().join("migrate.sql");
    r.rt.resolve_file_dialog(Some(path.clone())).unwrap();
    r.settle();

    let file = std::fs::read_to_string(&path).expect("the script was written");
    assert!(file.starts_with("-- ClickHouse Workbench migration (generated, not run)\n"));
    assert!(r.rt.state.migration.preview.is_none(), "the preview closed");
    assert_eq!(r.query_tabs(), before + 1, "one query tab opened");
    let id = crate::features::query::active(&r.rt.state).expect("the query tab is active");
    let t = &r.rt.state.query.tabs[&id];
    assert_eq!(t.target.as_ref(), Some(&r.left), "bound to the LEFT target");
    assert_eq!(t.edit.text, file, "holding the file's text");
    assert_eq!(t.file.as_ref().map(|f| f.path.clone()), Some(path));
    assert!(!t.dirty(), "saved: no unsaved dot");
    assert_eq!((t.edit.anchor, t.edit.focus), (0, 0), "cursor at line 1");
    assert!(!t.running() && t.results.entries.is_empty(), "nothing ran");
    // No statement of the script reached the target. The new tab's schema pane (WB-029) reads
    // the target's catalog as every query tab does: tagged, read-only reads, nothing else.
    for _ in 0..30 {
        r.rt.frame(DT);
    }
    for q in r.fake.requests() {
        assert!(
            q.body.starts_with("/* chwb:probe */ ") || q.body.starts_with("/* chwb:schema */ "),
            "not the schema pane's read: {}",
            q.body
        );
        assert!(
            q.body.contains("SELECT ") && !q.body.contains("ALTER "),
            "{}",
            q.body
        );
        assert_eq!(q.param("readonly"), Some("2"), "{}", q.body);
    }
}

#[test]
fn cancelling_the_save_dialog_writes_nothing_and_opens_nothing() {
    let mut r = rig(false);
    let before = r.query_tabs();
    r.open_save_dialog();
    r.rt.resolve_file_dialog(None).unwrap();
    r.settle();
    assert_eq!(r.query_tabs(), before, "no tab opened");
    assert_eq!(
        std::fs::read_dir(r.dir.path()).unwrap().count(),
        0,
        "no file written"
    );
    assert!(r.rt.state.migration.preview.is_some(), "the preview stays");
    r.click("migration/cancel");
    assert!(r.rt.state.migration.preview.is_none());
    assert!(r.fake.requests().is_empty());
}

#[test]
fn copy_puts_the_script_on_the_clipboard_and_opens_nothing() {
    let clip = rune::clipboard::memory();
    let mut r = rig(false);
    r.rt.use_clipboard(&clip);
    let before = r.query_tabs();
    r.click("compare/generate");
    let sql = r.rt.state.migration.preview.as_ref().unwrap().sql.clone();
    r.click("migration/copy");
    assert_eq!(clip.content().map(|c| c.text().to_owned()), Some(sql));
    assert_eq!(r.query_tabs(), before);
    assert!(r.rt.file_dialog().is_none());
}

#[test]
fn the_generate_button_names_the_direction() {
    let r = rig(false);
    let e =
        r.rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("compare/generate"))
            .unwrap();
    assert_eq!(
        e.help.as_deref(),
        Some("Script to make prod-eu match default (never run by itself)")
    );
}

#[test]
fn a_prod_left_opens_the_tab_read_only() {
    let mut s = AppState::default();
    scenes::query_tab_prod(&mut s);
    let rt = runtime(s);
    let id = crate::features::query::active(&rt.state).expect("the query tab");
    let t = &rt.state.query.tabs[&id];
    let left = crate::features::compare::scenes::find(&rt.state, "prod-eu").unwrap();
    assert_eq!(t.target.as_ref(), Some(&left));
    // WB-049's frame and lock chip, locked.
    assert!(rt.find("prodsafety/frame").is_some(), "the red frame");
    let lock = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("prodsafety/lock"))
        .expect("the lock chip");
    assert_eq!(lock.label.as_deref(), Some("read-only"));
    assert_eq!(
        rt.state.prodsafety.unlock(id),
        wb_core::safety::query::Unlock::Locked
    );
}
