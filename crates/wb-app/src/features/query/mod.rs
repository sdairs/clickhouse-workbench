//! `query`: SQL editor tabs (WB-025). Tab kind `"query"`: a target chip and database over a
//! ClickHouse-highlighted editor, run statement-under-caret / selection / all on WB-024's
//! transports (installed by `conn::wire`: `HttpDirect`, or the Query API for a Cloud service
//! without a password), `.sql` open and save, unsaved state, and the error position marked in
//! the editor. Runs spawn on Services' runtime and wake the UI through its waker. Results are
//! WB-026's (`features/results/`); the finished-run log (`QueryFeatureState::finished`) is what
//! history, schema and activity read.
//!
//! Keys: `query/tab/<id>`, `query/header`, `query/target` (+ `query/target-chip`,
//! `query/target-name`), `query/database`, `query/route`, `query/run`, `query/run-all`,
//! `query/fix`, `query/not-ready`, `query/editor` (field `query/editor-input`),
//! `query/status-bar`, `query/error-mark`, WB-027's status line and cancel (`status.rs`, `status_view.rs`,
//! `cancel.rs`), `query/enable-query-api` (on the results' Messages), `query/enable-dialog`, `query/overwrite-dialog`.
//!
//! Seams other issues own here (keep them): the tab title goes through
//! `history::saved::title` and the parameters bar (`history::params::bar`) sits above the editor,
//! both WB-028's; `prod_frame` is WB-049's slot. FU-07 disables Run once a run has put the tab on
//! the Query API route while it has parameters ([`run::params_need_direct`]; the worker refuses
//! them there until then; the bar's note shows on the guessed route too), and sends their values
//! as `param_<name>`.

pub mod cancel;
pub mod conn;
pub mod editor;
pub mod files;
pub mod highlight;
pub mod run;
#[cfg(test)]
mod scene_tests;
pub mod scenes;
pub mod side_pane;
pub mod side_panes;
pub mod state;
pub mod status;
pub mod status_scenes;
#[cfg(test)]
mod status_tests;
pub mod status_view;
pub mod target_chip;
#[cfg(test)]
mod tests;

use rune::{Cx, El, Tx, col, row};
use rune_kit::{Button, ButtonVariant, Dialog};
use serde_json::{Value, json};
use wb_core::{Engine, Location, Status, TargetId};

use crate::action::Action;
use crate::feature::{CloseVerdict, Feature, TabSpec, TabTitle, ViewCtx};
use crate::features::env_tags::badge;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::shell::TabId;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

pub use state::QueryFeatureState;
use state::{EnableApi, PERSIST_LIMIT, PlannedStatement, RunMode};

/// The tab kind.
pub const KIND: &str = "query";

pub static FEATURE: Feature = Feature {
    id: "query",
    tabs: &[TabSpec {
        kind: KIND,
        singleton: false,
        title,
        view,
        save,
        restore,
        close,
    }],
    overlays: Some(overlays),
    poll: Some(poll),
    ..Feature::NONE
};

/// The active tab, when it is a query tab.
pub fn active(s: &AppState) -> Option<TabId> {
    let id = s.shell.tabs.active()?;
    (s.shell.tabs.get(id)?.kind == KIND).then_some(id)
}

fn has_query_tab(s: &AppState) -> Result<(), &'static str> {
    active(s).map(|_| ()).ok_or("no query tab is active")
}

/// Run and Run all: a query tab, and not parameters on the Query API route (FU-07).
fn can_run(s: &AppState) -> Result<(), &'static str> {
    let id = active(s).ok_or("no query tab is active")?;
    if run::params_need_direct(s, id) {
        return Err(crate::features::history::params::NEEDS_DIRECT);
    }
    Ok(())
}

/// Drops the resolved route of every query tab on `target`, so the next run resolves again: a
/// password was just saved for it, and a tab the Query API refused parameters for (FU-07's
/// "add the service password") may now go over HTTP.
pub fn forget_route(s: &mut AppState, target: &TargetId) {
    let mut changed = false;
    for t in s.query.tabs.values_mut() {
        if t.target.as_ref() == Some(target) && t.route.is_some() {
            t.route = None;
            changed = true;
        }
    }
    if changed {
        s.shell.generation += 1;
    }
}

fn on_active(s: &mut AppState, tx: &mut Tx, f: fn(&mut AppState, TabId, &mut Tx)) {
    if let Some(id) = active(s) {
        f(s, id, tx);
    }
}

pub static NEW_TAB: Action = Action {
    id: "query.new_tab",
    title: "New query tab",
    section: "Query",
    keywords: &["sql", "editor"],
    shortcut: Some("cmd+t"),
    run: |s, _| {
        new_full_width_tab(s);
    },
    ..Action::BASE
};

