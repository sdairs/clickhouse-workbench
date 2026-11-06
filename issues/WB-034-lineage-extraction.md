# WB-034 — Lineage extraction from `system.*` and ClickPipes

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M3 | wb-lineage | L | WB-001 | WB-035, WB-051 |

## Summary

A pure function that turns rows already fetched from `system.tables`, `system.databases`,
`system.dictionaries`, `system.view_refreshes` and `clickhousectl cloud clickpipe list <SERVICE_ID> --json` into a typed
`Graph` of sources, tables, views, MVs, dictionaries and pipes joined by typed edges. No IO, no UI, no SQL
execution: WB-035 fetches the rows (through WB-024) and draws the graph. Ships with recorded fixtures and the
seed script that produces them.

## Why

Vision item 5 and the Agent supervisor persona: after an agent adds five MVs, the person needs to see how data
flows, and that has to come from the server's own metadata (principle 7), not from what the app remembers.

## User stories

- As an agent supervisor, I see that `events_in` (Null) fans out to three MVs, two of which write to tables in
  another database, so I can check what the agent built.
- As an operator, I see which MV still writes to a table that was dropped, before inserts start failing.
- As a builder, I see that `dict_geo` loads from `geo` and that `mv_geo` calls `dictGet` on it.

## Behaviour

**Inputs are rows, not connections.** `extract` takes `Inputs` (below) and `ExtractOptions` and returns a
`Graph`. Identical inputs give a byte-identical `Graph` (nodes and edges sorted by id; `BTreeMap`/`BTreeSet`
only; no `HashMap` iteration in output). It never panics on any row; anything it cannot interpret becomes a
`Diagnostic` and the object still appears as a node.

**Where each edge comes from (first source that answers wins, the others cross-check):**

| Fact | Primary | Fallback |
| --- | --- | --- |
| Insert trigger `T → MV` | `T.dependencies_database/_table` (parallel arrays; only insert-triggered MVs appear here) | first `FROM` of the MV's `as_select` |
| MV target `MV → T` | `target_database/target_table` (present from ClickHouse 26.7, `''` for non-MVs; absent on 25.12 and 26.5) | `TO db.t` in `create_table_query`; else inner table `.inner_id.<MV uuid>` (Atomic/Replicated) or `.inner.<mv name>` (Ordinary) |
| Reads (`JOIN`, `IN (SELECT …)`, CTE bodies, plain views, refreshable `FROM`) | `as_select` tokenizer | — |
| Dictionary lookups `D → MV` | `dictGet*`/`dictHas`/`dictGetHierarchy`/`joinGet` with a string-literal first argument in `as_select` | — |
| Dictionary source `T → D` | `D.loading_dependencies_database/_table` (ClickHouse source) | `SOURCE(...)` in `create_table_query`, then `system.dictionaries.source` (only filled once loaded) |
| Refreshable MV schedule and `DEPENDS ON` | `create_table_query` (`REFRESH EVERY …` or `REFRESH AFTER …`, `DEPENDS ON db.x, …`) | — |
| Refresh state | `system.view_refreshes` row (status, last_success_time, next_refresh_time, exception) | node state `Unknown` |
| Engine-defined links (Distributed, Buffer, Merge, Kafka, S3Queue, …) | `engine_full` arguments and `SETTINGS` | `create_table_query` |
| ClickPipes `pipe → T` | `destination.database` + `destination.table`; CDC pipes: each `source.<kind>.tableMappings[].targetTable` | — |

**SQL parsing decision.** A lightweight ClickHouse-aware tokenizer in `wb_lineage::sql`, no full parser and no
`EXPLAIN` round trips. The server stores `as_select` with table names already database-qualified (verified on
26.9: `FROM ev` is stored as `FROM lin.ev`; CTE names stay bare), so identifier resolution is mostly lexical. The
tokenizer handles strings with escapes, backtick and double-quoted identifiers, `--`/`/* */` comments, nested
parentheses, and finds: identifiers after `FROM`, `JOIN` (all join kinds; `ARRAY JOIN` excluded), `IN`
(table form), comma joins; table functions (`ident(` in those positions: `s3`, `s3Cluster`, `url`, `remote`,
`remoteSecure`, `cluster`, `clusterAllReplicas`, `postgresql`, `mysql`, `mongodb`, `file`, `iceberg*`,
`deltaLake`, `azureBlobStorage`, `gcs`, `numbers`, …) with their literal arguments; `WITH name AS (…)` names
(excluded as tables); and dict/join lookups. Why not `EXPLAIN QUERY TREE`: one query per view, it analyses the
query, so `s3()`/`url()` schema inference reaches the network and missing tables make it fail, which are exactly
the broken cases lineage must still show. `EXPLAIN SYNTAX` adds nothing over the stored `as_select`. A select the
tokenizer cannot balance gets `Diagnostic::UnparsedSelect` and keeps only the dependency-array edges.

