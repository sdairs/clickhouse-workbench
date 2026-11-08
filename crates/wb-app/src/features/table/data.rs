//! The Data tab: filter chips ([`super::filters`]), SAMPLE and FINAL where the table has them,
//! the page size and First / Prev / Next with "rows 201–400 of 48 211", the generated SQL (with
//! "Open as query"), engine banners, and WB-026's grid over the page with a server-side sort: a
//! header click sets ORDER BY and reloads from page 1. Stream engines show why they aren't read.

use std::sync::Arc;

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, SegmentedControl, SortDir, TextInput,
};
use wb_query::catalog::ObjectKind;
use wb_query::result::ResultSet;
use wb_query::split::StatementKind;

use super::sql::{
    self, DEEP_OFFSET, DataPolicy, PAGE_SIZES, SAMPLE_RANGE, data_policy, distributed_local,
    sorting_key, supports_final,
};
use super::{Load, TablePage, Total, active_page, active_page_mut};
use crate::feature::ViewCtx;
use crate::features::query::state::{EntryState, RunOutcome};
use crate::features::results::ResultEntry;
use crate::features::results::grid::{self, EntrySource, GridOptions};
use crate::shell::TabId;
use crate::state::AppState;

/// The one label for "Open as query" (Data and DDL).
pub const OPEN_AS_QUERY: &str = "Open as query";
/// Why Export ▾ and the page size are disabled while the read fails.
pub const LOAD_FAILED: &str = "The rows couldn't be read: retry first";

/// The Export menu's anchor on the Data tab.
pub const EXPORT_KEY: &str = "table/data/export";

/// The grid's entry: the active Table page's page.
pub struct PageEntry;

impl EntrySource for PageEntry {
    fn get(s: &AppState) -> Option<&ResultEntry> {
        active_page(s)?.data.entry.as_ref()
    }

    fn get_mut(s: &mut AppState) -> Option<&mut ResultEntry> {
        active_page_mut(s)?.data.entry.as_mut()
    }
}

/// A page landed: it replaces the grid's rows, keeping the grid's widths, sort arrow and
/// selection state.
pub fn set_page(p: &mut TablePage, sql: String, rs: ResultSet) {
    let mut e = ResultEntry::new(Arc::from(sql.as_str()), StatementKind::Select, 0..0);
    e.rows = rs;
    e.state = EntryState::Done(RunOutcome::Ok);
    e.range = None;
    if let Some(old) = p.data.entry.take() {
        e.table = old.table;
        // Columns may differ after a refresh: widths are sampled again.
        e.table.clear_selection();
    }
    match &p.data.query.order {
        Some((c, dir)) => {
            if let Some(j) = e.rows.schema().columns.iter().position(|m| &m.name == c) {
                e.table.set_sort(format!("c{j}"), *dir);
            }
        }
        None => e.table.clear_sort(),
    }
    p.data.entry = Some(e);
    p.data.sql = sql;
    p.data.status = Load::Ready(());
}

/// A change that reads the page again (from the first page unless `keep_page`).
pub fn reload(s: &mut AppState, id: TabId, keep_page: bool) {
    if let Some(p) = s.table.pages.get_mut(&id) {
        if !keep_page {
            p.data.query.page = 0;
        }
        p.data.stale = true;
    }
}

/// The grid's header click: ORDER BY that column on the server, back to the first page.
fn on_sort(s: &mut AppState, column: &str, dir: SortDir, _tx: &mut Tx) {
    let Some(id) = super::active(s) else {
        return;
    };
    let Some(p) = s.table.pages.get_mut(&id) else {
        return;
    };
    let name = crate::features::results::sort::column_of(column)
        .and_then(|j| p.data.entry.as_ref()?.rows.schema().columns.get(j))
        .map(|m| m.name.clone());
    if let Some(name) = name {
        p.data.query.order = Some((name, dir));
        reload(s, id, false);
    }
}

/// Steps the page by `delta` (First is `i64::MIN`).
pub fn step(s: &mut AppState, id: TabId, delta: i64) {
    if let Some(p) = s.table.pages.get_mut(&id) {
        let page = p.data.query.page as i64;
        p.data.query.page = page.saturating_add(delta).max(0) as u64;
        p.data.stale = true;
    }
}

