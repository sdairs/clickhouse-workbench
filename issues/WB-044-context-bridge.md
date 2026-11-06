# WB-044 — Context bridge (MCP over a unix socket)

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M4 | wb-bridge, wb-app | L | WB-006, WB-025 | WB-045, WB-051 |

## Summary

A local MCP server inside the app, reachable on `~/.clickhouse/workbench/bridge.sock`, plus a tiny stdio shim
binary (`wb-bridge-stdio`) that agent harnesses launch from their MCP config. Agents get read-only context (what the
person is looking at, schema, the open query, a bounded result summary, lineage, recent activity) and UI-only
actions (open a query tab, focus a target, show lineage or a diff). It never mutates infrastructure and never
returns secrets. An opt-in `.clickhouse/workbench/context.md` covers harnesses without MCP.

## Why

D-06: every harness speaks MCP, so one bridge serves ClickCode, Claude Code, Codex and OpenCode. Agents stop asking
"which service?" and humans can point at something in the app and say "this one". Mutations stay with chctl and the
agent's own credentials, so the bridge adds no power ([00-vision.md](../design/00-vision.md) principle 5).

## User stories

- As an agent supervisor, I select `prod-eu`, ask Claude "why is this query slow?", and it reads the open SQL and
  the last result's stats without me pasting anything.
- As an agent, I call `open_query_tab` with a migration so the human can review it before anyone runs it.
- As an operator, I know that an agent using the bridge can't see prod rows unless I allowed it for that session.

## Behaviour

**Socket.** On Tokio start (`on_ready`), create `~/.clickhouse/workbench/` (0700), then bind `bridge.sock` and
chmod 0600. If the path exists: connect to it; refused → stale, unlink and bind; accepted → another instance owns
it, so run without a bridge and say so in Settings (`bridge/status`). Each connection is checked with
`getpeereid` (peer uid must equal ours), then must send a hello line within 2 s:
`{"wb_hello":{"v":1,"session":"<uuid>","token":"<hex>"}}`. The token is 32 random bytes per terminal session,
minted by WB-045, compared in constant time, revoked when the session closes (its connections drop). The token
doesn't defend against same-user processes (0600 + uid already does what can be done); it ties every call to a
session for attribution, per-session policy and revocation. After the hello the connection carries MCP JSON-RPC
2.0, one message per line (the MCP stdio framing).

**Shim.** `wb-bridge-stdio` (a `[[bin]]` of `wb-bridge`, no Rune, starts in milliseconds) reads
`WB_BRIDGE_SOCKET`, `WB_BRIDGE_SESSION`, `WB_BRIDGE_TOKEN` from its env, connects (retrying for 2 s), sends the
hello and then copies stdin→socket and socket→stdout byte for byte. If the app isn't running it prints
"ClickHouse Workbench is not running (no bridge at …)" to stderr and exits 1, which harnesses show as a failed
MCP server. Shipped next to the app binary (`Contents/MacOS/wb-bridge-stdio`, WB-050); in dev, `target/<profile>/`.

**MCP server.** Implements `initialize` (protocol version negotiation: offer the newest the SDK supports, accept
`2025-11-25` (newest), `2025-06-18`, `2025-03-26`, `2024-11-05`), `tools/list`, `tools/call`, `ping`; capabilities `{ "tools": {} }`;
`serverInfo { name: "clickhouse-workbench", version }`; `instructions`: three sentences saying these tools read the
workbench's view and drive its UI, that infrastructure changes are made with `clickhousectl` (whose commands the
tools quote), and that results are summaries. Use the `rmcp` crate if it can serve over an arbitrary
`AsyncRead + AsyncWrite` pair at the pinned version; otherwise a hand-written ~300-line JSON-RPC loop (tools only).
Every tool returns `structuredContent` (the JSON below) and the same JSON as one `text` content block; responses
are capped at 64 KiB (long strings such as SQL and lists truncate and set `"truncated": true`). Tool errors are `isError: true` results with
`{"code": "...", "message": "..."}`; codes: `not_found`, `target_unreachable`, `target_idle` (never wakes a Cloud
service), `not_available` (feature not built yet), `denied` (policy), `invalid_argument`, `rate_limited`.

