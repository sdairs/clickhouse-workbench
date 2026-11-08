//! The Table page's frame: the header of facts (engine, rows, sizes and ratio, parts, keys, TTL,
//! storage policy, comment, last change, running merges and pending mutations), the sub-tab
//! strip, and the states that stand in for a page (dropped table, target not ready, loading,
//! failed read). Facts wrap at narrow widths (`flex_wrap`).

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Badge, Button, ButtonVariant, ControlSize};
use serde::Deserialize;
use wb_query::catalog::{PartsAgg, TableInfo};
use wb_query::lex::{Tok, tokens};

use super::sql::ttl_clause;
use super::{ErrorView, Load, SubTab, TablePage, lineage_registered, refresh, set_subtab};
use crate::feature::ViewCtx;
use crate::features::query::state::Readiness;
use crate::features::query::status::{fmt_bytes, fmt_rows};
use crate::shell::TabId;
use crate::state::AppState;

/// What the header shows: the `system.tables` row, its full create query and storage policy,
/// the active parts summed, and merges and mutations in flight.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub table: TableInfo,
    pub create_query: String,
    pub storage_policy: String,
    pub sizes: Option<PartsAgg>,
    pub merges: Vec<Merge>,
    pub mutations: Vec<Mutation>,
}

/// One `system.merges` row.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Merge {
    pub result_part_name: String,
    pub elapsed: f64,
    pub progress: f64,
    pub num_parts: u64,
    pub total_size_bytes_compressed: u64,
}

/// One pending `system.mutations` row.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Mutation {
    pub mutation_id: String,
    pub command: String,
    pub create_time: String,
    pub parts_to_do: i64,
    pub latest_fail_reason: String,
}

/// The keywords that start a clause after the engine in `engine_full`.
const CLAUSES: [&str; 7] = [
    "PARTITION",
    "PRIMARY",
    "ORDER",
    "SAMPLE",
    "TTL",
    "SETTINGS",
    "COMMENT",
];

/// `engine_full`'s first clause: the engine and its arguments, before `PARTITION BY`,
/// `ORDER BY` and the rest.
pub fn engine_clause(engine_full: &str, engine: &str) -> String {
    let mut depth = 0i32;
    for (tok, r) in tokens(engine_full) {
        let w = &engine_full[r.clone()];
        match tok {
            Tok::Punct if w == "(" => depth += 1,
            Tok::Punct if w == ")" => depth -= 1,
            Tok::Keyword
                if depth == 0
                    && r.start > 0
                    && CLAUSES.iter().any(|k| w.eq_ignore_ascii_case(k)) =>
            {
                return engine_full[..r.start].trim().to_owned();
            }
            _ => {}
        }
    }
    let full = engine_full.trim();
    if full.is_empty() {
        engine.to_owned()
    } else {
        full.to_owned()
    }
}

/// `10.8×`: uncompressed over compressed.
pub fn ratio(compressed: u64, uncompressed: u64) -> Option<String> {
    (compressed > 0 && uncompressed > 0)
        .then(|| format!("{:.1}×", uncompressed as f64 / compressed as f64))
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The whole page for tab `id`.
pub fn page(s: &AppState, id: TabId, p: &TablePage, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let body = col().w_full().min_h(0.0).padding(16.0).gap(12.0);
    let target_name = crate::features::lineage::target_name(s, &p.target);
    // The kind names the target, as the sidebar's sections do: "ClickHouse default".
    let target_name = match s.inventory.store.get(&p.target).map(|t| t.kind) {
        Some(wb_core::Engine::ClickHouse) => format!("ClickHouse {target_name}"),
        Some(wb_core::Engine::Postgres) => format!("Postgres {target_name}"),
        None => target_name,
    };
    if p.gone {
        let close = Button::new("Close")
            .control_size(ControlSize::Small)
            .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                s.shell.tabs.activate(id);
                (crate::shell::actions::CLOSE_TAB.run)(s, tx);
            })
            .build(k)
            .key("table/close");
        return body.h_full().child(crate::shell::empty_state(
            k,
            "table/gone",
            &format!("This table no longer exists on {target_name}"),
            col()
                .gap(10.0)
                .center()
                .child(crate::shell::empty_detail(
                    k,
                    &format!(
                        "{}.{} was dropped or renamed since this tab opened.",
                        p.db, p.name
                    ),
                ))
                .child(close),
        ));
    }
    if let Some(st) = not_ready(s, p) {
        return body.h_full().child(st);
    }
    let mut body = body.child(header(id, p, vcx));
    body = body.child(strip(id, p, vcx));
    let content = match &p.info {
        Load::Failed(e) => error_box(e, id, p, vcx),
        Load::Ready(_) => match p.subtab {
            SubTab::Data => super::data::view(s, id, p, vcx),
            SubTab::Columns => super::columns::view(s, id, p, vcx),
            SubTab::Parts => super::parts::view(s, id, p, vcx),
            SubTab::Ddl => super::ddl::view(id, p, vcx),
            SubTab::Lineage => super::ddl::lineage_view(p, vcx),
        },
        _ => loading(k, "Reading the table…"),
    };
    body.child(content)
}

