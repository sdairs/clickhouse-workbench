# FU-08 — Consistency and behaviour fixes after wave 6

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | M | WB-013, WB-018, WB-019, WB-020, WB-021, WB-027, WB-028, WB-030, WB-037, FU-05, FU-07 | — |

## Summary

Findings from the post-wave-6 snapshot review (two reviewers over all 206 scenes). Part A is visual consistency;
part B is behaviour bugs seen in the scenes. Settled conventions (FU-04, FU-05) apply; nothing here changes a
decision or a public type. FU-07 owns the Jobs-dock unknown state (`cloud-job-unknown` showing ✕): build after it and
only check that scene.

## Part A — consistency

1. **One refresh-failure row.** `cloud-pg-stale` draws its own "Couldn't refresh Postgres…" line; use FU-05's shared
   row (✕, two lines, "just now", Retry, copy). `features/cloud_postgres`.
2. **One inspector layout.** Cloud ClickHouse, Cloud Postgres, Remote and Local inspectors use different layouts. Use
   the local label/value grid for all four, ending with `shell::command_card` (Remote has no CLI: no card, keep the
   CHG-03 note). Action buttons sit in one `.flex_wrap()` row with one gap, destructive last, all inside the inspector
   (`cloud-lifecycle-actions-running`, `cloud-pg-overview`, `remotes-two-groups`, `remotes-auth-failed`).
   `features/{cloud_lifecycle,cloud_postgres,remotes}`.
3. **One destructive-button style.** Postgres shows red "Delete"/"Reset password"; ClickHouse shows neutral "Delete…"/
   "Reset password…" for the same dialogs. Use the ClickHouse style for both (`cloud-pg-rows`, `-replica`).
4. **Read-only explains itself once.** `cloud-pg-readonly` greys its actions with no reason and no "Use API key…"; match
   `cloud-lifecycle-readonly`. `history-saved-oauth` has the reason but no button: add it. In `cloud-lifecycle-readonly`
   the context menu cuts every item's reason to "Needs an API key — OA…": show the reason once as a menu header.
5. **Uncertain is not failure.** `cloud-create-uncertain` puts "may have been accepted" in the red error banner; use the
   faint-? uncertain card WB-019 uses.
6. **State words and glyphs.** "waking" vs "awaking" (`cloud-job-waking`): use 02-ux's "awaking" everywhere. Postgres
   "creating" vs ClickHouse "provisioning": use one word for the same state. `connections-loading` "? Live · starting"
   → ◐ amber. `connections-idle` "Running"/"Stopped" → lowercase. `history-search` OK entries use green ● (means
   running) → ✓. Cloud "hibernating" keeps ? unknown: it is the fixtures' stand-in for a state not in
   chctl's enum, shown verbatim (WB-017, contract rule 5), which is what 02-ux's ? means.
   `query-abandoned` hollow amber ring → the vocabulary glyph.
7. **Amber is for transitions only.** `query-still-running`'s amber caps "KILL … SYNC" button → neutral "Kill (SYNC)…";
   history's "Parameters need a direct connection" warning → muted text.
8. **Error envelopes.** `history-saved-error` is bare red text → the error envelope (message, Details, Retry) like
   `connections-error`. Remove the stray "–" glyph before the `connections-error` messages.
9. **Names win in sidebar rows.** "analy…", "prod-e…", "pg-prod-rep… pri…" (`cloud-create-job-provisioning`,
   `cloud-pg-rows`, `cloud-lifecycle-actions-idle`): status text and chips shrink before the name; drop a detail
   that can't show at least a word.
10. **Local start dialog.** "Advanced" is a heading, not a disclosure → ▸ disclosure like `connections-error`'s
    "Details ▾". `-port-in-use`'s "Use automatic port" has no visible control. `local-start-running-job`'s job line is
    cut ("· Start…") → step plus "in progress". `features/local_lifecycle`.
11. **Command cards.** `cloud-pg-create-allow-all` shows "$ Fill in the required fields…" when only the acknowledgement
    is missing → say what's missing, no `$`. `local-start-installs` cuts the version. `connections-kill-confirm` and
    `connections-kill-prod`: add the command card; query in mono.

Nits (do what's cheap; one line each in the Log for any not done): `stable` → `latest` in local-start scenes; literal
backticks in `cloud-pg-overview`/`-restart-done` → mono; `cloud-pg-restart-done` toast repeats the banner and covers a
button; `history-loading`/`completion-loading` need the spinner + "Loading…"; `history-pane` last row half cut → fade;
remotes dialog Environment picker unboxed; `query-error-mark` "2 × Code 62" → "2 SELECT ✕ Code 62";
`query-running-api` shows two spinners; empty Filter/Search fields show a clear ×; Connections LAST grid unstriped and
"11-05" dates; inspector says "Nothing selected" while a service page tab is open.

## Part B — behaviour bugs

12. **Stop-all partial says Done ✓** (`local-stop-all-partial`) while one server failed and the toast says ✕: the job
    ends ✕ "partly failed". Runtime test.
13. **Scale dialog ignores the service's values** (`cloud-scale-dialog`): opens at 32/32 GiB for an 8–16 GiB service,
    and "Idle after" is editable with scale-to-zero off. Prime the form from the `get` it reads first; disable idle
    when scale-to-zero is off. Runtime test on the scenario.
14. **Read-only menu ignores state** (`cloud-lifecycle-readonly`): a running service offers Start, Wake and Stop.
    Filter by state first, then disable with the OAuth reason. Unit test on the menu items.
15. **Error position disagrees** (`query-error-mark`): status bar "Ln 3, Col 11" vs Messages "line 2, column 11". Both
    must use editor lines (statement offset applied once). Unit test.
16. **Create enabled without the acknowledgement** (`cloud-pg-create-allow-all`): disable Create until it's ticked, as
    WB-018 does. Runtime test.
17. **Still stopping vs Cancelled** (`query-still-running`): Messages says "Cancelled" while the status line says it is
    still stopping; Messages says "Cancelling…" until the server confirms.
18. **Completion after FROM** (`completion-from`) seems to offer the scalar function `eval`: after FROM/JOIN offer
    tables, table functions and databases only. Unit test. (`eval` is a real 26.9 table function, from
    `system.table_functions`; it read as scalar because both kinds wore the `fn` badge. Table functions get `tf`.)

## Acceptance criteria

- [ ] Each Part A item done, before/after PNGs looked at; each Part B item with its named test.
- [ ] `scripts/check.sh` green.

## Files

`features/{cloud_postgres,cloud_lifecycle,cloud_services,cloud_create,remotes,local_lifecycle,jobs,history,connections,query,completion}`.

## Log


- 2026-11-07 — merged. Part B (each with a test): partly failed stop-all ends ✕ "partly failed"; Scale form primed
  from `get`, "Idle after" disabled while scale-to-zero is off (new consistent get fixture); menus filtered by state
  with the read-only reason once as a header; Messages error positions in editor lines; Postgres "Anywhere" create
  needs the acknowledgement; "Cancelling…" until the server confirms; table functions get a `tf` badge (`eval` is a
  real table function, so item 18 was a badge bug). Part A items 1–11 and the nits done. Left for later: one-line
  command card cuts the version in local-start-installs; double spinner in query-running-api (WB-026); empty schema
  Filter shows × (WB-029); "Nothing selected" with a page tab open; fleet count line overlap in cloud-job-waking.
  Passed round 1.
