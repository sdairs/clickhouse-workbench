//! Layered left-to-right layout for a lineage [`Graph`] (WB-035, D-07). Pure and deterministic:
//! the same graph and sizes give an equal [`Layout`].
//!
//! 1. Weakly connected components, largest first (then smallest node id), stacked vertically.
//! 2. Cycles are broken for ranking only: a DFS from in-degree-0 nodes in id order, then from any
//!    unvisited node in id order; its back edges are reversed (`EdgeRoute::reversed`) and still
//!    drawn in their real direction.
//! 3. Ranks: longest path from the sources. A node with no predecessors that is not a source kind
//!    (`Endpoint`, `TableFunction`, `ExternalDatabase`, `ClickPipe`) moves right to sit just before
//!    its nearest successor, so a lookup table lands next to its dictionary, not in SOURCES.
//! 4. Edges spanning more than one rank get dummy vertices.
//! 5. Order within ranks: DFS discovery order, then `sweeps` alternating down/up median sweeps
//!    (ties by previous position, then id), keeping the order with the fewest crossings.
//! 6. Coordinates: x by cumulative rank width plus `rank_gap`; y packed with `node_gap`, then four
//!    priority passes moving each vertex toward the median y of its neighbours without breaking
//!    the order or overlapping. Dummies have the highest priority, so long edges straighten.
//! 7. Routes: source right-middle → dummy centres → target left-middle (a reversed edge leaves its
//!    source's left side and enters its target's right side); `label_at` is the midpoint of the
//!    longest segment.
//!
//! Every step is linear or `n log n` in vertices plus edge segments, except the priority push,
//! which stops at the first vertex that needs no push.

use std::collections::BTreeMap;

use crate::model::{EdgeId, Graph, Node, NodeId, NodeKind, Role};

/// Layout spacing and effort.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutOptions {
    /// Horizontal space between rank columns.
    pub rank_gap: f32,
    /// Vertical space between nodes in a rank.
    pub node_gap: f32,
    /// Vertical space between stacked components.
    pub component_gap: f32,
    /// Median sweeps when ordering ranks.
    pub sweeps: usize,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        LayoutOptions {
            rank_gap: 96.0,
            node_gap: 20.0,
            component_gap: 64.0,
            sweeps: 8,
        }
    }
}

/// Where one node sits.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeBox {
    pub id: NodeId,
    /// `[x, y, w, h]` in layout points.
    pub rect: [f32; 4],
    pub rank: usize,
    /// Position among the real nodes of its rank in its component, top to bottom.
    pub order: usize,
}

/// How one edge is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct EdgeRoute {
    pub id: EdgeId,
    /// From the real source to the real target.
    pub points: Vec<[f32; 2]>,
    /// Reversed for ranking (a cycle's back edge): it runs right to left.
    pub reversed: bool,
    /// Where a label chip goes: the midpoint of the longest segment.
    pub label_at: [f32; 2],
}

/// One rank column.
#[derive(Clone, Debug, PartialEq)]
pub struct RankBand {
    pub x: f32,
    pub w: f32,
    /// The role shared by at least 60% of the rank's nodes: its column header.
    pub role: Option<Role>,
}

/// A laid-out graph. `nodes` and `edges` follow the graph's order (by id).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub nodes: Vec<NodeBox>,
    pub edges: Vec<EdgeRoute>,
    pub ranks: Vec<RankBand>,
    /// `[x, y, w, h]` around every node and route.
    pub bounds: [f32; 4],
    /// Edge crossings between adjacent ranks in the kept order.
    pub crossings: usize,
}

impl Layout {
    pub fn node(&self, id: &NodeId) -> Option<&NodeBox> {
        self.nodes
            .binary_search_by(|b| b.id.cmp(id))
            .ok()
            .and_then(|i| self.nodes.get(i))
            .or_else(|| self.nodes.iter().find(|b| &b.id == id))
    }

    /// The node whose rect holds `p`.
    pub fn hit(&self, p: [f32; 2]) -> Option<&NodeId> {
        self.nodes
            .iter()
            .find(|b| {
                let [x, y, w, h] = b.rect;
                p[0] >= x && p[0] <= x + w && p[1] >= y && p[1] <= y + h
            })
            .map(|b| &b.id)
    }

    pub fn edge(&self, id: &EdgeId) -> Option<&EdgeRoute> {
        self.edges
            .binary_search_by(|e| e.id.cmp(id))
            .ok()
            .and_then(|i| self.edges.get(i))
            .or_else(|| self.edges.iter().find(|e| &e.id == id))
    }
}

