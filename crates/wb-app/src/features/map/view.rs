//! The Map tab's view (WB-036 "UI"): the header (lane toggles, env filter, warnings, Copy as
//! Mermaid, fit), then the canvas: WB-035's camera (`lineage::canvas::Camera`, live pan and zoom,
//! ⌘0 fit) over one world holding the column headers, the three lane bands, the edge layers
//! (WB-035's `edge_shapes`; stale edges in their own layer at 40%), the cards and the edges' label
//! chips. With `[map] renderer = "mermaid"` the body is the view-only Mermaid fallback.

use std::collections::BTreeSet;
use std::sync::Arc;

use rune::{Cx, Drag, El, Icon, MagnifyEvent, Phase, Tx, WheelEvent, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, MarkdownStyle, Select,
    Spinner,
};
use wb_core::Engine;
use wb_lineage::infra::{self, InfraEdge, InfraEdgeKind, InfraNode, InfraNodeKind, Lane};
use wb_lineage::{Edge, EdgeKind, Graph, Layout};

use super::{KIND, Shown};
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::features::env_tags::badge;
use crate::features::fleet::filters::EnvFilter;
use crate::features::lineage::{self, canvas, cards::key_part};
use crate::features::local_servers::rows::status_hue;
use crate::shell::{self as shell_mod, TabId};
use crate::state::AppState;
use crate::theme::{self, StatusHue, Theme, brand};

/// World margin, and the band above the columns for their headers.
pub const PAD: f32 = 32.0;
pub const HEADER: f32 = 28.0;
/// Opacity of stale edges and their chips.
pub const STALE: f32 = 0.4;
/// Opacity of an unregistered host's card.
const FAINT: f32 = 0.7;
const TARGET_H: f32 = 56.0;
const SMALL_H: f32 = 44.0;
const CHIP_MAX: f32 = 150.0;
/// The least zoom a first fit takes.
pub const FIT_FLOOR: f32 = 0.45;
/// A fit never zooms in past 1:1 (a near-empty map stays card-sized).
pub const FIT_MAX: f32 = 1.0;
/// Space between cards in a column.
pub const NODE_GAP: f32 = 12.0;

