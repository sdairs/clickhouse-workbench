//! The Compare tab (WB-039 "UI", 02-ux "Compare"): the header (left target and database ⇄ right
//! target and database, Swap, Compare, Generate migration), the page switch, the two side strips
//! and the pages: Objects (category chips, search, the virtualized summary and the split diff),
//! Version and Row counts here, Settings in [`super::settings_tab`]. With no run it shows the
//! remembered pairs.

use std::time::SystemTime;

use rune::{Cx, El, ScrollSpec, Tx, col, el, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Combobox, ComboboxOption, ControlSize, Select, SelectAppearance, Spinner,
};
use wb_core::TargetId;

use super::load::STEPS;
use super::{Page, Side, SideState, target_name};
use crate::feature::ViewCtx;
use crate::features::query::state::DbList;
use crate::features::query::target_chip::status_word;
use crate::shell::{self, TabId};
use crate::state::AppState;
use crate::theme::{StatusHue, status_dot};

pub fn tab_view(s: &AppState, _: TabId, _: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut c = col()
        .key("compare/view")
        .w_full()
        .h_full()
        .min_h(0.0)
        .padding(16.0)
        .gap(12.0)
        .fill(k.c.page)
        .child(header(s, vcx));
    match &s.compare.run {
        None => c = c.child(pairs(s, vcx)),
        Some(_) => {
            c = c.child(pages(s, vcx)).child(sides(s, vcx));
            let page = match s.compare.page {
                Page::Objects => return c.child(super::objects_view::objects(s, vcx)),
                Page::Version => super::pages::version(s, vcx),
                Page::Settings => super::settings_tab::page(s, vcx),
                Page::Rows => super::pages::rows_page(s, vcx),
            };
            c = c.child(
                col()
                    .key("compare/page")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(page),
            );
        }
    }
    c
}

fn target_combo(s: &AppState, side: Side, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let current = match side {
        Side::Left => s.compare.draft.left.clone(),
        Side::Right => s.compare.draft.right.clone(),
    };
    let options: Vec<ComboboxOption> = super::clickhouse_targets(s)
        .iter()
        .map(|t| {
            let mut o = ComboboxOption::new(t.id.key(), t.display_name.clone());
            o.detail = match &t.env {
                Some(e) => format!("{} · {}", e.label(), status_word(t.status)),
                None => status_word(t.status).to_owned(),
            };
            o
        })
        .collect();
    let chosen = current.as_ref().and_then(|c| s.inventory.store.get(c));
    let mut trigger = row()
        .key(format!("compare/{}/chip", side.id()))
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted);
    match chosen {
        Some(t) => {
            let (hue, pulse) = crate::features::local_servers::rows::status_hue(t.status);
            trigger = trigger.child(status_dot(th.t, hue, pulse)).child(
                text(t.display_name.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.text_strong),
            );
            if let Some(b) = crate::features::env_tags::badge::env_badge(t.env.as_ref(), th) {
                trigger = trigger.child(b);
            }
        }
        None => {
            trigger = trigger.child(
                text(match side {
                    Side::Left => "Left target",
                    Side::Right => "Right target",
                })
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
            );
        }
    }
    trigger = trigger.child(text("▾").font(k.ty.small).color(k.c.text_faint));
    let key = current.as_ref().map(TargetId::key);
    let state = match side {
        Side::Left => &s.compare.left_combo,
        Side::Right => &s.compare.right_combo,
    };
    let access: fn(&mut AppState) -> &mut rune_kit::ComboboxState = match side {
        Side::Left => |s| &mut s.compare.left_combo,
        Side::Right => |s| &mut s.compare.right_combo,
    };
    Combobox::new(format!("compare/{}", side.id()), state, &options, access)
        .label(match side {
            Side::Left => "Left target",
            Side::Right => "Right target",
        })
        .current(key.as_deref())
        .search_placeholder("Search ClickHouse targets")
        .empty_message("No ClickHouse targets")
        .trigger(trigger)
        .on_choose(move |s: &mut AppState, key: &str, _: &mut Tx| {
            if let Some(t) = TargetId::from_key(key) {
                match side {
                    Side::Left => s.compare.draft.left = Some(t),
                    Side::Right => s.compare.draft.right = Some(t),
                }
            }
            access(s).close();
        })
        .build(k, vcx.layer)
}

