//! What lineage metrics draw (WB-038 "UI"): the `Metrics` toggle and window `Select` at the end of
//! the Lineage toolbar, the legend row under it (`lineage/metrics/legend`, one chip per basis: what
//! is read, and for each missing log how to turn it on), the edge label chips placed in the world at
//! `EdgeRoute::label_at` (so they pan with the camera, and fade below [`LABEL_ZOOM`] while the edges stay),
//! the stroke width and danger colour [`edge_style`] gives the canvas, card badges, and the edge
//! inspector (`inspector/lineage/edge`). Numbers use tabular figures so they don't jitter.
//!
//! Exception text stays in the UI: it can hold data values, so nothing here reaches the context
//! bridge.

use rune::{El, Spring, TextStyle, Tx, col, el, row, text};
use rune_kit::Select;
use wb_core::TargetId;
use wb_lineage::{EdgeId, EdgeMetrics, MetricBasis, Node, NodeKind, Overlay};

use super::metrics::{self, Window};
use super::{KIND as LINEAGE, LineageTab, Shown, cards};
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::Theme;

/// Below this zoom the labels fade out (the edges stay). Every first show fits down to here and
/// no further (FU-19): the seed (near 0.45 fitted) and the Kafka chain (near 0.38) open at it,
/// panned to their densest region, so cards and chips stay readable at the snapshot size.
pub const LABEL_ZOOM: f32 = 0.5;
/// How much the chips grow at most as the camera zooms out (enough to read at the fitted seed,
/// little enough not to cover the cards beside a short edge).
pub const LABEL_GROW: f32 = 1.3;

/// The chips' world scale at `zoom`: 1 at zoom 1 and above, growing to [`LABEL_GROW`].
pub fn label_scale(zoom: f32) -> f32 {
    (1.0 / zoom.max(0.01)).clamp(1.0, LABEL_GROW)
}
/// The label layer's fade.
pub const FADE: Spring = Spring::new(0.18, 0.0);

fn tnum(style: TextStyle) -> TextStyle {
    style.features("'tnum' 1")
}

/// A toolbar chip: the database chips' look.
fn chip(th: &Theme, key: &str, label: &str, on: bool) -> El {
    let k = th.kit;
    let c = row()
        .key(key.to_owned())
        .h(24.0)
        .px(9.0)
        .gap(6.0)
        .radius(k.radius.sm)
        .center()
        .child(
            text(label.to_owned())
                .font(k.ty.small_medium)
                .color(if on { k.c.text_strong } else { k.c.text_muted })
                .a11y_hidden(),
        );
    if on {
        c.fill(k.c.layer_03).border(1.0, k.c.border_strong)
    } else {
        c.border(1.0, k.c.border_muted)
    }
}

/// The toggle and, while on, the window select, appended to the Lineage toolbar.
pub fn toolbar(s: &AppState, id: TabId, bar: El, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let tm = s.lineage_metrics.tab(id).cloned().unwrap_or_default();
    let mut bar = bar
        .child(el().w(1.0).h(20.0).fill(k.c.border_muted).a11y_hidden())
        .child(
            chip(th, "lineage/metrics", "Metrics", tm.on)
                .role("switch")
                .label("Metrics")
                .checked(tm.on)
                .help("Throughput and errors on edges (M)")
                .on_press(move |s: &mut AppState| metrics::toggle(s, id)),
        );
    if tm.on {
        let labels: Vec<&str> = Window::ALL.iter().map(|w| w.label()).collect();
        bar = bar.child(
            Select::new("lineage/metrics/window", &labels)
                .label("Metrics window")
                .current(Some(tm.window.label()))
                .width(96.0)
                .open(tm.window_open)
                .on_toggle(move |s: &mut AppState| {
                    let t = s.lineage_metrics.tabs.entry(id).or_default();
                    t.window_open = !t.window_open;
                })
                .on_close(move |s: &mut AppState| {
                    s.lineage_metrics.tabs.entry(id).or_default().window_open = false;
                })
                .on_choose(move |s: &mut AppState, v: &str, _: &mut Tx| {
                    if let Some(w) = Window::from_label(v) {
                        metrics::set_window(s, id, w);
                    }
                })
                .build(k, vcx.layer),
        );
    }
    bar
}

