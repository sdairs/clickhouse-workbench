# 04 — Decisions

`Taken` decisions have a reason and can be reopened with a better one. `Open` decisions list options and a
recommendation; build agents treat the recommendation as taken until a person changes it.

| ID | Decision | Status |
| --- | --- | --- |
| D-01 | UI framework: Rune | Taken |
| D-02 | clickhousectl as a subprocess, not a linked library | Taken |
| D-03 | Queries go direct over HTTP where possible; chctl Query API otherwise | Taken (revisit with CHG-01) |
| D-04 | Separate Cargo workspace under `workbench/` | Taken |
| D-05 | Terminal: `alacritty_terminal` only; libghostty-vt dropped | Taken |
| D-06 | Agent context via an MCP context bridge, plus an optional context file | Taken |
| D-07 | Graph layout: own layered layout on a Rune canvas for lineage and the infra map; Mermaid only for "Copy as Mermaid" | Taken |
| D-08 | Remote targets stored by the app until chctl has them | Taken (temporary) |
| D-09 | macOS first | Taken |
| D-10 | Product name: ClickHouse Workbench | Taken |
| D-11 | Async runtime: Tokio | Taken |
| D-12 | Prod safety defaults (`readonly = 2`) | Taken |
| D-13 | Lineage SQL: a small ClickHouse-aware tokenizer, server metadata first | Taken |
| D-14 | Migration direction: the script changes the left target to match the right | Taken |
| D-15 | Terminal grid: memoized rich-text rows, not pixels | Taken (revisit if the budget is missed) |
| D-16 | Theme: ClickHouse dark brand palette, dark only | Taken |
| D-17 | ClickCode is a generic agent profile, no special integration | Taken |
| D-18 | Cloud request budget (one token bucket, shared 429 pause) and one active organization scoping Cloud views | Taken |
| D-19 | UX v2: projects hold local servers and one Cloud organization; no Inspector; terminal agents (`07-ux-v2.md`) | Taken |
| D-20 | Data-plane production safety: no background `system.*` polling on `prod` or idle Cloud targets; explicit intent, bounded queries, local-only auto fingerprinting | Taken |
| D-21 | Hybrid local-to-Cloud promotion: deterministic DDL diffs for simple cases; structured context + "Send to agent" for complex promotions | Taken |
| D-22 | Layered agent supervision and Send-to-Agent: staged context + bracketed paste (no Enter); 3-layer agent→Workbench visibility | Taken |

## D-01 — Rune

Rune gives a GPU-rendered native UI in Rust with the components this app is mostly made of: `shell::SplitView`,
`Sidebar`, virtualized `Table` (100k rows at 0.4 ms/frame) and `Tree` (50k nodes), `diff::DiffView` (split and
unified, word-level), `Markdown` with Mermaid, `TextArea`/`TextInput` with per-frame syntax spans and built-in SQL
highlighting, `Combobox`, `Menu`/context menus, `Dialog`, `Toast`, canvas handlers with `Live` pan/zoom values,
`rune::Latest` for off-thread requests, multiple windows, file dialogs. Most importantly for a swarm build: every
Rune app runs headless — `--snap` PNGs, `--tree` element JSON, `--script` input — and in-process via
`rune::Runtime`, so agents check their own UI work. It is pre-release; we pin a `dev` rev and expect to follow it.

Risks: no terminal widget (we build one, WB-041); no chart component (we draw simple charts, WB-032); no code
editor beyond `TextArea` (enough for SQL tabs; large files are out of scope); API churn (pin, bump deliberately).

## D-02 — clickhousectl as a subprocess

The app's promise is that everything it does is something you or an agent can do with clickhousectl, and that it
shows you the command. A subprocess keeps that literally true, inherits auth, credential precedence, version
management and local discovery exactly, and keeps the app decoupled from chctl's internal crate layout (the CLI is
a binary crate; its JSON output is the documented contract). Cost: ~10–40 ms process start per call, so the app
caches, batches refreshes and limits concurrency to four.

## D-03 — Query transport

