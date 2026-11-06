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

## Log


- 2026-11-06 — merged. All four fixes: `features/query/conn.rs` `wire()` installs WB-024-b's `ConnectionResolver`
  (HttpDirect for local/remote/password-backed Cloud; `ChctlQueryApi` on Services' chctl wrapped by `aware_chctl`, in
  `cloud_cwd()`, for password-less Cloud) and rebuilds it when chctl or the project changes; runs spawn on
  `Services::runtime_handle()` and wake through `Services::waker()` (no own runtime, no 16 ms poll; resolution runs on
  the worker so keychain reads stay off the UI thread); `wb_query::session::Session` replaces `TabSession` (replay
  after 372, renewal toast); the terminal spawns with the Services waker. Runtime tests on m0-demo: rows through
  HttpDirect on `FakeClickHouse`, one `cloud service query --no-auto-enable` with SQL only on stdin, no idle timed
  frames. Shape changes for WB-026: `Msg::Done.session`, `Msg::Routed`/`SessionRenewed`, `fetch_databases` in
  `query::conn`. Note: headless runs have no Services runtime, so ⌘↩ does nothing there (scenes use replay).
- 2026-11-06 — merge fix: FU-03 was verified on a tip without WB-008/WB-011, so after a clean textual rebase it still
  read `services.project` (removed by WB-011) and called the zero-argument `sink()` (WB-008 made it `sink(&AppState)`).
  `wire()` now reads `s.projects.active_path()`; the test passes the state to `sink`.
