//! `query`: SQL editor tabs (WB-025). Tab kind `"query"`: a target chip and database over a
//! ClickHouse-highlighted editor, run statement-under-caret / selection / all on WB-024's
//! transports (installed by `conn::wire`: `HttpDirect`, or the Query API for a Cloud service
//! without a password), `.sql` open and save, unsaved state, and the error position marked in
//! the editor. Runs spawn on Services' runtime and wake the UI through its waker. Results show
//! as a summary list until WB-026's grid; the finished-run log (`QueryFeatureState::finished`)
//! is what history, schema and activity read.
//!
//! Keys: `query/tab/<id>`, `query/header`, `query/target` (+ `query/target-chip`,
//! `query/target-name`), `query/database`, `query/route`, `query/run`, `query/run-all`,
//! `query/fix`, `query/not-ready`, `query/editor` (field `query/editor-input`),
//! `query/status-bar`, `query/error-mark`, `query/results`, `query/result/<i>`,
//! `query/enable-query-api`, `query/enable-dialog`, `query/overwrite-dialog`.

pub mod conn;
pub mod editor;
pub mod files;
pub mod highlight;
pub mod run;
pub mod scenes;
pub mod side_pane;
pub mod side_panes;
pub mod state;
pub mod target_chip;
#[cfg(test)]
mod tests;

use rune::{Cx, El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog};
use serde_json::{Value, json};
use wb_core::{Engine, Location, Status, TargetId};
use wb_query::error::QueryError;
use wb_query::result::CellRef;

use crate::action::Action;
use crate::feature::{CloseVerdict, Feature, TabSpec, TabTitle, ViewCtx};
use crate::features::env_tags::badge;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::shell::TabId;
use crate::state::AppState;

pub use state::QueryFeatureState;
use state::{EnableApi, EntryState, PERSIST_LIMIT, PlannedStatement, RunMode, RunOutcome};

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
        new_tab(s);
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
    enabled: has_query_tab,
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
    enabled: has_query_tab,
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

/// ⌘T: a new query tab on the active target with its last database, focused.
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
        text: t.name(),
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
    let route = match run::readiness(s, id) {
        state::Readiness::Ready { route, .. } => Some(route),
        _ => None,
    };
    let mut editor_area = col().w_full().grow(1.0).min_h(0.0);
    if let Some(edge) = prod_frame(s, id, vcx) {
        editor_area = editor_area.child(edge);
    }
    let editor_area = editor_area
        .child(editor::view(id, tab, k))
        .child(editor::status_bar(tab, s.query.now, route, k));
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
        .child(results(s, id, vcx));
    col()
        .key(format!("query/tab/{}", id.key()))
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(side_pane::wrap(s, id, main, vcx))
}

/// WB-049's slot: the prod frame and read-only chip over the editor. Nothing until it lands.
fn prod_frame(_s: &AppState, _id: TabId, _vcx: &mut ViewCtx<'_>) -> Option<El> {
    None
}

