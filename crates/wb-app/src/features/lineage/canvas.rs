//! The lineage canvas (WB-035 "Canvas", after Rune's `examples/pinch_bench.rs` and
//! `examples/canvas_input.rs`): a clipped viewport (`lineage/canvas`) holding one world element
//! (`lineage/world`) under a `Live` camera, `live_offset` + `live_scale` about its top-left. Inside
//! it: the rank column headers, two `canvas(Shape)` layers (`lineage/edges`, then the lit edges on top
//! in `lineage/edges-lit`) and one pinned card per node.
//!
//! Wheel and trackpad scroll pan; ⌘/Ctrl + wheel and pinch zoom about the pointer (0.1–4); a drag on
//! the canvas pans. Those handlers set only the camera and say `tx.live_only()`, so a pan never
//! re-runs the view. Above [`CULL_ABOVE`] nodes, cards outside the viewport plus one viewport of
//! margin are not built; a pan past that margin commits instead so the view re-culls.
//!
//! Edges are cubic `rune::Path`s through the route's points (control points at a third of each
//! segment's horizontal span), stroked with `Shape::stroke_path`, with filled triangle arrowheads.
//! `Shape` strokes have no dash pattern, so dashed kinds (`Reads`, `Lookup`, `LoadsFrom`,
//! `DependsOn`) are emitted as 6 pt dashes. Rune shapes have no hit test: edges are picked from the
//! inspector's edge list (and WB-038's label chips).

use rune::{
    Color, Drag, El, LineCap, Live, MagnifyEvent, Path, Phase, Shape, Tx, WheelEvent, el, text,
};
use wb_lineage::{EdgeKind, Role};

use super::{LineageTab, Lit, Shown, cards};
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::{Theme, brand};

/// Above this many nodes, off-screen cards are not built.
pub const CULL_ABOVE: usize = 1500;
/// World margin around the layout, and the band above it for column headers.
pub const PAD: f32 = 32.0;
pub const HEADER: f32 = 28.0;
pub const ZOOM_MIN: f32 = 0.1;
pub const ZOOM_MAX: f32 = 4.0;
/// ⌘0 never zooms in further than this.
pub const FIT_MAX: f32 = 1.5;
/// The first show fits like ⌘0 while that zoom is at least this (the 21-node seed fits at ~0.47
/// in the 1280×800 window's 720 pt canvas, and must show whole).
pub const FIT_FLOOR: f32 = 0.4;
/// A first show too big to fit at [`FIT_FLOOR`] opens at this zoom (cards' names stay ~9 pt).
pub const FIT_MIN: f32 = 0.75;
const DASH: f32 = 6.0;
const DASH_GAP: f32 = 4.0;
const EDGE_W: f32 = 1.5;

/// The camera: a world point `p` draws at `p * zoom + pan` in the viewport.
pub struct Camera {
    pub pan: [f32; 2],
    pub zoom: f32,
    pub live_pan: Live<[f32; 2]>,
    pub live_zoom: Live<f32>,
    /// WB-038's edge labels: 1 at zoom 0.5 and above, else 0 (they fade; edges stay).
    pub labels: Live<f32>,
    /// `pan` when the current drag pressed.
    pub at_press: [f32; 2],
}

impl Default for Camera {
    fn default() -> Self {
        Camera {
            pan: [0.0, 0.0],
            zoom: 1.0,
            live_pan: Live::new([0.0, 0.0]),
            live_zoom: Live::new(1.0),
            labels: Live::new(1.0),
            at_press: [0.0, 0.0],
        }
    }
}

impl Camera {
    pub fn set(&mut self, pan: [f32; 2], zoom: f32) {
        self.zoom = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        self.pan = pan;
        self.live_pan.set(self.pan);
        self.live_zoom.set(self.zoom);
        self.labels
            .set(super::metrics_view::label_opacity(self.zoom));
    }

