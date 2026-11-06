# WB-017 — Cloud orgs and services in the sidebar, Service page Overview

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | M | WB-006, WB-016 | WB-018, WB-019, WB-020, WB-023, WB-037, WB-046, WB-051 |

## Summary

Lists ClickHouse Cloud organizations and their ClickHouse services in the sidebar with live state (including
idle and awaking), and adds the Service page with its Overview tab: state, version, endpoints, scaling, idle
behaviour, IP access, warehouse membership and the command behind it.

## Why

Vision items 1 and 2; M1's demo "see Cloud services with live state; wake an idle service". The Operator wants
local test next to Cloud prod in one sidebar, and to know at a glance whether a service is idle.

## User stories

- As an Operator, I see `prod-eu` running and `staging` idle under "Cloud · Acme Inc" without opening the console.
- As a Builder, I open a service's page and copy its HTTPS endpoint and username.
- As an Operator, I watch `staging` go from awaking to running while its page is open, without pressing refresh.

## Behaviour

- **Organizations**: WB-006's `RefreshKind::CloudOrgs` (`cloud org list --json`, array of `{ id, name, … }`),
  run when the auth state becomes usable (WB-016); this issue sets its cadence to 10 min (orgs rarely change) and
  `watch`es `CloudServices { org }` for each org found (unwatching orgs that disappear). One sidebar section per
  organization, "Cloud · <name>", ordered by name, collapse state persisted (WB-007).
  *Drift:* collapse state is session-only pending a persist hook (needs a `FileKind` or a
  feature-section hook in `workspace.json`, both owned by WB-007); follow-up to file.
- **Services**: WB-006's `RefreshKind::CloudServices { org }` (`cloud service list --org-id <org> --json`, a bare
  array of full service objects; no per-service `get` is needed for the sidebar), on WB-006's cadence (30 s
  focused, 90 s unfocused, paused hidden or on auth failure, failure backoff to 300 s). While any service in the
  org is in a transitional state this issue calls `Scheduler::boost(CloudServices { org }, ..)` (2–5 s) until none
  is. Always pass `--org-id`, even with one organization. cwd = `cloud_cwd()` (WB-016).
- **Status mapping** is WB-006's `map::cloud_service`; it is repeated here with the row detail this issue adds
  (`row_detail(&Target)`, unit-tested):

| `state` | `Status` | Row detail |
| --- | --- | --- |
| `running` | Running | `clickhouseVersion` shortened (`25.8`) |
| `idle` | Idle | `idle` |
| `awaking` | Awaking (pulsing) | `waking` |
| `starting` / `stopping` | Starting / Stopping | state word |
| `provisioning` | Provisioning | `provisioning` |
| `stopped` | Stopped | `stopped` |
| `partially_running`, `degraded` | Degraded | state word |
| `failed` | Failed | `failed` |
| `terminating`, `softdeleting` | Stopping | `deleting` |
| `terminated`, `softdeleted` | removed from the store (a running delete job completes instead) | — |
| missing | Unknown | — |
| any other string | Unknown, raw string kept in `facts.raw_state` | the raw string |

- **Rows**: status dot, name, env badge (WB-022's `env_badge`, drawn with WB-002's `theme::tag_badge`), detail
  per the table. Services with the same `dataWarehouseId`
  group: the `isPrimary: true` one at depth 0, the others under it at `.depth(1)` with detail suffix `read-only`
  when `isReadonly`. Otherwise order by name. Rows keep their keys across refreshes (merge by
  `TargetId::CloudService { org, id }`).
