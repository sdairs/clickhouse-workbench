//! The History side pane (`history/pane`): search, scope (`This target` / `All targets`), the
//! outcome and pinned filters, and the rows of the newest search answer: pinned first, then
//! newest, consecutive identical SQL on a target collapsed to one row `×N`. Up/Down in the
//! search move the cursor row, Return opens it in a new query tab. Each row: first line of SQL
//! (mono, highlighted), target badge, relative time, outcome, rows/elapsed; the cursor row shows
//! Open / Insert / Run again and "…" (the context menu: Pin, Copy SQL, Forget), on one line.

use std::time::{Duration, SystemTime};

use rune::{El, Key, KeyEvent, PointerPress, Tx, col, el, rich, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Kit, MenuItem, SegmentedControl, TextInput,
    context_menu,
};
use uuid::Uuid;
use wb_core::history::{HistoryEntry, Outcome, OutcomeFilter};

use super::{Load, Row, Scope};
use crate::feature::ViewCtx;
use crate::features::query::status::{fmt_elapsed, fmt_rows};
use crate::shell::{self, TabId};
use crate::state::AppState;
use crate::theme::{StatusHue, Theme};

/// The pane.
pub fn view(s: &AppState, tab: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let h = &s.history;
    let mut pane = col()
        .key("history/pane")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .child(search(s, tab, k))
        .child(scope(s, k))
        .child(filters(s, k));
    let target = s.query.tabs.get(&tab).and_then(|t| t.target.clone());
    let body = match &h.load {
        // The spinner and "Loading…", as every loading state shows it.
        Load::Idle | Load::Loading(_) => rune::row()
            .key("history/empty")
            .role("progressbar")
            .label("Loading history…")
            .w_full()
            .h(64.0)
            .gap(10.0)
            .center()
            .child(
                rune_kit::Spinner::new()
                    .size(16.0)
                    .color(vcx.th.t.status(StatusHue::Transition))
                    .build(k)
                    .a11y_hidden(),
            )
            .child(
                rune::text("Loading history…")
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .a11y_hidden(),
            ),
        Load::Failed(e) => shell::empty_state(
            k,
            "history/empty",
            "History couldn't be read",
            shell::empty_detail(k, e),
        ),
        Load::Ready if h.rows.is_empty() => empty(s, tab, k),
        Load::Ready => list(s, tab, vcx),
    };
    pane = pane.child(body).child(menu(s, vcx));
    if let (Some(t), Scope::This) = (target, h.scope)
        && h.entries.iter().any(|e| e.target == t)
    {
        pane = pane.child(
            Button::new("Clear history for this target…")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| s.history.confirm_clear = Some(t.clone()))
                .build(k)
                .key("history/clear"),
        );
    }
    pane
}

fn search(s: &AppState, tab: TabId, k: &Kit) -> El {
    let mut field = TextInput::new(&s.history.search)
        .placeholder("Search history")
        .label("Search history")
        .leading_icon(k.glyph.search);
    // The clear × only once there is something to clear.
    if !s.history.search.text.is_empty() {
        field = field.clear_button();
    }
    field
        .width(None)
        .on_edit(|s: &mut AppState| &mut s.history.search)
        .on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| on_key(s, tab, ev, tx))
        .build(k)
        .key("history/search")
}

/// Up/Down move the cursor row; Return opens it (the first row without one); Esc clears.
fn on_key(s: &mut AppState, _tab: TabId, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    let rows = &s.history.rows;
    let at = s
        .history
        .cursor
        .and_then(|c| rows.iter().position(|r| r.id == c));
    match ev.key {
        Key::Down if !rows.is_empty() => {
            let i = at.map_or(0, |i| (i + 1).min(rows.len() - 1));
            s.history.cursor = Some(rows[i].id);
            true
        }
        Key::Up if !rows.is_empty() => {
            let i = at.map_or(0, |i| i.saturating_sub(1));
            s.history.cursor = Some(rows[i].id);
            true
        }
        Key::Enter => {
            let Some(id) = s.history.cursor.or_else(|| rows.first().map(|r| r.id)) else {
                return true;
            };
            s.history.search.focused = false;
            super::open(s, id);
            true
        }
        Key::Escape if !s.history.search.text.is_empty() => {
            s.history.search.replace_text("");
            true
        }
        _ => false,
    }
}

fn scope(s: &AppState, k: &Kit) -> El {
    let i = match s.history.scope {
        Scope::This => 0,
        Scope::All => 1,
    };
    SegmentedControl::new(&["This target", "All targets"], Some(i))
        .label("History scope")
        .width(None)
        .on_pick(|s: &mut AppState, i: usize, _tx| {
            s.history.scope = if i == 0 { Scope::This } else { Scope::All };
        })
        .build(k)
        .key("history/scope")
}