    /// Zoom by `k` about viewport point `q`, keeping the world point under it in place.
    pub fn zoom_about(&mut self, q: [f32; 2], k: f32) {
        let p = [
            (q[0] - self.pan[0]) / self.zoom,
            (q[1] - self.pan[1]) / self.zoom,
        ];
        let z = (self.zoom * k).clamp(ZOOM_MIN, ZOOM_MAX);
        self.set([q[0] - p[0] * z, q[1] - p[1] * z], z);
    }
}

/// The world rect the viewport shows.
pub fn visible(tab: &LineageTab) -> [f32; 4] {
    let [vw, vh] = tab.viewport.unwrap_or([1280.0, 800.0]);
    let z = tab.cam.zoom;
    [-tab.cam.pan[0] / z, -tab.cam.pan[1] / z, vw / z, vh / z]
}

/// The visible rect plus one viewport of margin on every side.
fn cull_rect(tab: &LineageTab) -> [f32; 4] {
    let [x, y, w, h] = visible(tab);
    [x - w, y - h, 3.0 * w, 3.0 * h]
}

fn contains(outer: [f32; 4], inner: [f32; 4]) -> bool {
    inner[0] >= outer[0]
        && inner[1] >= outer[1]
        && inner[0] + inner[2] <= outer[0] + outer[2]
        && inner[1] + inner[3] <= outer[1] + outer[3]
}

