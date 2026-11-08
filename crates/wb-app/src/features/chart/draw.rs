//! Drawing the chart from Rune primitives: one `canvas(Shape)` for gridlines and marks (lines as
//! one stroke per contiguous run, areas as one quad per segment under the stroke, bars as filled
//! rectangles side by side), and `text` axis labels placed with `El::absolute` in the plot
//! container. [`drawn`] builds everything once per data, spec, size or hidden-series change; the
//! view only places what it cached.

use std::collections::BTreeSet;

use rune::{Align, El, LineCap, Shape, Tx, col, el, row, text};

use super::palette;
use super::prepare::{AxisInfo, Series, XKind, prepare};
use super::ticks::{compact, nice_ticks, time_ticks};
use super::{ChartKind, ChartSpec, EntryChart};
use crate::feature::ViewCtx;
use crate::features::results::ResultEntry;
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::Theme;

/// Room for the Y labels, left of the plot.
pub const LEFT: f32 = 56.0;
pub const RIGHT: f32 = 16.0;
pub const TOP: f32 = 10.0;
/// Room for the X labels, under the plot.
pub const BOTTOM: f32 = 24.0;
/// Points per X label at least (sets how many ticks fit).
pub const X_LABEL_W: f32 = 84.0;
pub const LINE_W: f32 = 1.5;
/// Area fill: low enough that overlapping areas (`chart-area-multi`) stay readable (FU-11).
pub const AREA_ALPHA: f32 = 0.14;
/// The hover marker's diameter.
pub const MARKER: f32 = 8.0;

/// What a drawing was built from.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub rows: usize,
    pub spec: ChartSpec,
    pub size: [f32; 2],
    pub hidden: BTreeSet<usize>,
}

/// A built chart.
pub struct Drawn {
    pub key: Key,
    pub axis: AxisInfo,
    pub series: Vec<Series>,
    /// The plot area in the container: `[x, y, w, h]`.
    pub rect: [f32; 4],
    pub shape: Shape,
    /// `(y, label)` of each Y tick.
    pub y_ticks: Vec<(f32, String)>,
    /// `(x, label, width)` of each X label.
    pub x_ticks: Vec<(f32, String, f32)>,
    /// The X axis title (with the time zone).
    pub x_title: String,
    /// Hover buckets: each distinct X (data), sorted, and where it is drawn.
    pub buckets: Vec<f64>,
    pub bucket_px: Vec<f32>,
    /// Data to plot points, for the hover markers.
    pub scale: Scale,
}

/// Maps data to plot points.
#[derive(Clone, Copy, Debug)]
pub struct Scale {
    pub rect: [f32; 4],
    pub x: [f64; 2],
    pub y: [f64; 2],
    /// Category slots (`x` is the category index).
    pub slots: Option<usize>,
}

impl Scale {
    pub fn sx(&self, v: f64) -> f32 {
        let [x, _, w, _] = self.rect;
        if let Some(n) = self.slots {
            let slot = w / n.max(1) as f32;
            return x + (v as f32 + 0.5) * slot;
        }
        let span = (self.x[1] - self.x[0]).max(f64::MIN_POSITIVE);
        x + ((v - self.x[0]) / span) as f32 * w
    }

    pub fn sy(&self, v: f64) -> f32 {
        let [_, y, _, h] = self.rect;
        let span = (self.y[1] - self.y[0]).max(f64::MIN_POSITIVE);
        y + h - ((v - self.y[0]) / span) as f32 * h
    }
}

/// Runs of finite points (`NaN` y breaks a line).
fn runs(points: &[[f64; 2]]) -> Vec<&[[f64; 2]]> {
    points
        .split(|p| !p[1].is_finite())
        .filter(|r| !r.is_empty())
        .collect()
}