**Snapshot, not UI state.** The UI thread publishes an immutable `Arc<ContextSnapshot>` (an `arc_swap` or Tokio
`watch` channel) when the selection, tabs, active target, results or inventory change, at most every 100 ms. Read
tools answer from it; tools that need IO (`get_schema` for a non-selected target, `get_lineage_summary`) go through
a `ContextProvider` trait implemented in `wb-app` (it uses wb-query and wb-lineage, which `wb-bridge` must not
depend on). Action tools send a `BridgeAction` over a channel that `poll` drains on the UI thread.

**Policy (wb-bridge `policy.rs`, the only place these rules live).**

| Rule | Detail |
| --- | --- |
| Never mutates | No tool runs chctl, SQL, or any lifecycle action. `open_query_tab` opens; it never runs, even on non-prod. |
| Never secrets | No passwords, API keys, tokens, `.env` contents, keychain entries. SQL and DDL pass through WB-048's redactor (secret literals in `s3()`, `url()`, `mysql()`, `postgresql()`, engine settings) before leaving; server-side `SHOW CREATE` masking is relied on and not trusted alone. |
| Prod rows | Targets tagged `prod`: schema, DDL (redacted), sizes, row counts and result *summaries* are allowed; result *rows* are denied unless the session's "Share prod result rows" toggle is on (off by default, per session, shown in the session inspector). |
| Bounded | Rows only when asked (`sample_rows`, max 50, cells cut at 200 chars); schemas capped at 500 tables / 200 columns per table; DDL only on request for ≤ 50 tables. |
| Never wakes | Idle or stopped Cloud services answer from cached data with `"stale": true`, or `target_idle`. |
| Rate limit | Action tools: 10 per 10 s per session; each shows a toast "claude · acme opened a query tab" with Undo where it applies. Actions never move keyboard focus out of the terminal. |

**Context file.** Per project, off by default (project context menu "Write agent context file", key
`bridge/context-file`). While on, `.clickhouse/workbench/context.md` is rewritten atomically (temp + rename),
debounced 2 s, from the snapshot: header saying it is generated and how to turn it off, project, selected target
(with its chctl commands), targets in this project, the open query (redacted), schema summary of the selected
target (≤ 32 KiB), recent activity (10 lines). Never rows, never secrets. Turning it off deletes the file.

## Data and commands

No chctl commands are run by the bridge itself. Targets are named by WB-006's `TargetId::key()` string
(`"<kind>:<pct-enc part>[:<part>]"`, parsed with `TargetId::from_key`); tools also accept a display name when it
is unambiguous, and say which key they resolved it to.

```rust
pub struct BridgeServer; impl BridgeServer {
    pub async fn start(path: PathBuf, snap: watch::Receiver<Arc<ContextSnapshot>>, provider: Arc<dyn ContextProvider>,
                       actions: mpsc::Sender<ActionRequest>, sessions: SessionTokens) -> Result<Self, StartError>; }
/* ActionRequest { session, label, action: BridgeAction, reply: oneshot::Sender<Result<ActionReply, ToolError>> }:
   action tools answer `{ "tab": id }`, which only the UI thread knows. StartError::Owned = another instance. */
pub struct SessionTokens; impl SessionTokens { pub fn mint(&self, s: SessionId) -> Token; pub fn revoke(&self, s: SessionId); }
pub struct ContextSnapshot { pub app_version: String, pub project: Option<PathBuf>, pub active_target: Option<TargetSummary>,
    pub selection: Selection /* Target | Table{target,db,table} | GraphNode | ActivityEvent | None */,
    pub tabs: Vec<TabSummary>, pub active_tab: Option<TabId>, pub open_queries: Vec<OpenQuery>,
    pub last_results: Vec<ResultSummary> /* per query tab, rows held separately, capped */, pub targets: Vec<TargetSummary>,
    pub recent_activity: Vec<ActivitySummary>, pub generated_at: SystemTime }
pub struct TargetSummary { pub id: String, pub name: String, pub engine: String, pub location: String, pub env: String,
    pub status: String, pub version: Option<String>, pub endpoints: Vec<EndpointSummary> /* host, port, protocol, tls */,
    pub chctl: Vec<String> /* e.g. "clickhousectl local client default" (cwd noted) */ }
#[async_trait] pub trait ContextProvider: Send + Sync {
    async fn schema(&self, t: &TargetId, db: Option<&str>, ddl: bool) -> Result<SchemaSummary, ToolError>;
    async fn lineage(&self, t: &TargetId, db: Option<&str>) -> Result<LineageSummary, ToolError>; }
pub enum BridgeAction { OpenQueryTab { target: TargetId, sql: String, title: Option<String> }, FocusTarget(TargetId),
    ShowLineage { target: TargetId, database: Option<String>, node: Option<String> }, ShowDiff(DiffRequest) }
```

