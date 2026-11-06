# WB-001 — Workspace scaffold, Rune pin, empty app with a headless scene

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | all | S | — | WB-002, WB-004, WB-024-a, WB-034, WB-041-A |

## Summary

Create the `workbench/` Cargo workspace with all seven crates as compiling stubs, pin Rune, and make `wb-app`
open a window that renders one scene headlessly. Add the `--snap-all` scene runner and `scripts/check.sh` so
every later issue has the same build, lint, test and snapshot loop. Nothing user-visible beyond a placeholder.

## Why

Wave 0 of the [roadmap](../design/05-roadmap.md): every later agent builds inside this skeleton, and the
orchestrator's full check ([06-swarm-playbook.md](../design/06-swarm-playbook.md#the-full-check-orchestrator-after-each-merge))
must work from the first merge. Keeping the workspace separate is [D-04](../design/04-decisions.md).

## User stories

- As a build agent, I clone the branch, run `workbench/scripts/check.sh`, and get a green result and PNGs.
- As the orchestrator, I add a scene with one line in `scenes.rs` and `--snap-all` renders it.

## Behaviour

- `workbench/Cargo.toml` is its own workspace (`resolver = "3"`, `members = ["crates/*"]`,
  `[workspace.package] edition = "2024"`). The root `Cargo.toml` gains `exclude = ["workbench"]`; nothing else in
  the clickhousectl workspace changes. `workbench/Cargo.lock` is committed.
- Rune comes from git, pinned in `[workspace.dependencies]` and inherited by crates:
  ```toml
  rune     = { git = "https://github.com/anomalyco/rune", rev = "781e2b6d87cd5f32d6f4365956fad4baaf24ee50" }
  rune-kit = { git = "https://github.com/anomalyco/rune", rev = "781e2b6d87cd5f32d6f4365956fad4baaf24ee50" }
  rune-mac = { git = "https://github.com/anomalyco/rune", rev = "781e2b6d87cd5f32d6f4365956fad4baaf24ee50" }
  ```
  `wb-app` enables Rune's default features plus `native-file-dialog` (the "Locate…" dialog in WB-004/WB-050).
- Copy Rune's `[profile.perf]` (inherits release, `incremental = false`) into `workbench/Cargo.toml`: profiles
  only apply from the root workspace, and WB-052's benches need it. Copy Rune's `[workspace.lints]` block so
  `unwrap_used`/`expect_used` warn and `dbg_macro` denies; clippy runs with `-D warnings`.