**Node kinds** (`NodeKind`): `Table` (MergeTree family, Memory, Log, Set, Join, …), `NullTable`, `MaterializedView`,
`RefreshableView`, `View`, `Dictionary`, `Distributed`, `Buffer`, `Merge`, `StreamSource` (Kafka, RabbitMQ, NATS),
`QueueSource` (S3Queue, AzureQueue), `ExternalTable` (PostgreSQL, MySQL, MongoDB, S3, URL, File, HDFS, JDBC, ODBC,
Iceberg, DeltaLake, Hudi, Redis engines), `ExternalDatabase` (MaterializedPostgreSQL, MaterializedMySQL,
PostgreSQL, MySQL database engines), `Endpoint` (the outside thing: a Kafka topic, an S3 prefix, a Postgres
database, a remote ClickHouse), `TableFunction` (an `s3()`/`remote()`/… call inside a select), `ClickPipe`,
`Missing` (referenced, not in the rows).

**Edge kinds** (`EdgeKind`, always in data-flow direction): `Triggers` (table → MV), `WritesTo` (MV/RMV →
target), `Reads` (table → view/RMV, join side of an MV), `Lookup` (dictionary → reader), `LoadsFrom` (source →
dictionary), `DependsOn` (RMV → RMV), `Consumes` (endpoint → stream/queue/external table), `Ingests` (pipe →
table; endpoint → pipe), `Routes` (Distributed → local table, plus a `cluster` label), `Flushes` (Buffer →
destination), `Unions` (member table → Merge), `Replicates` (external database → its tables), `InnerStorage`
(MV → its inner table, only when inner tables are shown).

**Roles** (`Role`, the column headers WB-035 draws): `Source` for `Endpoint`, `TableFunction`, `ExternalDatabase`,
`ClickPipe`, `StreamSource`, `QueueSource`, `ExternalTable`; `Transform` for MVs, refreshable MVs and views;
`Serving` for `Dictionary`, `Distributed`, `Merge`; `Landing` for `NullTable`, `Buffer`, tables written by a
`Source` node or by an MV triggered from one, and tables nothing writes; `Target` for every other table an MV or
refreshable MV writes. A `Missing` node takes `Target` if something writes to it, else `Landing`.

**Ids are deterministic strings.** `NodeId`: `t:<db>.<name>` for every `system.tables` object (and `Missing`
references to one); `d:<name>` for config-file dictionaries (empty database); `p:<pipe uuid>`; `x:<scheme>:<key>`
for endpoints and table functions (`x:kafka:<sorted brokers>/<topic>`, `x:s3:<host>/<path up to the first glob>`,
`x:pg:<host:port>/<db>.<schema>.<table>`, `x:mysql:…`, `x:url:<host><path>`, `x:ch:<host:port>/<db>.<table>`,
`x:named:<collection>`; also `x:cluster:<cluster>/<db>.<table>`, `x:mongo:`, `x:azure:<account>/<container>/<prefix>`,
`x:amqp:`, `x:nats:`, `x:kinesis:`, `x:pubsub:`, `x:redis:`, `x:jdbc:`, `x:hdfs:`, `x:gcs:`, `x:file:`, and `x:fn:<name>` for a table
function with no outside location such as `numbers()`); `db:<name>` for an `ExternalDatabase`. A name part containing `.` or `` ` `` is backtick-quoted with `` ` `` doubled. `EdgeId` is
`<from>-><to>:<kind>`. The same Kafka topic used by a Kafka table and a ClickPipe is one endpoint node.

**Credentials never enter the graph.** Endpoint keys and labels keep only allow-listed parts: host:port, database,
schema, table, topic, consumer group, bucket host and path prefix, cluster name, collection name. URLs lose
userinfo and query strings; positional user/key/password arguments (`PostgreSQL(h, db, t, user, pw, schema)`,
`S3(url, key_id, secret, fmt)`, AzureQueue connection strings, `amqp://user:pw@`) are dropped by position even
though the server already shows `'[HIDDEN]'`. ClickPipe rows deserialize only allow-listed fields, so
`authentication`, `caCertificate` and the like are never read.