Tools (input schemas; all `"additionalProperties": false`):

| Tool | Input schema | Returns |
| --- | --- | --- |
| `get_context` | `{}` | project, active target, selection, tab list, caller's session, counts; ≤ 8 KiB |
| `get_selected_target` | `{}` | `TargetSummary` + facts (replicas, memory, profile, idle) or `null` |
| `list_targets` | `{"location":{"enum":["local","cloud","remote"]},"env":{"type":"string"},"status":{"type":"string"}}` | `TargetSummary[]` |
| `get_schema` | `{"target":{"type":"string"},"database":{"type":"string"},"include_ddl":{"type":"boolean","default":false},"table_filter":{"type":"string"}}`, required `target` | databases → tables (engine, rows, bytes, columns[name,type], ddl?) |
| `get_open_query` | `{"tab":{"type":"string"}}` (default: active query tab) | sql (redacted), target, cursor statement, selection, dirty, file path, other open query tabs |
| `get_last_result_summary` | `{"tab":{"type":"string"},"sample_rows":{"type":"integer","minimum":0,"maximum":50,"default":0}}` | columns, row_count, truncated, elapsed, read_rows/bytes, memory, error code/message/position, rows? |
| `get_lineage_summary` | `{"target":{"type":"string"},"database":{"type":"string"}}`, required `target` | node counts by kind, sources, MVs (from → to), targets; ≤ 300 nodes |
| `get_recent_activity` | `{"limit":{"type":"integer","minimum":1,"maximum":200,"default":50},"since":{"type":"string","format":"date-time"},"target":{"type":"string"},"actor":{"type":"string"}}` | events: time, actor, target, kind, summary, command or SQL (redacted) |
| `open_query_tab` | `{"target":{"type":"string"},"sql":{"type":"string","maxLength":200000},"title":{"type":"string"}}`, required `target`,`sql` | `{ "tab": id }` |
| `focus_target` | `{"target":{"type":"string"}}`, required | `{ "ok": true }` |
| `show_lineage` | `{"target":{"type":"string"},"database":{"type":"string"},"node":{"type":"string"}}`, required `target` | `{ "tab": id }` |
| `show_diff` | `{"left":{"$ref":"#/$defs/side"},"right":{"$ref":"#/$defs/side"}}`, required both; `side` = oneOf `{"target","database","object"}` (schema compare, WB-039) or `{"text","title"}` (text diff tab) | `{ "tab": id }` |

`get_lineage_summary` returns `not_available` until WB-034/035 merge, `get_recent_activity` until WB-046,
`show_diff` with targets until WB-039; `get_last_result_summary` needs WB-026's `ResultSet`.

## UI

Settings section (key `bridge/settings`): status (`bridge/status`: listening / owned by another instance / error),
socket path, connected sessions (`bridge/session/<id>`) with last call time and call count. Session inspector
toggle `bridge/prod-rows/<session-id>`. Toasts for actions (`toast/bridge-<n>`, toast keys never hold `/`). Scenes: `bridge-settings-listening`,
`bridge-settings-conflict`, `bridge-action-toast`.

## Acceptance criteria

- [ ] Socket is created 0600 in a 0700 dir; a stale socket is replaced; a live one is not stolen; a connection
      without a valid hello in 2 s, a wrong token, or a revoked session is closed. Check: unit tests (tempdir).
- [ ] An MCP conformance test drives the shim as a subprocess over stdio: `initialize` → `tools/list` (12 tools,
      schemas validate as JSON Schema) → each tool called against a fixture snapshot. Check: integration test.