/// Builds the drawing for `e` at `key` (its spec, size and hidden series).
pub fn drawn(e: &ResultEntry, key: Key, th: Theme) -> Drawn {
    let k = th.kit;
    let (series, mut axis) = prepare(&key.spec, &e.rows);
    // A column without its own zone is in the server's: the axis prints the resolved zone, and
    // the generic wording only when the server sent none (FU-16 item 10).
    if matches!(axis.x, XKind::Time { tz: None }) && e.server_tz.is_some() {
        axis.x = XKind::Time {
            tz: e.server_tz.clone(),
        };
    }
    let [w, h] = key.size;
    let rect = [
        LEFT,
        TOP,
        (w - LEFT - RIGHT).max(10.0),
        (h - TOP - BOTTOM).max(10.0),
    ];
    // Y: nice ticks, the domain from the first tick to the last.
    let yt = nice_ticks(axis.y_range[0], axis.y_range[1], 5);
    let y = match (yt.first(), yt.last()) {
        (Some(a), Some(b)) if b > a => [*a, *b],
        _ => [axis.y_range[0], axis.y_range[1] + 1.0],
    };
    let max_x = ((rect[2] / X_LABEL_W) as usize).clamp(2, 8);
    let mut x = axis.x_range;
    let slots = (axis.x == XKind::Category).then_some(axis.categories.len().max(1));
    let xticks: Vec<(f64, String)> = match &axis.x {
        XKind::Time { .. } => {
            if x[1] <= x[0] {
                x = [x[0] - 1800.0, x[0] + 1800.0];
            }
            let (t, s) = time_ticks(x[0], x[1], max_x);
            t.into_iter().map(|v| (v, s.label(v))).collect()
        }
        XKind::Numeric | XKind::RowNumber => {
            if x[1] <= x[0] {
                x = [x[0] - 1.0, x[0] + 1.0];
            }
            nice_ticks(x[0], x[1], max_x)
                .into_iter()
                .filter(|v| *v >= x[0] - 1e-9 && *v <= x[1] + 1e-9)
                .map(|v| (v, compact(v)))
                .collect()
        }
        XKind::Category => {
            let n = axis.categories.len();
            let every = ((n as f32 * 64.0 / rect[2]).ceil() as usize).max(1);
            axis.categories
                .iter()
                .enumerate()
                .step_by(every)
                .map(|(i, l)| (i as f64, l.clone()))
                .collect()
        }
    };
    let sc = Scale { rect, x, y, slots };
    let label_w = match slots {
        Some(n) => {
            let every = xticks.get(1).map_or(1.0, |t| t.0 as f32);
            (rect[2] / n as f32 * every - 6.0).clamp(16.0, 160.0)
        }
        None => X_LABEL_W - 8.0,
    };
    let x_ticks = xticks
        .into_iter()
        .map(|(v, l)| (sc.sx(v), l, label_w))
        .collect();
    let y_ticks = yt.iter().map(|v| (sc.sy(*v), compact(*v))).collect();

    let grid = k.c.border_weak;
    let mut shape = Shape::new();
    for v in &yt {
        let py = sc.sy(*v).round() + 0.5;
        let ink = if *v == 0.0 { k.c.text_faint } else { grid };
        shape = shape.line(
            [rect[0], py],
            [rect[0] + rect[2], py],
            1.0,
            LineCap::Butt,
            ink,
        );
    }
    let base = sc.sy(0f64.clamp(y[0], y[1]));
    let visible: Vec<usize> = (0..series.len())
        .filter(|i| !key.hidden.contains(i))
        .collect();
    match key.spec.kind {
        ChartKind::Line | ChartKind::Area => {
            for &i in &visible {
                let ink = palette::series(i);
                for run in runs(&series[i].points) {
                    let pts: Vec<[f32; 2]> =
                        run.iter().map(|p| [sc.sx(p[0]), sc.sy(p[1])]).collect();
                    if key.spec.kind == ChartKind::Area {
                        let fill = palette::alpha(ink, AREA_ALPHA);
                        for s in pts.windows(2) {
                            shape = shape
                                .fill(vec![s[0], s[1], [s[1][0], base], [s[0][0], base]], fill);
                        }
                    }
                    if pts.len() == 1 {
                        let [px, py] = pts[0];
                        shape = shape.fill(
                            vec![
                                [px - 1.5, py - 1.5],
                                [px + 1.5, py - 1.5],
                                [px + 1.5, py + 1.5],
                                [px - 1.5, py + 1.5],
                            ],
                            ink,
                        );
                    } else {
                        shape = shape.stroke(pts, LINE_W, ink);
                    }
                }
            }
        }
        ChartKind::Bar => {
            shape = bars(shape, &series, &visible, &sc, base);
        }
    }
    shape = shape.line(
        [rect[0], rect[1] + rect[3]],
        [rect[0] + rect[2], rect[1] + rect[3]],
        1.0,
        LineCap::Butt,
        k.c.text_faint,
    );
    let mut buckets: Vec<f64> = match slots {
        Some(n) => (0..n).map(|i| i as f64).collect(),
        None => visible
            .iter()
            .flat_map(|&i| series[i].points.iter().map(|p| p[0]))
            .collect(),
    };
    buckets.sort_by(f64::total_cmp);
    buckets.dedup();
    let bucket_px = buckets.iter().map(|v| sc.sx(*v)).collect();
    // Every time axis names its zone the same way: the column's, else the server's.
    let x_title = match &axis.x {
        XKind::Time { tz: Some(tz) } => format!("{} ({tz})", axis.x_title),
        XKind::Time { tz: None } => format!("{} (server time zone)", axis.x_title),
        _ => axis.x_title.clone(),
    };
    Drawn {
        key,
        axis,
        series,
        rect,
        shape,
        y_ticks,
        x_ticks,
        x_title,
        buckets,
        bucket_px,
        scale: sc,
    }
}