fn is_source_kind(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Endpoint
            | NodeKind::TableFunction
            | NodeKind::ExternalDatabase
            | NodeKind::ClickPipe
    )
}

/// One vertex of the layered graph: a real node (`v < n`) or a dummy.
struct Vertex {
    rank: usize,
    comp: usize,
    /// Initial-order key: DFS discovery of the node (or of a dummy's source), then a sequence.
    key: (usize, usize),
    w: f32,
    h: f32,
    up: Vec<usize>,
    down: Vec<usize>,
}

pub fn layout(g: &Graph, size_of: &dyn Fn(&Node) -> [f32; 2], opts: &LayoutOptions) -> Layout {
    let n = g.nodes.len();
    if n == 0 {
        return Layout {
            edges: g
                .edges
                .iter()
                .map(|e| EdgeRoute {
                    id: e.id.clone(),
                    points: Vec::new(),
                    reversed: false,
                    label_at: [0.0, 0.0],
                })
                .collect(),
            ..Layout::default()
        };
    }
    let index: BTreeMap<&NodeId, usize> = g
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (&n.id, i))
        .collect();
    // (from, to) per graph edge; `None` for an edge whose ends are not nodes.
    let ends: Vec<Option<(usize, usize)>> = g
        .edges
        .iter()
        .map(|e| Some((*index.get(&e.from)?, *index.get(&e.to)?)))
        .collect();

    // 2. Break cycles.
    let mut out: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for (e, end) in ends.iter().enumerate() {
        if let Some((u, v)) = *end
            && u != v
        {
            out[u].push((v, e));
            indeg[v] += 1;
        }
    }
    let mut reversed = vec![false; g.edges.len()];
    let mut disc = vec![usize::MAX; n];
    let mut state = vec![0u8; n];
    let mut next_disc = 0usize;
    let roots = (0..n).filter(|&u| indeg[u] == 0).chain(0..n);
    for root in roots {
        if state[root] != 0 {
            continue;
        }
        state[root] = 1;
        disc[root] = next_disc;
        next_disc += 1;
        let mut stack = vec![(root, 0usize)];
        while let Some(top) = stack.last_mut() {
            let (u, i) = *top;
            if let Some(&(v, e)) = out[u].get(i) {
                top.1 += 1;
                match state[v] {
                    0 => {
                        state[v] = 1;
                        disc[v] = next_disc;
                        next_disc += 1;
                        stack.push((v, 0));
                    }
                    1 => reversed[e] = true,
                    _ => {}
                }
            } else {
                state[u] = 2;
                stack.pop();
            }
        }
    }
    // DAG direction per edge.
    let dag: Vec<Option<(usize, usize)>> = ends
        .iter()
        .enumerate()
        .map(|(e, end)| {
            let (u, v) = (*end)?;
            if u == v {
                None
            } else if reversed[e] {
                Some((v, u))
            } else {
                Some((u, v))
            }
        })
        .collect();

    // 3. Rank.
    let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut preds = vec![0usize; n];
    for &(a, b) in dag.iter().flatten() {
        succ[a].push(b);
        preds[b] += 1;
    }
    let mut rank = vec![0usize; n];
    let mut left = preds.clone();
    let mut queue: Vec<usize> = (0..n).filter(|&u| left[u] == 0).collect();
    let mut head = 0;
    while head < queue.len() {
        let u = queue[head];
        head += 1;
        for &v in &succ[u] {
            rank[v] = rank[v].max(rank[u] + 1);
            left[v] -= 1;
            if left[v] == 0 {
                queue.push(v);
            }
        }
    }
    for u in 0..n {
        if preds[u] == 0
            && !is_source_kind(g.nodes[u].kind)
            && let Some(min) = succ[u].iter().map(|&v| rank[v]).min()
        {
            rank[u] = min.saturating_sub(1);
        }
    }
    let max_rank = rank.iter().copied().max().unwrap_or(0);

    // 1. Components (union-find), largest first, then smallest node id.
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for &(a, b) in dag.iter().flatten() {
        let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
        if ra != rb {
            parent[ra.max(rb)] = ra.min(rb);
        }
    }
    let mut roots_of: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for u in 0..n {
        let r = find(&mut parent, u);
        roots_of.entry(r).or_default().push(u);
    }
    let mut comps: Vec<Vec<usize>> = roots_of.into_values().collect();
    comps.sort_by(|a, b| b.len().cmp(&a.len()).then(a[0].cmp(&b[0])));
    let mut comp_of = vec![0usize; n];
    for (c, members) in comps.iter().enumerate() {
        for &u in members {
            comp_of[u] = c;
        }
    }

    // 4. Vertices and dummies.
    let mut vs: Vec<Vertex> = (0..n)
        .map(|u| {
            let [w, h] = size_of(&g.nodes[u]);
            Vertex {
                rank: rank[u],
                comp: comp_of[u],
                key: (disc[u], 0),
                w: w.max(0.0),
                h: h.max(0.0),
                up: Vec::new(),
                down: Vec::new(),
            }
        })
        .collect();
    let mut chains: Vec<Vec<usize>> = vec![Vec::new(); g.edges.len()];
    let mut seq = 1usize;
    for (e, d) in dag.iter().enumerate() {
        let Some((a, b)) = *d else { continue };
        let mut chain = vec![a];
        for r in rank[a] + 1..rank[b] {
            vs.push(Vertex {
                rank: r,
                comp: comp_of[a],
                key: (disc[a], seq),
                w: 0.0,
                h: 0.0,
                up: Vec::new(),
                down: Vec::new(),
            });
            seq += 1;
            chain.push(vs.len() - 1);
        }
        chain.push(b);
        for w in chain.windows(2) {
            vs[w[0]].down.push(w[1]);
            vs[w[1]].up.push(w[0]);
        }
        chains[e] = chain;
    }

    // 5. Order within ranks, per component.
    let mut layers: Vec<Vec<Vec<usize>>> = vec![vec![Vec::new(); max_rank + 1]; comps.len()];
    for (v, vx) in vs.iter().enumerate() {
        layers[vx.comp][vx.rank].push(v);
    }
    let mut pos = vec![0usize; vs.len()];
    let mut crossings = 0usize;
    for comp_layers in layers.iter_mut() {
        for layer in comp_layers.iter_mut() {
            layer.sort_by_key(|&v| (vs[v].key, v));
            for (i, &v) in layer.iter().enumerate() {
                pos[v] = i;
            }
        }
        let mut best = count_crossings(comp_layers, &vs, &pos);
        let mut best_layers = comp_layers.clone();
        for sweep in 0..opts.sweeps {
            if best == 0 {
                break;
            }
            let down = sweep % 2 == 0;
            let ranks: Vec<usize> = if down {
                (1..=max_rank).collect()
            } else {
                (0..max_rank).rev().collect()
            };
            for r in ranks {
                let layer = &mut comp_layers[r];
                let mut keyed: Vec<(f64, usize, usize)> = layer
                    .iter()
                    .map(|&v| {
                        let nb = if down { &vs[v].up } else { &vs[v].down };
                        (median(nb, &pos).unwrap_or(pos[v] as f64), pos[v], v)
                    })
                    .collect();
                keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
                for (i, &(_, _, v)) in keyed.iter().enumerate() {
                    layer[i] = v;
                    pos[v] = i;
                }
            }
            let c = count_crossings(comp_layers, &vs, &pos);
            if c < best {
                best = c;
                best_layers = comp_layers.clone();
            }
        }
        *comp_layers = best_layers;
        for layer in comp_layers.iter() {
            for (i, &v) in layer.iter().enumerate() {
                pos[v] = i;
            }
        }
        crossings += best;
    }

    // 6. Coordinates. x: rank bands.
    let mut band_w = vec![0.0f32; max_rank + 1];
    for vx in vs.iter().take(n) {
        band_w[vx.rank] = band_w[vx.rank].max(vx.w);
    }
    let mut band_x = vec![0.0f32; max_rank + 1];
    for r in 1..=max_rank {
        band_x[r] = band_x[r - 1] + band_w[r - 1] + opts.rank_gap;
    }
    let x_of = |v: usize| -> f32 {
        let vx = &vs[v];
        if v < n {
            band_x[vx.rank]
        } else {
            band_x[vx.rank] + band_w[vx.rank] / 2.0
        }
    };
    // y: vertex centres, per component.
    let mut y = vec![0.0f32; vs.len()];
    let sep = |a: usize, b: usize| -> f32 {
        let gap = if a < n && b < n {
            opts.node_gap
        } else {
            opts.node_gap / 2.0
        };
        (vs[a].h + vs[b].h) / 2.0 + gap
    };
    let mut offset = 0.0f32;
    for comp_layers in &layers {
        for layer in comp_layers {
            let mut at = 0.0f32;
            for (i, &v) in layer.iter().enumerate() {
                at = if i == 0 {
                    vs[v].h / 2.0
                } else {
                    at + sep(layer[i - 1], v)
                };
                y[v] = at;
            }
        }
        for pass in 0..4 {
            let down = pass % 2 == 0;
            let ranks: Vec<usize> = if down {
                (1..=max_rank).collect()
            } else {
                (0..max_rank).rev().collect()
            };
            for r in ranks {
                place_layer(&comp_layers[r], &vs, n, down, &mut y, &sep);
            }
        }
        let mut top = f32::INFINITY;
        let mut bottom = f32::NEG_INFINITY;
        for v in comp_layers.iter().flatten() {
            top = top.min(y[*v] - vs[*v].h / 2.0);
            bottom = bottom.max(y[*v] + vs[*v].h / 2.0);
        }
        if top.is_finite() {
            for v in comp_layers.iter().flatten() {
                y[*v] += offset - top;
            }
            offset += bottom - top + opts.component_gap;
        }
    }

    // Boxes.
    let mut nodes = Vec::with_capacity(n);
    for (u, node) in g.nodes.iter().enumerate() {
        let vx = &vs[u];
        let layer = &layers[vx.comp][vx.rank];
        let order = layer[..pos[u]].iter().filter(|&&v| v < n).count();
        nodes.push(NodeBox {
            id: node.id.clone(),
            rect: [x_of(u), y[u] - vx.h / 2.0, vx.w, vx.h],
            rank: vx.rank,
            order,
        });
    }

    // 7. Routes.
    let right_mid = |u: usize| [x_of(u) + vs[u].w, y[u]];
    let left_mid = |u: usize| [x_of(u), y[u]];
    let mut edges = Vec::with_capacity(g.edges.len());
    for (e, edge) in g.edges.iter().enumerate() {
        let points: Vec<[f32; 2]> = match ends[e] {
            None => Vec::new(),
            Some((u, v)) if u == v => {
                let [x, top] = [x_of(u), y[u] - vs[u].h / 2.0];
                let r = x + vs[u].w;
                vec![
                    right_mid(u),
                    [r + 16.0, y[u]],
                    [r + 16.0, top - 16.0],
                    [x - 16.0, top - 16.0],
                    [x - 16.0, y[u]],
                    left_mid(u),
                ]
            }
            Some(_) => {
                let chain = &chains[e];
                let inner = &chain[1..chain.len() - 1];
                if reversed[e] {
                    // DAG direction is target → source: walk the chain backwards.
                    let (src, dst) = (chain[chain.len() - 1], chain[0]);
                    std::iter::once(left_mid(src))
                        .chain(inner.iter().rev().map(|&d| [x_of(d), y[d]]))
                        .chain(std::iter::once(right_mid(dst)))
                        .collect()
                } else {
                    let (src, dst) = (chain[0], chain[chain.len() - 1]);
                    std::iter::once(right_mid(src))
                        .chain(inner.iter().map(|&d| [x_of(d), y[d]]))
                        .chain(std::iter::once(left_mid(dst)))
                        .collect()
                }
            }
        };
        let label_at = points
            .windows(2)
            .map(|w| (dist(w[0], w[1]), w))
            .fold(None::<(f32, &[[f32; 2]])>, |best, (d, w)| match best {
                Some((bd, _)) if bd >= d => best,
                _ => Some((d, w)),
            })
            .map_or_else(
                || points.first().copied().unwrap_or([0.0, 0.0]),
                |(_, w)| [(w[0][0] + w[1][0]) / 2.0, (w[0][1] + w[1][1]) / 2.0],
            );
        edges.push(EdgeRoute {
            id: edge.id.clone(),
            points,
            reversed: reversed[e],
            label_at,
        });
    }

    // Bands and their headers.
    let mut roles: Vec<BTreeMap<Role, usize>> = vec![BTreeMap::new(); max_rank + 1];
    for (u, node) in g.nodes.iter().enumerate() {
        *roles[rank[u]].entry(node.role).or_default() += 1;
    }
    let ranks = (0..=max_rank)
        .map(|r| {
            let total: usize = roles[r].values().sum();
            let role = roles[r]
                .iter()
                .find(|&(_, &c)| total > 0 && c * 10 >= total * 6)
                .map(|(&role, _)| role);
            RankBand {
                x: band_x[r],
                w: band_w[r],
                role,
            }
        })
        .collect();

    let (mut x0, mut y0, mut x1, mut y1) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for b in &nodes {
        let [x, y, w, h] = b.rect;
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h));
    }
    for p in edges.iter().flat_map(|e| e.points.iter()) {
        (x0, y0, x1, y1) = (x0.min(p[0]), y0.min(p[1]), x1.max(p[0]), y1.max(p[1]));
    }
    Layout {
        nodes,
        edges,
        ranks,
        bounds: [x0, y0, x1 - x0, y1 - y0],
        crossings,
    }
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt()
}

