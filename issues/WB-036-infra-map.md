# WB-036 — Infrastructure map across Local / Cloud / Remote

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M3 | wb-lineage, wb-app | M | WB-023, WB-035 | WB-051 |

## Summary

A Map tab showing every target in the inventory as a node in one of three lanes (Local, Cloud, Remote), external
sources on the left, client groups on the right, and edges for what connects them: ClickPipes, Kafka / queue /
Postgres engines, Distributed and `remote()` links, pinned consumers (WB-037) and compare pairs (WB-039). Clicking
a node opens its Service page; clicking an edge opens what defines it.

## Why

Vision item 6 and the Operator persona: the one picture of "what feeds what, across everything I run", which no
single console shows because local, Cloud and self-hosted live in different tools.

## User stories

- As an operator, I see that `prod-eu` and `ch-shard-a` both consume the same Kafka brokers, and that Grafana and
  the `orders-api` consumer read `prod-eu`.
- As a builder, I see the dashed `local default ↔ prod-eu` compare pair and open the compare from the edge.
- As an operator, I see `ch-shard-c:9000`, which a Distributed table routes to but I never registered, and
  register it from the map.

## Behaviour

**Rendering plan (D-07).** The map is drawn on the WB-035 canvas machinery (camera, cards, `Shape` edges), since
this issue depends on WB-035 anyway. Mermaid is not the v0 here: `wb_lineage::infra::to_mermaid` produces a
`flowchart LR` with one `subgraph` per lane and `-.->` for compare pairs, used for "Copy as Mermaid" and as a
fallback renderer (`settings.toml` `map.renderer = "mermaid"`) drawn with `rune_kit::mermaid::render` (kit feature
`mermaid`). The fallback is view-only: rune-mermaid gives hover, not per-node presses, and caps a diagram at 400
items.

**Layout** (`wb_lineage::infra::layout`, pure, deterministic): three columns. Column 1: external source nodes
(Kafka broker sets, S3 / Azure prefixes, Postgres and MySQL hosts not in the inventory). Column 2: targets, in three
horizontal lane bands, top to bottom Local, Cloud, Remote, each with a header; inside a band, sorted by env tag
(prod, staging, test, dev, none) then name. Column 3: client groups and pinned consumers. Source and client nodes
are ordered by the median y of the targets they connect to (ties by id). Target-to-target edges (Distributed,
`remote()`, compare pairs) are drawn as arcs bowing right of column 2. Bands keep a 64 pt minimum height and an
empty-band hint ("No remotes — Register one").

**Nodes.** Target cards read from `InventoryStore` (WB-006): status dot (02-ux vocabulary), name, env badge,
version, engine glyph (ClickHouse or Postgres). Inventory changes merge by key, so cards move rather than pop.
Unknown hosts (resolved from facts but matching no target) are faint cards in the Remote band with a "Register…"
action that opens WB-021's form prefilled with host and port.

**Edges and where they come from** (facts fetched only while the Map tab is visible):

| Edge | Source of truth |
| --- | --- |
| ClickPipe `source → Cloud target` | `clickhousectl cloud clickpipe list <SERVICE_ID> --org-id <ORG> --json` (shared 60 s cache with WB-035); one edge per pipe, labelled with pipe name and state |
| Kafka / RabbitMQ / NATS / S3Queue / AzureQueue engine `source → target` | `Endpoint` nodes in the target's WB-034 `Graph`; the same broker set or bucket prefix in two targets is one source node |
| Postgres / MySQL engines and `MaterializedPostgreSQL` | the `x:pg:` / `x:mysql:` endpoints; a host:port matching a local Postgres target becomes an edge to that target instead of a source node |
| Distributed `target → target` | `Routes` edges' `cluster` plus `system.clusters` rows of that target, hosts matched to inventory endpoints; rows with `is_local = 1`, or all hosts on the same target (a Cloud service's own `default` cluster), give no edge |
| `remote()` / `remoteSecure()` | `TableFunction` endpoints `x:ch:<host:port>` in the target's graph |
| Consumer `target → client group` | pinned consumers from WB-037 (`ConsumerStore`), label = consumer name |
| Compare pair `left ⇢ right` (dashed) | WB-039's remembered pairs |

Host matching: lower-case, strip a trailing dot, treat `localhost`, `127.0.0.1` and `::1` as one host; compare
host and port against every endpoint of every target (local servers by their TCP and HTTP ports, remotes by their
registered ports, Cloud by endpoint host; Cloud services and remotes also match on host alone when no port does, so a
remote registered with only its HTTP port still matches its `system.clusters` native-port rows).

