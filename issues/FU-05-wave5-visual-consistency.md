# FU-05 — Layout and visual consistency after wave 5

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-app | S | WB-012, WB-026, WB-029, WB-035, WB-042, WB-044, FU-04 | — |

## Summary

Fixes from the post-wave snapshot review of all 122 scenes after wave 5. One layout bug (fix 1) and visual or
wording fixes; no decision or public-type changes. Reference: `theme-gallery.png`, the 02-ux status vocabulary, and
FU-01/FU-04's conventions (shared empty state, one-line command card, no yellow for status or kind).

## Fixes

Fix this wave:

1. **The query column overflows when the side pane is open (a bug).** In `results-types`, `results-100k`,
   `results-capped`, `results-expand`, `schema-inspector` and `bridge-action-toast`, Run / Run all are cut or missing
   at the pane edge, the "N rows" count is gone, the editor line, the cap banner and the empty hint are clipped. The
   editor+results column must shrink to the space left by the schema pane, with the grid scrolling sideways inside
   it. Likely cause: `query/side_pane.rs` `wrap_with` puts `main` in `col().grow(1.0)` with no `min_w(0.0)`, so the
   grid's `w(total)` widens the column. Check: a Runtime test with the side pane OPEN scrolls to and clicks
   `header/c3` on `results-100k` and sorts (then the `close_side_pane` workaround in `results/tests.rs` can go), and a
   `--tree` test that `query/run` lies inside the main pane's rect. Owner: `features/query`.
2. **Lineage layer headers.** `lineage-seed` shows TARGETS · TRANSFORMS · TARGETS with none over the first two ranks;
   `lineage-cloud-pipes` shows SOURCES · SOURCES · LANDING · LANDING; `-signin` calls the Kafka source rank LANDING.
   Adjacent ranks with one role share one header; a mixed rank gets none. Owner: `features/lineage/canvas.rs`.
3. **`lineage-large` is not fitted.** 2 000 nodes pinned top-left and clipped; the db chip row is cut mid-chip. Fit on
   first show (or centre at a readable zoom, with a minimum zoom so seed cards aren't ~6 pt), and fade or scroll the
   chip row's edge. Owner: `features/lineage`.
4. **Yellow as a kind colour.** ClickPipe nodes and ingest edges (`lineage-cloud-pipes`) and the pg→`pg_users` edge
   (`lineage-seed`) are yellow; use a non-yellow kind hue (the external sources' blue). Owner: `features/lineage`.
5. **Shared empty state.** `bridge-settings-*` "No agent sessions" uses a smaller grey title. Owner: `features/bridge`.
6. **One refresh-failure row.** `local-servers-error` (two lines, ✕, Retry, copy) and `cloud-services-stale` (one
   line, no ✕) draw the same state two ways: pick one shared row; "0 s ago" reads "just now". Owners:
   `features/local_servers`, `features/cloud_services`.
7. **Half terminal row.** `dock-terminal-tabs`, `dock-close-confirm`, `terminal-claude` cut the last line in half: size
   the grid to whole rows. Owner: `features/terminal`.

Nits (do them if cheap; say why not in the Log otherwise):

8. Bridge: `bridge-settings-conflict` amber ◐ for "owned by another instance" is not a transition (✕ red or ? faint);
   `-error` says "error" (02-ux: "failed"); the toast's ⊘ glyph reads as "blocked" (use an info or agent glyph, as
   jobs toasts use ✓/✕/?); `bridge-diff` tab says "↔", its header "→".
9. Terminal strip vs main strip: no underline accent on the active dock tab; a red "×1" beside the close × reads as a
   second close (say "✕ exited 1"); one profile named both "claude · acme" and "Claude Code · acme";
   `terminal-claude`'s tab is titled "Login shell · acme" over the Claude splash.
10. Inspectors: local servers use a label/value grid, Cloud unlabelled lines, lineage/schema stacked labels — use one
    (the 02-ux one), each ending with the command card (`lineage-selected` has none; its Edges rows sit ~7 px deeper).
11. Local-servers command card cuts the command (`$ cd /fixture/acme && clickhousec…`): show `clickhousectl …` first.
    `local-servers-loading` uses two wordings for one state.
12. `lineage-error`: stray "–" before the title, and "Not enough privileges" repeated in summary and Details.
    `lineage-cloud-pipes`: "stopped" and "paused" on one node.
13. Results: the expand popover spills over the inspector (clamp to the main pane); `results-100k` top row half under
    the header; `results-empty` says "0 rows" twice; the loading spinner is grey here and amber in `lineage-loading`.
14. `terminal-wide-chars`: 👍🏽 renders as two glyphs (emoji modifier sequences); fix if Rune's shaping allows, else
    note it as a Rune limitation in the Log.

Noted elsewhere: the local-servers context menu has no Start/Stop/Remove yet — that is WB-013 (wave 6). Mixed
fixture roots are FU-04 #12. The schema pane shows "Loading…" forever in query/results scenes — FU-06.

## Acceptance criteria

- [ ] Fix 1 with its two named checks; fixes 2–7 done, checked by `--snap` review of every affected scene.
- [ ] Each nit done or given a one-line reason in the Log.
- [ ] Existing `--tree`/Runtime tests pass; no element keys change (if one must, update its tests in the same commit).

## Files

The owners named above; `shell/` only for a small shared helper (refresh-failure row, inspector section) if needed.

## Log


- 2026-11-06 — merged. Fix 1 (real bug): the query column no longer overflows with a side pane open — Run, Run all
  and the row count stay in the main pane; the `close_side_pane` workaround is gone from results tests. Fixes 2–7:
  lineage rank headers only over uniform ranks; first show fits graphs that fit (readable floor ~0.5) and opens
  `lineage-large` at a readable zoom centred on its densest area; ClickPipe/ingest edges blue, no yellow kinds;
  bridge empty state already matched FU-04's shared one (no change); one shared "Couldn't refresh" row for local
  and Cloud; whole last terminal row and "Claude Code · acme" tab title. `shell::command_card` now shows only
  `$ cmd` for `cd <dir> && cmd` (full line in tooltip and copy). Nits done except 14 (emoji modifier shaping, a
  Rune limitation) and the shared inspector layout half of 10 (cross-feature restyle, too large here). Passed after
  verifier round 3.
