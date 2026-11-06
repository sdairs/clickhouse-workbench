# WB-035 — Lineage graph view: layout, pan/zoom, highlight paths

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M3 | wb-lineage, wb-app | L | WB-003, WB-024-b, WB-034 | WB-036, WB-038, WB-051 |

## Summary

The Lineage tab (⌘L, the Service page's Lineage tab, the Table page's Lineage tab): fetches lineage rows for
one target through WB-024, runs `wb_lineage::extract` and a new `wb_lineage::layout`, and draws the result on a
Rune canvas with live pan and zoom, node cards, typed edges, upstream/downstream highlighting, a database filter,
`/` search, fit-to-view and a node inspector.

## Why

Vision item 5, "prototype done" ("opens the lineage graph for a service with Kafka → MV → target tables"), and
D-07: our own layered layout so edges can carry throughput (WB-038) and the graph stays interactive.

## User stories

- As an agent supervisor, I press ⌘L, see what the agent built, click `mv_geo` and see exactly what feeds it and
  what it feeds, with everything else dimmed.
- As an operator, I filter to the `mart` database and search `/orders` to find one table among 800 objects.
- As a builder, I click a node and read its DDL, size and refresh error in the inspector, then open its table page.

## Behaviour

**Fetch** (in `features/lineage/source.rs`, behind `trait LineageSource { async fn fetch(&self, t: &TargetId) ->
Result<Fetched, LineageError> }`, where `Fetched { inputs: Inputs, warnings: Vec<FetchWarning> }` carries the
ClickPipes banner chips; `QueryLineageSource` is real, `FixtureLineageSource(path)` serves scenes and tests):
the SQL below runs through `wb_query::transport::collect` (WB-024) with `readonly = true`, sequentially, each
`max_rows = 50_000`; the ResultSet maps to WB-034 rows by column name. Cloud targets also run
`clickhousectl cloud clickpipe list <SERVICE_ID> --org-id <ORG> --json` through `ChctlRunner` (WB-004). A failed
ClickPipes call (auth, permission) leaves pipes out and shows a banner chip, never fails the graph. A failed
`system.tables` query shows the error state with the envelope's message, `details` expandable, Retry.
`view_refreshes` failing with `UNKNOWN_TABLE` (older servers) is treated as empty.

**Cache**: per `TargetId`: `Inputs`, `Graph`, `Layout`, `fetched_at`. Opening a tab uses a cache younger than
60 s; older or missing → fetch while the old graph (if any) stays on screen with a spinner on ⟳. ⟳ and ⌘R force a
refetch. WB-047's `SchemaChanged { target, .. }` and `PipesChanged { target }` bus events mark the cache stale (refetched at
once if the tab is visible). Results land via
`rune::Latest` so a slow fetch for a target the user left is dropped. Memory only; nothing persisted.

**Layout** (`wb_lineage::layout`, pure, deterministic, left to right):
1. Weakly connected components, ordered by size descending then smallest node id; stacked vertically.
2. Break cycles for ranking: DFS from in-degree-0 nodes in id order, then any unvisited in id order; back edges are
   reversed for ranking only (`EdgeRoute::reversed`), drawn in their real direction.
3. Rank: `Endpoint`, `TableFunction`, `ExternalDatabase` and `ClickPipe` nodes with no predecessors sit in rank 0;
   everything else gets longest-path rank. A rank's column header is the `Role` shared by at least 60% of its
   real nodes (SOURCES, LANDING, TRANSFORMS, TARGETS, SERVING as in the wireframe), else blank. The canvas
   (FU-05) is stricter: a header only over a rank whose nodes all share one role, and one header per run of
   adjacent ranks with that role.
4. Edges spanning more than one rank get dummy nodes.
5. Order within ranks: initial order by DFS discovery; then `sweeps` (default 8) alternating down/up median
   sweeps; ties by previous position, then id; keep the ordering with the fewest crossings (counted per adjacent
   rank pair by inversion count).