**Edge cases.**
- Inner tables collapse into their MV by default (the MV node carries the inner table's rows/bytes and the MVs
  that read from it get `Triggers` from the MV node); `show_inner_tables` keeps them as nodes. `.tmp.inner_id.*`
  (refresh scratch tables) are always hidden and counted in `Diagnostic::HiddenTemporary`.
- Cross-database references produce normal edges; a referenced database absent from the rows (not granted,
  filtered) produces a `Missing` node with its `database` set and `Diagnostic::MissingReference`.
- A dropped MV target (allowed by ClickHouse) is a `Missing` node with an incoming `WritesTo`; the MV is flagged.
- Cycles are legal (`a.t1 → mv12 → b.t2 → mv21 → a.t1` creates fine) and are kept; `Diagnostic::Cycle` lists the
  members in id order. Breaking them is layout's job (WB-035).
- `Merge(db, regex)` resolves against the rows with the `regex` crate (`REGEXP('…')` database form too); an
  invalid pattern is `Diagnostic::InvalidPattern`. `Merge(currentDatabase(), …)` uses the Merge table's database.
- Named collections (`Kafka(my_collection)`) become `x:named:<collection>` endpoints with no further detail.
- An engine the tables above don't name is a `Table` with `Diagnostic::UnknownEngine(engine)`.

## Data and commands

No commands or SQL here. The row shapes match the queries WB-035 runs (it owns the SQL); the fixture format is
those rows as JSON. Public surface (`crates/wb-lineage/src/lib.rs`, deps: `serde`, `regex` only):

```rust
pub struct Inputs { pub server: ServerFacts, pub databases: Vec<DatabaseRow>, pub tables: Vec<TableRow>,
                    pub dictionaries: Vec<DictionaryRow>, pub refreshes: Vec<RefreshRow>, pub clickpipes: Vec<ClickPipeRow> }
pub struct ServerFacts { pub version: String, pub cloud: bool }
#[derive(Deserialize)] pub struct TableRow { pub database: String, pub name: String, pub uuid: String, pub engine: String,
    pub engine_full: String, pub create_table_query: String, pub as_select: String,
    pub dependencies_database: Vec<String>, pub dependencies_table: Vec<String>,
    pub loading_dependencies_database: Vec<String>, pub loading_dependencies_table: Vec<String>,
    #[serde(default)] pub target_database: Option<String>, #[serde(default)] pub target_table: Option<String>,
    pub total_rows: Option<u64>, pub total_bytes: Option<u64>, pub metadata_modification_time: String, pub comment: String }
#[derive(Deserialize)] pub struct DatabaseRow { pub name: String, pub engine: String, pub engine_full: String }
#[derive(Deserialize)] pub struct DictionaryRow { pub database: String, pub name: String, pub status: String, pub origin: String,
    pub r#type: String, pub source: String, pub last_exception: String, pub element_count: u64 }
#[derive(Deserialize)] pub struct RefreshRow { pub database: String, pub view: String, pub status: String,
    pub last_success_time: Option<String>, pub next_refresh_time: Option<String>, pub exception: String }
#[derive(Deserialize)] #[serde(rename_all = "camelCase")]
pub struct ClickPipeRow { pub id: Option<String>, pub name: Option<String>, pub state: Option<String>,
    pub source: Option<PipeSource>, pub destination: Option<PipeDestination> } // allow-listed sub-structs only

pub struct ExtractOptions { pub show_inner_tables: bool, pub databases: Option<BTreeSet<String>> /* None = all */ }
pub fn extract(inputs: &Inputs, opts: &ExtractOptions) -> Graph;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)] pub struct NodeId(pub String);
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)] pub struct EdgeId(pub String);
pub struct Graph { pub nodes: Vec<Node>, pub edges: Vec<Edge>, pub diagnostics: Vec<Diagnostic> } // sorted by id
impl Graph { pub fn node(&self, id: &NodeId) -> Option<&Node>; pub fn upstream(&self, id: &NodeId) -> BTreeSet<NodeId>;
             pub fn downstream(&self, id: &NodeId) -> BTreeSet<NodeId>; pub fn edges_of(&self, id: &NodeId) -> Vec<&Edge> }
pub struct Node { pub id: NodeId, pub kind: NodeKind, pub database: Option<String>, pub name: String, pub label: String,
    pub engine: Option<String>, pub role: Role, pub stats: NodeStats /* rows, bytes, modified */, pub state: NodeState,
    pub detail: BTreeMap<&'static str, String> /* cluster, topic, schedule, … allow-listed */, pub flags: NodeFlags }
pub enum NodeKind { Table, NullTable, MaterializedView, RefreshableView, View, Dictionary, Distributed, Buffer, Merge,
    StreamSource, QueueSource, ExternalTable, ExternalDatabase, Endpoint, TableFunction, ClickPipe, Missing }
pub enum Role { Source, Landing, Transform, Target, Serving } // layout hint, see WB-035
pub enum NodeState { Ok, Loading, Failed { message: String }, Paused, Unknown }
pub struct Edge { pub id: EdgeId, pub from: NodeId, pub to: NodeId, pub kind: EdgeKind, pub label: Option<String> }
pub enum EdgeKind { Triggers, WritesTo, Reads, Lookup, LoadsFrom, DependsOn, Consumes, Ingests, Routes, Flushes, Unions, Replicates, InnerStorage }
pub enum Diagnostic { MissingReference { from: NodeId, to: NodeId }, HiddenTemporary(usize), UnparsedSelect(NodeId),
    UnknownEngine { node: NodeId, engine: String }, Cycle(Vec<NodeId>), InvalidPattern(NodeId), DictionarySourceUnknown(NodeId) }
pub mod sql { pub fn tokenize(sql: &str) -> Vec<Token>; /* own lexer: wb-lineage can't depend on wb-query */
               pub fn refs(select: &str) -> Result<SelectRefs, Unbalanced>; pub fn engine_args(engine_full: &str) -> EngineArgs; }
```

