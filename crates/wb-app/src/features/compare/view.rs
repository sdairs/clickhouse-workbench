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

/// ⇄: two opposed arrows.
static SWAP: rune::Icon = rune::Icon {
    name: "wb-compare-swap",
    view: 16.0,
    body: r#"<path d="M3 5.5H12.5M10 3L12.5 5.5L10 8M13 10.5H3.5M6 8L3.5 10.5L6 13" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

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
    let mut options: Vec<ComboboxOption> = super::clickhouse_targets(s)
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
    // "Org: <name> · change in the sidebar" (FU-21).
    options.extend(crate::features::query::target_chip::org_note(s));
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
    // No target yet: nothing to pick from, so the picker reads "—" and stays off (FU-10).
    let none = target.is_none();
    let current = if none { "—".to_owned() } else { current };
    if !options.contains(&current) {
        options.insert(0, current.clone());
    }
    let select = Select::new(format!("compare/{}-db", side.id()), &options)
        .label(match side {
            Side::Left => "Left database",
            Side::Right => "Right database",
        })
        .appearance(SelectAppearance::Inline)
        .current(Some(current.as_str()))
        .width(150.0)
        .disabled(none)
        .open(s.compare.db_open == Some(side) && !none)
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
        .build(k, vcx.layer);
    // Boxed like the target chip, so the pair reads target · database on each side.
    row()
        .key(format!("compare/{}-db/box", side.id()))
        .h(28.0)
        .pl(2.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted)
        .opacity(if none { 0.6 } else { 1.0 })
        .child(select)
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
    // Generate is enabled once both sides compared: with nothing to migrate it opens the
    // "Left already matches right" preview (FU-19), so the button and the dialog agree.
    let compared = s.compare.comparison();
    let drift = compared.is_some_and(|c| c.has_drift());
    let run_label = if same { "Compare again" } else { "Compare" };
    // "Compare again" waits until both sides are awake (FU-10).
    let asleep = same && super::waiting_for_wake(s);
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
            // A visible ⇄ (FU-10): a drawn glyph, the text one is a speck at button size.
            rune_kit::IconButton::new(&SWAP)
                .variant(rune_kit::IconButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .label("Swap sides")
                .help("Swap sides")
                .disabled(!ready)
                .on_press(super::swap)
                .build(k)
                .key("compare/swap"),
        )
        .child(target_combo(s, Side::Right, vcx))
        .child(db_select(s, Side::Right, vcx))
        .child(spacer())
        .child(
            Button::new(run_label)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(!ready || asleep)
                .on_press(super::run_draft)
                .build(k)
                .key("compare/run")
                .help(if asleep {
                    "Wake the idle side first"
                } else {
                    "Read both sides again"
                }),
        )
        .child(
            Button::new("Generate migration")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(compared.is_none())
                .on_press(super::generate)
                .build(k)
                .key("compare/generate")
                .help(match compared {
                    Some(_) if drift => crate::features::migration::generate_help(s),
                    Some(_) => "Left already matches right".to_owned(),
                    None => "Compare two targets first".to_owned(),
                }),
        )
        .child(
            Button::new("Send to agent")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(compared.is_none())
                .on_press(super::send_to_agent)
                .build(k)
                .key("compare/send-to-agent")
                .help(match compared {
                    Some(_) => {
                        "Stage this schema comparison diff and open an agent session".to_owned()
                    }
                    None => "Compare two targets first".to_owned(),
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
        // One notation for every pair (FU-10 item 8, FU-19): ● target · db ⇄ ● target · db, each
        // side with its status dot; a pair's own name goes under it.
        let th = vcx.th;
        let side = |t: &wb_core::TargetId, db: &str| {
            let (hue, pulse) = s
                .inventory
                .store
                .get(t)
                .map_or((StatusHue::Unknown, false), |t| {
                    crate::features::local_servers::rows::status_hue(t.status)
                });
            row()
                .gap(6.0)
                .center_y()
                .min_w(0.0)
                .shrink()
                .child(status_dot(th.t, hue, pulse))
                .child(
                    text(format!("{} · {db}", super::target_name(s, t)))
                        .font(k.ty.ui_medium)
                        .color(k.c.text_strong)
                        .truncate(),
                )
        };
        let title = row()
            .key(format!("compare/pair/{i}/title"))
            .label(super::pair_title(s, p))
            .gap(8.0)
            .center_y()
            .min_w(0.0)
            .child(side(&p.left, &p.left_db))
            .child(text("⇄").font(k.ty.ui).color(k.c.text_muted))
            .child(side(&p.right, &p.right_db));
        let mut detail = format!("last compared {ago} ago");
        if let Some(name) = &p.name {
            detail = format!("{name} · {detail}");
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
                        .child(title)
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
            c = c
                .label(format!("{name}: loaded"))
                .child(status_dot(th.t, StatusHue::Running, false))
                .child(label(name));
            if d.missing_db {
                c = c.child(
                    text(format!("{db} not found on this server"))
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                );
            } else {
                // The database and the count never cut; the version gives way (FU-10).
                let n = d.inv.objects.len();
                c = c
                    .child(
                        text(format!(
                            "{db} · {n} object{}",
                            if n == 1 { "" } else { "s" }
                        ))
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                    )
                    .child(
                        text(format!("· {}", d.facts.version))
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .truncate()
                            .help_when_truncated(d.facts.version.clone())
                            .shrink()
                            .min_w(0.0),
                    );
            }
        }
        SideState::Loading { step, what } => {
            let doing = if *what == super::AWAKING {
                format!("{db} · awaking…")
            } else {
                format!("{db} · reading {what}… ({step}/{STEPS})")
            };
            c = c
                .role("progressbar")
                .label(format!("{name}: {doing}"))
                .child(
                    Spinner::new()
                        .size(12.0)
                        .color(th.t.status(StatusHue::Transition))
                        .build(k),
                )
                .child(label(name))
                .child(text(doing).font(k.ty.small).color(k.c.text_muted));
        }
        SideState::NeedsWake => {
            // The one Wake button is in the Objects page's message (FU-10).
            c = c
                .label(format!("{name}: idle"))
                .child(status_dot(th.t, StatusHue::Transition, false))
                .child(label(name))
                .child(text("idle").font(k.ty.small).color(k.c.text_muted));
        }
        SideState::Failed(e) => return failed_card(s, side, &name, e, vcx),
    }
    c
}

/// A side that couldn't be read: FU-05's shared "Couldn't refresh" row (✕, the error without
/// the target's name again, Retry), with the full error under "Details" (FU-10).
fn failed_card(
    s: &AppState,
    side: Side,
    name: &str,
    e: &crate::features::connections::ErrorView,
    vcx: &ViewCtx<'_>,
) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = format!("compare/side/{}", side.id());
    let message = e
        .message
        .strip_prefix(&format!("{name}: "))
        .unwrap_or(&e.message)
        .to_owned();
    let open = s.compare.error_open == Some(side);
    let mut buttons = row().gap(4.0).center_y().child(
        Button::new("Retry")
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| super::retry(s, side))
            .build(k)
            .key(format!("{key}/retry")),
    );
    if e.details.is_some() {
        buttons = buttons.child(
            Button::new(if open { "Details ▴" } else { "Details ▾" })
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    s.compare.error_open = (s.compare.error_open != Some(side)).then_some(side);
                })
                .build(k)
                .key(format!("{key}/details-toggle"))
                .expanded(open),
        );
    }
    let row_el = shell::refresh_failed_row(th, &message)
        .trailing(buttons)
        .build(k)
        .key(format!("{key}/error"))
        .label(format!("{name}: {message}"));
    let mut c = col()
        .key(key.clone())
        .w(0.0)
        .grow(1.0)
        .min_w(0.0)
        .px(4.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(row_el);
    if open && let Some(d) = &e.details {
        c = c.child(
            text(format!("{}\n{d}", e.message))
                .key(format!("{key}/details"))
                .font(k.ty.mono)
                .color(k.c.text_muted)
                .wrap()
                .selectable(true)
                .w_full()
                .px(10.0)
                .pb(8.0),
        );
    }
    c
}

fn sides(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    // Top-aligned: a failed side's card is taller (FU-19, `compare-one-side-error`).
    let r = row()
        .w_full()
        .gap(8.0)
        .items_start()
        .child(side_card(s, Side::Left, vcx))
        .child(text("⇄").font(k.ty.ui).color(k.c.text_muted))
        .child(side_card(s, Side::Right, vcx));
    // The databases' engines (an expected difference) under the cards, so the cards keep their
    // width for the counts (FU-10).
    let mut c = col().w_full().gap(4.0).child(r);
    if let Some(note) = s.compare.comparison().and_then(|c| c.database_note()) {
        c = c.child(
            text(note)
                .key("compare/db-engine")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    c
}