- Stub crates: `wb-chctl`, `wb-core`, `wb-query`, `wb-lineage`, `wb-term`, `wb-bridge` are libraries with a
  crate doc comment naming what they own (copy the row from [01-architecture.md](../design/01-architecture.md#crates))
  and the inter-crate dependencies from that table. No third-party dependencies yet except what a stub needs to
  compile. `wb-app` is a binary package whose `[[bin]] name = "chwb"` ([D-10](../design/04-decisions.md) working
  name), depending on every other crate plus `rune`, `rune-kit`, `rune-mac`.
- `wb-app` `main` builds `rune::App::new(spec)` (not `rune::run`, so later issues can add `on_ready`, `on_focus`,
  `keep_running`). `AppSpec::new("ClickHouse Workbench", (1280.0, 800.0), AppState::default, view)` with
  `min_size: Some((900.0, 560.0))` and `scenes: scenes::SCENES`.
- The view draws one centred placeholder: text "ClickHouse Workbench" keyed `placeholder` inside a column keyed `app` (found as the path `app/placeholder`) on a
  `rune_kit::Kit::neutral(true)` (dark) background (WB-002 replaces the kit). Wrapped in `rune_kit::root`.
- Scene list: `scenes.rs` holds `pub static SCENES: &[(&str, fn(&mut AppState))]`, starting with
  `("empty", |_| {})`. Rune's own `--scene`, `--list-scenes`, `--snap`, `--tree`, `--theme` flags work unchanged.
- **`--snap-all DIR [--only PREFIX]`** (an app flag read from `rune::extra_args()` before `App::run`): for every
  scene whose name starts with `PREFIX` (all when absent), spawn `current_exe()` with
  `--snap DIR/<scene>.png --scene <scene> --theme dark --size 1280x800` (the app is dark-only, D-16), sequentially, inheriting
  the environment. Print one line per PNG; exit 1 if any child fails (after running the rest), listing failures.
  Rune has no multi-scene snapshot flag, which is why the app runs itself once per scene.
  Each child gets `WB_HOME` set to a fresh temp dir (persistence, WB-007) unless the caller set one.
- `workbench/scripts/check.sh` (bash, `set -euo pipefail`, runs from any cwd) does exactly the full check:
  `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`,
  `cargo run -p wb-app --release -- --snap-all target/snaps/all`. `--no-snap` skips the last step;
  `--only PREFIX` is passed through to `--snap-all`. Exit status is the first failing step's.
- `workbench/.gitignore` ignores `/target`.

## Data and commands

No chctl, no SQL. Public surface:

```rust
// wb-app/src/state.rs
#[derive(Default)]
pub struct AppState { /* one field per feature, appended by later issues (registration point) */ }

// wb-app/src/snap_all.rs
pub struct SnapJob { pub scene: &'static str, pub theme: &'static str, pub out: PathBuf, pub args: Vec<String> }
pub fn parse_snap_all(extra: &[String]) -> Option<(PathBuf, Option<String>)>;
pub fn snap_jobs(scenes: &[(&'static str, fn(&mut AppState))], dir: &Path, only: Option<&str>) -> Vec<SnapJob>;
pub fn run_snap_all(dir: &Path, only: Option<&str>) -> std::process::ExitCode;
```

## UI

One placeholder element: text keyed `placeholder` in a column keyed `app`, found by the path `app/placeholder` (Rune reads `/` in a key as a path separator). Scene: `empty`.

## Acceptance criteria

- [ ] `cargo build --workspace` in `workbench/` succeeds; `cargo metadata` in the repo root lists no `wb-*`
      package (check: command output in the PR notes).
- [ ] `cargo fmt --all --check`, clippy with `-D warnings` and `cargo test --workspace` pass in `workbench/`.
- [ ] `rune::Runtime` test: the view renders and `rt.find("app/placeholder")` is `Some`.
- [ ] Unit test: `snap_jobs` over a two-scene list yields two jobs with the file names above; `--only` filters
      by prefix; `parse_snap_all` returns `None` without the flag.
- [ ] `chwb --list-scenes` prints `empty` (check: scripted run in the test, via `CARGO_BIN_EXE_chwb`).
- [ ] `scripts/check.sh` exits 0 and writes `target/snaps/all/empty.png`
      (`--snap` reviewed: dark background).
- [ ] The four registration-point files exist with a header comment saying how to add a line (check: review).

## Out of scope

Theme (WB-002), shell (WB-003), the `Feature` registry type (WB-003), action types (WB-009), chctl code
(WB-004), Tokio runtime start (WB-004/WB-006), app bundle (WB-050).

## Files

- `Cargo.toml` (repo root): add `exclude = ["workbench"]` only.
- `workbench/Cargo.toml`, `workbench/Cargo.lock`, `workbench/.gitignore`, `workbench/scripts/check.sh`.
- `workbench/crates/{wb-chctl,wb-core,wb-query,wb-lineage,wb-term,wb-bridge}/{Cargo.toml,src/lib.rs}`.
- `workbench/crates/wb-app/Cargo.toml`, `src/main.rs`, `src/state.rs`, `src/view.rs`, `src/snap_all.rs`.
- Registration points, created with a header comment and nothing registered except the `empty` scene:
  `wb-app/src/features/mod.rs`, `wb-app/src/actions.rs`, `wb-app/src/scenes.rs`,
  `wb-chctl/src/models/mod.rs`. Also `wb-app/src/state.rs` (`AppState` fields; see Notes).
- `workbench/fixtures/chctl/.gitkeep`, `workbench/fixtures/scenarios/.gitkeep`.

## Notes

- Scenes in Rune are `fn(&mut S)` applied to the initial state before `setup`; they cannot await. Later issues
  that need chctl data in a scene must prime state synchronously (WB-005's `FakeChctl::respond_now`).
- This issue creates `wb-app/src/state.rs`, the registration point for `AppState` fields listed in
  [06-swarm-playbook.md](../design/06-swarm-playbook.md) (one field line plus its `Default` per feature).
- The root `Cargo.toml` change makes the install-integration classifier select its suite (root manifest is an
  install path); harmless, since this branch is never opened as a PR without a person deciding to.
- Rune at this rev builds on stable Rust with edition 2024; no `rust-toolchain` file is needed. If the pinned
  rev fails to build, stop and report rather than bumping the rev.

## Log

- 2026-11-06 — merged (`3d952867`). Landed: the `workbench/` workspace (resolver 3, edition 2024, Rune pinned at
  `781e2b6d`, `[profile.perf]`, Rune's workspace lints), seven stub crates, the `chwb` binary with an `app/placeholder`
  scene `empty`, `--snap-all DIR [--only PREFIX]`, `scripts/check.sh`, the registration-point files, and the root
  `exclude = ["workbench"]`. The full check is green; root `cargo metadata` lists no `wb-*` package. Doc fix: the key is
  a path (`placeholder` inside `app`), not one key with a slash. Left: nothing; theme lands in WB-002.