**Fixtures** (`workbench/fixtures/lineage/`, one JSON object per file with keys `captured_with`, `server`,
`databases`, `tables`, `dictionaries`, `view_refreshes`, `clickpipes`):

| File | From |
| --- | --- |
| `seed.sql`, `seed-cluster.xml`, `seed-kafka.sql` | The seed schema (below) and the config overlay it needs |
| `seed-26.9.json` | `seed.sql` captured on 26.9 (has `target_*` columns) |
| `seed-25.12.json` | the same on 25.12 (no `target_*`: exercises the `TO` fallback) |
| `kafka-mv-chain.json` | `seed.sql` + `seed-kafka.sql`: Kafka table → MV → landing → MVs → targets (Kafka DDL needs no broker) |
| `clickpipes-cloud.json` | hand-written: SharedMergeTree rows plus a `clickpipe list` array (Kafka, object storage, Postgres CDC with `tableMappings`); fake ids |
| `edge-cases.json` | hand-written: cycle, dropped target, `.inner.` (Ordinary), `.tmp.inner_id.`, unbalanced select, bad Merge regex, config dictionary, named collection |

Seed (run against a throwaway server; every host is `.invalid` so fixtures hold no real hostnames):

```sql
-- start: clickhousectl local clickhouse start lineage-seed --tcp-port 19000 --config seed-cluster  (copy
-- seed-cluster.xml into ~/.clickhouse/configs/ first: remote_servers <wb_local> → localhost:19000, and
-- <query_log>, <part_log>, <query_views_log> sections so WB-038 can capture from the same server)
CREATE DATABASE raw; CREATE DATABASE mart;
CREATE TABLE raw.events_in (ts DateTime, user_id UInt64, country String, payload String) ENGINE = Null;
CREATE TABLE raw.events (ts DateTime, user_id UInt64, country String, payload String) ENGINE = MergeTree ORDER BY ts;
CREATE MATERIALIZED VIEW raw.mv_land TO raw.events AS SELECT * FROM raw.events_in;
CREATE TABLE raw.geo (country String, region String) ENGINE = MergeTree ORDER BY country;
CREATE DICTIONARY raw.dict_geo (country String, region String) PRIMARY KEY country
  SOURCE(CLICKHOUSE(TABLE 'geo' DB 'raw')) LIFETIME(300) LAYOUT(COMPLEX_KEY_HASHED());
CREATE TABLE mart.events_geo (ts DateTime, country String, region String) ENGINE = MergeTree ORDER BY ts;
CREATE MATERIALIZED VIEW raw.mv_geo TO mart.events_geo AS
  SELECT ts, country, dictGet('raw.dict_geo', 'region', tuple(country)) AS region FROM raw.events_in;
CREATE MATERIALIZED VIEW mart.mv_hourly ENGINE = SummingMergeTree ORDER BY h AS              -- implicit .inner_id.
  SELECT toStartOfHour(ts) AS h, count() AS c FROM raw.events GROUP BY h;
CREATE TABLE mart.daily (d Date, c UInt64) ENGINE = MergeTree ORDER BY d;
CREATE MATERIALIZED VIEW mart.rmv_daily REFRESH EVERY 1 HOUR TO mart.daily AS
  SELECT toDate(ts) AS d, count() AS c FROM raw.events GROUP BY d;
CREATE TABLE raw.logs (line String) ENGINE = MergeTree ORDER BY tuple();
CREATE MATERIALIZED VIEW raw.rmv_s3 REFRESH EVERY 1 DAY TO raw.logs AS                       -- fails: gives an exception row
  SELECT line FROM s3('https://wb-fixtures.invalid/logs/*.csv', NOSIGN, 'CSV', 'line String');  -- NOSIGN: else ACCESS_DENIED on 26.9
CREATE TABLE raw.events_dist AS raw.events ENGINE = Distributed(wb_local, raw, events, rand());
CREATE TABLE raw.events_buf AS raw.events ENGINE = Buffer(raw, events, 1, 10, 100, 10000, 1000000, 10000000, 100000000);
CREATE TABLE raw.events_all AS raw.events ENGINE = Merge(raw, '^events$|^events_old$');
CREATE VIEW mart.v_by_country AS SELECT country, count() AS n FROM raw.events GROUP BY country;
CREATE TABLE raw.pg_users (id UInt64, name String) ENGINE = PostgreSQL('pg.invalid:5432', 'app', 'users', 'app', 'not-a-secret', 'public');
CREATE TABLE mart.orphan (x UInt64) ENGINE = MergeTree ORDER BY x;
CREATE MATERIALIZED VIEW mart.mv_orphan TO mart.orphan AS SELECT user_id AS x FROM raw.events_in;
DROP TABLE mart.orphan;                                                                     -- dangling target
-- seed-kafka.sql adds: raw.kafka_events ENGINE = Kafka SETTINGS kafka_broker_list = 'kafka.invalid:9092',
-- kafka_topic_list = 'events', kafka_group_name = 'ch-events', kafka_format = 'JSONEachRow';
-- and raw.mv_kafka TO raw.events_in AS SELECT * FROM raw.kafka_events
```

