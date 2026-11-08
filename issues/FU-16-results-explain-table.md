# FU-16 — Results, explain and table page: FU-11 items that did not land, plus query/history/completion fixes

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-app | M | FU-15, FU-11 | — |

## Summary

Findings from the post-wave-8 snapshot review of the query, results, explain, table, history, completion and chart
scenes. Three FU-11 items were marked done but still reproduce pixel for pixel in the wave-8 renders:

- item 6: the results header with the side pane open and 5 sub-tabs;
- item 12: the explain indexes table;
- item 8: the table-page columns grid.

The FU-11 verifier missed them because the tests ran scenes other than the ones that show the problem. For example,
`the_header_clips_neither_a_sub_tab_nor_export` runs `explain-indexes` and `stats-done`, which have 4 sub-tabs, never
`query-done`, which has 5. Its thresholds were also loose (Condition ≥ 90 pt; Type checked only before " · ").
So **every acceptance criterion here names the exact scene that reproduces the problem, and a runtime test that builds
that scene at its snap window size (1280×800, `snap_all::SIZE`), with the same side-pane and inspector state as the
snapshot, and asserts that the element's rect lies inside its container's rect.** A threshold or a different scene
does not count.

Settled conventions (FU-04, FU-05, FU-08, FU-11) apply. Nothing here changes a decision or a public type. Not in
scope: ClickHouse yellow for primary buttons, focus, selection and the active tab (`theme/brand.rs`). "Hibernating"
stays `?`. Amber is not a status colour. Runs in parallel with FU-17, FU-18 and FU-19, so it must not touch:
- `features/jobs` (toast tray and Jobs dock: FU-19; the export toasts covering the Exports row are FU-19 item 15);
- `features/{activity,fleet,commandlog}` (FU-17);
- `features/{schema,cloud_*,local_*}` and `widgets/modal.rs` (FU-18);
- `features/{palette,agents,lineage,compare,migration,map}` (FU-19).

## Part A — FU-11 items that did not land