/// Bars, grouped side by side per X for several series.
fn bars(mut shape: Shape, series: &[Series], visible: &[usize], sc: &Scale, base: f32) -> Shape {
    let slot = match sc.slots {
        Some(n) => sc.rect[2] / n.max(1) as f32,
        None => {
            let mut xs: Vec<f32> = visible
                .iter()
                .flat_map(|&i| series[i].points.iter().map(|p| sc.sx(p[0])))
                .collect();
            xs.sort_by(f32::total_cmp);
            xs.dedup();
            xs.windows(2)
                .map(|w| w[1] - w[0])
                .filter(|d| *d > 0.0)
                .fold(sc.rect[2] / xs.len().max(1) as f32, f32::min)
        }
    };
    let group = (slot * 0.8).max(1.0);
    let bw = group / visible.len().max(1) as f32;
    let gap = if bw > 4.0 { 1.0 } else { 0.0 };
    for (j, &i) in visible.iter().enumerate() {
        let ink = palette::series(i);
        for p in &series[i].points {
            if !p[1].is_finite() {
                continue;
            }
            let cx = sc.sx(p[0]);
            let x0 = cx - group / 2.0 + j as f32 * bw;
            let x1 = x0 + (bw - gap).max(1.0);
            let py = sc.sy(p[1]);
            let (top, bottom) = if py < base { (py, base) } else { (base, py) };
            let bottom = bottom.max(top + 1.0);
            shape = shape.fill(vec![[x0, top], [x1, top], [x1, bottom], [x0, bottom]], ink);
        }
    }
    shape
}

