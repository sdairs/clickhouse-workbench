//! Explain → Indexes: what each MergeTree read's indexes kept, from the Plan's JSON (no extra
//! query). One row per index per `ReadFromMergeTree`, in plan order: table, index type (a skip
//! index with its name and type), keys, condition, parts and granules `selected/initial`, a bar
//! of the share of granules skipped, and the search algorithm when the server reports one.

use std::borrow::Cow;
use std::sync::Arc;

use rune::{Align, El, col, el, row, text};
use rune_kit::{Cell, Table, TableColumn};
use wb_query::explain::{IndexUse, PlanNode, indexes};

use crate::feature::ViewCtx;
use crate::state::AppState;

pub const TABLE_KEY: &str = "explain-indexes";
const BAR_W: f32 = 26.0;
/// Room for "100%" at `text_small` with tabular figures, right-aligned so the bars line up.
const PCT_W: f32 = 36.0;

fn rows_of(s: &AppState) -> usize {
    match &super::current(s).plan {
        super::Load::Ready(p) => indexes(p).len(),
        _ => 0,
    }
}

fn kind(i: &IndexUse) -> String {
    match (&i.name, &i.description) {
        (Some(n), Some(d)) => format!("{} {n} · {d}", i.kind),
        (Some(n), None) => format!("{} {n}", i.kind),
        _ => i.kind.clone(),
    }
}

fn skipped_bar(k: &rune_kit::Kit, i: &IndexUse, ink: rune::Color) -> El {
    let Some(share) = i.skipped() else {
        return text("—").font(k.ty.text_small).color(k.c.text_faint);
    };
    row()
        .gap(6.0)
        .center_y()
        .child(
            el().w(BAR_W)
                .h(6.0)
                .radius(3.0)
                .fill(k.c.layer_03)
                .child(el().w(BAR_W * share).h(6.0).radius(3.0).fill(ink)),
        )
        .child(
            text(format!("{:.0}%", share * 100.0))
                .key(format!("explain/indexes/skipped/{:.0}", share * 100.0))
                .font(k.ty.text_small.features("'tnum' 1"))
                .color(k.c.text_muted)
                .align(Align::End)
                .w(PCT_W),
        )
}

/// The index table, sized to its rows.
pub fn table(s: &AppState, idx: &[IndexUse], vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let kit = k.clone();
    let bar_ink = vcx.th.t.status(crate::theme::StatusHue::Running);
    let rows: Arc<Vec<IndexUse>> = Arc::new(idx.to_vec());
    let mut tables: Vec<String> = rows.iter().filter_map(|i| i.table.clone()).collect();
    tables.sort();
    tables.dedup();
    // The search algorithm (26.x, primary key) goes in the caption: no room for a column.
    let mut caption: Vec<String> = match tables.as_slice() {
        [one] => vec![format!("Reads {one}")],
        _ => Vec::new(),
    };
    caption.extend(
        rows.iter()
            .filter_map(|i| i.search.as_ref().map(|a| format!("{}: {a}", i.kind))),
    );
    let mut t = Table::new(
        |s: &AppState| &super::current(s).idx_table,
        |s: &mut AppState| &mut super::current_mut(s).idx_table,
        rows_of,
        |_: &AppState, i| Cow::Owned(format!("i{i}")),
    )
    .name("Index analysis");
    // The query column is narrow beside the schema pane and inspector (≈ 410 points at
    // 1280 × 800): parts and granules share a column, and the table column shows only when
    // the plan reads more than one table (else the caption names it).
    if tables.len() > 1 {
        t = t.column(TableColumn::new("table", "Table").width(90.0).min(60.0));
    }
    t = t
        .column(TableColumn::new("type", "Type").flex(1.0).min(80.0))
        .column(TableColumn::new("keys", "Keys").flex(0.6).min(48.0))
        .column(
            TableColumn::new("condition", "Condition")
                .flex(1.4)
                .min(84.0),
        )
        .column(
            TableColumn::new("kept", "Parts · Granules")
                .width(100.0)
                .align(Align::End),
        )
        // Cell padding (2 × 10) + bar + gap + PCT_W, so "100%" stays inside the border.
        .column(TableColumn::new("skipped", "Skipped").width(20.0 + BAR_W + 6.0 + PCT_W + 2.0));

    let t = t
        .cell(move |_: &AppState, r: usize, c: &str| {
            let Some(i) = rows.get(r) else {
                return Cell::text("");
            };
            match c {
                "table" => Cell::text(i.table.clone().unwrap_or_default()).muted(),
                "type" => Cell::text(kind(i)),
                "keys" => Cell::text(i.keys.join(", ")).mono(),
                "condition" => Cell::text(i.condition.clone().unwrap_or_else(|| "—".into())).mono(),
                "kept" => Cell::text(format!(
                    "{}/{} · {}/{}",
                    i.parts.0, i.parts.1, i.granules.0, i.granules.1
                ))
                .mono(),
                "skipped" => Cell::el(skipped_bar(&kit, i, bar_ink)),
                _ => Cell::text(""),
            }
        })
        .build(s, k);
    let h = 30.0 + 28.0 * idx.len().max(1) as f32 + 2.0;
    let t = t.h(h).w_full();
    let mut c = col().key("explain/indexes").w_full().gap(6.0);
    if !caption.is_empty() {
        c = c.child(
            text(caption.join(" · "))
                .key("explain/indexes/table")
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    c.child(
        col()
            .w_full()
            .radius(k.radius.md)
            .border(1.0, k.c.border_muted)
            .clip_rounded(k.radius.md)
            .child(t),
    )
}

/// The Indexes view: the table, or "No MergeTree reads".
pub fn view(s: &AppState, plan: &Arc<Vec<PlanNode>>, vcx: &mut ViewCtx<'_>) -> El {
    let idx = indexes(plan);
    if idx.is_empty() {
        let k = vcx.th.kit;
        return crate::shell::empty_state(
            k,
            "explain/indexes",
            "No MergeTree reads",
            crate::shell::empty_detail(
                k,
                "This plan reads no MergeTree table, so no index applies.",
            ),
        );
    }
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(table(s, &idx, vcx))
}
