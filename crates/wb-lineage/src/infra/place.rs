//! The map's layout (WB-036 "Layout"): three columns. Column 1 holds external sources, column 2
//! the targets in three horizontal lane bands (Local, Cloud, Remote, top to bottom, each with a
//! header and at least [`LANE_MIN`] tall; inside a band by env tag — prod, staging, test, dev,
//! other, none — then name), column 3 the client groups. Sources and clients sit at the median y
//! of the targets they connect to (ties by id), packed without overlap. Target-to-target edges
//! (Distributed, `remote()`, compare pairs, Postgres engines) are arcs bowing right of column 2.
//! Pure and deterministic, in WB-035's [`Layout`] types: `nodes` and `edges` follow the graph's
//! (id) order, `ranks` are the three columns.

use std::collections::BTreeMap;

use super::{InfraGraph, InfraNode, InfraNodeKind, Lane};
use crate::layout::{EdgeRoute, Layout, LayoutOptions, NodeBox, RankBand};
use crate::model::NodeId;

/// A lane band's header strip.
pub const LANE_HEADER: f32 = 28.0;
/// The least band height (an empty band holds its hint).
pub const LANE_MIN: f32 = 64.0;
/// Space inside a band below its header and above its bottom edge.
pub const LANE_PAD: f32 = 12.0;
/// Space between bands.
pub const LANE_GAP: f32 = 16.0;
/// How far a band reaches past its cards on either side.
pub const LANE_INSET: f32 = 12.0;
/// The least width of the target column (so an empty map still has bands to read).
pub const TARGET_MIN_W: f32 = 240.0;
/// The first arc's bow past column 2, and the step between stacked arcs.
pub const ARC_BOW: f32 = 28.0;
pub const ARC_STEP: f32 = 14.0;
/// Points sampled along an arc.
const ARC_SAMPLES: usize = 12;

/// One lane band: `rect` is `[x, y, w, h]` around its header and cards.
#[derive(Clone, Debug, PartialEq)]
pub struct LaneBand {
    pub lane: Lane,
    pub rect: [f32; 4],
    /// No target sits in it: it shows the "No remotes — Register one" hint.
    pub empty: bool,
}

/// [`layout`] plus the lane bands.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapLayout {
    pub layout: Layout,
    pub lanes: Vec<LaneBand>,
}

/// The map laid out (WB-035's types).
pub fn layout(
    g: &InfraGraph,
    size_of: &dyn Fn(&InfraNode) -> [f32; 2],
    opts: &LayoutOptions,
) -> Layout {
    layout_full(g, size_of, opts).layout
}

fn column(n: &InfraNode) -> usize {
    match n.kind {
        InfraNodeKind::Source { .. } => 0,
        InfraNodeKind::Target(_) | InfraNodeKind::UnknownHost => 1,
        InfraNodeKind::Clients => 2,
    }
}

fn lane_of(n: &InfraNode) -> Lane {
    match n.kind {
        InfraNodeKind::Target(l) => l,
        _ => Lane::Remote,
    }
}

/// The sort rank of an env tag inside a band.
pub fn env_rank(env: Option<&str>) -> u8 {
    match env {
        Some("prod") => 0,
        Some("staging") => 1,
        Some("test") => 2,
        Some("dev") => 3,
        Some(_) => 4,
        None => 5,
    }
}