6. Coordinates: x by cumulative rank width + `rank_gap`; y packed in order with `node_gap`, then four priority passes
   moving each node toward the median y of its neighbours without breaking order or overlapping (dummies highest
   priority, as in Brandes–Köpf and Gansner, so long edges straighten; real nodes move around them).
7. Routes: source right-middle → dummy centres → target left-middle; `label_at` = midpoint of the longest segment.

**Canvas** (pattern from Rune's `examples/pinch_bench.rs` and README "Canvas handlers"): a clipped viewport
holding one world element with `.live_offset(&cam_pan).live_scale(&cam_zoom)`; inside it, two `canvas(Shape)`
layers sized to the layout bounds (all edges; highlighted edges on top), then one card per node placed with
`.pin(Some(x), Some(y), None, None)`. Edges are `rune::Path` cubics (`move_to`/`cubic_to`, control points at ⅓
of the horizontal span) through dummy points, stroked with `Shape::stroke_path`; arrowheads are `Shape::fill`
triangles. Dashed kinds (`Reads`, `Lookup`, `LoadsFrom`, `DependsOn`) are emitted as 6 pt dashes, since `Shape`
strokes have no dash pattern. Edge colour by kind group from the theme: flow (`Triggers`, `WritesTo`, `Flushes`,
`Routes`, `Unions`) neutral, ingest (`Consumes`, `Ingests`, `Replicates`) accent, reference kinds muted.
- Wheel/trackpad scroll pans; ⌘+wheel and pinch (`on_magnify`) zoom about the pointer (`zoom_about` as in
  `pinch_bench`, zoom clamped 0.1–4); drag on empty canvas pans. These handlers set only the `Live` camera and call
  `tx.live_only()`, so pans never re-run the view.
- Above 1 500 nodes, cards outside the viewport plus one viewport of margin are not built; a pan handler that
  moves the camera past that margin skips `live_only` so the view re-culls.
- ⌘0 fits the bounds (95%, zoom ≤ 1.5); ⌘= / ⌘- step zoom by 1.25 about the centre. The first layout of a tab
  fits; when that fit would be below zoom 0.4 (FU-05) it opens at zoom 0.75 instead, centred on the densest
  viewport's worth of cards; later refetches keep the camera unless the user has not moved it.

**Node cards** (auto width 160–260 pt, 56 pt tall): kind glyph and kind tint, name (`.truncate_middle()`),
second line engine or summary (`Kafka · events`, `every 1h`, `Distributed · wb_local`), right-aligned size chip,
state badge (refresh failed, dictionary failed, missing). `Missing` cards are dashed-bordered and faint.

**Selection**: pressing a card selects it; `Graph::upstream` and `downstream` decide the lit path; other cards drop
to 35% opacity and their edges move to the muted layer. Escape clears; ← / → step to the first upstream /
downstream neighbour (id order), ↑ / ↓ to the neighbour in the same rank. Double-press opens the Table page
(WB-033) for objects with data (until WB-033 lands, a query tab with `SELECT * FROM db.name LIMIT 100`), the DDL in a
query tab otherwise. Edges are picked through their label chip (shown
when WB-038 metrics are on) or the inspector's edge list; Rune shapes have no per-segment hit test.

**Database filter**: a chip row of databases (count each), "All" first. A filter takes the filter's nodes plus one hop of
out-of-filter neighbours (faint context cards) from the full graph and lays that subgraph out again; re-running
`extract` with `ExtractOptions::databases` would turn those neighbours into `Missing` nodes. **Search**: `/`
opens a field over the canvas; matching names (case-insensitive substring) stay lit; Enter centres on the next
match, Shift-Enter the previous; Escape closes and restores the previous dimming.

**Entry point**: `features::lineage::open_at(target, database: Option<String>, node: Option<NodeId>)` opens or
focuses a Lineage tab and selects the node; WB-036's edges and WB-044's `ShowLineage` action call it.

**Diagnostics**: a chip in the toolbar (`2 hidden references · 1 cycle · 1 select not parsed`) opens a list;
each item focuses its node.

## Data and commands

```sql
SELECT name FROM system.columns
WHERE database = 'system' AND table = 'tables' AND name IN ('target_database', 'target_table');

SELECT database, name, toString(uuid) AS uuid, engine, engine_full, create_table_query, as_select,
       dependencies_database, dependencies_table, loading_dependencies_database, loading_dependencies_table,
       target_database, target_table,              -- only when the probe found them
       total_rows, total_bytes, toString(metadata_modification_time) AS metadata_modification_time, comment
FROM system.tables
WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') AND NOT is_temporary
ORDER BY database, name;

SELECT name, engine, engine_full FROM system.databases
WHERE name NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema');

SELECT database, name, toString(status) AS status, origin, type, source, last_exception, element_count
FROM system.dictionaries;

SELECT database, view, toString(status) AS status, toString(last_success_time) AS last_success_time,
       toString(next_refresh_time) AS next_refresh_time, exception
FROM system.view_refreshes;
```

```rust
pub struct LayoutOptions { pub rank_gap: f32 /* 96 */, pub node_gap: f32 /* 20 */, pub component_gap: f32 /* 64 */, pub sweeps: usize /* 8 */ }
pub struct NodeBox { pub id: NodeId, pub rect: [f32; 4], pub rank: usize, pub order: usize }
pub struct EdgeRoute { pub id: EdgeId, pub points: Vec<[f32; 2]>, pub reversed: bool, pub label_at: [f32; 2] }
pub struct RankBand { pub x: f32, pub w: f32, pub role: Option<Role> }
pub struct Layout { pub nodes: Vec<NodeBox>, pub edges: Vec<EdgeRoute>, pub ranks: Vec<RankBand>, pub bounds: [f32; 4], pub crossings: usize }
pub fn layout(g: &Graph, size_of: &dyn Fn(&Node) -> [f32; 2], opts: &LayoutOptions) -> Layout;
impl Layout { pub fn node(&self, id: &NodeId) -> Option<&NodeBox>; pub fn hit(&self, p: [f32; 2]) -> Option<&NodeId>; }
```

## UI

```
 Lineage · local-dev                [All 14] [raw 9] [mart 5]        ⚠ 1 missing · 1 failed   ⟳  ⌘0
  SOURCES          LANDING            TRANSFORMS             TARGETS              SERVING
 ┌────────────┐   ┌─────────────┐   ┌────────────────┐    ┌───────────────┐    ┌───────────┐
 │⇢ events_in │──▶│ ⚡ mv_land   │──▶│ events · MT    │───▶│ ⚡ mv_hourly  │    │ ◆dict_geo │
 │ Null       │   └─────────────┘   └────────────────┘    └───────────────┘    └───────────┘
```

Components: database chips built in the app (a `radiogroup` of `radio` chips keyed `lineage/db/<name>`, `lineage/db/all`
first: `SegmentedControl` has no per-segment keys), `TextInput` (search),
`IconButton` (fit, refresh), `Spinner`, `Card` for the error state; Rune `canvas`, `Shape`, `Path`, `Live`.
Element keys: `lineage/canvas`, `lineage/world`, `lineage/edges`, `lineage/edges-lit`, `lineage/node/<NodeId>`,
`lineage/db/<name>`, `lineage/search`, `lineage/fit`, `lineage/refresh`, `lineage/diagnostics`,
`inspector/lineage/{summary,ddl,upstream,downstream,edges,actions}`. Inspector: kind, qualified name, engine, rows,
bytes, modified, state and exception, DDL (`create_table_query`, mono, SQL-highlighted via `rune_kit::syntax`),
upstream and downstream lists (press to select), edges with kinds, actions (Open table, Query this, Copy name),
and the source footer: the `system.tables` SQL, or `clickhousectl cloud clickpipe get <SERVICE_ID> <ID> --json`
for a pipe, with copy.
Scenes (`AppSpec::scenes`): `lineage-empty`, `lineage-loading`, `lineage-seed`,
`lineage-selected` (`raw.mv_geo`), `lineage-filtered` (`mart`), `lineage-search`, `lineage-error`,
`lineage-cloud-pipes`, `lineage-large` (generated 2 000 nodes).

## Acceptance criteria

- [ ] `layout` is deterministic (same `Graph` → equal `Layout`) and no two `NodeBox` rects overlap, for every WB-034
      fixture; unit test.
- [ ] Seed fixture: every edge goes left to right except reversed cycle edges, and `crossings` ≤ the value pinned in
      the test (the first green run's value, reviewed in the snap); unit test.
- [ ] A 2 000-node / 3 000-edge generated graph lays out in under 60 ms in release; `#[ignore]` perf test, recorded in Log.
- [ ] Wheel, pinch and background drag change the camera without a commit: `rt.live_only_events()` rises and
      `rt.stats.commits` does not; `rune::Runtime` test.
- [ ] Pressing `lineage/node/t:raw.mv_geo` selects it, lights `raw.events_in`, `raw.dict_geo`, `raw.geo` and
      `mart.events_geo` (transitive up and down) and dims the rest (opacity in `--tree`); Escape clears; `rune::Runtime` test.
- [ ] `/` then `geo` lights 4 nodes (`geo`, `dict_geo`, `mv_geo`, `events_geo`); Enter moves the camera to the next; `rune::Runtime` test.
- [ ] Choosing the `mart` chip leaves only `mart.*` nodes plus one-hop context cards; `--tree` assertion.
- [ ] ⌘0 makes the layout bounds fit the viewport; `rune::Runtime` test on the `lineage/world` drawn rect.
- [ ] Opening the tab twice within 60 s calls `LineageSource::fetch` once; ⟳ calls it again; unit test with a counting source.
- [ ] A Cloud target whose `clickpipe list` fails with exit 4 still shows the graph and a "ClickPipes need sign-in"
      chip; `FakeChctl` scenario test.
- [ ] Every scene renders; `--snap` PNGs reviewed against the Lineage wireframe in 02-ux.md.

## Out of scope

Throughput and error labels (WB-038), the cross-target map (WB-036), editing DDL from the graph, column lineage,
persisting the cache across restarts.

## Files

`workbench/crates/wb-lineage/src/layout.rs` (+ `tests/layout.rs`), `workbench/crates/wb-app/src/features/lineage/`
(`mod.rs`, `source.rs`, `view.rs`, `canvas.rs`, `cards.rs`, `inspector.rs`, `scenes.rs`). Registration points:
`features/mod.rs` (lineage), `actions.rs` (`lineage.open` ⌘L, `lineage.fit` ⌘0, `lineage.refresh`), `scenes.rs`.

## Notes

- Build the canvas on `FixtureLineageSource` first; `QueryLineageSource` runs over WB-024-b.
- Rune `rune-mermaid` has a Sugiyama layout in `src/layered.rs`, but the module is private (`mod layered;`) and caps
  diagrams at 400 items; read it as a reference, don't depend on it.
- Check Rune for a cheaper hit test on large `Shape`s and for dashed strokes before hand-rolling more; neither exists
  at 781e2b6d.

## Log


- 2026-11-06 — merged. Landed: `wb_lineage::layout` (deterministic, no overlaps, 0 crossings on the seed, cycle edges
  reversed for ranking only; 2 000 nodes / 3 000 edges in a 7.7 ms median against a 60 ms budget) and the Lineage tab
  in `features/lineage/` — query and fixture sources plus ClickPipes through chctl, a 60 s per-target cache with
  `mark_stale` for WB-047, live pan/zoom with culling above 1 500 nodes, node cards, highlighting, the database filter
  with one-hop context, `/` search, fit, diagnostics, the inspector, ten scenes, actions ⌘L / ⌘0 / ⌘R. Doc drift fixed
  here: layout step 6 gives dummies the highest priority; `fetch` returns `Fetched{inputs, warnings}`; the db filter
  takes neighbours from the full graph; db chips are an app-built radiogroup keyed `lineage/db/<name>`; double-press
  opens `SELECT * … LIMIT 100` until WB-033. Verifier rounds: 1 (DDL box height, unreachable db chips past the 6th, raw
  NodeIds in the Edges list) and 2 (card width for state badges) fixed; passed round 3.