Interactive querying needs streaming rows, progress, cancel and per-query settings, and a run every few seconds.
Spawning `clickhousectl` per query and parsing formatted stdout gives none of the progress or cancel semantics.
So: `HttpDirect` (ClickHouse HTTP interface) for local, remote and password-backed Cloud targets, with connection
details from chctl; `ChctlQueryApi` for Cloud services with no password. Live progress comes from progress rows in
the body (`JSONCompactEachRowWithProgress`, servers ≥ 25.1) or from polling `system.processes`, not from HTTP
progress headers (they arrive only in the response head, and long queries overflow hyper's 100-header limit).
Revisit when CHG-01 exists: if chctl
grows a structured, streaming query command with progress, the app can route all queries through it.

## D-04 — Separate workspace

Rune pulls wgpu, winit, Parley and more; the terminal pulls a VT stack. None of it belongs in clickhousectl's
lockfile, `cargo audit` gate, MSRV, CI classifiers or release. `workbench/Cargo.toml` is its own workspace and the
root manifest lists `workbench` under `exclude`.

## D-05 — Terminal emulator

| Option | For | Against |
| --- | --- | --- |
| `alacritty_terminal` (Rust) | Pure Rust, mature, used by Zed's terminal; grid + damage API; no build tooling | We render cells ourselves (true for all options); some escape-sequence gaps vs Ghostty |
| libghostty-vt (Zig, C API) | Very correct VT parsing, Kitty graphics and keyboard protocols, fast | Zig toolchain in the build, C FFI, young embedding API |
| `vt100` crate | Tiny | Too incomplete for full-screen TUIs |

**Taken**: `alacritty_terminal` behind a `VtBackend` trait (WB-041). libghostty-vt is dropped (2026-11-07): no spike,
no `ghostty` feature, no Zig in any build. WB-043 kept only its backend-generic fixture suite, the xterm compat
fixtures and the benches, all run against alacritty.

State of libghostty-vt on 2026-11-06: usable today from Zig and C on macOS, Linux, Windows and wasm, with a full C
API (write/resize, render state with per-row dirty tracking, key/mouse/paste encoders, selection, search, OSC
callbacks incl. OSC 52 and OSC 133 prompt marks), released as `vt-X.Y.Z` tags; signatures still in flux before 1.0;
building needs an exact Zig minor (0.17.x for vt 0.1) plus C++ SIMD deps; third-party Rust bindings
(`libghostty-vt-sys`, pre-1.0) download Ghostty source at build time unless pointed at a local tree. OSC 133 prompt
marks would make "agent waiting for input" detection exact, which is the strongest reason to switch later. Either way, rendering is ours: a monospace cell grid
drawn with Rune text runs, batched per row and style.

## D-06 — Agent context

Harnesses differ (Claude Code, Codex, OpenCode, ClickCode) but all speak MCP. A local MCP server over a
unix socket is the one integration they share. It exposes read-only context and UI-only actions; it never proxies
mutations, so an agent's power stays exactly what its own chctl credentials give it. For harnesses without MCP, the
app can write `.clickhouse/workbench/context.md` on request.

## D-07 — Graph layout (open)

Mermaid via `rune-mermaid` would draw a lineage flowchart in a day, but it is a static diagram: no throughput on
edges, no incremental updates, limited interaction. **Taken**: our own small layered layout in `wb-lineage`
(rank by role then longest path, order layers by barycentre to cut crossings, straight or orthogonal edges) drawn
on a canvas with `Live` pan/zoom, for both lineage and the infra map. Mermaid is not a v0 for the map after all:
`rune-mermaid` gives hover but no node presses, caps a diagram at 400 items and keeps its layout private. It stays
as "Copy as Mermaid" and a view-only fallback. Rune shapes have no hit test and no dashed strokes at the pinned rev,
so edges are picked through their label chips (or the inspector) and dashes are drawn as segments.

## D-08 — Remote targets

Self-hosted targets need a home. Long-term it is chctl (CHG-03) so agents see the same inventory. For the
prototype: `~/.clickhouse/workbench/remotes.toml` (no secrets) and the OS keychain for passwords.

## D-09 — macOS first

The author's machine, Rune's most polished shell, the keychain and the unix-socket bridge. Code stays portable
(no `cfg(target_os)` outside a `platform` module).

## D-10 — Name

**ClickHouse Workbench**, binary `chwb`. Names that collide with `clickhouse-client`'s `chc` are out.

## D-11 — Tokio

`reqwest`, `tokio::process` and the MCP server all want it. One multi-thread runtime started in `on_ready`, after
the first frame.

## D-12 — Prod safety

`prod`-tagged targets: queries carry `readonly=2` (reads and `SET` only; `readonly=1` would reject every other
setting in the same request) until the tab is unlocked (a toggle that expires when the tab
closes), destructive chctl actions need the target name typed, Cloud deletes also show what will be lost, Compare
never writes to either side, and the context bridge never exposes prod passwords.

## D-13 — Lineage SQL parsing

ClickHouse stores a view's `as_select` with table names already database-qualified (`FROM ev` is stored as
`FROM lin.ev`; CTE names stay bare), so a lexical pass is enough. Edges come from the server's own columns first:
`dependencies_*` for insert triggers, `target_database/target_table` for MV targets (newer servers; else `TO db.t`,
else the `.inner_id.<uuid>`/`.inner.<name>` table), `loading_dependencies_*` for dictionaries. The tokenizer in
`wb_lineage::sql` finds reads (FROM/JOIN/IN, comma joins, table functions with literal arguments, `dictGet*` and
`joinGet` with a literal first argument) and cross-checks. Rejected: `EXPLAIN QUERY TREE` per view: one round trip
each, and it does schema inference on `s3()`/`url()` (network) and fails on missing tables, exactly the broken cases
lineage must still draw. A select the tokenizer can't read gets an "unparsed select" diagnostic and keeps its
metadata edges. Verified on 24.10–26.9: insert-triggered MVs can't select from `s3()`, refreshable MVs don't appear
in their source's `dependencies_table`, and refreshes create `.tmp.inner_id.*` tables that extraction hides.

