# FU-17 — Activity timeline, Fleet (Recent activity, Attention, Cloud card) and command log

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1/M4 | wb-core, wb-app | M | FU-15, WB-046, FU-11 | — |

## Summary

Findings from the post-wave-8 snapshot review of the activity timeline (WB-046), the Service page's Activity tab,
Fleet's Recent activity strip, the Attention strip and Cloud card, and the command log. The main problem: the activity
summaries read as successes when the action failed or its outcome is unknown. A failed start reads "started dev
✕ port_in_use", and a create that timed out reads "created analytics-staging ✕ timeout". A start is also logged while
it is still running. FU-11 item 22 asked for this and it did not land. Summaries also mix three registers: prose, raw
CLI argv and raw DDL cut mid-statement.

Fleet also owns the Cloud-side items that the Cloud review (FU-18) raised for the Fleet card and the Attention strip,
so FU-18 doesn't touch `features/fleet`.

Settled conventions (FU-04, FU-05, FU-08, FU-11) apply. Nothing here changes a decision or a public type. Not in
scope: ClickHouse yellow for primary buttons, focus, selection and the active tab (`theme/brand.rs`). "Hibernating"
stays `?`. Amber is not a status colour. Times come from FU-15's scene clock: don't re-fix them here. Runs in
parallel with FU-16, FU-18 and FU-19, so it must not touch:
- `features/{cloud_auth,cloud_services,cloud_postgres,cloud_lifecycle,env_tags,local_*}` (FU-18);
- `features/jobs` (FU-19);
- `features/{results,query,table}` (FU-16).

Use the labels FU-18 fixes for the sidebar, as written here, so the two match without sharing a new constant:
- "Sign in to Cloud" / "Use API key…";
- signed-out heading "Not signed in to ClickHouse Cloud";
- rejected heading "Cloud needs you to sign in again";
- spawn failure "Couldn't run clickhousectl".


> **Note (2026-11-07):** FU-21 (D-18) changes the sidebar's Cloud section, the active organization and what the
> Map/Fleet/pickers list. Build on FU-21 once it has merged; drop any item here that FU-21 made moot.

## Part A — activity summaries and outcomes

