# WB-026 — Results grid: typed cells, virtualized, copy, multiple result sets

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-app | M | WB-024-a, WB-025 | WB-027, WB-031, WB-032, WB-033, WB-051, WB-052 |

## Summary

The Query tab's bottom half: a results area with one entry per executed statement, each showing a
`rune_kit::Table` over WB-024's column-typed `ResultSet` with typed rendering and alignment, NULL styling, an
expand popover for wide and nested values, client-side sort of loaded rows, column resize, copy as TSV, and the
row-cap notice. It also owns the results area's sub-tabs (Results, Messages, plus slots for Chart, Stats and
Explain registered by WB-031/WB-032), and is reusable as a plain grid by the Table page (WB-033).

## Why

Analyst and Builder personas ([00-vision.md](../design/00-vision.md) item 3, principle 3): 100k rows must scroll
at 120 Hz, numbers must line up, and NULL must never look like an empty string.

## User stories

- As an Analyst, I scroll 100 000 rows without a dropped frame and sort by a column of loaded rows.
- As a Builder, I click a `Map(String, Array(UInt64))` cell and see it pretty-printed, then copy it.
- As anyone, I select twenty rows and paste them into a spreadsheet as TSV with a header.

## Behaviour

- **Result entries.** Each planned statement (WB-025) creates `ResultEntry { stmt_index, sql_range, kind,
  state: Running | Rows(ResultSet) | Raw(Text) | Done(Summary) | Failed(QueryError) | Cancelled }`. A strip above
  the grid lists entries when there is more than one: `1 SELECT ✓ 24 rows`, `2 INSERT ✓ 1.2k written`,
  `3 ✕ Code 60`. Keys ⌥⌘← / ⌥⌘→ move between them. Selecting an entry re-highlights its statement in the editor
  (WB-025 span). Entries reset on the next run.
- **Sub-tabs** (`SegmentedControl`): Results · Messages, then registered panes (`results::PANES`, a
  registration list in `features/results/panes.rs`: `chart` from WB-032, `stats` and `explain` from WB-031).
  Non-row statements open on Messages ("OK · 1 234 rows written · 0.12 s"); errors open on Messages.
- **Grid.** `Table::new(get, get_mut, len, row_id)` with `get` reaching the active entry's `TableState`,
  `len` = loaded rows, `row_id` = the source row index through the sort permutation (so selection follows rows
  across a re-sort). `.zebra(true)`, `.name("Results")`. One `TableColumn` per schema column: title = column
  name with its type in faint text beneath (`Cell::el` header is not available, so the type goes in the header
  tooltip and a second faint line if Rune's header allows; check Rune), `width` from content sampling (first 200
  rows, mono glyph width, clamped 60–480 pt), `.min(40.0)`, `.resizable(true)`; widths persist per tab via
  `TableState::set_column_width`. A leading row-number column (faint, mono).
- **Typed rendering** (from `CellRef`):

  | Type | Text | Align | Style |
  | --- | --- | --- | --- |
  | Ints, UInt128/256 | exact digits; optional digit grouping (thin space) per column via header menu, default off | right | `Cell::mono()` |
  | Float32/64 | server shortest form; `nan`, `inf`, `-inf` as words | right | mono |
  | Decimal(P,S) | fixed S decimals (pinned trailing zeros), so points align | right | mono |
  | Bool | `true` / `false` | left | — |
  | String, FixedString | first line, control chars as `⏎ ⇥ \0` faint glyphs; > 256 chars truncated with "…" | left | — |
  | Date, DateTime, DateTime64 | server text as is (already in column tz); tz shown in header tooltip (`DateTime64(3, 'Europe/Berlin')`) | left | mono |
  | UUID, IPv4, IPv6 | as text | left | mono |
  | Enum | name | left | — |
  | LowCardinality(T) | as T | as T | as T |
  | Array, Map, Tuple, Nested, JSON, Dynamic, Variant | compact one-line JSON-ish (`[1, 2, 3]`, `{k: 1}`), max 256 chars | left | mono, faint brackets |
  | AggregateFunction | `‹state · N bytes›` | left | muted |
  | NULL (any Nullable) | `NULL` | as the type | `Cell::el` with italic faint text (`Span::italic`) |
  | empty string | nothing | — | distinct from NULL by design |

- **Expand popover.** Double-click, Return (`on_open`) or Space on a row's focused cell, or context menu
  "Expand", opens a Popover anchored to the cell: pretty-printed value (JSON indented 2, strings with real line
  breaks), syntax-coloured via `rune_kit::syntax::highlight(Some("json"), …)`, selectable text, Copy button,
  byte/char counts, scroll for big values (cap 1 MiB shown). Esc closes.
- **Cell cursor.** Rune's `Table` has a row cursor only. The app keeps `cursor_col` (Left/Right through an
  `on_key` wrapper, clicks through `Cell::el` press handlers) and draws the focused cell's outline in its
  `Cell::el`. Copy and expand act on (row cursor, `cursor_col`).