pub static OPEN: Action = Action {
    id: "query.open",
    title: "Open SQL file…",
    section: "Query",
    keywords: &["file", "load"],
    shortcut: Some("cmd+o"),
    run: files::open,
    ..Action::BASE
};

pub static RUN: Action = Action {
    id: "query.run",
    title: "Run statement",
    section: "Query",
    keywords: &["execute", "selection", "cursor"],
    shortcut: Some("cmd+enter"),
    enabled: can_run,
    run: |s, tx| {
        on_active(s, tx, |s, id, tx| {
            run::start(s, id, RunMode::Current, tx);
        })
    },
    ..Action::BASE
};

pub static RUN_ALL: Action = Action {
    id: "query.run_all",
    title: "Run all statements",
    section: "Query",
    keywords: &["execute", "file", "script"],
    shortcut: Some("shift+cmd+enter"),
    enabled: can_run,
    run: |s, tx| {
        on_active(s, tx, |s, id, tx| {
            run::start(s, id, RunMode::All, tx);
        })
    },
    ..Action::BASE
};

pub static SAVE: Action = Action {
    id: "query.save",
    title: "Save SQL file",
    section: "Query",
    keywords: &["write", "file"],
    shortcut: Some("cmd+s"),
    enabled: has_query_tab,
    run: |s, tx| on_active(s, tx, files::save),
    ..Action::BASE
};

pub static SAVE_AS: Action = Action {
    id: "query.save_as",
    title: "Save SQL file as…",
    section: "Query",
    keywords: &["write", "file", "rename"],
    shortcut: Some("shift+cmd+s"),
    enabled: has_query_tab,
    run: |s, tx| on_active(s, tx, files::save_as),
    ..Action::BASE
};

pub static TOGGLE_COMMENT: Action = Action {
    id: "query.toggle_comment",
    title: "Toggle line comment",
    section: "Query",
    keywords: &["comment", "--"],
    shortcut: Some("cmd+/"),
    enabled: has_query_tab,
    run: |s, tx| {
        on_active(s, tx, |s, id, _| {
            editor::toggle_comment(&mut s.query.tab_mut(id).edit);
            run::shift_ranges(s, id);
            s.shell.generation += 1;
        })
    },
    ..Action::BASE
};

/// The target a new tab opens on: the active target, else the first running local ClickHouse,
/// else any ClickHouse target.
fn default_target(s: &AppState) -> Option<TargetId> {
    if let Some(t) = &s.query.active_target
        && s.inventory.store.get(t).is_some()
    {
        return Some(t.clone());
    }
    let mut ch: Vec<_> = s
        .inventory
        .store
        .iter()
        .filter(|t| t.kind == Engine::ClickHouse)
        .collect();
    ch.sort_by_key(|t| {
        (
            t.status != Status::Running,
            !matches!(t.location, Location::Local { .. }),
            t.display_name.clone(),
        )
    });
    ch.first().map(|t| t.id.clone())
}

/// Opens a query tab on the active target with its last database, focused.
pub fn new_tab(s: &mut AppState) -> TabId {
    let target = default_target(s);
    let id = s.shell.tabs.open(KIND);
    let number = s.query.next_number;
    s.query.next_number += 1;
    let database = target
        .as_ref()
        .and_then(|t| s.query.last_db.get(t).cloned());
    let t = s.query.tab_mut(id);
    t.number = number;
    t.target = target;
    t.database = database;
    t.edit.focused = true;
    s.shell.sync();
    id
}

/// ⌘T / UX v2: opens a full-width query tab on the active target with the side pane closed.
pub fn new_full_width_tab(s: &mut AppState) -> TabId {
    let target = default_target(s);
    let id = s.shell.tabs.open(KIND);
    let number = s.query.next_number;
    s.query.next_number += 1;
    let database = target
        .as_ref()
        .and_then(|t| s.query.last_db.get(t).cloned());
    let mut tab = state::QueryTab::new();
    tab.number = number;
    tab.target = target;
    tab.database = database;
    tab.edit.focused = true;
    s.query.tabs.insert(id, tab);
    s.shell.sync();
    id
}

fn title(s: &AppState, id: TabId) -> TabTitle {
    let Some(t) = s.query.tabs.get(&id) else {
        return TabTitle::new("Query");
    };
    let tag = t
        .target
        .as_ref()
        .and_then(|tid| s.inventory.store.get(tid))
        .and_then(|target| target.env.as_ref())
        .map(|e| (badge::hue(e), e.label().to_owned()));
    TabTitle {
        text: crate::features::history::saved::title(s, id).unwrap_or_else(|| t.name()),
        dirty: t.dirty(),
        tag,
        busy: t.running(),
    }
}