fn db_select(s: &AppState, side: Side, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let d = &s.compare.draft;
    let (target, current) = match side {
        Side::Left => (d.left.as_ref(), d.left_db.clone()),
        Side::Right => (d.right.as_ref(), d.right_db().to_owned()),
    };
    let mut options: Vec<String> = match target.and_then(|t| s.query.databases.get(t)) {
        Some(DbList::Ready(v)) => v
            .iter()
            .filter(|d| !wb_query::catalog::is_hidden(d))
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    if !options.contains(&current) {
        options.insert(0, current.clone());
    }
    Select::new(format!("compare/{}-db", side.id()), &options)
        .label(match side {
            Side::Left => "Left database",
            Side::Right => "Right database",
        })
        .appearance(SelectAppearance::Inline)
        .current(Some(current.as_str()))
        .width(150.0)
        .open(s.compare.db_open == Some(side))
        .on_toggle(move |s: &mut AppState| {
            let open = s.compare.db_open != Some(side);
            s.compare.db_open = open.then_some(side);
            let t = match side {
                Side::Left => s.compare.draft.left.clone(),
                Side::Right => s.compare.draft.right.clone(),
            };
            if open && let Some(t) = t {
                crate::features::query::conn::fetch_databases(s, &t);
            }
        })
        .on_close(|s: &mut AppState| s.compare.db_open = None)
        .on_choose(move |s: &mut AppState, db: &str, _: &mut Tx| {
            s.compare.db_open = None;
            let d = &mut s.compare.draft;
            match side {
                Side::Left => {
                    // The right follows the left until it is set on its own.
                    d.left_db = db.to_owned();
                }
                Side::Right => {
                    d.right_db = (db != d.left_db).then(|| db.to_owned());
                }
            }
        })
        .build(k, vcx.layer)
}

fn header(s: &AppState, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let d = &s.compare.draft;
    let ready = d.left.is_some() && d.right.is_some();
    let same = s
        .compare
        .run
        .as_ref()
        .zip(d.pair(SystemTime::UNIX_EPOCH))
        .is_some_and(|(r, p)| r.pair.same_sides(&p));
    let drift = s.compare.comparison().is_some_and(|c| c.has_drift());
    let run_label = if same { "Compare again" } else { "Compare" };
    row()
        .key("compare/header")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            text("Compare")
                .role("heading")
                .font(k.ty.body_medium)
                .color(k.c.text_strong),
        )
        .child(target_combo(s, Side::Left, vcx))
        .child(db_select(s, Side::Left, vcx))
        .child(
            Button::new("⇄")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!ready)
                .on_press(super::swap)
                .build(k)
                .key("compare/swap")
                .help("Swap sides"),
        )
        .child(target_combo(s, Side::Right, vcx))
        .child(db_select(s, Side::Right, vcx))
        .child(spacer())
        .child(
            Button::new(run_label)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(!ready)
                .on_press(super::run_draft)
                .build(k)
                .key("compare/run"),
        )
        .child(
            Button::new("Generate migration")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(!drift)
                .on_press(super::generate)
                .build(k)
                .key("compare/generate")
                .help(if drift {
                    "A script that changes the left to match the right (never run by itself)"
                } else {
                    "Nothing differs (or a side hasn't loaded)"
                }),
        )
}

