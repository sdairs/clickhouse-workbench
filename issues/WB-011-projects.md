# WB-011 — Projects: open a directory, recents, `local init`

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-core, wb-app | S | WB-006, WB-007 | WB-012, WB-051 |

## Summary

Adds the *project*: a directory the app runs project-scoped clickhousectl commands in. A person opens a
folder with the system folder picker, switches between open projects from the toolbar, reopens recent ones,
and can run `local init` on a folder that has no `.clickhouse/` yet. Defines what the sidebar's "Local · all
projects" section means.

## Why

clickhousectl's local commands use the exact current directory and never search parents. The Builder persona
works in several repositories; without a project concept the app cannot know which `.clickhouse/` to read,
where `.env` files go, or which saved Cloud API key is active (API keys are saved per project, see WB-016).

## User stories

- As a Builder, I open `~/acme` and see its local servers, so I don't `cd` and run `local clickhouse list`.
- As a Builder, I switch to `~/billing` from the toolbar and the inventory, new query tabs and `.env` writes follow.
- As an Agent supervisor, I see every running chctl-managed server on the machine under "all projects", so a
  server an agent started in another repository is not invisible.

## Behaviour

- **Project identity**: `Project { id: ProjectId, path: PathBuf /* canonical */, display: String /* ~/acme */ }`.
  `ProjectId` is the first 12 hex chars of SHA-256 of the canonical path: a short, stable id for the picker's and
  sections' element keys. Target rows keep using WB-006's `TargetId::key()`. Canonicalise with
  `std::fs::canonicalize`; after the first chctl call, prefer `project_scope.path` from its JSON (chctl's own
  canonical form) and re-key if it differs (symlinked folders). Inventory scopes are `Scope::LocalProject { project,
  engine }` and refresh kinds `RefreshKind::LocalProject(path)` (WB-006): opening a project `watch`es its kind, closing
  `unwatch`es it.