fn view(s: &AppState, id: TabId, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(tab) = s.query.tabs.get(&id) else {
        return col().key(format!("query/tab/{}", id.key()));
    };
    let header = target_chip::header(s, id, vcx);
    let mut editor_area = col().w_full().grow(1.0).min_h(0.0);
    let prod = match prod_frame(s, id, vcx) {
        Some(edge) => {
            editor_area = editor_area.child(edge);
            true
        }
        None => false,
    };
    let editor_area = editor_area
        .children(editor::endpoint_strip(s, id, vcx))
        .children(crate::features::history::params::bar(s, id, vcx))
        .child(editor::view(id, tab, prod, k))
        .child(editor::status_bar(tab, s.query.now, k));
    let main = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(header)
        .child(
            rune::el()
                .w_full()
                .h(1.0)
                .fill(k.c.border_muted)
                .a11y_hidden(),
        )
        .child(editor_area)
        .child(status::line(s, id, vcx))
        .child(results(s, id, vcx));
    col()
        .key(format!("query/tab/{}", id.key()))
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(side_pane::wrap(s, id, main, vcx))
}

/// WB-049's slot: the prod frame, lock chip and write warning over the editor.
fn prod_frame(s: &AppState, id: TabId, vcx: &mut ViewCtx<'_>) -> Option<El> {
    crate::features::prodsafety::frame(s, id, vcx)
}

/// The results area: WB-026's entries, sub-tabs and grid.
fn results(s: &AppState, id: TabId, vcx: &mut ViewCtx<'_>) -> El {
    crate::features::results::view(s, id, vcx)
}

/// "Enable Query API…" (on the Messages sub-tab of a refused statement): asks first.
pub(crate) fn ask_enable_api(s: &mut AppState, id: TabId) {
    let Some(target) = s.query.tabs.get(&id).and_then(|t| t.target.clone()) else {
        return;
    };
    let service = s
        .inventory
        .store
        .get(&target)
        .map_or_else(|| "this service".to_owned(), |t| t.display_name.clone());
    s.query.enable_api = Some(EnableApi {
        tab: id,
        target,
        service,
    });
}

/// The confirmed "Enable Query API": re-runs the refused statement once without
/// `--no-auto-enable`.
fn confirm_enable_api(s: &mut AppState, tx: &mut Tx) {
    let Some(ask) = s.query.enable_api.take() else {
        return;
    };
    let Some(t) = s.query.tabs.get(&ask.tab) else {
        return;
    };
    let failed = t.results.entries.iter().find(|e| {
        e.is_error()
            && e.error
                .as_ref()
                .is_some_and(wb_query::chctl::refused_auto_enable)
    });
    let Some((range, kind)) = failed.and_then(|e| e.range.clone().map(|r| (r, e.kind))) else {
        return;
    };
    let planned = vec![PlannedStatement {
        range,
        kind,
        raw_format: None,
    }];
    let resolver = s.query.enable_resolver.clone();
    run::start_plan(s, ask.tab, planned, resolver, tx);
}

fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    if let Some(ask) = &s.query.enable_api {
        let buttons = row()
            .gap(8.0)
            .child(
                Button::new("Cancel")
                    .on_press(|s: &mut AppState| s.query.enable_api = None)
                    .build(k)
                    .key("query/enable-cancel"),
            )
            .child(
                Button::new("Enable and run")
                    .variant(ButtonVariant::Warning)
                    .on_press_tx(confirm_enable_api)
                    .build(k)
                    .key("query/enable-confirm"),
            );
        Dialog::new("query/enable-dialog", "Enable Query API?")
            .open(true)
            .description(format!(
                "This binds your API key to {}'s Query API endpoint, creating the endpoint if it \
                 has none: a change to the Cloud service. Then it runs the statement once.",
                ask.service
            ))
            .child(buttons)
            .on_close(|s: &mut AppState| s.query.enable_api = None)
            .mount(k, vcx.layer);
    }
    if let Some(id) = s.query.overwrite {
        let buttons = row()
            .gap(8.0)
            .child(
                Button::new("Cancel")
                    .on_press(|s: &mut AppState| s.query.overwrite = None)
                    .build(k)
                    .key("query/overwrite-cancel"),
            )
            .child(
                Button::new("Overwrite")
                    .variant(ButtonVariant::Danger)
                    .on_press(move |s: &mut AppState| {
                        if let Some(p) = s
                            .query
                            .tabs
                            .get(&id)
                            .and_then(|t| t.file.as_ref().map(|f| f.path.clone()))
                        {
                            files::save_to(s, id, &p);
                        }
                        s.query.overwrite = None;
                    })
                    .build(k)
                    .key("query/overwrite-confirm"),
            );
        Dialog::new(
            "query/overwrite-dialog",
            "Overwrite changes made outside the workbench?",
        )
        .open(true)
        .description("The file changed on disk since it was opened. Saving replaces those changes.")
        .child(buttons)
        .on_close(|s: &mut AppState| s.query.overwrite = None)
        .mount(k, vcx.layer);
    }
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.query.now = now;
    conn::wire(s);
    let mut changed = run::land(s);
    // Tabs the shell closed (a confirmed close) let go of their state here.
    let gone: Vec<TabId> = s
        .query
        .tabs
        .keys()
        .copied()
        .filter(|id| !s.shell.tabs.contains(*id))
        .collect();
    for id in gone {
        run::abandon(s, id);
        s.query.tabs.remove(&id);
        changed = true;
    }
    let mut busy = false;
    for t in s.query.tabs.values_mut() {
        busy |= t.running();
        if let Some(until) = t.flash_until
            && now >= until
        {
            t.flash_until = None;
            changed = true;
        }
    }
    // Workers wake the UI through Services' waker as each message lands. Only without one (a
    // test runtime that never set it) does work in flight poll each frame.
    if s.services.waker().is_none()
        && (busy
            || s.query
                .databases
                .values()
                .any(|d| *d == state::DbList::Loading))
    {
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    changed
}

