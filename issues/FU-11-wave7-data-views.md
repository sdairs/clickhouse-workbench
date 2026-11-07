# FU-11 — Consistency and behaviour fixes in the data views (fleet, table page, results, chart, explain, export)

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-app | M | WB-023, WB-031, WB-032, WB-033, FU-08 | — |

## Summary

Findings from the post-wave-7b snapshot review of the fleet, table page, results pane, charts, explain/stats and
export. Settled conventions (FU-04, FU-05, FU-08) apply; nothing here changes a decision or a public type. Not in
scope: ClickHouse yellow for primary buttons, focus and selection (`theme/brand.rs`); "hibernating" stays `?`
(FU-08 item 6). FU-10 and FU-12 run in parallel: FU-11 owns every `features/fleet` change, including the ones those
reviews raised.

## Part A — consistency

1. **Fleet commands.** `fleet-signed-out`, `-stale`, `-first-run`: commands use `shell::command_card` (one line,
   copy), never bare wrapping mono. `features/fleet`.
2. **Fleet activity names.** `fleet-filtered-none`: summaries print the service name from InventoryStore, the short
   ID only when the lookup fails.
3. **Fleet counts.** `fleet-attention`: the Cloud count line wraps between items with no trailing "·" (or caps at
   about 4 items + "+n").
4. **Fleet agrees with the sidebar.** `fleet-loading`: the sidebar shows the Cloud header with "Checking…".
   `cloud-pg-stale`: Fleet's Postgres rows and their prod? chip are dimmed like the sidebar's. `local-pg-docker-down`:
   Fleet shows the same unknown state as the sidebar, and counts it so. One Postgres marker (PG chip or "pg18" detail)
   in both places, and running instances always show their port. `local-pg-docker-down`: one glyph for "Docker isn't
   running" in the strip and the row (✕). `shell-empty`: Local empty card ("Open a project folder…") and the Cloud
   connect/unknown card. Hide filters and "Refresh all" when there is nothing; one sign-in label. `features/fleet`
   (+ `cloud_services`/`local_postgres` row data if needed).
5. **Jobs indicator.** `local-start-installs`, `-running-job`: the toolbar "1 job" indicator is neutral or the shared
   transition glyph with "in progress"; Fleet's "1 job running" row uses the same glyph. `features/jobs`,
   `features/fleet`.
6. **Results header.** Every scene with the side pane open cuts "1 row  Ex…": Export stays pinned right and never
   clipped; the row count shrinks or goes first (it is already in the status line). `features/results`.
7. **Grid width.** `table-data*`, `table-view`, `table-parts`: the last header is never cut mid-word (ellipsize the
   type part), the grid shows it scrolls horizontally, every spec column is reachable, data cells use one font.
8. **Table columns.** `table-columns`: add ratio and share (and default, codec, marks, comment per WB-033); remove the
   empty trailing column. `features/table`.
9. **Table Data toolbar.** Fixed layout: chips on their own row; SAMPLE, page size and pager always in the same place;
   "1 000" with a thin space. An "Export ▾" entry exports the generated SELECT without LIMIT/OFFSET (WB-032 lists it).
10. **Table states.** `table-empty`: shared empty state "No rows match these filters" + "Clear filters". `table-error`:
    shared error envelope (details, Retry, copy command) and the pager hidden. `table-loading`: the shared loading
    row. `table-parts`: merges/mutations banner and chips neutral, amber only on a running merge's progress.
    `table-view`: no sorting-key note for a view; Parts shows "No parts: <reason>". One label and style for
    "Open as query" on DDL and Data. `table-gone` names the kind ("ClickHouse default"). Kafka heading "Data isn't
    shown for stream tables"; engine badges either all abbreviated or all full.
11. **Chart.** One picker style ("X: day ▾", "Y: 3 columns ▾"); axis titles show the timezone the same way everywhere;
    `chart-hover` has a point marker and the tooltip avoids the line; `chart-area-multi` lowers fill opacity.
    `features/chart`.
12. **Explain indexes.** `explain-indexes`: Type and Keys at natural width, Parts and Granules as two columns,
    Condition takes the rest with a full-text tooltip; check the skip index's condition is parsed (`v = 7` shows "—").
    `features/explain`.
13. **Stats states.** `stats-no-query-log`, `-not-logged`, `-not-found` use the shared empty state (title, body,
    action). Stats has "Re-run" like Explain; the ProfileEvents table shows it scrolls; "+2" is a chip;
    "keeps no query log" said once. Explain footer gets padding; plan steps bold per spec.
14. **Export rows and toasts.** Success toast wraps like error toasts and keeps the file name; rows say "Export" +
    middle-truncated stem, the file name in one place; failed rows ellipsize detail at the column (full text in a
    tooltip), have Retry/copy error and a time; one "Reveal in Finder" label; one "Export <file>" wording; mono times
    like Jobs. `export-parquet-disabled`: one-line reason plus action, or a tooltip. `features/export`, toasts in
    `features/jobs`.
15. Nits: static "⠿" on provisioning rows reads as a drag handle (use the shared transition glyph); "30 rows" and
    "HTTP" repeated in the results/status lines; dock bottom-right keycap icons read as broken buttons.
    Done as: Cloud ClickHouse, Cloud Postgres and local Postgres rows drop the trailing spinner, their status dot
    being the pulsing transition glyph while busy; the route leaves the editor status line (the header chip keeps
    it; WB-025 updated); the dock bar's ⌃\` hint is faint text instead of filled caps. Not done here: local
    ClickHouse server rows (`local_servers`) and remote rows (`remotes`) still show the kit's busy spinner while a
    job runs — outside FU-11's files; same one-line change when their owners next touch them.

## Part B — behaviour bugs

16. `chart-none`: the Chart tab disappears while its pane stays active. Keep it (with the empty state) or switch to
    Results. Test.
17. `explain-error`: "position 104" in the message is an offset into the EXPLAIN-prefixed text. Map positions back
    (subtract the prefix) or show only the mapped Ln/Col. Unit test.
18. `table-error`: pager says "no rows" during a failed load (item 10). Test.
19. `table-view`: Parts runs/offers for a view (item 10). Test.
20. `stats-waiting` on an untagged local server, whose policy is FlushFirst: check the policy wiring; fix the fixture
    if that's the cause. Test.
21. `fleet-loading` sidebar drops the Cloud section (item 4). Test.
22. `local-start-running-job` / `local-start-port-in-use` (from FU-12 item 13): Recent activity says "started dev in
    /fixture/acme" while the Start job is still running, and "started dev … ✕ exit 1" for a start that failed. Log
    mutating records only once finished, and word a failure as failed (`CommandLogActivity::recent` or the summary).
    Test: no "started dev" line while the job is unfinished, one after success.

## Acceptance criteria

- [ ] Each Part A item done, before/after PNGs looked at; each Part B item with its named test.
- [ ] `scripts/check.sh` green.

## Files

`features/{fleet,table,results,chart,explain,export,jobs}`, with row-data hooks in `cloud_services`/`local_postgres`
only if Fleet needs them.

## Log

- 2026-11-07 — merged. Wave-7 review fixes for the data views: results sub-tabs and Export never clipped; table data
  toolbar at a fixed position across data/empty/error, parts grid scroll fade, column widths; Chart tab stays with its
  pane; EXPLAIN error positions mapped back to the user's SQL, indexes table sized so Condition is readable; export
  toasts and rows consistent, table-page Export wired; Fleet agrees with the sidebar (one Postgres marker rule, a
  failed Cloud check is not first run). Passed round 4.
