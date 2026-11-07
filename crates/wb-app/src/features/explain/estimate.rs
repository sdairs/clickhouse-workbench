//! Explain → Estimate: `EXPLAIN ESTIMATE`'s rows, parts and marks each read table would cost.

use std::borrow::Cow;
use std::sync::Arc;

use rune::{Align, El, col};
use rune_kit::{Cell, Table, TableColumn};
use wb_query::explain::EstimateRow;

use crate::feature::ViewCtx;
use crate::features::results::entries::spaced;
use crate::state::AppState;

pub const TABLE_KEY: &str = "explain-estimate";

fn rows_of(s: &AppState) -> usize {
    match &super::current(s).estimate {
        super::Load::Ready(r) => r.len(),
        _ => 0,
    }
}

pub fn view(s: &AppState, rows: &Arc<Vec<EstimateRow>>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    if rows.is_empty() {
        return crate::shell::empty_state(
            k,
            "explain/estimate",
            "Nothing to estimate",
            crate::shell::empty_detail(k, "The statement reads no MergeTree table."),
        );
    }
    let data = rows.clone();
    let num = |a: Align| move |c: TableColumn| c.width(68.0).align(a);
    let right = num(Align::End);
    let t = Table::new(
        |s: &AppState| &super::current(s).est_table,
        |s: &mut AppState| &mut super::current_mut(s).est_table,
        rows_of,
        |_: &AppState, i| Cow::Owned(format!("e{i}")),
    )
    .name("Estimate")
    .column(TableColumn::new("database", "Database").flex(1.0).min(72.0))
    .column(TableColumn::new("table", "Table").flex(1.4).min(80.0))
    .column(right(TableColumn::new("parts", "Parts")))
    .column(right(TableColumn::new("rows", "Rows")))
    .column(right(TableColumn::new("marks", "Marks")))
    .cell(move |_: &AppState, r: usize, c: &str| {
        let Some(e) = data.get(r) else {
            return Cell::text("");
        };
        match c {
            "database" => Cell::text(e.database.clone()),
            "table" => Cell::text(e.table.clone()),
            "parts" => Cell::text(spaced(e.parts)).mono(),
            "rows" => Cell::text(spaced(e.rows)).mono(),
            "marks" => Cell::text(spaced(e.marks)).mono(),
            _ => Cell::text(""),
        }
    })
    .build(s, k)
    .h(30.0 + 28.0 * rows.len() as f32 + 2.0)
    .w_full();
    col()
        .key("explain/estimate")
        .w_full()
        .radius(k.radius.md)
        .border(1.0, k.c.border_muted)
        .clip_rounded(k.radius.md)
        .child(t)
}