/// A short text form of a cell (WB-026 formats properly).
fn cell_text(c: CellRef<'_>) -> String {
    match c {
        CellRef::Null => "NULL".into(),
        CellRef::Bool(b) => b.to_string(),
        CellRef::Int(i) => i.to_string(),
        CellRef::UInt(u) => u.to_string(),
        CellRef::Float(f) => f.to_string(),
        CellRef::Decimal { mantissa, scale } => {
            let p = 10i128.pow(u32::from(scale));
            if scale == 0 {
                mantissa.to_string()
            } else {
                let sign = if mantissa < 0 { "-" } else { "" };
                let m = mantissa.unsigned_abs();
                let p = p.unsigned_abs();
                format!("{sign}{}.{:0w$}", m / p, m % p, w = usize::from(scale))
            }
        }
        CellRef::Big(t)
        | CellRef::BigDecimal(t)
        | CellRef::Text(t)
        | CellRef::Temporal(t)
        | CellRef::Uuid(t)
        | CellRef::Ip(t)
        | CellRef::Enum(t)
        | CellRef::Json(t) => t.to_owned(),
    }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

/// The results area: one summary row per statement, with a short preview (WB-026 replaces it
/// with the grid and the Messages tab).
fn results(s: &AppState, id: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let tab = &s.query.tabs[&id];
    let mut list = col()
        .key("query/results")
        .w_full()
        .min_h(120.0)
        .max_h(320.0)
        .padding(10.0)
        .gap(6.0)
        .fill(k.c.page)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        });
    if tab.results.entries.is_empty() {
        return list.child(
            text("Results appear here. ⌘↩ runs the statement under the caret, ⇧⌘↩ runs them all.")
                .key("query/results-empty")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    for (i, e) in tab.results.entries.iter().enumerate() {
        let first_line = e.sql.lines().next().unwrap_or_default();
        let secs = format!("{:.3} s", e.elapsed.as_secs_f64());
        let (glyph, color, summary) = match e.state {
            EntryState::Queued => ("·", k.c.text_faint, "queued".to_owned()),
            EntryState::Running => ("◐", k.c.warning.fg, "running".to_owned()),
            EntryState::Done(RunOutcome::Ok | RunOutcome::Capped) => {
                let rows = if !e.rows.schema().columns.is_empty() {
                    let mut r = plural(e.rows.len(), "row");
                    if e.rows.is_capped() {
                        r.push_str(" (capped)");
                    }
                    r
                } else if !e.bytes.is_empty() {
                    format!("{} bytes", e.bytes.len())
                } else {
                    "done".to_owned()
                };
                ("✓", k.c.success.fg, format!("{rows} · {secs}"))
            }
            EntryState::Done(RunOutcome::Error) => {
                let msg = match &e.error {
                    Some(QueryError::Server(se)) => format!(
                        "Code {}{}: {}",
                        se.code,
                        se.name
                            .as_ref()
                            .map(|n| format!(" {n}"))
                            .unwrap_or_default(),
                        se.message
                    ),
                    Some(err) => err.to_string(),
                    None => "failed".to_owned(),
                };
                ("✕", k.c.danger.fg, msg)
            }
            EntryState::Done(RunOutcome::Cancelled) => ("○", k.c.text_muted, "cancelled".into()),
            EntryState::Done(RunOutcome::Abandoned) => ("○", k.c.text_muted, "abandoned".into()),
        };
        let mut head = row()
            .gap(8.0)
            .center_y()
            .child(text(glyph).font(k.ty.small_medium).color(color).w(14.0))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(2.0)
                    .child(
                        text(summary)
                            .key(format!("query/result/{i}/summary"))
                            .font(k.ty.small_medium)
                            .color(if e.is_error() {
                                k.c.danger.fg
                            } else {
                                k.c.text_base
                            })
                            .wrap(),
                    )
                    .child(
                        text(first_line.to_owned())
                            .font(k.ty.mono)
                            .color(k.c.text_faint),
                    ),
            );
        if e.is_error()
            && let Some(err) = &e.error
            && wb_query::chctl::refused_auto_enable(err)
        {
            head = head.child(
                Button::new("Enable Query API…")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Warning)
                    .on_press(move |s: &mut AppState| ask_enable_api(s, id))
                    .build(k)
                    .key("query/enable-query-api"),
            );
        }
        let mut entry = col()
            .key(format!("query/result/{i}"))
            .w_full()
            .gap(4.0)
            .padding(8.0)
            .radius(k.radius.md)
            .fill(if e.is_error() {
                k.c.danger.bg
            } else {
                k.c.layer_01
            })
            .child(head);
        if e.is_error() && tab.error_mark.is_some() {
            let mark = tab.error_mark.clone();
            entry = entry.on_press(move |s: &mut AppState| {
                if let (Some(m), Some(t)) = (mark.clone(), s.query.tabs.get_mut(&id)) {
                    t.edit.set_selection(m.start, m.end);
                    t.edit.focused = true;
                }
            });
        }
        let cols = e.rows.schema().columns.len();
        if cols > 0 && !e.rows.is_empty() {
            let mut lines: Vec<Vec<String>> = vec![
                e.rows
                    .schema()
                    .columns
                    .iter()
                    .map(|c| c.name.clone())
                    .collect(),
            ];
            for r in 0..e.rows.len().min(5) {
                lines.push((0..cols).map(|c| cell_text(e.rows.cell(r, c))).collect());
            }
            let widths: Vec<usize> = (0..cols)
                .map(|c| {
                    lines
                        .iter()
                        .map(|l| l[c].chars().count())
                        .max()
                        .unwrap_or(0)
                })
                .collect();
            let mut preview = col().gap(1.0);
            for (n, l) in lines.iter().enumerate() {
                let cells: Vec<String> = l
                    .iter()
                    .zip(&widths)
                    .map(|(v, w)| format!("{v:<w$}"))
                    .collect();
                let ink = if n == 0 {
                    k.c.text_muted
                } else {
                    k.c.text_base
                };
                preview = preview.child(text(cells.join("  ")).font(k.ty.mono).color(ink));
            }
            entry = entry.child(preview);
        }
        list = list.child(entry);
    }
    list
}

fn ask_enable_api(s: &mut AppState, id: TabId) {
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
            .build(k, vcx.layer);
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
        .build(k, vcx.layer);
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
        if side.get("open").and_then(Value::as_bool) == Some(false) && t.side.pane.is_open() {
            t.side.pane.toggle();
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
