//! The Parts tab: running merges and pending mutations above a `rune_kit::Table` of
//! `system.parts` (active parts by default, "Include inactive" adds the rest; "Group by
//! partition" switches to the grouped query), capped at 10 000 rows with a note. Views,
//! dictionaries, Distributed tables and engines without parts say why there are none.

use std::borrow::Cow;

use rune::{Align, El, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Cell, Checkbox, ControlSize, Table, TableColumn, TableState,
};
use serde::Deserialize;
use wb_query::catalog::{ObjectKind, TableInfo};

use super::sql::{PARTS_CAP, distributed_local};
use super::{Load, TablePage, active_page, active_page_mut};
use crate::feature::ViewCtx;
use crate::features::query::status::fmt_bytes;
use crate::shell::TabId;
use crate::state::AppState;

/// One `system.parts` row.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PartRow {
    pub partition: String,
    pub name: String,
    pub part_type: String,
    pub active: u8,
    pub rows: u64,
    pub bytes_on_disk: u64,
    pub data_compressed_bytes: u64,
    pub data_uncompressed_bytes: u64,
    pub marks: u64,
    pub level: u32,
    pub modification_time: String,
    pub min_time: String,
    pub max_time: String,
    pub disk_name: String,
}

/// One partition of the grouped query.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PartitionRow {
    pub partition: String,
    pub parts: u64,
    pub rows: u64,
    pub bytes: u64,
    pub modified: String,
}

/// Why an object has no parts, and the table that holds its rows (to link), if any.
pub type NoParts = (String, Option<(String, String)>);

/// Whether `t` has parts to list: MergeTree tables and materialized views with an inner table.
pub fn has_parts(t: &TableInfo) -> Result<(), NoParts> {
    match t.kind {
        ObjectKind::View => Err(("a view stores no rows".into(), None)),
        ObjectKind::Dictionary => Err(("a dictionary keeps its data in memory".into(), None)),
        ObjectKind::MaterializedView => match &t.mv_target {
            Some((db, name)) => Err((
                format!("this materialized view writes to {db}.{name}"),
                Some((db.clone(), name.clone())),
            )),
            None => Ok(()),
        },
        ObjectKind::Table if t.engine == "Distributed" => {
            let local = distributed_local(&t.engine_full).map(|(_, db, n)| (db, n));
            Err((
                "a Distributed table stores none; its shards' local tables do".into(),
                local,
            ))
        }
        ObjectKind::Table if t.engine.ends_with("MergeTree") => Ok(()),
        ObjectKind::Table => Err((format!("{} tables have no parts", t.engine), None)),
    }
}

/// `—` for the zero time of a table not partitioned by date.
fn time(t: &str) -> String {
    if t.is_empty() || t.starts_with("1970-01-01") {
        "—".into()
    } else {
        t.to_owned()
    }
}

fn spare() -> &'static TableState {
    thread_local! {
        static SPARE: &'static TableState = Box::leak(Box::new(TableState::new()));
    }
    SPARE.with(|t| *t)
}

fn state(s: &AppState) -> &TableState {
    match active_page(s) {
        Some(p) => &p.parts.table,
        None => spare(),
    }
}

fn state_mut(s: &mut AppState) -> &mut TableState {
    match active_page_mut(s) {
        Some(p) => &mut p.parts.table,
        None => Box::leak(Box::new(TableState::new())),
    }
}

fn len(s: &AppState) -> usize {
    active_page(s).map_or(0, |p| {
        if p.parts.grouped {
            p.parts.groups.ready().map_or(0, Vec::len)
        } else {
            p.parts.rows.ready().map_or(0, Vec::len)
        }
    })
}

fn row_id(_s: &AppState, i: usize) -> Cow<'_, str> {
    Cow::Owned(i.to_string())
}

fn toggles(id: TabId, p: &TablePage, k: &'static rune_kit::Kit) -> El {
    row()
        .w_full()
        .gap(14.0)
        .center_y()
        .flex_wrap()
        .child(
            Checkbox::new(p.parts.inactive)
                .label("Include inactive")
                .on_toggle(move |s: &mut AppState| {
                    if let Some(p) = s.table.pages.get_mut(&id) {
                        p.parts.inactive ^= true;
                        p.parts.rows = Load::Idle;
                        p.parts.groups = Load::Idle;
                    }
                })
                .build(k)
                .key("table/parts/inactive"),
        )
        .child(
            Checkbox::new(p.parts.grouped)
                .label("Group by partition")
                .on_toggle(move |s: &mut AppState| {
                    if let Some(p) = s.table.pages.get_mut(&id) {
                        p.parts.grouped ^= true;
                        p.parts.rows = Load::Idle;
                        p.parts.groups = Load::Idle;
                    }
                })
                .build(k)
                .key("table/parts/group"),
        )
}