static FIT_ICON: Icon = Icon {
    name: "wb-map-fit",
    view: 16.0,
    body: r#"<path d="M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

fn chars(s: &str) -> f32 {
    s.chars().count() as f32
}

/// A card's size for the layout: targets 200–260 × 56 by name, the rest 160–240 × 44.
pub fn size(n: &InfraNode) -> [f32; 2] {
    match n.kind {
        InfraNodeKind::Target(_) => [
            (chars(&n.label) * 7.5 + 120.0).clamp(200.0, 260.0),
            TARGET_H,
        ],
        _ => [
            (chars(&n.label).max(chars(&n.detail) * 0.8) * 7.0 + 56.0).clamp(160.0, 240.0),
            SMALL_H,
        ],
    }
}

pub fn node_key(id: &str) -> String {
    format!("map/node/{}", key_part(id))
}

pub fn edge_key(id: &str) -> String {
    format!("map/edge/{}", key_part(id))
}

/// ⌘0: the world fits the viewport at 95%, zoom at most [`FIT_MAX`], centred.
pub fn fit(s: &mut AppState) -> bool {
    let m = &mut s.map;
    let (Some([vw, vh]), Some(sh)) = (m.viewport, m.shown.as_ref()) else {
        m.fit_pending = true;
        return false;
    };
    let [w, h] = sh.size;
    let z = (0.95 * vw / w.max(1.0))
        .min(0.95 * vh / h.max(1.0))
        .clamp(canvas::ZOOM_MIN, FIT_MAX);
    m.cam.set([(vw - w * z) / 2.0, (vh - h * z) / 2.0], z);
    m.fit_pending = false;
    m.moved = false;
    true
}

/// The first show (and refreshes before any pan) fit, at least at zoom [`FIT_FLOOR`] (cards
/// still readable), pinned to the top-left when the map is bigger than that.
pub fn fit_if_pending(s: &mut AppState) {
    if !s.map.fit_pending || !fit(s) {
        return;
    }
    let m = &mut s.map;
    if m.cam.zoom < FIT_FLOOR {
        m.cam.set([16.0, 16.0], FIT_FLOOR);
    }
}

/// ⌘= / ⌘-: zoom by `k` about the viewport's centre.
pub fn step_zoom(s: &mut AppState, k: f32) -> bool {
    let [vw, vh] = s.map.viewport.unwrap_or([1280.0, 800.0]);
    s.map.cam.zoom_about([vw / 2.0, vh / 2.0], k);
    s.map.moved = true;
    true
}

/// WB-035's edge kind for each map edge: ingest edges blue, links and consumers neutral, compare
/// pairs dashed.
fn lineage_kind(k: &InfraEdgeKind) -> EdgeKind {
    match k {
        InfraEdgeKind::ClickPipe { .. }
        | InfraEdgeKind::StreamEngine
        | InfraEdgeKind::QueueEngine
        | InfraEdgeKind::ExternalEngine => EdgeKind::Ingests,
        InfraEdgeKind::Distributed { .. } | InfraEdgeKind::RemoteFunction => EdgeKind::Routes,
        InfraEdgeKind::Consumer => EdgeKind::WritesTo,
        InfraEdgeKind::ComparePair => EdgeKind::Reads,
    }
}

/// The edges as one of WB-035's shown graphs, for `canvas::edge_shapes`.
fn edge_layer(sh: &Shown, stale: bool) -> lineage::Shown {
    let mut edges = Vec::new();
    let mut routes = Vec::new();
    for (e, r) in sh.graph.edges.iter().zip(&sh.lay.layout.edges) {
        if e.stale != stale {
            continue;
        }
        edges.push(Edge {
            id: e.id.clone(),
            from: e.from.clone(),
            to: e.to.clone(),
            kind: lineage_kind(&e.kind),
            label: e.label.clone(),
        });
        routes.push(r.clone());
    }
    lineage::Shown {
        graph: Arc::new(Graph {
            nodes: Vec::new(),
            edges,
            diagnostics: Vec::new(),
        }),
        layout: Arc::new(Layout {
            edges: routes,
            ..Layout::default()
        }),
        context: BTreeSet::new(),
        generation: 0,
        database: None,
        offset: sh.offset,
        size: sh.size,
    }
}

fn world_rect(sh: &Shown, r: [f32; 4]) -> [f32; 4] {
    [r[0] + sh.offset[0], r[1] + sh.offset[1], r[2], r[3]]
}

fn lane_hint(lane: Lane) -> &'static str {
    match lane {
        Lane::Local => "No local servers in the open projects",
        Lane::Cloud => "No Cloud services (sign in to see them)",
        Lane::Remote => "No remotes:",
    }
}

fn band(sh: &Shown, b: &infra::LaneBand, th: &Theme) -> El {
    let k = th.kit;
    let [x, y, w, h] = world_rect(sh, b.rect);
    let key = format!("map/lane/{}", b.lane.key());
    let mut e = el()
        .key(key.clone())
        .role("group")
        .label(b.lane.title())
        .pin(Some(x), Some(y), None, None)
        .size(w, h)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text(b.lane.title().to_uppercase())
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_faint)
                .pin(Some(12.0), Some(8.0), None, None),
        );
    if b.empty {
        let mut hint = row()
            .key(format!("{key}/hint"))
            .gap(6.0)
            .center_y()
            .pin(Some(12.0), Some(30.0), None, None)
            .child(
                text(lane_hint(b.lane))
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
        if b.lane == Lane::Remote {
            hint = hint.child(
                Button::new("Register one")
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut AppState| {
                        crate::features::remotes::dialog::open_new(s, None)
                    })
                    .build(k)
                    .key(format!("{key}/register")),
            );
        }
        e = e.child(hint);
    }
    e
}

fn column_headers(sh: &Shown, th: &Theme) -> El {
    let k = th.kit;
    let mut r = el()
        .key("map/headers")
        .pin(Some(0.0), Some(0.0), None, None)
        .size(sh.size[0], HEADER + PAD / 2.0);
    let has = |rank: usize| sh.lay.layout.nodes.iter().any(|b| b.rank == rank);
    for (rank, title) in [(0usize, "SOURCES"), (1, "TARGETS"), (2, "CLIENTS")] {
        let Some(band) = sh.lay.layout.ranks.get(rank) else {
            continue;
        };
        if rank != 1 && !has(rank) {
            continue;
        }
        r = r.child(
            text(title)
                .key(format!("map/header/{rank}"))
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_faint)
                .pin(Some(band.x + sh.offset[0]), Some(PAD / 2.0), None, None),
        );
    }
    r
}