1. **Results header: Export ▾ and Chart clipped (high, FU-11 #6).** In `query-done`, `query-results`,
   `query-cancelled`, `query-error-midstream`, `results-100k`, `results-capped` and `results-types` (side pane open,
   5 sub-tabs), "Chart" is cut at the pane edge and Export ▾ is missing. This was confirmed by eye in `query-done`.
   Fix (`features/results/panes.rs`): lay out Export first, pinned right at its natural width. The segmented control
   takes the remaining width and shrinks; tabs that don't fit go into a "More ▾". Never clip.
2. **Explain indexes cramped (high, FU-11 #12).** `explain-indexes`:
   - Condition is about 100 pt and shows "(d in [20485…".
   - Type is cut ("Skip iv · b…").
   - A trailing "Ski…" column is clipped at the grid's right edge.
   - The skip index's Condition is "—" although the SQL has `v = 7`.

   Fix (`features/explain/indexes.rs`):
   - Type and Keys at their natural width.
   - Parts and Granules narrow.
   - Condition flexes to the rest, with a full-text tooltip.
   - Fold the trailing column in, or give the table a horizontal scroll with a right-edge fade.
   - Parse the skip index condition from the `Skip` node's `Condition`/`Description`, and add a unit test over the
     fixture. (26.9's JSON has neither for a skip index, only `Name` and `Description: bloom_filter GRANULARITY 1`:
     the condition is read from the statement's WHERE, the terms no other index of the read keys, shown muted with
     a tooltip saying so.)
3. **Table columns unreachable (high, FU-11 #8).** `table-columns`:
   - Ratio is cut ("Ra", "1.").
   - Share, default, codec, marks and comment can't be reached, and nothing shows that the grid scrolls.
   - The keys cell reads "SORT PK SAMP…".

   Fix (`features/table/columns.rs`):
   - Size columns to their content.
   - Abbreviate the key badges (S / P / Σ, tooltip with the full name) at a fixed width.
   - Add a horizontal scroll with a fade or scrollbar, so every WB-033 column can be reached.
4. **Grid header cut mid-word (medium, FU-11 #7).** In `table-data`, `table-data-filtered`, `table-view`,
   `results-100k` and `results-capped`, the last header is cut with no ellipsis ("status  LowCa", "user  Stri"), and
   there is no scroll cue. Fix (shared grid header, `features/results/grid.rs`): ellipsize the type part first
   ("status LowCard…"), never the name, and draw a right-edge fade when more columns exist.

## Part B — behaviour and consistency

5. **Multi-statement error position (medium).** `query-error-mark`: the message says "position 21 … (line 2, col 11)"
   while the chip and footer say "Ln 3, Col 11". Rewrite or strip the server's "(line N, col M)" and "position N"
   using the statement's start offset, or show only the mapped "At line 3, column 11". `features/query` error
   mapping. Unit test with a multi-statement buffer.
6. **Status line past connecting (medium).** `query-running`: "connecting…" while statement 1 already returned
   "✓ 3 rows". Once any chunk has arrived, show "running statement 2/3…" (or elapsed). `features/query/status*.rs`.
   Test.
7. **Table load error (medium, FU-11 #10/#18 partly).** `table-error` is one long red line. Use the shared error
   envelope (message, Details, Retry, copy command). Disable or hide Export ▾ and the page size while the load is in
   error. `features/table/data.rs`. Test.
8. **Run with unbindable parameters (medium).** `history-saved` (and `-error`, `-empty`, `-oauth`): "Parameters need
   a direct connection…" with the inputs disabled, yet Run and Run all stay enabled. Disable both, with a tooltip
   giving the reason (or offer "Save password…"). `features/query` toolbar / `features/history/params.rs`. Test.
   (These scenes are on the inventory's *guessed* Query API route. FU-07 item 3 keeps Run enabled there, because a
   saved password resolves to HTTP and only a run's worker reads the keychain: disabling it would stop such a
   service from ever running parameters. So Run and Run all keep FU-07's rule and carry the bar's reason as their
   tooltip; they are disabled once a resolve gives the Query API, as before.)
9. **Palette thinks no query tab is active (low).** `palette-actions`: "Toggle line comment / query history / schema
   pane: Unavailable: no query tab is active" while `orders.sql` is open. Check `query::active` against the focused
   tab (or the scene's focus). `features/query`. Test: with a query tab focused, the three actions are available.
10. **Chart axis timezone (low, FU-11 #11).** `chart-area-multi`, `chart-gaps` and `chart-long-format` print
    "(server time zone)", while `chart-time-line` and `chart-hover` print "(Europe/Berlin)". Always print the
    resolved zone. Fall back to the generic wording only when the zone is unknown. `features/chart`.
11. **Stream and view tables (low).** `table-kafka`: add a "Kafka" engine badge in the MT/V style. In `table-kafka`
    and `table-view`, hide or disable the Parts tab. `features/table/header.rs`.
12. **Export disabled without a reason (low).** `results-raw`: Export ▾ is dimmed with no explanation. Add the
    tooltip or one-line reason "Export needs a tabular result", as `export-parquet-disabled` does. `features/export`.
13. **Completion kind chip (low).** `completion-from`: `mv_events_hourly` has the "tbl" chip. Use "mv" (or "view") to
    match the detail text. `features/completion`.
14. **History rows (low).**
    - `history-saved-error`: "Details" has no disclosure chevron. Use the shared envelope's "Details ▸", and replace
      the vague "HTTP request failed" with the status/reason.
    - `history-pane`: on the selected row, "Forget" wraps alone onto a second line. Move it into a "…" overflow.

    `features/history`.

## Acceptance criteria

Every criterion runs the named scene function at 1280×800 with the scene's own side-pane and inspector state.

- [ ] Item 1: a test over `query-done`, `query-results` and `results-100k` asserts that every sub-tab label (or the
      "More ▾" chip) and `export::menu::BUTTON_KEY` lie inside `results/area`, and that Export doesn't overlap the
      segmented control. Extend `the_header_clips_neither_a_sub_tab_nor_export` with these scenes; keep the old ones.
- [ ] Item 2: in `explain-indexes`, every header and cell rect lies inside `explain/indexes/grid` (or inside its
      scroll viewport, with the fade element present). The whole Type text ("Skip iv · …" included) is measured
      unclipped. The Min-Max Condition text is unclipped or has a tooltip. A unit test shows the skip-index condition
      is parsed and not "—".
- [ ] Item 3: in `table-columns`, each WB-033 column header (ratio, share, default, codec, marks, comment) is scrolled
      into view and asserted inside the grid rect. The fade/scroll cue exists while columns overflow. The Ratio
      header and cells are unclipped.
- [ ] Item 4: in `table-data` and `results-100k`, the last visible header's name part is either whole inside the grid
      or the header is wholly past the edge. The fade element is present.
- [ ] Items 5–9: each has its named test. Items 10–14: before/after PNGs looked at.
- [ ] `scripts/check.sh` green.

## Files

`features/{results,explain,table,query,history,completion,chart,export}`. Not `features/jobs` (FU-19),
`features/{activity,fleet,commandlog}` (FU-17), `features/schema` or `widgets/` (FU-18).

## Log

- 2026-11-08 — merged. All 14 items. Results header lays out Export ▾ first with overflow sub-tabs in "More ▾";
  explain indexes resized (skip-index condition read from the statement's WHERE, since 26.9's plan JSON has none);
  Columns tab content-sized with key badges; grid edge header keeps its name; multi-statement error positions;
  "running statement i/n…"; table errors use the shared envelope; chart axes use X-ClickHouse-Timezone; Kafka badge;
  mv/view/dict completion chips; history row fits. Item 8 deviates by design: Run stays enabled on the guessed
  Query API route (FU-07 item 3) with the reason as tooltip. Tests run the exact scenes at 1280×800. Passed round 1.
  Left: envelope Details has no ▸ chevron (widgets/error_envelope.rs).