- **Sort.** Header click → `on_sort(column, dir)` → compute a permutation with `ResultSet::cmp_rows` (typed,
  NULLs last in both directions as ClickHouse's default, stable, Enum by value, IPs/UUIDs by their numeric key)
  on a `rune::Latest` worker over a cheap `ResultSet` clone (Arc'd chunks). While sorting, the header shows a
  spinner; a third click clears the sort. Banner when capped: "Sorted the 100 000 loaded rows, not the full
  result — add ORDER BY to sort on the server."
- **Copy.** ⌘C: selected rows (or the cursor row) as TSV in ClickHouse TabSeparated escaping (`\t`, `\n`, `\\`,
  NULL as `\N`). ⇧⌘C: same with a header line. Context menu: Copy value (raw, unescaped), Copy row as JSON,
  Copy column name, Copy as `IN (…)` list (quoted literals via `lex::quote_string`). ⌘A selects all loaded rows.
  Copies over 50 MB ask first. Uses `tx.copy`.
- **Streaming.** Rows append while the query runs; the table never animates rows in, the scroll position holds
  (`El::scroll_anchor()` not needed at the top; following the end is off). Column widths are sampled once, from the
  first chunk, and not re-sampled during the stream.
- **Row cap.** When `ResultSet::is_capped()`, a notice above the grid: "Showing the first 100 000 rows. The query
  was stopped there. Export streams the full result." with Export (WB-032) and "Change limit" (settings).
- **Raw output.** A statement with its own `FORMAT` clause shows the bytes as selectable mono text (first 2 MiB,
  then "truncated; export to see all").
- **Empty result.** Columns shown, body text "0 rows".

## Data and commands

None of its own. Reads `wb_query::result::{ResultSet, CellRef, Schema}` and `QueryEvent`s routed by WB-025.

```rust
// wb-app/src/features/results/mod.rs (as landed; WB-025's run pipeline fills the WB-025 fields)
pub struct ResultsState { pub entries: Vec<ResultEntry>, pub active: usize }
pub struct ResultEntry { pub sql: Arc<str> /* as executed */, pub kind: StatementKind,
    pub range: Option<Range<usize>>, pub query_id: Option<String>,
    pub rows: ResultSet, pub bytes: Vec<u8> /* own FORMAT */, pub state: EntryState /* WB-025: Queued | Running | Done(RunOutcome) */,
    pub error: Option<QueryError>, pub progress: Option<Progress>, pub elapsed: Duration, /* … */
    pub table: rune_kit::TableState, pub perm: Option<Arc<[u32]>>, pub cursor_col: usize,
    pub expanded: Option<(usize, usize)>, pub group_digits: HashSet<usize>,
    pub pane: Option<&'static str> /* picked sub-tab; None follows the entry */, /* … */ }
// "Rows" = `has_rows()` (a schema arrived), "Raw" = non-empty `bytes`, "Failed" = `is_error()`.
/// Where a grid finds its entry: `results::ActiveEntry` (the active query tab), or WB-033's page.
/// Rune's `Table` takes `fn` pointers, so the source is a type, not a pair of closures.
pub trait EntrySource: 'static { fn get(s: &AppState) -> Option<&ResultEntry>;
    fn get_mut(s: &mut AppState) -> Option<&mut ResultEntry>; }
/// Reusable grid for WB-033: builds the Table and its popovers for `E`'s entry.
pub fn grid<E: EntrySource>(opts: GridOptions, s: &AppState, vcx: &mut ViewCtx) -> rune::El;
pub struct GridOptions { /// None = client-side sort of loaded rows (default); Some = the caller sorts on the server.
    pub on_sort: Option<fn(&mut AppState, &str, rune_kit::SortDir, &mut rune::Tx)>, pub row_numbers_from: u64 }
pub fn render_cell(cell: CellRef<'_>, ty: &ChType) -> CellText; // text, align, style; unit-tested
pub fn to_tsv(rs: &ResultSet, rows: impl Iterator<Item = usize>, header: bool) -> String;
pub static PANES: &[&PaneSpec];   // registration point: chart, stats, explain
pub struct PaneSpec { pub id: &'static str, pub title: &'static str,
    pub view: fn(&AppState, TabId, &mut ViewCtx) -> rune::El, pub available: fn(&ResultEntry) -> bool }
```

## UI

```
 [1 SELECT ✓ 24 rows] [2 INSERT ✓ 1.2k written] [3 ✕ Code 60]
 (Results) Messages  Chart  Stats  Explain
 ⚠ Showing the first 100 000 rows. The query was stopped there.  [Export…] [Change limit]
 ┌────┬─────────────────────┬──────────┬────────────────┬──────────┐
 │  # │ h          DateTime │ count()  │ tags     Array │ ratio    │
 │  1 │ 2026-11-06 00:00:00 │    51204 │ ['a', 'b']     │   0.0412 │
 │  2 │ 2026-11-06 01:00:00 │    48977 │ NULL           │      nan │
```

Keys: `results/entries`, `results/entry/<i>`, `results/pane/<id>`, `results/grid`, `results/cap-notice`,
`results/expand`, `results/messages`, `results/raw`, `results/sort-spinner`. Scenes: `results-types` (every
type row from `fixtures/http/*/select-types.json`), `results-100k` (generated rows, scrolled
midway), `results-capped`, `results-multi` (three entries incl. an error), `results-expand` (Map popover open),
`results-empty`, `results-raw` (CSV output).

## Acceptance criteria

- [ ] Unit: `render_cell` golden table for every row of the type table, incl. NaN vs NULL, Decimal(18,3)
      `12.300`, UInt256 max, DateTime64 with tz, FixedString with `\0`, empty string vs NULL.
- [ ] Unit: `to_tsv` escapes tab, newline and backslash, writes `\N` for NULL, and the header option.
- [ ] Unit: sort permutation is stable, NULLs last for asc and desc, Enum by value, UInt128 numeric (not lexical).
- [ ] `rune::Runtime` test: on `results-100k`, Page Down ×20 then ⌘C copies the cursor row; selection follows a
      re-sort (same row id selected after `on_sort`).
- [ ] `rune::Runtime` test: Right ×2 then Return on a Map cell opens `results/expand` with indented JSON; Esc closes.
- [ ] `--tree` assertion on `results-multi`: three `results/entry/*` keys, entry 3 opens on `results/messages`.
- [ ] `--tree` assertion on `results-capped`: `results/cap-notice` present with the row count text.
- [ ] Perf (WB-052 harness, ignored test): scrolling `results-100k` p95 frame ≤ 8 ms at 2× headless.
- [ ] `--snap` reviewed: every scene; numbers right-aligned, NULL italic and faint.

## Out of scope

Server-side sort/paging (WB-033 Data tab), export (WB-032), charts (WB-032), stats/explain panes (WB-031),
progress line (WB-027), editing cells.

## Files

- Owns `wb-app/src/features/results/{mod,grid,cell,expand,copy,sort,entries,panes}.rs`,
  `wb-app/tests/results_grid.rs`.
- Registration points: `features/mod.rs`, `scenes.rs`, `actions.rs` (`results.copy`, `results.copy_with_header`,
  `results.expand`, `results.next_entry`, `results.prev_entry`). Creates and owns the registration point
  `features/results/panes.rs` (empty `PANES` list, one line per pane; WB-031 and WB-032 register). No `state.rs`
  field: `ResultsState` lives in each query tab's state (WB-025).

## Notes

- `rune_kit::Table` (781e2b6d): `TableColumn::{width, flex, min, max, align, sortable, resizable}`,
  `Cell::{text, el, mono, muted, color}`, `TableState::{set_sort, set_column_width, selected, cursor, reveal}`,
  `Table::{cell, on_sort, on_select, on_open, zebra, name}`. `get`/`len`/`row_id` are `fn` pointers, so they
  navigate `AppState` to the active entry rather than capture it. Check Rune for header customisation (type
  under the name) and cell-level selection; neither is in the API today.
- Rune's header is a plain text title (no element, no menu): the type sits after the name in the title
  (`count()  UInt64`), the sort spinner sits in the sub-tab bar (`results/sort-spinner`), and the digit-grouping
  toggle is in the cell context menu ("Group digits") rather than a header menu.
- Digit grouping defaults off: grouping ids and years looks wrong; the 02-ux wireframe's `51 204` is a toggle
  turned on, not a default.
- `features/results/panes.rs` is a registration point owned by this issue ([06-swarm-playbook.md](../design/06-swarm-playbook.md));
  WB-031 and WB-032 add one line each.

## Log


- 2026-11-06 — merged. Landed: the results feature (`features/results/`) — entry strip (⌥⌘←/→), Results/Messages
  sub-tabs, typed cells through `render_cell` (NULL italic and faint), worker sort that keeps the selection, cell cursor,
  Map/JSON expand popover, TSV copy with and without header, row-cap notice, raw FORMAT output, empty and loading
  states, the empty `PANES` registration point (chart, stats, explain), 8 scenes, 5 actions. `ResultEntry`/`ResultsState`
  moved from `query/state.rs` (re-exported there). Perf: p95 1.43 ms over 100k rows (budget 8 ms). Data section
  rewritten to the landed types (EntryState plus grid fields, `EntrySource` trait, `pane` on the entry); Rune's table
  header is plain text, so the column type is in the title and "Group digits" is in the cell menu. Verifier passed
  round 1. Known: `results-types` at 1280×800 shows only 3 of 30 columns (the golden test covers the rest); Export and
  "Change limit" wait for WB-032 and settings.
- 2026-11-06 — post-merge fix (orchestrator): on the integration tip WB-029's schema side pane opens with every new query
  tab, and the 100k sort test's header click no longer started a sort. `results/tests.rs` now closes the side pane
  before driving the grid, as WB-029 did for the query tests. Open question for the wave-5 review: whether a header
  under an open side pane is unreachable in the real app (an overlay rather than a narrower grid).