Note: an insert-triggered MV cannot select `FROM s3(...)` (`QUERY_IS_NOT_SUPPORTED_IN_MATERIALIZED_VIEW`), so
table functions in MV selects are covered by a refreshable MV. `workbench/scripts/capture-lineage-fixture.sh
<server> <out.json>` runs WB-035's queries with `clickhousectl local client <server> -q "… FORMAT JSONEachRow"`
and assembles the file with `jq`; it replaces UUIDs with stable fakes (`00000000-0000-4000-8000-00000000000N` by
order of appearance, consistently inside names like `.inner_id.<uuid>`).

## UI

None.

## Acceptance criteria

- [ ] `extract(seed-26.9)` yields exactly the nodes and edges in `tests/expected/seed.txt` (one `id kind` / `from -> to kind`
      line each); unit test.
- [ ] `seed-25.12.json` yields the same edge set as `seed-26.9.json` (the `TO` fallback works); unit test.
- [ ] `mart.mv_hourly`'s inner table is absent by default and present with an `InnerStorage` edge when
      `show_inner_tables`; `.tmp.inner_id.*` is never a node; unit test on `edge-cases.json`.
- [ ] `mart.mv_orphan → t:mart.orphan` is a `WritesTo` to a `Missing` node with a `MissingReference`; unit test.
- [ ] The cycle in `edge-cases.json` is kept and reported once as `Diagnostic::Cycle` in id order; unit test.
- [ ] `raw.dict_geo` has `LoadsFrom` from `raw.geo` and `Lookup` to `raw.mv_geo`; `raw.rmv_s3` has a `TableFunction`
      upstream `x:s3:wb-fixtures.invalid/logs/` and `NodeState::Failed` from its refresh row; unit test.
- [ ] `raw.events_dist` `Routes` to `raw.events` with `cluster = wb_local`; Buffer `Flushes`; Merge `Unions` only
      matching tables; unit test.
- [ ] In `kafka-mv-chain.json` and `clickpipes-cloud.json` a Kafka table and a pipe on the same topic share one
      `x:kafka:` endpoint; CDC `tableMappings` give one `Ingests` per target; unit test.