/// A legend chip: what a basis says, and its help. Chips are neutral; `off` (a log that is off,
/// or a read that failed) adds a muted ⚠ (FU-10). A source the server simply doesn't have ("no
/// Kafka tables") is not a problem, so it has none.
struct Chip {
    key: &'static str,
    text: String,
    help: String,
    off: bool,
}

fn chips(s: &AppState, target: &TargetId, local: bool) -> Vec<Chip> {
    let tm = s.lineage_metrics.targets.get(target);
    let mut out = Vec::new();
    if metrics::is_idle(s, target) {
        out.push(Chip {
            key: "idle",
            text: "idle: not queried".into(),
            help: "An idle Cloud service is not queried for metrics: a read would wake it.".into(),
            off: false,
        });
    }
    if let Some(e) = tm.and_then(|t| t.error.clone()) {
        out.push(Chip {
            key: "error",
            text: "metrics unavailable".into(),
            help: e,
            off: true,
        });
    }
    let Some(a) = tm.and_then(|t| t.latest.as_ref().map(|l| l.available)) else {
        if out.is_empty() {
            out.push(Chip {
                key: "loading",
                text: "reading metrics…".into(),
                help: "The first read is on its way.".into(),
                off: false,
            });
        }
        return out;
    };
    let failed = |b: &str| {
        tm.and_then(|t| t.failed.get(b))
            .map(|f| format!("A read failed this session: {}", f.message))
    };
    let how = |section: &str| {
        if local {
            format!(
                "Add <{section}> to a config overlay, then restart: see `clickhousectl local server configs`."
            )
        } else {
            format!("Enable <{section}> in the server config.")
        }
    };
    // `problem`: whether this basis being absent is something to turn on (a log), rather than
    // something the server just doesn't have (Kafka, S3Queue tables).
    let basis =
        |key: &'static str, on: bool, label: &str, off: &str, help: String, problem: bool| {
            let failed = failed(key);
            Chip {
                key,
                text: if on { label.to_owned() } else { off.to_owned() },
                off: failed.is_some() || (!on && problem),
                help: failed.unwrap_or(if on {
                    format!("Read from {label}.")
                } else {
                    help
                }),
            }
        };
    out.push(basis(
        "part_log",
        a.part_log,
        "part_log",
        "part_log off",
        how("part_log"),
        true,
    ));
    out.push(basis(
        "query_views_log",
        a.query_views_log,
        "query_views_log",
        "query_views_log off",
        format!(
            "{} The log_query_views setting (default 1) must be on too.",
            how("query_views_log")
        ),
        true,
    ));
    out.push(basis(
        "kafka_consumers",
        a.kafka_consumers,
        "kafka_consumers",
        "no Kafka tables",
        "system.kafka_consumers is not on this server: Kafka edges show —.".into(),
        false,
    ));
    out.push(basis(
        "s3queue",
        a.s3queue,
        "S3Queue metadata",
        "S3Queue metadata unavailable",
        "system.s3queue_metadata_cache is not on this server: S3Queue edges show —.".into(),
        false,
    ));
    out
}

/// Whether no basis at all can be read for `target` (every log off, or the reads failed).
fn none_available(s: &AppState, target: &TargetId) -> bool {
    let Some(tm) = s.lineage_metrics.targets.get(target) else {
        return false;
    };
    if tm.error.is_some() {
        return true;
    }
    tm.latest.as_ref().is_some_and(|l| {
        let a = l.available;
        let usable = |on: bool, key: &str| on && !tm.failed.contains_key(key);
        !(usable(a.part_log, "part_log")
            || usable(a.query_views_log, "query_views_log")
            || usable(a.kafka_consumers, "kafka_consumers")
            || usable(a.s3queue, "s3queue")
            || a.azure_queue)
    })
}

