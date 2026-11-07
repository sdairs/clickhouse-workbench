# FU-21 — The active organization: lazy Cloud sidebar, org-scoped pickers and Map, cached Map

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1–M3 | wb-core, wb-app | L | WB-017, WB-025, WB-036, D-18 (parallel with FU-20) | FU-17, FU-18, FU-19, WB-047 |

## Summary

From the user after the rate-limit run (see FU-20): "we probably need a dedicated ClickHouse Cloud section, and
under that we can list your orgs, but we collapse each org and don't show services yet — then we can fetch the
services when an org is selected/expanded … when I open a query tab, the list of services I can query should really
just be showing the org that is selected … denote which org is active … if we do the map, we're only showing one
org … we should ensure we cache that map too and it can have a slow auto refresh or a forced one." D-18 records the
rule. FU-20 builds the request budget in parallel; this issue changes what is fetched and shown. Not in scope:
the budget itself, ClickHouse yellow (brand), "hibernating" stays `?`.

## Behaviour

1. **Sidebar.** One "ClickHouse Cloud" section (header shows the auth state, and FU-20's rate-limited note once FU-20's `budget_state()` exists; if FU-20
   has not merged, leave a one-line hook and tell the orchestrator).
   Under it, one row per organization, collapsed by default, sorted by name, with the active one marked (a filled
   dot or "active" pill as Local's project uses; not a colour alone). Expanding fetches that organization's
   `cloud service list` and `cloud postgres list` once, then polls it every 30 s while expanded and visible.
   Collapsed organizations are not polled. Clicking an organization's name makes it active (and expands it).
   Expanded state and the active organization persist (`workspace.json`, `extra.cloud_services`). First run: the organization from
   `cloud org list` with the most recent use, else the first, is active and expanded; the rest collapsed.
2. **Active organization as context.** Query target pickers (WB-025 target chip, ⌘K "Open query tab on…"), Compare's
   pickers, the Map, Fleet's Cloud card and Cloud activity list only the active organization's services. Each shows
   "Org: <name> · change in the sidebar" where a person might expect more. Switching the active organization never
   retargets or closes an open tab; a tab on another organization's service keeps working and shows its
   organization in the target chip.
3. **Map, one organization.** The Map shows Local, Remote and the active organization's Cloud lane only, titled with
   the organization. Per-service facts (`cloud clickpipe list`, lineage and cluster queries) run only for running
   services, at most 20 per open (sorted by name; "Load 20 more" chip for the rest), never for idle or stopped ones.
   Facts are cached per service for 10 minutes and shared with Lineage (one cache in wb-core, keyed by target and
   fact kind). Auto refresh every 10 minutes while the Map is visible; "Refresh" forces a refetch (still through the
   FU-20 budget). Re-opening the Map within the TTL issues no Cloud calls.
4. **Lineage.** Cloud ClickPipes for a service come from the same cache; opening Lineage on a service fetches only
   that service.
5. **Activity.** `cloud activity list` runs for the active organization only, and its poller follows the same
   visibility rule.
6. **Visibility.** Every background Cloud loop (inventory, activity, Map, lineage) stops while the window is hidden
   or unfocused for more than 60 s and resumes with one refresh on focus.
7. **Inventory store.** Services of collapsed, non-active organizations already loaded stay in the store (for open
   tabs) but are not refreshed; rows mark them stale after 5 minutes.

## Acceptance criteria

- [ ] Runtime tests on a new scenario `fixtures/scenarios/cloud-nine-orgs.toml` (9 organizations, 100+ services;
      FU-20 builds its own `cloud-scale.toml` in parallel, so don't create that name): startup issues `cloud org list` + one
      organization's service/postgres lists only; expanding a second organization adds exactly its two lists;
      collapsing stops its polling; switching the active organization changes the query picker's list and the Map's
      Cloud lane; an open tab on the previous organization still runs.
- [ ] Runtime test: opening the Map on an organization with 100 running services spawns at most 20 ClickPipes reads;
      "Load 20 more" adds 20; reopening within 10 minutes spawns none; Refresh spawns them again.
- [ ] Runtime test: idle and stopped services get no per-service facts.
- [ ] Runtime test: an unfocused window for 5 virtual minutes spawns no background Cloud calls; focus spawns one
      refresh of the expanded organizations.
- [ ] Scenes: `sidebar-cloud-orgs-collapsed`, `sidebar-cloud-org-expanded`, `query-picker-active-org`,
      `map-one-org`, `map-load-more`. Existing cloud/fleet/map scenes updated to the new sidebar. PNGs looked at.
- [ ] `design/02-ux.md` sidebar section and `design/03-chctl-contract.md` polling rows updated to D-18.
- [ ] No live Cloud calls in tests; any live check only in the CLICKHOUSECTL_CLI org, read-only.
- [ ] `scripts/check.sh` green.

## Files

`features/cloud_services/{sidebar.rs,orgs.rs,rows.rs,mod.rs,scenes.rs,tests.rs}`, `features/query/target_chip.rs`
and the palette's open-on-target entry, `features/compare` pickers, `features/map/{facts.rs,mod.rs,view.rs,scenes.rs,
tests.rs}`, `features/lineage/source.rs` (cache use only), `features/fleet` Cloud card (filter only),
`wb-core/src/{refresh.rs,scheduler.rs,inventory.rs,map.rs}`, `wb-core/src/activity/sources/cloud.rs`, a new
`wb-core/src/facts_cache.rs`, `state.rs`/persist registration lines, fixtures. Do not build the budget (FU-20 owns `budget.rs`, `services.rs`'s spawn path and the runner).

## Log

- 2026-11-07 — merged. D-18 part 2. Landed: sidebar ClickHouse Cloud section with collapsed orgs, active-org marker
  and persisted state; services fetched and polled only for expanded/active orgs; pickers, Compare, Map, Fleet Cloud
  card and activity scoped to the active org; Map one org, ≤20 per-service facts with "Load 20 more", 10-minute
  `facts_cache` shared with Lineage, 10-minute auto refresh and forced Refresh; background Cloud loops pause after
  60 s unfocused; scenario `cloud-nine-orgs.toml` and the five sidebar/picker/map scenes. Passed round 4 (fixes:
  Postgres page unfocused polling, Read replicas nesting, test file split under 800 lines).
  Orchestrator, at merge: sidebar header wired to `budget_state()` (the FU-20 hook), ClickPipes fan-out marked
  `.background()`, and FU-20's load tests expand every org before asserting 150 services (lazy fetch at startup).
