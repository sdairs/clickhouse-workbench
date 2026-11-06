# 06 — Swarm playbook

How build agents turn an issue into merged code without stepping on each other. The orchestrator (a person or a
lead agent) owns this file.

## Branches

- Integration branch: `claude/clickhouse-desktop-workbench-1b97ee` (this design branch). Nothing here goes to
  `main` or a remote PR unless a person decides so.
- One branch per issue, cut from the integration branch's tip: `wb/WB-NNN-slug`, in its own worktree.
- The orchestrator merges issue branches back (fast-forward after rebase, or a merge commit), one at a time,
  running the full check after each.
- An issue's work is one commit where possible; review fixes are amended into it.

## Before writing code

1. Read [00-vision.md](00-vision.md), [01-architecture.md](01-architecture.md), your issue, and every issue it
   depends on.
2. For any `wb-app` work, read Rune's `crates/rune/README.md` and `crates/rune-kit/README.md` at the pinned rev
   (in `~/.cargo/git/checkouts/` once built, or clone it), and start from the closest example (`examples/hello`,
   `rune-kit --example shell`, `--example table`, `--example tree`, `--example diff`).
3. For any chctl command, run `clickhousectl <command> --help` and read the JSON contract in
   `docs/reference/automation.md`. Use only read-only commands against your own machine to look at output shapes
   (`local clickhouse list --json`, `local postgres list --json`, `local list --json`, `cloud auth status --json`).
   **Never run mutating Cloud commands, and never use real Cloud credentials in tests or fixtures.**

## Ownership rules

- An issue's **Files** section lists what it owns. Edit other files only at the registration points below, one
  line each; anything bigger is a note to the orchestrator, not an edit.
- Registration points (append-only, sorted, one item per line, Rune-style):
  - `wb-app/src/features/mod.rs` — `mod` list and the `FEATURES` registry.
  - `wb-app/src/actions.rs` — action ids for the palette.
  - `wb-app/src/scenes.rs` — scene list.
  - `wb-app/src/state.rs` — one `AppState` field per feature.
  - `wb-app/src/features/results/panes.rs` — result panes (owned by WB-026; WB-031, WB-032 register).
  - `wb-app/src/features/query/side_panes.rs` — query side panes (owned by WB-025; WB-028, WB-029 register).
  - `wb-chctl/src/models/mod.rs` — model modules.
  - `fixtures/chctl/` — new files only.
- A feature owns its state struct, its keys (`"<feature>/…"` element-key prefix), its actions and its scenes.
  `AppState` holds one field per feature, added in `state.rs`. Dynamic key parts never contain `/` (Rune reads it as a
  path separator); use `TargetId::key()`, which encodes it.
- Struct literals that other features build (`Feature`, `Action`) always end with `..Feature::NONE` /
  `..Action::BASE`, so adding a field never breaks another issue's code.
- Keep files under 800 lines (Rune's rule, adopted here) and folders shaped by capability.

## Definition of done (per issue)

- [ ] Every acceptance criterion in the issue is met and its named check exists.
- [ ] `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings` clean in `workbench/`.
- [ ] `cargo test --workspace` passes in `workbench/`.
- [ ] New screens: a scene per state (empty, loading, populated, error) in light and dark; `--snap` PNGs written
      to `workbench/target/snaps/WB-NNN/` and looked at by the agent itself.
- [ ] New interactive behaviour: a `rune::Runtime` test or a `--script` with `--tree` assertions.
- [ ] New chctl usage: a fixture captured or hand-written from real output shape, a decode test, and the command
      added to [03-chctl-contract.md](03-chctl-contract.md) if it isn't there.
- [ ] No secrets, home paths or real hostnames in fixtures or snapshots.
- [ ] The issue's status set to `review` in [../issues/README.md](../issues/README.md) and a short "what changed /
      what's left" note appended to the issue file under `## Log`.

## Verification (per issue, by a separate agent)

A verifier gets the issue file and the diff, not the builder's summary. It:

1. Re-runs fmt, clippy and tests.
2. Renders the issue's scenes and compares them against the wireframe and against neighbouring screens.
3. Walks every acceptance criterion and marks it met / not met with evidence.
4. Tries the edge cases the issue lists (chctl error envelope, exit 4, unreachable target, empty lists, 100k rows).
5. Returns `pass` or a list of concrete fixes. Fixes go back to the builder; nothing merges on `fail`.

## The full check (orchestrator, after each merge)

```bash
cd workbench
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p wb-app --release -- --snap-all target/snaps/all   # app flag from WB-001: every scene, light and dark
```

Plus, after each wave, one reviewer looks at all snapshots side by side for consistency (spacing, type, colour,
status vocabulary, empty states) and files fixes as small follow-up issues.

## Live checks (people, per milestone)

Automated work never touches real infrastructure. At each milestone a person runs the milestone demo from
[05-roadmap.md](05-roadmap.md) against a real local project and a scratch Cloud organization, and records what
broke as new issues.