/// The legend row under the toolbar while metrics are on.
pub fn legend(s: &AppState, id: TabId, th: &Theme) -> Option<El> {
    if !metrics::is_on(s, id) {
        return None;
    }
    let k = th.kit;
    let tab = s.lineage.tabs.get(&id)?;
    let local = matches!(tab.target, TargetId::LocalClickHouse { .. });
    let window = s
        .lineage_metrics
        .tab(id)
        .map(|t| t.window)
        .unwrap_or_default();
    let mut r = row()
        .key("lineage/metrics/legend")
        .role("group")
        .label("Metrics legend")
        .w_full()
        .h(32.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
            text(if none_available(s, &tab.target) {
                "metrics unavailable".to_owned()
            } else {
                format!(
                    "rows/s over {} · every {} s",
                    window.label(),
                    window.every()
                )
            })
            .key("lineage/metrics/legend/window")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .pr(6.0),
        );
    for c in chips(s, &tab.target, local) {
        let mut chip = row()
            .key(format!("lineage/metrics/legend/{}", c.key))
            .role("status")
            .label(c.text.clone())
            .help(c.help)
            .h(22.0)
            .px(7.0)
            .gap(4.0)
            .radius(k.radius.sm)
            .center()
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_muted);
        if c.off {
            chip = chip.child(
                text("⚠")
                    .key("off")
                    .font(k.ty.text_xsmall_medium)
                    .color(k.c.text_faint)
                    .a11y_hidden(),
            );
        }
        r = r.child(
            chip.child(
                text(c.text)
                    .font(k.ty.text_xsmall_medium)
                    .color(k.c.text_muted)
                    .a11y_hidden(),
            ),
        );
    }
    Some(
        col()
            .w_full()
            .child(r)
            .child(el().w_full().h(1.0).fill(k.c.border_muted).a11y_hidden()),
    )
}

/// An edge's stroke under metrics: wider with its rate, danger-coloured with errors.
pub fn edge_style(ov: Option<&Overlay>, e: &EdgeId) -> Option<(f32, bool)> {
    let m = ov?.edges.get(e)?;
    Some((m.width(), m.errors > 0))
}

pub fn label_key(e: &EdgeId) -> String {
    format!("lineage/edge-label/{}", cards::key_part(&e.0))
}

/// Room a chip may take across its edge: the horizontal run of the route's longest segment (where
/// `label_at` sits), less a margin, so a chip between two columns never covers either card.
pub fn label_room(points: &[[f32; 2]]) -> f32 {
    let run = points
        .windows(2)
        .map(|w| {
            (
                (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]),
                (w[1][0] - w[0][0]).abs(),
            )
        })
        .fold(
            (0.0_f32, 0.0_f32),
            |best, d| if d.0 > best.0 { d } else { best },
        )
        .1;
    (run - 6.0).max(0.0)
}

/// A chip's world width at scale 1: one row, or (`stacked`) the label over its error count.
pub fn chip_width(label: &str, count: Option<&str>, stacked: bool) -> f32 {
    let label = 14.0 + label.chars().count() as f32 * 6.2;
    let count = count.map_or(0.0, |c| c.chars().count() as f32 * 6.0 + 14.0);
    if stacked {
        label.max(count + 6.0)
    } else {
        label + count
    }
}

/// The least a chip shrinks to fit its gap.
pub const CHIP_MIN_SCALE: f32 = 0.6;

/// How a chip fits its room: its scale and whether it stacks. It grows with the zoom-out
/// ([`label_scale`]) only as far as the room allows, and a chip too wide for the room shrinks
/// (down to [`CHIP_MIN_SCALE`]) instead of stacking: one line, inside the card gap (FU-19).
pub fn chip_fit(label: &str, count: Option<&str>, zoom: f32, room: f32) -> (f32, bool) {
    let grow = label_scale(zoom);
    let w = chip_width(label, count, false);
    let f = if w > 0.0 { grow.min(room / w) } else { grow };
    (f.max(CHIP_MIN_SCALE), false)
}

