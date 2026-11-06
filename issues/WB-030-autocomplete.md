# WB-030 — Completion from keywords, functions and live schema

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-query, wb-app | M | WB-025, WB-029 | WB-051 |

## Summary

Context-aware completion in the SQL editor: keywords, functions (with signatures and docs from
`system.functions`), databases, tables, columns, table functions, formats, engines, settings and data types,
all read from the tab's target and cached per target. A popup (`rune_kit::PopupList`) follows typing without
taking focus; ranking prefers what fits the context. Requests run off the UI thread with `rune::Latest`.

## Why

Builder persona ([00-vision.md](../design/00-vision.md) item 3: "completion from the live schema"). ClickHouse
has ~1 900 functions (26.9) with case-sensitive camelCase names and combinators; completion is how people find
`toStartOfFifteenMinutes` and `uniqExactIf`.

## User stories

- As a Builder, after `FROM ` I get tables of the tab's database first, then databases and table functions.
- As a Builder, after `e.` (where `events e` is in the FROM clause) I get `events`' columns with types.
- As anyone, typing `tSOH` offers `toStartOfHour(datetime)` with its one-line description.

## Behaviour

- **Index** (`wb_query::complete::Index`, one per target, immutable snapshot behind `Arc`):
  - Built-in keywords (compiled in) used until the target's `system.keywords` loads (present on 24.10 and 26.9;
    probe `system.tables` first and keep the built-in list when absent, e.g. older servers).
  - Functions: `system.functions` (name, is_aggregate, case_insensitive, alias_to, and when present per
    `system.columns`: syntax, arguments, returned_value, description, categories). `syntax`/`arguments` are
    empty for many functions on 24.10 and filled on 26.9 (Markdown text): show `syntax` when present, else
    `name(…)`; the detail line is the first sentence of `description` with Markdown stripped. Aggregate
    combinators from `system.aggregate_function_combinators` (`If`, `Array`, `State`, `Merge`, `OrNull`, …): typing
    a known aggregate name followed by letters offers `<agg><Combinator>` for non-internal combinators.
  - Table functions (`system.table_functions`), output formats (`system.formats WHERE is_output`), engines
    (`system.table_engines`), settings (`system.settings` name + description), types
    (`system.data_type_families`, aliases resolved).
  - Schema from WB-029's `CatalogSnapshot` (databases, tables per loaded database, columns per loaded table).
  Version-level parts (keywords, functions, combinators, table functions, formats, engines, types, settings) are
  cached in memory per (target, server version) and loaded once on the tab's first keystroke; schema parts follow
  the catalog and are invalidated with it (WB-029 refresh). Missing columns for a referenced table trigger a
  WB-029 column load; when it lands, the open popup re-requests.
