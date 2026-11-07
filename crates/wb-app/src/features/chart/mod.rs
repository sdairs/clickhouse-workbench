//! `chart` (WB-032): the results area's Chart pane. A line, bar or area chart of an entry's loaded
//! rows, its axes picked by [`detect::detect`], drawn from Rune primitives (a `canvas(Shape)` for
//! gridlines and marks, `text` labels placed with `El::absolute`). The user can change the kind,
//! X and the Y set; the choice is kept per result entry in [`State`] (keyed by tab and entry, and
//! reset when the entry is replaced). Hover moves a crosshair by a `Live` offset and re-renders
//! the value card only when the nearest X changes.
//!
//! Keys: `chart/pane`, `chart/kind`, `chart/x`, `chart/y`, `chart/y/<col>`, `chart/plot`,
//! `chart/canvas`, `chart/crosshair`, `chart/card`, `chart/legend/<i>`, `chart/note`,
//! `chart/none`, `chart/x-tick/<i>`, `chart/y-tick/<i>`, `chart/x-title`.

pub mod detect;
pub mod downsample;
pub mod draw;
pub mod hover;
pub mod palette;
pub mod prepare;
pub mod scenes;
#[cfg(test)]
mod tests;
pub mod ticks;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use rune::{El, KeyEvent, Live, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Placement, SegmentedControl, popover,
};

use crate::action::Action;
use crate::feature::{AppTime, Feature, ViewCtx};
use crate::features::results::ResultEntry;
use crate::features::results::panes::PaneSpec;
use crate::shell::TabId;
use crate::state::AppState;

pub use detect::detect;

/// A chart's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChartKind {
    Line,
    Bar,
    Area,
}

impl ChartKind {
    pub const ALL: [ChartKind; 3] = [ChartKind::Line, ChartKind::Bar, ChartKind::Area];

    pub fn title(self) -> &'static str {
        match self {
            ChartKind::Line => "Line",
            ChartKind::Bar => "Bar",
            ChartKind::Area => "Area",
        }
    }
}

/// The X axis: a column of the result, or the row number.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum XAxis {
    Time { col: usize, tz: Option<String> },
    Category { col: usize },
    Numeric { col: usize },
    RowNumber,
}

impl XAxis {
    pub fn col(&self) -> Option<usize> {
        match self {
            XAxis::Time { col, .. } | XAxis::Category { col } | XAxis::Numeric { col } => {
                Some(*col)
            }
            XAxis::RowNumber => None,
        }
    }
}

/// What a chart draws.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ChartSpec {
    pub kind: ChartKind,
    pub x: XAxis,
    /// The Y columns, in order.
    pub ys: Vec<usize>,
    /// A long-format split: one series per value of this column (with one Y).
    pub split_by: Option<usize>,
}

/// One entry's chart: the user's picks, the plot size, hover and the cached drawing.
pub struct EntryChart {
    /// The entry it belongs to (its SQL's `Arc` address): a new run resets the chart.
    pub ident: usize,
    /// The user's spec; `None` follows [`detect`].
    pub spec: Option<ChartSpec>,
    /// Series the legend hid.
    pub hidden: BTreeSet<usize>,
    /// The plot container's size, from its layout.
    pub size: Option<[f32; 2]>,
    /// The hover bucket (nearest X) the card shows.
    pub hover: Option<usize>,
    /// The crosshair's offset in the plot: `[x, plot top]`.
    pub crosshair: Live<[f32; 2]>,
    /// The Y picker is open.
    pub y_open: bool,
    /// The X picker is open.
    pub x_open: bool,
    pub cache: Option<draw::Drawn>,
}

impl EntryChart {
    fn new(ident: usize) -> Self {
        EntryChart {
            ident,
            spec: None,
            hidden: BTreeSet::new(),
            size: None,
            hover: None,
            crosshair: Live::new([0.0, 0.0]),
            y_open: false,
            x_open: false,
            cache: None,
        }
    }
}

/// `AppState::chart`: per result entry (tab, entry index).
#[derive(Default)]
pub struct State {
    pub entries: HashMap<(TabId, usize), EntryChart>,
}

/// An entry's identity: its SQL's `Arc` address (stable while the entry lives).
pub fn ident(e: &ResultEntry) -> usize {
    Arc::as_ptr(&e.sql) as *const u8 as usize
}

pub static FEATURE: Feature = Feature {
    id: "chart",
    poll: Some(poll),
    on_key: Some(on_key),
    ..Feature::NONE
};

/// The results pane (registered in `results::panes::PANES`).
pub static PANE: PaneSpec = PaneSpec {
    id: "chart",
    title: "Chart",
    view,
    available,
};

