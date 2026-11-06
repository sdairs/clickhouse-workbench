# WB-052 — Performance budget: idle, polling, large results, startup

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M5 | wb-app | M | WB-026, WB-041 | — |

## Summary

Set measurable performance targets for the things principle 3 promises — an idle window draws nothing, polling
stops when hidden, cold start to an interactive inventory under a second, 100k-row results that never stall a
frame, a terminal that keeps up with agent output — and build the checks that measure each one with Rune's
headless timings, the `perf` profile and in-process `rune::Runtime` counters. Fix what misses, or file it.

## Why

[00-vision.md](../design/00-vision.md#principles) principle 3; [D-02](../design/04-decisions.md) caps chctl
cost by caching and limiting concurrency. Rune gives the tools; the app has to not waste them.

## User stories

- As anyone, leaving the app open all day costs no CPU when nothing changes.
- As an analyst, scrolling a 100 000-row result is as smooth as scrolling a short one.

## Behaviour

Targets are targets: a miss fails the perf check and needs either a fix or a recorded exception with a reason in
this issue's `## Log`. Thresholds apply to `--profile perf` builds on Apple silicon.

| # | Budget | Target | How it's measured |
| --- | --- | --- | --- |
| P1 | Idle draws nothing | 0 commits and 0 drawn frames over 20 s of virtual time with data loaded and nothing changing (scheduler polls still run) | `rune::Runtime` test: `m0-demo` primed, frames stepped for 20 s with `InlineDriver`; count `poll` returning true and view commits (a commit counter via `rune::commit_generation`) |
| P2 | `poll` cost when nothing landed | p95 < 0.5 ms, max < 2 ms | same test, timing each `poll` |
| P3 | Hidden window runs no chctl | 0 invocations over 600 s hidden; all watched kinds due within one frame of showing | scheduler unit test (WB-006) + Runtime test with `{"focus": false}` and `set_visibility(Hidden)` |
| P4 | Refresh doesn't churn | a refresh with identical data returns `poll == false` and commits nothing | Runtime test over 100 repeated identical refreshes |
| P5 | Cold start, headless | process start to first GPU pixels p50 < 350 ms, with a populated `WB_HOME` (10 tabs, cached inventory) | `scripts/perf.sh startup`: Rune's `--first-pixels` marker, 1 warm-up + 7 runs, as Rune's `scripts/bench-startup.py` does |
| P6 | Cold start to interactive inventory (window) | < 1 s from `open` to inventory rows on screen with cached state | `RUNE_READY_DIR` receipt `ready_ms` plus an app marker line `wb-inventory-ready <ms>` when the first inventory frame draws; median of 5 launches by a person, recorded |
| P7 | Results scroll, 100k rows × 12 typed columns | frame CPU p50 < 1 ms, p95 < 4 ms, max < 8 ms while flinging top to bottom | headless scene `perf-results-100k` + script `perf/scroll-results.json`; parse Rune's `rune: … frame cpu mean … p50 … p95 … max …` line |
| P8 | Result decode | 100k × 12 decoded into the column store in < 150 ms off the UI thread; the hand-off to UI state < 2 ms | `wb-query` bench (`cargo bench` or an `#[ignore]` timing test in `--profile perf`) |
| P9 | Typing in a 2 000-line SQL editor | no commit over 8 ms | `RUNE_COMMIT_BUDGET_MS=8` during `perf/type-sql.json`; any printed line fails |
| P10 | Terminal throughput | 50 MiB of mixed ANSI output through the VT backend ≥ 50 MiB/s; UI frame p95 < 8 ms while it streams at full speed; keystroke-to-echo < 50 ms | `wb-term` bench feeding a recorded byte stream; headless scene `perf-terminal-flood` with a replay PTY |
| P11 | Memory | settled RSS < 300 MB with a 100k-row result open and the terminal scrollback at 10 000 lines | person, Activity Monitor or `footprint`, recorded |
| P12 | No commits during scroll | Rune's debug warning (`committed the view on N of M frames of a scroll`) never prints in the scroll scripts | debug build run of P7's script with `RUNE_PERF_WARN` unset; stderr must not contain `rune: ` warnings |

- **`scripts/perf.sh [startup|scroll|type|terminal|all]`**: builds `--profile perf` (WB-001 defines the profile),
  runs the headless cases, writes `target/perf/<case>.json` with the parsed numbers and the budget, prints a
  table, exits 1 on any miss. Not part of `check.sh` (timings are noisy on loaded machines); the orchestrator runs
  it after waves 6–8.
- Also run Rune's `scripts/app-audit <workbench>` from the pinned checkout and fix or justify what it flags
  (`poll` returning true unconditionally, hover handlers that commit, `wake_after` loops, layout reads).
- **Known levers** (use before inventing new ones): `virtual_rows`/`Table` for long lists; `El::hover` styles
  instead of hover handlers; `Tx::live_only` for layout handlers following a scroll; `rune::Latest` for
  keystroke lookups; `.cache()` for settled heavy subtrees (lineage graph); inventory `Changes` gating (WB-006);
  terminal damage tracking (WB-041).
- An app-side **frame log** (`--perf-log FILE`, an app flag): `App::on_frame_encoded` counts `Drawn` /
  `Unchanged` / `Skipped` outcomes and `poll` true/false per second, written as JSON lines on exit, so P1/P6 can be
  checked in a real window too.

## Data and commands

No chctl. Fixtures: `fixtures/query/results-100k.jsonl` (generated by a script, not committed if > 5 MB: the
scene generates rows deterministically from a seed instead), `fixtures/term/flood.bytes` (recorded `cargo build`
plus `htop`-style redraws, ≤ 2 MB, repeated to 50 MiB).

```rust
// wb-app/src/perf.rs
pub struct FrameLog { pub drawn: u64, pub unchanged: u64, pub skipped: u64, pub polls_true: u64, pub polls_false: u64 }
pub fn install_frame_log(app: rune::App<AppState>, path: PathBuf) -> rune::App<AppState>;
pub fn inventory_ready_marker(ms: u64); // prints "wb-inventory-ready <ms>" once

// workbench/scripts/perf/parse.py (or a small Rust bin)
// parse_rune_timing(stderr) -> {frames, first_frame_ms, cpu_mean, p50, p95, max, at_rest_frames}
```

## UI

None. Scenes for measurement only: `perf-results-100k`, `perf-terminal-flood`, `perf-sql-2000`.

## Acceptance criteria

- [ ] P1–P4 are `rune::Runtime` / unit tests in `cargo test --workspace` and pass.
- [ ] `scripts/perf.sh all` runs P5, P7, P9, P10 (headless) and P8 and prints a budget table; current numbers are
      pasted into `## Log`.
- [ ] Every budget either passes or has a `## Log` entry with the measured value, the reason, and a follow-up
      issue id.
- [ ] `scripts/app-audit` output reviewed; findings fixed or justified in `## Log`.
- [ ] P6 and P11 measured by a person on a real window, recorded in `## Log`.
- [ ] `--perf-log` writes a JSON-lines file whose idle seconds show 0 `drawn` after load (person, recorded).

## Out of scope

GPU timing, battery measurement, Linux/Windows numbers, optimising Rune itself (report upstream instead).

## Files

`wb-app/src/perf.rs`, `wb-app/src/scenes/perf_*.rs`, `wb-app/walkthroughs/perf/*.json` (scripts),
`wb-app/tests/perf_idle.rs`, `workbench/scripts/perf.sh`, `workbench/scripts/perf/parse.py`,
`workbench/fixtures/term/flood.bytes`. Registration point: `scenes.rs` (+3).

## Notes

- Rune measures "Table: 100,000 rows scroll at 0.4 ms a frame (p50) and 3.4 ms when rows mount (p95)"; P7 leaves
  headroom over that for typed cell formatting.
- Headless timings exclude readback and display presentation; P6 and P10's echo latency need a real window
  (`Tx::input_time()` to the next `Drawn` frame's `FrameEncoded::at()`).
- Minimized and occluded windows count as visible to Rune's `AppHandle::is_visible()`; if P3 needs "covered"
  to pause polling too, check Rune for an occlusion signal before adding heuristics.
- Depends on 006 (scheduler), 024 (decoder) and 041/042 (terminal) in practice, beyond the README's 026, 041.
