# 01 — Architecture

## The picture

```
┌──────────────────────────────────────── wb-app (Rune, UI thread) ──────────────────────────────────────────┐
│  Shell: SplitView · Sidebar(inventory) · Tabs(main) · Inspector · Dock(terminal | command log | jobs)        │
│  Feature views: fleet · service · query · results · schema · lineage · map · connections · compare · activity│
│  View fns read AppState; handlers enqueue Intents; poll() lands results from workers (rune::Latest, wakers)  │
└───────────────┬───────────────────────────────┬───────────────────────────────┬───────────────────────────────┘
                │ Intents / Results             │ query streams                 │ PTY bytes / cell grid
┌───────────────┴──────────────┐ ┌──────────────┴───────────────┐ ┌─────────────┴──────────────┐ ┌──────────────┐
│ wb-core                      │ │ wb-query                     │ │ wb-term                    │ │ wb-bridge    │
│  domain model (Target, …)    │ │  QueryTransport trait        │ │  Pty (portable-pty)        │ │  MCP server  │
│  InventoryStore + refresher  │ │   HttpDirect (reqwest)       │ │  VtBackend trait           │ │  on a unix   │
│  JobRunner (long ops, polls) │ │   ChctlQueryApi (subprocess) │ │   alacritty_terminal impl  │ │  socket;     │
│  ActivityStore               │ │  streaming row decoder       │ │   libghostty-vt (spike)    │ │  reads a     │
│  Persistence, Secrets        │ │  SQL splitter, completion    │ │  grid snapshot for render  │ │  context     │
└───────────────┬──────────────┘ └──────────────┬───────────────┘ └────────────────────────────┘ │  snapshot    │
                │                               │                                                └──────────────┘
┌───────────────┴──────────────┐ ┌──────────────┴───────────────┐
│ wb-chctl                     │ │ wb-lineage                   │
│  ChctlRunner (spawn, --json) │ │  extract(system rows)→Graph  │
│  typed models per command    │ │  layered layout              │
│  error envelope, exit codes  │ │  (pure, no IO, no UI)        │
│  FakeChctl (fixtures)        │ └──────────────────────────────┘
└───────────────┬──────────────┘
                │ subprocess: clickhousectl … --json  (cwd = project dir)
        ┌───────┴────────┐        HTTP(S) :8123/:8443 (local, remote, cloud-with-password)
        │ clickhousectl  │        or `clickhousectl cloud service query` (Cloud Query API)
        └────────────────┘
```

## Crates