/// The SELECT the tab shows, without paging, values inlined: "Open as query" and export.
pub fn unpaged_sql(p: &TablePage) -> Option<String> {
    let t = p.table()?;
    let cols: Vec<_> = p.columns.ready()?.iter().map(|c| c.info.clone()).collect();
    if matches!(data_policy(&t.engine), DataPolicy::Disabled(_)) {
        return None;
    }
    Some(sql::build_unpaged(t, &cols, &p.data.query))
}

/// "Open as query": a new query tab on the target with the tab's SELECT.
pub fn open_as_query(s: &mut AppState) {
    let Some(p) = active_page(s) else {
        return;
    };
    let Some(q) = unpaged_sql(p) else {
        return;
    };
    let (target, db) = (p.target.clone(), Some(p.db.clone()));
    query_tab(s, target, db, &q);
}

/// A new query tab on `target` (database `db`) holding `sql`, not run.
pub fn query_tab(s: &mut AppState, target: wb_core::TargetId, db: Option<String>, sql: &str) {
    let qid = crate::features::query::new_tab(s);
    let t = s.query.tab_mut(qid);
    t.target = Some(target);
    t.database = db;
    t.set_text(sql);
    s.shell.generation += 1;
}

/// `rows 201–400 of 48 211` (or `no rows`, `… of counting…`, `in sample`).
pub fn range_text(p: &TablePage) -> String {
    let n = p.data.entry.as_ref().map_or(0, |e| e.rows.len()) as u64;
    let from = p.data.query.offset();
    let sampled =
        p.data.query.sample.is_some() && p.table().is_some_and(|t| !t.sampling_key.is_empty());
    if n == 0 {
        return format!("no rows{}", if sampled { " in sample" } else { "" });
    }
    let range = {
        format!(
            "rows {}–{}",
            crate::features::results::entries::spaced(from + 1),
            crate::features::results::entries::spaced(from + n)
        )
    };
    let of = match p.data.total {
        Total::Rows(t) => format!(" of {}", crate::features::results::entries::spaced(t)),
        Total::Counting => " of counting…".to_owned(),
        Total::Unknown => String::new(),
    };
    format!("{range}{of}{}", if sampled { " in sample" } else { "" })
}

/// Whether Next has a page to go to.
fn has_next(p: &TablePage) -> bool {
    let n = p.data.entry.as_ref().map_or(0, |e| e.rows.len()) as u64;
    let end = p.data.query.offset() + n;
    if n < u64::from(p.data.query.page_size) {
        return false;
    }
    match p.data.total {
        Total::Rows(t) => end < t,
        _ => true,
    }
}

fn banner(k: &rune_kit::Kit, key: &str, words: String, link: Option<El>) -> El {
    let mut r = row()
        .key(key.to_owned())
        .role("status")
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .radius(k.radius.sm)
        .fill(k.c.info.bg)
        .child(
            text(words)
                .font(k.ty.small)
                .color(k.c.info.fg)
                .shrink()
                .wrap(),
        );
    if let Some(l) = link {
        r = r.child(l);
    }
    r
}

fn link(
    k: &rune_kit::Kit,
    key: &str,
    label: String,
    target: wb_core::TargetId,
    db: String,
    name: String,
) -> El {
    Button::new(label)
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut AppState| {
            super::open(s, target.clone(), &db, &name);
        })
        .build(k)
        .key(key.to_owned())
}

/// The engine's banner above the grid, with a link where it reads another table.
fn engine_banner(p: &TablePage, k: &rune_kit::Kit) -> Option<El> {
    let t = p.table()?;
    if t.kind == ObjectKind::MaterializedView {
        return Some(match &t.mv_target {
            Some((db, name)) => banner(
                k,
                "table/data/banner",
                format!("A materialized view: its rows are in {db}.{name}."),
                Some(link(
                    k,
                    "table/data/banner/link",
                    format!("Open {db}.{name}"),
                    p.target.clone(),
                    db.clone(),
                    name.clone(),
                )),
            ),
            None => banner(
                k,
                "table/data/banner",
                "A materialized view: its rows are in its inner table.".into(),
                None,
            ),
        });
    }
    match data_policy(&t.engine) {
        DataPolicy::Banner(words) if t.engine == "Distributed" => {
            let local = distributed_local(&t.engine_full).map(|(cluster, db, name)| {
                (
                    format!("{words} Cluster {cluster}; local table {db}.{name}."),
                    link(
                        k,
                        "table/data/banner/link",
                        format!("Open {db}.{name}"),
                        p.target.clone(),
                        db,
                        name,
                    ),
                )
            });
            Some(match local {
                Some((w, l)) => banner(k, "table/data/banner", w, Some(l)),
                None => banner(k, "table/data/banner", words.into(), None),
            })
        }
        DataPolicy::Banner(words) => Some(banner(k, "table/data/banner", words.into(), None)),
        _ => None,
    }
}

