# FU-12 — Service views and FU-08 leftovers (Cloud, local, connections, history)

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1/M2 | wb-app | M | FU-08 | — |

## Summary

Findings from the post-wave-7b snapshot review of the Cloud, local, connections and history scenes, including FU-08
items that did not fully land. Settled conventions (FU-04, FU-05, FU-08) apply; nothing here changes a decision or a
public type. Not in scope: ClickHouse yellow for primary buttons, focus and selection (`theme/brand.rs`);
"hibernating" stays `?`. FU-11 owns every `features/fleet` change; FU-10 owns compare/agents/lineage/prodsafety.

## Part A — FU-08 leftovers

1. **Names win (FU-08 9).** The sidebar row for `prod-eu-reader` still reads "25.8 ·…": drop the detail when it can't
   fit whole. `features/cloud_services`.
2. **Error envelopes (FU-08 8).** `history-saved-error` gets Details and its Retry aligns with the message;
   `connections-error` gets Retry on both blocks and Details on the system.processes block. `features/{history,
   connections}`.
3. **Toast covers controls.** `cloud-pg-restart-done`: the toast must not cover "Reset password…" (check the tray's
   placement against the inspector). `features/jobs` toast tray or the inspector's bottom padding.

## Part B — consistency

4. **One inspector command card.** The Cloud ClickHouse inspector shows the cut list command; Postgres shows two
   cards. Both show one card: `cloud service get <id> --json` (Postgres: its `get`). `features/{cloud_lifecycle,
   cloud_postgres}`.
5. **Command cards are one line.** `cloud-create-uncertain` wraps its card to 3 lines: use `shell::command_card`.
   `features/cloud_create`.
6. **Postgres errors.** `cloud-pg-create-error` uses the shared error envelope (short message, Details with the raw
   API text). `cloud-pg-create-allow-all`: the acknowledgement box is neutral until Create is tried, with no repeated
   line. `cloud-pg-replica`: the paragraph becomes one short line. `features/cloud_postgres`.
7. **Connections.** `connections-idle` gets a Wake button (disabled with the OAuth reason and "Use API key…" when
   read-only). Kill confirms show the statement as plain mono SQL, no `$`, query_id not cut. The inspector uses the
   label/value grid, grouped numbers ("48 210"), no break between number and unit, and ends with the command card.
   Pin placement consistent, × not flush; XML snippet gets copy. `features/connections`.
8. **Local inspector actions.** `local-stop-all-partial` etc.: the local ClickHouse inspector gets the same wrapping
   action row as Postgres (Start/Stop, Open query, Write .env…, Remove… last). `features/local_servers`,
   `features/local_lifecycle`.
9. **Modal scrim.** `local-start-*`, `local-pg-start-dialog`, `local-pg-password-once`: modal dialogs dim and block
   the background, in one shared helper used by every dialog. The dialog's top edge stays put when an error appears
   (`local-start-port-in-use`).
10. **Local Postgres views.** `local-pg-docker-down` inspector: code spans in mono, only the innermost cause,
    paragraph spacing. `local-pg-start-dialog`: "Add variable" is a button; the wait timeout shows a real value or
    an explicit default; "Start a Postgres server" to match ClickHouse. `local-pg-password-once`: User/Database/Port
    are read-only copyable text. `local-pg-mixed`: "Version 18"; "Remove…" disabled says why. `features/local_postgres`.
11. Nits: "GiB" in the scale dialog; "Reset password…" with ellipsis everywhere; copy icons on all connection fields;
    shorter Location card; replica row keeps "pg17"; menu and inspector button order match; Postgres confirm buttons
    match the ClickHouse delete confirm; one copy control for Password and URI; one number format in completion
    ("70 000" / "2 836 rows"); history single-word wraps fixed and the compact "Use API key…" button; "Save to
    Cloud…" not full-width yellow in the side pane; `query-still-running` "Retry" → "Cancel again"; remotes
    Environment chevron at the right edge like Group.

## Part C — behaviour bugs

12. `cloud-scale-dialog`: Max memory opens at 32 for a service at 8–16 GiB (FU-08 13 half done). Prime both bounds
    from `get`. Test.
13. `local-start-running-job`: Recent activity says "started dev" while the start is still running, and the sidebar
    has no "starting" row. Log on success; show the starting row. Test. The starting row landed here
    (`a_start_in_flight_shows_a_starting_row`); "Log on success" lives in `features/fleet/activity.rs`, so it moved
    to FU-11 item 22.
14. `local-stop-all-partial`: "1 stopped" but the inventory shows default and dev both running. Refresh the inventory
    after stop-all, or fix the count/fixture. Test.
15. `local-start-port-in-use`: Start stays enabled while the port field says "already in use". Test.
16. `connections-idle` has no Wake (item 7). Test.
17. Query scenes: the Schema side pane stays on "Loading…" while queries to the same server succeed. Find out whether
    it's the fixture or the wiring; fix whichever it is. Test.

## Acceptance criteria

- [ ] Each Part A and B item done, before/after PNGs looked at; each Part C item with its named test.
- [ ] `scripts/check.sh` green.

## Files

`features/{cloud_services,cloud_lifecycle,cloud_postgres,cloud_create,connections,history,local_servers,
local_lifecycle,local_postgres,jobs,query,completion,remotes,schema}` and the shared dialog helper (`widgets/`).

## Log

- 2026-11-07 — merged. Wave-7 review fixes for services and FU-08 leftovers: scale dialog primed with current
  memory, dialog scrim, local start logged on completion, stop-all counts from the inventory, Start disabled while
  the port is taken, Wake on idle connections, Schema pane no longer stuck on "Loading…". Cloud Postgres replica rows
  show their version (pg17) under FU-11's one-marker rule; the "prod?" suggestion still fits at 260 pt, so nothing is
  dropped. Fixed a test that ran WB-050's app-icon/theme-gallery scenes, which replace the root view. First attempt
  was cut off before testing; resumed, rebased onto FU-10/FU-11/WB-050. Doc drift: WB-020 replica detail. Passed round 1.