/// "25.8" from "25.8.1.8909"; Postgres "pg17".
fn short_version(t: &wb_core::Target) -> Option<String> {
    let v = t.version.as_deref()?;
    if t.kind == Engine::Postgres {
        let major = v.trim_start_matches("postgres:").split('.').next()?;
        return Some(format!("pg{major}"));
    }
    let mut parts = v.split('.');
    Some(match (parts.next(), parts.next()) {
        (Some(a), Some(b)) => format!("{a}.{b}"),
        (Some(a), None) => a.to_owned(),
        _ => return None,
    })
}

fn target_card(s: &AppState, sh: &Shown, n: &InfraNode, r: [f32; 4], th: &Theme) -> El {
    let k = th.kit;
    let key = node_key(n.id.as_str());
    let tid = super::target_of(s, &n.id);
    let t = tid.as_ref().and_then(|id| s.inventory.store.get(id));
    let (hue, pulse) = t.map_or((StatusHue::Unknown, false), |t| status_hue(t.status));
    let postgres = t.is_some_and(|t| t.kind == Engine::Postgres);
    let mut top = row()
        .gap(6.0)
        .center_y()
        .w_full()
        .child(theme::status_dot(th.t, hue, pulse))
        .child(
            text(n.label.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .truncate_middle()
                .shrink()
                .min_w(0.0),
        );
    if let Some(b) = badge::row_badge(&key, t.and_then(|t| t.env.as_ref()), th) {
        top = top.child(b);
    }
    top = top.child(el().grow(1.0)).child(
        text(if postgres { "PG" } else { "CH" })
            .font(k.ty.text_xsmall_medium)
            .color(if postgres {
                brand::BLUE_400
            } else {
                k.c.text_muted
            }),
    );
    let mut second: Vec<String> = Vec::new();
    if let Some(v) = t.and_then(short_version) {
        second.push(v);
    }
    let key_str = infra::target_key(&n.id).unwrap_or_default();
    let mut sub = row().gap(6.0).center_y().child(
        text(second.join(" · "))
            .font(k.ty.text_xsmall)
            .color(k.c.text_muted),
    );
    if let Some(at) = sh.as_of.get(key_str) {
        sub = sub.child(
            text(format!("as of {at}"))
                .key(format!("map/as-of/{}", key_part(n.id.as_str())))
                .font(k.ty.text_xsmall)
                .color(k.c.text_faint),
        );
    }
    let mut card = col()
        .key(key)
        .role("button")
        .label(n.label.clone())
        .pin(Some(r[0]), Some(r[1]), None, None)
        .size(r[2], r[3])
        .px(10.0)
        .py(8.0)
        .gap(4.0)
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_base)
        .child(top)
        .child(sub);
    if let Some(id) = tid {
        card =
            card.on_press_tx(move |s: &mut AppState, tx: &mut Tx| super::open_target(s, &id, tx));
    }
    card
}