fn label_chip(
    id: TabId,
    tab: &LineageTab,
    e: &EdgeId,
    m: &EdgeMetrics,
    at: [f32; 2],
    room: f32,
    th: &Theme,
) -> El {
    let k = th.kit;
    let label = edge_label(m);
    let selected = tab.selected_edge.as_ref() == Some(e);
    let lit = tab.lit.as_ref().is_none_or(|l| l.edges.contains(e));
    let danger = m.errors > 0;
    let count = danger.then(|| format!("{} err", wb_lineage::overlay::compact(m.errors as f64)));
    // Below zoom 1 the chips grow in the world (up to [`LABEL_GROW`]×), so a graph fitted whole
    // still reads its rates, but never past the gap between the cards (FU-10).
    let (f, stacked) = chip_fit(&label, count.as_deref(), tab.cam.zoom, room);
    let font = {
        let t = tnum(k.ty.text_xsmall_medium);
        TextStyle {
            size: t.size * f,
            line_height: t.line_height * f,
            ..t
        }
    };
    // Rune lays text out after the pin, so the chip is placed from its estimated width.
    let w = chip_width(&label, count.as_deref(), stacked) * f;
    let h = if stacked { 36.0 } else { 20.0 } * f;
    let (fg, bg, border) = if danger {
        (k.c.danger.fg, k.c.danger.bg, k.c.danger.border)
    } else if m.basis == MetricBasis::Unavailable {
        (k.c.text_faint, k.c.layer_01, k.c.border_muted)
    } else {
        (k.c.text_base, k.c.layer_02, k.c.border_base)
    };
    let mut c = (if stacked { col() } else { row() })
        .key(label_key(e))
        .role("button")
        .label(match &count {
            Some(n) => format!("{label} · {n} {e}"),
            None => format!("{label} {e}"),
        })
        .pin(Some(at[0] - w / 2.0), Some(at[1] - h / 2.0), None, None)
        .size(w, h)
        .px(6.0 * f)
        .gap(if stacked { 2.0 } else { 5.0 } * f)
        .radius(10.0 * f)
        .center()
        .fill(bg)
        .border(
            if selected { 1.5 } else { 1.0 },
            if selected { k.c.border_focus } else { border },
        )
        .opacity(if lit { 1.0 } else { super::cards::DIM })
        .child(text(label).font(font).color(fg).a11y_hidden());
    if let Some(n) = count {
        c = c.child(
            row()
                .h(14.0 * f)
                .px(4.0 * f)
                .radius(7.0 * f)
                .center()
                .fill(k.c.danger.fg)
                .child(text(n).font(font).color(k.c.bg_deep).a11y_hidden()),
        );
    }
    let eid = e.clone();
    c.on_press(move |s: &mut AppState| metrics::select_edge(s, id, eid.clone()))
}

/// An edge chip's text: the overlay's label, but a refresh that wrote nothing while failing reads
/// "0 refreshes" (beside its error count), not "0/refresh" (FU-10).
///
/// Rows per refresh say what they count: "2 rows/refresh", not "2/refresh" (FU-19).
pub fn edge_label(m: &EdgeMetrics) -> String {
    match (m.basis, m.rows_per_refresh) {
        (MetricBasis::Refresh, Some(0)) if m.errors > 0 => "0 refreshes".to_owned(),
        (MetricBasis::Refresh, Some(1)) => "1 row/refresh".to_owned(),
        (MetricBasis::Refresh, Some(n)) => {
            format!("{} rows/refresh", wb_lineage::overlay::compact(n as f64))
        }
        _ => m.label(),
    }
}