/// Rows to chart: a result set with ≥ 2 rows and a numeric column.
pub fn available(e: &ResultEntry) -> bool {
    e.has_rows() && detect::chartable(e.rows.schema(), &e.rows)
}

/// The active tab and entry index, when its entry is on the Chart pane.
fn active_chart(s: &AppState) -> Option<(TabId, usize)> {
    let id = crate::features::query::active(s)?;
    let r = &s.query.tabs.get(&id)?.results;
    let e = r.active_entry()?;
    (e.pane_id() == PANE.id && available(e)).then_some((id, r.active))
}

/// The entry `key` names.
pub fn entry(s: &AppState, key: (TabId, usize)) -> Option<&ResultEntry> {
    s.query.tabs.get(&key.0)?.results.entries.get(key.1)
}

/// The spec in force: the user's, else detected.
pub fn spec_of(e: &ResultEntry, c: Option<&EntryChart>) -> Option<ChartSpec> {
    c.and_then(|c| c.spec.clone())
        .or_else(|| detect(e.rows.schema(), &e.rows))
}

/// Creates the shown entry's chart state, drops states whose entry went, and rebuilds the drawing
/// when its data, spec, size or hidden series changed.
fn poll(s: &mut AppState, _now: AppTime, _tx: &mut Tx) -> bool {
    let mut changed = false;
    let live: HashMap<(TabId, usize), usize> = s
        .query
        .tabs
        .iter()
        .flat_map(|(id, t)| {
            t.results
                .entries
                .iter()
                .enumerate()
                .map(move |(i, e)| ((*id, i), ident(e)))
        })
        .collect();
    let n = s.chart.entries.len();
    s.chart
        .entries
        .retain(|k, c| live.get(k).is_some_and(|&i| i == c.ident));
    changed |= s.chart.entries.len() != n;
    let Some(key) = active_chart(s) else {
        return changed;
    };
    let Some(id) = entry(s, key).map(ident) else {
        return changed;
    };
    if let std::collections::hash_map::Entry::Vacant(v) = s.chart.entries.entry(key) {
        v.insert(EntryChart::new(id));
        changed = true;
    }
    let Some(e) = entry(s, key) else {
        return changed;
    };
    let spec = spec_of(e, s.chart.entries.get(&key));
    let c = &s.chart.entries[&key];
    let (Some(spec), Some(size)) = (spec, c.size) else {
        return changed;
    };
    let want = draw::Key {
        rows: e.rows.len(),
        spec: spec.clone(),
        size,
        hidden: c.hidden.clone(),
    };
    if c.cache.as_ref().is_some_and(|d| d.key == want) {
        return changed;
    }
    let drawn = draw::drawn(e, want, crate::theme::theme());
    if let Some(c) = s.chart.entries.get_mut(&key) {
        // A card left open stays on its bucket while it still exists (a scene opens it before
        // the first drawing).
        c.hover = c.hover.filter(|b| *b < drawn.buckets.len());
        if let Some(b) = c.hover {
            c.crosshair.set([drawn.bucket_px[b].round(), drawn.rect[1]]);
        }
        c.cache = Some(drawn);
    }
    true
}

/// Esc hides the value card.
fn on_key(s: &mut AppState, k: &KeyEvent, _tx: &mut Tx) -> bool {
    if k.key != rune::Key::Escape {
        return false;
    }
    let mut took = false;
    for c in s.chart.entries.values_mut() {
        if c.hover.take().is_some() || c.y_open || c.x_open {
            c.y_open = false;
            c.x_open = false;
            took = true;
        }
    }
    took
}

fn set_kind(s: &mut AppState, kind: ChartKind) {
    let Some(key) = active_chart(s) else {
        return;
    };
    let Some(spec) = entry(s, key).and_then(|e| spec_of(e, s.chart.entries.get(&key))) else {
        return;
    };
    let e = entry(s, key).map(ident).unwrap_or_default();
    let c = s
        .chart
        .entries
        .entry(key)
        .or_insert_with(|| EntryChart::new(e));
    c.spec = Some(ChartSpec { kind, ..spec });
}

fn chart_shown(s: &AppState) -> Result<(), &'static str> {
    active_chart(s)
        .map(|_| ())
        .ok_or("the Chart pane isn't showing")
}

pub static KIND_AREA: Action = Action {
    id: "chart.kind_area",
    title: "Chart as area",
    section: "Results",
    keywords: &["chart", "graph", "plot"],
    enabled: chart_shown,
    run: |s, _| set_kind(s, ChartKind::Area),
    ..Action::BASE
};

pub static KIND_BAR: Action = Action {
    id: "chart.kind_bar",
    title: "Chart as bars",
    section: "Results",
    keywords: &["chart", "graph", "plot", "columns"],
    enabled: chart_shown,
    run: |s, _| set_kind(s, ChartKind::Bar),
    ..Action::BASE
};

