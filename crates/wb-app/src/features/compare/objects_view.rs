//! The Compare tab's Objects page (WB-039 "UI", 02-ux "Compare"): the category chips, the name
//! search and the virtualized summary on the left, the split diff on the right, and one side's
//! inventory alone when the other side failed or waits.

use std::borrow::Cow;

use rune::{El, Tx, col, el, row, spacer, text};
use rune_kit::diff::{Annotation, DiffView};
use rune_kit::{
    Button, ButtonVariant, Cell, ControlSize, Table, TableColumn, TableStyle, TextInput,
};

use super::compare::Category;
use super::{Side, SideState, target_name};
use crate::feature::ViewCtx;
use crate::features::connections::key_part;
use crate::shell;
use crate::state::AppState;

const ROW_H: f32 = 28.0;
/// The single-side inventory's width (the other side failed or waits).
const SUMMARY_W: f32 = 330.0;
/// The summary pane's floor in the 40/60 split with the diff.
const SUMMARY_MIN_W: f32 = 240.0;

fn chips(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(c) = s.compare.comparison() else {
        return row();
    };
    let mut r = row().w_full().gap(4.0).flex_wrap();
    for cat in Category::ALL {
        let on = !s.compare.hidden.contains(&cat);
        r = r.child(
            Button::new(format!("{} {} {}", cat.glyph(), cat.label(), c.count(cat)))
                .variant(if on {
                    ButtonVariant::Outline
                } else {
                    ButtonVariant::GhostFaint
                })
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    if !s.compare.hidden.remove(&cat) {
                        s.compare.hidden.insert(cat);
                    }
                    s.compare.dirty = true;
                })
                .build(k)
                .key(format!("compare/chip/{}", cat.id()))
                .checked(on),
        );
    }
    r
}

fn summary_len(s: &AppState) -> usize {
    s.compare.rows.len()
}

fn summary_id(s: &AppState, i: usize) -> Cow<'_, str> {
    Cow::Borrowed(
        s.compare
            .rows
            .get(i)
            .and_then(|&j| s.compare.comparison()?.objects.get(j))
            .map_or("", |o| o.name.as_str()),
    )
}

fn summary(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let tbl = Table::new(
        |s: &AppState| &s.compare.table,
        |s: &mut AppState| &mut s.compare.table,
        summary_len,
        summary_id,
    )
    .name("Compared objects")
    .column(TableColumn::new("kind", "Kind").width(64.0))
    .column(TableColumn::new("name", "Name").flex(1.0).min(90.0))
    .column(TableColumn::new("reason", "Difference").flex(1.4).min(90.0))
    .cell(|s: &AppState, i: usize, col: &str| {
        let k = crate::theme::kit();
        let Some(o) = s
            .compare
            .rows
            .get(i)
            .and_then(|&j| s.compare.comparison()?.objects.get(j))
        else {
            return Cell::text("");
        };
        match col {
            "kind" => Cell::text(o.kind()).muted(),
            "name" => Cell::el(
                row()
                    .gap(6.0)
                    .center_y()
                    .min_w(0.0)
                    .child(
                        text(o.category.glyph())
                            .font(k.ty.ui)
                            .color(category_color(o.category)),
                    )
                    .child(
                        text(o.name.clone())
                            .key(format!("compare/summary/row/{}", key_part(&o.name)))
                            .font(k.ty.ui)
                            .color(k.c.text_base)
                            .truncate()
                            .shrink()
                            .min_w(0.0),
                    ),
            ),
            "reason" => {
                let t = if o.reason.is_empty() {
                    o.category.label().to_owned()
                } else {
                    o.reason.clone()
                };
                Cell::text(t).muted()
            }
            _ => Cell::text(""),
        }
    })
    .on_select(|s: &mut AppState, id: &str, tx: &mut Tx| super::select(s, id, Some(tx)))
    .style(TableStyle {
        row_height: ROW_H,
        cell_pad: 6.0,
        ..TableStyle::from_kit(k)
    })
    .build(s, k);
    let search = TextInput::new(&s.compare.search)
        .label("Filter by name")
        .placeholder("Filter by name")
        .on_edit(|s: &mut AppState| {
            s.compare.dirty = true;
            &mut s.compare.search
        })
        .build(k)
        .key("compare/search")
        .w_full();
    let body = if s.compare.rows.is_empty() {
        el().w_full().grow(1.0).child(shell::empty_state(
            k,
            "compare/summary/empty",
            "No objects match",
            shell::empty_detail(k, "Turn a category back on or clear the filter."),
        ))
    } else {
        tbl.grow(1.0).min_h(0.0)
    };
    col()
        .key("compare/summary-pane")
        .w(0.0)
        .grow(2.0)
        .min_w(SUMMARY_MIN_W)
        .h_full()
        .min_h(0.0)
        .gap(8.0)
        .child(chips(s, vcx))
        .child(search)
        .child(body)
}

fn category_color(c: Category) -> rune::Color {
    let k = crate::theme::kit();
    match c {
        Category::OnlyLeft | Category::OnlyRight => k.c.warning.fg,
        Category::Different => k.c.danger.fg,
        Category::ExpectedOnly => k.c.text_muted,
        Category::Same => k.c.text_faint,
    }
}