/// The label chips, one per edge with metrics, in a world layer that fades below [`LABEL_ZOOM`].
pub fn labels(s: &AppState, id: TabId, tab: &LineageTab, sh: &Shown, th: &Theme) -> Option<El> {
    let ov = metrics::shown_overlay(s, id)?;
    let mut layer = el()
        .key("lineage/metrics/labels")
        .pin(Some(0.0), Some(0.0), None, None)
        .size(sh.size[0], sh.size[1])
        .live_opacity(tab.cam.labels.smooth(FADE));
    for (e, route) in sh.graph.edges.iter().zip(&sh.layout.edges) {
        let Some(m) = ov.edges.get(&e.id) else {
            continue;
        };
        let at = [
            route.label_at[0] + sh.offset[0],
            route.label_at[1] + sh.offset[1],
        ];
        let room = label_room(&route.points);
        layer = layer.child(label_chip(id, tab, &e.id, m, at, room, th));
    }
    Some(layer)
}

/// A card's second line under metrics: a refreshable MV's cadence and next run on a line of its
/// own (`every 1 h · next 10:00`, cut at the end, never in the middle; FU-10), or the dictionary's
/// last load. The last run's duration sits beside the name ([`card_name_chip`]).
pub fn card_subtitle(s: &AppState, id: TabId, n: &Node) -> Option<String> {
    let ov = metrics::shown_overlay(s, id)?;
    let m = ov.nodes.get(&n.id)?;
    m.refresh.as_ref().map(cadence).or_else(|| {
        m.dictionary.as_ref().map(|d| {
            match d
                .last_update
                .as_deref()
                .and_then(wb_lineage::overlay::clock)
            {
                Some(t) => format!("loaded {t}"),
                None => d.status.to_lowercase(),
            }
        })
    })
}

/// `every 1 h · next 10:00` (a number and its unit spaced, as the app writes durations).
pub fn cadence(r: &wb_lineage::overlay::RefreshBadge) -> String {
    let mut parts = Vec::new();
    if let Some(sch) = &r.schedule {
        let short = wb_lineage::overlay::short_schedule(sch);
        let spaced: Vec<String> = short
            .split(' ')
            .map(|w| match w.find(|c: char| !c.is_ascii_digit()) {
                Some(i) if i > 0 => format!("{} {}", &w[..i], &w[i..]),
                _ => w.to_owned(),
            })
            .collect();
        parts.push(spaced.join(" "));
    }
    if let Some(t) = r.next.as_deref().and_then(wb_lineage::overlay::clock) {
        parts.push(format!("next {t}"));
    }
    if parts.is_empty() {
        r.status.to_lowercase()
    } else {
        parts.join(" · ")
    }
}

/// Whether `n`'s second line is a refreshable MV's cadence (its own line, cut at the end).
pub fn is_cadence(s: &AppState, id: TabId, n: &Node) -> bool {
    metrics::shown_overlay(s, id)
        .and_then(|ov| ov.nodes.get(&n.id).map(|m| m.refresh.is_some()))
        .unwrap_or(false)
}

/// The chip beside a card's name under metrics: the last refresh's or load's duration.
pub fn card_name_chip(s: &AppState, id: TabId, n: &Node, th: &Theme) -> Option<El> {
    // A failed node's badge takes the place beside its name: the name wins over the duration.
    if cards::badge(n).is_some() {
        return None;
    }
    let ov = metrics::shown_overlay(s, id)?;
    let m = ov.nodes.get(&n.id)?;
    let ms = match (&m.refresh, &m.dictionary) {
        (Some(r), _) => r.last_ms?,
        (None, Some(d)) => (d.loading_secs * 1000.0).round() as u64,
        _ => return None,
    };
    let k = th.kit;
    // A dictionary's is its load time; a refreshable MV's, its last run (FU-10).
    let word = if m.refresh.is_some() { "last" } else { "load" };
    Some(
        text(format!("{word} {}", wb_lineage::overlay::format_ms(ms)))
            .key(format!("{}/last", cards::key(n.id.as_str())))
            .font(tnum(k.ty.text_xsmall))
            .color(k.c.text_faint),
    )
}

