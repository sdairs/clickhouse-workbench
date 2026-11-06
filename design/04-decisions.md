# 04 — Decisions

`Taken` decisions have a reason and can be reopened with a better one. `Open` decisions list options and a
recommendation; build agents treat the recommendation as taken until a person changes it.

| ID | Decision | Status |
| --- | --- | --- |
| D-01 | UI framework: Rune | Taken |
| D-02 | clickhousectl as a subprocess, not a linked library | Taken |
| D-03 | Queries go direct over HTTP where possible; chctl Query API otherwise | Taken (revisit with CHG-01) |
| D-04 | Separate Cargo workspace under `workbench/` | Taken |
| D-05 | Terminal: `alacritty_terminal` first, libghostty-vt as a spike | Open → recommend alacritty first |
| D-06 | Agent context via an MCP context bridge, plus an optional context file | Taken |
| D-07 | Graph layout: own layered (Sugiyama-style) layout on a Rune canvas; Mermaid only as a v0 fallback | Open → recommend own layout |
| D-08 | Remote targets stored by the app until chctl has them | Taken (temporary) |
| D-09 | macOS first | Taken |
| D-10 | Product name | Open |
| D-11 | Async runtime: Tokio | Taken |
| D-12 | Prod safety defaults | Taken |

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
details from chctl; `ChctlQueryApi` for Cloud services with no password. Revisit when CHG-01 exists: if chctl
grows a structured, streaming query command with progress, the app can route all queries through it.

## D-04 — Separate workspace

Rune pulls wgpu, winit, Parley and more; the terminal pulls a VT stack. None of it belongs in clickhousectl's
lockfile, `cargo audit` gate, MSRV, CI classifiers or release. `workbench/Cargo.toml` is its own workspace and the
root manifest lists `workbench` under `exclude`.

## D-05 — Terminal emulator (open)

| Option | For | Against |
| --- | --- | --- |
| `alacritty_terminal` (Rust) | Pure Rust, mature, used by Zed's terminal; grid + damage API; no build tooling | We render cells ourselves (true for all options); some escape-sequence gaps vs Ghostty |
| libghostty-vt (Zig, C API) | Very correct VT parsing, Kitty graphics and keyboard protocols, fast | Zig toolchain in the build, C FFI, young embedding API |
| `vt100` crate | Tiny | Too incomplete for full-screen TUIs |

**Recommend** `alacritty_terminal` behind a `VtBackend` trait for the prototype (WB-041), with a timeboxed
libghostty-vt spike (WB-043) that implements the same trait. Either way, rendering is ours: a monospace cell grid
drawn with Rune text runs, batched per row and style.

## D-06 — Agent context

Harnesses differ (ClickCode on PyHarness, Claude Code, Codex, OpenCode) but all speak MCP. A local MCP server over a
unix socket is the one integration they share. It exposes read-only context and UI-only actions; it never proxies
mutations, so an agent's power stays exactly what its own chctl credentials give it. For harnesses without MCP, the
app can write `.clickhouse/workbench/context.md` on request.

## D-07 — Graph layout (open)

Mermaid via `rune-mermaid` would draw a lineage flowchart in a day, but it is a static diagram: no throughput on
edges, no incremental updates, limited interaction. **Recommend** our own small layered layout in `wb-lineage`
(rank by role then longest path, order layers by barycentre to cut crossings, straight or orthogonal edges) drawn
on a canvas with `Live` pan/zoom. Use Mermaid as the v0 for the infra map if time is short.

## D-08 — Remote targets

Self-hosted targets need a home. Long-term it is chctl (CHG-03) so agents see the same inventory. For the
prototype: `~/.clickhouse/workbench/remotes.toml` (no secrets) and the OS keychain for passwords.

## D-09 — macOS first

The author's machine, Rune's most polished shell, the keychain and the unix-socket bridge. Code stays portable
(no `cfg(target_os)` outside a `platform` module).

## D-10 — Name (open)

Working name **ClickHouse Workbench**, binary `chwb`. Alternatives: ClickHouse Desk, ClickHouse Studio, Clickdesk.
Names that collide with `clickhouse-client`'s `chc` are out.

## D-11 — Tokio

`reqwest`, `tokio::process` and the MCP server all want it. One multi-thread runtime started in `on_ready`, after
the first frame.

## D-12 — Prod safety

`prod`-tagged targets: queries carry `readonly=1` until the tab is unlocked (a toggle that expires when the tab
closes), destructive chctl actions need the target name typed, Cloud deletes also show what will be lost, Compare
never writes to either side, and the context bridge never exposes prod passwords.
