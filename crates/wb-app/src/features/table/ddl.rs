//! The DDL tab (`SHOW CREATE`, from the schema tree's cache when it has it, else read; highlighted
//! with WB-025's `highlight::spans`, selectable, Copy, "Open as query", as the Data tab says it) and the Lineage tab
//! ("Open lineage" focuses WB-035's tab on this table).

use rune::{El, Tx, col, rich, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use super::{Load, TablePage};
use crate::feature::ViewCtx;
use crate::shell::TabId;
use crate::state::AppState;

/// The DDL tab of page `id`.
pub fn view(id: TabId, p: &TablePage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let ddl = match &p.ddl {
        Load::Ready(d) => d.clone(),
        Load::Failed(e) => return super::header::error_box(e, id, p, vcx),
        _ => return super::header::loading(k, "Reading the DDL…"),
    };
    let spans = crate::features::query::highlight::spans(&ddl, k);
    let copy = ddl.clone();
    let query = ddl.clone();
    let (target, db) = (p.target.clone(), p.db.clone());
    col()
        .w_full()
        .gap(8.0)
        .child(
            row()
                .gap(6.0)
                .child(
                    Button::new("Copy")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .icon(k.glyph.copy)
                        .on_press_tx(move |_s: &mut AppState, tx: &mut Tx| tx.copy(copy.clone()))
                        .build(k)
                        .key("table/ddl/copy"),
                )
                .child(
                    Button::new(super::data::OPEN_AS_QUERY)
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .on_press(move |s: &mut AppState| {
                            super::data::query_tab(s, target.clone(), Some(db.clone()), &query)
                        })
                        .build(k)
                        .key("table/ddl/open"),
                ),
        )
        .child(
            rich(ddl, spans)
                .key("table/ddl")
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .selection_color(k.selection())
                .wrap()
                .w_full()
                .padding(10.0)
                .radius(k.radius.md)
                .fill(k.c.layer_02),
        )
}

/// The Lineage tab: a link into WB-035's graph, focused on this table.
pub fn lineage_view(p: &TablePage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let (target, db, name) = (p.target.clone(), p.db.clone(), p.name.clone());
    col()
        .key("table/lineage")
        .w_full()
        .gap(10.0)
        .child(
            text(format!(
                "Where {}.{}'s rows come from and go: sources, materialized views and targets.",
                p.db, p.name
            ))
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap()
            .w_full(),
        )
        .child(
            Button::new("Open lineage")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Contrast)
                .on_press(move |s: &mut AppState| {
                    let node = wb_lineage::ids::table(&db, &name);
                    crate::features::lineage::open_at(
                        s,
                        target.clone(),
                        Some(db.clone()),
                        Some(node),
                    );
                })
                .build(k)
                .key("table/lineage/open"),
        )
}
