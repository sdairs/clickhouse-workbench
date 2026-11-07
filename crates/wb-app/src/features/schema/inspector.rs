//! The inspector for a selected schema node: facts (engine, rows, sizes and compression, parts,
//! keys, comment, last change, a dictionary's status and last exception) and the DDL from
//! `SHOW CREATE`, highlighted and selectable, with Copy. Buttons: Insert name, Select top 100,
//! Open table (WB-033) and Refresh.
//!
//! Keys: `schema/inspector`, `schema/inspector/ddl`, `schema/inspector/copy`,
//! `schema/inspector/insert`, `schema/inspector/select-top`, `schema/inspector/open`,
//! `schema/inspector/refresh`.

use rune::{El, Tx, col, rich, row, text};
use rune_kit::{Button, ButtonVariant, Card, Collapsible, ControlSize};
use wb_core::Location;
use wb_query::catalog::base_engine;

use super::state::{LoadError, TargetSchema};
use super::tree::{LoadMark, NodeId, bytes};
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::state::AppState;

pub fn inspector(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != super::ID {
        return None;
    }
    // The database list's placeholder (`load/root`) has no parent node.
    if id == "load/root" {
        let t = s.schema.cur()?;
        return t
            .databases_failed
            .as_ref()
            .map(|e| error(s, &NodeId::System, e, vcx));
    }
    let node = NodeId::parse(id)?;
    let t = s.schema.cur()?;
    if let NodeId::Load(parent) = &node {
        return failure(t, parent).map(|e| error(s, parent, e, vcx));
    }
    let k = vcx.th.kit;
    let label = |w: &str| text(w.to_owned()).font(k.ty.small).color(k.c.text_faint);
    let value = |v: String| text(v).font(k.ty.ui).color(k.c.text_base).wrap().w_full();
    let mono = |v: String| text(v).font(k.ty.mono).color(k.c.text_base).wrap().w_full();
    let mut facts: Vec<(&str, El)> = Vec::new();
    let title;
    let remote = s
        .schema
        .current
        .as_ref()
        .and_then(|c| s.inventory.store.get(c))
        .is_some_and(|t| matches!(t.location, Location::Remote { .. }));
    let here = if remote { " (on this node)" } else { "" };
    match &node {
        NodeId::Database(db) => {
            title = db.clone();
            if let Some(d) = t
                .catalog
                .databases()
                .and_then(|v| v.iter().find(|d| d.name == *db))
            {
                facts.push(("Engine", value(d.engine.clone())));
                facts.push(("Objects", value(d.tables.to_string())));
                if d.bytes > 0 {
                    facts.push((
                        "On disk",
                        value(format!("{} · {} rows{here}", bytes(d.bytes), d.rows)),
                    ));
                }
                if !d.comment.is_empty() {
                    facts.push(("Comment", value(d.comment.clone())));
                }
            }
        }
        NodeId::Object(db, name) => {
            title = format!("{db}.{name}");
            let objs = t.catalog.objects(db);
            if let Some(info) = objs.and_then(|o| o.table(name)) {
                let engine = if info.engine_full.is_empty() {
                    info.engine.clone()
                } else {
                    info.engine_full.clone()
                };
                facts.push(("Engine", mono(engine)));
                if base_engine(&info.engine) != info.engine {
                    facts.push(("Family", value(base_engine(&info.engine).to_owned())));
                }
                if let Some(p) = objs.and_then(|o| o.sizes.get(name)) {
                    let ratio = if p.compressed > 0 {
                        format!(" · {:.1}×", p.uncompressed as f64 / p.compressed as f64)
                    } else {
                        String::new()
                    };
                    facts.push(("Rows", value(format!("{}{here}", p.rows))));
                    facts.push((
                        "Size",
                        value(format!(
                            "{} compressed · {} uncompressed{ratio} · {} on disk",
                            bytes(p.compressed),
                            bytes(p.uncompressed),
                            bytes(p.bytes_on_disk)
                        )),
                    ));
                    facts.push(("Parts", value(p.parts.to_string())));
                } else if let Some(r) = info.total_rows {
                    facts.push(("Rows", value(r.to_string())));
                }
                for (name, v) in [
                    ("Partition key", &info.partition_key),
                    ("Sorting key", &info.sorting_key),
                    ("Primary key", &info.primary_key),
                    ("Sampling key", &info.sampling_key),
                ] {
                    if !v.is_empty() {
                        facts.push((name, mono(v.clone())));
                    }
                }
                if let Some((d, n)) = &info.mv_target {
                    facts.push(("Writes to", mono(super::qualified(d, n))));
                }
                if info.refreshable {
                    facts.push(("Refresh", value("Refreshable (REFRESH clause)".into())));
                }
                if !info.comment.is_empty() {
                    facts.push(("Comment", value(info.comment.clone())));
                }
                if !info.modified.is_empty() {
                    facts.push(("Last modified", value(info.modified.clone())));
                }
            }
            if let Some(d) = objs.and_then(|o| o.dict(name)) {
                facts.push((
                    "Status",
                    value(format!(
                        "{} · {} elements · {}",
                        d.status,
                        d.elements,
                        bytes(d.bytes)
                    )),
                ));
                if !d.source.is_empty() {
                    facts.push(("Source", mono(d.source.clone())));
                }
                if !d.last_exception.is_empty() {
                    facts.push((
                        "Last exception",
                        text(d.last_exception.clone())
                            .font(k.ty.small)
                            .color(k.c.danger.fg)
                            .wrap()
                            .w_full(),
                    ));
                }
            }
        }
        NodeId::Column(db, tb, c) => {
            title = format!("{db}.{tb}.{c}");
            if let Some(info) = t
                .catalog
                .columns(db, tb)
                .and_then(|v| v.iter().find(|x| x.name == *c).cloned())
            {
                facts.push(("Type", mono(info.type_text.clone())));
                if !info.default_kind.is_empty() {
                    facts.push((
                        "Default",
                        mono(format!("{} {}", info.default_kind, info.default_expression)),
                    ));
                }
                if !info.codec.is_empty() {
                    facts.push(("Codec", mono(info.codec.clone())));
                }
                let mut keys = Vec::new();
                for (on, w) in [
                    (info.in_primary_key, "primary"),
                    (info.in_sorting_key, "sorting"),
                    (info.in_partition_key, "partition"),
                    (info.in_sampling_key, "sampling"),
                ] {
                    if on {
                        keys.push(w);
                    }
                }
                if !keys.is_empty() {
                    facts.push(("In keys", value(keys.join(", "))));
                }
                if info.compressed > 0 {
                    facts.push((
                        "Size",
                        value(format!(
                            "{} compressed · {} uncompressed",
                            bytes(info.compressed),
                            bytes(info.uncompressed)
                        )),
                    ));
                }
                if !info.comment.is_empty() {
                    facts.push(("Comment", value(info.comment.clone())));
                }
            }
        }
        _ => return None,
    }
    let mut body = col().key("schema/inspector").w_full().gap(10.0);
    for (name, v) in facts {
        body = body.child(col().w_full().gap(2.0).child(label(name)).child(v));
    }
    body = body.child(buttons(s, &node, vcx));
    let ddl_id = match &node {
        NodeId::Database(_) | NodeId::Object(..) => Some(node.id()),
        _ => None,
    };
    let mut commands = Vec::new();
    if let Some(id) = ddl_id {
        let ddl = match t.ddl.get(&id) {
            Some(Ok(d)) => {
                commands.push(d.clone());
                ddl_view(d, vcx)
            }
            Some(Err(e)) => text(e.clone())
                .key("schema/inspector/ddl")
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap()
                .w_full(),
            None => text("Loading DDL…")
                .key("schema/inspector/ddl")
                .font(k.ty.small)
                .color(k.c.text_faint),
        };
        body = body.child(col().w_full().gap(4.0).child(label("DDL")).child(ddl));
    }
    Some(Inspector {
        title,
        body,
        commands,
    })
}

