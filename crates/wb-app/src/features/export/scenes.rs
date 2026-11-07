//! The export scenes (WB-032), on WB-032's hourly-counts chart scene data: `export-menu` (the
//! menu open over a local result), `export-parquet-disabled` (a Cloud service on the Query API:
//! Parquet greyed out with its reason), `export-job-running` (the Exports tab with a running
//! export), `export-done-toast` (a finished export and its toast) and `export-failed` (a
//! mid-stream server error).

use std::path::PathBuf;

use wb_query::export::{ExportDone, ExportFormat, ExportProgress};
use wb_query::transport::Route;

use super::job::{ExportJob, ExportState, REVEAL, done_summary};
use super::{DOCK_ID, menu};
use crate::features::chart::scenes::{HOURLY_SQL, hourly};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;

/// The hourly-counts result, on the Results pane.
fn result(s: &mut AppState) -> crate::shell::TabId {
    let id = crate::features::chart::scenes::show(s, HOURLY_SQL, &hourly());
    for e in &mut s.query.tab_mut(id).results.entries {
        e.pane = None;
    }
    s.chart.entries.clear();
    id
}

pub fn menu(s: &mut AppState) {
    let id = result(s);
    menu::open_for_tab(s, id, menu::BUTTON_KEY);
}

pub fn parquet_disabled(s: &mut AppState) {
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", "/fixture/acme") {
        s.services.error = Some(format!("m0-demo: {e}"));
    }
    // `analytics`: a running Cloud service with no password, so the Query API route.
    s.query.active_target = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == "analytics")
        .map(|t| t.id.clone());
    let id = crate::features::query::new_tab(s);
    let t = s.query.tab_mut(id);
    if t.side.pane.is_open() {
        t.side.pane.toggle();
    }
    t.set_text(HOURLY_SQL);
    t.edit.focused = false;
    let planned = crate::features::query::run::plan(
        HOURLY_SQL,
        0..0,
        0,
        crate::features::query::state::RunMode::All,
    );
    crate::features::query::run::replay(
        s,
        id,
        planned,
        Route::QueryApi,
        vec![crate::features::results::scenes::decode(
            &hourly(),
            100_000,
            None,
        )],
    );
    menu::open_for_tab(s, id, menu::BUTTON_KEY);
}

fn job(s: &mut AppState, file: &str, f: ExportFormat, state: ExportState, bytes: u64) -> u64 {
    let id = s.export.next_id;
    s.export.next_id += 1;
    s.export.jobs.push(ExportJob {
        id,
        file: file.into(),
        path: PathBuf::from("/fixture/acme").join(file),
        format: f,
        target_name: "default".into(),
        route: Some(Route::Http),
        query_id: format!("00000000-0000-4000-8000-{id:012}"),
        state,
        progress: ExportProgress {
            bytes,
            read_rows: Some(18_400_000),
            elapsed: std::time::Duration::from_secs(14),
        },
        started: -14.0,
        secs: (state != ExportState::Running).then_some(14.0),
        done: None,
        error: None,
        cancel: None,
        // The active result's source, as the menu would have built it, so a scene's Retry is
        // live (FU-11 item 14).
        source: menu::active_source(s).ok(),
    });
    s.shell.dock.open = true;
    s.shell.dock.active = Some(DOCK_ID.to_owned());
    s.shell.sync();
    id
}

pub fn job_running(s: &mut AppState) {
    result(s);
    job(
        s,
        "query-1-20261106-090112.csv",
        ExportFormat::Csv,
        ExportState::Done,
        912_384,
    );
    job(
        s,
        "orders-20261106-091544.parquet",
        ExportFormat::Parquet,
        ExportState::Running,
        1_288_490_188,
    );
}

pub fn done_toast(s: &mut AppState) {
    result(s);
    let id = job(
        s,
        "orders-20261106-091544.parquet",
        ExportFormat::Parquet,
        ExportState::Done,
        2_254_857_830,
    );
    if let Some(j) = s.export.jobs.iter_mut().find(|j| j.id == id) {
        j.done = Some(ExportDone {
            path: j.path.clone(),
            bytes: 2_254_857_830,
            rows: Some(40_123_456),
            elapsed: std::time::Duration::from_secs(14),
        });
        s.toasts.push(ToastSpec {
            key: format!("export-{id}"),
            title: j.title(),
            body: Some(done_summary(j)),
            kind: ToastKind::Success,
            action: Some((REVEAL, "export.reveal")),
        });
    }
}

pub fn failed(s: &mut AppState) {
    result(s);
    let id = job(
        s,
        "boom-20261106-092003.csv",
        ExportFormat::Csv,
        ExportState::Failed,
        48_211,
    );
    if let Some(j) = s.export.jobs.iter_mut().find(|j| j.id == id) {
        let msg = "The server reported an error at the end of the stream: Code 395: boom: while executing 'FUNCTION throwIf(…)'";
        j.error = Some(msg.into());
        s.toasts.push(ToastSpec {
            key: format!("export-{id}"),
            title: j.title(),
            body: Some(format!("Failed: {msg} No file was written.")),
            kind: ToastKind::Failure,
            action: None,
        });
    }
}
