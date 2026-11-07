# WB-025 — SQL editor tabs: highlight, run under cursor / selection / all

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-app | M | WB-003, WB-024-a, WB-024-c | WB-026, WB-028, WB-030, WB-044, WB-049, WB-051 |

## Summary

The Query tab's top half: a SQL editor on `rune_kit::TextArea` with ClickHouse-aware highlighting, a per-tab
target chip and database, run statement-under-cursor / selection / all, `.sql` open and save, unsaved state,
and the error position underlined in the editor. It owns the run pipeline that turns editor text into
`QueryRequest`s on WB-024's transports and hands events to the results area (WB-026) and status line (WB-027).

## Why

Builder and Analyst personas ([00-vision.md](../design/00-vision.md) item 3): the editor is where they spend
their time. Running exactly the statement under the cursor, and seeing where it failed, is the core loop.

## User stories

- As a Builder, I press ⌘↩ with the caret inside the second of three statements and only that one runs.
- As an Analyst, I open `report.sql`, run it all with ⇧⌘↩, and get one results tab per statement.
- As anyone, a syntax error underlines the failing token and puts the caret there.

## Behaviour

- **Tabs.** Tab kind `"query"` (WB-003 `TabSpec`, not singleton). ⌘T opens one on the toolbar's active target
  with the target's last database. Title: file name, else `Query N`; `TabTitle.dirty` when the buffer differs
  from the file on disk (or is non-empty for an untitled tab); `tag` = the target's env tag; `busy` while
  running. `close` returns `CloseVerdict::Confirm("Save changes to <name>?")` when dirty.
  `save`/`restore` persist `{ target, database, file, text, caret, unsaved }` through WB-003/WB-007 (buffer text
  capped at 1 MiB; larger untitled buffers are restored empty with a toast).
- **Target chip** (top-left of the editor): `Combobox` over InventoryStore ClickHouse targets (status dot, name,
  env badge). Changing target ends the tab's `Session` and resets the database to the target's default. A
  database `Select` beside it lists `SHOW DATABASES` (sessionless, cached per target); `USE x` that succeeds
  updates it. Targets the resolver cannot use (`NotReady`, `Unsupported`) stay selectable but the Run button
  is replaced by the fix ("Start server", "Wake", "Add password…").
  A Cloud target without a password shows a "Query API" chip with a tooltip: no progress, no settings, cancel
  may not stop the statement. The prod frame and read-only chip come from WB-049 via the slot `prod_frame(…)`.
- **Editor.** `TextArea::new(&tab.edit)` in the mono family (`Family::Mono`), no wrapping where Rune allows it
  (at 781e2b6d `TextArea` has no text-style option and multi-line fields always wrap, so the editor is Rune's
  `text_input` in `k.ty.mono` with the same caret, selection and focus outline),
  `.on_edit(..)`, `.on_key(..)`, `.on_change(..)`, `.decorations(spans)`. Spans = highlight + error mark +
  current-statement tint. Tab inserts two spaces (⇧Tab outdents the selected lines); ⌘/ toggles `-- ` on
  selected lines; Return keeps the line's indent. Status bar under the editor: `Ln 12, Col 5`, statement
  `2/3`, UTF-8 (the target route, `HTTP` / `Query API`, is the header's chip, not repeated here: FU-11).
- **Highlighting.** `rune_kit::syntax`'s built-in `sql` scanner is generic SQL (it lacks ClickHouse keywords,
  `#` comments, nested comments, heredocs and `{p:Type}`). Use WB-024's `lex::tokens` instead, mapped to
  `rune_kit::syntax::Syntax` kinds (Keyword, String, Number, Comment, Type for `Nullable(…)`-style type names
  after `::`/`CAST … AS`, Function for an identifier followed by `(`, Property for `{p:Type}`, Punctuation).
  Wrap it in `rune_kit::syntax::Highlighter::new(f).key("clickhouse-sql")` so output is cached per text, and
  turn ranges into spans with `SyntaxTheme::from_kit(&k).spans(&ranges, 0)`. Rune's `Highlighter` colours a
  text's first 32 KiB (cut at a line end); beyond that the text draws plain.
