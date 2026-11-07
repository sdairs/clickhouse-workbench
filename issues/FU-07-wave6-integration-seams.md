# FU-07 — Wire the wave-6 seams together

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-core, wb-app | S | WB-010, WB-019, WB-025, WB-027, WB-028 | — |

## Summary

Seams left by parallel builders in wave 6. Behaviour these issues already specify; nothing new.

## Fixes

1. **Unknown outcomes in the Jobs dock.** WB-010's runner turns chctl's own `timeout`/`transport` error envelope
   (exit 1) into `Failed { maybe_applied }`, so the Jobs dock row shows ✕ while WB-019's inspector shows
   "Unknown — re-check". Map those two envelope codes to the job's `Unknown` outcome in wb-core, so the dock, the
   toast and WB-019 agree. Unit test on the mapping; Runtime test on the `cloud-start-timeout` scenario that the dock
   row shows the unknown state, not ✕.
2. **`jobs.recheck` is registered.** The toast for an unknown job offers `jobs.recheck`, which no feature registers
   (left from FU-02). Register it (re-check runs the job's one read-only `get`, as WB-019's Re-check does) and test
   that the toast button runs it.
3. **Query parameters reach the server.** WB-028 ships the parameters bar and `history::params::values` but WB-025's
   `run.rs` doesn't use them. Send each value as `param_<name>` on `HttpDirect`, and disable Run on the Query API
   route while the statement has parameters (reason: "Parameters need a direct connection"). FakeClickHouse test
   that the request carries `param_<name>`; Runtime test that Run is disabled on a Query API tab with parameters.
   "The Query API route" means the one a resolve gave: the inventory guesses it for every Cloud service, but a saved
   password resolves to HTTP and only the worker reads the keychain. On the guess Run stays enabled and the bar's
   note says a run without a saved password fails (the worker refuses it); once resolved, Run is disabled.
4. **WB-028's two seams in `features/query/mod.rs`.** The tab title goes through `history::saved::title` and the
   params bar sits above the editor, as one-line calls in WB-025's file. Leave them, but add a line to the
   `query/mod.rs` header saying who owns each, so later builders don't remove them.

## Acceptance criteria

- [ ] Each fix done with the check named in it.
- [ ] `scripts/check.sh` green; affected scenes render as before or better (`--snap` review).

## Files

`wb-core` jobs/runner outcome mapping, `features/jobs/`, `features/cloud_lifecycle/` (only if the mapping changes its
handling), `features/query/{run,run_tests,mod,target_chip}.rs` (the Run buttons are drawn in `target_chip.rs`), the save in `widgets/secret_reveal.rs` (a saved password clears its target's query routes) and one line each in `features/{cloud_lifecycle,cloud_create}/mod.rs` (their reveal polls),
`features/history/params.rs`, `fixtures/http/handwritten/select-param.json` (new); one line in `tests/palette.rs`
(the palette lists the new `jobs.recheck`).

## Log


- 2026-11-07 — merged. Landed: the runner's `timeout`/`transport` envelopes map to the job's Unknown outcome (Jobs dock
  agrees with WB-019); `jobs.recheck` registered; query parameters sent as `param_<name>` on HttpDirect, with Run
  disabled on the Query API route while parameters are set; WB-028's two `query/mod.rs` seams documented. Verifier
  rounds 1–3 failed (last: Run stayed disabled after saving the service password because the cached route was never
  cleared). Fix: `query::forget_route` on a successful SecretReveal save, called from `secret_reveal::poll` in the
  reset-password and cloud-create dialogs. Passed round 4.
