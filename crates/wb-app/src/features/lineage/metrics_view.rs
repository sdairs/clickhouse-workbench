//! What lineage metrics draw (WB-038 "UI"): the `Metrics` toggle and window `Select` at the end of
//! the Lineage toolbar, the legend row under it (`lineage/metrics/legend`, one chip per basis: what
//! is read, and for each missing log how to turn it on), the edge label chips placed in the world at
//! `EdgeRoute::label_at` (so they pan with the camera, and fade below zoom 0.5 while the edges stay),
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

/// Below this zoom the labels fade out (the edges stay).
pub const LABEL_ZOOM: f32 = 0.5;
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

/// A legend chip: what a basis says, and its help.
struct Chip {
    key: &'static str,
    text: String,
    help: String,
    warn: bool,
}

fn chips(s: &AppState, target: &TargetId, local: bool) -> Vec<Chip> {
    let tm = s.lineage_metrics.targets.get(target);
    let mut out = Vec::new();
    if metrics::is_idle(s, target) {
        out.push(Chip {
            key: "idle",
            text: "idle: not queried".into(),
            help: "An idle Cloud service is not queried for metrics: a read would wake it.".into(),
            warn: false,
        });
    }
    if let Some(e) = tm.and_then(|t| t.error.clone()) {
        out.push(Chip {
            key: "error",
            text: "metrics unavailable".into(),
            help: e,
            warn: true,
        });
    }
    let Some(a) = tm.and_then(|t| t.latest.as_ref().map(|l| l.available)) else {
        if out.is_empty() {
            out.push(Chip {
                key: "loading",
                text: "reading metrics…".into(),
                help: "The first read is on its way.".into(),
                warn: false,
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
    let basis = |key: &'static str, on: bool, label: &str, off: &str, help: String| Chip {
        key,
        text: if on { label.to_owned() } else { off.to_owned() },
        help: failed(key).unwrap_or(if on {
            format!("Read from {label}.")
        } else {
            help
        }),
        warn: !on,
    };
    out.push(basis(
        "part_log",
        a.part_log,
        "part_log",
        "part_log off",
        how("part_log"),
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
    ));
    out.push(basis(
        "kafka_consumers",
        a.kafka_consumers,
        "kafka_consumers",
        "no Kafka tables",
        "system.kafka_consumers is not on this server: Kafka edges show —.".into(),
    ));
    out.push(basis(
        "s3queue",
        a.s3queue,
        "S3Queue metadata",
        "S3Queue metadata unavailable",
        "system.s3queue_metadata_cache is not on this server: S3Queue edges show —.".into(),
    ));
    out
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
            text(format!(
                "rows/s over {} · every {} s",
                window.label(),
                window.every()
            ))
            .key("lineage/metrics/legend/window")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .pr(6.0),
        );
    for c in chips(s, &tab.target, local) {
        let (fg, bg, border) = if c.warn {
            (k.c.warning.fg, k.c.warning.bg, k.c.warning.border)
        } else {
            (k.c.text_muted, k.c.layer_01, k.c.border_muted)
        };
        r = r.child(
            row()
                .key(format!("lineage/metrics/legend/{}", c.key))
                .role("status")
                .label(c.text.clone())
                .help(c.help)
                .h(22.0)
                .px(7.0)
                .radius(k.radius.sm)
                .center()
                .fill(bg)
                .border(1.0, border)
                .child(
                    text(c.text)
                        .font(k.ty.text_xsmall_medium)
                        .color(fg)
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

fn label_chip(
    id: TabId,
    tab: &LineageTab,
    e: &EdgeId,
    m: &EdgeMetrics,
    at: [f32; 2],
    th: &Theme,
) -> El {
    let k = th.kit;
    let label = m.label();
    let selected = tab.selected_edge.as_ref() == Some(e);
    let lit = tab.lit.as_ref().is_none_or(|l| l.edges.contains(e));
    let danger = m.errors > 0;
    let count = danger.then(|| format!("{} err", wb_lineage::overlay::compact(m.errors as f64)));
    // Rune lays text out after the pin, so the chip is placed from its estimated width.
    let w = 14.0
        + label.chars().count() as f32 * 6.2
        + count
            .as_ref()
            .map_or(0.0, |c| c.chars().count() as f32 * 6.0 + 14.0);
    let (fg, bg, border) = if danger {
        (k.c.danger.fg, k.c.danger.bg, k.c.danger.border)
    } else if m.basis == MetricBasis::Unavailable {
        (k.c.text_faint, k.c.layer_01, k.c.border_muted)
    } else {
        (k.c.text_base, k.c.layer_02, k.c.border_base)
    };
    let mut c = row()
        .key(label_key(e))
        .role("button")
        .label(match &count {
            Some(n) => format!("{label} · {n} {e}"),
            None => format!("{label} {e}"),
        })
        .pin(Some(at[0] - w / 2.0), Some(at[1] - 10.0), None, None)
        .size(w, 20.0)
        .px(6.0)
        .gap(5.0)
        .radius(10.0)
        .center()
        .fill(bg)
        .border(
            if selected { 1.5 } else { 1.0 },
            if selected { k.c.border_focus } else { border },
        )
        .opacity(if lit { 1.0 } else { super::cards::DIM })
        .child(
            text(label)
                .font(tnum(k.ty.text_xsmall_medium))
                .color(fg)
                .a11y_hidden(),
        );
    if let Some(n) = count {
        c = c.child(
            row()
                .h(14.0)
                .px(4.0)
                .radius(7.0)
                .center()
                .fill(k.c.danger.fg)
                .child(
                    text(n)
                        .font(tnum(k.ty.text_xsmall_medium))
                        .color(k.c.bg_deep)
                        .a11y_hidden(),
                ),
        );
    }
    let eid = e.clone();
    c.on_press(move |s: &mut AppState| metrics::select_edge(s, id, eid.clone()))
}

/// The label chips, one per edge with metrics, in a world layer that fades below zoom 0.5.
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
        layer = layer.child(label_chip(id, tab, &e.id, m, at, th));
    }
    Some(layer)
}

/// A card's second line under metrics: the refresh cadence and next run, or the dictionary's
/// last load (the full `every 1h · last 2.1 s · next 13:00` is split with [`card_name_chip`] so
/// it fits a card).
pub fn card_subtitle(s: &AppState, id: TabId, n: &Node) -> Option<String> {
    let ov = metrics::shown_overlay(s, id)?;
    let m = ov.nodes.get(&n.id)?;
    m.refresh
        .as_ref()
        .map(|r| {
            wb_lineage::overlay::RefreshBadge {
                last_ms: None,
                ..r.clone()
            }
            .text()
        })
        .or_else(|| {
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

/// The chip beside a card's name under metrics: the last refresh's or load's duration.
pub fn card_name_chip(s: &AppState, id: TabId, n: &Node, th: &Theme) -> Option<El> {
    let ov = metrics::shown_overlay(s, id)?;
    let m = ov.nodes.get(&n.id)?;
    let ms = match (&m.refresh, &m.dictionary) {
        (Some(r), _) => r.last_ms?,
        (None, Some(d)) => (d.loading_secs * 1000.0).round() as u64,
        _ => return None,
    };
    let k = th.kit;
    Some(
        text(format!("last {}", wb_lineage::overlay::format_ms(ms)))
            .key(format!("{}/last", cards::key(n.id.as_str())))
            .font(tnum(k.ty.text_xsmall))
            .color(k.c.text_faint),
    )
}

/// A card's metrics chip: inserted rows/s, or errors.
pub fn card_chip(s: &AppState, id: TabId, n: &Node, th: &Theme) -> Option<El> {
    let ov = metrics::shown_overlay(s, id)?;
    let m = ov.nodes.get(&n.id)?;
    let k = th.kit;
    if cards::badge(n).is_some() {
        return None;
    }
    let (label, danger) = if m.errors > 0 && n.kind != NodeKind::RefreshableView {
        (
            format!("{} err", wb_lineage::overlay::compact(m.errors as f64)),
            true,
        )
    } else {
        (
            wb_lineage::format_rate(Some(m.inserted_rows_per_sec?)),
            false,
        )
    };
    let (fg, bg) = if danger {
        (k.c.danger.fg, k.c.danger.bg)
    } else {
        (k.c.text_muted, k.c.layer_03)
    };
    Some(
        row()
            .key(format!("{}/metrics", cards::key(n.id.as_str())))
            .h(16.0)
            .px(5.0)
            .radius(4.0)
            .center()
            .fill(bg)
            .child(text(label).font(tnum(k.ty.text_xsmall_medium)).color(fg)),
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
        .child(field("Edge", format!("{:?}: {from} → {to}", edge.kind)))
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
        body = body.child(
            text(ex.clone())
                .key("inspector/lineage/edge/exception")
                .font(k.ty.mono)
                .color(k.c.danger.fg)
                .wrap()
                .selectable(true)
                .w_full(),
        );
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
    let cloud = matches!(tab.target, TargetId::CloudService { .. });
    let commands = metrics::sql::of(m.basis, cloud, window.minutes())
        .into_iter()
        .collect();
    Some(Inspector {
        title: format!("{from} → {to}"),
        body,
        commands,
    })
}

/// The label layer's opacity for a zoom: shown at [`LABEL_ZOOM`] and above.
pub fn label_opacity(zoom: f32) -> f32 {
    if zoom >= LABEL_ZOOM { 1.0 } else { 0.0 }
}