pub static KIND_LINE: Action = Action {
    id: "chart.kind_line",
    title: "Chart as a line",
    section: "Results",
    keywords: &["chart", "graph", "plot", "time series"],
    enabled: chart_shown,
    run: |s, _| set_kind(s, ChartKind::Line),
    ..Action::BASE
};

/// Edits the spec of the active chart (creating the state when needed).
fn edit_spec(s: &mut AppState, f: impl FnOnce(&mut ChartSpec)) {
    let Some(key) = active_chart(s) else {
        return;
    };
    let Some(e) = entry(s, key) else {
        return;
    };
    let id = ident(e);
    let Some(mut spec) = spec_of(e, s.chart.entries.get(&key)) else {
        return;
    };
    f(&mut spec);
    let c = s
        .chart
        .entries
        .entry(key)
        .or_insert_with(|| EntryChart::new(id));
    c.spec = Some(spec);
    c.hidden.clear();
}

fn chart_mut(s: &mut AppState) -> Option<&mut EntryChart> {
    let key = active_chart(s)?;
    s.chart.entries.get_mut(&key)
}

/// The X axis for column `col` of `e` (by its type), or the row number.
fn x_for(e: &ResultEntry, col: Option<usize>) -> XAxis {
    let Some(col) = col else {
        return XAxis::RowNumber;
    };
    let Some(m) = e.rows.schema().columns.get(col) else {
        return XAxis::RowNumber;
    };
    if let Some(tz) = detect::time_zone(&m.ty) {
        XAxis::Time { col, tz }
    } else if detect::is_number(&m.ty) {
        XAxis::Numeric { col }
    } else {
        XAxis::Category { col }
    }
}

const ROW_NUMBER: &str = "Row number";

/// The pane: the kind, X and Y pickers, the note when capped, the plot and the legend.
pub fn view(s: &AppState, id: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(t) = s.query.tabs.get(&id) else {
        return col().key("chart/pane");
    };
    let index = t.results.active;
    let Some(e) = t.results.active_entry() else {
        return col().key("chart/pane");
    };
    let key = (id, index);
    let c = s.chart.entries.get(&key).filter(|c| c.ident == ident(e));
    let pane = col()
        .key("chart/pane")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0);
    let Some(spec) = spec_of(e, c) else {
        return pane.child(crate::shell::empty_state(
            k,
            "chart/none",
            "Nothing to chart",
            crate::shell::empty_detail(k, "A chart needs at least one numeric column."),
        ));
    };
    let schema = e.rows.schema();
    let names: Vec<String> = schema.columns.iter().map(|m| m.name.clone()).collect();
    let kinds: Vec<&str> = ChartKind::ALL.iter().map(|k| k.title()).collect();
    let sel = ChartKind::ALL.iter().position(|k| *k == spec.kind);
    let mut x_options: Vec<String> = names.clone();
    x_options.push(ROW_NUMBER.to_owned());
    let x_current = spec
        .x
        .col()
        .and_then(|c| names.get(c).cloned())
        .unwrap_or_else(|| ROW_NUMBER.to_owned());
    let x_open = c.is_some_and(|c| c.x_open);
    // One picker style for both axes (FU-11): "X: h ▾" and "Y: 3 columns ▾".
    let x_button = Button::new(format!("X: {x_current} ▾"))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .on_press(|s: &mut AppState| {
            if let Some(c) = chart_mut(s) {
                c.x_open = !c.x_open;
                c.y_open = false;
            }
        })
        .build(k)
        .key("chart/x");
    if x_open {
        x_picker(&x_options, &x_current, names.clone(), vcx);
    }
    let y_label = match (spec.split_by, spec.ys.as_slice()) {
        (Some(by), [y]) => format!(
            "Y: {} by {}",
            names.get(*y).cloned().unwrap_or_default(),
            names.get(by).cloned().unwrap_or_default()
        ),
        (_, [y]) => format!("Y: {}", names.get(*y).cloned().unwrap_or_default()),
        (_, ys) => format!("Y: {} columns", ys.len()),
    };
    let y_button = Button::new(format!("{y_label} ▾"))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .on_press(|s: &mut AppState| {
            if let Some(c) = chart_mut(s) {
                c.y_open = !c.y_open;
            }
        })
        .build(k)
        .key("chart/y");
    let bar = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            SegmentedControl::new(&kinds, sel)
                .label("Chart kind")
                .fit()
                .on_pick(|s: &mut AppState, i: usize, _: &mut Tx| {
                    if let Some(kind) = ChartKind::ALL.get(i) {
                        set_kind(s, *kind);
                    }
                })
                .build(k)
                .key("chart/kind"),
        )
        .child(rune::el().grow(1.0))
        .child(x_button)
        .child(y_button);
    let mut pane = pane.child(bar);
    if c.is_some_and(|c| c.y_open) {
        y_picker(e, &spec, vcx);
    }
    if e.rows.is_capped() {
        pane = pane.child(
            text(format!(
                "Chart of the first {} rows",
                crate::features::results::entries::spaced(e.rows.len() as u64)
            ))
            .key("chart/note")
            .font(k.ty.small)
            .color(k.c.text_muted),
        );
    } else if let Some(d) = c.and_then(|c| c.cache.as_ref())
        && d.axis.total_categories > d.axis.categories.len()
        && !d.axis.categories.is_empty()
    {
        pane = pane.child(
            text(format!(
                "First {} of {} categories",
                d.axis.categories.len(),
                crate::features::results::entries::spaced(d.axis.total_categories as u64)
            ))
            .key("chart/note")
            .font(k.ty.small)
            .color(k.c.text_muted),
        );
    }
    pane.child(draw::plot(key, c, vcx))
        .child(draw::legend(key, e, &spec, c, vcx))
}