/// The Data tab of page `id`.
pub fn view(s: &AppState, id: TabId, p: &TablePage, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(t) = p.table() else {
        return super::header::loading(k, "Reading the table…");
    };
    if let DataPolicy::Disabled(why) = data_policy(&t.engine) {
        return col().w_full().h(220.0).child(crate::shell::empty_state(
            k,
            "table/data/disabled",
            "Data isn't shown for stream tables",
            crate::shell::empty_detail(k, why),
        ));
    }
    let mut c = col().key("table/data").w_full().gap(8.0);
    if let Some(b) = engine_banner(p, k) {
        c = c.child(b);
    }
    c = c.child(controls(s, id, p, vcx));
    if p.data.draft.is_some() {
        c = c.child(super::filters::editor(s, id, p, vcx));
    }
    c = c.child(sql_line(id, p, vcx));
    for n in notes(p, k) {
        c = c.child(n);
    }
    let body = match (&p.data.status, &p.data.entry) {
        (Load::Failed(e), _) => {
            let sql = unpaged_sql(p).or_else(|| Some(p.data.sql.clone()));
            super::header::error_envelope(e, id, p, sql, vcx)
        }
        (Load::Ready(()), Some(e)) if e.rows.is_empty() && !p.data.stale => no_rows(id, p, k),
        (_, Some(_)) => {
            let opts = GridOptions {
                on_sort: Some(on_sort),
                row_numbers_from: p.data.query.offset() + 1,
            };
            col()
                .key("table/data/grid")
                .w_full()
                .h(460.0)
                .child(grid::grid::<PageEntry>(opts, s, vcx))
        }
        _ => super::header::loading(k, "Reading the first page…"),
    };
    c.child(body)
}

/// The shared empty state for a page with no rows: with filters, "No rows match these
/// filters" and Clear filters.
fn no_rows(id: TabId, p: &TablePage, k: &'static rune_kit::Kit) -> El {
    let filtered = !p.data.query.filters.is_empty();
    let detail = if filtered {
        col().gap(10.0).center().child(
            Button::new("Clear filters")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut AppState| clear_filters(s, id))
                .build(k)
                .key("table/data/clear-filters"),
        )
    } else {
        crate::shell::empty_detail(k, "The table has no rows.")
    };
    col()
        .key("table/data/none")
        .w_full()
        .h(200.0)
        .child(crate::shell::empty_state(
            k,
            "table/data/empty",
            if filtered {
                "No rows match these filters"
            } else {
                "No rows"
            },
            detail,
        ))
}

/// Clear filters: every chip removed, from the first page.
pub fn clear_filters(s: &mut AppState, id: TabId) {
    if let Some(p) = s.table.pages.get_mut(&id) {
        p.data.query.filters.clear();
        p.data.draft = None;
    }
    reload(s, id, false);
}

/// The Data tab's SELECT as an export source (no LIMIT/OFFSET), when it can be read.
pub fn export_source(s: &AppState, p: &TablePage) -> Option<crate::features::export::Source> {
    let sql = unpaged_sql(p)?;
    let _ = s;
    Some(crate::features::export::Source {
        tab: None,
        sql,
        target: p.target.clone(),
        database: Some(p.db.clone()),
        settings: Default::default(),
        title: crate::features::export::slug(&p.name),
    })
}

/// "Export ▾": WB-032's menu over the generated SELECT without paging.
fn export_button(s: &AppState, id: TabId, p: &TablePage, k: &'static rune_kit::Kit) -> El {
    // Nothing to export while the read is failing (FU-16 item 7).
    let failed = matches!(p.data.status, Load::Failed(_));
    let ready = !failed && export_source(s, p).is_some();
    let mut b = Button::new("Export ▾")
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Ghost)
        .disabled(!ready);
    if failed {
        b = b.help(LOAD_FAILED);
    }
    if ready {
        b = b.on_press(move |s: &mut AppState| {
            let src = s.table.pages.get(&id).and_then(|p| export_source(s, p));
            if let Some(src) = src {
                crate::features::export::menu::open(s, src, EXPORT_KEY);
            }
        });
    }
    b.build(k).key(EXPORT_KEY)
}