/// A card's metrics chip: its errors. Rates live in the edge chips, not on the cards (FU-10).
pub fn card_chip(s: &AppState, id: TabId, n: &Node, th: &Theme) -> Option<El> {
    let ov = metrics::shown_overlay(s, id)?;
    let m = ov.nodes.get(&n.id)?;
    let k = th.kit;
    if cards::badge(n).is_some() || m.errors == 0 || n.kind == NodeKind::RefreshableView {
        return None;
    }
    let label = format!("{} err", wb_lineage::overlay::compact(m.errors as f64));
    Some(
        row()
            .key(format!("{}/metrics", cards::key(n.id.as_str())))
            .h(16.0)
            .px(5.0)
            .radius(4.0)
            .center()
            .fill(k.c.danger.bg)
            .child(
                text(label)
                    .font(tnum(k.ty.text_xsmall_medium))
                    .color(k.c.danger.fg),
            ),
    )
}

fn tab_of<'a>(s: &'a AppState, sel: &Selection) -> Option<(TabId, &'a LineageTab)> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != LINEAGE {
        return None;
    }
    s.lineage
        .tabs
        .iter()
        .find(|(t, _)| t.key() == *id)
        .map(|(t, tab)| (*t, tab))
}

fn qualified(n: Option<&Node>, id: &wb_lineage::NodeId) -> String {
    match n {
        Some(Node {
            database: Some(db),
            name,
            ..
        }) => format!("{db}.{name}"),
        Some(n) => n.label.clone(),
        None => id.to_string(),
    }
}

/// The inspector for an edge picked by its label chip: basis, window, rows, bytes, p95, errors
/// and the latest exception (first 2 000 characters, mono).
pub fn inspector(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let (id, tab) = tab_of(s, sel)?;
    if tab.selected.is_some() {
        return None;
    }
    let eid = tab.selected_edge.as_ref()?;
    if s.lineage_metrics.tab(id)?.edge.as_ref() != Some(eid) {
        return None;
    }
    let sh = tab.shown.as_ref()?;
    let edge = sh.graph.edges.iter().find(|e| &e.id == eid)?;
    let ov = metrics::shown_overlay(s, id)?;
    let m = ov.edges.get(eid)?;
    let window = s.lineage_metrics.tab(id)?.window;
    let th = vcx.th;
    let k = th.kit;
    let from = qualified(sh.graph.node(&edge.from), &edge.from);
    let to = qualified(sh.graph.node(&edge.to), &edge.to);
    let field = |name: &str, v: String| {
        col()
            .w_full()
            .gap(2.0)
            .child(text(name.to_owned()).font(k.ty.small).color(k.c.text_faint))
            .child(
                text(v)
                    .font(tnum(k.ty.ui))
                    .color(k.c.text_base)
                    .wrap()
                    .w_full(),
            )
    };
    let per = |v: Option<f64>, unit: &str| {
        v.map_or_else(
            || "—".to_owned(),
            |r| format!("{}{unit}/s", wb_lineage::overlay::compact(r)),
        )
    };
    let mut body = col()
        .key("inspector/lineage/edge")
        .w_full()
        .gap(10.0)
        .child(field(
            "Edge",
            format!("{from} {} {to}", super::inspector::edge_word(edge.kind)),
        ))
        .child(field("Basis", m.basis.table().to_owned()))
        .child(field(
            "Window",
            match m.basis {
                MetricBasis::KafkaDelta => "since the previous read".to_owned(),
                MetricBasis::Refresh => "last refresh".to_owned(),
                _ => window.label().to_owned(),
            },
        ));
    body = body.child(field("Rows", m.label()));
    if m.bytes_per_sec.is_some() {
        body = body.child(field("Bytes", per(m.bytes_per_sec, " B")));
    }
    if let Some(f) = m.files {
        body = body.child(field("Files", f.to_string()));
    }
    if let Some(p) = m.p95_ms {
        body = body.child(field("p95", format!("{p:.1} ms")));
    }
    body = body.child(
        col()
            .w_full()
            .gap(2.0)
            .child(text("Errors").font(k.ty.small).color(k.c.text_faint))
            .child(
                text(m.errors.to_string())
                    .key("inspector/lineage/edge/errors")
                    .font(tnum(k.ty.ui))
                    .color(if m.errors > 0 {
                        k.c.danger.fg
                    } else {
                        k.c.text_base
                    }),
            ),
    );
    if let Some(ex) = &m.last_exception {
        // The shared error envelope: one line, the whole text under Details (FU-10).
        let open = s.lineage_metrics.tab(id).is_some_and(|t| t.exception_open);
        let mut env = col()
            .key("inspector/lineage/edge/exception")
            .label(ex.clone())
            .w_full()
            .gap(4.0)
            .child(
                text(exception_line(ex))
                    .key("inspector/lineage/edge/exception/line")
                    .font(k.ty.small_medium)
                    .color(k.c.danger.fg)
                    .wrap()
                    .w_full(),
            );
        // The shared envelope's "Details ▾" (FU-19): a bare "Details" heading read as a title.
        env = env.child(toggle(
            k,
            "Details",
            open,
            "inspector/lineage/edge/exception/details-toggle",
            move |s: &mut AppState| {
                let t = s.lineage_metrics.tabs.entry(id).or_default();
                t.exception_open = !t.exception_open;
            },
        ));
        if open {
            env = env.child(
                text(ex.clone())
                    .key("inspector/lineage/edge/exception/details")
                    .font(k.ty.mono)
                    .color(k.c.text_muted)
                    .wrap()
                    .selectable(true),
            );
        }
        body = body.child(env);
    }
    if m.basis == MetricBasis::Unavailable {
        body = body.child(
            text("No basis for this edge: see the legend for what to turn on.".to_owned())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        );
    }
    // The query behind the numbers, as SQL (not a `$` command card; FU-10).
    let cloud = matches!(tab.target, TargetId::CloudService { .. });
    if let Some(sql) = metrics::sql::of(m.basis, cloud, window.minutes()) {
        let open = s.lineage_metrics.tab(id).is_some_and(|t| t.query_open);
        // A collapsed SQL block behind "Query ▾" (FU-10 item 11, FU-19).
        let mut q = col()
            .key("inspector/lineage/edge/query")
            .w_full()
            .gap(4.0)
            .child(toggle(
                k,
                "Query",
                open,
                "inspector/lineage/edge/query/toggle",
                move |s: &mut AppState| {
                    let t = s.lineage_metrics.tabs.entry(id).or_default();
                    t.query_open = !t.query_open;
                },
            ));
        if open {
            q = q.child(crate::features::compare::inspector::sql_card(
                k,
                &sql,
                "inspector/lineage/edge/query/copy".to_owned(),
            ));
        }
        body = body.child(q);
    }
    Some(Inspector {
        title: format!("{from} → {to}"),
        body,
        commands: Vec::new(),
    })
}