/// The median position of `nb`; the mean of the middle two for an even count.
fn median(nb: &[usize], pos: &[usize]) -> Option<f64> {
    if nb.is_empty() {
        return None;
    }
    let mut p: Vec<usize> = nb.iter().map(|&v| pos[v]).collect();
    p.sort_unstable();
    let m = p.len() / 2;
    Some(if p.len() % 2 == 1 {
        p[m] as f64
    } else {
        (p[m - 1] + p[m]) as f64 / 2.0
    })
}

fn median_y(nb: &[usize], y: &[f32]) -> Option<f32> {
    if nb.is_empty() {
        return None;
    }
    let mut p: Vec<f32> = nb.iter().map(|&v| y[v]).collect();
    p.sort_by(f32::total_cmp);
    let m = p.len() / 2;
    Some(if p.len() % 2 == 1 {
        p[m]
    } else {
        (p[m - 1] + p[m]) / 2.0
    })
}

/// Crossings between every adjacent rank pair of one component: segments sorted by upper
/// position, then inversions of their lower positions (a Fenwick tree).
fn count_crossings(layers: &[Vec<usize>], vs: &[Vertex], pos: &[usize]) -> usize {
    let mut total = 0;
    for r in 0..layers.len().saturating_sub(1) {
        let lower = layers[r + 1].len();
        if lower == 0 {
            continue;
        }
        let mut segs: Vec<(usize, usize)> = layers[r]
            .iter()
            .flat_map(|&v| vs[v].down.iter().map(move |&w| (pos[v], pos[w])))
            .collect();
        segs.sort_unstable();
        let mut tree = vec![0usize; lower + 1];
        for (seen, &(_, p)) in segs.iter().enumerate() {
            // Count earlier segments whose lower end is strictly right of `p`.
            let mut i = p + 1;
            let mut le = 0;
            while i > 0 {
                le += tree[i];
                i &= i - 1;
            }
            total += seen - le;
            let mut i = p + 1;
            while i <= lower {
                tree[i] += 1;
                i += i.isolate_lowest_one();
            }
        }
    }
    total
}

