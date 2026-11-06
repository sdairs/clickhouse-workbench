# WB-020 — Cloud Postgres services: list, detail, lifecycle

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | M | WB-010, WB-017, WB-018, WB-022, WB-048 | WB-051 |

## Summary

Adds ClickHouse Cloud managed Postgres services (Beta) to each organization's sidebar section and a Postgres
Overview page, with create, restart, delete and reset password as Jobs. Read replicas show under their primary
when the app knows the link, and in a "Read replicas" group when it does not.

## Why

Vision item 1 (Cloud organizations with their ClickHouse and Postgres services). The Operator running a Postgres
→ ClickHouse pipeline wants both ends in one place.

## User stories

- As an Operator, I see `pg-prod` (Postgres 17, `running`) under "Cloud · Acme Inc" next to `prod-eu`.
- As a Builder, I create a Postgres 18 service, save its password to the keychain, and watch it reach `running`.
- As an Operator, I restart a service and am told plainly that "running" afterwards does not prove the restart.

## Behaviour

- **List source** per organization: `cloud postgres list --org-id O --json` (array of `id`, `name`, `state`,
  `provider`, `region`, `size`, `postgresVersion`, `haType`, `isPrimary`, `tags`, `createdAt`), on the same
  cadence rules as WB-017 (30 s; 10 s with a transitional state; paused with WB-016). Targets are
  `TargetId::CloudPostgres { org, id }`, `Engine::Postgres`, `Location::Cloud { provider, region }`.
- **Status mapping** from `state`:

| `state` | `Status` | Detail |
| --- | --- | --- |
| `running` | Running | `pg<postgresVersion>` |
| `creating` | Provisioning | `creating` |
| `restarting` | Starting | `restarting` |
| `restoring_backup`, `finalizing_restore`, `replaying_wal` | Provisioning | state word |
| `unavailable` | Failed | `unavailable` |
| `stopped` | Stopped | `stopped` |
| `deleting` | Stopping | `deleting` |
| missing / other | Unknown (raw kept in `facts.raw_state`) | raw string |

- **Rows**: after the org's ClickHouse services, with a plain `PG` badge and detail per the table.
  `isPrimary: false` services are read replicas. The Cloud API reports no link from a replica to its primary, so:
  a replica the app has a recorded link for (`workspace.json` → `cloud_postgres.replica_of[replica_id] =
  primary_id`, written when the app creates a replica — a follow-up; none in M1) renders under the primary at
  `.depth(1)`; every other replica renders in a "Read replicas" sub-group at the end of the org, detail
  "primary unknown" (the group header already says replica; the longer text overflowed the sidebar), capped
  narrow so it truncates before the name does.
  The inspector explains why.
