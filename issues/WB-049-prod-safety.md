# WB-049 — Prod safety: `readonly=2`, unlock per tab, write detection

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M5 | wb-core, wb-query, wb-app | M | WB-022, WB-025 | — |

## Summary

Implement [D-12](../design/04-decisions.md#d-12--prod-safety) end to end: query tabs on `prod`-tagged targets
run read-only (`readonly` set on every query) until unlocked for that tab, the editor shows a red top edge and a "read-only" chip, a
conservative SQL classifier warns before a write runs, and destructive SQL on prod goes through the typed-name
confirmation. It builds on WB-022, which already owns tags, `SafetyPolicy`, per-action confirmation levels and
the confirmation dialog; this issue adds the query side and a guard that no destructive path skips them.

## Why

Principle 4, "safe around prod" ([00-vision.md](../design/00-vision.md#principles)). The operator persona runs
queries next to prod all day; the agent supervisor rolls back what an agent did and must not make it worse.

## User stories

- As an operator, I open a query tab on `prod-eu`; an `INSERT` I paste fails server-side as read-only, and the
  app told me before I ran it.
- As an operator, deleting a prod service asks me to type `prod-eu` and lists what will be lost.

## Behaviour

- **Policy** comes from WB-022's `SafetyPolicy` (`is_prod`, `query_readonly_default`, `confirmation_for`). This
  issue adds query-side helpers in `wb_core::safety` (below). A tag change applies to open tabs immediately; a tab
  whose target becomes prod relocks.
- **Per-tab unlock**: each query tab holds `Unlock { Locked, Unlocked { at } }`. The lock chip in the editor
  header (`prodsafety/lock`) toggles it: unlocking asks for a click confirmation ("Allow writes to prod-eu in
  this tab"), relocking is immediate. Unlock never persists: it is not saved in `workspace.json` (WB-003's
  `TabSpec::save` for query tabs omits it), and it ends when the tab closes, its target changes, or the app quits.
- **Read-only enforcement**: while locked, `QueryRequest.readonly = true`, which WB-024's `HttpDirect` sends as
  `readonly=2`, never `readonly=1` (see Notes). For `ChctlQueryApi` targets (no settings flag exists on `cloud
  service query` until [CHG-07](CHG-07-query-api-json-errors-settings.md)'s `--setting readonly=2`),
  statements classified as anything but `Read` are blocked client-side while locked, with "Unlock this tab to
  run writes on prod-eu"; OAuth-only sessions are read-only server-side anyway.
- **Classifier** (`wb_query::sql_class::classify`, using WB-024's lexer so strings, quoted identifiers and comments
  are skipped): per statement, the first significant keyword after leading comments, parentheses and a
  `WITH … ` prefix (a `WITH` followed by `INSERT` is a write):

  | Class | First keyword(s) |
  | --- | --- |
  | `Read` | `SELECT`, `WITH…SELECT`, `SHOW`, `DESCRIBE`/`DESC`, `EXPLAIN` (any), `EXISTS`, `USE`, `VALUES` |
  | `Write(Data)` | `INSERT`, `UPDATE`, `DELETE FROM … WHERE …`, `ALTER … UPDATE`, `OPTIMIZE` |
  | `Write(Ddl)` | `CREATE`, `ALTER` (other), `RENAME`, `EXCHANGE`, `ATTACH`, `MOVE` |
  | `Destructive` | `DROP`, `TRUNCATE`, `DETACH`, `REPLACE` / `CREATE OR REPLACE` (they swap out the old table's data), `ALTER … DELETE / DROP / CLEAR / DETACH / REPLACE …`, `DELETE FROM` without `WHERE` |
  | `Admin` | `SYSTEM`, `KILL`, `GRANT`, `REVOKE`, `SET` (session settings), `BACKUP`, `RESTORE`, `UNDROP` |
  | `Unknown` | anything else, and any statement containing a `readonly` setting override |

  `Unknown` is treated as a write. A multi-statement run takes the most severe class. The classifier is a warning
  aid, not a security boundary; the server's `readonly` is the boundary.
- **Warning before run** on any prod tab: a non-`Read` statement shows an inline banner over the editor
  (`prodsafety/warning`) "This looks like a write (DROP) on prod-eu" with Run anyway / Cancel when unlocked, or
  "Unlock to run" when locked (over HTTP also "Run read-only", which sends it with `readonly=2` so the server
  refuses a write with code 164; over the Query API only "Unlock to run"). `Destructive` on an unlocked prod tab additionally needs WB-022's dialog
  (`confirm::request`) at `Confirmation::TypedName`, with the statement in place of the command list.
  Non-prod tabs: `Destructive` gets `Confirmation::Simple`.
- **Red frame**: prod query editors draw a 2 pt `editor.prod_frame` top edge and a "read-only" chip while
  locked; unlocked shows "writes allowed" in the same colour, filled. Tab titles of prod tabs carry the `prod`
  badge (`TabTitle.tag`).
- **Never automatic**: no code path issues a mutating chctl command or a non-`Read` query to a prod target
  without passing through WB-022's confirmation or an unlocked tab. A unit test drives every registered destructive action's
  `run` on a prod target in a test harness and asserts the dialog opens instead of a command being submitted.

## Data and commands

No new chctl commands; destructive actions keep their own commands.

```rust
// wb-core/src/safety.rs
pub enum StatementClass { Read, Write(WriteKind), Destructive(&'static str), Admin(&'static str), Unknown }
pub enum WriteKind { Data, Ddl }
pub enum Frame { Normal, Danger }
pub enum Unlock { Locked, Unlocked { at: AppTime } }
pub enum RunVerdict { Run { readonly: bool }, Warn { class: StatementClass, readonly: bool },
                      NeedsUnlock { class: StatementClass }, NeedsConfirm { class: StatementClass, level: Confirmation } }
// `prod` comes from SafetyPolicy::is_prod; Confirmation is WB-022's.
pub fn check_run(prod: bool, unlock: &Unlock, class: &StatementClass, transport_has_settings: bool) -> RunVerdict;
pub fn frame(prod: bool) -> Frame;

// wb-query/src/sql_class.rs
pub fn classify(sql: &str) -> StatementClass;               // one statement
pub fn classify_all(sql: &str) -> (StatementClass, Vec<StatementClass>); // most severe + per statement

```

## UI

```
┌ orders.sql ── prod-eu  ▌prod▐ ─────────────────────── 🔒 read-only ┐   ← 2 pt red top edge
│ ⚠ This looks like a write (DROP TABLE) on prod-eu.   [Unlock to run] │
│ 1  DROP TABLE events_old                                            │
```

Keys: `prodsafety/lock`, `prodsafety/warning`, `prodsafety/warning/run`, `prodsafety/frame`; the dialog keeps
WB-022's `env_tags/confirm*` keys. Scenes: `prodsafety-locked` (prod query tab with a SELECT),
`prodsafety-write-warning` (locked, DROP typed), `prodsafety-unlocked`, `prodsafety-drop-confirm` (unlocked, DROP,
typed-name dialog open).

## Acceptance criteria

- [ ] Unit tests for `classify`: every keyword row; keywords inside strings, comments and backticks ignored;
      `WITH x AS (…) INSERT …` is a write; `select` lower-case; `SETTINGS readonly = 0` → `Unknown`; empty → `Read`.
- [ ] Property test: `classify` never panics and never returns `Read` for input starting with a write keyword
      after arbitrary leading whitespace/comments.
- [ ] Unit tests for `check_run` over the prod × unlock × class × transport matrix.
- [ ] `rune::Runtime` test: on an unlocked prod tab, running `DROP TABLE x` opens WB-022's dialog at TypedName
      and submits nothing until the name is typed; Cancel submits nothing.
- [ ] `rune::Runtime` test: unlock, close the tab, reopen from history: locked again; the saved tab JSON has no
      unlock field.
- [ ] Unit test (harness): every action in `ACTIONS` flagged destructive opens the confirm dialog on a prod
      target and submits nothing to the driver.
- [ ] `--snap` reviewed: four scenes; the frame and chip read clearly.
- [ ] Integration (`FakeClickHouse`): a locked prod tab's request carries `readonly=2` (never `readonly=1`) next to
      WB-024's pinned output settings.
- [ ] Live check by a person (recorded in `## Log`): on a local server tagged prod, `INSERT` and `CREATE` fail
      with ClickHouse's readonly error, while a `SELECT` with `readonly=2` and the pinned output settings still
      runs and, on a server ≥ 25.1, still streams `JSONCompactEachRowWithProgress` progress rows.

## Out of scope

Tags, `SafetyPolicy`, per-action confirmation levels and the dialog (WB-022), Cloud delete consequences
content (WB-019), the migration flow (WB-040),
bridge redaction (WB-044/WB-048), server-side users or roles.

## Files

`wb-core/src/safety/query.rs` (beside WB-022's policy), `wb-query/src/sql_class.rs`,
`wb-app/src/features/prodsafety/{mod,banner,lock}.rs`, scene files. Registration points: `features/mod.rs` (+2),
`scenes.rs` (+4), `state.rs` (+1).

## Notes

- Split with WB-022: it owns tags, badges, `SafetyPolicy`, the per-action confirmation table and the dialog;
  this issue owns unlock, `readonly` wiring, the classifier, banner, frame and the never-automatic guard test.
- `readonly=2`, never `readonly=1` (D-12): with 1 the server rejects every other setting in the same request (code
  164), including the transport's pinned output settings. `readonly=2` still forbids writes and DDL.
- The classifier lives in `wb-query` (it needs the lexer) and its result type in `wb-core`.

## Notes from review

- 2026-11-06 snapshot review after waves 3–4: no scene shows the prod editor's red top edge and "read-only" chip.
  Add one (`query-prod-locked`, plus `query-prod-unlocked`), and make sure the yellow rule under the query toolbar is
  not mistaken for it.

## Log


- 2026-11-07 — merged. Landed: `wb-core/safety/query.rs` (`StatementClass`, `check_run`, full prod × unlock × class ×
  transport matrix test), `wb-query/sql_class.rs` (classifier on WB-024's lexer, with proptests),
  `features/prodsafety/` (per-tab unlock, never persisted; run gate called from WB-025's `run::start_plan`; prod
  frame, lock chip and write banner; TypedName confirm for destructive statements on unlocked prod tabs). Drift fixed
  in the issue: `REPLACE`/`CREATE OR REPLACE` count as destructive; a locked HTTP tab also offers "Run read-only".
  Passed round 1.