/// The plot container: the canvas, the axis labels, the crosshair and the value card. It reports
/// its size so the drawing can be built for it.
pub fn plot(key: (TabId, usize), c: Option<&EntryChart>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut p = el()
        .key("chart/plot")
        .role("img")
        .label("Chart")
        .w_full()
        .grow(1.0)
        .min_h(160.0)
        .clip_soft(0.0)
        .on_layout_tx(move |s: &mut AppState, r: [f32; 4], tx: &mut Tx| {
            let size = [r[2].round(), r[3].round()];
            match s.chart.entries.get_mut(&key) {
                Some(c) if c.size != Some(size) => c.size = Some(size),
                _ => tx.live_only(),
            }
        })
        .on_pointer_move_local(
            move |s: &mut AppState, e: rune::PointerEvent, tx: &mut Tx| {
                super::hover::on_move(s, key, e.x, e.y, tx);
            },
        )
        .on_hover_change(move |s: &mut AppState, on: bool, tx: &mut Tx| {
            if on {
                tx.live_only();
                return;
            }
            match s.chart.entries.get_mut(&key) {
                Some(c) if c.hover.is_some() => c.hover = None,
                _ => tx.live_only(),
            }
        });
    let Some(d) = c.and_then(|c| c.cache.as_ref()) else {
        return p;
    };
    let [w, h] = d.key.size;
    p = p.child(
        rune::canvas(d.shape.clone())
            .key("chart/canvas")
            .absolute(0.0, 0.0)
            .size(w, h)
            .a11y_hidden()
            .inert(),
    );
    let small = k.ty.text_xsmall;
    for (i, (y, l)) in d.y_ticks.iter().enumerate() {
        p = p.child(
            text(l.clone())
                .key(format!("chart/y-tick/{i}"))
                .font(small)
                .color(k.c.text_faint)
                .align(Align::End)
                .w(LEFT - 10.0)
                .absolute(0.0, y - 8.0),
        );
    }
    let bottom = d.rect[1] + d.rect[3] + 6.0;
    for (i, (x, l, lw)) in d.x_ticks.iter().enumerate() {
        let left = (x - lw / 2.0).clamp(0.0, (w - lw).max(0.0));
        p = p.child(
            text(l.clone())
                .key(format!("chart/x-tick/{i}"))
                .font(small)
                .color(k.c.text_faint)
                .align(Align::Center)
                .w(*lw)
                .truncate_fade()
                .absolute(left, bottom),
        );
    }
    let Some(c) = c else {
        return p;
    };
    if let Some(b) = c.hover {
        p = p.child(
            el().key("chart/crosshair")
                .absolute(0.0, 0.0)
                .size(1.0, d.rect[3])
                .fill(k.c.text_muted)
                .live_offset(&c.crosshair)
                .inert()
                .a11y_hidden(),
        );
        for (i, (x, y)) in super::hover::markers(d, &c.hidden, b)
            .into_iter()
            .enumerate()
        {
            p = p.child(
                el().key(format!("chart/marker/{i}"))
                    .absolute(x - MARKER / 2.0, y - MARKER / 2.0)
                    .size(MARKER, MARKER)
                    .radius(MARKER / 2.0)
                    .fill(super::palette::series(i))
                    .border(1.5, k.c.bg_base)
                    .inert()
                    .a11y_hidden(),
            );
        }
        p = p.child(super::hover::card(d, &c.hidden, b, vcx));
    }
    p
}

/// The legend: one chip per series (pressing hides or shows it), then the X axis title.
pub fn legend(
    key: (TabId, usize),
    e: &ResultEntry,
    spec: &ChartSpec,
    c: Option<&EntryChart>,
    vcx: &mut ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let names: Vec<String> = match c.and_then(|c| c.cache.as_ref()) {
        Some(d) => d.series.iter().map(|s| s.name.clone()).collect(),
        None => spec
            .ys
            .iter()
            .filter_map(|&y| e.rows.schema().columns.get(y).map(|m| m.name.clone()))
            .collect(),
    };
    let hidden = c.map(|c| c.hidden.clone()).unwrap_or_default();
    let mut r = row()
        .key("chart/legend")
        .role("group")
        .label("Series")
        .w_full()
        .gap(12.0)
        .center_y()
        .flex_wrap();
    for (i, name) in names.into_iter().enumerate() {
        let off = hidden.contains(&i);
        let ink = palette::series(i);
        let swatch = if off {
            el().size(10.0, 10.0).radius(2.0).border(1.0, ink)
        } else {
            el().size(10.0, 10.0).radius(2.0).fill(ink)
        };
        let chip = row()
            .key(format!("chart/legend/{i}"))
            .role("checkbox")
            .label(name.clone())
            .checked(!off)
            .gap(6.0)
            .px(4.0)
            .py(2.0)
            .radius(k.radius.sm)
            .center_y()
            .on_press(move |s: &mut AppState| {
                if let Some(c) = s.chart.entries.get_mut(&key)
                    && !c.hidden.remove(&i)
                {
                    c.hidden.insert(i);
                }
            })
            .child(swatch.a11y_hidden())
            .child(
                text(name)
                    .font(k.ty.small)
                    .color(if off { k.c.text_faint } else { k.c.text_base })
                    .a11y_hidden(),
            );
        r = r.child(k.interactive(chip));
    }
    let title = c
        .and_then(|c| c.cache.as_ref())
        .map(|d| d.x_title.clone())
        .unwrap_or_default();
    col().w_full().gap(4.0).child(
        r.child(el().grow(1.0)).child(
            text(title)
                .key("chart/x-title")
                .font(k.ty.small)
                .color(k.c.text_muted),
        ),
    )
}