/// Running merges and pending mutations, when there are any.
fn in_flight(p: &TablePage, k: &rune_kit::Kit) -> Option<El> {
    let h = p.info.ready()?;
    if h.merges.is_empty() && h.mutations.is_empty() {
        return None;
    }
    let mut c = col()
        .key("table/merges")
        .w_full()
        .gap(4.0)
        .padding(8.0)
        .radius(k.radius.sm)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted);
    // Neutral, with amber only on a running merge's progress (transitions only, 02-ux).
    let amber = crate::theme::theme()
        .t
        .status(crate::theme::StatusHue::Transition);
    for (i, m) in h.merges.iter().enumerate() {
        c = c.child(
            row()
                .key(format!("merge/{i}"))
                .w_full()
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(
                    text(format!(
                        "Merging {} parts into {}",
                        m.num_parts, m.result_part_name
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_base),
                )
                .child(
                    text(format!("{:.0}%", m.progress * 100.0))
                        .key("progress")
                        .font(k.ty.small_medium)
                        .color(amber),
                )
                .child(
                    text(format!(
                        "{:.1} s · {}",
                        m.elapsed,
                        fmt_bytes(m.total_size_bytes_compressed)
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_muted),
                ),
        );
    }
    for (i, m) in h.mutations.iter().enumerate() {
        let mut line = format!(
            "Mutation {} · {} · {} parts to do · since {}",
            m.mutation_id, m.command, m.parts_to_do, m.create_time
        );
        if !m.latest_fail_reason.is_empty() {
            line.push_str(&format!(" · failed: {}", m.latest_fail_reason));
        }
        c = c.child(
            text(line)
                .key(format!("mutation/{i}"))
                .font(k.ty.small)
                .color(k.c.text_base)
                .wrap()
                .w_full(),
        );
    }
    Some(c)
}

/// The Parts tab of page `id`.
pub fn view(s: &AppState, id: TabId, p: &TablePage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(t) = p.table() else {
        return super::header::loading(k, "Reading the table…");
    };
    if let Err((why, link)) = has_parts(t) {
        let mut detail = col()
            .gap(10.0)
            .center()
            .child(crate::shell::empty_detail(k, &format!("No parts: {why}.")));
        if let Some((db, name)) = link {
            let target = p.target.clone();
            detail = detail.child(
                Button::new(format!("Open {db}.{name}"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(move |s: &mut AppState| {
                        super::open(s, target.clone(), &db, &name);
                    })
                    .build(k)
                    .key("table/parts/link"),
            );
        }
        return col()
            .key("table/parts")
            .w_full()
            .h(200.0)
            .child(crate::shell::empty_state(
                k,
                "table/parts/none",
                "No parts",
                detail,
            ));
    }
    let mut c = col()
        .key("table/parts")
        .w_full()
        .gap(8.0)
        .child(toggles(id, p, k));
    if let Some(f) = in_flight(p, k) {
        c = c.child(f);
    }
    let loaded = if p.parts.grouped {
        match &p.parts.groups {
            Load::Ready(_) => None,
            Load::Failed(e) => Some(super::header::error_box(e, id, p, vcx)),
            _ => Some(super::header::loading(k, "Reading parts…")),
        }
    } else {
        match &p.parts.rows {
            Load::Ready(_) => None,
            Load::Failed(e) => Some(super::header::error_box(e, id, p, vcx)),
            _ => Some(super::header::loading(k, "Reading parts…")),
        }
    };
    if let Some(l) = loaded {
        return c.child(l);
    }
    if !p.parts.grouped && p.parts.capped {
        c = c.child(
            text(format!(
                "Showing the first {} parts; this table has more.",
                crate::features::results::entries::spaced(PARTS_CAP as u64)
            ))
            .key("table/parts/cap")
            .font(k.ty.small)
            .color(k.c.text_muted),
        );
    }
    let n = len_of(p);
    if n == 0 {
        return c.child(
            text("No parts match.")
                .key("table/parts/empty")
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    let (table, width) = if p.parts.grouped {
        (grouped_table(), None)
    } else {
        (parts_table(), Some(1500.0))
    };
    let built = table.build(s, k).h_full();
    let built = match width {
        Some(w) => built.w(w),
        None => built.w_full(),
    };
    let h = (n as f32 * 28.0 + 34.0).clamp(80.0, 520.0);
    let mut grid = col()
        .key("table/parts/grid")
        .w_full()
        .h(h)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .clip_rounded(k.radius.md)
        .child(
            row()
                .key("scroll")
                .w_full()
                .h_full()
                .scroll_x()
                .child(built),
        );
    // The per-part grid is wider than the pane: the fade says it scrolls sideways, as the
    // results grid and Columns do (FU-11 item 7).
    if width.is_some() {
        grid = grid.child(crate::features::results::grid::scroll_fade(k));
    }
    c.child(grid)
}

fn len_of(p: &TablePage) -> usize {
    if p.parts.grouped {
        p.parts.groups.ready().map_or(0, Vec::len)
    } else {
        p.parts.rows.ready().map_or(0, Vec::len)
    }
}

fn num(col: &str) -> bool {
    matches!(
        col,
        "rows" | "disk" | "compressed" | "uncompressed" | "marks" | "level" | "parts" | "bytes"
    )
}

fn parts_table() -> Table<AppState> {
    let c = |id: &str, title: &str, w: f32| {
        let t = TableColumn::new(id, title).width(w);
        if num(id) { t.align(Align::End) } else { t }
    };
    Table::new(state, state_mut, len, row_id)
        .name("Parts")
        .zebra(true)
        .column(c("partition", "Partition", 90.0))
        .column(TableColumn::new("name", "Name").flex(1.0).min(140.0))
        .column(c("type", "Type", 76.0))
        .column(c("rows", "Rows", 80.0))
        .column(c("disk", "On disk", 84.0))
        .column(c("compressed", "Compressed", 96.0))
        .column(c("uncompressed", "Uncompressed", 110.0))
        .column(c("marks", "Marks", 60.0))
        .column(c("level", "Level", 52.0))
        .column(c("modified", "Modified", 150.0))
        .column(c("min", "Min time", 150.0))
        .column(c("max", "Max time", 150.0))
        .column(c("diskname", "Disk", 80.0))
        .column(c("active", "Active", 56.0))
        .cell(|s: &AppState, i: usize, col: &str| {
            let Some(r) = active_page(s).and_then(|p| p.parts.rows.ready()?.get(i)) else {
                return Cell::text("");
            };
            let t = match col {
                "partition" => r.partition.clone(),
                "name" => r.name.clone(),
                "type" => r.part_type.clone(),
                "rows" => crate::features::results::entries::spaced(r.rows),
                "disk" => fmt_bytes(r.bytes_on_disk),
                "compressed" => fmt_bytes(r.data_compressed_bytes),
                "uncompressed" => fmt_bytes(r.data_uncompressed_bytes),
                "marks" => r.marks.to_string(),
                "level" => r.level.to_string(),
                "modified" => r.modification_time.clone(),
                "min" => time(&r.min_time),
                "max" => time(&r.max_time),
                "diskname" => r.disk_name.clone(),
                "active" => if r.active != 0 { "yes" } else { "no" }.into(),
                _ => String::new(),
            };
            // Data cells in one font, as the results grid (FU-11 item 7).
            Cell::text(t).mono()
        })
}

fn grouped_table() -> Table<AppState> {
    Table::new(state, state_mut, len, row_id)
        .name("Partitions")
        .zebra(true)
        .column(
            TableColumn::new("partition", "Partition")
                .flex(1.0)
                .min(120.0),
        )
        .column(
            TableColumn::new("parts", "Parts")
                .width(80.0)
                .align(Align::End),
        )
        .column(
            TableColumn::new("rows", "Rows")
                .width(110.0)
                .align(Align::End),
        )
        .column(
            TableColumn::new("bytes", "On disk")
                .width(100.0)
                .align(Align::End),
        )
        .column(TableColumn::new("modified", "Last modified").width(170.0))
        .cell(|s: &AppState, i: usize, col: &str| {
            let Some(r) = active_page(s).and_then(|p| p.parts.groups.ready()?.get(i)) else {
                return Cell::text("");
            };
            match col {
                "partition" => Cell::text(r.partition.clone()).mono(),
                "parts" => Cell::text(r.parts.to_string()).mono(),
                "rows" => Cell::text(crate::features::results::entries::spaced(r.rows)).mono(),
                "bytes" => Cell::text(fmt_bytes(r.bytes)).mono(),
                "modified" => Cell::text(r.modified.clone()).mono(),
                _ => Cell::text(""),
            }
        })
}
