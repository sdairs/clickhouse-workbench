# FU-02 — Wire the wave-3 seams together

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-core, wb-app, wb-chctl | S | WB-006, WB-007, WB-009, WB-010, WB-022 | WB-008 (M0 demo) |

## Summary

Wave 3's issues were built in parallel, so each left a clearly marked seam where it needed another's code. All of
them are merged now; this issue joins them up. No new behaviour beyond what each issue already specifies.

## Fixes

1. **jobs.json on WB-007's store.** Replace WB-010's `MemoryJobStore` seam with a `JobStore` backed by
   `wb_core::persist` (`FileKind` for `jobs.json`, versioned), so pending jobs survive a restart as WB-010 specifies.
   Runtime or unit test: a pending poll job is listed again after a restart on the same `WB_HOME`.
2. **env-tags.toml on WB-007's store.** Replace WB-022's local write helper with the persist store (atomic writes,
   unknown keys kept, as now). Its round-trip tests keep passing.
3. **Actions in the palette.** Register WB-010's `jobs.demo`, `jobs.show`, `jobs.cancel-selected` and WB-022's
   `env.set`, `env.clear` in `actions.rs` as `Action` literals (one line each, sorted), and drop the `ACTIONS` stand-in
   tables. Palette `--tree` test: `>jobs` lists the three job actions.
4. **Persist notices as toasts.** Show WB-007's `persist/recovered` and `persist/read-only` notices through WB-010's
   `Toasts::push`.
5. **Waker.** Expose WB-006's waker (a `pub fn waker()` on `Services`, or a feature setup hook) and make the palette's
   async providers call `Latest::set_waker` instead of `wake_after(16 ms)`; idle frames stay at zero.
6. **Cancel kills the child.** Add `Driver::cancel(id)` (TokioDriver aborts the task, which drops the `ChctlRunner` run
   and kills the child; InlineDriver is a no-op) and call it from `JobRunner` Cancel.
7. **Palette MRU** persists in `workspace.json` (WB-009 left it in memory).
8. **m0-demo consistency.** `cloud-service-list` in m0-demo says `events` is stopped for the whole run, which fights the
   demo job's `service get` sequence. Make the list follow the same `start-requested` flag so the store stops flipping.
9. **Scenario list pin.** WB-005's `every_scenario_loads_with_its_fixtures` pins the exact set of scenario files, so
   each new scenario edits WB-005's test (WB-022 did; WB-010 avoided adding one). Make it load every file in
   `fixtures/scenarios/` instead, and move WB-010's inline jobs scenario to `fixtures/scenarios/jobs.toml` if that reads
   better.
10. **`CARGO_MANIFEST_DIR` fixture paths.** `wb_chctl::fake::fixtures_dir()` is baked in at compile time; resolve it at
    runtime too (an env override such as `WB_FIXTURES`, else walk up from `current_exe()`/cwd to `workbench/fixtures`),
    so a test binary never reads another checkout's fixtures.

## Acceptance criteria

- [ ] Each fix above done with the check named in it (or a unit/Runtime test where none is named).
- [ ] `scripts/check.sh` green; every existing scene renders as before (`--snap` review of jobs, env-tags, palette).

## Files

The seam files: `wb-core/src/jobs/persist.rs`, `wb-core/src/env_tags.rs`, `wb-core/src/driver.rs`,
`wb-app/src/services.rs`, `wb-app/src/persist.rs`, `wb-app/src/features/{jobs,env_tags,palette}/`, `wb-app/src/actions.rs`,
`wb-chctl/src/fake/mod.rs`, `wb-chctl/tests/fake.rs`, `fixtures/scenarios/m0-demo.toml` and its fixtures.

## Log


- 2026-11-06 — merged. All 10 fixes: `jobs.json` is a versioned `FileKind::Jobs` file on WB-007's store (restart test:
  a pending poll job is listed again); `env-tags.toml` uses the store (`EnvTags::load_from`/`save_to`); `env.*` and
  `jobs.*` are `Action` literals and toast buttons run registered actions; persist notices show as sticky toasts;
  `Services::waker()`/`set_waker()` and the palette's providers use `Latest::set_waker` (one wake per answer, no 16 ms
  deadlines); `Driver::cancel` (TokioDriver aborts the task and kills the child); palette MRU in `workspace.json`;
  m0-demo's list follows `start-requested`; the scenario test loads every file in `fixtures/scenarios/`; fixture paths
  resolve at runtime. Verifier round 1 caught a flaky waker test racing the debounce and the caret blink; rewritten
  and run 5× under load.