- **What runs** (`run::plan(text, selection, caret, mode) -> Vec<PlannedStatement>`):

  | Key | Selection empty | Selection non-empty |
  | --- | --- | --- |
  | ⌘↩ | `split` + `statement_at(caret)` → that statement | the selection, split; each piece runs in order |
  | ⇧⌘↩ | every statement in the buffer, in order | every statement in the buffer |

  Empty plans (only comments/whitespace) do nothing and flash the status bar. Run All stops at the first
  failure (setting `query.continue_on_error`, default off). Running is one at a time per tab; ⌘↩ while running
  does nothing (⌘. cancels, WB-027). Each statement keeps its absolute byte range in the buffer for error
  mapping; edits during a run shift or drop those ranges (the mark is dropped if its text changed).
- **Request building.** Per statement: `QueryRequest { sql: buffer[range], database, query_id: uuid v4,
  settings: tab settings (empty in v1), format: Rows (or `Raw` if the statement has its own FORMAT clause),
  max_rows: settings.default_row_limit (100 000), readonly: WB-049's policy for (target, tab), kind,
  session: Some(tab.session) when Caps.sessions, params: {} }`. Statements are sent byte-identical to the
  buffer slice. `SET`/`USE` successes are recorded in the tab's `Session` (WB-024). Statements on
  `ChctlQueryApi` targets run one per call. Every statement that reaches a terminal state is appended to the
  finished-run log below (history, WB-028, records from it).
- **Error position.** On `ServerError { position: Some(p) }`, the absolute byte is `stmt.range.start + p.byte`,
  clamped to the statement. The token containing it gets a red underline span (`Span::underline(danger)` with a
  faint `bg`), the caret moves there, and the editor scrolls it into view. The Messages tab (WB-026) shows the
  full error; clicking it re-selects the mark. The mark clears on the next edit inside that token.
- **Files.** ⌘O opens `.sql` (`tx.open_file` with `.filter("SQL", &["sql"])`) into a new tab (or the current
  one if it is untitled and empty); files over 5 MiB are refused with a toast. ⌘S saves (Save dialog for
  untitled, default dir = the active project), ⇧⌘S saves as. Writes are atomic (temp + rename). If the file
  changed on disk since load, saving asks "Overwrite changes made outside the workbench?". Encoding UTF-8 only;
  invalid UTF-8 is refused on open.
- **Enable Query API**: when `ChctlQueryApi` fails because `--no-auto-enable` refused a key binding (WB-024),
  Messages offers the action; it opens a `Dialog` naming the service and the change and, on confirm, re-runs once
  without `--no-auto-enable`.
