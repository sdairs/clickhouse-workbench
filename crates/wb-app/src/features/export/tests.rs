//! `rune::Runtime` tests of export (WB-032): Export ▾ → CSV → the Save dialog → a job in the
//! Exports tab streaming from `FakeClickHouse`; Cancel sends `KILL QUERY` and removes the `.part`
//! file; on a Query API target Parquet is disabled with its reason, and CSV asks about the
//! gateway timeout first.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rune::{Env, Runtime};
use wb_core::{Engine, Location, Protocol, Scope, Update};
use wb_query::export::part_path;
use wb_query::fake::{FakeClickHouse, cassette};
use wb_query::transport::Route;

use super::job::ExportState;
use super::menu;
use crate::features::query::run::{plan, replay};
use crate::features::query::state::RunMode;
use crate::features::results::scenes::decode;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;
const PROJECT: &str = "/home/user/acme";
const HANG_SQL: &str = "SELECT number AS n FROM numbers(1000) WHERE sleepEachRow(0.25) = 0;\n";

fn primed() -> AppState {
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", PROJECT)
        .unwrap_or_else(|e| panic!("m0-demo: {e}"));
    let workers = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("runtime: {e}"));
    s.services.set_runtime(workers);
    let wakes = Arc::new(AtomicUsize::new(0));
    s.services.set_waker(Arc::new(move || {
        wakes.fetch_add(1, Ordering::SeqCst);
    }));
    s
}

/// A query tab on the target named `name`, its one statement replayed with a small result.
fn tab_on(s: &mut AppState, name: &str, route: Route) -> crate::shell::TabId {
    s.query.active_target = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == name)
        .map(|t| t.id.clone());
    let id = crate::features::query::new_tab(s);
    s.completion.enabled = false;
    let t = s.query.tab_mut(id);
    if t.side.pane.is_open() {
        t.side.pane.toggle();
    }
    t.set_text(HANG_SQL);
    t.edit.focused = false;
    let planned = plan(HANG_SQL, 0..0, 0, RunMode::All);
    replay(
        s,
        id,
        planned,
        route,
        vec![decode("[\"n\"]\n[\"UInt64\"]\n[0]\n[1]\n", 100, None)],
    );
    id
}

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(DT);
    rt
}

fn click(rt: &mut Runtime<AppState>, k: &str) {
    let (x, y) = rt.find(k).unwrap_or_else(|| panic!("no {k}"));
    rt.pointer_move(x, y);
    rt.frame(DT);
    rt.pointer_down(x, y);
    rt.frame(DT);
    rt.pointer_up(x, y);
    rt.frame(DT);
}