- **Empty organization**: one row "No services — Create one" (`cloud.create`, WB-018, when registered; disabled
  with WB-016's write-ability tooltip when read-only).
- **Refresh failure** (`ScopeHealth::Stale` for `Scope::CloudOrg(org)`): keep rows, dim them, footer row
  "Couldn't refresh · <age>" with Retry (`refresh_now`); `message` in the inspector. `AuthRequired` → WB-016.
- **Service page** (`TabSpec { kind: "service", .. }` in this feature, one tab per target, opened by double-click,
  Return or "Open" on a row): header with name, env
  badge, status pill (dot + raw state), and the action buttons other features register for this target and state
  (the WB-009 action ids listed in an append-only `HEADER_ACTIONS` slice in `cloud_services/page.rs`, shown when
  their `enabled` passes; WB-019 appends Start/Stop/Wake/Scale). Page tabs
  come from a small registry (`ServicePageTab`, append-only in `cloud_services/page.rs`): this issue registers
  **Overview**; WB-020 registers the Postgres overview; WB-029, WB-035, WB-037, WB-039 and WB-046 add theirs later.
- **Overview** content, each value from `cloud service get <id> --org-id <org> --json`:
  1. **Status**: `state`, `clickhouseVersion`, `releaseChannel`, `createdAt` (shown in UTC: the app carries no time-zone database), last refreshed age.
  2. **Location**: `provider`, `region`, `byocId` when set.
  3. **Endpoints** table: `endpoints[]` → protocol (`https`, `nativesecure`, `mysql`), `host`, `port`, `username`,
     each with Copy; "Copy URL" for https (`https://<host>:<port>`).
  4. **Scaling**: `autoscalingMode`; vertical: `numReplicas` replicas × `minReplicaMemoryGb`–`maxReplicaMemoryGb`
     GiB; horizontal: `minReplicas`–`maxReplicas` × `replicaMemoryGb` GiB; `profile` when set; "Now:" from
     `currentScaling.effective*` when present; "Scaling schedule set" when `scalingSchedule` is present.
  5. **Idle**: `idleScaling` on/off and "idles after `idleTimeoutMinutes` min".
  6. **Network**: `ipAccessList[]` (`source`, `description`); an entry `0.0.0.0/0` shows "Open to all IPs" in the
     warning colour; count of `privateEndpointIds`.
  7. **Warehouse**: `dataWarehouseId`, primary / secondary, read-only.
  8. **Security and tags**: `hasTransparentDataEncryption`, `complianceType`, `tags[]` (`key`, `value`).
  9. **All fields**: a collapsed raw JSON view of the full response (unknown fields included).
  10. The command, `$ clickhousectl cloud service get <id> --org-id <org> --json`, with copy.
- **Page polling**: while the Overview is visible, `service get` every 5 s in a transitional state
  (`starting`, `stopping`, `awaking`, `provisioning`, `terminating`, `softdeleting`), else every 30 s. Each result
  is applied through `map::cloud_service` with `Scope::CloudService { org, id }`. `resource_not_found` → remove
  the target; the page shows "This service no longer exists" with Close. A job (WB-019) polling the same service
  suppresses the page's own poll (WB-010 already applies its `get` results to the inventory).
- **Inspector** for a selected row: provider · region, status · version, replicas · memory, idle, the HTTPS
  endpoint, the registered actions, and the `service list` command.

## Data and commands

- `cloud org list --json` → `[{ id, name, createdAt?, privateEndpoints?, byocConfig?, capabilities?, enableCoreDumps? }]`.
- `cloud service list --org-id O --json` and `cloud service get ID --org-id O --json` → `Service` objects:
  `id`, `name`, `state`, `provider`, `region`, `clickhouseVersion`, `endpoints[]{ protocol, host, port, username }`,
  `autoscalingMode`, `numReplicas`, `minReplicas`, `maxReplicas`, `minReplicaMemoryGb`, `maxReplicaMemoryGb`,
  `replicaMemoryGb`, `profile`, `currentScaling{ effective… }`, `scalingSchedule`, `idleScaling`,
  `idleTimeoutMinutes`, `ipAccessList[]{ source, description }`, `privateEndpointIds`, `dataWarehouseId`,
  `isPrimary`, `isReadonly`, `releaseChannel`, `createdAt`, `byocId`, `hasTransparentDataEncryption`,
  `complianceType`, `tags[]{ key, value }`. All optional.
- Models: WB-006's `cloud_orgs::Org` and `cloud_services::Service`. This issue adds the optional fields WB-006 does
  not declare (`autoscalingMode`, `currentScaling`,
  `scalingSchedule` (raw), `ipAccessList`, `privateEndpointIds`, `dataWarehouseId`, `isPrimary`, `releaseChannel`,
  `createdAt`, `byocId`, `hasTransparentDataEncryption`, `complianceType`, `tags`) plus `IpAccessEntry`,
  `CurrentScaling`, `Tag` structs — additive edits to `cloud_services.rs`, coordinated with the orchestrator.
- Target mapping: WB-006's `map::cloud_service`; this issue extends `TargetFacts` usage with warehouse id and
  primary/read-only flags (via `facts` fields WB-006 already has, plus `warehouse: Option<String>` if needed).

## UI

- `SidebarSection` per org, `SidebarRow` with `.depth`, `RowStatus::Busy` for transitional states; Service page as
  a main tab with a `SegmentedControl` for page tabs (shown once more than one tab applies), a panel per Overview
  section, keyed rows for endpoints and the IP list (rune-kit's virtualised `Table` keys its own rows, and the
  `endpoint/<protocol>` keys need ours), `Collapsible` for All fields, env badges via WB-002's `theme::tag_badge` (not `rune_kit::Badge`, which
  takes no custom colours), `IconButton` copy buttons.
- Keys: `cloud_services/section/<org-id>`, `cloud_services/row/<target-key>`,
  `cloud_services/empty/<org-id>`, `cloud_services/stale/<org-id>`, `cloud_services/inspector`,
  `cloud_services/page/<target-key>`, `cloud_services/page/status`, `cloud_services/page/endpoints`,
  `cloud_services/page/endpoint/<protocol>`, `cloud_services/page/scaling`, `cloud_services/page/idle`,
  `cloud_services/page/network`, `cloud_services/page/raw`, `cloud_services/page/command`,
  `cloud_services/page/gone`.