- **Side pane.** A resizable left pane inside the Query tab (`PaneState`, 280 pt, collapsible) hosts the panes
  other issues register in `features/query/side_panes.rs` (a new registration point: one line per pane, each
  `SidePaneSpec { id, title, view }`; each pane's own feature binds its shortcut): Schema (WB-029, ⌥⌘1),
  History and Saved (WB-028, ⌘Y). A `SegmentedControl` picks the pane; the choice and width persist with the tab. With nothing
  registered the pane and its toggle are absent.
- **Finished-run log.** `QueryFeatureState::finished` is a ring of the last 256 `FinishedRun`s. Other features
  read entries newer than the last `seq` they saw in their `poll` (WB-028 records history, WB-029 refreshes the
  schema after DDL, WB-046 later reads DDL) instead of this issue calling them, so it merges before they exist.

## Data and commands

- `SHOW DATABASES` (sessionless) for the database picker.
- Uses WB-024: `split::{split, statement_at}`, `lex::tokens`, `Session`, `ConnectionResolver`, `QueryTransport`.

```rust
// wb-app/src/features/query/state.rs
pub struct QueryTab { pub target: Option<TargetId>, pub database: Option<String>, pub edit: rune::TextEdit,
    pub file: Option<FileRef>, pub saved_text_hash: u64, pub session: wb_query::session::Session,
    pub run: Option<RunState>, pub error_mark: Option<Range<usize>>, pub results: ResultsState /* WB-026 */ }
pub struct FileRef { pub path: PathBuf, pub mtime: SystemTime }
pub struct PlannedStatement { pub range: Range<usize>, pub kind: StatementKind, pub raw_format: Option<String> }
pub enum RunMode { Current, All }
pub fn plan(text: &str, selection: Range<usize>, caret: usize, mode: RunMode) -> Vec<PlannedStatement>;
pub struct QueryFeatureState { pub tabs: HashMap<TabId, QueryTab>, pub finished: VecDeque<FinishedRun>,
    pub next_seq: u64, /* event channel from workers */ }
pub struct FinishedRun { pub seq: u64, pub tab: TabId, pub target: TargetId, pub target_name: String,
    pub database: Option<String>, pub sql: Arc<str>, pub kind: StatementKind, pub route: Route,
    pub query_id: Option<String>, pub outcome: RunOutcome /* Ok | Capped | Error | Cancelled | Abandoned */,
    pub error: Option<(i32, Option<String>)>, pub result_rows: Option<u64>, pub read_rows: Option<u64>,
    pub read_bytes: Option<u64>, pub written_rows: Option<u64>, pub elapsed: Duration,
    pub file: Option<PathBuf>, pub started: SystemTime }
impl FinishedRun { pub fn ok(&self) -> bool; }
pub struct SidePaneSpec { pub id: &'static str, pub title: &'static str,
    pub view: fn(&AppState, TabId, &mut ViewCtx) -> rune::El }
pub static SIDE_PANES: &[&SidePaneSpec]; // features/query/side_panes.rs, registration point
```

## UI

```
┌ [● local-dev ▾] [analytics ▾] [HTTP]                                  ▸ Run ⌘↩  ▸▸ Run all ⇧⌘↩ ┐
│ 1  SELECT toStartOfHour(ts) AS h, count()                                                       │
│ 2  FROM events                                                                                   │
│ 3  WHERE ts > now() - INTERVAL 1 DAY ~~~~                                                        │
├──────────────────────────────────────────────────────────────────────────────────────────────────┤
│ Ln 3, Col 38 · statement 1/1 · HTTP                                                              │
```
(Line numbers are drawn only if Rune gives a way to align a gutter with `TextArea` lines; see Notes.)

Keys: `query/tab/<id>`, `query/editor`, `query/target`, `query/database`, `query/run`, `query/run-all`,
`query/route`, `query/status-bar`, `query/error-mark`, `query/enable-query-api`. Scenes: `query-empty`,
`query-typed` (highlighted multi-statement buffer), `query-error-mark` (syntax error underlined),
`query-dirty` (unsaved title), `query-api-route` (Cloud target without password), `query-not-ready` (stopped
local target). Actions registered with WB-009 ids `query.new_tab`, `query.run`, `query.run_all`, `query.open`,
`query.save`, `query.save_as`, `query.toggle_comment`.

## Acceptance criteria

- [ ] Unit: `plan` picks the statement under the caret, between statements (same-line rule), inside comments,
      with a selection spanning two statements, and for Run All; byte ranges are absolute.
- [ ] Unit: the lexer-to-`Syntax` mapping colours `PREWHERE`, `FINAL`, `# comment`, `$$x$$`, `{id:UInt64}` and
      `::DateTime64(3)` (golden ranges).
- [ ] `rune::Runtime` test: type two statements, put the caret in the second, press ⌘↩ on a target backed by
      WB-024-a's `ScriptedTransport`; it records exactly one request whose `sql` is the second statement's bytes,
      with `session` set.
- [ ] `rune::Runtime` test: ⇧⌘↩ over three statements where the second fails stops after it (the scripted
      transport saw exactly two requests, in order) and the tab holds two result entries, the second an error.
- [ ] `rune::Runtime` test: a syntax-error fixture at byte 20 of statement 2 places `query/error-mark` over the
      right token and the caret at that absolute byte.
- [ ] `rune::Runtime` test: open via scripted file dialog (`Runtime::resolve_file_dialog`), edit, title shows
      dirty, ⌘S writes the file (temp dir), title clean; closing a dirty tab asks to confirm.
- [ ] `--tree` assertion on `query-api-route`: `query/route` text is `Query API`; `query-not-ready`: `query/run`
      absent and a "Start server" button present.
- [ ] `--snap` reviewed: every scene above; highlight colours readable.
- [ ] Unit: buffers over 1 MiB are not persisted; restore of a saved tab brings back target, database and text.

## Out of scope

Results grid and Messages tab (WB-026), progress/cancel (WB-027), history UI (WB-028), completion (WB-030),
prod read-only policy and write detection (WB-049; this issue only calls its policy function), formatting SQL.

## Files

- Owns `wb-app/src/features/query/{mod,state,editor,highlight,run,files,target_chip,side_pane}.rs` and
  `wb-app/tests/query_editor.rs` (`--tree` checks; `chwb` is a binary crate, so the `rune::Runtime` tests live in
  `features/query/tests.rs`); creates and owns the registration point `features/query/side_panes.rs` (empty
  `SIDE_PANES` list; WB-028 and WB-029 register).
  `highlight.rs` exposes `pub fn spans(text: &str, k: &Kit) -> Vec<Span>` for read-only SQL elsewhere (DDL views).
- Registration points: `features/mod.rs` (`mod query;` + `&query::FEATURE`), `actions.rs` (the action ids
  above), `scenes.rs` (the scenes above), `state.rs` (`pub query: QueryFeatureState`).

## Notes

- Rune's `TextArea` has no line-number gutter and wraps by default (rune-kit README, `text_input.rs` at
  781e2b6d). Check Rune for a no-wrap option and for per-line geometry; if neither exists, ship without a gutter
  (status bar shows Ln/Col) and leave long lines wrapping. Large files (> 5 MiB) are out of scope per D-01.