fn wait(rt: &mut Runtime<AppState>, what: &str, f: impl Fn(&AppState) -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        rt.frame(DT);
        if f(&rt.state) {
            rt.frame(DT);
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn export_csv_runs_as_a_job_and_cancel_kills_it_and_removes_the_part_file() {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("{e}"));
    let dir = wb_chctl::fake::fixtures_dir().join("http/handwritten");
    let cs = cassette::load(&dir.join("export-csv-hang.json")).unwrap_or_else(|e| panic!("{e}"));
    let fake = tokio.block_on(FakeClickHouse::with(cs));
    let mut s = primed();
    // Point the local servers' HTTP endpoints at the fake.
    let targets: Vec<_> = s
        .inventory
        .store
        .iter()
        .filter(|t| t.kind == Engine::ClickHouse && matches!(t.location, Location::Local { .. }))
        .cloned()
        .map(|mut t| {
            for e in &mut t.endpoints {
                if e.protocol == Protocol::Http {
                    e.port = fake.port();
                }
            }
            t
        })
        .collect();
    s.inventory.store.apply(Update {
        scope: Scope::LocalProject {
            project: PathBuf::from(PROJECT),
            engine: Engine::ClickHouse,
        },
        targets,
        at: 0.0,
    });
    tab_on(&mut s, "default", Route::Http);
    let mut rt = runtime(s);

    click(&mut rt, menu::BUTTON_KEY);
    assert!(rt.find("export/menu").is_some(), "Export ▾ opens the menu");
    click(&mut rt, "export/format/csv");
    assert!(
        rt.find("export/menu").is_none(),
        "picking a format closes the menu"
    );
    assert!(rt.file_dialog().is_some(), "CSV asks where to save");
    let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let path = tmp.path().join("numbers.csv");
    rt.resolve_file_dialog(Some(path.clone()))
        .unwrap_or_else(|e| panic!("{e:?}"));
    rt.frame(DT);
    rt.frame(DT);
    assert_eq!(rt.state.export.jobs.len(), 1, "a job started");
    assert!(
        rt.find("export/job/1").is_some(),
        "the Exports tab shows it"
    );
    let part = part_path(&path);
    // The sink holds back its tail, so the bytes show in the job before they reach the file.
    wait(&mut rt, "the first bytes", |s| {
        part.exists() && s.export.job(1).is_some_and(|j| j.progress.bytes > 0)
    });
    let req = fake
        .requests()
        .into_iter()
        .find(|r| r.body.contains("sleepEachRow"))
        .unwrap_or_else(|| panic!("no export request"));
    assert_eq!(req.param("default_format"), Some("CSVWithNames"));
    assert_eq!(req.param("session_id"), None, "exports are sessionless");

    // Down and up in one frame: the row re-renders as progress lands.
    let (cx, cy) = rt
        .find("export/job/1/cancel")
        .unwrap_or_else(|| panic!("no cancel"));
    rt.pointer_move(cx, cy);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    wait(&mut rt, "the export to stop", |s| {
        s.export
            .job(1)
            .is_some_and(|j| j.state != ExportState::Running)
    });
    let j = rt.state.export.job(1).unwrap_or_else(|| panic!("job 1"));
    assert_eq!(j.state, ExportState::Cancelled);
    let kill = fake
        .requests()
        .into_iter()
        .find(|r| r.is_kill())
        .unwrap_or_else(|| panic!("no KILL QUERY"));
    assert_eq!(kill.param("param_qid"), Some(j.query_id.as_str()));
    assert!(!part.exists(), "the .part file is removed");
    assert!(!path.exists(), "no file is left");
}

#[test]
fn on_the_query_api_parquet_is_disabled_and_csv_warns_first() {
    let mut s = primed();
    tab_on(&mut s, "analytics", Route::QueryApi);
    let mut rt = runtime(s);
    click(&mut rt, menu::BUTTON_KEY);
    let item = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("export/format/parquet"))
        .unwrap_or_else(|| panic!("no Parquet item"));
    assert_eq!(item.help.as_deref(), Some(menu::NEEDS_HTTP));
    click(&mut rt, "export/format/parquet");
    assert!(rt.file_dialog().is_none(), "a disabled format does nothing");
    if rt.find("export/menu").is_none() {
        click(&mut rt, menu::BUTTON_KEY);
    }

    click(&mut rt, "export/format/csv");
    let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    rt.resolve_file_dialog(Some(tmp.path().join("q.csv")))
        .unwrap_or_else(|e| panic!("{e:?}"));
    rt.frame(DT);
    rt.frame(DT);
    assert!(
        rt.find("export/warning").is_some(),
        "the gateway warning shows"
    );
    assert!(
        rt.state.export.jobs.is_empty(),
        "nothing starts before it is confirmed"
    );
    click(&mut rt, "export/warning/cancel");
    assert!(rt.find("export/warning").is_none());
    assert!(rt.state.export.jobs.is_empty());
}

#[test]
fn a_statement_with_its_own_format_cannot_be_exported() {
    let mut s = primed();
    let id = tab_on(&mut s, "default", Route::Http);
    let e = &s.query.tabs[&id].results.entries[0];
    assert_eq!(menu::statement_reason(e), None);
    let mut e2 = crate::features::results::ResultEntry::new(
        "SELECT 1 FORMAT CSV".into(),
        wb_query::split::StatementKind::Select,
        0..19,
    );
    assert_eq!(menu::statement_reason(&e2), Some(menu::OWN_FORMAT));
    e2.kind = wb_query::split::StatementKind::Insert;
    assert_eq!(menu::statement_reason(&e2), Some(menu::NO_ROWS));
}

/// FU-11 item 14: a failed row's Retry runs the same export again; a Table page's Export uses
/// the generated SELECT without paging.
#[test]
fn a_failed_export_retries_and_the_table_exports_unpaged() {
    let mut s = AppState::default();
    crate::features::table::scenes::data(&mut s);
    let p = s
        .table
        .pages
        .values()
        .next()
        .unwrap_or_else(|| panic!("no page"));
    let src =
        crate::features::table::data::export_source(&s, p).unwrap_or_else(|| panic!("no source"));
    assert!(
        !src.sql.contains("LIMIT") && !src.sql.contains("OFFSET"),
        "{}",
        src.sql
    );
    // No runtime here: the export fails at once ("The target isn't available"); Retry starts
    // another from the same source.
    let id = super::job::start(
        &mut s,
        src,
        wb_query::export::ExportFormat::Csv,
        PathBuf::from("/fixture/acme/events.csv"),
    );
    assert_eq!(s.export.job(id).map(|j| j.state), Some(ExportState::Failed));
    super::job::retry(&mut s, id);
    assert_eq!(s.export.jobs.len(), 2);
    assert!(s.export.jobs[1].source.is_some());
}

/// FU-11 item 14: the export-failed scene's job carries its source, so its Retry is live.
#[test]
fn the_failed_scene_can_retry() {
    let mut s = AppState::default();
    super::scenes::failed(&mut s);
    let j = s
        .export
        .jobs
        .iter()
        .find(|j| j.state == ExportState::Failed)
        .unwrap_or_else(|| panic!("no failed job"));
    assert!(j.source.is_some(), "Retry is disabled with no source");
}
