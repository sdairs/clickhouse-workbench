//! The Lineage tab's toolbar (WB-035, FU-19): the title, the database chips (the first
//! [`DB_CHIPS`], the rest behind "+N more ▾"), the warning chips, diagnostics, refresh and fit.

use rune::{El, Tx, el, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Spinner};

use super::canvas;
use super::source::FetchWarning;
use super::view::{FIT_ICON, REFRESH_ICON, diagnostics};
use super::{Cached, LineageTab, cards};
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::{StatusHue, Theme};

fn chip(th: &Theme, key: String, label: String, on: bool) -> El {
    let k = th.kit;
    let mut c = row()
        .key(key)
        .role("radio")
        .label(label.clone())
        .h(24.0)
        .px(9.0)
        .radius(k.radius.sm)
        .center()
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(if on { k.c.text_strong } else { k.c.text_muted })
                .a11y_hidden(),
        );
    if on {
        c = c.fill(k.c.layer_03).border(1.0, k.c.border_strong);
    } else {
        c = c.border(1.0, k.c.border_muted);
    }
    c
}

/// Database chips shown before the rest go under "+N more ▾" (FU-19).
pub const DB_CHIPS: usize = 5;

pub(super) fn toolbar(
    s: &AppState,
    id: TabId,
    tab: &LineageTab,
    cache: Option<&Cached>,
    th: &Theme,
    layer: &mut Vec<El>,
) -> El {
    let k = th.kit;
    let mut bar = row()
        .key("lineage/toolbar")
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .child(
            text(format!("Lineage · {}", super::target_name(s, &tab.target)))
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .pr(8.0),
        );
    let data = cache.and_then(|c| c.data.as_ref());
    if let Some(d) = data {
        let mut dbs: std::collections::BTreeMap<&str, usize> = Default::default();
        for n in &d.graph.nodes {
            if let Some(db) = n.database.as_deref() {
                *dbs.entry(db).or_default() += 1;
            }
        }
        let mut chips = row()
            .key("lineage/databases")
            .role("radiogroup")
            .label("Database")
            .gap(4.0)
            .center_y()
            .child(
                chip(
                    th,
                    "lineage/db/all".into(),
                    format!("All {}", d.graph.nodes.len()),
                    tab.database.is_none(),
                )
                .on_press(move |s: &mut AppState| super::filter(s, id, None)),
            );
        // The first [`DB_CHIPS`] (and the filtered one) as chips; the rest in a menu.
        let shown: Vec<(&str, usize)> = dbs
            .iter()
            .enumerate()
            .filter(|(i, (db, _))| *i < DB_CHIPS || tab.database.as_deref() == Some(**db))
            .map(|(_, (db, n))| (*db, *n))
            .collect();
        let rest: Vec<String> = dbs
            .keys()
            .filter(|db| !shown.iter().any(|(d, _)| d == *db))
            .map(|db| (*db).to_owned())
            .collect();
        for (db, n) in shown {
            let name = db.to_owned();
            chips = chips.child(
                chip(
                    th,
                    format!("lineage/db/{}", cards::key_part(db)),
                    format!("{db} {n}"),
                    tab.database.as_deref() == Some(db),
                )
                .on_press(move |s: &mut AppState| super::filter(s, id, Some(name.clone()))),
            );
        }
        let mut more_el = None;
        if !rest.is_empty() {
            let more = rune_kit::Select::new("lineage/db/more", &rest)
                .label(format!("+{} more", rest.len()))
                .placeholder(format!("+{} more", rest.len()))
                .appearance(rune_kit::SelectAppearance::Inline)
                .current(None)
                .width(110.0)
                .open(tab.more_open)
                .on_toggle(move |s: &mut AppState| {
                    if let Some(t) = s.lineage.tabs.get_mut(&id) {
                        t.more_open = !t.more_open;
                    }
                })
                .on_close(move |s: &mut AppState| {
                    if let Some(t) = s.lineage.tabs.get_mut(&id) {
                        t.more_open = false;
                    }
                })
                .on_choose(move |s: &mut AppState, db: &str, _: &mut Tx| {
                    if let Some(t) = s.lineage.tabs.get_mut(&id) {
                        t.more_open = false;
                    }
                    super::filter(s, id, Some(db.to_owned()));
                })
                .build(k, layer);
            more_el = Some(el().key("lineage/db/more/box").child(more));
        }
        // Many databases: the chips scroll sideways in a viewport that gives way, so every
        // database stays reachable and ⟳ and fit stay on screen.
        bar = bar.child(
            el().key("lineage/databases/scroll")
                .scroll_x()
                .scroll_edge_fade(48.0)
                .shrink()
                .min_w(0.0)
                .child(chips),
        );
        // Outside the scrolling chips, so it's always in reach.
        if let Some(m) = more_el {
            bar = bar.child(m);
        }
    }
    bar = bar.child(el().grow(1.0));
    if let Some(d) = data {
        for (i, w) in d.warnings.iter().enumerate() {
            // A ClickPipes exit 4 is worded for its cause, like the map's chip (FU-19).
            let why = (*w == FetchWarning::PipesNeedSignIn)
                .then(|| super::pipes_auth::current(s))
                .flatten();
            if let Some(why) = why {
                bar = bar.child(super::pipes_auth::chip(
                    why,
                    format!("lineage/warning/{i}"),
                    k,
                ));
                continue;
            }
            let label = match w {
                FetchWarning::PipesNeedSignIn => "ClickPipes unavailable".to_owned(),
                w => w.chip(),
            };
            // Neutral, not amber: amber is for transitions only (FU-10, FU-19).
            bar = bar.child(
                row()
                    .key(format!("lineage/warning/{i}"))
                    .role("status")
                    .label(label.clone())
                    .h(24.0)
                    .px(8.0)
                    .radius(k.radius.sm)
                    .center()
                    .fill(k.c.layer_02)
                    .border(1.0, k.c.border_strong)
                    .child(
                        text(label)
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .a11y_hidden(),
                    ),
            );
        }
        let (summary, _) = diagnostics(&d.graph);
        if !summary.is_empty() {
            let open = tab.diagnostics_open;
            bar = bar.child(
                row()
                    .key("lineage/diagnostics")
                    .role("button")
                    .label(format!("Diagnostics: {summary}"))
                    .h(24.0)
                    .px(8.0)
                    .gap(6.0)
                    .radius(k.radius.sm)
                    .center()
                    .fill(if open { k.c.layer_03 } else { k.c.layer_01 })
                    .border(1.0, k.c.border_muted)
                    // Muted, not amber: amber is for transitions only (FU-10).
                    .child(text("⚠").font(k.ty.small).color(k.c.text_muted))
                    .child(text(summary).font(k.ty.small).color(k.c.text_base))
                    .on_press(move |s: &mut AppState| {
                        if let Some(t) = s.lineage.tabs.get_mut(&id) {
                            t.diagnostics_open = !t.diagnostics_open;
                        }
                    }),
            );
        }
    }
    let loading = cache.is_some_and(|c| c.loading);
    let refresh = if loading {
        el().key("lineage/refresh")
            .role("progressbar")
            .label("Refreshing")
            .size(28.0, 28.0)
            .center()
            .child(
                Spinner::new()
                    .size(14.0)
                    .color(th.t.status(StatusHue::Transition))
                    .build(k)
                    .a11y_hidden(),
            )
    } else {
        IconButton::new(&REFRESH_ICON)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Refresh lineage")
            .help("Refresh lineage")
            .shortcut("⌘R")
            .on_press(move |s: &mut AppState| super::refresh(s, id))
            .build(k)
            .key("lineage/refresh")
    };
    bar.child(refresh).child(
        IconButton::new(&FIT_ICON)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Fit to view")
            .help("Fit to view")
            .shortcut("⌘0")
            .disabled(tab.shown.is_none())
            .on_press(move |s: &mut AppState| {
                if let Some(t) = s.lineage.tabs.get_mut(&id) {
                    canvas::fit(t);
                }
            })
            .build(k)
            .key("lineage/fit"),
    )
}