/// The tab as `workspace.json` keeps it.
fn save(s: &AppState, id: TabId) -> Option<Value> {
    let t = s.query.tabs.get(&id)?;
    let keep_text = t.edit.text.len() <= PERSIST_LIMIT;
    Some(json!({
        "target": t.target.as_ref().map(TargetId::key),
        "database": t.database,
        "file": t.file.as_ref().map(|f| f.path.to_string_lossy().into_owned()),
        "saved_hash": t.saved_text_hash.to_string(),
        "text": keep_text.then(|| t.edit.text.clone()),
        "caret": t.edit.focus,
        "unsaved": t.dirty(),
        "number": t.number,
        "saved_id": t.saved_id,
        "endpoint_url": t.endpoint_url,
        "side": { "width": t.side.pane.width(), "open": t.side.pane.is_open(), "selected": t.side.selected },
    }))
}

fn restore(s: &mut AppState, id: TabId, v: &Value) -> bool {
    let str_of = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let target = str_of("target").and_then(|k| TargetId::from_key(&k));
    let file = str_of("file").map(std::path::PathBuf::from);
    let text = str_of("text");
    let unsaved = v.get("unsaved").and_then(Value::as_bool).unwrap_or(false);
    let number = v.get("number").and_then(Value::as_u64).unwrap_or(0) as u32;
    s.query.next_number = s.query.next_number.max(number + 1);
    let mut toast = None;
    let t = s.query.tab_mut(id);
    t.target = target;
    t.database = str_of("database");
    t.number = number;
    t.saved_id = str_of("saved_id");
    t.endpoint_url = str_of("endpoint_url");
    match (&file, text) {
        (_, Some(text)) => t.set_text(&text),
        (Some(path), None) => {
            if let Ok((text, _)) = files::read(path) {
                t.set_text(&text);
            }
        }
        (None, None) if unsaved => toast = Some(t.name()),
        (None, None) => {}
    }
    if let Some(path) = file {
        let mtime = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        t.file = Some(state::FileRef { path, mtime });
        t.saved_text_hash = str_of("saved_hash")
            .and_then(|h| h.parse().ok())
            .unwrap_or_else(|| state::text_hash(&t.edit.text));
    }
    let caret = v.get("caret").and_then(Value::as_u64).unwrap_or(0) as usize;
    t.edit.set_caret(caret);
    if let Some(side) = v.get("side") {
        if let Some(w) = side.get("width").and_then(Value::as_f64) {
            t.side.pane.set_width(w as f32);
        }
        if let Some(open) = side.get("open").and_then(Value::as_bool) {
            t.side.pane.set_open(open);
        }
        t.side.selected = side
            .get("selected")
            .and_then(Value::as_str)
            .map(str::to_owned);
    }
    if let Some(name) = toast {
        s.toasts.push(ToastSpec {
            key: format!("query-restored-{}", id.key()),
            title: format!("{name} was restored empty"),
            body: Some("Its unsaved text was larger than 1 MiB, so it wasn't kept.".into()),
            kind: ToastKind::Info,
            action: None,
        });
    }
    true
}

fn close(s: &mut AppState, id: TabId) -> CloseVerdict {
    match s.query.tabs.get(&id) {
        Some(t) if t.dirty() => CloseVerdict::Confirm(format!("Save changes to {}?", t.name())),
        _ => {
            run::abandon(s, id);
            s.query.tabs.remove(&id);
            CloseVerdict::Close
        }
    }
}
