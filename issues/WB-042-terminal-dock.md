# WB-042 — Terminal dock: tabs, cwd, profiles, links

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M4 | wb-term, wb-app | M | WB-041-B | WB-045, WB-051, WB-052 |

## Summary

Turns WB-041's single terminal view into the dock's Terminal tabs: new shells with cwd = the selected project, a
profile list, titles, link detection with ⌘-click, find in scrollback, a confirmation before closing a running
process, and a tab list that survives restarts (the processes don't).

## Why

The dock is where a supervisor keeps an agent and a spare shell side by side with the command log
([02-ux.md](../design/02-ux.md), Window and Terminal and agents). Profiles are the hook WB-045 uses to add agent
harnesses; links and find make terminal output something you can act on.

## User stories

- As a builder, I press ⌃⇧\` and get a shell in `~/acme` because that project is selected.
- As an agent supervisor, I ⌘-click `migrations/001.sql:12` in the agent's output and it opens in a query tab.
- As anyone, I close a tab running `claude` and the app asks first; I reopen the app and my tabs are listed.

## Behaviour

**Tabs.** The dock's row (owned by WB-003) has one **Terminal** item after Command log and Jobs (with a `●` badge
when a tab off screen has news); the item holds its own tab strip, one tab per session: `[claude · acme ✕] [● zsh]
[Login shell · acme ✕ 1] [+] [▾]`. (WB-003's `DockItem` has only a title and a badge, so close buttons, drag, rename
and `+` live in the terminal's strip, as in VS Code's terminal panel.) A tab shows its title, a dot for activity while
unfocused (output since last viewed), a bell badge (BEL/OSC 9), and an exit marker (`✓` code 0, `✕ n` otherwise).
Title = sanitised OSC 0/2 title (control chars dropped, 80 chars max), else `<profile> · <cwd basename>`.
Tabs reorder by drag and rename by double-click (user names win over OSC titles).

**New session.** A `+` button opens the profile menu; ⌃⇧\` starts the default profile. Shortcuts scope by focus:
while a terminal has focus, ⌘T opens a new terminal tab, ⌘W closes the terminal tab, ⌘⇧[ / ⌘⇧] switch terminal
tabs, ⌘F finds; elsewhere those keys keep their main-pane meanings (02-ux). ⌘K stays the palette everywhere (it is
one of the app's reserved chords, with ⌘T, ⌘W, ⌘1…⌘9, ⇧⌘B, ⌥⌘I and ⌃\`; every other key goes to the focused
terminal); "Clear" and "Clear scrollback" are in the context menu and palette instead.

**cwd.** The selected target's project directory if it is local, else the active project, else `$HOME`. The
session tracks OSC 7 updates from the shell for link resolution and for "New tab here".

**Profiles.** `TerminalProfile { id, name, program, args, env, cwd_rule, icon, kind: Shell | Agent }`. Built-ins:
*Login shell* (`$SHELL -l`, default), *zsh* / *bash* / *fish* when listed in `/etc/shells` and present. Users add
custom profiles in `settings.toml` (`[[terminal.profiles]]`). WB-045 registers agent profiles into the same
`ProfileRegistry`. Every session spawns through the login shell (`$SHELL -l -c 'exec <program> <args>'`) so it gets
the user's PATH and env even when the app was launched from Finder; `wb_term::shell_env::login_env()` captures
that env once (2 s timeout, falling back to the app's env plus `/opt/homebrew/bin:/usr/local/bin`) for other
users such as WB-045's detection.

**Links.** Three kinds, detected on the row under the pointer while ⌘ is held: OSC 8 hyperlinks (from the
cell's link id), URLs (`https?://` and `file://`, trailing punctuation trimmed), and file paths with optional
`:line[:col]` resolved against the session cwd (absolute, `./`, `../`, `~/`, or relative segments that exist on
disk — existence is checked off the UI thread with `rune::Latest`, cached per cwd). Hovering with ⌘ held underlines
the link and shows the pointer cursor and the target in a `.help` tooltip; ⌘-click opens it: `http(s)` with
`tx.open_url`; `.sql` files open in a query tab on the active target (WB-025); other files and `file://` open
with the system handler through the `platform` module (`open` on macOS; Rune's `open_url` refuses `file:`).
Plain click never opens a link (it would collide with TUI mouse reporting). OSC 8 links to other schemes are shown
but refused with a toast.

**Find.** ⌘F over a focused terminal opens a find bar above it: a `TextInput`, match case and regex toggles,
"3 of 17", previous/next (⇧↩ / ↩), Escape closes and returns focus. Search runs over scrollback + screen through
`VtBackend::find` on a worker (`rune::Latest`, 80 ms debounce), capped at 1 000 matches ("1000+"); next/previous
scroll the viewport to centre the match; matches in view are highlighted (current one stronger). An invalid regex
shows inline and searches nothing. New output keeps match positions (buffer coordinates) but marks the count stale
until the next query change or ↩.

**Close confirmation.** Closing a tab, ⌘W, or quitting the app checks each session: *running* when the PTY's
foreground process group isn't the session's top-level shell (`Pty::foreground_process_group`), or when the
session is an agent profile whose process is alive. Running sessions get a `Dialog`: "Terminate claude in
‘claude · acme’?" with Terminate (destructive) and Cancel; quitting lists all running sessions in one dialog. Rune's `App::on_close` can't veto a close, so the confirmed
quit is the palette's "Quit Workbench" (`terminal.quit`); ⌘Q and the window's close button still quit at once,
hanging every session up.
Terminate = `Pty::hangup` (SIGHUP to the group, SIGKILL after 2 s). Idle shells close without asking.

**Persistence.** `workspace.json` (WB-007) stores the tab list: profile id, title (if renamed), cwd, order, and
which was focused. Never scrollback (it can contain secrets) and never env values. After a restart, tabs come back
*dormant*: a shell profile starts when its tab is first shown; an agent profile shows "Session ended when the app
quit — Start again" with a Start button (agents never auto-launch). Profiles that no longer exist show
"Profile missing" with a Remove action.

**Errors.** Spawn failure (shell missing, cwd gone) shows the error inside the tab with "Retry in $HOME". A
session whose child exits keeps its grid; the tab offers Restart and Close.

## Data and commands

No chctl commands. Types (in `wb-app/src/features/terminal/`, except where noted):

```rust
pub struct SessionId(pub Uuid);
pub struct TerminalSession { pub id: SessionId, pub profile: ProfileId, pub title: Title, pub cwd: PathBuf,
                             pub state: SessionState, pub view: Option<TermView> /* owns the Pty */, pub started_at: SystemTime }
pub enum SessionState { Dormant, Starting, Running, Exited { code: Option<i32>, at: SystemTime }, SpawnFailed(String) }
pub struct ProfileRegistry { /* built-ins + settings + registered (WB-045) */ }
impl ProfileRegistry { pub fn register(&mut self, p: TerminalProfile); pub fn list(&self) -> &[TerminalProfile]; }
pub struct PersistedTab { pub profile: ProfileId, pub cwd: PathBuf, pub title: Option<String> }  // serde, in workspace.json
// wb-term
pub mod links { pub fn detect(row_text: &str, cells: &[Cell], links: &[Arc<str>]) -> Vec<LinkSpan>;
                pub enum LinkTarget { Url(String), File { path: String, line: Option<u32>, col: Option<u32> } } }
pub mod shell_env { pub fn login_env(timeout: Duration) -> Vec<(String, String)>; pub fn cached() -> &'static [(String, String)]; }
impl SearchQuery { pub fn error(&self) -> Option<String>; }  // the find bar's inline regex error
```

## UI

Element keys: `terminal/tabs`, `terminal/tab/<session-id>`, `terminal/tab/<session-id>/close`, `terminal/new`,
`terminal/new-menu`, `terminal/profile/<profile-id>`, `terminal/find`, `terminal/find/input`,
`terminal/find/count`, `terminal/find/next`, `terminal/find/prev`, `terminal/close-dialog`,
`terminal/dormant/<session-id>/start`, `terminal/link-hover`. Components: rune-kit `Menu`, `Dialog`, `TextInput`,
`IconButton`, `Badge`, `Toast`. Scenes (replayed fixtures): `dock-terminal-tabs` (three tabs, one with
activity dot, one exited), `dock-new-menu`, `dock-find` (matches highlighted), `dock-link-hover`,
`dock-close-confirm`, `dock-dormant-agent`, `dock-spawn-failed`.

## Acceptance criteria

- [ ] New session cwd follows the selected project, then active project, then `$HOME`. Check: unit test of the cwd
      rule over a fake inventory.
- [ ] `links::detect` finds URLs, `path:line:col`, OSC 8 links and rejects false positives (`a/b` without a file,
      version strings `25.10.1`, trailing `).,`) on a table of ≥ 30 rows. Check: unit test.
- [ ] ⌘-click on a `.sql` path opens a query tab with that file; on `https://…` records a URL request
      (`Runtime::take_url_requests`); a plain click sends the click to the PTY as mouse input. Check: `rune::Runtime`.
- [ ] Find over a 10 000-line fixture returns correct counts for literal, case-sensitive and regex queries, caps at
      1 000, and ↩ scrolls the match into view. Check: unit test on the backend + `rune::Runtime` test.
- [ ] Closing a tab whose foreground process isn't the shell shows `terminal/close-dialog`; an idle shell closes
      at once; quitting with two running sessions lists both. Check: `rune::Runtime` with a fake session state.
- [ ] Tab list round-trips through `workspace.json` with no scrollback or env; restored agent tabs are dormant and
      don't spawn until Start. Check: unit test + `--tree` assertion on `dock-dormant-agent`.
- [ ] Focus-scoped shortcuts: ⌘T in a focused terminal opens a terminal tab; ⌘T in the editor opens a query tab.
      Check: `rune::Runtime`.
- [ ] Scenes render and are reviewed (`--snap`).

## Out of scope

Agent profiles, detection, MCP config and sidebar status (WB-045); split panes inside the dock; detaching tabs into
windows; persisting scrollback or reattaching to processes after restart (would need a tmux-like daemon).

## Files

- `workbench/crates/wb-app/src/features/terminal/` — `dock.rs`, `tabs.rs`, `session.rs`, `profiles.rs`,
  `find.rs`, `links.rs` (hover/click), `close.rs`, `persist.rs`.
- `workbench/crates/wb-term/src/links.rs`, `workbench/crates/wb-term/src/shell_env.rs`.
- Registration points: `actions.rs` (new terminal, close terminal, find, clear scrollback — one line each),
  `scenes.rs`, the dock tab registration in WB-003's Feature API, and one field in WB-007's workspace schema.

## Notes

- Foreground-process detection relies on portable-pty's `process_group_leader` (tcgetpgrp) on unix — check it at
  the pinned version; fallback: `libc::tcgetpgrp` on the master fd.
- `login_env` runs `$SHELL -l -i -c 'env -0'` (Zed does the same to recover a Finder-launched app's PATH). Some
  shells print banners on `-i`; parse only after a sentinel line. WB-050 may reuse it to locate chctl.

## Log


- 2026-11-06 — merged. Landed: wb-term `links.rs` (detect/resolve) and `shell_env.rs` (login env with a sentinel and a
  timeout fallback), `SearchQuery::error`, find tests over 10 000 lines; the terminal dock — one "Terminal" dock item
  holding its own tab strip (activity dot, bell, exit marker, close, drag, rename, `+`, profile menu), profiles
  (built-ins, `/etc/shells`, `settings.toml`), cwd from the selected local target's project, then the active project,
  then `$HOME`, ⌘-click links, ⌘F find on a worker (1000+ cap), close confirmation by foreground process group, tabs
  saved in `workspace.json` and restored dormant, focus-scoped chords, 6 actions and 7 scenes. Doc drift fixed here:
  WB-003's `DockItem` has only a title and a badge, so the strip lives inside the item; Rune's `on_close` can't veto,
  so the confirmed quit is the "Quit Workbench" action and ⌘Q still quits at once; `TerminalSession.view` owns the
  Pty. Verifier passed round 1.
