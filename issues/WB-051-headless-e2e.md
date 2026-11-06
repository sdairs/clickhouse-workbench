# WB-051 — Headless scenes and scripted end-to-end walkthroughs

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M5 | wb-app | M | WB-023, WB-026 | the "prototype done" sign-off |

## Summary

Turn the "prototype done" story in [00-vision.md](../design/00-vision.md#what-prototype-done-looks-like) into a
headless walkthrough that runs on fixtures: a scenario, a Rune `--script` with named marks, and tree assertions
at each mark, run by `cargo test`. Add a scene audit so every feature keeps light/dark scenes that render on
fakes without unmatched chctl calls.

## Why

Principle 5: the app is tested by agents. The M5 demo says the end-to-end script passes headlessly
([05-roadmap.md](../design/05-roadmap.md)); after each wave the orchestrator needs one command that proves the
whole story still works ([06-swarm-playbook.md](../design/06-swarm-playbook.md#the-full-check-orchestrator-after-each-merge)).

## User stories

- As the orchestrator, `cargo test -p wb-app --test walkthroughs` tells me whether the prototype story still
  works, and which mark broke.
- As a reviewer, I get one PNG per mark (and optionally a video) to look at.

## Behaviour

- **Walkthrough files** (`wb-app/walkthroughs/<name>/`): `script.json` (Rune script with `mark` events),
  `assert.toml` (expectations per mark), and the scenario in `workbench/fixtures/scenarios/<name>.toml`.
- **`prototype-done`** steps, each ending in a mark (keys marked † come from the owning issue; use what it
  shipped and record them in `assert.toml`):

  | Mark | Step (driven by) | Assert (tree) | Owner |
  | --- | --- | --- | --- |
  | `inventory` | launch; wait 1 s | local rows for `default` (running) and `test` (stopped); Cloud rows `prod-eu` running, `staging` idle; dots' labels | WB-012, WB-017 |
  | `server-started` | ⌘K → "start local server" → version `latest` → Start | job row succeeded; new row `dev2` running † | WB-013, WB-010 |
  | `query-streamed` | ⌘T on `dev2`, type SQL, ⌘↩ | results grid has rows; stats line shows rows read and elapsed † | WB-025–027 |
  | `lineage` | ⌘L on `prod-eu` | nodes `kafka_events`, `events_raw`, `mv_events_hourly`, `events_hourly` and their edges † | WB-035 |
  | `compare` | palette "Compare" → left `dev2`, right `prod-eu`, db `analytics` | summary lists `events_hourly` as only-right † | WB-039 |
  | `agent-launched` | dock → New agent session → "Fake agent" profile | Agents section row running; terminal shows the replayed transcript's first line † | WB-042, WB-045 |
  | `agent-created-table` | scenario event at this mark sets flag `table-created` | activity row "agent created analytics.events_daily"; schema tree has `events_daily` without any refresh input † | WB-046, WB-047, WB-029 |
  | `end` | — | no unmatched chctl calls; no error toasts | — |

- **Scenario events**: the scenario file gains a table this issue owns, ignored by `FakeChctl` (WB-005):
  ```toml
  [[event]]
  at_mark = "agent-created-table"   # or at = 12.5 (virtual seconds)
  set = ["table-created"]           # FakeChctl flags; rules and query fixtures with when = "table-created" switch
  ```
  In headless runs the app reads mark times with `rune::tooling::headless_run().mark(name)` and applies due events
  in `poll` on the virtual clock, so the "agent did something" step is deterministic. Query fixtures (WB-024's fake
  transport) and the fake agent's terminal transcript (WB-041/042's replay) honour the same flags.
- **Runner** (`wb-app/tests/walkthroughs.rs`, uses `env!("CARGO_BIN_EXE_chwb")`): for each walkthrough and each
  mark, run `chwb --script script.json --tree <tmp>/<mark>.json --at mark:<mark>+0.3 --size 1440x900` with
  `WB_FAKE_CHCTL=<scenario>`, `WB_HOME=<tmp>`, `WB_SECRETS=memory`; parse the tree JSON; check `assert.toml`.
  With `WB_WALKTHROUGH_SNAPS=DIR` it also writes `DIR/<name>/<mark>-{light,dark}.png` via `--snap`.
  A failure message names the walkthrough, mark, the failed expectation and the nearest keys found.
- **Assertions** (`assert.toml`):
  ```toml
  [[mark]]
  name = "inventory"
  present = ["inventory/row/local-clickhouse:%2Fhome%2Fuser%2Facme:default"]
  text = { "inventory/row/…/status" = "running" }   # tree `text` or `label` contains
  absent = ["shell/main/empty"]
  visible = ["fleet/card/local"]                    # presented rect intersects the window, opacity > 0.5
  count = { "fleet/row/*" = 5 }                     # `*` matches one key segment
  ```
- **Scene audit** (`wb-app/tests/scenes.rs`): every scene name starts with a registered feature id or `shell`,
  `theme`, `app`; every feature id has at least one scene; each scene renders with `--tree` in light and dark,
  exits 0, and its `FakeChctl` reports no unmatched calls (the app prints `fake-chctl unmatched: N` on exit in
  headless runs and exits 3 if `WB_STRICT_FAKES=1` and N > 0; the audit sets it).
- **Script** `workbench/scripts/walkthrough.sh NAME [--video out.mp4] [--snaps DIR]` runs one walkthrough for a
  person, passing `--video` (needs ffmpeg) with `--keys --pointer` so the recording shows input.
- `check.sh` (WB-001) gains `cargo test -p wb-app --test walkthroughs` as part of `cargo test --workspace`
  automatically; nothing else to wire.

## Data and commands

Fixtures only. Scenario `prototype-done.toml` covers: `local status`/`list --global` (before and after
`server-started`), `local list --remote`, `local clickhouse start dev2 --version latest --json`, `cloud auth status`,
`cloud org list`, `cloud service list/get`, `cloud clickpipe list`, and query fixtures for `system.tables`,
`system.columns`, the user query, and `system.query_log` DDL rows (flagged `table-created`).

```rust
// wb-app/src/scenario_events.rs
pub struct ScenarioEvent { pub at: EventTime, pub set: Vec<String>, pub clear: Vec<String> }
pub enum EventTime { Mark(String), Seconds(f64) }
pub fn load_events(scenario: &Path) -> Vec<ScenarioEvent>;
pub fn due_events(events: &mut Vec<ScenarioEvent>, now: f64, mark: impl Fn(&str) -> Option<f64>) -> Vec<ScenarioEvent>;

// wb-app/tests/support/tree.rs
pub struct Tree { /* parsed --tree JSON */ }
impl Tree { pub fn find(&self, key_glob: &str) -> Vec<&Node>; pub fn text_of(&self, key: &str) -> Option<String>; pub fn visible(&self, key: &str) -> bool; }
pub struct MarkAssert { pub name: String, pub present: Vec<String>, pub absent: Vec<String>, pub visible: Vec<String>,
                        pub text: BTreeMap<String, String>, pub count: BTreeMap<String, usize> }
pub fn check(tree: &Tree, a: &MarkAssert) -> Result<(), Vec<String>>;
```

## UI

None new. Snapshots per mark are review artefacts under `target/snaps/walkthroughs/`.

## Acceptance criteria

- [ ] Unit tests for `due_events` (by mark, by seconds, applied once) and for `Tree::find` globbing and `check`
      messages.
- [ ] `cargo test -p wb-app --test walkthroughs` passes `prototype-done` on the integration branch; deliberately
      breaking one expectation fails with the mark name in the message (checked once, recorded in `## Log`).
- [ ] Running the walkthrough twice produces byte-identical tree JSON at every mark (determinism check in the test).
- [ ] Scene audit passes: every feature has scenes; no scene has unmatched chctl calls.
- [ ] `--snap` reviewed: one PNG per mark in light and dark, looked at side by side by a reviewer.
- [ ] `scripts/walkthrough.sh prototype-done --video` produces a video a person watched (recorded in `## Log`).

## Out of scope

Live runs against real servers or Cloud (the per-milestone manual checklist), performance numbers (WB-052),
pixel-diff goldens.

## Files

`wb-app/walkthroughs/prototype-done/{script.json,assert.toml}`, `workbench/fixtures/scenarios/prototype-done.toml`
and its new fixtures, `wb-app/src/scenario_events.rs`, `wb-app/tests/{walkthroughs,scenes}.rs`,
`wb-app/tests/support/tree.rs`, `workbench/scripts/walkthrough.sh`.

## Notes

- The README's dependencies (WB-023, WB-026) cover only the first marks. The full story also needs WB-013,
  WB-027, WB-035, WB-039, WB-045, WB-046 and WB-047; the roadmap's "051 last" in wave 8 is what makes it work.
  Land the walkthrough with the marks whose features exist and add the rest as they merge.
- Headless runs use `InlineDriver` (WB-006), so chctl answers land in the same frame; the `+0.3` after each mark
  leaves time for motion to settle (Rune lands nothing on the first frame and springs settle in ≤ 0.4 s).
- The fake agent depends on a replayable PTY in wb-term (fixture bytes fed on the virtual clock). If WB-041/042
  didn't ship one, raise it with the orchestrator rather than adding it here (wb-term is theirs).