fn small_card(n: &InfraNode, r: [f32; 4], th: &Theme) -> El {
    let k = th.kit;
    let (glyph, tint) = match n.kind {
        InfraNodeKind::Source { .. } => ("⇢", brand::BLUE_400),
        InfraNodeKind::Clients => ("◆", k.c.text_muted),
        _ => ("?", k.c.text_faint),
    };
    let unknown = n.kind == InfraNodeKind::UnknownHost;
    let mut detail = row().gap(6.0).center_y().child(
        text(n.detail.clone())
            .font(k.ty.text_xsmall)
            .color(k.c.text_muted)
            .truncate_middle()
            .shrink()
            .min_w(0.0),
    );
    if unknown {
        let id = n.id.clone();
        detail = detail.child(el().grow(1.0)).child(
            Button::new("Register…")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| super::register(s, &id))
                .build(k)
                .key(format!("map/register/{}", key_part(n.id.as_str()))),
        );
    }
    let card = col()
        .key(node_key(n.id.as_str()))
        .role("group")
        .label(n.label.clone())
        .pin(Some(r[0]), Some(r[1]), None, None)
        .size(r[2], r[3])
        .px(10.0)
        .py(6.0)
        .gap(2.0)
        .radius(k.radius.md)
        .fill(if unknown { k.c.layer_01 } else { k.c.layer_02 })
        .border(
            1.0,
            if unknown {
                k.c.border_muted
            } else {
                k.c.border_base
            },
        )
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(text(glyph).font(k.ty.small_medium).color(tint))
                .child(
                    text(n.label.clone())
                        .font(k.ty.small_medium)
                        .color(k.c.text_strong)
                        .truncate_middle()
                        .shrink()
                        .min_w(0.0),
                ),
        )
        .child(detail);
    if unknown { card.opacity(FAINT) } else { card }
}

fn edge_chip(e: &InfraEdge, at: [f32; 2], sh: &Shown, selected: bool, th: &Theme) -> Option<El> {
    let k = th.kit;
    let label = e.label.clone()?;
    let w = (chars(&label) * 6.6 + 20.0).min(CHIP_MAX);
    let id = e.id.clone();
    let chip = row()
        .key(edge_key(&e.id.0))
        .role("button")
        .label(label.clone())
        .pin(
            Some(at[0] + sh.offset[0] - w / 2.0),
            Some(at[1] + sh.offset[1] - 10.0),
            None,
            None,
        )
        .w(w)
        .h(20.0)
        .px(6.0)
        .radius(k.radius.sm)
        .center()
        .fill(if selected { k.c.layer_03 } else { k.c.bg_deep })
        .border(
            1.0,
            if selected {
                k.c.border_strong
            } else {
                k.c.border_muted
            },
        )
        .child(
            text(label)
                .font(k.ty.text_xsmall)
                .color(k.c.text_muted)
                .truncate_middle()
                .a11y_hidden(),
        )
        .on_press(move |s: &mut AppState| super::press_edge(s, &id));
    Some(if e.stale { chip.opacity(STALE) } else { chip })
}

fn canvas_view(s: &AppState, sh: &Shown, th: &Theme) -> El {
    let k = th.kit;
    let [w, h] = sh.size;
    let layer = |shape: rune::Shape, key: &'static str| {
        rune::canvas(shape)
            .key(key)
            .pin(Some(0.0), Some(0.0), None, None)
            .size(w, h)
            .a11y_hidden()
            .inert()
    };
    let (fresh, _) = canvas::edge_shapes(&edge_layer(sh, false), None, None, th);
    let (stale, _) = canvas::edge_shapes(&edge_layer(sh, true), None, None, th);
    let mut world = el()
        .key("map/world")
        .role("group")
        .label("Infrastructure map")
        .pin(Some(0.0), Some(0.0), None, None)
        .size(w, h)
        .origin(0.0, 0.0)
        .live_offset(&s.map.cam.live_pan)
        .live_scale(&s.map.cam.live_zoom)
        .child(column_headers(sh, th));
    for b in &sh.lay.lanes {
        world = world.child(band(sh, b, th));
    }
    world = world
        .child(layer(fresh, "map/edges"))
        .child(layer(stale, "map/edges-stale").opacity(STALE));
    for (n, b) in sh.graph.nodes.iter().zip(&sh.lay.layout.nodes) {
        let r = world_rect(sh, b.rect);
        world = world.child(match n.kind {
            InfraNodeKind::Target(_) => target_card(s, sh, n, r, th),
            _ => small_card(n, r, th),
        });
    }
    for (e, route) in sh.graph.edges.iter().zip(&sh.lay.layout.edges) {
        let selected = s.map.selected_edge.as_ref() == Some(&e.id);
        world = world.children(edge_chip(e, route.label_at, sh, selected, th));
    }
    el().key("map/canvas")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_soft(0.0)
        .fill(k.c.bg_deep)
        .child(world)
        .on_wheel(|s: &mut AppState, e: WheelEvent, tx: &mut Tx| {
            let cam = &mut s.map.cam;
            if e.mods.cmd || e.mods.ctrl {
                cam.zoom_about([e.x, e.y], (-e.dy * 0.01).exp());
            } else {
                let (pan, z) = (cam.pan, cam.zoom);
                cam.set([pan[0] + e.dx, pan[1] + e.dy], z);
            }
            s.map.moved = true;
            tx.live_only();
            true
        })
        .on_magnify(|s: &mut AppState, e: MagnifyEvent, tx: &mut Tx| {
            s.map.cam.zoom_about([e.x, e.y], 1.0 + e.delta);
            s.map.moved = true;
            tx.live_only();
            true
        })
        .on_drag(|s: &mut AppState, d: &mut Drag, tx: &mut Tx| {
            let cam = &mut s.map.cam;
            if d.phase == Phase::Down {
                cam.at_press = cam.pan;
            }
            let pan = if d.cancelled() {
                cam.at_press
            } else {
                [cam.at_press[0] + d.dx, cam.at_press[1] + d.dy]
            };
            let z = cam.zoom;
            cam.set(pan, z);
            s.map.moved = true;
            tx.live_only();
        })
        .on_layout_tx(|s: &mut AppState, r: [f32; 4], tx: &mut Tx| {
            let vp = [r[2], r[3]];
            if s.map.viewport == Some(vp) && !s.map.fit_pending {
                tx.live_only();
                return;
            }
            s.map.viewport = Some(vp);
            fit_if_pending(s);
        })
}

