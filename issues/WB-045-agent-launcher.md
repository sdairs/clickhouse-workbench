# WB-045 — Agent launcher profiles (ClickCode, Claude Code, Codex, OpenCode, Shell)

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M4 | wb-core, wb-app | M | WB-042, WB-044 | WB-046, WB-051 |

## Summary

"New agent session ▾" in the dock and sidebar starts a harness in a terminal tab with cwd = the selected project,
the context bridge in its MCP config, and an actor identity in its environment. Installed harnesses are detected,
ClickHouse agent skills can be installed with `clickhousectl skills`, and running sessions appear under AGENTS in
the sidebar as running / waiting for input / exited.

## Why

The supervisor's loop ([00-vision.md](../design/00-vision.md) item 9, "prototype done") is: launch an agent with
context, watch it work, see what it changed. Each harness configures MCP differently; the app hides that, without
touching the user's own harness config files.

## User stories

- As an agent supervisor, I pick "Claude Code" and it opens in `~/acme` already able to call the workbench tools.
- As a supervisor with three agents, I glance at AGENTS and see which one is waiting for me.
- As a builder, I'm offered ClickHouse skills for the harness I use and see the exact command it runs.

## Behaviour

**Profiles** (registered into WB-042's `ProfileRegistry`, `kind: Agent`):

| Profile | Binary (detect) | Launch argv (after `$SHELL -l -c 'exec …'`) | MCP config | `--agent` for skills |
| --- | --- | --- | --- | --- |
| ClickCode | setting, default `clickcode` | `clickcode` | generic: `WB_MCP_CONFIG` env (below), as any other harness (D-17) | `agents` (universal target) |
| Claude Code | `claude` | `claude --mcp-config <dir>/mcp.json` (+ `--allowedTools mcp__clickhouse_workbench` if pre-approval is on) | `mcp.json` file | `claude` |
| Codex | `codex` | `codex -c 'mcp_servers.clickhouse_workbench.command="<shim>"' -c 'mcp_servers.clickhouse_workbench.env={WB_BRIDGE_SOCKET="…",WB_BRIDGE_SESSION="…",WB_BRIDGE_TOKEN="…"}'` | `-c` overrides (TOML values) — never edits `~/.codex/config.toml` | `codex` |
| OpenCode | `opencode` | `opencode --standalone` with env `OPENCODE_CONFIG=<dir>/opencode.json` | `{"mcp":{"clickhouse_workbench":{"type":"local","command":["<shim>"],"environment":{…},"enabled":true}}}` | `opencode` |
| Shell | login shell | `$SHELL -l` | none launched; `WB_MCP_CONFIG` etc. exported so the person can run a harness by hand | — |

Claude's `mcp.json` is `{"mcpServers":{"clickhouse_workbench":{"type":"stdio","command":"<shim>","args":[],
"env":{"WB_BRIDGE_SOCKET":"…","WB_BRIDGE_SESSION":"…","WB_BRIDGE_TOKEN":"…"}}}}`, without
`--strict-mcp-config` so the user's own servers still load. Users can edit each profile's extra args in
Settings (`[terminal.agents.<id>] args = [...]`, `binary = "..."`, `preapprove_bridge_tools = true`).

**Per-session temp dir.** `$TMPDIR/chwb-sessions/<session-id>/` (0700) holds `mcp.json`, `opencode.json` and a
copy for the generic contract; files are 0600 and removed when the session ends and on app start (sweep dirs whose
session isn't live). The token is minted by WB-044's `SessionTokens` and revoked on exit.

**Environment injected into every session** (agent and Shell):

| Variable | Value | Why |
| --- | --- | --- |
| `WB_SESSION_ID` | session uuid | lets CHG-02's journal (and anything else) tie a chctl run to this tab |
| `CLICKHOUSECTL_SESSION` | same uuid | CHG-02 records it as the journal line's `session`; harmless if chctl ignores it |
| `CLICKHOUSECTL_ACTOR` | `agent:<profile>` for agent profiles (`agent:claude-code`, `agent:codex`, `agent:opencode`, `agent:clickcode`); **unset** for Shell | below |
| `WB_BRIDGE_SOCKET`, `WB_BRIDGE_SESSION`, `WB_BRIDGE_TOKEN`, `WB_BRIDGE_STDIO` | socket path, ids, token, shim path | generic contract |
| `WB_MCP_CONFIG` | path to a Claude-style `mcpServers` JSON | generic contract (ClickCode, hand-run harnesses) |
| `WB_CONTEXT_FILE` | `.clickhouse/workbench/context.md` path when enabled | non-MCP harnesses |

**Who is the actor?** For an agent profile the actor is the agent: commands come from its tool calls, even though a
person started it. chctl invoked by the agent inherits the harness's env through its shell tool, so it sees
`CLICKHOUSECTL_ACTOR=agent:<profile>` and CHG-02 records it as `actor.id`. The Shell profile leaves it unset on purpose: a person
typing there is a human, and an agent the person starts by hand from that shell is still recognised by chctl's own
`is_ai_agent::detect()` (Claude Code sets `CLAUDECODE`, Codex `CODEX_*`, OpenCode `OPENCODE*`), which already
labels chctl's User-Agent `clickhousectl/<v> (agent=claude-code)`. CHG-02's precedence: explicit
`CLICKHOUSECTL_ACTOR` → `is_ai_agent` → `human`, over the vocabulary `human`, `agent:<profile>`, `app:workbench`,
`ci`, `unknown`. The app's own runs keep `CLICKHOUSECTL_ACTOR=app:workbench` (WB-004), and WB-041 strips any
inherited value. Caveat recorded for the UI: in an agent session, commands a person runs
through the harness's own shell escape (e.g. `!` in Claude Code) are labelled agent.

**Detection.** On first open of the menu and on Settings refresh: resolve each binary on the login-shell PATH
(`wb_term::shell_env::login_env`), run `<bin> --version` with a 2 s timeout off the UI thread, show version or
"Not installed — how to install" (a link per harness). Detection results are cached for the app run.

**Skills offer.** The first time a profile with a skills agent id is launched in a project (remembered per project
and profile in `settings.toml`), a non-blocking banner above the terminal offers "Install ClickHouse skills for
Claude Code", showing the exact command: `clickhousectl skills --agent claude --json`, run through WB-004's
`ChctlRunner` with cwd = project (non-TTY, so chctl installs into the project directory; the universal
`.agents/skills` target is always included). "Install globally" adds `--global`. Result: toast with the paths
chctl reports; failure shows the error envelope. ClickCode has no `--agent` value; `--agent agents` installs the universal
target and is offered for it instead.

**Session status** (sidebar dot and tab marker), recomputed on every snapshot poll and on a 1 s `wake_after`
while any agent session runs:
- **exited** — the child has exited (grey `○` for 0, red `✕` with code otherwise).
- **waiting for input** — any of, strongest first: (1) an OSC 9 / OSC 777 notification or BEL since the last
  keystroke (Claude Code's `terminal_bell` / `iterm2` notification channels emit these when it needs input); (2)
  the profile's `waiting_hint` regex matches the cursor row's text (Claude Code: the input box line
  `^\s*│?\s*>\s`, once nothing changed for 1 s, since the box shows while it works too; configurable, may be empty); (3) quiet heuristic: no PTY output for ≥ 3 s (setting) **and** the
  harness has no child processes other than MCP servers (the shim, and children started within 10 s of the harness;
  checked with `sysinfo` on the harness pid) **and** the cursor
  is visible. TUIs animate a spinner while working, so silence is a good signal. Cleared on the next keystroke
  into the session or new non-cursor output.
- **running** — otherwise.
Waiting keeps the green dot (the session is live; waiting is a resting state, so not amber, which is for
transitions) and adds a neutral "needs input" badge, the same word and glyphs in the sidebar and the dock's tab (FU-10), and, when the window isn't focused, a dock badge (Rune has no
app-icon badge API at the pinned rev, so until it does the in-app signals are the dot and WB-042's tab bell).

**Sidebar.** AGENTS section rows: `<profile> · <project basename>`, status dot, elapsed time; click focuses the
tab (opening the dock); context menu: Focus, Stop (WB-042 close flow), Copy MCP config path, Install skills.

**Errors.** Binary missing at launch → tab shows the install hint and a "Choose binary…" file dialog. Bridge not
listening → the session still starts, with a banner "Workbench context unavailable" (the shim fails closed). A
harness that rejects the MCP config shows its own error in the terminal; nothing else is retried.

## Data and commands

`clickhousectl skills --agent <id> [--global] --json` (checked: `--agent` takes `agents, claude, codex, cursor,
opencode, …`; `--all`/`--detected-only`/`--agent` skip the prompt; without `--global` and without a TTY the scope
is the current project directory). Capture a fixture `fixtures/chctl/skills-agent-claude.json` from a scratch
directory. Types (`wb-app/src/features/agents/`):

```rust
pub struct AgentProfile { pub id: &'static str, pub name: &'static str, pub binary: String, pub skills_agent: Option<&'static str>,
    pub actor: &'static str, pub mcp: McpWiring, pub waiting_hint: Option<Regex>, pub extra_args: Vec<String> }
pub enum McpWiring { ClaudeConfigFile, CodexOverrides, OpenCodeEnvConfig, Generic }
pub fn launch_spec(p: &AgentProfile, w: &Wiring /* session, token, socket, shim, context file */,
    at: &Place /* login shell, cwd */, dir: &Path) -> io::Result<wb_term::SpawnSpec>; // writes config files, builds argv + env
pub enum AgentStatus { Running, Waiting { reason: WaitReason }, Exited { code: Option<i32> } }
pub fn status(inputs: &StatusInputs) -> AgentStatus;  // pure: last output, last key, bell/notify, row text, children
pub struct AgentSessionInfo { pub session: SessionId, pub profile: String, pub actor: String, pub project: PathBuf,
    pub pid: Option<u32>, pub started: SystemTime, pub ended: Option<SystemTime> }   // published to wb-core for WB-046
```

## UI

Element keys: `agents/new` (dock and toolbar button), `agents/menu`, `agents/profile/<id>` (with version or
"not installed"), `agents/section`, `agents/row/<session-id>`, `agents/row/<session-id>/avatar/status` (the dot sits in rune-kit's avatar slot),
`agents/skills-offer`, `agents/skills-offer/install`, `agents/skills-offer/global`, `agents/missing/<id>`,
`agents/bridge-unavailable`. Scenes: `agents-menu-detected` (two installed, two missing), `agents-sidebar-states`
(running, waiting, exited 0, exited 1), `agents-skills-offer`, `agents-missing-binary`.

## Acceptance criteria

- [ ] `launch_spec` golden tests for each profile: argv, env (incl. `CLICKHOUSECTL_ACTOR` set for agents, absent for
      Shell, `CLICKHOUSECTL_ACTOR=app:workbench` never leaking), and the written config files parse as JSON/TOML and
      name the shim. Check: unit tests.
- [ ] Live check (a person, once, noted in the Log; never automated): Claude Code, Codex and OpenCode each start
      with the generated wiring and list the 12 `clickhouse_workbench` tools; their own configured servers still load.
- [ ] `status` table test: notify/BEL → Waiting; hint match → Waiting; quiet 3 s + no children + cursor visible →
      Waiting; spinner output every 100 ms → Running; child exit → Exited. Check: unit test with a fake clock.
- [ ] Sidebar AGENTS rows show the four states from `agents-sidebar-states`; clicking a row focuses its tab.
      Check: `--tree` assertion + `rune::Runtime` test.
- [ ] Skills offer runs exactly `skills --agent claude --json` with cwd = project via `FakeChctl`, once per
      project/profile. Check: `rune::Runtime` test asserting the `CommandRecord`.
- [ ] Session temp dirs are 0700, files 0600, removed on exit and swept on start. Check: unit test.
- [ ] Scenes render and are reviewed (`--snap`).

## Out of scope

Writing to `~/.claude.json`, `~/.codex/config.toml` or OpenCode's global config (`claude mcp add` etc.); building a
harness; agent-to-app chat UI; starting agents outside the dock; remote/SSH sessions.

## Files

- `workbench/crates/wb-app/src/features/agents/` — `mod.rs`, `profiles.rs`, `detect.rs`, `mcp_config.rs`,
  `env.rs`, `status.rs`, `sidebar.rs`, `skills.rs`, `banners.rs`, `scenes.rs`, `tests.rs`;
  `workbench/crates/wb-app/tests/agents_tree.rs`.
- `workbench/crates/wb-core/src/agents.rs` — `AgentSessionInfo` registry (small, read by WB-046).
- `workbench/fixtures/chctl/skills-agent-claude.json`.
- Hooks in WB-042's terminal (one statement each): `dock::start` hands real starts to `agents::start`, `dock::view`
  adds `agents::banners` and `agents::session_body`, `input::on_key` counts keystrokes, and `TermView::pid`.
- Registration points: `features/mod.rs`, `state.rs`, `wb-app/Cargo.toml` (`regex`, `sysinfo`), `actions.rs` (one per profile + install skills), `scenes.rs`, the
  sidebar AGENTS section through WB-003's Feature API, `wb-chctl/src/models/mod.rs` (skills model).

## Notes

- **ClickCode** gets no special integration (D-17): it is a profile with the Generic wiring, like a hand-run
  harness. If it later reads a Claude-style `mcpServers` file or emits BEL/OSC 9 when waiting, the existing generic
  paths pick that up without changes here.
- Check at build time: Codex `-c` accepts an inline TOML table for `env` (its help says values parse as TOML);
  OpenCode reads `OPENCODE_CONFIG` (also `OPENCODE_CONFIG_CONTENT`) and merges it with the user's config, and
  `--standalone` is needed so a shared background server doesn't ignore the per-session config; Claude's
  `--allowedTools mcp__<server>` pre-approves a whole server.
- The ~40-line `wb-core/src/agents.rs` registry is here because WB-046 (wb-core) must read sessions without
  depending on `wb-app`.
- Codex's `shell_environment_policy` can filter env for commands the agent runs; `CLICKHOUSECTL_ACTOR` doesn't
  match its default `*KEY*/*SECRET*/*TOKEN*` excludes, but `WB_BRIDGE_TOKEN` does — fine, only the shim needs it,
  and the shim gets it from the MCP config's `env`.

## Log


- 2026-11-07 — merged. Landed: `features/agents/` (ClickCode, Claude Code, Codex, OpenCode and Shell profiles on
  WB-042's registry; per-session 0700 config dir with MCP config and bridge token, revoked and removed on exit, stale
  dirs swept; detection off the UI thread; status observer; AGENTS sidebar, "New agent ▾" menu, banners, skills offer
  via `clickhousectl skills --json`), `wb-core/agents.rs`, `wb-chctl/models/skills.rs`. Tests use fake probers, no
  real harness runs. Drift fixed in the issue (status key, 1 s waiting hint, quiet rule, `launch_spec` args). Passed
  round 1.