fn filters(s: &AppState, k: &Kit) -> El {
    let i = match s.history.outcome {
        OutcomeFilter::Any => 0,
        OutcomeFilter::Ok => 1,
        OutcomeFilter::Errors => 2,
    };
    col()
        .w_full()
        .gap(8.0)
        .child(
            SegmentedControl::new(&["Any", "OK", "Errors"], Some(i))
                .label("Outcome")
                .width(None)
                .on_pick(|s: &mut AppState, i: usize, _tx| {
                    s.history.outcome = match i {
                        1 => OutcomeFilter::Ok,
                        2 => OutcomeFilter::Errors,
                        _ => OutcomeFilter::Any,
                    };
                })
                .build(k)
                .key("history/outcome"),
        )
        .child(
            Checkbox::new(s.history.pinned_only)
                .label("Pinned only")
                .on_toggle(|s: &mut AppState| s.history.pinned_only ^= true)
                .build(k)
                .key("history/pinned-only"),
        )
}

fn empty(s: &AppState, tab: TabId, k: &Kit) -> El {
    let h = &s.history;
    let filtered =
        !h.search.text.trim().is_empty() || h.pinned_only || h.outcome != OutcomeFilter::Any;
    let (title, detail) = if filtered {
        (
            "No matching queries",
            "Change the search or the filters.".to_owned(),
        )
    } else {
        let name = s
            .query
            .tabs
            .get(&tab)
            .and_then(|t| t.target.as_ref())
            .and_then(|t| s.inventory.store.get(t))
            .map(|t| t.display_name.clone());
        match (h.scope, name) {
            (Scope::This, Some(n)) => (
                "No queries yet",
                format!("Statements you run on {n} appear here."),
            ),
            _ => (
                "No queries yet",
                "Statements you run appear here.".to_owned(),
            ),
        }
    };
    shell::empty_state(k, "history/empty", title, shell::empty_detail(k, &detail))
}