fn intersects(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

fn culls(tab: &LineageTab) -> bool {
    tab.shown
        .as_ref()
        .is_some_and(|sh| sh.graph.nodes.len() > CULL_ABOVE)
}

/// After a handler moved the camera: live-only, unless a culled graph panned past its margin.
fn moved(tab: &mut LineageTab, tx: &mut Tx) {
    tab.moved = true;
    if culls(tab) {
        let seen = visible(tab);
        if tab.cull.is_none_or(|c| !contains(c, seen)) {
            tab.cull = Some(cull_rect(tab));
            return;
        }
    }
    tx.live_only();
}

/// A camera change that commits anyway (fit, step zoom, centring): re-cull with it.
fn recull(tab: &mut LineageTab) {
    if culls(tab) {
        tab.cull = Some(cull_rect(tab));
    }
}

/// ⌘0: the world fits the viewport at 95%, zoom at most 1.5, centred.
pub fn fit(tab: &mut LineageTab) -> bool {
    let (Some([vw, vh]), Some(sh)) = (tab.viewport, tab.shown.as_ref()) else {
        tab.fit_pending = true;
        return false;
    };
    let [w, h] = sh.size;
    let z = (0.95 * vw / w.max(1.0))
        .min(0.95 * vh / h.max(1.0))
        .clamp(ZOOM_MIN, FIT_MAX);
    tab.cam.set([(vw - w * z) / 2.0, (vh - h * z) / 2.0], z);
    tab.fit_pending = false;
    tab.moved = false;
    recull(tab);
    true
}

/// First show (and a refresh before any pan): fit like ⌘0 whenever that keeps cards readable
/// (zoom at least [`FIT_FLOOR`]). A graph too big for that (FU-05) opens at [`FIT_MIN`] instead,
/// centred on its densest viewport's worth of cards ([`densest`]), so the first show is a
/// populated, readable region rather than ~4 pt cards or the world's empty corner.
pub fn fit_readable(tab: &mut LineageTab) -> bool {
    // Never below the chips' zoom (FU-19): a graph that fits at [`FIT_FLOOR`] but not at it
    // opens at it, panned, rather than shrunk to unreadable cards.
    let z = super::metrics_view::LABEL_ZOOM;
    let fallback = if fit_zoom(tab).is_some_and(|f| f >= FIT_FLOOR) {
        z
    } else {
        FIT_MIN
    };
    fit_readable_at(tab, z, fallback)
}

/// The zoom ⌘0 would fit the world at, when the viewport is known.
fn fit_zoom(tab: &LineageTab) -> Option<f32> {
    let ([vw, vh], sh) = (tab.viewport?, tab.shown.as_ref()?);
    let [w, h] = sh.size;
    Some(
        (0.95 * vw / w.max(1.0))
            .min(0.95 * vh / h.max(1.0))
            .min(FIT_MAX),
    )
}

/// [`fit_readable`] with its floor and fallback zoom: metrics on (`fit_whole`) fits the whole graph
/// down to the chips' zoom ([`super::metrics_view::LABEL_ZOOM`]), else (a graph too big for even
/// that) opens at that zoom on the densest region (FU-10).
pub fn fit_readable_at(tab: &mut LineageTab, floor: f32, fallback: f32) -> bool {
    let (Some([vw, vh]), Some(sh)) = (tab.viewport, tab.shown.as_ref()) else {
        tab.fit_pending = true;
        return false;
    };
    let [w, h] = sh.size;
    let z_fit = (0.95 * vw / w.max(1.0))
        .min(0.95 * vh / h.max(1.0))
        .min(FIT_MAX);
    if z_fit >= floor {
        return fit(tab);
    }
    let z = fallback;
    let centres: Vec<[f32; 2]> = sh
        .layout
        .nodes
        .iter()
        .map(|b| {
            [
                sh.offset[0] + b.rect[0] + b.rect[2] / 2.0,
                sh.offset[1] + b.rect[1] + b.rect[3] / 2.0,
            ]
        })
        .collect();
    let p = densest(&centres, [vw / z, vh / z]).unwrap_or([w / 2.0, h / 2.0]);
    // Centre `p`, but never past the world's edge on an axis the world overflows.
    let axis = |view: f32, world: f32, p: f32| {
        if world * z <= view {
            (view - world * z) / 2.0
        } else {
            (view / 2.0 - p * z).clamp(view - world * z, 0.0)
        }
    };
    tab.cam.set([axis(vw, w, p[0]), axis(vh, h, p[1])], z);
    tab.fit_pending = false;
    tab.moved = false;
    recull(tab);
    true
}

/// The centroid of the most card centres one `win`-sized window (centred on a card) holds; ties
/// go to the leftmost, then topmost, window, so the sources' side wins.
fn densest(centres: &[[f32; 2]], win: [f32; 2]) -> Option<[f32; 2]> {
    let (hw, hh) = (win[0] / 2.0, win[1] / 2.0);
    let inside = |c: [f32; 2], q: [f32; 2]| (q[0] - c[0]).abs() <= hw && (q[1] - c[1]).abs() <= hh;
    let mut best: Option<(usize, [f32; 2])> = None;
    for &c in centres {
        let n = centres.iter().filter(|&&q| inside(c, q)).count();
        let better = match best {
            None => true,
            Some((bn, b)) => n > bn || (n == bn && (c[0], c[1]) < (b[0], b[1])),
        };
        if better {
            best = Some((n, c));
        }
    }
    let (n, c) = best?;
    let sum = centres
        .iter()
        .filter(|&&q| inside(c, q))
        .fold([0.0, 0.0], |a, q| [a[0] + q[0], a[1] + q[1]]);
    Some([sum[0] / n as f32, sum[1] / n as f32])
}

pub fn fit_if_pending(tab: &mut LineageTab) {
    if tab.fit_pending {
        if tab.fit_whole {
            let z = super::metrics_view::LABEL_ZOOM;
            fit_readable_at(tab, z, z);
        } else {
            fit_readable(tab);
        }
    }
}

/// ⌘= / ⌘-: zoom by `k` about the viewport's centre.
pub fn step_zoom(s: &mut AppState, id: TabId, k: f32) -> bool {
    let Some(tab) = s.lineage.tabs.get_mut(&id) else {
        return false;
    };
    let [vw, vh] = tab.viewport.unwrap_or([1280.0, 800.0]);
    tab.cam.zoom_about([vw / 2.0, vh / 2.0], k);
    tab.moved = true;
    recull(tab);
    true
}

/// Centre world point `p` in the viewport at the current zoom.
pub fn centre_on(tab: &mut LineageTab, p: [f32; 2]) {
    let [vw, vh] = tab.viewport.unwrap_or([1280.0, 800.0]);
    let z = tab.cam.zoom;
    tab.cam.set([vw / 2.0 - p[0] * z, vh / 2.0 - p[1] * z], z);
    tab.moved = true;
    recull(tab);
}

/// A node's world rect.
pub fn world_rect(sh: &Shown, rect: [f32; 4]) -> [f32; 4] {
    [
        rect[0] + sh.offset[0],
        rect[1] + sh.offset[1],
        rect[2],
        rect[3],
    ]
}

/// Which colour group an edge kind draws in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Flow,
    Ingest,
    Reference,
}