/// Notes under the SQL: no sorting key, a deep offset, FINAL's cost.
fn notes(p: &TablePage, k: &rune_kit::Kit) -> Vec<El> {
    let mut v = Vec::new();
    let Some(t) = p.table() else {
        return v;
    };
    let note = |key: &str, words: &str| {
        text(words.to_owned())
            .key(key.to_owned())
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap()
            .w_full()
    };
    // A view has no sorting key to keep: the note is for tables only.
    if p.data.query.order.is_none() && sorting_key(t).is_none() && t.kind == ObjectKind::Table {
        v.push(note(
            "table/data/no-order",
            "This table has no sorting key: row order may change between pages.",
        ));
    }
    if p.data.query.offset() > DEEP_OFFSET {
        v.push(note(
            "table/data/deep",
            "Deep pages read every skipped row; filter or sort to get here faster.",
        ));
    }
    if p.data.query.final_ && supports_final(&t.engine) {
        v.push(note(
            "table/data/final-note",
            "FINAL merges on read; slower.",
        ));
    }
    v
}

/// The toolbar, in a fixed layout that does not change with content width (FU-11 item 9): the
/// filter chips on their own row; then SAMPLE and FINAL on a row of their own, left; then the
/// pager on the left and Export ▾ + page size pinned right. Nothing wraps. A failed read hides
/// the pager (there is no page to step through), which moves nothing else.
fn controls(s: &AppState, id: TabId, p: &TablePage, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let chips = row()
        .key("table/data/chips")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(super::filters::chips(id, p, vcx));
    let Some(t) = p.table() else {
        return col().w_full().gap(8.0).child(chips);
    };
    let mut engine = row().key("table/data/read").gap(8.0).center_y();
    let mut has_engine = false;
    if !t.sampling_key.trim().is_empty() {
        engine = engine.child(sample_field(id, p, k));
        has_engine = true;
    }
    if supports_final(&t.engine) {
        has_engine = true;
        engine = engine.child(
            Checkbox::new(p.data.query.final_)
                .label("FINAL")
                .on_toggle(move |s: &mut AppState| {
                    if let Some(p) = s.table.pages.get_mut(&id) {
                        p.data.query.final_ ^= true;
                    }
                    reload(s, id, false);
                })
                .build(k)
                .key("table/data/final"),
        );
    }
    let labels: Vec<String> = PAGE_SIZES.iter().map(|n| page_size_label(*n)).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let sel = PAGE_SIZES
        .iter()
        .position(|n| *n == p.data.query.page_size)
        .unwrap_or(1);
    let failed = matches!(p.data.status, Load::Failed(_));
    let mut size = SegmentedControl::new(&labels, Some(sel))
        .label("Page size")
        .fit();
    if failed {
        // The page size waits for a read that works (FU-16 item 7).
        for i in 0..labels.len() {
            size = size.segment_state(i, rune_kit::State::Disabled);
        }
    }
    let size = size
        .on_pick(move |s: &mut AppState, i: usize, _tx: &mut Tx| {
            if let (Some(p), Some(n)) = (s.table.pages.get_mut(&id), PAGE_SIZES.get(i)) {
                p.data.query.page_size = *n;
            }
            reload(s, id, false);
        })
        .build(k)
        .key("table/data/page-size");
    let small = |b: Button| {
        b.control_size(ControlSize::Small)
            .variant(ButtonVariant::Ghost)
    };
    let first = p.data.query.page == 0;
    let mut r = row()
        .key("table/data/controls")
        .w_full()
        .gap(8.0)
        .center_y();
    if !matches!(p.data.status, Load::Failed(_)) {
        r = r.child(
            row()
                .key("table/data/pager")
                .gap(4.0)
                .center_y()
                .shrink()
                .min_w(0.0)
                .child(
                    small(Button::new("First"))
                        .disabled(first)
                        .on_press(move |s: &mut AppState| step(s, id, i64::MIN))
                        .build(k)
                        .key("table/data/first"),
                )
                .child(
                    small(Button::new("◀"))
                        .disabled(first)
                        .on_press(move |s: &mut AppState| step(s, id, -1))
                        .build(k)
                        .key("table/data/prev"),
                )
                .child(
                    text(range_text(p))
                        .key("table/data/page")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                )
                .child(
                    small(Button::new("▶"))
                        .disabled(!has_next(p))
                        .on_press(move |s: &mut AppState| step(s, id, 1))
                        .build(k)
                        .key("table/data/next"),
                ),
        );
    }
    r = r.child(spacer()).child(
        row()
            .key("table/data/paging")
            .gap(8.0)
            .center_y()
            .child(export_button(s, id, p, k))
            .child(size),
    );
    let mut out = col().w_full().gap(8.0).child(chips);
    if has_engine {
        out = out.child(engine);
    }
    out.child(r)
}

