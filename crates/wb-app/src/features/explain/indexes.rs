//! Explain → Indexes: what each MergeTree read's indexes kept, from the Plan's JSON (no extra
//! query). One row per index per `ReadFromMergeTree`, in plan order: table, index type (a skip
//! index with its name; its type and granularity in the caption and the tooltip), condition,
//! parts and granules `selected/initial` (with a bar of the share of granules skipped), and keys.
//! The search algorithm, when the server reports one, goes in the caption.
//!
//! Layout beside the schema pane and inspector at 1280 × 800 (≈ 410 points, FU-16 item 2):
//! Type at its natural width, Condition flexing to the rest (never less than the narrower of
//! its widest value and [`CONDITION_CAP`], the full text in a tooltip), Parts and Granules
//! narrow, the skipped share folded into Granules as a bar, and Keys last at their natural
//! width: the part that scrolls sideways under the fade.

use std::borrow::Cow;
use std::sync::Arc;

use rune::{Align, El, col, el, row, text};
use rune_kit::{Cell, Table, TableColumn};
use wb_query::explain::{IndexUse, PlanNode, indexes};

use crate::feature::ViewCtx;
use crate::state::AppState;

pub const TABLE_KEY: &str = "explain-indexes";
/// The skipped-share bar inside the Granules cell.
const BAR_W: f32 = 16.0;
/// The Condition column's least width: room for a range such as `(d in [20485, +Inf))`, and
/// small enough that Type, Condition, Parts and Granules clear the fade beside the schema pane
/// and inspector at 1280 × 800; a longer condition ellipsizes with the whole text in its tooltip.
const CONDITION_CAP: f32 = 160.0;
const CONDITION_FLOOR: f32 = 100.0;
/// Space either side of a cell's content: tighter than the kit's 10 (FU-11 item 12).
const PAD: f32 = 6.0;
/// Cell padding (2 × PAD) plus a point of slack so a measured label never rounds into "…".
const CELL_PAD: f32 = 2.0 * PAD + 2.0;
/// The tooltip of a skip index's condition read from the statement.
pub const INFERRED_HELP: &str =
    "From the statement's WHERE: the server doesn't report a skip index's condition";

fn rows_of(s: &AppState) -> usize {
    match &super::current(s).plan {
        super::Load::Ready(p) => indexes(p).len(),
        _ => 0,
    }
}

/// The index's kind and name ("PrimaryKey", "Skip iv"): the Type column's whole text.
pub(super) fn kind_name(i: &IndexUse) -> String {
    match &i.name {
        Some(n) => format!("{} {n}", i.kind),
        None => i.kind.clone(),
    }
}

/// The kind, name and a skip index's description: the Type cell's tooltip.
fn kind(i: &IndexUse) -> String {
    match (&i.name, &i.description) {
        (Some(n), Some(d)) => format!("{} {n} · {d}", i.kind),
        (Some(n), None) => format!("{} {n}", i.kind),
        _ => i.kind.clone(),
    }
}

/// The top-level `AND` terms of `sql`'s WHERE (outside quotes and brackets), trimmed.
fn where_terms(sql: &str) -> Vec<String> {
    let upper = sql.to_ascii_uppercase();
    let Some(at) = find_word(&upper, "WHERE", 0) else {
        return Vec::new();
    };
    let body = &sql[at + 5..];
    let ub = &upper[at + 5..];
    let stops = [
        "GROUP BY", "ORDER BY", "LIMIT", "SETTINGS", "FORMAT", "HAVING", "QUALIFY", "UNION",
        "WINDOW",
    ];
    let end = stops
        .iter()
        .filter_map(|w| find_word(ub, w, 0))
        .min()
        .unwrap_or(body.len());
    let body = body[..end].trim().trim_end_matches(';');
    let mut out = Vec::new();
    let (mut depth, mut quote, mut start) = (0i32, None::<u8>, 0usize);
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                b'\'' | b'"' | b'`' => quote = Some(c),
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                _ if depth == 0
                    && body[i..].len() >= 5
                    && body[i..i + 5].eq_ignore_ascii_case(" AND ") =>
                {
                    out.push(body[start..i].trim().to_owned());
                    start = i + 5;
                    i += 4;
                }
                _ => {}
            },
        }
        i += 1;
    }
    out.push(body[start..].trim().to_owned());
    out.retain(|t| !t.is_empty());
    out
}