/// One side's objects alone (the other side failed or waits): what it has, no diff.
fn one_side(s: &AppState, side: Side, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(d) = s
        .compare
        .run
        .as_ref()
        .and_then(|r| r.sides[side.i()].data())
    else {
        return col();
    };
    let mut c = col()
        .key(format!("compare/inventory/{}", side.id()))
        .w(SUMMARY_W)
        .gap(2.0)
        .child(
            text(format!("{} OBJECTS", side.id().to_uppercase()))
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_muted),
        );
    for o in d.inv.objects.values().take(40) {
        c = c.child(
            row()
                .key(format!(
                    "compare/inventory/{}/{}",
                    side.id(),
                    key_part(&o.name)
                ))
                .gap(8.0)
                .py(3.0)
                .center_y()
                .child(text(o.name.clone()).font(k.ty.ui).color(k.c.text_base))
                .child(
                    text(o.engine.clone())
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    }
    c
}

pub(super) fn objects(s: &AppState, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(r) = &s.compare.run else {
        return col();
    };
    if s.compare.comparison().is_none() {
        let failed: Vec<Side> = Side::BOTH
            .into_iter()
            .filter(|x| matches!(r.sides[x.i()], SideState::Failed(_)))
            .collect();
        let ready = Side::BOTH
            .into_iter()
            .find(|x| r.sides[x.i()].data().is_some());
        let mut c = row().w_full().grow(1.0).min_h(0.0).gap(16.0);
        if let Some(side) = ready {
            c = c.child(one_side(s, side, vcx));
        }
        let name_of = |x: Side| {
            target_name(
                s,
                match x {
                    Side::Left => &r.pair.left,
                    Side::Right => &r.pair.right,
                },
            )
        };
        let asleep = Side::BOTH
            .into_iter()
            .find(|x| r.sides[x.i()] == SideState::NeedsWake);
        // The one Wake button for an idle side (FU-10).
        let wake = |w: Side| {
            Button::new("Wake")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| super::wake(s, w))
                .build(k)
                .key(format!("compare/side/{}/wake", w.id()))
        };
        let body = match (failed.first(), asleep) {
            (Some(f), w) => {
                let mut d = col().center().gap(12.0).child(shell::empty_detail(
                    k,
                    &format!(
                        "The diff needs both sides: {} could not be read.",
                        name_of(*f)
                    ),
                ));
                if let Some(w) = w {
                    d = d.child(wake(w));
                }
                shell::empty_state(k, "compare/diff-disabled", "Diff unavailable", d)
            }
            // One heading, one line, one Wake button.
            (None, Some(w)) => shell::empty_state(
                k,
                "compare/diff-disabled",
                &format!("{} is idle", name_of(w)),
                col()
                    .center()
                    .gap(12.0)
                    .child(shell::empty_detail(k, "Wake it to compare."))
                    .child(wake(w)),
            ),
            (None, None) => shell::empty_state(
                k,
                "compare/diff-disabled",
                "Comparing",
                shell::empty_detail(k, "Reading both sides…"),
            ),
        };
        return c.child(el().w(0.0).grow(1.0).h_full().child(body));
    }
    let raw = s.compare.raw;
    let kc = k.clone();
    let diff = DiffView::new(
        |s: &AppState| &s.compare.diff,
        |s: &mut AppState| &mut s.compare.diff,
    )
    .key("compare-diff")
    .annotation(move |s: &AppState, a: &Annotation| {
        let note = s.compare.notes.get(&a.id).cloned().unwrap_or_default();
        row()
            .key(format!("compare/note/{}", a.id.replace(':', "-")))
            .w_full()
            .px(12.0)
            .py(3.0)
            .gap(6.0)
            .fill(kc.c.layer_01)
            .child(text("ⓘ").font(kc.ty.small).color(kc.c.text_faint))
            .child(
                text(note)
                    .font(kc.ty.small)
                    .color(kc.c.text_muted)
                    .wrap()
                    .w(0.0)
                    .grow(1.0),
            )
    })
    .build(s, k);
    let toggle = Button::new(if raw {
        "Show normalized DDL"
    } else {
        "Show raw DDL"
    })
    .variant(ButtonVariant::GhostMuted)
    .control_size(ControlSize::Small)
    .on_press(|s: &mut AppState| {
        s.compare.raw ^= true;
        s.compare.dirty = true;
    })
    .build(k)
    .key("compare/raw");
    // The diff gets the wider share (about 2:3.6) so DDL lines rarely wrap: split mode wraps
    // long lines, so width is what keeps tokens whole (FU-10).
    let right = col()
        .w(0.0)
        .grow(3.6)
        .h_full()
        .min_h(0.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text(if raw {
                        "Raw DDL as each server formats it"
                    } else {
                        "Normalized: expected differences annotated, not counted"
                    })
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .truncate()
                    .help_when_truncated(if raw {
                        "Raw DDL as each server formats it"
                    } else {
                        "Normalized DDL: expected differences are annotated, not counted as drift"
                    })
                    .shrink()
                    .min_w(0.0),
                )
                .child(spacer())
                .child(toggle),
        )
        .child(
            el().key("compare/diff-pane")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .radius(k.radius.md)
                .border(1.0, k.c.border_muted)
                .clip_rounded(k.radius.md)
                // Its width decides split or unified (`summary::fits_split`).
                .on_layout_tx(|s: &mut AppState, r: [f32; 4], tx: &mut Tx| {
                    if s.compare.diff_w.is_none_or(|w| (w - r[2]).abs() > 1.0) {
                        s.compare.diff_w = Some(r[2]);
                        s.compare.dirty = true;
                        tx.wake_after(std::time::Duration::ZERO);
                    }
                })
                .child(
                    col()
                        .key("compare/diff")
                        .w_full()
                        .h_full()
                        .min_h(0.0)
                        .child(diff),
                ),
        );
    row()
        .key("compare/objects")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(12.0)
        .child(summary(s, vcx))
        .child(right)
}
