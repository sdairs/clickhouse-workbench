# FU-19 — Map, migration, compare, lineage, dock, jobs toasts, palette and bridge

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M3/M4 | wb-lineage, wb-app | M | FU-15, FU-10, FU-12 | — |

## Summary

Findings from the post-wave-8 snapshot review of the map, migration, compare, lineage, dock, terminal, palette and
bridge scenes, plus toast-placement and agents items from the other groups. Two high items:

- `migration-preview-nothing` draws a dialog the user can't reach, and its count disagrees with the chip behind it.
- The map and lineage tell a signed-in user to sign in for ClickPipes, while still drawing stale pipe edges.

The rest:
- lineage lane headers and fit-to-view;
- the mermaid fallback;
- pipe state words;
- the migration query tab's schema pane and wrapped comments;
- toasts covering what they report on;
- dormant agents drawn as running.

Settled conventions (FU-04, FU-05, FU-08, FU-10) apply. Nothing here changes a decision or a public type. Not in
scope: ClickHouse yellow for primary buttons, focus, selection and the active tab (`theme/brand.rs`). "Hibernating"
stays `?`. Amber is not a status colour. Terminal backend is alacritty only.

Runs in parallel with FU-16, FU-17 and FU-18, so it must not touch:
- `features/schema` or `shell/dock.rs` (FU-18; the dock bar's "⌃`" glyph is FU-18 item 25);
- `features/local_postgres` (FU-18);
- `features/{fleet,activity,commandlog}` (FU-17);
- `features/{query,results,export}` (FU-16; the palette's "no query tab is active" bug is FU-16 item 9).

This issue owns `features/jobs`, so every toast-overlap scene from the other groups is item 15 here.


> **Note (2026-11-07):** FU-21 (D-18) changes the sidebar's Cloud section, the active organization and what the
> Map/Fleet/pickers list. Build on FU-21 once it has merged; drop any item here that FU-21 made moot.

## Part A — behaviour and wrong state

1. **Nothing-to-migrate is reachable (high).** `migration-preview-nothing` shows the "Left already matches right"
   dialog, while the Compare toolbar behind it shows "Generate migration" disabled, as in `compare-same`. Pick one
   behaviour:
   - Generate stays enabled and opens this dialog; or
   - drop the scene and give the disabled button the tooltip "Left already matches right".

   `features/{migration,compare}`. Test.
2. **ClickPipes sign-in only when signed out (high).** `map-stale` and `lineage-cloud-pipes-signin` say "Sign in to
   see ClickPipes" / "ClickPipes need sign-in" while the toolbar says "Cloud · read/write". `map-stale` also still
   draws "orders-kafka · Running" and "logs-s3 · Stopped".
   Fix:
   - Drive those scenes from a signed-out (or OAuth read-only) auth state, so the exit-4 pipe fetch matches the
     toolbar.
   - Word the chip for the real cause: sign-in for exit 4 when signed out, "ClickPipes need an API key" when OAuth
     lacks the scope.
   - Hide, or grey and label "stale", pipe edges when the pipe list failed.

   `features/map/facts.rs`, `features/lineage` header chip, their scenarios. Test: signed in with a pipe-list failure
   gives no sign-in chip; a failed pipe list draws no live pipe edge.
3. **One expected-differences count (medium).** For the same pair, `compare-local-vs-cloud` says "≈ expected 3", the
   migration header says "4 expected differences ignored" (the database engine included), and the nothing dialog
   says 5 against a chip of 4. Count the database-engine expectation in exactly one place, or label it apart ("3
   objects + database engine"). Use one helper in Compare, the header and the dialog. `features/{compare,migration}`.
   Unit test: the three counts are equal for the fixture pair.
4. **Pipe-auth chip is neutral (medium).** `lineage-cloud-pipes-signin`: the chip is amber text in an amber box.
   Auth-needed is the faint `?`. Use a neutral chip with "Sign in…", like the map's. `features/lineage`.
5. **Pipe state words (medium).** `map-fleet` shows "orders-kafka · Running" and "logs-s3 · Stopped"; `lineage-cloud-pipes`
   shows "running" and "paused" for the same pipes. Map pipe states through one lowercase vocabulary (running / paused
   / stopped / failed) in both views, and make the fixtures agree on logs-s3. `features/{map,lineage}`. Unit test.
6. **Migration tab Schema pane on the bound database (medium).** In `migration-query-tab` and
   `migration-query-tab-prod`, the Schema pane shows a generic `analytics / default / logs` with the same sizes for
   local and prod-eu. The tab's database (`raw` / `shop`) is missing. Prime the pane from the LEFT target's comparison
   side. `features/migration/scenes.rs` (and the post-merge priming in `features/migration`, not `features/schema`).
   Test: the pane lists the bound database.
7. **Generated header comments stay comments (medium).** In `migration-query-tab(-prod)`, soft-wrapped header lines
   ("4 expected differences ignored", "then run it yourself…") start at column 0 without `--`. Wrap the generated
   header at about 60 columns (the editor shows about 62 with the Schema pane open at 1280×800) so no line
   soft-wraps. `features/migration/generate.rs`. Unit test: every header line
   starts with `--` and is ≤ 100 columns.
8. **Dormant agent isn't running (medium).** `dock-dormant-agent`: the sidebar "Claude Code · acme" row has a green ●
   while the dock says "Session ended when the app quit", and the dock tab has no glyph. Use the grey ○ "ended" in the
   sidebar and on the tab. `features/agents/sidebar.rs`, `features/terminal/tabs.rs`. Test.
9. **Bridge sessions match the sidebar (medium).** `bridge-settings-listening` lists "● Claude Code · acme 1
   connection · 14 calls", while the sidebar says "Agents 0 — No agents". Seed the scene's agent store with the same
   session (or show bridge-only sessions in the sidebar). Use the profile name "Codex · acme", not "codex · acme".
   `features/{bridge,agents}` scenes.

## Part B — map and lineage layout

10. **Lineage lane headers (medium).** `lineage-seed`, `-selected`, `-search`, `-filtered`, `lineage-metrics*`,
    `lineage-metrics-kafka`, `lineage-cloud-pipes(-signin)` have the wrong lane headers:
    - most show a single "TARGETS" over the far-right column;
    - `-metrics-kafka` shows "LANDING, TARGETS, TARGETS";
    - `-cloud-pipes-signin` puts "SOURCES" over the Kafka-engine table;
    - `-cloud-pipes` has no header over the ClickPipe column.

    Draw one header per layout column, labelled from the column's role and deduplicated. `features/lineage/canvas.rs`.
    Test: header count equals the column count, and the labels are unique.
11. **Fit to view stays readable (medium).** `lineage-metrics-kafka`, `lineage-seed`, `lineage-metrics`: the fitted
    graph uses about a third of the canvas, with an empty band above, and nodes and chips can't be read. Fit to the
    canvas below the header and metrics strip, with a floor at `LABEL_ZOOM`; pan instead of shrinking further.
    Runtime test at 1280×800: zoom ≥ `LABEL_ZOOM`, and the graph's bounding box is centred in the canvas below the
    strip.
12. **Mermaid fallback fitted, all lanes (medium).** `map-mermaid`:
    - client nodes are cut at the right edge ("Gr…", "orde…");
    - the Cloud subgraph runs off the bottom and the Remote lane never shows;
    - Cloud shows only prod-eu of 6 targets;
    - the two "default" nodes (CH and PG) look the same.

    Fit or scale the output to the pane (or scroll), include every target, and suffix Postgres labels ("default
    (PG)"). `wb_lineage::infra::to_mermaid`, `features/map/view.rs`. Unit test on the mermaid text: all targets and
    lanes present, PG suffix.
13. **Stale edge label legible (medium).** In `map-stale`, the 40% "analytics.v_from_a" label sits on the
    "Distributed · shards" chips next to ch-shard-b. Run chip collision avoidance for stale chips too, or offset a
    second edge between the same pair. `features/map/view.rs`. Test: no two chip rects overlap in `map-stale`.
14. **Lineage metrics labels and overflow (medium).**
    - `lineage-metrics-errors`: the edge inspector's "Details" and "Query" are bare headings with nothing under them.
      Use the shared envelope's "Details ▾", and show Query as a collapsed SQL block (FU-10 item 11).
    - `lineage-metrics`: "2/refresh" becomes "2 rows/refresh" (it counts rows written per refresh, not refreshes;
      FU-10 item 12). The rmv_s3 chip stays on one line,
      inside the card gap.
    - `lineage-large`: the database chips stop at db04 with no "+15 more". Add a "More ▾" overflow, and clip the
      canvas below the header strip so nodes aren't drawn under it.

    `features/lineage/{inspector,metrics_view,view}.rs`. Runtime test: in `lineage-large`, the overflow chip exists
    and no node rect starts above the canvas top.

## Part C — toasts, dock, palette and the rest

15. **Toasts never cover what they report on (medium).** Scenes:
    - `migration-query-tab(-prod)` and `bridge-action-toast`: the results hint is cut ("⇧⌘↩ …").
    - `cloud-pg-restart-done`: the toast covers the Access rules and Connection cards.
    - `cloud-job-unknown`: it covers the Jobs row's copy and close icons.
    - `export-done-toast` and `export-failed`: it covers the Exports row's Reveal / time / copy.

    Place the tray above the open dock's content and inside the main column's bottom inset, never over the inspector
    or a dock row. `features/jobs/toasts.rs`. Runtime test over these scenes at 1280×800: the toast rect intersects
    no button rect.
16. **Map empty bands (low).** In `map-empty` and `map-local-only`, the Remote band reads "No remotes:    Register
    one" with a colon and a gap, and the link doesn't look clickable. Use "No remotes — Register one…" as a link
    button. The Local empty band gets a "Start one…" action like the sidebar. `features/map/view.rs`.
17. **Map card details (low).** In `map-fleet`, prod-eu-reader's card is wider than the others and its CH glyph is
    off. The Grafana client repeats "Grafana / Grafana"; hide the detail line when it equals the label.
18. **Compare details (low).**
    - `compare-one-side-error`: top-align the side chips.
    - `compare-rows`: "not run" vs exact counts with no progress. Show a progress state while counting, and
      "skipped: …" with a tooltip, including pg_users' "—".
    - `compare-settings`: drop `async_insert` from "Cloud service settings" when it's already under Session, or say
      these are service-level values.
    - `compare-pairs`: use one pair notation (FU-10 item 8), and give idle staging-eu its status dot.

    `features/compare`.
19. **Bridge settings (low).** `bridge-settings-error`: "✕ failed" gets Retry (shared envelope). In
    `bridge-action-toast`, don't wrap a lone "tab" in the title. In `bridge-action-toast` and `bridge-diff`, the tray
    draws a darker box behind the toast; drop it (with item 15).
20. **Agents skills banner (low).** In `agents-skills-offer`, both commands sit on one line, and the faint "globally"
    reads as part of a command. Put each command on its own row, or move the global one into the "Install globally"
    tooltip. `features/agents/banners.rs`.
21. **Palette rows (low).** `palette-actions`:
    - "Stop all Postgres in project…" lost its command line (`… local postgres stop-all --json`, shown in w7b) and its
      chevron drops below the text. Restore the command line. If the cause is the action's own command field in
      `features/local_postgres/actions.rs`, write a note to the orchestrator for FU-18; don't edit it.
    - "Toggle lineage metrics (M)" puts its shortcut in the label; move it to the shortcut column.

    `features/palette/view.rs`.
22. **Jobs dock "×" says what it does (low).** In `cloud-create-job-provisioning` and `cloud-job-waking`, the row's
    unlabeled "×" next to copy gets the tooltip "Stop watching", matching the inspector. `features/jobs/dock.rs`.

## Acceptance criteria

- [ ] Items 1–3 and 5–9: their named tests, each on the named scene.
- [ ] Items 10–15: the runtime tests named in each item, at the scene's 1280×800 snap size.
- [ ] Items 4 and 16–22: before/after PNGs looked at.
- [ ] `scripts/check.sh` green.

## Files

`features/{map,migration,compare,lineage,agents,bridge,palette,terminal,jobs}`, `wb-lineage` (`infra::to_mermaid`),
and `fixtures/scenarios/map-fleet.toml` plus any lineage/compare scenario fixtures they need. Not `features/schema` or
`shell/dock.rs` (FU-18), `features/local_postgres` (FU-18), `features/{fleet,activity,commandlog}` (FU-17), or
`features/{query,results,export}` (FU-16).

## Log

- 2026-11-08 — merged. Nothing-to-migrate is reachable; ClickPipes sign-in shows only when signed out (no new Cloud
  calls, cache kept); one expected-differences count; neutral pipe-auth chip; pipe state words; migration header
  at 60 columns (measured in Inconsolata); dormant agent dot; bridge sessions match the sidebar; lineage lane headers
  and fit; mermaid fallback; toasts lifted clear of the query status bar; map/compare/bridge/palette details. Passed
  round 2. Known trade-off: on cloud-pg-restart-done the toast still overlaps card edges (no text or buttons).