/// "Details ▾" / "Details ▴": the shared envelope's disclosure button.
fn toggle(
    k: &rune_kit::Kit,
    what: &str,
    open: bool,
    key: &str,
    on: impl Fn(&mut AppState) + 'static,
) -> El {
    // In a row of its own, so it sits at the start like the envelope's other actions.
    rune::row().w_full().child(
        rune_kit::Button::new(format!("{what} {}", if open { "▴" } else { "▾" }))
            .variant(rune_kit::ButtonVariant::GhostMuted)
            .control_size(rune_kit::ControlSize::Small)
            .on_press(on)
            .build(k)
            .key(key.to_owned())
            .expanded(open),
    )
}

/// An exception's one line: up to the first `: while` (ClickHouse appends where it happened), at
/// most 160 characters.
pub fn exception_line(ex: &str) -> String {
    let first = ex.lines().next().unwrap_or(ex);
    let cut = first.find(": while ").map_or(first, |i| &first[..i]);
    if cut.chars().count() > 160 {
        let s: String = cut.chars().take(159).collect();
        format!("{s}…")
    } else {
        cut.to_owned()
    }
}

/// The label layer's opacity for a zoom: shown at [`LABEL_ZOOM`] and above.
pub fn label_opacity(zoom: f32) -> f32 {
    if zoom >= LABEL_ZOOM { 1.0 } else { 0.0 }
}