/// One priority pass over `layer`: each vertex, highest priority first (dummies, then by degree
/// toward the reference rank), moves toward the median y of its neighbours there, pushing
/// vertices not yet placed and stopping at placed ones.
fn place_layer(
    layer: &[usize],
    vs: &[Vertex],
    n: usize,
    down: bool,
    y: &mut [f32],
    sep: &dyn Fn(usize, usize) -> f32,
) {
    let len = layer.len();
    if len == 0 {
        return;
    }
    let nb = |v: usize| if down { &vs[v].up } else { &vs[v].down };
    let mut order: Vec<usize> = (0..len).collect();
    let prio = |i: usize| {
        let v = layer[i];
        if v >= n {
            usize::MAX
        } else {
            vs[v].up.len() + vs[v].down.len()
        }
    };
    order.sort_by(|&a, &b| prio(b).cmp(&prio(a)).then(a.cmp(&b)));
    let mut placed = vec![false; len];
    for i in order {
        let v = layer[i];
        if let Some(want) = median_y(nb(v), y) {
            if want > y[v] {
                let mut target = want;
                let mut acc = 0.0;
                for j in i + 1..len {
                    acc += sep(layer[j - 1], layer[j]);
                    let room = y[layer[j]] - acc;
                    if room >= target {
                        break;
                    }
                    if placed[j] {
                        target = target.min(room);
                        break;
                    }
                }
                if target > y[v] {
                    y[v] = target;
                    for j in i + 1..len {
                        let min = y[layer[j - 1]] + sep(layer[j - 1], layer[j]);
                        if y[layer[j]] >= min {
                            break;
                        }
                        y[layer[j]] = min;
                    }
                }
            } else if want < y[v] {
                let mut target = want;
                let mut acc = 0.0;
                for j in (0..i).rev() {
                    acc += sep(layer[j], layer[j + 1]);
                    let room = y[layer[j]] + acc;
                    if room <= target {
                        break;
                    }
                    if placed[j] {
                        target = target.max(room);
                        break;
                    }
                }
                if target < y[v] {
                    y[v] = target;
                    for j in (0..i).rev() {
                        let max = y[layer[j + 1]] - sep(layer[j], layer[j + 1]);
                        if y[layer[j]] <= max {
                            break;
                        }
                        y[layer[j]] = max;
                    }
                }
            }
        }
        placed[i] = true;
    }
}