fn lane_toggle(s: &AppState, lane: Lane, th: &Theme) -> El {
    let k = th.kit;
    let on = !s.map.hidden.contains(&lane);
    let label = if on {
        format!("{} ✓", lane.title())
    } else {
        lane.title().to_owned()
    };
    let mut c = row()
        .key(format!("map/filter/lane/{}", lane.key()))
        .role("checkbox")
        .label(lane.title())
        .checked(on)
        .h(24.0)
        .px(9.0)
        .radius(k.radius.sm)
        .center()
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(if on { k.c.text_strong } else { k.c.text_muted })
                .a11y_hidden(),
        )
        .on_press(move |s: &mut AppState| super::toggle_lane(s, lane));
    c = if on {
        c.fill(k.c.layer_03).border(1.0, k.c.border_strong)
    } else {
        c.border(1.0, k.c.border_muted)
    };
    c
}

fn header(s: &AppState, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let labels: Vec<&str> = EnvFilter::ALL[..6].iter().map(|e| e.label()).collect();
    let env = Select::new("map/filter/env", &labels)
        .label("Environment")
        .width(120.0)
        .current(Some(s.map.env.label()))
        .open(s.map.env_open)
        .on_toggle(|s: &mut AppState| s.map.env_open = !s.map.env_open)
        .on_close(|s: &mut AppState| s.map.env_open = false)
        .on_choose(|s: &mut AppState, v: &str, _: &mut Tx| {
            if let Some(e) = EnvFilter::ALL.into_iter().find(|e| e.label() == v) {
                super::set_env(s, e);
            }
        })
        .build(k, vcx.layer);
    let mut bar = row()
        .key("map/header")
        .w_full()
        .min_h(40.0)
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            text("Map")
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .pr(8.0),
        );
    for lane in Lane::ALL {
        bar = bar.child(lane_toggle(s, lane, th));
    }
    bar = bar.child(env).child(el().grow(1.0));
    let inflight = s.map.facts.inflight();
    if inflight > 0 {
        bar = bar.child(
            row()
                .key("map/loading")
                .role("status")
                .label("Reading facts")
                .gap(6.0)
                .center_y()
                .child(
                    Spinner::new()
                        .size(12.0)
                        .color(th.t.status(StatusHue::Transition))
                        .build(k)
                        .a11y_hidden(),
                )
                .child(
                    text(if inflight == 1 {
                        "Reading 1 target…".to_owned()
                    } else {
                        format!("Reading {inflight} targets…")
                    })
                    .font(k.ty.small)
                    .color(k.c.text_muted),
                ),
        );
    }
    if s.map.facts.entries.values().any(|e| e.pipes_need_sign_in) {
        bar = bar.child(
            row()
                .key("map/warning/pipes-auth")
                .role("button")
                .label("Sign in to see ClickPipes")
                .h(24.0)
                .px(8.0)
                .radius(k.radius.sm)
                .center()
                .fill(k.c.layer_02)
                .border(1.0, k.c.border_strong)
                .child(
                    text("Sign in to see ClickPipes")
                        .font(k.ty.small_medium)
                        .color(k.c.text_base)
                        .a11y_hidden(),
                )
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    if let Some(a) = crate::action::find("cloud.sign-in")
                        && (a.enabled)(s).is_ok()
                    {
                        (a.run)(s, tx);
                    }
                }),
        );
    }
    bar.child(
        Button::new("⧉ Copy as Mermaid")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press_tx(|s: &mut AppState, tx: &mut Tx| tx.copy(super::mermaid(s)))
            .build(k)
            .key("map/copy-mermaid"),
    )
    .child(
        IconButton::new(&FIT_ICON)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Fit map")
            .help("Fit map")
            .shortcut("⌘0")
            .on_press(|s: &mut AppState| {
                fit(s);
            })
            .build(k)
            .key("map/fit"),
    )
}