/// A page size as the control shows it: `1 000` with a thin space, as counts are grouped.
pub fn page_size_label(n: u32) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i).is_multiple_of(3) {
            out.push('\u{2009}');
        }
        out.push(c);
    }
    out
}

/// The SAMPLE ratio: a checkbox and the ratio field (0.001–1), applied on Return.
fn sample_field(id: TabId, p: &TablePage, k: &'static rune_kit::Kit) -> El {
    let on = p.data.query.sample.is_some();
    row()
        .key("table/data/sample")
        .gap(6.0)
        .center_y()
        .child(
            Checkbox::new(on)
                .label("SAMPLE")
                .on_toggle(move |s: &mut AppState| {
                    if let Some(p) = s.table.pages.get_mut(&id) {
                        p.data.query.sample = match p.data.query.sample {
                            Some(_) => None,
                            None => Some(parse_ratio(&p.data.sample_edit.text)),
                        };
                    }
                    reload(s, id, false);
                })
                .build(k)
                .key("toggle"),
        )
        .child(
            TextInput::new(&p.data.sample_edit)
                .label("Sample ratio")
                .width(Some(64.0))
                .on_edit(move |s: &mut AppState| sample_edit(s, id))
                .on_key(move |s: &mut AppState, ev: &rune::KeyEvent, _tx| {
                    if ev.key != rune::Key::Enter {
                        return false;
                    }
                    if let Some(p) = s.table.pages.get_mut(&id) {
                        let k = parse_ratio(&p.data.sample_edit.text);
                        p.data.sample_edit = rune::TextEdit::new(format!("{k}"));
                        p.data.query.sample = Some(k);
                    }
                    reload(s, id, false);
                    true
                })
                .build(k)
                .key("ratio"),
        )
}

fn sample_edit(s: &mut AppState, id: TabId) -> &mut rune::TextEdit {
    match s.table.pages.get_mut(&id) {
        Some(p) => &mut p.data.sample_edit,
        None => Box::leak(Box::new(rune::TextEdit::new(""))),
    }
}

/// A typed ratio, clamped to 0.001–1 (0.1 when it doesn't parse).
pub fn parse_ratio(t: &str) -> f64 {
    t.trim()
        .parse::<f64>()
        .ok()
        .filter(|k| k.is_finite())
        .unwrap_or(0.1)
        .clamp(SAMPLE_RANGE.0, SAMPLE_RANGE.1)
}

/// The generated SQL, collapsible, and "Open as query".
fn sql_line(id: TabId, p: &TablePage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let open = p.data.sql_open;
    let shown = if p.data.sql.is_empty() {
        p.table()
            .zip(p.columns.ready())
            .map(|(t, c)| {
                let cols: Vec<_> = c.iter().map(|c| c.info.clone()).collect();
                sql::build_select(t, &cols, &p.data.query, false).0
            })
            .unwrap_or_default()
    } else {
        p.data.sql.clone()
    };
    let toggle = Button::new(if open { "▾ SQL" } else { "▸ SQL" })
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::GhostFaint)
        .on_press(move |s: &mut AppState| {
            if let Some(p) = s.table.pages.get_mut(&id) {
                p.data.sql_open ^= true;
            }
        })
        .build(k)
        .key("toggle");
    let mut r = row()
        .key("table/data/sql")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(toggle);
    if open {
        r = r.child(
            text(shown.clone())
                .key("text")
                .font(k.ty.mono)
                .color(k.c.text_faint)
                .selectable(true)
                .selection_color(k.selection())
                .truncate()
                .help_when_truncated(shown)
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    } else {
        r = r.child(spacer());
    }
    r.child(
        Button::new(OPEN_AS_QUERY)
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline)
            .disabled(unpaged_sql(p).is_none())
            .on_press(|s: &mut AppState| open_as_query(s))
            .build(k)
            .key("table/data/open-as-query"),
    )
}