- **Postgres page** (tab kind `Service`, Postgres variant; WB-017's page shell with its own Overview):
  `cloud postgres get ID --org-id O --json` → `hostname`, `username`, port 5432, database `postgres`, TLS required
  (shown as facts, as the `cloud postgres` help states), `postgresVersion`, `size`, `storageSize`, `haType`,
  `isPrimary`, `provider`/`region`, `ipAccessList[]` (rule rows: source, ports, description), `earliestRestoreTime`,
  `tags`, `createdAt`, an "All fields" raw view, and the `get` command. `get` does not return credentials; the
  page links to "Reset password" when the keychain has none. Polled 5 s in a transitional state, else 30 s, while
  visible. `resource_not_found` → "This service no longer exists".
- **Create** (`cloud.pg.create`, from the org section's "+" → "Postgres service…"): a `Dialog`:

| Field | Flag | Rules |
| --- | --- | --- |
| Name | `--name` | required |
| Provider | `--provider` | `aws` (default), `gcp` |
| Region | `--region` | required; text with examples (`us-east-1`); server validates |
| Size | `--size` | required; text with example `c6gd.xlarge`; server validates (no listing command) |
| Version | `--pg-version` | `18` / `17`; blank = server default |
| HA | `--ha-type` | `none` / `async` / `sync`; blank = server default |
| Access | `--ip-allow IP_OR_CIDR:PORTS[=DESC]` (repeated) or `--block-public-access` | radio: "Allow all on 5432 and 6432" (no flag; requires an acknowledgement), "Only these rules" (rows: IPv4/CIDR, ports `5432`, `6432` or `5432..6432`, description), "Block public access" |
| Tags | `--tag K=V` (repeated) | rows |

  As in WB-018, the dialog runs `cloud postgres create … --org-id O --json` itself (mutating, timeout 120 s) → a
  `PostgresService` with `password` and `connectionString`. The target is inserted at once; WB-018's
  `secret_reveal` opens for the password (the connection string embeds the password, so it is offered as Copy
  only, never stored or logged). Then a WB-010 job "Create Postgres <name>" with one `PollUntil` on
  `cloud postgres get` (`Check { pointer: "/state", done: ["running"], failed: ["unavailable"] }`,
  `timeout_secs: 1800`).
  `--pg-config-file` and `--pg-bouncer-config-file` are out of scope.
- **Restart** (`running`): confirm, then a job: `Run` `cloud postgres restart ID --org-id O --json`, `PollUntil`
  `/state` done `running`, failed `unavailable`, `timeout_secs: 900`. The poll may see `running` before the restart
  begins, so the job always ends with "Restart accepted. `state = running` alone does not prove the server
  restarted; compare `pg_postmaster_start_time()` before and after." (from chctl's help).
- **Delete** (any state but `deleting`): typed name, always, stating "The service and its data cannot be
  recovered. Postgres services are deleted from any state, including running." Then
  a job: `Run` `cloud postgres delete ID --org-id O --json`, `PollUntil` `get` with `not_found: Done`
  (`timeout_secs: 1200`); on success the keychain entry is deleted (WB-048). A failed delete shows the envelope
  message verbatim, and the inspector keeps it for that service. (Drift: `cloud postgres update` has no
  `--deletion-protection` flag at chctl 0.5.1, so the copyable hint the first draft named is dropped.)
- **Reset password**: confirm, then a direct mutating invocation `cloud postgres reset-password ID --generate
  --org-id O --json` → `{ password }`
  → `secret_reveal` ("Replace saved password"). Never `--password` (argv).
- **Write ability**: create, restart, delete and reset are disabled with WB-016's tooltip when read-only.
- **Failures**: as WB-019 (no mutation retried; `timeout`/`transport` → "Unknown — re-check"; exit 4 → WB-016).

## Data and commands

- Every command runs with cwd = WB-016's `cloud_cwd()`.
- `cloud postgres list --org-id O --json` → `[PostgresListItem]`.
- `cloud postgres get ID --org-id O --json` → `PostgresService` (`id`, `name`, `state`, `hostname`, `username`,
  `postgresVersion`, `size`, `storageSize`, `haType`, `isPrimary`, `provider`, `region`, `ipAccessList`,
  `earliestRestoreTime`, `tags`, `createdAt`; `password`/`connectionString` only from create).
- `cloud postgres create --name N --region R --size S [--provider P] [--pg-version V] [--ha-type H]
  [--ip-allow RULE]… [--block-public-access] [--tag T]… --org-id O --json` → `PostgresService`.
- `cloud postgres restart|delete ID --org-id O --json`; `cloud postgres reset-password ID --generate --org-id O --json`
  → `{ password }`.
- Models `wb-chctl/src/models/cloud_postgres.rs`: `PostgresListItem`, `PostgresService` (`password`,
  `connection_string` as WB-004 `Secret`), `PostgresIpRule`, `PostgresPassword`.
- Pure: `create_args(&PgCreateForm)`, `pg_status(state: &str, version: Option<&str>) -> (Status, String)` (the
  running detail needs the version), `pg_job_for(action, id, name, cwd) -> Option<JobSpec>` (WB-010 `StepSpec`/`Check`).

## UI

- `SidebarRow`s in WB-017's org section (registered row builder for `CloudPostgres`), `SidebarHeader`-style
  sub-group "Read replicas", Overview `Card`s and `Table` (IP rules), `Dialog`s for create/restart/delete/reset,
  WB-022's typed confirm, WB-018's `secret_reveal`.
- Keys: `cloud_postgres/row/<target-key>`, `cloud_postgres/replicas/<org-id>`, `cloud_postgres/page/<target-key>`,
  `cloud_postgres/page/connection`, `/page/access`, `/page/raw`, `/page/command`; `cloud_postgres/create`,
  `/create/{name,provider,region,size,version,ha,access,rule/<i>,tag/<i>,preview,submit,error}`;
  `cloud_postgres/restart`, `/delete`, `/delete/typed`, `/reset-password`.
- Scenes: `cloud-pg-rows`, `cloud-pg-overview`, `cloud-pg-create`, `cloud-pg-restart-done`, `cloud-pg-delete`.
 

## Acceptance criteria

- [ ] Fixtures `cloud-postgres-list.mixed.json` (primary running, replica, `creating`, unknown state) and
      `cloud-postgres-get.running.json` decode — unit tests. `pg_status` implements the table — unit test per row.
- [ ] Scenario `cloud-pg-mixed`: Postgres rows follow the org's ClickHouse rows; the replica sits under
      `cloud_postgres/replicas/<org>` with "primary unknown" — `--tree` assertion.
- [ ] `create_args` minimal and maximal; "Allow all" without acknowledgement is an error; `--ip-allow` and
      `--block-public-access` are exclusive — unit tests.
- [ ] Scenario `cloud-pg-create-ok` (create returns `creating` + password; get → `creating`, `running`): reveal
      dialog opens, the connection string is never logged, job ends done — scripted walkthrough + log grep.
- [ ] Scenario `cloud-pg-restart` (get → `restarting`, `running`): job ends with the "does not prove" note —
      `rune::Runtime` test reading the job result text; `pg_job_for` builds the steps — unit test.
- [ ] Scenario `cloud-pg-delete`: typed confirmation required; job ends on `resource_not_found` — `rune::Runtime` test.
- [ ] Reset password always passes `--generate` and never `--password` — unit test on argv.
- [ ] Scenario `cloud-pg-readonly`: mutating actions disabled with the API-key tooltip — `--tree` assertion.
- [ ] Scenes reviewed — `--snap`.

## Out of scope

- `cloud postgres query` (OAuth-only read queries), logs, metrics, slow queries, config, certs, backups, restore,
  promote, switchover, update (size, HA, tags, access rules, deletion protection), read-replica creation.
- A Postgres query tab (`PsqlTransport`, after the prototype core).

## Files

- `workbench/crates/wb-app/src/features/cloud_postgres/` (new): `mod.rs`, `source.rs` (its own
  `RefreshKind::CloudPostgres { org }` and `map::cloud_postgres`, following WB-006's pattern), `status.rs`, `rows.rs`,
  `page.rs`, `create.rs`, `actions.rs`, `scenes.rs`.
- `workbench/crates/wb-chctl/src/models/cloud_postgres.rs` (new) + one line in `models/mod.rs`.
- Fixtures (new under `fixtures/chctl/`, hosts under `example.invalid`, sentinel passwords): `cloud-postgres-list.mixed.json`,
  `cloud-postgres-get.running.json`, `cloud-postgres-get.creating.json`, `cloud-postgres-get.restarting.json`,
  `cloud-postgres-create.json`, `cloud-postgres-reset-password.json`.
- Scenarios (new): `cloud-pg-mixed`, `cloud-pg-create-ok`, `cloud-pg-restart`, `cloud-pg-delete`, `cloud-pg-readonly`.
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`.

## Notes

- There is no start or stop for Cloud Postgres in chctl; `restart` is the only state action.
- Replica → primary linkage is missing from the API (`PostgresService` and `PostgresServiceListItem` have only
  `isPrimary`). Candidate gap for the Cloud API and chctl: a `primaryId`/`sourceId` field.
- No command lists valid Postgres sizes or regions; both are free text validated by the server.

## As built

- `RefreshKind::CloudPostgres { org }`, `Scope::CloudPostgresOrg(org)` / `Scope::CloudPostgres { org, id }`,
  `Source::CloudPostgresList` / `CloudPostgresGet` and `map::{pg_status, cloud_postgres, cloud_postgres_get}` are
  additive wb-core variants and functions (an enum variant can't live in wb-app); `source.rs` watches each org's
  kind and retimes it, and `jobs::target_kind` maps a Postgres target to its list so jobs boost it. Size is kept in
  `TargetFacts::profile` (Postgres has no profile).
- A fake chctl lists Postgres only when its scenario has a `cloud postgres list` rule for the org, so scenarios
  written before this issue stay unchanged (no unmatched calls, no stale rows in their scenes).
- WB-017 hooks: `cloud_services/sidebar.rs` gains an append-only `ORG_ROWS` registry (row count + rows, after the
  ClickHouse rows; the "No services" row shows only when both are empty), `page.rs` registers this tab in
  `PAGE_TABS` and restores `CloudPostgres` page tabs. The Overview polls itself (its tab has `polls: false`) and
  treats the shell's Refresh (a cleared `last_poll`) as "poll now".
- WB-018's `secret_reveal` gains `replacing()` ("Replace saved password") and `with_copy(label, secret)` (the
  connection URI, Copy only, registered with the redactor). Confirms are WB-022's dialog (`env_tags/confirm/…`
  keys, so there is no `cloud_postgres/delete/typed`); restart uses the policy's Cloud Stop level, reset its
  ResetPassword level, both at least Simple; delete is always typed.
- Buttons: `cloud_postgres/{restart,reset-password,delete}` on the page and `cloud_postgres/inspector/…` in the
  inspector. The job-follow helper (step the runner while a followed job runs, then replace its toast) is this
  feature's own copy of WB-018's, in `actions.rs`.
- The create dialog view is `create_view.rs` and the Overview cards `page_cards.rs` (to keep files under 800 lines). There is no "+" on the org header
  (WB-017's section has none yet); `cloud.pg.create` is in the palette.
- Extra fixtures: `cloud-postgres-list.{empty,prod,prod-restarting,created-creating,created-running}.json`,
  `cloud-postgres-get.analytics-running.json`, `errors/pg-invalid-size.stderr`. Extra scenarios: `cloud-pg-empty`,
  `cloud-pg-stale`, `cloud-pg-create-4xx`. Extra scenes: `cloud-pg-{empty,stale,replica,overview-loading,
  create-allow-all,create-error,password,readonly}`.
- Not done: `workspace.json` persistence of `replica_of` (none is written in M1, as the issue says).

## Log


- 2026-11-06 — merged. Landed: `features/cloud_postgres/` — Postgres rows in WB-017's org sections (with a "Read
  replicas" group), inspector and page, lifecycle actions through WB-022's confirm, create/reset-password through
  WB-018's `secret_reveal`, 13 `cloud-pg-*` scenes on FakeChctl. Verifier round 1 found the inspector action row
  overflowing and replica names collapsing; root cause: Rune's `.wrap()` wraps text only, rows need `.flex_wrap()`
  (also fixed the page's tags row). Replica rows cap the detail at 32 px so the name truncates last; Runtime tests
  check every inspector action stays inside the inspector and the label is at least as wide as the detail.
  Passed round 2.
  Merge-time fix (orchestrator): WB-019 and WB-020 both added a "Replace saved password" flag to
  `widgets/secret_reveal.rs` (`replacing` vs `replace`); kept WB-019's field name with WB-020's `replacing()`
  builder and `with_copy` extra secret.
- 2026-11-06 — merge-time fix (orchestrator): the union merge sorted `actions.rs` by path; moved the five
  `cloud.pg.*` actions into id order (before `cloud.reset-password`) so the sorted-ids test passes.
