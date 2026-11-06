# WB-008 — Command log: every chctl call, copy as script

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-core, wb-app | S | WB-003, WB-004, WB-007 | WB-046 |

## Summary

Keep every `CommandRecord` the app emits in a `CommandLog` (in memory, mirrored to `commands.jsonl`), and show it
in a **Command log** dock tab: a filterable list, details in the inspector, copy one command, and copy the
filtered set as a runnable shell script with secrets redacted.

## Why

Principle 2, "show the command" ([00-vision.md](../design/00-vision.md#principles)): anything done in the app
can be scripted or handed to an agent. The log is also the app's own source of truth for `app:workbench` events
in the activity timeline (WB-046).

## User stories

- As a builder, I start a server from the app, then copy the exact command into my README.
- As an agent supervisor, I filter to failed mutating commands and copy them to hand to an agent.

## Behaviour

- **Store** (`wb_core::CommandLog`, implements `wb_chctl::CommandSink`): records arrive as `Queued`, `Running`,
  then a final outcome, all with the same `id`; the log updates the entry in place (the latest unfinished entry with
  the same `id` and `invocation_id`: two fakes, a hand-made record and the previous session all number from 1, so
  the log gives every entry its own `id`). Keeps the latest 2 000 in a
  ring; each finished record is appended to `commands.jsonl` through the persistence writer (WB-007) as
  `{"v":1, ...CommandRecord}`. On start, the last 500 lines are loaded so the log shows the previous session,
  marked with a "previous session" divider. Thread-safe (`Mutex` + generation counter); `snapshot_since(gen)`
  lets `poll` check for changes without copying when nothing changed. Beyond the sketch below: `attach_store`
  (the app has its store only at `setup`), `previous_len`, and `restamp` (scenes pin times). Every record's `actor` is `app:workbench`
  (WB-004 sets `CLICKHOUSECTL_ACTOR=app:workbench`; CHG-02's vocabulary), so the log and a future chctl journal
  line for the same run agree.
- **Dock tab** `Command log` (feature `commandlog`, `DockSpec` item id `commandlog`): a `rune_kit::Table` with
  columns Time (`HH:MM:SS`), Command (mono, truncated, full text in tooltip), Where (project dir basename or org
  name), Duration, Outcome (✓, ✕ code, ⌛ queued/running, ⊘ cancelled, ⏱ timeout). Newest at the bottom; the
  table follows the end unless the user scrolled up. 2 000 rows scroll without dropped frames (Table is
  virtualized).
- **Filter row**: a `TextInput` (substring over the displayed command, label, target, code; case-insensitive)
  and a `SegmentedControl` All / Mutating / Failed. Filter state is per session (not persisted).
- **Selection** sets `Selection::Item { feature: "commandlog", id }`; the inspector shows label, full command,
  cwd, env names (values never), started, duration, exit, error `code` (a `CommandRecord` carries no error message;
  the job or toast that ran it shows that), and the record's `target`.
  `commands` = `[record display]`, so the shell adds the copy button.
- **Copy one**: row context menu "Copy command" and ⌘C on a selected row copy `cd <cwd> && <command>` when cwd is
  set, else `<command>`, via `Tx::copy`.
- **Times** are UTC (`Time (UTC)` column, ISO in the inspector): the app has no time-zone data, and snapshots stay
  the same on every machine.
- **Copy as script** (button `commandlog/copy-script`, copies the filtered rows, oldest first):
  ```bash
  #!/usr/bin/env bash
  # ClickHouse Workbench command log, 14 commands, exported 2026-11-06T12:04:00Z
  # Secrets are shown as <redacted>; supply them (e.g. CLICKHOUSE_CLOUD_API_SECRET) before running.
  set -euo pipefail
  (cd '/Users/me/acme' && clickhousectl local clickhouse start default --json)   # ok, 2.1 s
  # clickhousectl cloud service start 4b1e… --org-id … --json                   # failed: auth_required
  ```
  Failed, cancelled and timed-out commands are included as comments; queued/running ones are skipped. Arguments
  are single-quoted where needed (`'` → `'\''`), after value redaction, so `<redacted>` is always one quoted word.
  Commands carry `--json` exactly as run.
- **Redaction**: the log only ever holds redacted `CommandRecord`s (WB-004); the export adds no data. A test
  runs the export over records built from invocations carrying a sentinel secret in every possible slot.
- Empty state: "No commands yet. Everything the app runs with clickhousectl appears here."

## Data and commands

No chctl of its own. Public surface:

```rust
// wb-core/src/command_log.rs
pub struct CommandLog { /* ring, generation, store */ }
impl CommandLog {
    pub fn new(store: Option<Arc<dyn RawStore>>, capacity: usize) -> Arc<CommandLog>;
    pub fn load_previous(&self, max: usize);
    pub fn generation(&self) -> u64;
    pub fn records(&self) -> Vec<CommandRecord>;            // oldest first
    pub fn get(&self, id: u64) -> Option<CommandRecord>;
}
impl wb_chctl::CommandSink for CommandLog { fn record(&self, r: &CommandRecord); }
pub enum LogFilter { All, Mutating, Failed }
pub fn filter(records: &[CommandRecord], text: &str, f: LogFilter) -> Vec<&CommandRecord>;
pub fn shell_line(r: &CommandRecord) -> String;                // one runnable line, quoted
pub fn export_script(records: &[&CommandRecord], now: std::time::SystemTime) -> String;
pub fn shell_quote(arg: &str) -> String;
```

(`RawStore` is WB-007's object-safe store; `None` in tests keeps the log in memory only.)

## UI

```
[Terminal] [Command log] [Jobs]                                   [Filter…      ] (All|Mutating|Failed) ⧉ Copy as script
 12:04:01  clickhousectl local clickhouse list --json                     acme       0.04 s   ✓
 12:04:07  clickhousectl local clickhouse start default --json            acme       2.10 s   ✓
 12:05:12  clickhousectl cloud service start 4b1e… --org-id … --json      Acme Inc   0.31 s   ✕ auth_required
```

Keys (inside the tab's root `commandlog`, found by path suffix): `commandlog/table` (rune-kit keys its rows
`…/rows/<id>`; the row's command cell is `commandlog/row/<id>`), `commandlog/filter`, `commandlog/kind`,
`commandlog/copy-script`, `commandlog/empty`, `commandlog/no-match`, `commandlog/previous-session`,
`commandlog/this-session`. Scroll scopes match whole path segments, so the table's own key is `table`, not
`commandlog/table`. Scenes: `commandlog-empty`, `commandlog-populated` (30 records from `m0-demo.toml` including one
failure, one cancelled, one secret-bearing login), `commandlog-filtered-failed`, `commandlog-previous-session`.

## Acceptance criteria

- [ ] Unit test: Queued → Running → Ok updates one entry; ring drops the oldest past capacity.
- [ ] Unit test: `filter` by text and by each `LogFilter`.
- [ ] Unit test: `export_script` golden output for a fixed record set (structure: shebang, `set -euo pipefail`,
      one line per record, failures commented); a record with `'` in an argument quotes correctly
      (`bash -n` on the output passes).
- [ ] Unit test: sentinel secret appears nowhere in `records()`, `commands.jsonl`, or `export_script`.
- [ ] Unit test: restart loads the previous 500 records with a divider.
- [ ] `rune::Runtime` test: selecting `commandlog/row/<id>` fills the inspector with that record's command; ⌘C
      requests a clipboard write of `shell_line`.
- [ ] `rune::Runtime` test: typing in `commandlog/filter` narrows rows; `poll` returns false when no record
      arrived.
- [ ] `--snap` reviewed: three scenes.

## Out of scope

Activity timeline merging (WB-046), human/agent commands from a chctl journal (CHG-02, WB-047), re-running a
command from the log (deliberately absent: contract rule 3).

## Files

`wb-core/src/command_log.rs`, `wb-app/src/features/commandlog/{mod,view,inspector}.rs`, scene files.
Registration points: `features/mod.rs` (+2), `scenes.rs` (+3), `state.rs` (+1), `actions.rs` (+1 once WB-009
exists: `commandlog.copy-script`).

## Notes

- The app wires `CommandLog` as the `CommandSink` for both `ChctlRunner` and `FakeChctl` (in WB-006's
  `services.rs`; this issue changes that one line).
- `rune_kit::Table` needs `row_id`; use the record id. Check Rune for whether `Table` can stick to the bottom
  like `ScrollSpec { stick_bottom }`; if not, call `tx.scroll_into_view` on the newest row when following.

## Log


- 2026-11-06 — merged. Landed: wb-core `command_log` — `CommandLog`, the app's one `CommandSink` (latest 2 000
  records updated in place, own ids, WB-048 value redaction on top of flag redaction, `commands.jsonl` mirror, the last
  500 read back as the previous session), filtering, `shell_quote` and `export_script` (redact before quoting; checked
  with `bash -n`); wb-app `features/commandlog/` — the dock tab (Table, filter, All/Mutating/Failed, "Copy as script",
  session divider, follow-newest), inspector, "Copy command", the `commandlog.copy-script` action, four scenes
  (`commandlog-populated` is the M0 demo: 30 m0-demo records incl. the demo job, a failure, a cancel, a redacted login).
  Every runner and fake the app builds now records into the log (WB-006's DropSink is gone; WB-016's PTY login
  records too). Doc fixes: key paths (`commandlog/table`), UTC times, the extra scene. Left: the inspector shows the
  error code and exit only (`CommandRecord` has no message); `commandlog-populated`'s 31st row (WB-016's auth check)
  takes its time from the clock, so `--tree` can differ between runs (below the fold in the PNG).