fn group(kind: EdgeKind) -> Group {
    match kind {
        EdgeKind::Consumes | EdgeKind::Ingests | EdgeKind::Replicates => Group::Ingest,
        EdgeKind::Reads
        | EdgeKind::Lookup
        | EdgeKind::LoadsFrom
        | EdgeKind::DependsOn
        | EdgeKind::InnerStorage => Group::Reference,
        EdgeKind::Triggers
        | EdgeKind::WritesTo
        | EdgeKind::Flushes
        | EdgeKind::Routes
        | EdgeKind::Unions => Group::Flow,
    }
}

pub fn dashed(kind: EdgeKind) -> bool {
    matches!(
        kind,
        EdgeKind::Reads | EdgeKind::Lookup | EdgeKind::LoadsFrom | EdgeKind::DependsOn
    )
}

fn color(th: &Theme, kind: EdgeKind, dim: bool) -> Color {
    let k = th.kit;
    if dim {
        return k.c.border_base;
    }
    match group(kind) {
        Group::Flow => k.c.text_muted,
        // The external sources' blue: yellow is the primary action's, not a kind (FU-05).
        Group::Ingest => brand::BLUE_400,
        Group::Reference => k.c.text_faint,
    }
}

/// The cubic through `pts`: each segment's control points sit a third of its horizontal span in.
fn controls(a: [f32; 2], b: [f32; 2]) -> ([f32; 2], [f32; 2]) {
    let dx = (b[0] - a[0]) / 3.0;
    ([a[0] + dx, a[1]], [b[0] - dx, b[1]])
}