/// The target can't be queried: why, and the resolver's fix where there is one.
fn not_ready(s: &AppState, p: &TablePage) -> Option<El> {
    let k = crate::theme::kit();
    let t = s.inventory.store.get(&p.target);
    let name = crate::features::lineage::target_name(s, &p.target);
    let status = match t.map(crate::features::query::run::readiness_of) {
        Some(Readiness::Ready { .. }) => return None,
        Some(Readiness::NotReady(st)) => Some(st),
        _ => None,
    };
    let line = match status {
        Some(st) => format!(
            "{name} is {}: the table shows once it runs.",
            format!("{st:?}").to_lowercase()
        ),
        None => format!("{name} is not a ClickHouse target the workbench can query."),
    };
    let mut detail = col()
        .gap(10.0)
        .center()
        .child(crate::shell::empty_detail(k, &line));
    if let Some(st) = status
        && let Some(fix) = crate::features::query::target_chip::fix_for(st)
    {
        let target = p.target.clone();
        detail = detail.child(
            Button::new(fix.label())
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Contrast)
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(hook) = s.query.on_fix {
                        hook(s, &target, fix, tx);
                    }
                })
                .build(k)
                .key("table/fix"),
        );
    }
    Some(crate::shell::empty_state(
        k,
        "table/state",
        &format!("{}.{}", p.db, p.name),
        detail,
    ))
}

/// The shared loading row: the transition spinner and the words, as every loading state shows it.
pub fn loading(k: &rune_kit::Kit, words: &str) -> El {
    row()
        .key("table/loading")
        .role("progressbar")
        .label(words.to_owned())
        .w_full()
        .h(48.0)
        .gap(10.0)
        .center()
        .child(
            rune_kit::Spinner::new()
                .size(16.0)
                .color(
                    crate::theme::theme()
                        .t
                        .status(crate::theme::StatusHue::Transition),
                )
                .build(k)
                .a11y_hidden(),
        )
        .child(
            text(words.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
}

/// A failed read: the shared error envelope (FU-11, FU-16 item 7): a ✕ title, the message on
/// one line, the server's whole text behind Details, Retry (reads everything again) and "Copy
/// SQL" when there is a statement behind it.
pub fn error_box(e: &ErrorView, id: TabId, p: &super::TablePage, vcx: &ViewCtx<'_>) -> El {
    error_envelope(e, id, p, None, vcx)
}

/// [`error_box`] with the statement that failed, for "Copy SQL".
pub fn error_envelope(
    e: &ErrorView,
    id: TabId,
    p: &super::TablePage,
    sql: Option<String>,
    vcx: &ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let open = p.details_open;
    let mut actions = vec![
        Button::new("Retry")
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| refresh(s, id))
            .build(k)
            .key("table/retry"),
    ];
    if let Some(q) = sql.filter(|q| !q.is_empty()) {
        actions.push(
            Button::new("Copy SQL")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .icon(k.glyph.copy)
                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(q.clone()))
                .build(k)
                .key("table/copy-sql"),
        );
    }
    crate::widgets::error_envelope::build(
        k,
        crate::widgets::error_envelope::Envelope {
            key: "table/error",
            title: "Couldn't read the table",
            message: &e.message,
            details: e.details.as_deref(),
            guidance: &[],
            open,
        },
        move |s: &mut AppState| {
            if let Some(p) = s.table.pages.get_mut(&id) {
                p.details_open = !p.details_open;
            }
        },
        actions,
    )
}

