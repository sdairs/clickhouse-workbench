# FU-20 — App-wide Cloud request budget (token bucket, merged reads, shared 429 pause)

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1–M4 | wb-chctl, wb-core, wb-app | M | WB-004, WB-006, D-18 | FU-21, WB-047, WB-052 |

## Summary

Found by the user in the real app (9 organizations, about 150 services, OAuth). In 248 s the app made 370
clickhousectl calls: 127 `cloud clickpipe list` (61 rate-limited), 63 `cloud service list`, 63 `cloud postgres list`,
86 `cloud service query`, 23 `cloud activity list`. Every feature spawns Cloud commands on its own; per-feature
concurrency caps (the Map's "4 targets at once") bound parallelism, not request rate, and a 429 only fails or retries
that one call. D-18 settles the rule; this issue builds the mechanism. FU-21 does the scoping (active organization,
lazy organizations, Map cache). Not in scope: what each feature fetches (FU-21), local commands.

## Behaviour

1. **One bucket.** Every Cloud invocation goes through one `CloudBudget` (token bucket) before spawn, at the single
   place chctl invocations are started (the runner or the app's spawn service; one choke point, no per-feature
   opt-in). Defaults: burst 8, steady 2 per second; both in `settings.toml` under `[cloud]`, clamped to sane bounds.
   Waiting for a token is not a timeout: an invocation's timeout starts when it is spawned.
2. **Priorities.** Mutating commands and person-initiated reads (a button, Run, Refresh) go ahead of background
   reads (polls, prefetch). Background reads may be dropped when a newer identical one is queued.
3. **Merged reads.** Two non-mutating Cloud invocations with the same argv and cwd in flight or queued share one
   spawn; both callers get the result. Never merge mutating commands, `cloud service query` with stdin that differs,
   or anything carrying a secret.
4. **Shared 429 pause.** A `rate_limited` result (or HTTP 429 in an envelope) pauses the whole bucket: Retry-After
   from the error details when present, else exponential backoff from 5 s to 2 min with jitter, reset after a
   success. Queued calls wait; none are failed because of the pause. A paused call counts once in the command log as
   rate-limited, not N times.
5. **One visible state.** While paused, the Cloud auth chip/popover shows
   "Cloud API rate-limited · retrying in 40 s" (faint, `?`-style, not red, not amber), with "Retry now". Features
   keep showing their last good data marked stale instead of an error per row. Jobs already running keep their state
   and resume. Expose the paused state (`budget_state()` on the app state or services) so FU-21's sidebar header can
   show the same note; FU-21 renders it there.
6. **Command log.** Each record carries `queued_ms` (time waiting for a token or the pause). The command log
   inspector shows it when over 100 ms.

## Acceptance criteria

- [ ] Unit tests on `CloudBudget` with a virtual clock: burst then steady rate; priorities; merge of identical
      reads (one spawn, two results); never merges mutating or secret-bearing calls; 429 pauses all, Retry-After
      honoured, backoff growth and reset.
- [ ] Load test (`rune::Runtime` + FakeChctl) on a new scenario `fixtures/scenarios/cloud-scale.toml`: 9
      organizations, 150 services (mix of running/idle/stopped), ClickPipes on a few. Assert spawned Cloud calls per
      rolling 10 s never exceed burst + 10 × rate, for: startup, 5 virtual minutes idle, opening Map, opening Lineage,
      and FakeChctl returning `rate_limited` for 30 s (calls during the pause = 0 after the first).
- [ ] Runtime test: a person's Run during a background burst spawns before the queued background reads.
- [ ] Scene `cloud-rate-limited` (chip popover in the paused state), PNG looked at.
- [ ] `design/03-chctl-contract.md` notes the budget and the 429 handling; `design/01-architecture.md` names the
      budget as the one Cloud spawn path.
- [ ] No live Cloud calls in tests. Any live check only in the CLICKHOUSECTL_CLI org
      (`5fae43a3-8a6e-49c4-b317-6e139718b9a3`), read-only.
- [ ] `scripts/check.sh` green.

## Files

`wb-chctl/src/{runner.rs,invocation.rs,record.rs}` (queued_ms; the budget hook if it lives there),
`wb-core/src/budget.rs` (new), `wb-app/src/services.rs` (the spawn choke point),
`features/cloud_auth/chip.rs` (paused state only), `features/commandlog` (queued_ms in the inspector),
`fixtures/scenarios/cloud-scale.toml`, the docs named above. Do not change what features fetch, the scheduler/refresh loops or the
sidebar structure (FU-21 owns `refresh.rs` and `scheduler.rs`); FU-21 runs in parallel.

## Log

- 2026-11-07 — merged. D-18 part 1. Landed: `wb-core/src/budget.rs` CloudBudget (burst 8, 2/s, `[cloud]` settings,
  write > person > background lanes, shared 429 pause with Retry-After or 5 s→2 min backoff, probe after a pause,
  Retry now); `Budgeted` wrapper merges identical reads (never writes/secrets); one spawn path in `services.rs` with
  `RunnerConfig::require_budget` refusing unbudgeted `cloud …` invocations; API-key login PTY budgeted;
  `CommandRecord.queued_ms` + inspector note; chip "Cloud · rate-limited" with faint `?`; load test on
  `cloud-scale.toml` (9 orgs, 150 services); scene `cloud-rate-limited`; contract rules 6–7 in 03-chctl-contract.md.
  Map/Lineage ClickPipes reads were left in the person lane for FU-21. Passed round 1.