fn bezier(a: [f32; 2], c1: [f32; 2], c2: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    let u = 1.0 - t;
    let (b0, b1, b2, b3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    [
        b0 * a[0] + b1 * c1[0] + b2 * c2[0] + b3 * b[0],
        b0 * a[1] + b1 * c1[1] + b2 * c2[1] + b3 * b[1],
    ]
}

/// The route flattened (for dashes), 16 samples per segment.
fn flatten(pts: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut out = vec![pts[0]];
    for w in pts.windows(2) {
        let (c1, c2) = controls(w[0], w[1]);
        out.extend((1..=16).map(|i| bezier(w[0], c1, c2, w[1], i as f32 / 16.0)));
    }
    out
}

/// `DASH`-long pieces of the polyline, `DASH_GAP` apart.
fn dashes(line: &[[f32; 2]]) -> Vec<Vec<[f32; 2]>> {
    let mut out = Vec::new();
    let mut cur: Vec<[f32; 2]> = Vec::new();
    let (mut on, mut left) = (true, DASH);
    for w in line.windows(2) {
        let (mut a, b) = (w[0], w[1]);
        let mut d = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        while d > 0.0 {
            let step = d.min(left);
            let t = step / d;
            let p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            if on {
                if cur.is_empty() {
                    cur.push(a);
                }
                cur.push(p);
            }
            left -= step;
            d -= step;
            a = p;
            if left <= 0.0 {
                if on && cur.len() >= 2 {
                    out.push(std::mem::take(&mut cur));
                }
                cur.clear();
                on = !on;
                left = if on { DASH } else { DASH_GAP };
            }
        }
    }
    if on && cur.len() >= 2 {
        out.push(cur);
    }
    out
}

/// One edge into `shape`: the curve (or its dashes) and the arrowhead at the target.
fn edge_into(shape: Shape, pts: &[[f32; 2]], kind: EdgeKind, c: Color, w: f32) -> Shape {
    if pts.len() < 2 {
        return shape;
    }
    let mut shape = if dashed(kind) {
        dashes(&flatten(pts))
            .into_iter()
            .fold(shape, |s, d| s.stroke_with(d, false, w, LineCap::Butt, c))
    } else {
        let mut path = Path::new().move_to(pts[0]);
        for w in pts.windows(2) {
            let (c1, c2) = controls(w[0], w[1]);
            path = path.cubic_to(c1, c2, w[1]);
        }
        shape.stroke_path(&path, w, LineCap::Round, c)
    };
    let tip = pts[pts.len() - 1];
    let prev = pts[pts.len() - 2];
    let dir = if tip[0] >= prev[0] { 1.0 } else { -1.0 };
    shape = shape.fill(
        vec![
            tip,
            [tip[0] - 8.0 * dir, tip[1] - 4.0],
            [tip[0] - 8.0 * dir, tip[1] + 4.0],
        ],
        c,
    );
    shape
}

/// The two edge layers: everything not lit (dimmed while something is lit), then the lit edges.
/// With WB-038's metrics on, widths follow the rate and edges with errors draw in danger.
pub fn edge_shapes(
    sh: &Shown,
    lit: Option<&Lit>,
    ov: Option<&wb_lineage::Overlay>,
    th: &Theme,
) -> (Shape, Shape) {
    let mut base = Shape::new();
    let mut top = Shape::new();
    let off = sh.offset;
    for (e, route) in sh.graph.edges.iter().zip(&sh.layout.edges) {
        let pts: Vec<[f32; 2]> = route
            .points
            .iter()
            .map(|p| [p[0] + off[0], p[1] + off[1]])
            .collect();
        let (w, bad) = super::metrics_view::edge_style(ov, &e.id).unwrap_or((EDGE_W, false));
        let c = |dim: bool| {
            if bad && !dim {
                th.kit.c.danger.fg
            } else {
                color(th, e.kind, dim)
            }
        };
        match lit {
            Some(l) if l.edges.contains(&e.id) => top = edge_into(top, &pts, e.kind, c(false), w),
            Some(_) => base = edge_into(base, &pts, e.kind, c(true), w),
            None => base = edge_into(base, &pts, e.kind, c(false), w),
        }
    }
    (base, top)
}

fn role_title(r: Role) -> &'static str {
    match r {
        Role::Source => "SOURCES",
        Role::Landing => "LANDING",
        Role::Transform => "TRANSFORMS",
        Role::Target => "TARGETS",
        Role::Serving => "SERVING",
    }
}

/// Each column's role (FU-19): the first column takes its earliest role (SOURCES when it holds
/// a source); each later one moves at least one stage on from the column before it (a Kafka
/// engine table fed by a broker reads LANDING, not a second SOURCES), or, once SERVING is passed,
/// takes the role most of its nodes share. `None` for an empty rank.
fn rank_roles(sh: &Shown) -> Vec<Option<Role>> {
    const ORDER: [Role; 5] = [
        Role::Source,
        Role::Landing,
        Role::Transform,
        Role::Target,
        Role::Serving,
    ];
    let mut counts: Vec<std::collections::BTreeMap<Role, usize>> =
        vec![Default::default(); sh.layout.ranks.len()];
    for (node, b) in sh.graph.nodes.iter().zip(&sh.layout.nodes) {
        if let Some(c) = counts.get_mut(b.rank) {
            *c.entry(node.role).or_default() += 1;
        }
    }
    let next = |r: Role| {
        ORDER
            .iter()
            .position(|o| *o == r)
            .and_then(|i| ORDER.get(i + 1))
            .copied()
    };
    let mut prev: Option<Role> = None;
    counts
        .into_iter()
        .map(|c| {
            let earliest = c.keys().next().copied()?;
            let majority = c
                .iter()
                .max_by(|(ra, na), (rb, nb)| na.cmp(nb).then(rb.cmp(ra)))
                .map(|(r, _)| *r)?;
            let role = match prev {
                None => earliest,
                Some(p) => match next(p) {
                    Some(n) => majority.max(n),
                    None => majority,
                },
            };
            prev = Some(role);
            Some(role)
        })
        .collect()
}

