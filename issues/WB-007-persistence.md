# WB-007 — Settings, workspace state and history persistence

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-core, wb-app | S | WB-006 | WB-008, WB-011, WB-028, WB-050 |

## Summary

Read and write the files in [01-architecture.md](../design/01-architecture.md#persistence-clickhouseworkbench)
under `~/.clickhouse/workbench/`: atomic writes, a schema version in every file, migrations, and recovery from
a corrupt or newer file without losing the user's data. Wire the shell's snapshot (WB-003) so tabs and pane sizes
survive a restart.

## Why

[02-ux.md](../design/02-ux.md#window): tabs persist across restarts, the dock remembers its height; vision
principle 3: cold start with cached state in under a second.

## User stories

- As a builder, I quit with five tabs open and the dock at 300 pt and get the same window back.
- As anyone, a hand-edited `settings.toml` with a typo doesn't crash the app or silently reset my other files.

## Behaviour

- **Root**: `$WB_HOME` if set, else `~/.clickhouse/workbench/`. Created on first write with mode 0700; files
  0600. Headless runs (`rune::is_headless()`) and tests use an in-memory store unless `WB_HOME` is set, so they
  never read or write the user's real state.
- **Files** (all from the architecture table, plus `jobs.json` for WB-010):

  | File | Format | Version key | Owner of the content |
  | --- | --- | --- | --- |
  | `settings.toml` | TOML | `version = 1` | this issue (`Settings`) |
  | `workspace.json` | JSON | `"version": 1` | this issue; `shell` is WB-003's `ShellSnapshot`, stored opaque |
  | `remotes.toml` | TOML | `version = 1` | WB-021 (struct), this issue (I/O) |
  | `env-tags.toml` | TOML | `version = 1` | WB-022 |
  | `jobs.json` | JSON | `"version": 1` | WB-010 |
  | `history/<target-hash>.jsonl` | JSON lines | `"v": 1` per line | WB-028 |
  | `commands.jsonl` | JSON lines | `"v": 1` per line | WB-008 |

  `<target-hash>` = first 16 hex chars of blake3(`TargetId::key()`), so paths never contain project paths.
- **Atomic writes**: serialize in memory, write `<name>.tmp-<pid>-<n>` in the same directory, `fsync`, `rename`
  over the target, `fsync` the directory. A crash leaves either the old or the new file.
- **Writer thread**: all writes go through one background `std::thread` fed by a channel; the UI thread never
  touches the disk after startup. Whole-file saves coalesce per file (last value wins); `workspace.json` is saved
  500 ms after the last change and on `App::on_close`; `flush()` blocks until the queue is empty (used on quit
  and in tests).
- **Reads**: at startup, synchronously, `settings.toml` and `workspace.json` only (each < 64 KiB; budget 5 ms).
  Others are read lazily by their owners through `load`.
- **Versions and migration**: each typed file implements `Versioned { const CURRENT: u32; fn migrate(from: u32,
  v: Value) -> Result<Value, MigrateError> }`. Older → migrate in memory, write back on the next save. Newer than
  `CURRENT` → load what parses, mark the file `read_only`, never overwrite it, and show one toast "settings.toml
  was written by a newer Workbench; changes won't be saved".
- **Corruption**: a parse failure renames the file to `<name>.corrupt-<unix-seconds>` (keeping at most 3 such
  copies per file), starts from defaults, and raises `Recovery { file, moved_to, error }` once; the app shows it
  as a toast with "Reveal in Finder". Unknown fields are kept (`#[serde(flatten)] extra`) and written back.
- **JSON lines**: append-only through the writer; a torn last line is skipped on read. Rotation at 5 MiB:
  `x.jsonl` → `x.1.jsonl` (keep `.1`–`.3`). Readers read newest first, capped by the caller.
- **Never secrets**: these types hold no `Secret` fields; a unit test serialises each default and checks no
  field name matches `password|secret|token|key_secret`.
- **App wiring** (`wb-app/src/persist.rs`): on start, `restore` the shell from `workspace.json`; in `poll`, when
  `ShellState::generation` changed, queue a save; polling intervals come from `Settings`.

## Data and commands

```rust
pub struct Paths { pub root: PathBuf }
impl Paths { pub fn from_env() -> Option<Paths>; pub fn file(&self, f: FileKind) -> PathBuf; pub fn history(&self, id: &TargetId) -> PathBuf; }
pub enum FileKind { Settings, Workspace, Remotes, EnvTags, Jobs, Commands }

#[derive(Serialize, Deserialize, Default)]
pub struct Settings { pub version: u32, pub chctl_path: Option<PathBuf>,
    pub polling: PollingSettings, pub default_row_limit: usize /* 100_000 */, #[serde(flatten)] pub extra: toml::Table }
pub struct PollingSettings { pub local_secs: f64, pub cloud_secs: f64 }
#[derive(Serialize, Deserialize, Default)]
pub struct WorkspaceFile { pub version: u32, pub shell: serde_json::Value, pub open_projects: Vec<PathBuf>,
    pub last_target: Option<String> /* TargetId::key */, #[serde(flatten)] pub extra: serde_json::Map<String, serde_json::Value> }

pub trait Versioned: Serialize + DeserializeOwned + Default { const CURRENT: u32; const KIND: FileKind;
    fn migrate(from: u32, v: serde_json::Value) -> Result<serde_json::Value, MigrateError> { Ok(v) } }
pub struct Loaded<T> { pub value: T, pub read_only: bool, pub recovery: Option<Recovery> }
pub struct Recovery { pub file: PathBuf, pub moved_to: PathBuf, pub error: String }
pub enum JsonlFile { Commands, History(String /* target hash */) }

// Object-safe byte layer; DiskStore (writer thread) and MemoryStore implement it.
pub trait RawStore: Send + Sync {
    fn read(&self, f: FileKind) -> std::io::Result<Option<Vec<u8>>>;
    fn write(&self, f: FileKind, bytes: Vec<u8>);                      // queued, atomic, coalesced
    fn quarantine(&self, f: FileKind) -> std::io::Result<PathBuf>;      // rename to .corrupt-<ts>
    fn append(&self, f: &JsonlFile, line: Vec<u8>);                     // queued
    fn read_lines(&self, f: &JsonlFile, max: usize) -> Vec<Vec<u8>>;    // newest first, torn lines skipped
    fn flush(&self);
}
pub struct DiskStore; pub struct MemoryStore;
// Typed helpers over any RawStore.
pub fn load<T: Versioned>(s: &dyn RawStore) -> Loaded<T>;
pub fn save<T: Versioned>(s: &dyn RawStore, value: &T, read_only: bool);  // no-op when read_only
pub fn target_hash(id: &TargetId) -> String;
```

## UI

No new screens. Toast text for recovery and read-only (`persist/recovered`, `persist/read-only`), via the
toast region (WB-010) once it exists, else a `log::warn!`.

## Acceptance criteria

- [ ] Unit test: save → load round-trip for `Settings` and `WorkspaceFile`, preserving unknown fields.
- [ ] Unit test: a corrupt `settings.toml` is moved to `.corrupt-<ts>`, defaults load, `recovery` is `Some`;
      a fourth corruption deletes the oldest copy.
- [ ] Unit test: `version = 2` file loads `read_only`, and `save` leaves its bytes unchanged.
- [ ] Unit test: a migration from v0 (a test-only fixture) to v1 runs and the next save writes v1.
- [ ] Unit test: kill-safety — a write interrupted after the temp file (simulated by leaving a `.tmp-*` file)
      leaves the original readable and the temp file is cleaned on next start.
- [ ] Unit test: JSONL torn last line skipped; rotation at the size limit keeps three backups.
- [ ] Unit test: files and directory get modes 0600 / 0700 (unix).
- [ ] `rune::Runtime` test with `WB_HOME` = temp dir: open three demo tabs, change dock height, `flush`, build a
      new runtime from the same dir: same tabs, active tab and dock height.
- [ ] Headless runs without `WB_HOME` write nothing under `$HOME` (test runs `chwb --snap` with a temp `HOME`
      and checks the tree is empty).

## Out of scope

Each owner's struct for remotes, env tags, jobs, history and commands (WB-021, 022, 010, 028, 008); secrets
(WB-048); sync or multi-window state.

## Files

`wb-core/src/persist/{mod,paths,atomic,writer,versioned,jsonl,settings,workspace}.rs`, `wb-app/src/persist.rs`,
`wb-app/tests/persist_home.rs`.
Registration points: `state.rs` (+1: `pub store`), `features/mod.rs` (+1: `persist::FEATURE`, the save `poll`),
`wb-core/src/lib.rs` (+1: `pub mod persist`), `main.rs` (`mod persist`, `persist::initial` as the initial state,
`persist::install` for `on_close`).

## Notes

- `jobs.json` is not in the architecture's table; it is added here for WB-010's "survive restarts".
- The small `wb-app/src/persist.rs` wiring is included here because nobody else owns it.

## Log


- 2026-11-06 — merged. Landed: wb-core `persist/` (`Paths` from `WB_HOME` else `~/.clickhouse/workbench`, every
  `FileKind`, atomic writes with 0600/0700, a single `chwb-persist` writer thread with coalescing and flush-on-drop,
  `MemoryStore`, versioned load/save with migration, read-only newer files and `.corrupt-<ts>` quarantine, rotating
  JSONL with torn-line recovery, `Settings`, `WorkspaceFile`); wb-app `persist.rs` (initial state from both files,
  debounced `workspace.json` save, flush on close). Restart Runtime test and a HOME-isolation test. Left: notices wait
  for toasts (FU-02 wires them to WB-010); owners' own files (WB-008, 010, 021, 022, 028).