- [ ] Policy table tests: prod target → `sample_rows: 10` denied until the session toggle is on; SQL containing
      `s3('…','KEY','SECRET')` comes back redacted; idle Cloud target → `target_idle` with no transport call;
      11th action in 10 s → `rate_limited`. Check: unit tests with a fake provider.
- [ ] No tool can reach a code path that runs chctl or SQL with side effects: `wb-bridge` has no dependency on
      `wb-chctl`/`wb-query`, and `ContextProvider` exposes only read methods. Check: `cargo tree` assertion test.
- [ ] `open_query_tab` opens a tab with the SQL, doesn't run it, keeps terminal focus, and shows a toast.
      Check: `rune::Runtime` test + `--tree` on `bridge-action-toast`.
- [ ] Responses over 64 KiB truncate with `"truncated": true`. Check: unit test with a 5 000-table schema.
- [ ] Context file: on → written within 2 s of a selection change, atomic, contains no rows and no fixture secrets;
      off → deleted. Check: unit test on a tempdir project.
- [ ] Scenes render and are reviewed (`--snap`).

## Out of scope

Harness launch and MCP config generation (WB-045); MCP resources/prompts; tools that run queries or chctl; bridges
for agents started outside the app (a "copy MCP config for an external agent" button is a follow-up); Windows named
pipes.

## Files

- `workbench/crates/wb-bridge/` — `src/lib.rs`, `socket.rs`, `hello.rs`, `mcp.rs`, `tools/{context,targets,schema,
  query,results,lineage,activity,actions}.rs`, `snapshot.rs`, `policy.rs`, `context_file.rs`,
  `src/bin/wb-bridge-stdio.rs`, `tests/`.
- `workbench/crates/wb-app/src/features/bridge/` — `mod.rs` (snapshot publisher, action drain), `provider.rs`,
  `settings.rs`.
- Registration points: `features/mod.rs`, `scenes.rs`; the session inspector hook from WB-042/045 (one line).

## Notes

- The four tools that need WB-026, 034, 039 and 046 return `not_available` until those land, so they are not hard
  dependencies (README note).
- The crate table says `wb-bridge` depends only on `wb-core`; the `ContextProvider` trait keeps it that way.
- Socket path length: macOS `sun_path` is 104 bytes; `$HOME` paths are well under, but fail clearly if not.
- MCP spec: modelcontextprotocol.io (stdio transport = newline-delimited JSON-RPC). Re-check the current protocol
  version and `rmcp` API when building.

## Log


- 2026-11-06 — merged. Landed: wb-bridge — socket at `WB_HOME/bridge.sock` (0700 dir, 0600 socket, peer-uid check,
  2 s hello), per-session 32-byte tokens (constant-time compare, revoke, prod-rows toggle, 10-per-10 s action limit),
  hand-written MCP JSON-RPC (2025-11-25 down to 2024-11-05), 12 tools with schema-checked args, `policy.rs` (SQL secret
  redaction plus WB-048's Redactor, prod rows denied unless toggled, never wakes an idle target, 64 KiB / 8 KiB caps
  that also cut long strings), the context file, and the std-only `wb-bridge-stdio` shim tested by a scripted MCP
  client; wb-app `features/bridge` — server on the worker runtime, throttled snapshot publisher, action drain
  (open_query_tab never runs SQL, focus_target, show_diff, Undo toast), the Settings tab, 3 actions, 7 scenes. Doc
  drift: the shim is `wb-bridge-stdio`, not `chwb mcp` (01-architecture and the catalogue title updated);
  `BridgeServer::start` takes an `mpsc::Sender<ActionRequest>`; toast key `toast/bridge-<n>`. Verifier round 1 (string-
  heavy payloads broke the cap; now redact before cap) fixed; passed round 2.
  Merge-time fix (orchestrator): WB-042 merged first and made `terminal::State.view` an accessor (one view per tab), so
  the bridge scene and tests now use `terminal.view()` / `view_mut()`.
- 2026-11-06 — post-merge fix (orchestrator): WB-026 merged first and renamed the unrun tab's results placeholder key
  from `query/results-empty` to `results/empty`; `tests/bridge_tree.rs` now looks for the new key.
