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
const BAR_W: f32 = 20.0;
/// Room for "100%" at `text_small` with tabular figures, right-aligned so the bars line up.
const PCT_W: f32 = 30.0;
/// The Condition column's least width: a dozen mono characters of a range such as
/// `(d in [19389, +Inf))`, the rest in its tooltip. Small enough that Type, Keys, Condition,
/// Parts and Granules all fit the query column beside the schema pane and inspector at
/// 1280 × 800 (FU-11 item 12); only Skipped scrolls in there.
const CONDITION_MIN: f32 = 100.0;
/// Cell padding (2 × 10) + bar + gap + PCT_W, so "100%" stays inside the border and the
/// "Skipped" header fits.
const SKIPPED_W: f32 = 2.0 * PAD + BAR_W + 6.0 + PCT_W;
/// Space either side of a cell's content: tighter than the kit's 10 so that, beside the schema
/// pane and inspector at 1280 × 800, five columns plus a readable Condition fit (FU-11 item 12).
const PAD: f32 = 6.0;
/// Cell padding (2 × PAD) plus a point of slack so a measured label never rounds into "…".
const CELL_PAD: f32 = 2.0 * PAD + 2.0;

fn rows_of(s: &AppState) -> usize {
    match &super::current(s).plan {
        super::Load::Ready(p) => indexes(p).len(),
        _ => 0,
    }
}

/// The index's kind and name ("PrimaryKey", "Skip iv"): the part of [`kind`] the Type column
/// always fits. A skip index's description ("bloom_filter GRANULARITY 1") ellipsizes after it,
/// with the whole label in the tooltip.
pub(super) fn kind_name(i: &IndexUse) -> String {
    match &i.name {
        Some(n) => format!("{} {n}", i.kind),
        None => i.kind.clone(),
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

/// The width that fits the widest of `texts` in `font` (plus the cell's padding), never less
/// than `min`. No cap: the table scrolls sideways, so a cap would only truncate (FU-11 item 12).
pub(super) fn natural(texts: impl Iterator<Item = String>, font: rune::TextStyle, min: f32) -> f32 {
    let w = texts
        .map(|t| rune::text::measure(&t, &[], font, None).0)
        .fold(0.0_f32, f32::max);
    (w + CELL_PAD).max(min)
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
    let style = rune_kit::TableStyle {
        cell_pad: PAD,
        ..rune_kit::TableStyle::from_kit(k)
    };
    let mut t = Table::new(
        |s: &AppState| &super::current(s).idx_table,
        |s: &mut AppState| &mut super::current_mut(s).idx_table,
        rows_of,
        |_: &AppState, i| Cow::Owned(format!("i{i}")),
    )
    .name("Index analysis")
    .style(style);
    // The query column is narrow beside the schema pane and inspector (≈ 410 points at
    // 1280 × 800): the table column shows only when the plan reads more than one table (else
    // the caption names it).
    if tables.len() > 1 {
        t = t.column(TableColumn::new("table", "Table").width(90.0).min(60.0));
    }
    // Type (kind and name; a skip index's description ellipsizes) and Keys at their natural
    // width, measured in their own fonts; Parts and Granules as two columns at the width of
    // their header or widest value; Condition takes the rest, never less than CONDITION_MIN
    // (FU-11 item 12). Skipped comes last: in a narrow column it is the part that scrolls
    // sideways, and the fade says so.
    let type_w = natural(rows.iter().map(kind_name), k.ty.ui, 60.0);
    let keys_w = natural(rows.iter().map(|i| i.keys.join(", ")), k.ty.mono, 36.0);
    let parts_w = natural(
        rows.iter().map(|i| format!("{}/{}", i.parts.0, i.parts.1)),
        k.ty.mono,
        0.0,
    )
    .max(natural(
        std::iter::once("Parts".to_owned()),
        style.header_font,
        0.0,
    ));
    let granules_w = natural(
        rows.iter()
            .map(|i| format!("{}/{}", i.granules.0, i.granules.1)),
        k.ty.mono,
        0.0,
    )
    .max(natural(
        std::iter::once("Granules".to_owned()),
        style.header_font,
        0.0,
    ));
    let mut min_w = type_w + keys_w + CONDITION_MIN + parts_w + granules_w + SKIPPED_W;
    if tables.len() > 1 {
        min_w += 90.0;
    }
    t = t
        .column(TableColumn::new("type", "Type").width(type_w))
        .column(TableColumn::new("keys", "Keys").width(keys_w))
        .column(
            TableColumn::new("condition", "Condition")
                .flex(1.0)
                .min(CONDITION_MIN),
        )
        .column(
            TableColumn::new("parts", "Parts")
                .width(parts_w)
                .align(Align::End),
        )
        .column(
            TableColumn::new("granules", "Granules")
                .width(granules_w)
                .align(Align::End),
        )
        .column(TableColumn::new("skipped", "Skipped").width(SKIPPED_W));

    let t = t
        .cell(move |_: &AppState, r: usize, c: &str| {
            let Some(i) = rows.get(r) else {
                return Cell::text("");
            };
            match c {
                "table" => Cell::text(i.table.clone().unwrap_or_default()).muted(),
                "type" => {
                    let t = kind(i);
                    Cell::el(
                        text(t.clone())
                            .font(kit.ty.ui)
                            .color(kit.c.text_base)
                            .truncate()
                            .help_when_truncated(t)
                            .w_full()
                            .min_w(0.0),
                    )
                }
                "keys" => {
                    let keys = i.keys.join(", ");
                    Cell::el(
                        text(keys.clone())
                            .font(kit.ty.mono)
                            .color(kit.c.text_base)
                            .truncate()
                            .help_when_truncated(keys)
                            .w_full()
                            .min_w(0.0),
                    )
                }
                // A skip index's JSON carries no condition (26.9 sends only its name and
                // description), so "—" is what the server said, not a parse miss.
                "condition" => match &i.condition {
                    Some(c) => Cell::el(
                        text(c.clone())
                            .font(kit.ty.mono)
                            .color(kit.c.text_base)
                            .truncate()
                            .help_when_truncated(c.clone())
                            .w_full()
                            .min_w(0.0),
                    ),
                    None => Cell::text("—").muted(),
                },
                "parts" => Cell::text(format!("{}/{}", i.parts.0, i.parts.1)).mono(),
                "granules" => Cell::text(format!("{}/{}", i.granules.0, i.granules.1)).mono(),
                "skipped" => Cell::el(skipped_bar(&kit, i, bar_ink)),
                _ => Cell::text(""),
            }
        })
        .build(s, k);
    let h = 30.0 + 28.0 * idx.len().max(1) as f32 + 2.0;
    let t = t.h(h).w_full().min_w(min_w);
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
            .key("explain/indexes/grid")
            .w_full()
            .radius(k.radius.md)
            .border(1.0, k.c.border_muted)
            .clip_rounded(k.radius.md)
            .child(row().key("scroll").w_full().h(h).scroll_x().child(t))
            .child(crate::features::results::grid::scroll_fade(k)),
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