/// One header per layout column (FU-19), labelled from the column's role and deduplicated: the
/// second TARGETS column reads "TARGETS 2". An empty column gets an empty label.
pub fn header_labels(roles: &[Option<Role>]) -> Vec<String> {
    let mut seen: std::collections::BTreeMap<Role, usize> = Default::default();
    roles
        .iter()
        .map(|r| match r {
            Some(r) => {
                let n = seen.entry(*r).or_default();
                *n += 1;
                match *n {
                    1 => role_title(*r).to_owned(),
                    n => format!("{} {n}", role_title(*r)),
                }
            }
            None => String::new(),
        })
        .collect()
}

/// The column headers along the world's top: one per layout column, over its rank band.
fn headers(sh: &Shown, th: &Theme) -> El {
    let k = th.kit;
    let mut row = el()
        .key("lineage/headers")
        .pin(Some(0.0), Some(0.0), None, None)
        .size(sh.size[0], HEADER + PAD / 2.0);
    for (i, label) in header_labels(&rank_roles(sh)).into_iter().enumerate() {
        let Some(band) = sh.layout.ranks.get(i) else {
            continue;
        };
        if label.is_empty() {
            continue;
        }
        row = row.child(
            text(label)
                .key(format!("lineage/header/{i}"))
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_faint)
                .pin(Some(band.x + sh.offset[0]), Some(PAD / 2.0), None, None),
        );
    }
    row
}