**Fetching.** For each running ClickHouse target: the target's lineage `Inputs` from WB-035's cache (refetched if
older than 60 s) and, if its graph has `Routes` edges, `SELECT cluster, shard_num, replica_num, host_name, port,
is_local FROM system.clusters WHERE cluster IN (<those clusters>)`. At most 4 targets fetch at once; prod targets
use `readonly = true` like every other read. Stopped, idle or unreachable targets are never woken: their edges come
from the last cache and draw at 40% opacity with "as of 12:04". A Cloud idle service is not queried at all (a query
wakes it); its ClickPipes still come from chctl.

**Interaction.** Pan/zoom/fit exactly as WB-035. Press a target → opens its Service page tab. Press an edge's label
chip → ClickPipe: inspector with the pipe summary and `clickhousectl cloud clickpipe get <SERVICE_ID> <ID> --json`;
engine edge: the Lineage tab focused on that table; Distributed: the Table page; consumer: the Connections tab
filtered to that consumer; compare pair: the Compare tab with that pair. A lane filter (Local / Cloud / Remote
toggles) and an env filter sit in the tab header.

**Errors.** chctl failures (exit 4 → "Sign in to see ClickPipes" chip; other codes → toast with envelope) and
per-target query failures mark that target's facts stale; the map never blocks on one target.

## Data and commands

`cloud clickpipe list <SERVICE_ID> --org-id <ORG> --json` (bare array of pipes, read-only, works with OAuth; checked
against 0.5.0 help) and the `system.clusters` query above. Lineage rows come through WB-035. Public surface
(`crates/wb-lineage/src/infra.rs`, no dependency on wb-core; wb-app maps `Target` into these):

```rust
pub enum Lane { Local, Cloud, Remote }
pub struct InfraTarget { pub key: String, pub label: String, pub lane: Lane, pub env: Option<String>,
                         pub postgres: bool, pub status: String, pub endpoints: Vec<(String, u16)> }
pub struct ClusterRow { pub cluster: String, pub shard_num: u32, pub replica_num: u32, pub host_name: String, pub port: u16, pub is_local: bool }
pub struct ConsumerLink { pub target: String, pub name: String, pub client: String } // from wb-core ConsumerPin
pub struct PairLink { pub left: String, pub right: String }                        // from wb-core ComparePair
pub struct InfraInputs { pub targets: Vec<InfraTarget>, pub graphs: BTreeMap<String, Graph>, pub stale: BTreeSet<String>,
    pub clusters: BTreeMap<String, Vec<ClusterRow>>, pub clickpipes: BTreeMap<String, Vec<ClickPipeRow>>,
    pub consumers: Vec<ConsumerLink>, pub pairs: Vec<PairLink> }
pub enum InfraNodeKind { Target(Lane), Source { scheme: String }, Clients, UnknownHost }
pub enum InfraEdgeKind { ClickPipe { pipe_id: String, state: String }, StreamEngine, QueueEngine, ExternalEngine,
                         Distributed { cluster: String }, RemoteFunction, Consumer, ComparePair }
pub struct InfraNode { pub id: NodeId, pub kind: InfraNodeKind, pub label: String, pub detail: String }
pub struct InfraEdge { pub id: EdgeId, pub from: NodeId, pub to: NodeId, pub kind: InfraEdgeKind, pub label: Option<String>,
                       pub stale: bool, pub defined_by: Option<NodeId> /* table or pipe in the target's graph */ }
pub struct InfraGraph { pub nodes: Vec<InfraNode>, pub edges: Vec<InfraEdge> }
pub fn extract(i: &InfraInputs) -> InfraGraph;
pub fn layout(g: &InfraGraph, size_of: &dyn Fn(&InfraNode) -> [f32; 2], opts: &LayoutOptions) -> Layout; // WB-035 types
pub fn to_mermaid(g: &InfraGraph) -> String;
```

## UI

