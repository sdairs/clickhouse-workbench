# FU-03 — Wire the wave-4 seams together

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-app, wb-query | S | WB-024-b, WB-024-c, WB-025, WB-041-B, FU-02 | WB-026, WB-027, the M2 demo |

## Summary

Wave 4 built the query editor (WB-025) and the terminal view (WB-041-B) in parallel with the HTTP transport
(WB-024-b) and FU-02's waker, so both left marked seams. All of it is merged now; this joins them. No new behaviour
beyond what those issues already specify.

## Fixes

1. **Real transports in the query tab.** Install a resolver in `s.query.resolver` / `enable_resolver` that uses
   WB-024-b's `ConnectionResolver`: `HttpDirect` for local, remote and password-backed Cloud targets, and
   `ChctlQueryApi::for_target` built on `Services`' `chctl` (its `CommandSink`, its `cloud_cwd()`) for Cloud targets with
   no password. The "no transport wired yet" answer goes away. Runtime test on m0-demo + `FakeClickHouse`: ⌘↩ on the
   local `default` server returns rows through `HttpDirect`; on a password-less Cloud service it goes through
   `ChctlQueryApi` (FakeChctl records the `cloud service query` call, SQL only on stdin).
2. **One runtime, one waker.** The query feature drops its own 1-worker Tokio runtime and its 16 ms `wake_after` poll:
   it spawns on `Services::runtime_handle()` and wakes through `Services::waker()`. Idle frames stay at zero (Runtime
   test: no timed frames while idle, one wake per landed event).
3. **Sessions.** Replace `TabSession` with `wb_query::session::Session` (replay after code 372 as WB-024-b specifies).
4. **Terminal waker.** A live terminal session wakes through `Services::waker()` instead of polling every 16 ms when no
   waker is set (`State.waker` seam in WB-041-B).

## Acceptance criteria

- [ ] Each fix above done with the check named in it (or a Runtime test where none is named).
- [ ] `scripts/check.sh` green; query and terminal scenes render as before (`--snap` review).

## Files

`wb-app/src/features/query/` (resolver, run, runtime use), `wb-app/src/features/terminal/` (waker), `wb-app/src/services.rs`
(accessors only, if one is missing).
