# CHG-05 — One documented state vocabulary

| Area | Needed by | Fallback in the app |
| --- | --- | --- |
| `local clickhouse list`, `local postgres list`, `local status`; docs for Cloud states | WB-006 (`Status`), WB-012, WB-015, WB-017, WB-020, WB-023 | Map per command in `wb-chctl` |

## Problem

Each target kind reports state differently. Local ClickHouse list entries carry `running: bool` (the human table
shows "running"/"stopped"); local Postgres derives from Docker container states internally; Cloud services return the
API's `state` (`starting`, `stopping`, `terminating`, `softdeleting`, `awaking`, `partially_running`, `provisioning`,
`running`, `stopped`, `terminated`, `softdeleted`, `degraded`, `failed`, `idle`); Cloud Postgres returns its own
(`creating`, `restarting`, `running`, `replaying_wal`, `restoring_backup`, `finalizing_restore`, `unavailable`,
`stopped`, `deleting`). Nothing documents which are transitional, terminal or healthy, so every consumer (the
workbench, agents waiting on a job, chctl's own guidance) guesses.

## Proposal

1. **Document one class vocabulary** in `docs/reference/automation.md` ("State vocabulary"): `running`,
   `transitioning`, `idle`, `stopped`, `degraded`, `failed`, `deleted`, `unknown`, with the full mapping:

| Class | Local ClickHouse | Local Postgres (Docker) | Cloud service | Cloud Postgres |
| --- | --- | --- | --- | --- |
| `running` | process alive and HTTP ready | `running` and ready | `running` | `running` |
| `transitioning` | process alive, not yet ready (`starting`); stop in progress (`stopping`) | `created` during start, `restarting`, `removing`, running not yet ready | `starting`, `stopping`, `awaking`, `provisioning`, `terminating`, `softdeleting` | `creating`, `restarting`, `replaying_wal`, `restoring_backup`, `finalizing_restore`, `deleting` |
| `idle` | — | — | `idle` | — |
| `stopped` | no process | `exited` with code 0, `paused` | `stopped` | `stopped` |
| `degraded` | — | — | `degraded`, `partially_running` | `unavailable` |
| `failed` | metadata says running but the process is gone, or startup exited | `exited` non-zero, OOM-killed, `dead` | `failed` | — |
| `deleted` | — | — | `terminated`, `softdeleted` | — |
| `unknown` | metadata unreadable | Docker unreachable | any value the API adds later | any value the API adds later |

2. **Local outputs gain `state`** (the local column of the table: `running`, `starting`, `stopping`, `stopped`,
   `failed`, `unknown`) and `state_class` next to the existing `running` boolean, which stays for compatibility, in
   `local clickhouse list`, `local postgres list` and `local status` (and CHG-04's `connection`).
3. **Cloud JSON stays API-shaped** (the automation reference's contract): no field is added to `service list/get` or
   `postgres list/get`. The mapping is the documentation, and `src/state.rs` implements it for chctl's own uses
   (human output colouring, `guidance`, `udf attach`'s `service_idle` / `service_stopped` / `service_not_running` codes).
4. `src/state.rs`: `pub enum StateClass` plus `class_of_service(&ServiceState)`, `class_of_pg(&PgStateProperty)`,
   `class_of_local_server(..)`, `class_of_container(..)`, each an exhaustive `match` with only the API enums' own
   `Unknown`/`Other` catch-all mapped to `unknown`, so a new API state fails the build where it must be classified.

## Tests

- Pure logic: inline tests enumerating every variant of `ServiceState` and `PgStateProperty` (compile-time exhaustive)
  and every Docker state string; one row per table cell above.
- Local subprocess: extend `tests/local_server_state_machine_test.rs` and `tests/local_docker_status_test.rs` to assert
  `state` and `state_class` for running, stopped, starting (`--no-wait`) and crashed servers.
- Clap: none (no new flags).
- Help and README: structural only; no wording pins.

## Docs to update

`docs/reference/automation.md` (new "State vocabulary" section and the output-table rows for the local list commands),
`docs/guides/local-development.md` (reading `state`), a link from `docs/guides/cloud-service.md` "Wait for completion".

## Open questions

- Add `stateClass` to Cloud JSON after all, as an additive field? It breaks "API-shaped" purity but saves every client
  the table. Recommend not now; revisit if agents get it wrong.
- Is `partially_running` really `degraded`, or `transitioning` during scale? Confirm with the Cloud team; the doc
  should say which.
- The workbench's own `Unreachable` (a remote or Cloud service that does not answer) is not a chctl state and stays
  app-side.