1. **Log a start only when it ends (high, FU-11 #22).** `local-start-running-job`: Recent activity shows
   "19:33 · You · started dev" while the start job is in progress. Either add the record to the activity feed only
   when its job finishes, or render an in-flight row ("starting dev…" with the transition glyph) that becomes the
   outcome row. `wb-core/src/activity/sources/command_log.rs`, `features/fleet/activity.rs`. Test: no "started dev"
   row while the job is unfinished, exactly one after success.
2. **Failures and unknowns read as such (medium).**
   - `local-start-port-in-use`: "started dev ✕ port_in_use".
   - `local-dotenv-not-running`: "wrote .env for dev ✕ server_not_running".
   - `cloud-auth-key-dialog-error`: "signed in to Cloud ✕ auth_required".
   - `fleet-recent-activity`: "stopped prod-eu ✕ auth_required".

   The summary builder uses the attempt form for a non-ok outcome ("couldn't start dev: port in use", "sign-in
   failed", "couldn't stop prod-eu: sign-in needed"), with a human reason, not the raw code. An unknown outcome
   (`cloud-create-uncertain`, timeout) gets the faint `?`, not ✕: "create analytics-staging: outcome unknown". One
   summary helper in `wb-core::activity`, used by the timeline, the Service page tab and the Fleet strip. Unit tests
   for ok / failed / unknown.
3. **One summary mapper for every source (medium).**
   - `activity-populated`, `fleet-recent-activity` and `activity-service-page` show journal/agent rows as raw argv
     ("local clickhouse start test", "cloud service scale prod-eu", "clickhousectl local init --json").
   - DDL rows are raw SQL cut mid-statement ("CREATE TABLE analytics.events_hourly ( `hour` DateTime, `event…").
   - "on default" is appended to some DDL rows and not others.

   Run journal and agent entries through the same mapper as command-log records ("started test", "scaled prod-eu",
   "initialised project"). Summarise DDL as prose ("created analytics.events_hourly", "altered analytics.events (add
   column country)"), never a cut statement; the full SQL stays in the inspector. Name the target the same way on
   every row. Agent actors use the sidebar's session label ("Claude Code · acme"), not
   "Agent · claude-code (claude · acme)". `wb-core/src/activity/sources/journal.rs` plus the summary helper. Unit
   tests per source.
4. **"Include failed" means what it says (medium).** `activity-populated`, `activity-inspector-*`,
   `activity-service-page`: the box is unchecked, yet failed events from the command log and Cloud show. Apply the
   toggle to every source's failed outcomes. Relabelling it "Include failed DDL" is not enough, because users read it
   as global. `features/activity/filters.rs`, `wb-core/src/activity/filter.rs`. Test: unchecked hides failures from
   every source; checked shows them.
5. **Source chips say why (medium).** `activity-sources-degraded`: "error 497 · retrying in 5 min" and
   "exit 4 · auth_required · paused". Use WB-046's wording: "DDL history unavailable on prod-eu: no access to
   system.query_log", and for Cloud, name the missing permission (`control-plane:organization:view-activities`). Keep
   the retry/paused state as a second, faint part. `features/activity/filters.rs` health strip.
6. **Previous session reads as earlier (medium).** `commandlog-previous-session`: rows under "Previous session" are
   12:05–12:07, later than "This session" (12:04), with no date. Give the fixture's previous-session records an
   earlier date, and show the date in the divider ("Previous session · 5 Nov") or on its rows.
   `features/commandlog/view.rs`, `fixtures/activity/commands.jsonl`. Test: previous-session rows sort before, and
   carry a date when it differs from today.

## Part B — Fleet

7. **Recent activity card fits (medium).** `fleet-recent-activity`: the card is cut by the main pane's bottom edge
   (the 10:29 row sits on the edge, no bottom border). Cap the strip at the rows that fit, with "Show all" opening the
   timeline, or let the Fleet page scroll. `features/activity/fleet_strip.rs`, fleet layout. Runtime test: in
   `fleet-recent-activity` at 1280×800, the card rect lies inside the main pane.
8. **Attention: unknown is `?` (medium).** `jobs-toasts`, `jobs-finished` ("Stop etl") and `cloud-job-unknown`
   ("Start events needs a re-check") show a red ✕ while the job row, inspector and toast use `?`. Use the faint `?`
   for unknown outcomes. `features/fleet/attention.rs`. Test.
9. **Attention text and actions for auth (medium).**
   - `cloud-auth-login-required` cuts "Run `clickhousectl cloud auth login...". Use "Saved Cloud login can't be used:
     sign in again".
   - `cloud-auth-rejected` cuts "invalid API key or se…". Use "Cloud rejected the saved API key", with "Use API key…"
     as the action when the rejected credential was a key.
   - A Cloud or Postgres refresh failure (`cloud-services-stale`, `cloud-pg-stale`) gets an entry
     "Couldn't refresh <org> services" / "… Postgres".

   `features/fleet/attention.rs`. Test per entry.
10. **Fleet agrees with the sidebar (medium, FU-11 #4).** `fleet-attention`, `fleet-populated`,
    `fleet-filtered-none`, `cloud-job-waking`, `cloud-pg-rows`:
    - The sidebar shows dashed "prod?" suggestions on prod-eu-reader, pg-prod and pg-prod-replica. Fleet's rows show
      none, so "3 targets look like prod but are untagged" can't be traced. Render the same suggested-tag chip
      through the shared `env_tags` badge helper (call it; don't change it).
    - The sidebar groups read replicas (`prod-eu-reader`, `pg-prod-replica`) under their primary; Fleet lists them
      flat. Indent or group them the same way.

    `features/fleet/rows.rs`. Test: the replica row's x is greater than its primary's, and the chip is present.
11. **Fleet Cloud card states mirror the sidebar (medium).**
    - `cloud-auth-orgs-failed`: the card disappears. Show it with the shared error envelope and Retry.
    - `cloud-auth-spawn-failed`: hide Sign in and the login command cards. Show "Couldn't run clickhousectl" with
      Retry (and Locate…).
    - `cloud-auth-rejected`: the heading becomes "Cloud needs you to sign in again" and the primary action is
      "Use API key…".
    - `fleet-signed-out`, `fleet-stale`: one heading, "Not signed in to ClickHouse Cloud" (not "Connect ClickHouse
      Cloud"). The API-key command card fits or wraps inside the card ("…--intera…" is cut).
    - `cloud-pg-stale`: the Postgres rows get the shared "Couldn't refresh · Retry" row like `cloud-services-stale`,
      not only dimming.
    - `cloud-pg-empty`: add a "+ Create Postgres…" action next to "+ Create service".

    `features/fleet/cards.rs`, `features/fleet/empty.rs`. Test per state.
12. **Fleet Cloud summary line (low).** `cloud-create-job-provisioning`, `cloud-job-waking`, `cloud-lifecycle-*`:
    "2 running · 1 idle · 1 provisioning · 1 stopped · 1 unknown" wraps with tight leading, and counts a hibernating
    row as "unknown". Count it as "hibernating" (the glyph stays `?`). Wrap at normal line height or truncate with
    "+n". `features/fleet/cards.rs`.

## Part C — activity page details

13. **Service page Activity tab (low).** `activity-service-page`: the "Session" label sits alone at the end of the
    Actor row while its chips wrap below. Wrap the label and its chips as one group. Hide the `prod-eu` target chip on
    every row when the view is scoped to one target. `features/activity/timeline.rs`.
14. **Inspector ids and refresh (low).** `activity-inspector-ddl`, `activity-inspector-cloud`: the session,
    query_id, invocation, actor id and service ids are ellipsized with no copy control. Add copy on each. "Refresh
    record" gets button chrome, aligned with its section. `features/activity/inspector.rs`.

## Acceptance criteria

- [ ] Item 1: the no-row-while-running test, run against the `local-start-running-job` scene.
- [ ] Items 2–6: their unit or runtime tests. `fleet-recent-activity`, `activity-populated` and
      `local-start-port-in-use` re-snapped with no success verb on a failed row and no cut DDL.
- [ ] Item 7: the in-pane rect test for `fleet-recent-activity` at 1280×800.
- [ ] Items 8–11: their tests, each on the named scene.
- [ ] Items 12–14: before/after PNGs looked at.
- [ ] `scripts/check.sh` green.

## Files

`features/{activity,fleet,commandlog}`, `wb-core/src/activity/` (summary helper, `filter.rs`,
`sources/{command_log,journal}.rs`), `fixtures/activity/`. Not `features/env_tags` (FU-18; call its helper only),
`features/cloud_*` (FU-18), `features/jobs` (FU-19).

## Log

- 2026-11-08 — merged. Activity summaries say failed/unknown; a start is logged only when it ends (only the running
  job's newest matching record is held back); one summary mapper; "Include failed" filters; previous session reads as
  earlier; Recent activity fits; Attention uses `?` for unknown; Fleet's Cloud card mirrors the sidebar's states for
  the active org, with Retry and Locate… on spawn failure (`nochctl::locate_pick` made `pub(crate)`, accepted at
  merge). Passed round 2 (fix: held records, seen_log keyed on job ids, Locate…). Open: FU-18 item 24
  (projects-none CTAs in fleet/empty.rs) was not in this issue's scope.
