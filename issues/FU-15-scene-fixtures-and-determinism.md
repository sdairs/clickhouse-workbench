# FU-15 — Scene fixtures and determinism (auth status rule, fixture-leak guard, scene clock)

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1–M4 | wb-chctl, wb-app, fixtures | S | WB-005, FU-13 | FU-16, FU-17, FU-18, FU-19 |

## Summary

Found in the post-wave-8 snapshot review (all four groups). FU-13 made every run check `cloud auth status --json`,
but the headless default scenario (`fixtures/scenarios/empty.toml`) and a few others have no rule for it. Every scene
that doesn't prime a Cloud scenario now shows a red "Couldn't check Cloud credentials" card whose text is test-harness
output: "clickhousectl rejected the command line: fake-chctl: no rule for cloud auth status --json". That covers all
`dock-*` and `terminal-*` scenes, `empty`, `shell-*` and `env-tags-empty` (which calls no `prime`). Separately,
command-log records are stamped with `SystemTime::now()`, so Recent activity in some local scenes shows the render's
wall-clock time (19:33) and differs on every run.

Do this first: FU-16 to FU-19 re-snap on top of it. They must not each patch the leak. Settled conventions (FU-04,
FU-05, FU-08) apply. Nothing here changes a decision or a public type. Not in scope: ClickHouse yellow for primary
buttons, focus, selection and the active tab (`theme/brand.rs`). "Hibernating" stays `?`. Amber is not a status
colour. Must not touch `features/{activity,fleet,commandlog}` (FU-17) or any Cloud or local view (FU-18). If the scene
time turns out to be set inside one of those, write a note to the orchestrator; do not edit it.

## Part A — fixtures

1. **Auth status rule everywhere (high).** Add `argv = ["cloud", "auth", "status", "--json"]` →
   `chctl/cloud-auth-status.signed-out.json` to every scenario that lacks it: `empty.toml` (the headless default),
   `jobs.toml`, `query-api-hang.toml`, `schema-error-notice.toml`. Scenes: `empty`, `shell-dock`, `shell-empty`,
   `shell-inspector`, `shell-tabs`, `env-tags-empty`, every `dock-*` and `terminal-*`.
   The sidebar then shows the plain signed-out Cloud block and the toolbar chip agrees. With nothing in the
   inventory, the Fleet header controls (All / Any env / Search / Refresh all) stay hidden; that is FU-11 item 4's
   rule, not a regression.
2. **Guard: no fixture text in any scene (high).** A new test walks `scenes::SCENES`, builds each scene at the snap
   size (1280×800, `snap_all::SIZE`) the way `--snap-all` does, runs a few frames, and fails if any element's text
   contains `fake-chctl:`. It names every scene and element that fails. This catches the next missing rule before a
   reviewer has to.

## Part B — determinism

3. **Recent activity uses the scene clock (high).** Scenes: `local-start-port-in-use`, `local-start-running-job`,
   `local-dotenv-done`, `local-dotenv-not-running`. All four show "19:33", the render time, where the fixtures are
   around 12:0x. `CommandRecord::started_at` comes from `SystemTime::now()` (`wb-chctl/src/record.rs`, at creation and
   at restart). Give the record builder an injectable clock (default `SystemTime::now`). Have the scene harness set it
   from the same fixed instant as `s.activity.clock`, through `services.rs` where the inline `FakeChctl` and its sink
   are built. Test: start a scene twice with the wall clock moved, and assert the record's `started_at` and the
   rendered activity time are identical and equal to the scene clock.
4. **A failed status check is an error chip (medium).** The toolbar showed "? Cloud · unknown" while the sidebar
   showed the red "Couldn't check" card. `features/cloud_auth/chip.rs` maps a status check that ran and failed
   (non-zero exit, rejected command line, unparsable output) to the ✕ error chip, as `spawn_failed` already does.
   Add a scene `cloud-auth-status-error` (new scenario whose status rule exits 2) so the state stays visible after
   item 1 removes it from the default scenes. Test: chip and sidebar card are both the error variant in that scene.

## Acceptance criteria

- [ ] Item 1: every scene listed is re-snapped and shows no Cloud error card. PNGs looked at.
- [ ] Item 2: the guard test passes on the full scene list, and fails (checked by hand once) when the item 1 rule is
      removed from `empty.toml`.
- [ ] Item 3: the clock test. The four local scenes show fixture times, and two `--snap-all` runs give
      byte-identical PNGs for them.
- [ ] Item 4: the `cloud-auth-status-error` scene and its chip/card test.
- [ ] `scripts/check.sh` green.

## Files

`fixtures/scenarios/{empty,jobs,query-api-hang,schema-error-notice}.toml`, `fixtures/scenarios/cloud-auth-status-error.toml`
(new), `wb-chctl/src/record.rs` (+ `wb-chctl/src/fake/` if stamping happens there), `wb-app/src/services.rs`,
`wb-app/tests/scene_fixture_guard.rs` (new), `features/cloud_auth/{chip,scenes,tests}.rs`, and the scene list
registration in `wb-app/src/scenes.rs`.

## Log

- 2026-11-07 — merged. Landed: `cloud auth status --json` signed-out rule in empty/jobs/query-api-hang/
  schema-error-notice scenarios (22 scenes lose the false "Couldn't check" card); guard test
  `tests/scene_fixture_guard.rs` (every scene's tree, fails on `fake-chctl:` text); `record.rs` `Clock` with the scene
  clock (2026-11-06T13:00Z) for fake records, so primed scenes read 13:00 deterministically; every failed status
  check maps to the ✕ chip ("couldn't check", one line in `cloud_auth/state.rs`); scenario + scene
  `cloud-auth-status-error`. Passed round 1.