fn ddl_view(ddl: &str, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let spans = crate::features::query::highlight::spans(ddl, k);
    let copy = ddl.to_owned();
    col()
        .w_full()
        .gap(4.0)
        .child(
            rich(ddl.to_owned(), spans)
                .key("schema/inspector/ddl")
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .selection_color(k.selection())
                .wrap()
                .w_full()
                .padding(8.0)
                .radius(k.radius.md)
                .fill(k.c.layer_02),
        )
        .child(
            Button::new("Copy DDL")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .icon(k.glyph.copy)
                .on_press_tx(move |_s: &mut AppState, tx: &mut Tx| tx.copy(copy.clone()))
                .build(k)
                .key("schema/inspector/copy"),
        )
}

fn buttons(s: &AppState, node: &NodeId, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let small = |b: Button| b.control_size(ControlSize::Small);
    let id = node.id();
    let has_tab = crate::features::query::active(s).is_some();
    let mut r = row().gap(6.0).flex_wrap();
    let insert_id = id.clone();
    r = r.child(
        small(Button::new("Insert name"))
            .shortcut("⌥↩")
            .disabled(!has_tab)
            .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                super::insert_name(s, &insert_id);
            })
            .build(k)
            .key("schema/inspector/insert"),
    );
    if let NodeId::Object(db, name) = node {
        let (open_db, open_name) = (db.clone(), name.clone());
        let (db, name) = (db.clone(), name.clone());
        r = r.child(
            small(Button::new("Select top 100"))
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    super::select_top(s, &db, &name, tx);
                })
                .build(k)
                .key("schema/inspector/select-top"),
        );
        r = r.child(
            small(Button::new("Open table"))
                .shortcut("⌘E")
                .disabled(s.schema.current.is_none())
                .on_press(move |s: &mut AppState| {
                    if let Some(t) = s.schema.current.clone() {
                        crate::features::table::open(s, t, &open_db, &open_name);
                    }
                })
                .build(k)
                .key("schema/inspector/open"),
        );
    }
    r.child(
        small(Button::new("Refresh"))
            .variant(ButtonVariant::Outline)
            .on_press(|s: &mut AppState| super::refresh(s))
            .build(k)
            .key("schema/inspector/refresh"),
    )
}

