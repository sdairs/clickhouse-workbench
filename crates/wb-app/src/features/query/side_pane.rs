//! The Query tab's resizable left pane (WB-025): hosts the panes other features register in
//! `side_panes.rs`, picked with a `SegmentedControl`. The choice and width persist with the tab.
//! With nothing registered the pane and its toggle are absent.

use rune::{Cursor, El, Phase, col, el, row};
use rune_kit::SegmentedControl;

use super::side_panes::SIDE_PANES;
use crate::feature::ViewCtx;
use crate::shell::TabId;
use crate::state::AppState;

/// One side pane. Its feature binds its own shortcut and calls [`show`] from it.
pub struct SidePaneSpec {
    /// Unique, never containing `/`: the pane's key part (`query/side/<id>`).
    pub id: &'static str,
    pub title: &'static str,
    pub view: fn(&AppState, TabId, &mut ViewCtx<'_>) -> El,
}

/// The grip's width on the pane's trailing edge (points).
const GRIP_W: f32 = 6.0;

/// Opens the side pane on `pane` for `tab` (a pane's shortcut calls this).
#[allow(dead_code, reason = "called by WB-028's and WB-029's shortcuts")]
pub fn show(s: &mut AppState, tab: TabId, pane: &str) {
    let t = s.query.tab_mut(tab);
    t.side.selected = Some(pane.to_owned());
    if !t.side.pane.is_open() {
        t.side.pane.toggle();
    }
    s.shell.generation += 1;
}

/// `main` with the side pane before it, over `panes` (`SIDE_PANES` in the app).
pub fn wrap(s: &AppState, id: TabId, main: El, vcx: &mut ViewCtx<'_>) -> El {
    wrap_with(s, id, main, vcx, SIDE_PANES)
}

pub fn wrap_with(
    s: &AppState,
    id: TabId,
    main: El,
    vcx: &mut ViewCtx<'_>,
    panes: &[&'static SidePaneSpec],
) -> El {
    let Some(tab) = s.query.tabs.get(&id) else {
        return main;
    };
    if panes.is_empty() || !tab.side.pane.is_open() {
        return main;
    }
    let k = vcx.th.kit;
    let selected = tab
        .side
        .selected
        .as_deref()
        .and_then(|sel| panes.iter().position(|p| p.id == sel))
        .unwrap_or(0);
    let titles: Vec<&str> = panes.iter().map(|p| p.title).collect();
    let picker = SegmentedControl::new(&titles, Some(selected))
        .label("Side pane")
        .width(None)
        .on_pick(move |s: &mut AppState, i: usize, _tx| {
            if let Some(p) = SIDE_PANES.get(i) {
                s.query.tab_mut(id).side.selected = Some(p.id.to_owned());
                s.shell.generation += 1;
            }
        })
        .build(k);
    let pane = panes[selected];
    let width = tab.side.pane.width();
    let body = (pane.view)(s, id, vcx);
    let side = col()
        .key(format!("query/side/{}", pane.id))
        .w(width)
        .h_full()
        .gap(8.0)
        .padding(8.0)
        .fill(k.c.layer_01)
        .child(picker)
        .child(body);
    let grip = el()
        .key("query/side-grip")
        .w(GRIP_W)
        .h_full()
        .cursor(Cursor::ResizeColumn)
        .fill(k.c.border_muted)
        .on_drag(move |s: &mut AppState, d, _| {
            let t = s.query.tab_mut(id);
            match d.phase {
                Phase::Down => d.data = t.side.pane.width(),
                Phase::Move => t.side.pane.set_width(d.data + d.dx),
                Phase::Up => {
                    if d.cancelled() {
                        t.side.pane.set_width(d.data);
                    } else {
                        t.side.pane.set_width(d.data + d.dx);
                    }
                    s.shell.generation += 1;
                }
            }
        })
        .focusable(false);
    row()
        .key("query/split")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(side)
        .child(grip)
        // `min_w(0)`: the column shrinks to what the pane leaves, so a wide grid scrolls inside it
        // instead of widening the column past the main pane's edge (FU-05).
        .child(
            col()
                .key("query/main")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .child(main),
        )
}
