//! The inspector for the compared object selected in the summary (FU-10): its kind, name and
//! category, each side's engine and `total_rows`, and where the DDL came from (the
//! `system.tables` read, as SQL with a copy button, not a `$` command card).

use rune::{El, col, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit};
use wb_query::lex::quote_string;

use super::compare::Category;
use super::{KIND, Side, target_name};
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::state::AppState;

/// The selection a summary row sets: `Item { feature: "compare", id: <object name> }`.
pub fn selection(name: &str) -> Selection {
    Selection::Item {
        feature: KIND,
        id: name.to_owned(),
    }
}

/// Where each side's DDL came from, for one object.
pub fn ddl_source_sql(db: &str, name: &str) -> String {
    format!(
        "SELECT formatQueryOrNull(create_table_query) FROM system.tables WHERE database = {} AND name = {}",
        quote_string(db),
        quote_string(name)
    )
}

/// SQL in mono on a quiet card with a copy button: SQL is not a shell command, so no `$`.
pub fn sql_card(k: &Kit, sql: &str, copy_key: String) -> El {
    let copy = sql.to_owned();
    row()
        .w_full()
        .gap(6.0)
        .padding(8.0)
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text(sql.to_owned())
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .selection_color(k.selection())
                .wrap()
                .w(0.0)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            IconButton::new(k.glyph.copy)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Copy SQL")
                .help("Copy SQL")
                .on_press_tx(move |_: &mut AppState, tx| tx.copy(copy.clone()))
                .build(k)
                .key(copy_key),
        )
}

pub fn inspector(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != KIND {
        return None;
    }
    // Only while the Compare tab is in front.
    let tab = s.compare.tab?;
    if s.shell.tabs.active() != Some(tab) {
        return None;
    }
    let run = s.compare.run.as_ref()?;
    let c = run.comparison.as_ref()?;
    let o = c.get(id)?;
    let k = vcx.th.kit;
    let label = |t: &str| text(t.to_owned()).font(k.ty.small).color(k.c.text_faint);
    let value = |t: String| text(t).font(k.ty.ui).color(k.c.text_base).wrap().w_full();
    let field = |name: &str, v: El| col().w_full().gap(2.0).child(label(name)).child(v);
    let category = if o.reason.is_empty() {
        format!("{} {}", o.category.glyph(), o.category.label())
    } else {
        format!(
            "{} {} · {}",
            o.category.glyph(),
            o.category.label(),
            o.reason
        )
    };
    let mut body = col()
        .key("inspector/compare")
        .w_full()
        .gap(10.0)
        .child(field("Kind", value(o.kind().to_owned())))
        .child(field(
            "Name",
            value(format!("{}.{}", run.pair.left_db, o.name)),
        ))
        .child(field("Difference", value(category)));
    for side in Side::BOTH {
        let (inv, t, db) = match side {
            Side::Left => (&c.left, &run.pair.left, &run.pair.left_db),
            Side::Right => (&c.right, &run.pair.right, &run.pair.right_db),
        };
        let name = target_name(s, t);
        let v = match inv.objects.get(&o.name) {
            Some(d) => match d.total_rows {
                Some(n) => format!(
                    "{} · {} rows",
                    d.engine,
                    crate::features::connections::history_view::thousands(n)
                ),
                None => d.engine.clone(),
            },
            None => format!("not in {db}"),
        };
        body = body.child(field(&name, value(v)).key(format!("inspector/compare/{}", side.id())));
    }
    if o.category == Category::ExpectedOnly {
        body = body.child(
            text("Equal once normalized: the annotations in the diff say what differs.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        );
    }
    let mut src = col().w_full().gap(6.0).child(
        text("DDL from")
            .font(k.ty.small_medium)
            .color(k.c.text_muted),
    );
    let same_db = run.pair.left_db == run.pair.right_db;
    for side in Side::BOTH {
        if same_db && side == Side::Right {
            break;
        }
        let db = match side {
            Side::Left => &run.pair.left_db,
            Side::Right => &run.pair.right_db,
        };
        src = src.child(sql_card(
            k,
            &ddl_source_sql(db, &o.name),
            format!("inspector/compare/sql/{}", side.id()),
        ));
    }
    body = body.child(src);
    Some(Inspector {
        title: o.name.clone(),
        body,
        commands: Vec::new(),
    })
}