fn mermaid_body(sh: &Shown, th: &Theme) -> Option<El> {
    let k = th.kit;
    let card =
        rune_kit::mermaid::render(&infra::to_mermaid(&sh.graph), &MarkdownStyle::from_kit(k))?;
    Some(
        col()
            .key("map/mermaid")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(16.0)
            .gap(8.0)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            .child(
                text("Mermaid view (settings.toml: map.renderer): hover only; press targets in the map view.")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            )
            .child(
                el().key("map/mermaid/scroll")
                    .w_full()
                    .scroll_x()
                    .child(row().child(card)),
            ),
    )
}

pub fn view(s: &AppState, _id: TabId, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let head = header(s, vcx);
    let body = match &s.map.shown {
        Some(sh) if super::mermaid_renderer(s) => {
            mermaid_body(sh, th).unwrap_or_else(|| canvas_view(s, sh, th))
        }
        Some(sh) => canvas_view(s, sh, th),
        None => shell_mod::empty_state(
            k,
            "map/empty",
            "Building the map…",
            shell_mod::empty_detail(k, "Reading the inventory."),
        ),
    };
    col()
        .key("map/tab")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(head)
        .child(el().w_full().h(1.0).fill(k.c.border_muted).a11y_hidden())
        .child(body)
}

fn kv(th: &Theme, k: &str, v: String) -> El {
    let kit = th.kit;
    row()
        .gap(8.0)
        .w_full()
        .child(
            text(k.to_owned())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .w(72.0),
        )
        .child(
            text(v)
                .font(kit.ty.small)
                .color(kit.c.text_base)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
}

/// The inspector for a pressed ClickPipe chip: the pipe from the list, and `clickpipe get`.
pub fn inspector(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != KIND {
        return None;
    }
    let sh = s.map.shown.as_ref()?;
    let e = sh.graph.edge(&wb_lineage::EdgeId(id.clone()))?;
    let InfraEdgeKind::ClickPipe { pipe_id, state } = &e.kind else {
        return None;
    };
    let th = vcx.th;
    let target = super::target_of(s, &e.to)?;
    let wb_core::TargetId::CloudService { id: service, .. } = &target else {
        return None;
    };
    let name = e
        .label
        .as_deref()
        .and_then(|l| l.split(" · ").next())
        .unwrap_or(pipe_id)
        .to_owned();
    let source = sh
        .graph
        .node(&e.from)
        .map(|n| format!("{} · {}", n.label, n.detail))
        .unwrap_or_default();
    let body = col()
        .key("inspector/map/pipe")
        .gap(6.0)
        .w_full()
        .child(kv(th, "Kind", "ClickPipe".into()))
        .child(kv(th, "Source", source))
        .child(kv(th, "Into", lineage::target_name(s, &target)))
        .child(kv(th, "State", state.clone()))
        .child(kv(th, "Pipe id", pipe_id.clone()));
    Some(Inspector {
        title: name,
        body,
        commands: vec![format!(
            "clickhousectl cloud clickpipe get {service} {pipe_id} --json"
        )],
    })
}