/// One `label value` fact.
fn fact(k: &rune_kit::Kit, key: &str, label: &str, value: String) -> El {
    let mut r = row().key(format!("table/header/{key}")).gap(5.0).center_y();
    if !label.is_empty() {
        r = r.child(
            text(label.to_owned())
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    r.child(
        text(value)
            .key("value")
            .font(k.ty.mono)
            .color(k.c.text_base)
            .truncate()
            .max_w(420.0)
            .shrink(),
    )
}

fn header(id: TabId, p: &TablePage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let refresh_btn = Button::new("Refresh")
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut AppState| refresh(s, id))
        .build(k)
        .key("table/refresh");
    let mut top = row().w_full().gap(10.0).center_y().child(
        text(p.name.clone())
            .role("heading")
            .font(k.ty.body_medium)
            .color(k.c.text_strong),
    );
    let mut facts = row().w_full().gaps(6.0, 14.0).center_y().flex_wrap();
    let mut keys = row().w_full().gaps(6.0, 14.0).center_y().flex_wrap();
    if let Some(h) = p.info.ready() {
        let t = &h.table;
        // The catalog's badge for every engine ("MT", "V", "Kafka"), as the schema tree shows
        // it (FU-16 item 11).
        if !t.badge.is_empty() {
            top = top.child(Badge::new(t.badge).build(k).key("table/header/badge"));
        }
        facts = facts.child(fact(
            k,
            "engine",
            "",
            engine_clause(&t.engine_full, &t.engine),
        ));
        let rows = h.sizes.as_ref().map(|s| s.rows).or(t.total_rows);
        if let Some(n) = rows {
            facts = facts.child(fact(k, "rows", "rows", fmt_rows(n)));
        }
        if let Some(sz) = &h.sizes {
            let mut v = format!(
                "{} / {}",
                fmt_bytes(sz.compressed),
                fmt_bytes(sz.uncompressed)
            );
            if let Some(r) = ratio(sz.compressed, sz.uncompressed) {
                v.push_str(&format!(" ({r})"));
            }
            facts = facts.child(fact(k, "size", "size", v)).child(fact(
                k,
                "parts",
                "parts",
                sz.parts.to_string(),
            ));
        }
        let mut items: Vec<El> = Vec::new();
        let mut kv = |key: &str, label: &str, v: &str| {
            if !v.trim().is_empty() {
                items.push(fact(k, key, label, v.trim().to_owned()));
            }
        };
        kv("partition", "PARTITION BY", &t.partition_key);
        kv("order", "ORDER BY", &t.sorting_key);
        if t.primary_key.trim() != t.sorting_key.trim() {
            kv("primary", "PRIMARY KEY", &t.primary_key);
        }
        kv("sample", "SAMPLE BY", &t.sampling_key);
        if let Some(ttl) = ttl_clause(&h.create_query) {
            kv("ttl", "TTL", &ttl);
        }
        kv("policy", "storage", &h.storage_policy);
        kv("modified", "modified", &t.modified);
        for it in items {
            keys = keys.child(it);
        }
        if !t.comment.is_empty() {
            keys = keys.child(
                text(t.comment.clone())
                    .key("table/header/comment")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .truncate()
                    .max_w(420.0),
            );
        }
        if !h.merges.is_empty() {
            keys = keys.child(parts_link(
                k,
                id,
                "merges",
                plural(h.merges.len(), "merge running", "merges running"),
            ));
        }
        if !h.mutations.is_empty() {
            keys = keys.child(parts_link(
                k,
                id,
                "mutations",
                plural(h.mutations.len(), "mutation pending", "mutations pending"),
            ));
        }
    }
    top = top.child(spacer()).child(refresh_btn);
    col()
        .key("table/header")
        .w_full()
        .gap(8.0)
        .child(top)
        .child(facts)
        .child(keys)
}

fn parts_link(k: &rune_kit::Kit, id: TabId, key: &str, label: String) -> El {
    Button::new(label)
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .on_press(move |s: &mut AppState| set_subtab(s, id, SubTab::Parts))
        .build(k)
        .key(format!("table/header/{key}"))
}

/// The sub-tab strip; Lineage only once WB-035's feature is registered.
fn strip(id: TabId, p: &TablePage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut r = row()
        .key("table/subtabs")
        .role("tablist")
        .w_full()
        .gap(4.0)
        .center_y()
        .pb(2.0);
    for sub in SubTab::ALL {
        if sub == SubTab::Lineage && !lineage_registered() {
            continue;
        }
        let selected = p.subtab == sub;
        // A view or a stream table has no parts and nothing to link to: Parts is disabled with
        // the reason (FU-16 item 11). A materialized view or Distributed table keeps it, for the
        // link to the table that holds its rows.
        let no_parts = (sub == SubTab::Parts)
            .then(|| p.table().and_then(|t| super::parts::has_parts(t).err()))
            .flatten()
            .filter(|(_, link)| link.is_none());
        let mut b = Button::new(sub.title())
            .control_size(ControlSize::Small)
            .variant(if selected {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::GhostMuted
            })
            .disabled(no_parts.is_some() && !selected);
        if no_parts.is_none() || selected {
            b = b.on_press(move |s: &mut AppState| set_subtab(s, id, sub));
        }
        let mut el = b
            .build(k)
            .role("tab")
            .key(format!("table/subtab/{}", sub.id()));
        if let Some((why, _)) = no_parts {
            el = el.help(format!("No parts: {why}"));
        }
        r = r.child(el);
    }
    r
}
