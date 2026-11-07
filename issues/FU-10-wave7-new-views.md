# FU-10 — Consistency and behaviour fixes in the wave-7 views (agents, compare, lineage metrics, prod safety)

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M3/M4 | wb-app | M | WB-038, WB-039, WB-045, WB-049, FU-08 | — |

## Summary

Findings from the post-wave-7b snapshot review of the new views. Settled conventions (FU-04, FU-05, FU-08) apply;
nothing here changes a decision or a public type. Not in scope, by design: ClickHouse yellow for primary buttons,
focus rings, selection and the active-tab underline (`theme/brand.rs`); the faint `?` for "hibernating" (FU-08 item 6).
Terminal backend is alacritty only: no Ghostty work.

## Part A — consistency

1. **Agents status words.** `agents-sidebar-states`: "needs input" is an amber ◐ dot and amber badge; waiting is a
   resting state, so use a neutral/accent badge and keep amber for "starting". Sidebar and dock tabs use one vocabulary
   and glyph set (running / needs input / exited / exited 1); the Codex tab gets its needs-input marker; even tab gaps.
   Update WB-045's text that says amber. `features/agents`, dock tab strip in `features/terminal`.
2. **Agents menu and banners.** The New agent menu opens under its own button; not-installed rows look disabled with
   "Install…". `agents-missing-binary` moves the settings.toml detail into a tooltip/details. `agents-skills-offer`
   drops `--json` from the shown command and shows the command "Install globally" runs.
3. **Compare inspector.** Every loaded compare scene shows "Nothing selected" with an object row selected: show the
   object (kind, both engines, DDL source command card) or hide the inspector on the Compare page. `features/compare`.
4. **Compare "same" reads as same.** `compare-same`: expected-only hunks are drawn muted and left out of the +/−
   counts.
5. **Compare widths.** DDL must not wrap mid-token (horizontal scroll or ellipsis + tooltip); Difference cells, the
   "Normalized DDL…" note and the side chips keep their meaning (tooltip with full text, shorter note, count never
   cut). Hide the inspector (item 3) if that buys the width.
6. **Compare errors and wake.** `compare-one-side-error` uses FU-05's shared "Couldn't refresh" row with Retry, no
   repeated name, full error on expand. `compare-wake`: heading "staging-eu is idle", body "Wake it to compare.", one
   Wake button, "awaking" while it runs; "Compare again" is disabled until both sides are awake.
7. **Compare version and rows.** `compare-version`: versions and "1 major version apart" in neutral text.
   `compare-rows`: muted ⚠ with a tooltip only on remote-reading engines (per WB-039), aligned inside the count column;
   rows with no count say why.
8. **Compare pairs.** `compare-pairs`: the right database picker is disabled (or "—") until a right target is chosen;
   one pair notation. Box the database picker like the target chip; a visible ⇄. Drop the redundant
   "(cloud service settings list)" heading in `compare-settings`.
9. **Lineage metrics status chips.** `lineage-metrics-logs-off`: basis chips neutral/muted, muted ⚠ only for sources
   that are off ("no Kafka tables" is not a problem); with no source available the header says "metrics unavailable".
   The "1 missing · 1 failed" chip in `lineage-metrics` is not amber.
10. **Lineage metrics fit.** `lineage-metrics*`: fit to view on first layout so no node, chip or lane header is
    clipped. `mv_orphan` ("target missing") gets a ghost target node or carries its chip on the node.
11. **Lineage edge inspector.** `lineage-metrics-errors`: "writes to" not `WritesTo`; the exception uses the shared
    error envelope (one line + expandable details); the query is shown as SQL, not a tall `$` command card.
12. **Lineage labels.** RMV cadence gets its own line ("every 1 h · next 10:00"), never middle-truncated; "0
    refreshes · 1 err" instead of "0/refresh 1 err"; "load 5 ms" on dictionaries; rates live in edge chips, not
    inside the geo node.
13. **Prod safety strip.** On prod tabs the 1px yellow rule under the banner/write strip is removed (the red top edge
    is the prod signal). "Unlock to run" is a neutral button, not amber text. `prodsafety-unlocked`: the "writes
    allowed" chip has an unlock glyph and a visible "Lock" action. `features/prodsafety`, query toolbar.
14. **SQL is not a shell command.** `prodsafety-drop-confirm` shows the statement as a plain mono SQL line, no `$`.
15. **One ellipsis.** "…" everywhere ("Reading both sides…", "reading metrics…", "Choose binary…").
16. Nit: `query-prod-unlocked` shows "2 rows" twice; keep the status line.
    The second "2 rows" is the results tab bar's count (`features/results/panes.rs`), which is outside this
    issue's Files and shows on every query tab, not only prod: it stays until an issue owning `features/results`
    drops it.

## Part B — behaviour bugs

17. `prodsafety-write-warning`: a locked tab offers "Run read-only" for a DROP the server will refuse. Offer it only
    for classes `readonly=2` can run (not Write or Destructive). Test in `prodsafety/tests.rs`.
18. `compare-wake`: "Compare again" enabled on an idle side (item 6). Runtime test.
19. `compare-pairs`: right database picker enabled with no right target (item 8). Runtime test.
20. Compare inspector empty with an object selected (item 3). Runtime test.

## Acceptance criteria

- [ ] Each Part A item done, before/after PNGs looked at; each Part B item with its named test.
- [ ] `scripts/check.sh` green.

## Files

`features/{agents,compare,lineage,prodsafety,terminal,query}` (query toolbar only), plus WB-045's issue text for item 1.

## Log

- 2026-11-07 — merged. Wave-7 review fixes for the new views: agents "needs input" off amber; Compare inspector filled,
  "same" hunks drawn neutral, wake copy fixed, database picker disabled without a target; lineage metrics fitted on
  first layout, chips kept inside the card gap, `WritesTo` no longer shown; prod banner rule removed, locked tabs no
  longer offer "Run read-only" for writes/DDL; SQL shown without a `$` prompt; duplicate "2 rows" dropped. Doc drift:
  WB-038 label-hide zoom now 0.3 (`LABEL_ZOOM`), WB-039 notes. Passed round 3.