/// The map laid out, with its lane bands. A target node's `detail` is its env tag.
pub fn layout_full(
    g: &InfraGraph,
    size_of: &dyn Fn(&InfraNode) -> [f32; 2],
    opts: &LayoutOptions,
) -> MapLayout {
    let sizes: Vec<[f32; 2]> = g.nodes.iter().map(size_of).collect();
    let index: BTreeMap<&NodeId, usize> = g
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (&n.id, i))
        .collect();
    let mut cols: [Vec<usize>; 3] = Default::default();
    for (i, n) in g.nodes.iter().enumerate() {
        cols[column(n)].push(i);
    }
    let width = |c: &[usize], min: f32| c.iter().map(|&i| sizes[i][0]).fold(min, f32::max);
    let gap = opts.rank_gap * 2.0;
    let w1 = width(&cols[0], 0.0);
    let w2 = width(&cols[1], TARGET_MIN_W);
    let w3 = width(&cols[2], 0.0);
    let x1 = 0.0;
    let x2 = if cols[0].is_empty() { 0.0 } else { w1 + gap };
    let x3 = x2 + w2 + gap;
    let mut rects: Vec<[f32; 4]> = vec![[0.0; 4]; g.nodes.len()];
    let mut order: Vec<usize> = vec![0; g.nodes.len()];

    // Column 2: the bands.
    let mut lanes = Vec::new();
    let mut y = 0.0;
    for lane in Lane::ALL {
        let mut members: Vec<usize> = cols[1]
            .iter()
            .copied()
            .filter(|&i| lane_of(&g.nodes[i]) == lane)
            .collect();
        members.sort_by(|&a, &b| {
            let (na, nb) = (&g.nodes[a], &g.nodes[b]);
            let key = |n: &InfraNode| {
                (
                    n.kind == InfraNodeKind::UnknownHost,
                    env_rank(Some(n.detail.as_str()).filter(|d| !d.is_empty())),
                    n.label.to_lowercase(),
                )
            };
            key(na).cmp(&key(nb)).then(na.id.cmp(&nb.id))
        });
        let mut cy = y + LANE_HEADER + LANE_PAD;
        for (k, &i) in members.iter().enumerate() {
            rects[i] = [x2, cy, sizes[i][0], sizes[i][1]];
            order[i] = k;
            cy += sizes[i][1] + opts.node_gap;
        }
        let content = if members.is_empty() {
            0.0
        } else {
            cy - opts.node_gap - (y + LANE_HEADER + LANE_PAD)
        };
        let h = (LANE_HEADER + LANE_PAD + content + LANE_PAD).max(LANE_MIN);
        lanes.push(LaneBand {
            lane,
            rect: [x2 - LANE_INSET, y, w2 + 2.0 * LANE_INSET, h],
            empty: !members
                .iter()
                .any(|&i| matches!(g.nodes[i].kind, InfraNodeKind::Target(_))),
        });
        y += h + LANE_GAP;
    }

    // Columns 1 and 3: at the median y of the targets each connects to.
    let centre_y = |r: [f32; 4]| r[1] + r[3] / 2.0;
    for (c, x) in [(0usize, x1), (2usize, x3)] {
        let mut want: Vec<(f32, usize)> = cols[c]
            .iter()
            .map(|&i| {
                let id = &g.nodes[i].id;
                let mut ys: Vec<f32> = g
                    .edges
                    .iter()
                    .filter_map(|e| {
                        let other = if &e.from == id {
                            &e.to
                        } else if &e.to == id {
                            &e.from
                        } else {
                            return None;
                        };
                        let j = *index.get(other)?;
                        (column(&g.nodes[j]) == 1).then(|| centre_y(rects[j]))
                    })
                    .collect();
                ys.sort_by(f32::total_cmp);
                let m = match ys.len() {
                    0 => f32::MAX,
                    n if n % 2 == 1 => ys[n / 2],
                    n => (ys[n / 2 - 1] + ys[n / 2]) / 2.0,
                };
                (m, i)
            })
            .collect();
        want.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then(g.nodes[a.1].id.cmp(&g.nodes[b.1].id))
        });
        let mut cursor = 0.0f32;
        for (k, (m, i)) in want.into_iter().enumerate() {
            let h = sizes[i][1];
            let top = if m == f32::MAX {
                cursor
            } else {
                (m - h / 2.0).max(cursor)
            };
            rects[i] = [x, top, sizes[i][0], h];
            order[i] = k;
            cursor = top + h + opts.node_gap;
        }
    }

    // Routes.
    let right_mid = |r: [f32; 4]| [r[0] + r[2], r[1] + r[3] / 2.0];
    let left_mid = |r: [f32; 4]| [r[0], r[1] + r[3] / 2.0];
    let column_right = x2 + w2;
    let mut arcs = 0usize;
    let mut edges = Vec::with_capacity(g.edges.len());
    for e in &g.edges {
        let (Some(&a), Some(&b)) = (index.get(&e.from), index.get(&e.to)) else {
            continue;
        };
        let (ca, cb) = (column(&g.nodes[a]), column(&g.nodes[b]));
        let (points, label_at) = if ca == 1 && cb == 1 {
            let bow = ARC_BOW + ARC_STEP * (arcs % 6) as f32;
            arcs += 1;
            arc(right_mid(rects[a]), right_mid(rects[b]), column_right, bow)
        } else {
            let (p, q) = if ca <= cb {
                (right_mid(rects[a]), left_mid(rects[b]))
            } else {
                (left_mid(rects[a]), right_mid(rects[b]))
            };
            (vec![p, q], [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0])
        };
        edges.push(EdgeRoute {
            id: e.id.clone(),
            points,
            reversed: false,
            label_at,
        });
    }

    spread_labels(&mut edges);

    let nodes: Vec<NodeBox> = g
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| NodeBox {
            id: n.id.clone(),
            rect: rects[i],
            rank: column(n),
            order: order[i],
        })
        .collect();
    let mut lo = [f32::MAX, f32::MAX];
    let mut hi = [f32::MIN, f32::MIN];
    let mut take = |p: [f32; 2]| {
        lo = [lo[0].min(p[0]), lo[1].min(p[1])];
        hi = [hi[0].max(p[0]), hi[1].max(p[1])];
    };
    for r in rects.iter().chain(lanes.iter().map(|l| &l.rect)) {
        take([r[0], r[1]]);
        take([r[0] + r[2], r[1] + r[3]]);
    }
    for e in &edges {
        e.points.iter().for_each(|&p| take(p));
        take([e.label_at[0] + 60.0, e.label_at[1]]);
    }
    let bounds = if lo[0] == f32::MAX {
        [0.0; 4]
    } else {
        [lo[0], lo[1], hi[0] - lo[0], hi[1] - lo[1]]
    };
    let ranks = vec![
        RankBand {
            x: x1,
            w: w1,
            role: None,
        },
        RankBand {
            x: x2,
            w: w2,
            role: None,
        },
        RankBand {
            x: x3,
            w: w3,
            role: None,
        },
    ];
    MapLayout {
        layout: Layout {
            nodes,
            edges,
            ranks,
            bounds,
            crossings: 0,
        },
        lanes,
    }
}