- **Context** (`complete::context(sql, caret) -> Context`) from WB-024's lexer over the current statement only
  (`split` + `statement_at`), never inside strings, comments or quoted identifiers (except a backtick being
  typed, which completes identifiers):

  | Before the caret | Offer, in this order |
  | --- | --- |
  | `FROM`, `JOIN`, `INTO`, `TABLE`, `UPDATE`, `DESCRIBE`, `TRUNCATE`, `OPTIMIZE TABLE`, `EXISTS` | tables of the tab's database, databases (`db.`), table functions (`numbers(`) |
  | `<db>.` | tables of that database |
  | `<table or alias>.` | columns of that table (aliases from the statement's `FROM`/`JOIN` items: `t AS a`, `t a`) |
  | `SELECT`, `WHERE`, `PREWHERE`, `GROUP BY`, `ORDER BY`, `HAVING`, `ON`, `USING`, `,` in those clauses, `(` | columns of the statement's tables (unqualified, qualified if ambiguous), functions, keywords |
  | `FORMAT` | output formats |
  | `SETTINGS`, `SET` | settings (`name = `) |
  | `ENGINE =` | engines |
  | `::`, `CAST(x AS`, a column type position in `CREATE TABLE … (`name ` | types |
  | statement start | statement keywords (`SELECT`, `INSERT INTO`, `CREATE TABLE`, `ALTER TABLE`, `SHOW`, `EXPLAIN`, …) |
  | anything else | keywords, functions, columns of the statement's tables |

  When the FROM clause is after the caret (typing the SELECT list first), its tables are still read from the
  whole statement.
- **Matching and ranking** (case-insensitive). Score tiers: exact prefix > camel-hump / word-boundary
  (`tSOH` → toStartOfHour, `qte` → quantileTDigestExact) > substring > subsequence. Within a tier: the context's
  kind order (table above), then frequency of the identifier in this target's history (WB-028, optional), then
  shorter, then alphabetical. Aliases (`alias_to`) rank below their target and show "alias of x". Max 50 items.
- **Popup.** `PopupList::new("completion/popup", "query/editor")` with `.items(..)`, `.active(..)`,
  `.on_choose(..)`, `.on_close(..)`, `.width(420.0)`, `.max_height(280.0)`. Each `PopupItem`: label = name,
  `description` = signature or type or "table · 1.2M rows", leading = kind badge (`fn`, `agg`, `tbl`, `col`,
  `db`, `kw`, `fmt`, `set`, `type`). The editor keeps focus; WB-025's `TextArea::on_key` routes, while the popup is
  open: Up/Down (and ⌃N/⌃P) move `active`, Return/Tab accept, Esc closes, Left/Right close. Typing re-filters.
  Opens: automatically after `.` and after 2 identifier characters (setting `completion.auto`, default on),
  manually with ⌃Space. Closes on caret leaving the word, blur, or no matches.
- **Accept.** Replaces the identifier fragment before the caret (and the rest of the word after it) in one undo
  group. Functions insert `name()` with the caret between the parens (aggregates with parameters, per `syntax`
  like `quantile(level)(expr)`, insert `name()()` with the caret in the first). Keywords insert in the case the
  user is typing (all-caps if the fragment is upper-case or empty, else lower). Identifiers needing quotes are
  backticked (`lex::quote_ident`). Settings insert `name = `.
- **Off-thread.** `rune::Latest<Vec<Completion>>` with a 30 ms debounce; the request closure gets the `Arc<Index>`,
  the statement text and caret, and runs `complete::complete`. Budget: ≤ 5 ms on 2 000 functions + 50 000 tables.
- **Query API route.** Index loading costs one chctl call per system table; load them in one statement per table
  as for HTTP, lazily, and show `Loading completions…` as the empty message until ready.

## Data and commands

```sql
-- probe (first): which optional tables and columns exist, and the version the parts are cached under
SELECT table, name, version() AS version FROM system.columns WHERE database = 'system' AND table IN
  ('functions', 'keywords', 'aggregate_function_combinators') ORDER BY table, name;
SELECT keyword FROM system.keywords ORDER BY keyword;                 -- only when the probe lists it
SELECT name, is_aggregate, case_insensitive, alias_to /*, syntax, substringUTF8(description, 1, 200) AS description, categories */
FROM system.functions ORDER BY name;                                  -- optional columns per the probe
SELECT name FROM system.aggregate_function_combinators WHERE NOT is_internal ORDER BY name;
SELECT name, substringUTF8(description, 1, 200) AS description FROM system.table_functions ORDER BY name;
SELECT name FROM system.formats WHERE is_output ORDER BY name;
SELECT name FROM system.table_engines ORDER BY name;
SELECT name, substringUTF8(description, 1, 200) AS description FROM system.settings ORDER BY name;
SELECT name, alias_to FROM system.data_type_families ORDER BY name;
```

Each is sent `/* chwb:completion */`, sessionless and `readonly`. Descriptions are cut on the server (the
popup shows one sentence); `arguments` and `returned_value` are not fetched (nothing shows them until signature
help). 24.10 already has `syntax`/`description`/`categories` (mostly empty there), so the "probe lacks them" case
is a hand-written older-server fixture (`fixtures/http/handwritten/completion-{probe,functions}-old.json`).

```rust
// wb-query/src/complete/mod.rs
pub enum ItemKind { Keyword, Function, Aggregate, TableFunction, Database, Table, Column, Format, Engine, Setting, Type }
pub struct Completion { pub label: String, pub insert: String, pub caret_offset: usize, pub kind: ItemKind,
    pub detail: String, pub score: u32 }
pub struct Index { /* keywords, functions, combinators, table functions, formats, engines, settings, types, catalog */ }
impl Index { pub fn builtin() -> Self; pub fn with_catalog(&self, c: CatalogSnapshot) -> Self; }
pub struct IndexLoader<'t> { t: &'t dyn QueryTransport }
impl IndexLoader<'_> { pub async fn load(&self) -> Result<Index, QueryError>; }
pub enum Context { StatementStart, TableRef { db: Option<String> }, ColumnOf { table: TableRef },
    Expression { tables: Vec<TableRef> }, Format, Setting, Engine, Type,
    Other { tables: Vec<TableRef> } /* "anything else" */, None /* string, comment, "quoted" */ }