fn pairs(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let list = s.compare.store.pairs();
    let mut c = col().key("compare/pairs").w_full().gap(6.0).child(
        text("REMEMBERED PAIRS")
            .font(k.ty.text_xsmall_medium)
            .color(k.c.text_muted),
    );
    if list.is_empty() {
        return c.child(el().w_full().h(140.0).child(shell::empty_state(
            k,
            "compare/pairs/empty",
            "No compare pairs yet",
            shell::empty_detail(
                k,
                "Pick a left and a right ClickHouse target above, then Compare. Both sides are only read.",
            ),
        )));
    }
    let now = SystemTime::now();
    for (i, p) in list.iter().enumerate() {
        let ago = now
            .duration_since(p.last_used)
            .map(|d| super::pages::span(d.as_secs()))
            .unwrap_or_default();
        let pair = p.clone();
        let title = p.name.clone().unwrap_or_else(|| super::pair_title(s, p));
        let mut detail = format!("last compared {ago} ago");
        if p.name.is_some() {
            detail = format!("{} · {detail}", super::pair_title(s, p));
        }
        c = c.child(
            row()
                .key(format!("compare/pair/{i}/row"))
                .w_full()
                .max_w(760.0)
                .px(12.0)
                .py(8.0)
                .gap(12.0)
                .center_y()
                .radius(k.radius.md)
                .fill(k.c.layer_01)
                .border(1.0, k.c.border_muted)
                .child(
                    col()
                        .w(0.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(title)
                                .font(k.ty.ui_medium)
                                .color(k.c.text_strong)
                                .truncate(),
                        )
                        .child(
                            text(detail)
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .truncate(),
                        ),
                )
                .child(
                    Button::new("Compare")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            s.compare.draft = super::Draft::of(&pair);
                            super::run_draft(s);
                        })
                        .build(k)
                        .key(format!("compare/pair/{i}")),
                ),
        );
    }
    c
}

fn pages(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut r = row().key("compare/tabs").gap(4.0).center_y();
    for p in Page::ALL {
        let on = s.compare.page == p;
        r = r.child(
            Button::new(p.title())
                .variant(if on {
                    ButtonVariant::Outline
                } else {
                    ButtonVariant::GhostMuted
                })
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| s.compare.page = p)
                .build(k)
                .key(format!("compare/tab/{}", p.id()))
                .role("tab")
                .checked(on),
        );
    }
    r
}

fn side_card(s: &AppState, side: Side, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let Some(r) = &s.compare.run else {
        return col();
    };
    let (t, db) = match side {
        Side::Left => (&r.pair.left, &r.pair.left_db),
        Side::Right => (&r.pair.right, &r.pair.right_db),
    };
    let name = target_name(s, t);
    let key = format!("compare/side/{}", side.id());
    let mut c = row()
        .key(key.clone())
        .w(0.0)
        .grow(1.0)
        .min_w(0.0)
        .px(10.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted);
    let label = |t: String| text(t).font(k.ty.small_medium).color(k.c.text_strong);
    match &r.sides[side.i()] {
        SideState::Ready(d) => {
            let detail = if d.missing_db {
                format!("{db} not found on this server")
            } else {
                format!(
                    "{db} · {} · {} objects",
                    d.facts.version,
                    d.inv.objects.len()
                )
            };
            c = c
                .label(format!("{name}: loaded"))
                .child(status_dot(th.t, StatusHue::Running, false))
                .child(label(name))
                .child(
                    text(detail)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate(),
                );
        }
        SideState::Loading { step, what } => {
            c = c
                .role("progressbar")
                .label(format!("{name}: reading {what}"))
                .child(
                    Spinner::new()
                        .size(12.0)
                        .color(th.t.status(StatusHue::Transition))
                        .build(k),
                )
                .child(label(name))
                .child(
                    text(format!("{db} · reading {what} ({step}/{STEPS})"))
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                );
        }
        SideState::NeedsWake => {
            c = c
                .child(status_dot(th.t, StatusHue::Transition, false))
                .child(label(name.clone()))
                .child(text("idle").font(k.ty.small).color(k.c.text_muted))
                .child(spacer())
                .child(
                    Button::new(format!("Wake {name} to compare"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| super::wake(s, side))
                        .build(k)
                        .key(format!("{key}/wake")),
                );
        }
        SideState::Failed(e) => {
            c = c
                .label(format!("{name}: failed"))
                .child(status_dot(th.t, StatusHue::Failed, false))
                .child(label(name))
                .child(
                    text(e.message.clone())
                        .key(format!("{key}/error"))
                        .font(k.ty.small)
                        .color(k.c.danger.fg)
                        .truncate()
                        .shrink()
                        .min_w(0.0)
                        .help(e.details.clone().unwrap_or_else(|| e.message.clone())),
                );
        }
    }
    c
}

fn sides(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut r = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(side_card(s, Side::Left, vcx))
        .child(text("⇄").font(k.ty.ui).color(k.c.text_faint))
        .child(side_card(s, Side::Right, vcx));
    if let Some(note) = s.compare.comparison().and_then(|c| c.database_note()) {
        r = r.child(
            text(note)
                .key("compare/db-engine")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    r
}