/// A label chip's assumed box, for keeping chips apart.
pub const LABEL_BOX: [f32; 2] = [140.0, 22.0];

/// Moves each label down past any earlier one it would overlap (edge order), so two edges
/// between the same targets keep readable chips.
fn spread_labels(edges: &mut [EdgeRoute]) {
    let [w, h] = LABEL_BOX;
    let mut placed: Vec<[f32; 2]> = Vec::new();
    for e in edges.iter_mut() {
        let mut p = e.label_at;
        while placed
            .iter()
            .any(|q| (q[0] - p[0]).abs() < w && (q[1] - p[1]).abs() < h)
        {
            p[1] += h + 2.0;
        }
        e.label_at = p;
        placed.push(p);
    }
}

/// From `a` right, around a half-ellipse `bow` past `right`, into `b` from the right.
fn arc(a: [f32; 2], b: [f32; 2], right: f32, bow: f32) -> (Vec<[f32; 2]>, [f32; 2]) {
    let mut pts = vec![a];
    let mut push = |p: [f32; 2]| {
        if pts
            .last()
            .is_none_or(|l| (l[0] - p[0]).abs() + (l[1] - p[1]).abs() > 0.01)
        {
            pts.push(p);
        }
    };
    push([right, a[1]]);
    let (cy, ry) = ((a[1] + b[1]) / 2.0, (b[1] - a[1]) / 2.0);
    for k in 1..ARC_SAMPLES {
        let t = std::f32::consts::PI * (k as f32 / ARC_SAMPLES as f32 - 0.5);
        push([right + bow * t.cos(), cy + ry * t.sin()]);
    }
    push([right, b[1]]);
    push(b);
    (pts, [right + bow, cy])
}
