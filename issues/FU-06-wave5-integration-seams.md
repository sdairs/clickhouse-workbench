# FU-06 — Wire the wave-5 seams together

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-app | S | WB-007, WB-017, WB-026, WB-029, WB-035, WB-044 | — |

## Summary

Seams left by parallel builders in waves 4–5. Behaviour these issues already specify; nothing new.

## Fixes

1. **Cloud sidebar collapse state persists.** WB-017 keeps which Cloud org/sections are collapsed in memory only; it
   left a marked hook because WB-007 had no slot. Save and restore it in `workspace.json` under
   `extra.cloud_services`, the way WB-012 stores `extra.local_servers` (one restore and one save line in `persist.rs`).
   Runtime test: collapse, save, restart on the same WB_HOME, still collapsed.
2. **Schema pane "Loading…" forever in scenes.** Every `query-*`/`results-*` scene shows the schema side pane stuck
   on "Loading…". Find out whether the scenes never answer (no fixture for the `/* chwb:schema */` queries on the
   scene's target) or the fetch never starts for tabs created by `scenes::tab`. Fix the cause: if it's the app, a
   Runtime test that a new tab's pane leaves Loading on m0-demo + FakeClickHouse; if only the scenes, prime the
   fixture so the scenes show a real tree.
3. **Bridge tools that return `not_available`.** WB-044 shipped with results and lineage tools stubbed because
   WB-026/WB-035 landed in parallel. Wire `get_last_result_summary` (and any other result tool) to WB-026's
   `ResultEntry` and the lineage tool to WB-035's cached graph, through `AppProvider`, keeping WB-044's caps and
   redaction. Compare/activity stay `not_available` (WB-039, WB-046). Test with the scripted MCP client.

4. **Flaky runner timing tests.** wb-chctl `runner::concurrency_is_limited` and
   `a_background_child_holding_the_pipes_does_not_block` failed once each under parallel builds (WB-018, FU-04), then
   passed. Make them independent of machine load (wait on events or counters, not wall-clock margins) and prove it:
   run each 50 times under `cargo test` with a CPU-heavy build alongside, none failing.

## Acceptance criteria

- [ ] Each fix done with the check named in it.
- [ ] `scripts/check.sh` green; affected scenes render as before or better (`--snap` review).

## Files

`wb-chctl/src/runner` tests, `features/cloud_services/`, `persist.rs`, `features/query/` or `features/schema/` scenes, `features/bridge/`.

## Log


- 2026-11-07 — merged. 1: Cloud org collapse state saved in workspace.json `extra.cloud_services` (Postgres rows
  collapse with their org; restart test on cloud-pg-mixed). 2: the schema pane's "Loading…" was a scenes-only gap
  (headless scenes have no runtime); `schema::scenes::prime_catalog` lands the captured database list in query and
  results scenes, with a test walking every query-*/results-* scene. 3: `get_last_result_summary` was already wired;
  `get_lineage_summary` and `show_lineage` now answer from WB-035's cached graph via `AppProvider::set_lineage`
  (caps and redaction unchanged; compare/activity stay not_available), tested with JSON-RPC calls against the real
  app. 4: runner timing tests wait on events, not wall-clock margins (`concurrency_is_limited`, `a_background_child_holding_the_pipes_does_not_block`, and a third found under stress, `timeout_kills_the_child`); 50 runs of the runner tests under a parallel build at load 20–24 all passed. Verifier passed round 1.