- Check Rune for caret geometry (needed by WB-030's popup and for scrolling the error mark into view);
  `TextEdit::line_of_byte` / `line_range` exist, a caret rect may not.
- ⌘O / ⌘S / ⇧⌘S / ⌘/ follow [02-ux.md](../design/02-ux.md#navigation-and-keys). ⌘E (open table data viewer)
  belongs to WB-033.
- Rune's `TextArea` handles ⌘Z/⇧⌘Z; programmatic edits (toggle comment, indent) should use `TextEdit` methods
  (`set_selection`, `insert`) inside one undo group so they undo as one step.
- Persisting buffer text in `workspace.json` is a choice; if WB-007 prefers, buffers can live in
  `~/.clickhouse/workbench/buffers/<tab-id>.sql` (would need a row in the 01-architecture persistence table).

## Log


- 2026-11-06 — merged. Landed: the `query` tab (target and database pickers, route chip, Run / Run all, fix buttons
  when a target can't take queries), mono editor with ClickHouse highlighting from `lex::tokens`, statement tint and
  error mark, editing keys, `run::plan` for caret/selection/all (session, prod readonly from `SafetyPolicy`, row
  limit, `Format::Raw` for own FORMAT, SET/USE tracking), `.sql` open/save with atomic writes and change detection,
  dirty titles and close confirm, persistence, the "Enable Query API" dialog, the `side_panes.rs` registration point,
  seven actions, eight scenes, Runtime tests on `ScriptedTransport`. Doc fixes: highlighting caps at 32 KiB
  (rune-kit's limit); editor is `text_input` in the mono style (TextArea has no style option and always wraps). Left
  (FU-03): no real transport is installed in `s.query.resolver` yet; own Tokio runtime and 16 ms poll instead of
  Services' handle and waker; `TabSession` stands in for `wb_query::session`. Results preview until WB-026; prod frame
  until WB-049; fix buttons toast until WB-013/019; no line gutter (Rune limitation).