/// The viewport and its world.
pub fn view(s: &AppState, id: TabId, tab: &LineageTab, sh: &Shown, th: &Theme) -> El {
    let k = th.kit;
    let area = culls(tab).then(|| tab.cull.unwrap_or_else(|| cull_rect(tab)));
    let ov = super::metrics::shown_overlay(s, id);
    let (base, top) = edge_shapes(sh, tab.lit.as_deref(), ov.as_deref(), th);
    let [w, h] = sh.size;
    let layer = |shape: Shape, key: &'static str| {
        rune::canvas(shape)
            .key(key)
            .pin(Some(0.0), Some(0.0), None, None)
            .size(w, h)
            .a11y_hidden()
            .inert()
    };
    let mut world = el()
        .key("lineage/world")
        .role("group")
        .label("Lineage graph")
        .pin(Some(0.0), Some(0.0), None, None)
        .size(w, h)
        .origin(0.0, 0.0)
        .live_offset(&tab.cam.live_pan)
        .live_scale(&tab.cam.live_zoom)
        .child(headers(sh, th))
        .child(layer(base, "lineage/edges"))
        .child(layer(top, "lineage/edges-lit"));
    for (node, b) in sh.graph.nodes.iter().zip(&sh.layout.nodes) {
        let r = world_rect(sh, b.rect);
        if area.is_some_and(|a| !intersects(a, r)) {
            continue;
        }
        world = world.child(cards::card(s, id, tab, sh, node, r, th));
    }
    world = world.children(super::metrics_view::labels(s, id, tab, sh, th));
    el().key("lineage/canvas")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_soft(0.0)
        .fill(k.c.bg_deep)
        .child(world)
        .on_wheel(move |s: &mut AppState, e: WheelEvent, tx: &mut Tx| {
            let Some(tab) = s.lineage.tabs.get_mut(&id) else {
                return false;
            };
            if e.mods.cmd || e.mods.ctrl {
                tab.cam.zoom_about([e.x, e.y], (-e.dy * 0.01).exp());
            } else {
                let (pan, z) = (tab.cam.pan, tab.cam.zoom);
                tab.cam.set([pan[0] + e.dx, pan[1] + e.dy], z);
            }
            moved(tab, tx);
            true
        })
        .on_magnify(move |s: &mut AppState, e: MagnifyEvent, tx: &mut Tx| {
            let Some(tab) = s.lineage.tabs.get_mut(&id) else {
                return false;
            };
            tab.cam.zoom_about([e.x, e.y], 1.0 + e.delta);
            moved(tab, tx);
            true
        })
        .on_drag(move |s: &mut AppState, d: &mut Drag, tx: &mut Tx| {
            let Some(tab) = s.lineage.tabs.get_mut(&id) else {
                return;
            };
            if d.phase == Phase::Down {
                tab.cam.at_press = tab.cam.pan;
            }
            let pan = if d.cancelled() {
                tab.cam.at_press
            } else {
                [tab.cam.at_press[0] + d.dx, tab.cam.at_press[1] + d.dy]
            };
            let z = tab.cam.zoom;
            tab.cam.set(pan, z);
            moved(tab, tx);
        })
        .on_layout_tx(move |s: &mut AppState, r: [f32; 4], tx: &mut Tx| {
            let Some(tab) = s.lineage.tabs.get_mut(&id) else {
                return;
            };
            let vp = [r[2], r[3]];
            if tab.viewport == Some(vp) && !tab.fit_pending {
                tx.live_only();
                return;
            }
            tab.viewport = Some(vp);
            fit_if_pending(tab);
            recull(tab);
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashes_are_six_points_with_gaps() {
        let d = dashes(&[[0.0, 0.0], [30.0, 0.0]]);
        // 0–6, 10–16, 20–26, then 30 is mid-gap.
        assert_eq!(d.len(), 3);
        let len = |p: &Vec<[f32; 2]>| p.last().map_or(0.0, |l| l[0]) - p[0][0];
        assert!(d.iter().all(|p| (len(p) - DASH).abs() < 1e-3), "{d:?}");
        assert!((d[1][0][0] - 10.0).abs() < 1e-3);
    }

    #[test]
    fn every_column_gets_one_header_and_repeated_roles_are_numbered() {
        use Role::*;
        let roles = [
            Some(Source),
            Some(Landing),
            Some(Target),
            Some(Target),
            None,
        ];
        assert_eq!(
            header_labels(&roles),
            ["SOURCES", "LANDING", "TARGETS", "TARGETS 2", ""]
        );
    }

    #[test]
    fn densest_centres_on_the_most_populated_window() {
        // A lone card far left, a cluster of three on the right: the cluster wins.
        let c = [[0.0, 0.0], [500.0, 0.0], [510.0, 20.0], [520.0, 40.0]];
        let p = densest(&c, [100.0, 100.0]);
        assert!(
            p.is_some_and(|p| (p[0] - 510.0).abs() < 1e-3 && (p[1] - 20.0).abs() < 1e-3),
            "{p:?}"
        );
        // Equal counts: the leftmost window.
        assert_eq!(
            densest(&[[300.0, 0.0], [0.0, 0.0]], [10.0, 10.0]),
            Some([0.0, 0.0])
        );
        assert_eq!(densest(&[], [10.0, 10.0]), None);
    }

    #[test]
    fn zoom_about_keeps_the_point_under_the_pointer() {
        let mut c = Camera::default();
        c.set([40.0, -10.0], 1.0);
        let q = [300.0, 200.0];
        let before = [(q[0] - c.pan[0]) / c.zoom, (q[1] - c.pan[1]) / c.zoom];
        c.zoom_about(q, 2.0);
        let after = [(q[0] - c.pan[0]) / c.zoom, (q[1] - c.pan[1]) / c.zoom];
        assert!((before[0] - after[0]).abs() < 1e-3 && (before[1] - after[1]).abs() < 1e-3);
        c.zoom_about(q, 1000.0);
        assert_eq!(c.zoom, ZOOM_MAX);
        c.zoom_about(q, 0.0);
        assert_eq!(c.zoom, ZOOM_MIN);
    }
}