A separate Cargo workspace at `workbench/` (its own `[workspace]`, listed in the root manifest's `exclude`), so
wgpu, Rune and the terminal stack never enter clickhousectl's lockfile, `cargo audit`, MSRV or CI. Rune is a git
dependency pinned to a `dev` rev (research used `781e2b6d87cd5f32d6f4365956fad4baaf24ee50`; Rune's `dev` is
fast-forward-only, so pinned revs stay buildable).

| Crate | Owns | Depends on | UI? |
| --- | --- | --- | --- |
| `wb-chctl` | Locating the binary, version gate, spawning, `--json` parsing, error envelope, exit codes, cancellation, the command log record, `FakeChctl` | serde, tokio::process | No |
| `wb-core` | Domain model, `InventoryStore`, refresh scheduler, `JobRunner`, `ActivityStore`, persistence, secrets, environment tags, safety policy | wb-chctl | No |
| `wb-query` | `QueryTransport`, connection resolution, streaming decoder, statement splitter, progress, cancel, completion index, history | wb-core | No |
| `wb-lineage` | Graph extraction from `system.*` rows and Cloud ClickPipes, its own small ClickHouse SQL tokenizer, layered layout, throughput overlay data | — | No |
| `wb-term` | PTY, VT backend trait and implementations, scrollback, selection model, grid snapshots | portable-pty, alacritty_terminal | No |
| `wb-bridge` | The context bridge: MCP over a unix socket, context snapshot, action requests back to the app | wb-core | No |
| `wb-app` | The Rune app: theme, shell, every feature view, scenes, headless scripts | all of the above, rune, rune-kit | Yes |

Five of seven crates have no UI and no GPU: they are unit-testable in milliseconds and buildable in parallel
by separate agents. `wb-app` features each live in `wb-app/src/features/<feature>/` and register themselves
with one line (Rune's own rule: a feature owns its state, keys and registrations).

## The clickhousectl boundary

### Running commands

```rust
pub struct ChctlRunner { bin: PathBuf, version: semver::Version, limit: Semaphore /* 4 */, sink: Arc<dyn CommandSink> }

pub struct Invocation { args: Vec<String>, cwd: Option<PathBuf>, env: Vec<(String, String)>,
                        timeout: Duration, mutating: bool, secret_args: Vec<usize> /* redacted in the log */,
                        stdin_secret: Option<Secret> /* SQL or a secret, never argv */ }

pub enum ChctlError {
    Usage { stderr: String },                       // exit 2
    Runtime { code: String, message: String, details: Option<String>, raw: serde_json::Value }, // exit 1, envelope
    Cancelled,                                      // exit 3
    AuthRequired { code: String, message: String }, // exit 4
    Spawn(io::Error), Timeout, Crashed { signal: Option<i32> }, Decode { stdout: String, err: serde_json::Error },
}

impl ChctlRunner {
    pub async fn json<T: DeserializeOwned>(&self, inv: Invocation) -> Result<T, ChctlError>;
    pub async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError>; // install progress, query output
}
```

- **Find the binary**: setting → `$CLICKHOUSECTL` → `PATH` (`clickhousectl`, then `chctl`) → offer to install.
  Gate on a minimum version from `clickhousectl --version`; below it, the app shows a single "update
  clickhousectl" action that runs `clickhousectl update`.
- **Always pass `--json`** on commands that accept it. The app is detected as neither a person nor an agent, so
  output mode is always explicit ([automation reference](../../docs/reference/automation.md)).
- **Parse stderr's last JSON object** as the error envelope (`error.code`, `error.message`, optional `details`,
  `command`, `guidance`, `project_scope`). Debug lines can precede it. Branch only on `code` and exit status,
  never on message text.
- **Exit codes**: 0 ok, 1 runtime, 2 usage (a bug in the app: report it), 3 cancelled, 4 auth → the auth flow.
- **Working directory**: local commands are project-scoped, so every local invocation runs with `cwd` = the
  project directory. `local clickhouse list --global` finds *running* ClickHouse servers across projects (process
  discovery, slow: only while that section is open). Cloud commands also read `<cwd>/.clickhouse/credentials.json`
  and `.env`, so they run in `cloud_cwd()`: the active project, else `~/.clickhouse/workbench/home/` (WB-016).
- **Project refresh** uses `local clickhouse list --json` and `local postgres list --json` separately, not
  `local status`: `local status` fails whole with `docker_unavailable` when Docker is down, hiding ClickHouse rows.
- **Mark the actor**: the app sets `CLICKHOUSECTL_ACTOR=app:workbench` on its own invocations; agent sessions started
  from the dock get `CLICKHOUSECTL_ACTOR=agent:<profile>`; every dock session (agent or shell) gets
  `CLICKHOUSECTL_SESSION=<id>`, and each invocation `CLICKHOUSECTL_INVOCATION_ID` (WB-004, WB-045). Values follow
  CHG-02's vocabulary (`human`, `agent:<id>`, `app:workbench`, `ci`, `unknown`); precedence is the explicit variable,
  then chctl's agent detection, then `human`.
- **Secrets never in argv**: SQL and secrets go on stdin (`Invocation::stdin_secret`). Where chctl only takes a secret as a
  flag (`cloud auth login --api-secret`), the app drives the command's `--interactive` mode over a PTY (WB-016) and
  CHG-08 asks chctl for a stdin path.
- **One Cloud spawn path** (D-18, FU-20): every Cloud-capable `Chctl` the app builds is a `wb_core::budget::Budgeted`
  over one `SharedBudget` (token bucket, lanes for writes / person reads / background reads, merged identical
  reads, one shared 429 pause), and the app's runner refuses a `cloud …` invocation without its `BudgetTicket`.
  Per-feature concurrency caps (the runner's four permits, the Map's four targets) bound parallelism only; the
  budget bounds requests per second across features. Headless runs answer inline from fixtures (`respond_now`)
  and spawn nothing, so they are not budgeted.
- **Every invocation is a `CommandRecord`** (args with secrets redacted, cwd, start, duration, exit, error code)
  in the command log, which the UI shows and can copy as a shell script.
- **No `--wait`**: chctl deliberately doesn't block on Cloud state changes. Long operations are `Job`s in
  `wb-core` that issue the command and then poll `service get` (or the right getter) with backoff until the
  intended state, a failure state, or a timeout, as the automation reference prescribes.

### Typed models

`wb-chctl` holds `serde` structs for exactly the JSON the app reads (see
[03-chctl-contract.md](03-chctl-contract.md)), each with `#[serde(default)]` on optional fields and
`#[serde(flatten)] extra: Map` so new chctl fields never break decoding. Every model has a fixture under
`workbench/fixtures/chctl/<command>.json` captured from a real run, and a decode test.

### FakeChctl

A `Chctl` trait with two implementations: `ChctlRunner` (real) and `FakeChctl` (maps an argv pattern to a fixture
file, an error envelope, or a scripted sequence — e.g. `service get` returns `starting` twice then `running`).
Every headless scene and every UI test runs on `FakeChctl`, so build agents never need Cloud credentials and
never touch real infrastructure. Rune scenes are plain `fn(&mut S)` and headless frames don't wait for async work,
so headless runs use an inline driver: core logic is a state machine stepped from `poll`, and the driver answers
from `FakeChctl::respond_now` synchronously, which makes `--tree` output identical on every run (WB-005, WB-006). `WB_FAKE_CHCTL=fixtures/scenarios/<name>.toml` runs the real app on a scenario.

## Domain model (`wb-core`)

```rust
pub enum TargetId { LocalClickHouse { project: PathBuf, name: String }, LocalPostgres { project: PathBuf, key: String /* <name>-pg<major> */ },
                    CloudService { org: String, id: String }, CloudPostgres { org: String, id: String },
                    Remote { id: Uuid } }

pub struct Target {
    id: TargetId, display_name: String, kind: Engine /* ClickHouse | Postgres */,
    location: Location /* Local | Cloud { provider, region } | Remote { group } */,
    env: Option<EnvTag> /* dev | test | staging | prod | custom; untagged allowed */, status: Status, version: Option<String>,
    endpoints: Vec<Endpoint> /* protocol, host, port, tls, username */,
    facts: TargetFacts /* replicas, memory, profile, idle, raw_state… — Cloud emits no `tier` */,
    last_refreshed: AppTime /* seconds from poll */, source: Source /* which chctl command produced it */,
}

pub enum Status { Running, Stopped, Starting, Stopping, Idle, Awaking, Provisioning, Degraded, Failed, Unknown, Unreachable }
```

- **Element keys**: `TargetId::key()` percent-encodes `%`, `:` and `/`. Rune's `find` and script `key` treat `/` as a
  path separator, so no dynamic key part may contain one.
- **InventoryStore** holds every target keyed by `TargetId`; the sidebar, fleet view, map and target pickers
  all read it. Refreshes merge by id, so rows keep their keys (Rune animates moves, not replaces).
- **Refresh scheduler**: local status every 5 s while the window is visible, Cloud lists every 30 s (expanded
  organizations only, D-18), a target under a running job every 2–5 s with backoff; everything pauses when the
  window is hidden, Cloud also after a minute unfocused, and refreshes on focus. Per-service facts (ClickPipes,
  lineage, clusters) live 10 minutes in `wb_core::FactsCache`, shared by the Map and Lineage (FU-21). Watching the chctl journal and `.clickhouse/` (CHG-02, WB-047) turns most polling into events.
- **JobRunner**: a `Job` is a named long operation (create service, start, install version, wake) with steps,
  progress, its commands, and a terminal state. The dock's Jobs tab and toasts read it; jobs survive tab
  switches and are listed again after a restart if still pending.
- **ActivityStore**: the merged timeline (see WB-046) — command log, chctl journal, Cloud activity, DDL from
  `system.query_log` — each event with actor, target, time, summary and the source record.
- **Safety policy**: `EnvTag::Prod` targets get `readonly = 2` on queries unless unlocked for the tab (`readonly = 1`
  makes the server reject every other setting in the request, code 164), typed
  confirmation for destructive commands, and a red frame on the editor. Policy lives here, not in views.

## Query transport

The workbench is interactive: it needs streaming rows, progress, cancellation and per-query settings. That makes
queries the one place the app talks to ClickHouse without going through a chctl subprocess per call
([D-03](04-decisions.md)). Connection details still come from chctl.

```rust
#[async_trait]
pub trait QueryTransport: Send + Sync {
    async fn execute(&self, q: QueryRequest) -> Result<QueryStream, QueryError>; // rows + progress events
    async fn cancel(&self, query_id: &str) -> Result<(), QueryError>;
    fn capabilities(&self) -> Caps; // progress? cancel? multi-statement? settings?
}

pub struct QueryRequest { sql: String, kind: StatementKind, tag: Option<&'static str> /* app queries get a chwb marker */, database: Option<String>,
                          query_id: String /* uuid */, session: Option<SessionId> /* SET persists per tab */,
                          settings: BTreeMap<String, String>, params: BTreeMap<String, String> /* {name:Type} */,
                          format: Format /* JSONCompactEachRowWithNamesAndTypes or …WithProgress */,
                          max_rows: usize, readonly: bool }
```

| Transport | For | Connection from | Progress / cancel |
| --- | --- | --- | --- |
| `HttpDirect` | Local servers, remotes, Cloud services where the user supplied a password | local: `local clickhouse list --json` (ports); remote: the registry; cloud: `service get --json` endpoints + keychain password | Progress lines in the body via `JSONCompactEachRowWithProgress` (servers ≥ 25.1), else polling `system.processes` by `query_id`; cancel = `KILL QUERY WHERE query_id = …` on a second connection |
| `ChctlQueryApi` | Cloud services with no password (OAuth or API key only) | `clickhousectl cloud service query ID --queries-file - --no-auto-enable --format …`, SQL on stdin | Elapsed only; cancel = kill the subprocess (the SQL may still complete — shown as such). No settings, so prod read-only is enforced client-side (WB-049) until CHG-07 |

Progress does **not** come from `X-ClickHouse-Progress` headers: ClickHouse sends them in the response head until the
body starts, HTTP clients only hand back a complete head, and hyper rejects heads over 100 headers, which a long query
passes in about ten seconds. The app's own queries carry a leading `/* chwb:<kind> */` comment so Connections and
Activity can tell them apart on every transport.

- Rows decode incrementally from `JSONCompactEachRowWithNamesAndTypes` into a column-typed `ResultSet`
  (`Vec<Column>` of typed vectors, not `Vec<Vec<String>>`), so a 1M-cell result is cheap to keep and to render.
- The app caps a result at a configurable row count (default 100 000), client-side plus `KILL QUERY` (not
  `result_overflow_mode`, which also cuts subqueries and remote shards), and says so. Export re-runs the query with a
  server-side `FORMAT CSV|TSV|JSONEachRow|Parquet` streamed straight to a file (`INTO OUTFILE` is a client feature,
  not part of the HTTP interface).
- A statement splitter (ClickHouse-aware: strings, quoted identifiers, comments, `;` in lambdas) powers
  "run statement under cursor" and multi-statement runs.
- Postgres targets get a minimal `PsqlTransport` later (out of the prototype's core path).

## Threading

- The UI thread runs Rune views and handlers only. Nothing blocks it: Rune warns when a handler or `poll`
  waits 8 ms.
- A Tokio multi-thread runtime (2–4 workers) owns subprocesses, HTTP, polling and the bridge. It talks to the UI
  through channels plus a Rune waker; `poll()` drains them and returns `true` only if visible state changed.
- Keystroke-driven lookups (completion, palette search, schema filter) use `rune::Latest<T>` so only the newest
  answer lands.
- Terminal: a reader thread per PTY feeds the VT backend in chunks of at most 64 KiB and wakes the UI at most once a
  frame; `poll` copies only damaged rows. Each visible row is one memoized element (`rune::memo` on the row's
  version) of `rich` text runs over background rects, and the cursor is a `Live` rect, so a frame with two changed
  rows rebuilds two rows (WB-041). The scrollback is never built.

## Persistence (`~/.clickhouse/workbench/`)

Sits next to clickhousectl's own global files; nothing goes in a project's `.clickhouse/` except opt-in files the
user asks for (a context file for agents, `.sql` files they save).

| File | Holds |
| --- | --- |
| `settings.toml` | Preferences, chctl path, theme, polling intervals, default row limit, map renderer |
| `workspace.json` | Open tabs (incl. unsaved query buffers and terminal tab list, never processes), pane widths, last selected target, open projects, the palette's recent picks |
| `jobs.json` | Pending jobs, so polling resumes after a restart (WB-010) |
| `consumers.toml` | Client groups pinned as named consumers (WB-037) |
| `compare-pairs.toml` | Remembered compare pairs (WB-039) |
| `remotes.toml` | Self-hosted targets (until CHG-03 moves this into chctl) — no secrets |
| `env-tags.toml` | Environment tags per `TargetId` |
| `history/<target-hash>.jsonl` | Query history per target |
| `commands.jsonl` | The app's own command log (rotated) |

Secrets (remote passwords, Cloud service passwords the user pastes) live in the OS keychain via the keyring
ecosystem (`keyring-core` plus the platform store), under `password/<TargetId key>` (WB-048). There is one secret type, `wb_chctl::Secret` (zeroized, redacting
`Debug`/`Display`); every crate uses it. Never in these files, never in logs, never in the context bridge.

## Context bridge (`wb-bridge`)

A local MCP server over a unix socket (`~/.clickhouse/workbench/bridge.sock`, mode 0600) that agent harnesses
started from the embedded terminal get in their MCP config. Harnesses launch MCP servers as stdio subprocesses, so the
config points at `wb-bridge-stdio` (a `[[bin]]` of `wb-bridge`, shipped next to `chwb`), a small shim that connects to the socket with a per-session token. `wb-bridge` depends
only on `wb-core`; schema, lineage and results come through a `ContextProvider` trait that `wb-app` implements. Read tools return the context snapshot (selected
target, open tab SQL, last result summary, schema of the selected target, lineage summary, recent activity).
Action tools ask the app to do UI things (open a query tab with SQL, focus a target, show the lineage graph,
show a diff) — never to run mutating operations: agents run chctl themselves, with its own permissions and
auth, and the app sees the result through refresh and the journal.

## Testing strategy

| Layer | How |
| --- | --- |
| Non-UI crates | Unit tests on fixtures; property tests for the splitter and decoder; lineage extraction on recorded `system.tables` |
| chctl models | Decode test per fixture; fixtures re-captured by `scripts/capture-fixtures.sh` against a real local server |
| UI logic | `rune::Runtime` in-process tests: `find(key)`, pointer and key events, assertions on state and `presented` rects |
| Screens | Every screen has named scenes (`AppSpec::scenes`) over `FakeChctl` scenarios; `--snap` PNGs  checked by a reviewer agent; `--tree` JSON asserted for keys, roles and text |
| Flows | `--script` JSON walkthroughs (create server → run query → see results) over scenarios, asserted by tree at marks |
| Live | A manual checklist per milestone against a real local server and a real Cloud org; never in automated runs |