/// Picks column `v` (or the row number) as X.
fn choose_x(s: &mut AppState, x_names: &[String], v: &str) {
    if let Some(c) = chart_mut(s) {
        c.x_open = false;
    }
    let col = x_names.iter().position(|n| n == v);
    let Some(e) = active_chart(s).and_then(|k| entry(s, k)) else {
        return;
    };
    let x = x_for(e, col);
    let numeric: Vec<usize> = (0..e.rows.schema().columns.len())
        .filter(|&i| detect::is_number(&e.rows.schema().columns[i].ty))
        .collect();
    edit_spec(s, |sp| {
        sp.split_by = None;
        sp.ys.retain(|y| Some(*y) != col);
        if sp.ys.is_empty()
            && let Some(y) = numeric.iter().find(|&&y| Some(y) != col)
        {
            sp.ys.push(*y);
        }
        sp.x = x;
    });
}

/// The X picker popover: one row per column, then the row number; the current one checked.
fn x_picker(options: &[String], current: &str, x_names: Vec<String>, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let mut body = col()
        .key("chart/x-picker")
        .role("menu")
        .label("X axis")
        .w(200.0)
        .padding(4.0)
        .gap(2.0);
    for (i, o) in options.iter().enumerate() {
        let (v, names) = (o.clone(), x_names.clone());
        body = body.child(
            Button::new(if o == current {
                format!("✓ {o}")
            } else {
                o.clone()
            })
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut AppState| choose_x(s, &names, &v))
            .build(k)
            .w_full()
            .key(format!("chart/x/{i}")),
        );
    }
    vcx.layer.push(
        rune::el()
            .key("chart/x-picker-scrim")
            .role("none")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(|s: &mut AppState| {
                if let Some(c) = chart_mut(s) {
                    c.x_open = false;
                }
            }),
    );
    vcx.layer.push(popover::anchored(
        k,
        popover::raised(k, body, k.radius.md),
        "chart/x",
        Placement::BottomEnd,
        4.0,
    ));
}

/// The Y picker popover: one checkbox per numeric column (other than X).
fn y_picker(e: &ResultEntry, spec: &ChartSpec, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let schema = e.rows.schema();
    let mut body = col()
        .key("chart/y-picker")
        .role("dialog")
        .label("Y columns")
        .w(220.0)
        .padding(10.0)
        .gap(6.0)
        .child(
            text("Y columns")
                .font(k.ty.small_medium)
                .color(k.c.text_strong)
                .a11y_hidden(),
        );
    for (i, m) in schema.columns.iter().enumerate() {
        if !detect::is_number(&m.ty) || spec.x.col() == Some(i) {
            continue;
        }
        let on = spec.ys.contains(&i);
        body = body.child(
            Checkbox::new(on)
                .label(m.name.clone())
                .on_toggle(move |s: &mut AppState| {
                    edit_spec(s, |sp| {
                        sp.split_by = None;
                        if sp.ys.contains(&i) {
                            if sp.ys.len() > 1 {
                                sp.ys.retain(|y| *y != i);
                            }
                        } else if sp.ys.len() < detect::MAX_SERIES {
                            sp.ys.push(i);
                            sp.ys.sort_unstable();
                        }
                    });
                })
                .build(k)
                .key(format!("chart/y/{i}")),
        );
    }
    vcx.layer.push(
        rune::el()
            .key("chart/y-picker-scrim")
            .role("none")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(|s: &mut AppState| {
                if let Some(c) = chart_mut(s) {
                    c.y_open = false;
                }
            }),
    );
    vcx.layer.push(popover::anchored(
        k,
        popover::raised(k, body, k.radius.md),
        "chart/y",
        Placement::BottomEnd,
        4.0,
    ));
}