pub struct TableRef { pub db: Option<String>, pub table: String, pub alias: Option<String> }
pub fn context(statement: &str, caret: usize) -> Context;
pub fn complete(index: &Index, statement: &str, caret: usize, default_db: Option<&str>, limit: usize) -> Vec<Completion>;
pub fn score(query: &str, candidate: &str) -> Option<u32>;  // tiers above; unit-tested
```

## UI

Keys: `completion/popup` (PopupList names its parts after it: `completion/popup-content`, items
`completion/popup-option-<i>`, and while the index loads a trailing `completion/popup-option-loading` row or the
`…/empty` row reading `Loading completions…`), `completion/caret` (the caret-line marker the popup anchors to). Scenes: `completion-from`
(after `FROM `), `completion-columns` (after `e.`), `completion-functions` (`tSOH` with signature detail),
`completion-loading`, `completion-empty`.

## Acceptance criteria

- [ ] Unit: `context` golden table covering every row above, incl. alias resolution, FROM after the caret,
      a caret inside a string or comment (→ `None`), and a second statement in the buffer.
- [ ] Unit: `score` tiers: `tSOH` hits `toStartOfHour` in the camel-hump tier; prefix beats substring; ties
      break by kind, then length, then name.
- [ ] Unit: `complete` on a fixture index (functions from `fixtures/http/26.9/completion-functions.json`,
      keywords, a catalog with 50 000 tables) returns in ≤ 5 ms (ignored perf test) and ≤ 50 items.
- [ ] Unit: accepting a function inserts `name()` with the caret inside; `quantile` inserts `quantile()()`;
      a table named `my-table` inserts `` `my-table` ``; keyword case follows the fragment.
- [ ] Unit: loader skips `syntax`/`arguments` when the probe lacks them (24.10 fixture) and keeps the built-in
      keyword list when `system.keywords` is absent.
- [ ] `rune::Runtime` test: type `SELECT * FROM ev`; `completion/popup` opens with `events` first; Down, Return
      inserts `events`; the editor kept focus throughout (focused element key unchanged).
- [ ] `rune::Runtime` test: Esc closes the popup without changing the text; ⌃Space reopens it.
- [ ] `--snap` reviewed: every scene; popup does not cover the caret line.

## Out of scope

Signature help while typing arguments (parameter hints), snippet templates, completion of string literal values,
Postgres targets, semantic validation.

## Files

- Owns `wb-query/src/complete/{mod,context,score,index,loader,builtin_keywords}.rs`, `wb-query/tests/complete.rs`,
  `wb-app/src/features/completion/{mod,popup}.rs`, `wb-app/tests/completion.rs`,
  `fixtures/http/*/completion-*.json` (new).
- Registration points: `features/mod.rs`, `scenes.rs`, `actions.rs` (`completion.trigger`), `state.rs`
  (`pub completion: CompletionState`). Touches WB-025's editor `on_key` through one hook call
  (`completion::on_editor_key`), agreed as a one-line edit.

## Notes

- `PopupList` anchors to an element key, not to a caret point (rune-kit 781e2b6d). Anchored to `query/editor` it
  sits at the editor's edge. Check Rune for caret geometry (a caret rect, or `on_drawn_layout` on a span); if none,
  compute the caret's line from `TextEdit::line_of_byte` times the mono line height and offset the popup with an
  anchored wrapper element.
- `rune_kit::Combobox` was considered: it owns a `TextInput` and focus, which fights the editor; `PopupList` is the
  list the kit itself uses for `@`-mention popovers and takes no focus.
- Function docs are Markdown on recent servers; the popup shows plain first sentences. A docs side card
  (`rune_kit::Markdown`) for the active item is a cheap follow-up.
- As built: `PopupList` is anchored to a `completion/caret` marker placed over the caret line (the field's
  `Cx::window_layout` plus the text before the fragment measured with `rune::text::measure`), so it opens below
  that line (above when there is no room). No `.on_close`: it adds an outside-press scrim that would eat the press
  in the editor; caret-leave, blur and Esc close it. No row is active when it opens: Down picks the first,
  Return with none active closes it and inserts the newline, Tab accepts the first. Names that are keywords
  (`events`) are inserted bare; other characters, a leading digit or a clause word (`from`) get backticks.
  Runtime tests live in `features/completion/tests.rs` (`chwb` is a binary crate) and scenes in
  `features/completion/scenes.rs`.
- ⌃Space is the macOS input-source shortcut on some systems; the action is rebindable through WB-009.

## Log


- 2026-11-06 — merged. Landed: wb-query `complete/` (statement context from WB-024's lexer, aliases, FROM after the
  caret, nothing inside strings/comments/quoted names; four ranking tiers; combinators; `name()` / `quantile()()` /
  `db.` / `name = ` insertion; a read-only `/* chwb:completion */` index loader with a `version()` probe) and wb-app
  `features/completion/` (a non-focus-taking `PopupList` after `name.` or two identifier characters, or ⌃Space;
  `rune::Latest` with a 30 ms debounce; per-target cache reloaded on version change; schema from WB-029's catalog,
  queueing missing loads through `schema::load::queue`). About 1 ms per completion over 1 918 functions and 50 000
  tables. Doc drift fixed in the issue: the SQL as sent, `Context::Other { tables }`, PopupList's key names, the
  popup anchored to a `completion/caret` marker, no `.on_close` (its scrim would eat editor clicks). Verifier passed
  round 1.