/// `word` in `upper` (already upper-cased) as a whole word, from byte `from`.
fn find_word(upper: &str, word: &str, from: usize) -> Option<usize> {
    let mut at = from;
    while let Some(i) = upper[at..].find(word) {
        let i = at + i;
        let before = upper[..i].bytes().last();
        let after = upper[i + word.len()..].bytes().next();
        let edge = |b: Option<u8>| b.is_none_or(|b| !(b.is_ascii_alphanumeric() || b == b'_'));
        if edge(before) && edge(after) {
            return Some(i);
        }
        at = i + word.len();
    }
    None
}

/// The identifiers in `text`, quoted strings left out.
fn identifiers(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut quote = None::<char>;
    let mut cur = String::new();
    for c in text.chars() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        if c == '\'' || c == '"' {
            quote = Some(c);
            continue;
        }
        if c.is_ascii_alphanumeric() || c == '_' {
            cur.push(c);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out.retain(|w| !w.starts_with(|c: char| c.is_ascii_digit()));
    out
}

/// A skip index's condition, which the server doesn't report (26.9 sends only its name and
/// description): the WHERE terms of `sql` that use no column another index of the same read
/// has as a key. `None` when there is no such term (FU-16 item 2).
pub fn skip_condition(sql: &str, idx: &[IndexUse], i: usize) -> Option<String> {
    let me = idx.get(i)?;
    if me.condition.is_some() || me.kind != "Skip" {
        return None;
    }
    let keyed: Vec<String> = idx
        .iter()
        .filter(|o| o.table == me.table && o.kind != "Skip")
        .flat_map(|o| o.keys.iter().flat_map(|k| identifiers(k)))
        .collect();
    let rest: Vec<String> = where_terms(sql)
        .into_iter()
        .filter(|t| {
            let ids = identifiers(t);
            !ids.is_empty() && !ids.iter().any(|w| keyed.contains(w))
        })
        .collect();
    (!rest.is_empty()).then(|| rest.join(" AND "))
}

/// The Granules cell: a small bar of the share of granules skipped (its percentage the tooltip
/// and the key), then `selected/initial`.
fn granules_cell(k: &rune_kit::Kit, i: &IndexUse, ink: rune::Color) -> El {
    let words = format!("{}/{}", i.granules.0, i.granules.1);
    let mut r = row().w_full().gap(4.0).center_y().justify_end();
    if let Some(share) = i.skipped() {
        let pct = format!("{:.0}", share * 100.0);
        r = r.child(
            el().key(format!("explain/indexes/skipped/{pct}"))
                .w(BAR_W)
                .h(6.0)
                .radius(3.0)
                .fill(k.c.layer_03)
                .help(format!("{pct}% of granules skipped"))
                .child(el().w(BAR_W * share).h(6.0).radius(3.0).fill(ink)),
        );
    }
    r.child(
        text(words)
            .font(k.ty.mono)
            .color(k.c.text_base)
            .align(Align::End),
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
    let sql = super::active(s)
        .map(|(_, e)| e.sql.to_string())
        .unwrap_or_default();
    let conds: Arc<Vec<(Option<String>, bool)>> = Arc::new(
        (0..rows.len())
            .map(|i| match &rows[i].condition {
                Some(c) => (Some(c.clone()), false),
                None => (skip_condition(&sql, &rows, i), true),
            })
            .collect(),
    );
    // A skip index's type and granularity go in the caption (the Type cell keeps its name).
    caption.extend(rows.iter().filter_map(|i| {
        let (n, d) = (i.name.as_ref()?, i.description.as_ref()?);
        Some(format!("{n}: {d}"))
    }));
    let type_w = natural(rows.iter().map(kind_name), k.ty.ui, 60.0).max(natural(
        std::iter::once("Type".to_owned()),
        style.header_font,
        0.0,
    ));
    let keys_w = natural(rows.iter().map(|i| i.keys.join(", ")), k.ty.mono, 0.0).max(natural(
        std::iter::once("Keys".to_owned()),
        style.header_font,
        0.0,
    ));
    let cond_w = natural(
        conds.iter().filter_map(|c| c.0.clone()),
        k.ty.mono,
        CONDITION_FLOOR,
    )
    .min(CONDITION_CAP);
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
    let granules_w = (natural(
        rows.iter()
            .map(|i| format!("{}/{}", i.granules.0, i.granules.1)),
        k.ty.mono,
        0.0,
    ) + BAR_W
        + 4.0)
        .max(natural(
            std::iter::once("Granules".to_owned()),
            style.header_font,
            0.0,
        ));
    let mut min_w = type_w + cond_w + parts_w + granules_w + keys_w;
    if tables.len() > 1 {
        min_w += 90.0;
    }
    t = t
        .column(TableColumn::new("type", "Type").width(type_w))
        .column(
            TableColumn::new("condition", "Condition")
                .flex(1.0)
                .min(cond_w),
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
        .column(TableColumn::new("keys", "Keys").width(keys_w));

    let t = t
        .cell(move |_: &AppState, r: usize, c: &str| {
            let Some(i) = rows.get(r) else {
                return Cell::text("");
            };
            match c {
                "table" => Cell::text(i.table.clone().unwrap_or_default()).muted(),
                "type" => Cell::el(
                    text(kind_name(i))
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .help(kind(i)),
                ),
                "keys" => Cell::text(i.keys.join(", ")).mono(),
                "condition" => match conds.get(r) {
                    Some((Some(c), inferred)) => Cell::el(
                        text(c.clone())
                            .key(format!("explain/indexes/condition/{r}"))
                            .font(kit.ty.mono)
                            .color(if *inferred {
                                kit.c.text_muted
                            } else {
                                kit.c.text_base
                            })
                            .truncate()
                            .help(if *inferred {
                                format!("{c} · {INFERRED_HELP}")
                            } else {
                                c.clone()
                            })
                            .w_full()
                            .min_w(0.0),
                    ),
                    _ => Cell::text("—").muted(),
                },
                "parts" => Cell::text(format!("{}/{}", i.parts.0, i.parts.1)).mono(),
                "granules" => Cell::el(granules_cell(&kit, i, bar_ink)),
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
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_terms_split_at_top_level_and_only() {
        assert_eq!(
            where_terms(
                "SELECT 1 FROM t WHERE a = 'x AND y' AND (b OR c AND d) AND e IN (1, 2) ORDER BY a"
            ),
            ["a = 'x AND y'", "(b OR c AND d)", "e IN (1, 2)"]
        );
        assert!(where_terms("SELECT 1 FROM t").is_empty());
        assert_eq!(where_terms("select * from t where k <= 299;"), ["k <= 299"]);
    }

    /// The plan cassette's skip index (`iv`, bloom_filter on `v`): the server sends no condition,
    /// so it is read from the statement's WHERE: `v = 7`, the one term no other index keys.
    #[test]
    fn the_skip_index_condition_is_parsed_from_the_fixture() {
        let mut s = AppState::default();
        crate::features::explain::scenes::indexes(&mut s);
        let plan = match &super::super::current(&s).plan {
            super::super::Load::Ready(p) => p.clone(),
            _ => panic!("the indexes scene has no plan"),
        };
        let idx = indexes(&plan);
        let skip = idx
            .iter()
            .position(|i| i.kind == "Skip")
            .unwrap_or_else(|| panic!("no skip index in {idx:?}"));
        assert_eq!(idx[skip].condition, None, "the server now sends it");
        let stmt = crate::features::explain::scenes::STMT;
        assert_eq!(skip_condition(stmt, &idx, skip).as_deref(), Some("v = 7"));
        // Indexes with their own condition are left as the server gave them.
        for i in (0..idx.len()).filter(|i| *i != skip) {
            assert_eq!(skip_condition(stmt, &idx, i), None);
        }
    }
}