- **Open**: toolbar project picker → "Open folder…" (⇧⌘O; ⌘O is WB-025's "Open SQL file") calls `tx.open_folder(FileDialogOptions { title:
  "Open project".into(), .. }, cb)`. Cancel does nothing. A path that is not a directory or not readable shows
  an inline error in the picker. Opening an already-open project just activates it.
- **Open projects** (several at once): each gets one sidebar section "Local · <display>" (rendered by WB-012).
  Exactly one is *active*: it is the `cwd` for every local chctl invocation the app makes on its behalf, for
  Cloud invocations (WB-016), and for `.env` writes. The active project's section is first and bold.
- **Switch**: the picker lists open projects (active checked), then up to 10 recents, then "Open folder…",
  "Initialize this project", "Close project". Selecting an entry activates it; the inventory is not cleared, only
  re-scoped (WB-006 refresh runs for the newly active project at once).
- **Recents**: most-recent-first, cap 10, de-duplicated by `ProjectId`, persisted. A recent whose directory no
  longer exists is shown disabled with "missing" and a "Remove from recents" item; it is never auto-deleted.
- **Close project**: removes its section and its rows from the inventory. Servers keep running (they are
  background processes owned by chctl, not the app). Closing the active project activates the next open one, or
  leaves no active project.
- **No project open**: the Local sidebar area shows one row "Open a project folder…" (key
  `projects/empty/open`); local lifecycle actions are disabled with the tooltip "Open a project first".
  "all projects" still works (it needs no cwd).
- **Initialized?** A project is *initialized* when `<path>/.clickhouse/` exists (a filesystem check, done when
  the project is opened and after `local init`). Not being initialized is not an error: `local clickhouse start`
  bootstraps from zero. The picker shows "Initialize this project" only when it is not initialized.
- **`local init`**: runs as a short Job (WB-010) named "Initialize ~/acme". On success the toast lists the
  created paths (`paths[]`; empty when it was already initialized → "Already initialized"). On failure the
  error envelope's `message` is shown with "Copy command".
- **What "all projects" means**: the sidebar section "Local · all projects" (owned by WB-012) is the output of
  `local clickhouse list --global --json`: **running ClickHouse servers started by clickhousectl anywhere on
  this machine**, found by process discovery, each with its `project` path. It does not include stopped servers
  or local Postgres (chctl's global discovery covers running ClickHouse processes only). Servers whose `project`
  equals an open project are shown in that project's section, not repeated. This issue provides the helper that
  groups global entries by project and matches them to open projects; WB-012 renders it.

## Data and commands

- `local init --json`, cwd = project path → `{ "paths": [".clickhouse/", "clickhouse/", "postgres/"] }`
  (only the top-level paths created by this run; captured from chctl 0.5.0). Errors: `io_error` (envelope,
  `"Local I/O operation failed"`). WB-010's runner keeps no stdout, so the projects feature taps the jobs
  driver for this command's output (and the refresh driver for `project_scope.path`).
- No other chctl command is owned here; WB-012 runs the list commands with the cwd this issue provides.
- Types (wb-core, `wb-core/src/projects.rs`):

```rust
pub struct ProjectId(pub String);                  // 12 hex chars
pub struct Project { pub id: ProjectId, pub path: PathBuf, pub display: String, pub initialized: bool }
pub struct Projects { open: Vec<Project>, active: Option<ProjectId>, recents: Vec<RecentProject> }
pub struct RecentProject { pub path: PathBuf, pub last_opened: SystemTime, pub missing: bool }
impl Projects {
    pub fn open(&mut self, path: &Path) -> Result<&Project, ProjectError>;   // canonicalise, dedupe, activate
    pub fn activate(&mut self, id: &ProjectId) -> bool;
    pub fn close(&mut self, id: &ProjectId);
    pub fn active(&self) -> Option<&Project>;
    pub fn group_global<'a>(&self, servers: &'a [ServerEntry]) -> GlobalGrouping<'a>; // WB-006's model; open projects vs elsewhere
}
pub fn project_id(canonical: &Path) -> ProjectId;
pub fn abbreviate_home(path: &Path) -> String;      // "~/acme"
```

- Persistence (WB-007's `WorkspaceFile`): open projects in its `open_projects` field; the active project and
  recents in `extra.projects` = `{ "active": path, "recents": [{ "path", "last_opened" }] }`.

## UI

- Toolbar: the project picker is a `Select` (field trigger) left of the target picker, label = active
  project's display path, or "No project". Built with `rune_kit::Select` and grouped options; the "Open
  folder…" item triggers `tx.open_folder`.
- Keys: `projects/picker`, `projects/picker/item/<project-id>`, `projects/picker/recent/<project-id>`,
  `projects/picker/open-folder`, `projects/picker/init`, `projects/picker/close`, `projects/empty/open`.
- Actions (palette, `actions.rs`): `projects.open` (⇧⌘O), `projects.switch`, `projects.init`, `projects.close`,
  and `projects.copy-init-command` (the failed-init toast's "Copy command").
- Scenes: `projects-none` (nothing open), `projects-one-active`, `projects-three-open-with-recents` (one
  missing recent), `projects-picker-error` (a file chosen as a folder), `projects-init-running` (the job
  queued), `projects-init-done` (toast after init).

## Acceptance criteria

- [ ] `project_id` is stable for the same canonical path and differs for different paths; a symlinked path
      opens as the same project as its target — unit test.
- [ ] Opening the same folder twice yields one open project and moves it to the top of recents; recents cap
      at 10 — unit test on `Projects`.
- [ ] ⇧⌘O shows a folder dialog; resolving it with `/fixture/acme` adds a "Local · /fixture/acme" sidebar
      section and activates it; cancelling changes nothing — `rune::Runtime` test using
      `Runtime::file_dialog()` / `resolve_file_dialog`.
- [ ] Every local chctl invocation issued while `/fixture/acme` is active has `cwd = /fixture/acme` —
      unit test asserting on `FakeChctl`'s recorded invocations.
- [ ] Switching the active project re-runs the local refresh for the new project immediately — scripted
      walkthrough over scenario `projects-two` asserting the sidebar at a mark.
- [ ] `projects.init` on an uninitialized project runs `local init --json` and shows the created paths;
      afterwards "Initialize this project" is gone — `rune::Runtime` test over scenario `projects-init`.
- [ ] A recent whose directory is missing renders disabled with "missing" and can be removed — `--tree`
      assertion on `projects/picker/recent/<id>` in scene `projects-three-open-with-recents`.
- [ ] Open projects, active project and recents survive a restart (written to and read from `workspace.json`)
      — unit test with a temp `~/.clickhouse/workbench/`.
- [ ] `group_global` puts a global server whose `project` equals an open project's path into that project and
      the rest into per-path groups — unit test on fixture `local-clickhouse-list-global.populated.json`.
- [ ] Scenes reviewed — `--snap`.

## Out of scope

- Rendering servers in project sections (WB-012). Per-project terminal cwd (WB-042). Project-local context file
  for agents (WB-044). Watching `.clickhouse/` for changes (WB-047).

## Files

- `workbench/crates/wb-core/src/projects.rs` (new) and its tests.
- `workbench/crates/wb-app/src/features/projects/` (new): `mod.rs`, `picker.rs`, `scenes.rs`.
- `workbench/crates/wb-chctl/src/models/local_init.rs` (new); one line in `wb-chctl/src/models/mod.rs`.
- `workbench/fixtures/chctl/local-init.created.json`, `local-init.already.json` (new; captured in a temp dir).
- Replaces WB-006's interim "process cwd as a project" wiring in `wb-app/src/services.rs` with `Projects`.
- `workbench/fixtures/scenarios/projects-two.toml`, `projects-init.toml` (new).
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`.

## Notes

- `local init` is idempotent; re-running only creates what is missing, so the action is safe to repeat.
- Folder dialogs need Rune's `native-file-dialog` feature (crates/rune README, "File dialogs"); WB-001 should
  enable it. Headless runs keep the dialog open as `fileDialog` in `--tree` until a script answers it.
- `local clickhouse list --global` uses process discovery and can be slow on machines with many processes;
  WB-012 sets its timeout and cadence.
- Cloud credentials saved with an API key live in `<project>/.clickhouse/credentials.json`, so switching project
  can change Cloud identity; WB-016 re-runs `cloud auth status` on switch.

## Log


- 2026-11-06 — merged. Landed: wb-core `projects` (`ProjectId` from the canonical path, open/activate/close, recents
  capped at 10 with missing ones kept, `group_global`, `adopt_scope_path`, `workspace.json` round-trip); `local_init`
  model and fixtures captured from chctl 0.5.0 in a scratch dir; wb-app `features/projects/` (toolbar picker with
  recents, Open folder…, Initialize, Close, inline errors; one "Local · <name>" sidebar section per open project;
  `projects.open` ⇧⌘O, `.switch`, `.init`, `.close`, `.copy-init-command`; `require_project` for WB-013/015; `local
  init` as a WB-010 job). `s.projects.active_path()` is now the one active-project API: `services.project` is gone and
  WB-016, WB-014, WB-025 and WB-041-B read it; the process cwd is no longer a project (fake_scenario now counts 4
  targets). Doc fixes: ⇧⌘O (⌘O is WB-025's), real `local init` output in 03. Left: server rows and "all projects" are
  WB-012's; init paths come from a `Tap` driver wrapper (a `Job.output` would be cleaner); the native folder sheet has
  no automated test.