## D-14 — Migration direction

"Generate migration" produces DDL that changes the **left** target to match the right, and opens it in a query tab
on the left target only. To promote local schema to prod, put prod on the left (Swap). Nothing runs automatically;
`DROP` is never generated by default.

## D-15 — Terminal grid rendering

Each visible row is one element memoized on the row's version: background rects only where they differ from the
default, `rich` text runs in the system mono family split at wide or non-single-width characters, the cursor a
`Live` rect, selection and search highlights a separate layer. Rune's shaping cache keys on text and spans, so
scrolled rows re-hit it; a fully new 200×60 frame is estimated at 3–4 ms of shaping, inside the 8 ms budget.
Rejected: `Pixels` (we'd rasterise glyphs and upload ~26 MB a frame), Rune's selectable text (terminal selection
spans scrollback and needs block mode). Fallback if the budget is missed: an instanced glyph-atlas compositor effect,
as its own issue.

## D-16 — Theme

ClickHouse's dark brand palette as used on clickhouse.com: page `#131312`, the `neutral-950…200` scale, ClickHouse
yellow `#FAFF69` (hover `#EEF400`, pressed `#9FA300`) with `#161517` ink on it, Inter for text and Inconsolata for
mono. Dark only: no light theme, no system-appearance switch, one snapshot per scene. Values and the token mapping
live in WB-002.

## D-17 — ClickCode

ClickCode is one more agent profile in the launcher (WB-045), configured like any other harness through the generic
MCP config file and environment variables. No ClickCode-specific integration in the prototype.

## D-18 — Cloud request budget and the active organization

Decided with the user on 2026-11-07, after the real app made 370 clickhousectl calls in four minutes on an account
with 9 organizations and about 150 services. 64 of those calls got HTTP 429; the Map alone fired 127 per-service
`cloud clickpipe list` calls in a burst.

- **One request budget.** Every Cloud invocation (any `cloud …` command, including `cloud service query`) takes a
  token from one app-wide token bucket before it is spawned. Identical read invocations in flight are merged. A
  `rate_limited` result pauses all Cloud calls together, using Retry-After when chctl reports it and otherwise
  exponential backoff, and the UI shows one rate-limited state rather than per-call failures. Mutating commands
  queue at the front, are never merged, and are never retried automatically. Local commands are not budgeted.
- **The active organization.** The sidebar has one ClickHouse Cloud section that lists the organizations collapsed.
  An organization's services and Postgres are fetched only once it is expanded or made active, and only expanded
  organizations are polled. Exactly one organization is active, marked in the sidebar. Query target pickers, the
  Map, Fleet's Cloud card and Cloud activity show the active organization only; you switch organization in the
  sidebar. A target that is already open stays usable whatever the active organization is.
- **Per-service fan-out is lazy and cached.** Per-service reads (ClickPipes, lineage and schema queries) run only
  for running services that are on screen or that the person asked for, behind a cap with "Load N more". Results are
  cached per service and shared across features. The Map refreshes slowly (minutes) and has a forced Refresh.

Rejected: concurrency limits per feature (they bound parallelism, not requests per second, and don't add up across
features), and fetching every organization in the background "to be ready".

## D-19 — UX v2: projects

Agreed in a mock-up review on 2026-11-10 and taken as the product direction. A project is a folder plus its local
servers plus at most one Cloud organization and that organization's API key. The sidebar lists projects;
organizations not in a project are "unassigned". The Inspector and dock tabs go away, the project page (Map)
replaces Fleet, and agents stay terminal-based. This replaces the active-organization half of D-18; the request
budget half stands. One organization per project was chosen because an API key is scoped to one organization and
saved per folder, and `clickhousectl 0.6.1`'s `cloud use` (`.clickhouse/context.json`) directly backs that model;
the cost is that one organization's services cannot be split across projects. Full design: `07-ux-v2.md`.

## D-20 — Data-plane production safety

Opening the app or selecting a project must never cause background load on production clusters or wake idle Cloud
services.

- **No background data-plane polling on `prod` or idle Cloud targets.** Workbench never runs background `system.*`
  polling, eager schema scraping, lineage extraction, or `system.query_log` scans on `prod`-tagged targets (or
  idle Cloud services) merely from opening the app, expanding a project, or switching tabs.
- **Explicit user intent, bounded queries, aggressive caching.** Data-plane queries on `prod` run only on explicit
  user action (opening a view or pressing Refresh). All introspection queries on `prod` use bounded queries
  (`LIMIT`, short time windows, and `SETTINGS log_queries = 0, max_execution_time = 5, max_threads = 2`) and cache
  results aggressively across views.
- **Local-only automatic schema fingerprinting.** `WB-047` automatic schema fingerprinting runs on local targets
  (and explicitly opted-in non-prod targets) only — never on `prod` or idle Cloud services.

## D-21 — Hybrid local-to-Cloud promotion (deterministic context + agent execution)

Compare and Migration (`WB-039`, `WB-040`) keep simple deterministic DDL diffs (`CREATE` / `ALTER` between two
schemas, generated into a query tab and never auto-applied per D-14).

We explicitly do **not** over-engineer deterministic Rust translators for complex local-to-Cloud promotion edge
cases: Cloud `SharedMergeTree` engine rewrites, ClickPipes equivalents for local Kafka or S3 table engines,
Postgres CDC pipelines, or IAM/network bring-up. Instead, Workbench deterministically assembles structured local
and target context (schemas, engines, settings, service metadata, diff summary) and hands it off to an agent via
"Send to agent", letting the agent plan and execute the promotion under user supervision.

## D-22 — Layered agent supervision and Send-to-Agent

Agent integration runs in both directions without building a custom chat UI or mutating a user's global harness
configuration.

- **Workbench → Terminal ("Send to agent").** A default agent harness setting selects which terminal profile to
  open or target. Workbench writes deterministic staged context files under
  `.clickhouse/workbench/staged/<id>.md` and injects a reference into the terminal via bracketed paste
  (`\x1b[200~…\x1b[201~`) with **no trailing Enter**, so the user can inspect, edit, or confirm before submitting.
- **Agent → Workbench (three visibility layers):**
  1. **`WB-047` zero-config watchers:** filesystem and state watchers over `.clickhouse/servers/*.json`,
     `.clickhouse/context.json`, `.clickhouse/credentials.json`, the command journal, and local-only schema
     fingerprints (D-20).
  2. **Live subprocess inspection:** `sysinfo`-based inspection of active `clickhousectl` subprocesses running
     under the terminal so Workbench shows in-flight CLI work in real time.
  3. **Ephemeral per-session harness hooks:** where a harness supports session-scoped hook config (for example,
     Claude Code `--settings <tmpdir>/settings.json` invoking `wb-bridge-hook` over `bridge.sock`), Workbench
     wires hooks into a temporary per-session file with zero pollution of the user's global harness configs.