- [ ] No string in any `Graph` built from any fixture contains `[HIDDEN]`, `not-a-secret`, `AKIA`, `@` inside a URL, or
      an `authentication` value; unit test scanning `format!("{graph:?}")`.
- [ ] `extract` is deterministic: shuffling every input vector gives an equal `Graph`; property test (proptest).
- [ ] `sql::refs` passes a table of 40+ cases (CTEs, nested subqueries, `ARRAY JOIN`, quoted names with dots,
      comments containing `FROM`, strings containing `JOIN`, `IN db.t`, `joinGet`, every listed table function); unit test.
- [ ] Fuzzing `extract` with arbitrary strings in every text field never panics; proptest, 10 000 cases.

## Out of scope

Fetching rows and the SQL that does it (WB-035); layout (WB-035); metrics (WB-038); column-level lineage;
resolving `Distributed` clusters to remote targets (WB-036).

## Files

`workbench/crates/wb-lineage/src/{lib.rs, model.rs, extract.rs, extract/{dictionaries.rs, pipes.rs}, engines.rs, sql.rs, ids.rs}`
(the two `extract/` submodules keep files under 800 lines), `tests/{extract.rs, sql.rs, common/mod.rs}`,
`tests/expected/`, `workbench/fixtures/lineage/*`, `workbench/scripts/capture-lineage-fixture.sh`. No registration points.

## Notes

- Depends only on WB-001 (correct as listed): everything runs on fixture rows. WB-005's general capture script can
  later call `capture-lineage-fixture.sh`.
- `system.tables.target_database/target_table` appear between 26.5 and 26.7; WB-035 checks `system.columns` and
  omits them when absent, which is why both are `Option` with `#[serde(default)]`.
- `system.dictionaries.source` is empty until a dictionary loads (seen as `NOT_LOADED` on 26.9); do not rely on it.
  When filled for a ClickHouse source it is read as `ClickHouse: <db>.<table>` (the only form parsed).
- Captured on 26.9 and 25.12 (`seed-*.json`): refreshable MVs never appear in their source's `dependencies_table`
  (they get `Reads`); `system.view_refreshes.status` stays `Scheduled` after a failed refresh, so a non-empty
  `exception` is what makes the node `Failed`; `engine_full` shows `` `Null` `` in backticks and a PostgreSQL
  password as `'[HIDDEN]'`; `mart.mv_hourly`'s `target_table` on 26.9 is its `.inner_id.<uuid>` table.
- `Inputs` also derives `Deserialize` straight from a fixture file (`view_refreshes` key); `serde_json` is a
  dev-dependency only. `sql` additionally exposes `view_header` (REFRESH / DEPENDS ON / TO) and
  `dictionary_source` (`SOURCE(KIND(KEY value …))`).
- `rune-mermaid`'s private `layered.rs` is a reference for WB-035, not a dependency of this crate.

## Log


- 2026-11-06 — merged. Landed: `wb-lineage` extraction (model, ids, ClickHouse-aware SQL tokenizer, engine parsing,
  dictionaries and ClickPipes submodules) producing a typed graph from `system.*` rows and Cloud ClickPipes, with
  upstream/downstream reach. Fixtures captured from local 26.9.1 and 25.12.10 in a scratch project (servers and the
  temporary cluster config removed): `seed-26.9.json`, `seed-25.12.json`, `kafka-mv-chain.json`; `clickpipes-cloud.json`
  and `edge-cases.json` hand-written; `scripts/capture-lineage-fixture.sh`. Verifier rounds: (1) proptest strategy now
  fuzzes every text field; (2) role assignment and reach were O(V·E) — 99k tables took ~58 s — now indexed, with a
  linear-scaling regression test (4× input < 10× time). Doc fixes: `NOSIGN` on the seed's `s3()` (ACCESS_DENIED on 26.9
  without it), more external id prefixes, captured server facts in Notes. The first attempt was stopped by the
  worktree write hook; rerun reused its captures. Left: the view (WB-035).
- 2026-11-06 — post-merge fix: the full check failed because WB-005's fixture leak check (merged after this issue was
  verified) flags `AKIA[0-9A-Z]{16}`, and `clickpipes-cloud.json` had a 16-character fake key in an S3 URL to test
  credential stripping. Shortened it to `AKIAFAKEFAKEFAKE`, which lineage still strips (`AKIA` + 12 or more) and the
  leak check ignores.