/// The failed load under `parent`, if it failed.
fn failure<'a>(t: &'a TargetSchema, parent: &NodeId) -> Option<&'a LoadError> {
    let mark = match parent {
        NodeId::Database(db) => t.db_marks.get(db),
        NodeId::Object(db, tb) => t.col_marks.get(&(db.clone(), tb.clone())),
        _ => return None,
    };
    match mark {
        Some(LoadMark::Failed(e)) => Some(e),
        _ => None,
    }
}

/// A failed load as the 02-ux error envelope: the message, Details (the full exception or
/// chctl's stderr tail) and Retry (FU-14). Keys: `schema/inspector/error`, `…/error/details`,
/// `…/error/retry`.
fn error(s: &AppState, parent: &NodeId, e: &LoadError, vcx: &mut ViewCtx<'_>) -> Inspector {
    let k = vcx.th.kit;
    let (title, what) = match parent {
        NodeId::Database(db) => (db.clone(), format!("Couldn't load the objects of {db}")),
        NodeId::Object(db, tb) => (
            format!("{db}.{tb}"),
            format!("Couldn't load the columns of {db}.{tb}"),
        ),
        _ => (
            "Schema".to_owned(),
            "Couldn't load the databases".to_owned(),
        ),
    };
    // Retry reloads under the placeholder's parent; the root's is not a node id.
    let parent = match parent {
        NodeId::Database(_) | NodeId::Object(..) => parent.id(),
        _ => "root".to_owned(),
    };
    let mut card = Card::new()
        .title(what, Some(k.glyph.close))
        .description(e.message.clone());
    if let Some(d) = &e.details {
        card = card.child(
            Collapsible::new("Details", s.schema.error_details_open)
                .child(
                    text(d.clone())
                        .key("schema/inspector/error/details")
                        .font(k.ty.mono)
                        .color(k.c.text_muted)
                        .wrap()
                        .selectable(true),
                )
                .on_toggle(|s: &mut AppState| {
                    s.schema.error_details_open = !s.schema.error_details_open;
                })
                .build(k),
        );
    }
    card = card.child(
        row().pt(4.0).child(
            Button::new("Retry")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| super::retry(s, &parent))
                .build(k)
                .key("schema/inspector/error/retry"),
        ),
    );
    Inspector {
        title,
        body: col()
            .key("schema/inspector/error")
            .w_full()
            .child(card.accent(k.c.danger.fg).build(k)),
        commands: Vec::new(),
    }
}