- Scenes: `cloud-services-mixed`, `cloud-services-two-orgs`, `cloud-services-empty`, `cloud-services-stale`,
  `cloud-service-overview-running`, `cloud-service-overview-idle`, `cloud-service-gone`.

## Acceptance criteria

- [ ] Fixtures `cloud-org-list.json` (WB-005), `cloud-service-list.mixed.json` (running, idle, stopped,
      provisioning, a secondary in a warehouse, a state `"hibernating"` not in the enum) and
      `cloud-service-get.running.json` decode with the added fields; the unknown state decodes — unit tests.
- [ ] `row_detail` implements the table's detail column — unit test per row.
- [ ] Scenario `cloud-services-mixed`: rows, details and warehouse indentation match the fixture — `--tree`
      assertions on `cloud_services/row/<key>`.
- [ ] Scenario `cloud-service-awaking` (`get` returns `idle`, `awaking`, `awaking`, `running`): with the page open
      the pill goes idle → awaking → running and the poll interval drops to 5 s while awaking — scripted
      walkthrough with marks + unit test on the schedule.
- [ ] A transitional state boosts the org's `CloudServices` kind and the boost ends when none remains — unit test.
- [ ] Scenario `cloud-services-stale` (`list` returns `transport` after one success): rows stay, dimmed, with
      `cloud_services/stale/<org>` — `--tree` assertion.
- [ ] Scenario `cloud-service-deleted` (`get` → `resource_not_found`): row removed, page shows
      `cloud_services/page/gone` — `rune::Runtime` test.
- [ ] Overview shows each endpoint with copy, "Open to all IPs" for `0.0.0.0/0`, and the exact `get` command —
      `--tree` assertion in scene `cloud-service-overview-running`.
- [ ] Every Cloud call passes `--org-id` and runs with cwd `cloud_cwd()` — unit test on `FakeChctl` argv.
- [ ] Scenes reviewed — `--snap`.

## Out of scope

- Lifecycle actions (WB-019), create (WB-018), Cloud Postgres rows (WB-020), settings (WB-039), uptime and quick
  metrics (need queries; M2), upgrade windows (`cloud service upgrade-window get`), Activity (WB-046).

## Files

- `workbench/crates/wb-app/src/features/cloud_services/` (new): `mod.rs`, `orgs.rs` (org watch management and
  boosts), `rows.rs` (`row_detail`, warehouse grouping), `sidebar.rs`, `page.rs` (page shell and `ServicePageTab`
  registry), `overview.rs`, `inspector.rs`, `scenes.rs`.
- Additive fields in WB-006's `workbench/crates/wb-chctl/src/models/cloud_services.rs` (see Data and commands).
- Fixtures (new under `fixtures/chctl/`; fake UUIDs `00000000-0000-4000-8000-00000000000N`, hosts under
  `example.invalid`): `cloud-org-list.two.json`, `cloud-service-list.mixed.json`, `cloud-service-list.empty.json`,
  `cloud-service-get.awaking.json`, `errors/resource-not-found.stderr`, `errors/transport.stderr`,
  `errors/rate-limited.stderr`; reuses WB-005's `cloud-org-list.json` and `cloud-service-get.{running,idle,…}.json`.
- Scenarios (new): `cloud-services-mixed`, `cloud-services-two-orgs`, `cloud-services-stale`,
  `cloud-service-awaking`, `cloud-service-deleted`.
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`.

## Notes

- `tier` is not in clickhousectl's JSON: the CLI builds the Cloud API library without `deprecated-fields`, so
  `Service.tier` (and `minTotalMemoryGb`/`maxTotalMemoryGb`) are never emitted. The Overview shows replicas,
  memory and profile instead, as WB-006's `TargetFacts` does.
- Unknown states keep the raw string in `facts.raw_state` (WB-006), so 03's rule 5 ("shown verbatim") holds.
- `cloud service stop` can end in `stopped` or `idle` (per its help), so "Stopped" in the sidebar may follow a stop
  as either.

## Log


- 2026-11-06 — merged. Landed: Cloud orgs and services in the sidebar and the Service page Overview (status from
  WB-006's mapping, env badges and suggestions from WB-022, `aware_chctl()`/`cloud_cwd()` from WB-016), typed Cloud tags
  replacing WB-022's `extra["tags"]` read. Verifier round 1 fixes: the page's `service get` poll holds while hidden or
  while Cloud is paused (and runs at once when the hold ends); failed gets back off to the 300 s Cloud cap and reset on
  success. Left: section collapse state is session-only — persisting it needs a WB-007 hook (a `FileKind` or a
  workspace.json feature section); recorded as a follow-up.
  Merge note: rebased past WB-008, so the page's `services::sink()` call now passes the state (`sink(s)`); checked with
  clippy and the workspace tests before merging.