```
 Map              [Local ✓] [Cloud ✓] [Remote ✓]  [Any env ▾]            ⧉ Copy as Mermaid   ⌘0
 SOURCES                 TARGETS                                         CLIENTS
                         ── Local ──────────────────
                         │ ● default  dev  25.10   │╮ ┄┄┄┄┄┄┄┄┄ compare ┄┄┐
 ┌───────────────┐       ── Cloud ──────────────────                      │      ┌──────────────┐
 │ ⇢ Kafka ×3    │──pipe▶│ ● prod-eu  prod 25.8    │◀──────────────────────┘ ───▶│ Grafana      │
 │ kafka-1…:9092 │──────▶│                         │                        ───▶│ orders-api ◆ │
 └───────────────┘       ── Remote ─────────────────
                         │ ● ch-shard-a prod 24.12 │──Distributed▶ ░ ch-shard-c:9000 (unregistered)
```

Components: the WB-035 canvas module (re-exported as `features::lineage::canvas`), env badges via WB-002's
`theme::tag_badge` (`rune_kit::Badge` takes no custom colours), `IconButton`,
`Select` (env filter), toggle buttons for lanes. Element keys: `map/canvas`, `map/lane/{local,cloud,remote}`,
`map/node/<NodeId>`, `map/edge/<EdgeId>`, `map/filter/lane/<lane>`, `map/copy-mermaid`. Scenes:
`map-empty`, `map-local-only`, `map-fleet` (local + Cloud with two pipes + remotes with a Distributed link + one
unregistered host + a consumer + a compare pair), `map-stale` (one target unreachable), `map-mermaid`.

## Acceptance criteria

- [ ] `infra::extract` on `fixtures/infra/fleet.json` (targets, two graphs from WB-034 fixtures, cluster rows, a pipe
      list, a consumer, a pair) gives the expected node and edge list; unit test.
- [ ] A Kafka engine table on one target and a ClickPipe on another with the same brokers share one source node; unit test.
- [ ] Distributed rows with `is_local = 1` or resolving to the same target add no edge; an unmatched host adds one
      `UnknownHost` node; `localhost:19000` matches a local server whose TCP port is 19000; unit tests.
- [ ] A PostgreSQL-engine endpoint at a local Postgres target's port becomes a target-to-target edge; unit test.
- [ ] `layout` puts every target inside its lane band and is deterministic; unit test.
- [ ] `to_mermaid` output is accepted by `rune_mermaid::supported` and draws (non-`None` from `rune_kit::mermaid::render`); unit test.
- [ ] Pressing `map/node/<prod-eu>` opens a Service tab for it; pressing a compare-pair chip opens Compare with the pair;
      `rune::Runtime` tests over a `FakeChctl` scenario.
- [ ] An idle Cloud service is never queried while the map is open (`FakeClickHouse` and `FakeChctl` record no query for it); unit test.
- [ ] Stale facts draw at reduced opacity with an "as of" label; `--tree` assertion on `map-stale`.
- [ ] All scenes reviewed as `--snap` PNGs  against the Infrastructure map description in 02-ux.md.

## Out of scope

Replica topology inside a Cloud service, network latency, editing pipes from the map (Cloud console or chctl), and
client discovery itself (WB-037).

## Files

`workbench/crates/wb-lineage/src/infra.rs` (+ `tests/infra.rs`), `workbench/fixtures/infra/`,
`workbench/crates/wb-app/src/features/map/` (`mod.rs`, `facts.rs`, `view.rs`, `scenes.rs`). Registration points:
`features/mod.rs`, `actions.rs` (`map.open`, `map.copy-mermaid`), `scenes.rs`.

## Notes

- Pinned consumers (WB-037) and compare pairs (WB-039) are soft inputs: both land in waves 6–7, possibly after this
  issue. Read them through their stores when merged; until then `consumers` and `pairs` are empty and the tests feed
  them directly into `infra::extract`. That is why neither is a hard dependency.
- Postgres targets have no lineage; they appear as nodes and as ends of edges only.
- `map.renderer` lives in `settings.toml` (WB-007), as 01-architecture's persistence table says.

## Log

- 2026-11-07 — merged. `wb-lineage::infra` (extract, layout, `to_mermaid`; ClickPipe sources share nodes with Kafka
  engines on the same brokers; host normalisation; unknown hosts as nodes) and the singleton Map tab: lane toggles,
  env filter, Copy as Mermaid, WB-035 camera and edge shapes, stale edges at 40% with "as of", chip presses into
  Lineage/Table/Connections/Compare/Service, Register… prefill, `[map] renderer = "mermaid"` fallback (kit `mermaid`
  feature). Idle Cloud services get only `cloud clickpipe list`. Six scenes. Doc drift: host-only match when no port
  matches. Passed round 1.