fn list(s: &AppState, _tab: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let rows: Vec<El> = s
        .history
        .rows
        .iter()
        .filter_map(|r| s.history.entry(r.id).map(|e| row_view(s, e, *r, vcx)))
        .collect();
    col()
        .key("history/list")
        .role("list")
        .label("Query history")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(2.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        // A row cut at the pane's edge fades, so it reads as more below (FU-08).
        .scroll_edge_fade(24.0)
        .children(rows)
}

/// `12 s ago`, `5 min ago`, `3 h ago`, `2 d ago`.
pub fn ago(now: SystemTime, ts: SystemTime) -> String {
    let d = now.duration_since(ts).unwrap_or(Duration::ZERO).as_secs();
    match d {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{} min ago", d / 60),
        3600..86_400 => format!("{} h ago", d / 3600),
        _ => format!("{} d ago", d / 86_400),
    }
}

/// The outcome's glyph, word and hue (02-ux status vocabulary).
pub fn outcome_glyph(o: Outcome) -> (&'static str, &'static str, StatusHue) {
    match o {
        // ● means "running" in the vocabulary; a finished run that worked is a ✓.
        Outcome::Ok => ("✓", "ok", StatusHue::Running),
        Outcome::Capped => ("✓", "ok, capped", StatusHue::Running),
        Outcome::Error => ("✕", "error", StatusHue::Failed),
        Outcome::Cancelled => ("○", "cancelled", StatusHue::Stopped),
        // Abandoned: the server may still have run it — an unknown outcome.
        Outcome::Abandoned => ("?", "abandoned", StatusHue::Unknown),
    }
}

fn meta(e: &HistoryEntry) -> String {
    let mut parts = Vec::new();
    if let Some(n) = e.stats.result_rows {
        parts.push(format!("{} rows", fmt_rows(n)));
    } else if let Some(n) = e.stats.written_rows.filter(|n| *n > 0) {
        parts.push(format!("{} written", fmt_rows(n)));
    }
    if let Some(ms) = e.stats.elapsed_ms {
        parts.push(fmt_elapsed(Duration::from_millis(ms)));
    }
    parts.join(" · ")
}

fn row_view(s: &AppState, e: &HistoryEntry, r: Row, vcx: &mut ViewCtx<'_>) -> El {
    let th: Theme = *vcx.th;
    let k = th.kit;
    let id = e.id;
    let key = format!("history/row/{id}");
    let selected = s.history.cursor == Some(id);
    let line = e.first_line().to_owned();
    let spans = crate::features::query::highlight::spans(&line, k);
    let sql = rich(line.clone(), spans)
        .font(k.ty.mono)
        .color(k.c.text_base)
        .truncate()
        .help_when_truncated(line)
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    let pin = text(if e.pinned { "★" } else { "☆" })
        .key(format!("{key}/pin"))
        .role("button")
        .label(if e.pinned { "Unpin" } else { "Pin" })
        .font(k.ty.ui)
        .color(if e.pinned {
            k.c.text_strong
        } else {
            k.c.text_faint
        })
        .on_press(move |s: &mut AppState| {
            let pinned = s.history.entry(id).is_some_and(|e| e.pinned);
            super::set_pinned(s, id, !pinned);
        });
    let (glyph, word, hue) = outcome_glyph(e.outcome);
    let name = super::target_name(s, e);
    let mut info = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            text(glyph)
                .label(word)
                .font(k.ty.small)
                .color(th.t.status(hue)),
        )
        .child(
            text(name)
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .px(6.0)
                .py(1.0)
                .radius(k.radius.sm)
                .fill(k.c.layer_03)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(
            text(ago(s.history.now(), e.ts))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    let m = meta(e);
    if !m.is_empty() {
        info = info.child(
            text(m)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .shrink(),
        );
    }
    if r.count > 1 {
        info = info.child(
            text(format!("×{}", r.count))
                .key(format!("{key}/count"))
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        );
    }
    let mut body = col()
        .w_full()
        .gap(4.0)
        .child(row().w_full().gap(6.0).center_y().child(sql).child(pin))
        .child(info);
    if selected {
        body = body.child(actions(id, &key, k));
    }
    let mut out = col()
        .key(key)
        .role("listitem")
        .label(e.first_line().to_owned())
        .w_full()
        .px(8.0)
        .py(6.0)
        .radius(k.radius.md)
        .on_press(move |s: &mut AppState| s.history.cursor = Some(id))
        .on_secondary_press(move |s: &mut AppState, p: PointerPress, _tx: &mut Tx| {
            s.history.cursor = Some(id);
            s.history.menu = Some((id, p));
        })
        .child(body);
    if selected {
        out = out
            .fill(crate::theme::brand::PRIMARY_800)
            .border(1.0, k.c.border_focus);
    }
    out
}

fn actions(id: Uuid, key: &str, k: &Kit) -> El {
    let b = |label: &str| {
        Button::new(label)
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
    };
    row()
        .w_full()
        .gap(4.0)
        .flex_wrap()
        .child(
            b("Open")
                .on_press(move |s: &mut AppState| {
                    super::open(s, id);
                })
                .build(k)
                .key(format!("{key}/open")),
        )
        .child(
            b("Insert")
                .on_press(move |s: &mut AppState| super::insert(s, id))
                .build(k)
                .key(format!("{key}/insert")),
        )
        .child(
            b("Run again")
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| super::run_again(s, id, tx))
                .build(k)
                .key(format!("{key}/run")),
        )
        .child(more(id, key, k))
}

/// The menu's anchor when "…" opened it: [`menu`] hangs it under that button.
const FROM_MORE: PointerPress = PointerPress { x: -1.0, y: -1.0 };

/// "…": the row's context menu (Pin, Copy SQL, Forget, …) hanging from the button, so the cursor
/// row's actions stay on one line (FU-16 item 14).
fn more(id: Uuid, key: &str, k: &Kit) -> El {
    let more_key = format!("{key}/more");
    Button::new("…")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .help("More: Pin, Copy SQL, Forget")
        .on_press(move |s: &mut AppState| s.history.menu = Some((id, FROM_MORE)))
        .build(k)
        .key(more_key)
}

/// The row context menu, built into the overlay layer; returns its zero-size trigger.
pub fn menu(s: &AppState, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let trigger = el().key("history/menu-anchor").w(0.0).h(0.0);
    let Some((id, p)) = s.history.menu else {
        return trigger;
    };
    let Some(e) = s.history.entry(id) else {
        return trigger;
    };
    let pinned = e.pinned;
    let done = |s: &mut AppState| s.history.menu = None;
    // Opened from "…": under that button (its last layout), read only while the menu is open.
    let p = if p == FROM_MORE {
        let more = format!("history/row/{id}/more");
        rune::memo::layout(&more).map_or(p, |r| PointerPress {
            x: r[0],
            y: r[1] + r[3],
        })
    } else {
        p
    };
    context_menu("history/menu", trigger, Some(p))
        .item(
            MenuItem::new("Open in new tab").on_select_tx(move |s: &mut AppState, _tx| {
                done(s);
                super::open(s, id);
            }),
        )
        .item(
            MenuItem::new("Insert at caret").on_select_tx(move |s: &mut AppState, _tx| {
                done(s);
                super::insert(s, id);
            }),
        )
        .item(
            MenuItem::new("Run again").on_select_tx(move |s: &mut AppState, tx| {
                done(s);
                super::run_again(s, id, tx);
            }),
        )
        .separator()
        .item(
            MenuItem::new(if pinned { "Unpin" } else { "Pin" }).on_select_tx(
                move |s: &mut AppState, _tx| {
                    done(s);
                    super::set_pinned(s, id, !pinned);
                },
            ),
        )
        .item(
            MenuItem::new("Copy SQL").on_select_tx(move |s: &mut AppState, tx| {
                done(s);
                if let Some(e) = s.history.entry(id) {
                    tx.copy(e.sql.clone());
                }
            }),
        )
        .item(
            MenuItem::new("Forget").on_select_tx(move |s: &mut AppState, _tx| {
                done(s);
                super::forget(s, id);
            }),
        )
        .on_close(|s: &mut AppState| s.history.menu = None)
        .build(k, vcx.layer)
}
