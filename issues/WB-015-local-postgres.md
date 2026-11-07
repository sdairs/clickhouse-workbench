# WB-015 — Local Postgres instances: list and lifecycle

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | S | WB-012, WB-013, WB-022, WB-048 | WB-051 |

## Summary

Shows Docker-backed local Postgres instances (`local postgres …`) in each project's Local section, with start
(version 17 or 18), stop, stop all, remove and `.env` writing, and a clear "Docker is not running" state.
Reuses WB-012's list model and WB-013's dialogs, jobs and error mapping.

## Why

The Builder's app often needs Postgres next to ClickHouse (CDC into ClickHouse is a common path). chctl already
runs it in Docker per project; the app should show it in the same place as the ClickHouse servers.

## User stories

- As a Builder, I see `pg-local · pg17` running on 5432 under `~/acme` next to my ClickHouse servers.
- As a Builder, I start a Postgres 18 instance, see its generated password once, and save it to the keychain.
- As a Builder with Docker Desktop closed, I see that Docker is the problem, not my instance.

## Behaviour

- **Identity**: chctl keys an instance on (name, major version). Rows use WB-006's
  `TargetId::LocalPostgres { project, key: "<name>-pg<major>" }` (chctl's own on-disk key, built by WB-006's
  `map::pg_key`), display name `<name>`, detail `pg<major>`. Every command that takes a name also gets
  `--version <major>`, so two majors under one name never hit chctl's "pass --version" error.
- **Refresh source** per open project: WB-006's LocalProject kind runs `local postgres list --json` (cwd = project)
  as its own source, separately from `local clickhouse list --json`, and merges into
  `Scope::LocalProject { project, engine: Postgres }` by id. Entries have `engine: "postgres"`, `version: "postgres:<tag>"`,
  `tcp_port` (host port), `container_id`, no `pid` or `http_port`.
- **Rows** render in WB-012's project section after the ClickHouse rows (WB-012 renders every Local target of the
  project; this issue registers the Postgres row builder and menu actions).

| Condition | `Status` | Detail |
| --- | --- | --- |
| `running: true` | Running | `pg17 · :5432` |
| `running: false` | Stopped | `pg17` |
| list failed with `docker_unavailable` | Unknown, reason "Docker not running" | `Docker?` |
| a Job is starting / stopping it | Starting / Stopping | step label |

- **Docker not running**: chctl checks liveness through Docker, so with Postgres instances on disk and Docker
  down, `local postgres list` exits 1 with `docker_unavailable`. The project section then shows the last-known
  Postgres rows as Unknown plus one row "Docker isn't running" (key `local_postgres/docker/<project-id>`); the
  inspector shows the envelope `message` (it names the cause and the platform fix) and Retry. WB-006's Postgres
  source backs off 5 s → 30 s while Docker is down and returns to 5 s after a success. ClickHouse rows are
  unaffected because WB-006 lists ClickHouse with its own command and scope. A project with no Postgres instances never shows this state.
- **Start dialog** (action `local_pg.start`, "Start Postgres instance…", in section Target, so WB-012's row menu and the palette offer it; the project section has no "+" menu):

| Field | Flag | Rules |
| --- | --- | --- |
| Name | `[NAME]` | Optional; blank → `default` or generated |
| Version | `-v, --version` | Segmented `18` (default) / `17`, plus an optional image tag field (`17-alpine`, `18.1`); tag must start with `17` or `18` |
| Port | `--port` | Optional 1–65535; blank → 5432 if free else auto |
| User | `--user` | Optional; default `postgres` |
| Database | `--database` | Optional; default `postgres` |
| Extra env | `-e KEY=VALUE` | Repeatable rows; reject `POSTGRES_USER`, `POSTGRES_DB`, `PGDATA` (chctl rejects them) and `POSTGRES_PASSWORD` (a secret in argv) |
| Wait timeout | `--wait-timeout` | 1–600 s, default 60 |

  No password field: `--password` would put the secret in argv, so chctl generates one. Job "Start Postgres
  <name>" runs `local postgres start …--json`, timeout = wait timeout + 10 min (an image pull may run first).
- **Password**: the start output carries `password` in plaintext. For a fresh instance (not in the last list),
  a reveal dialog (same component as WB-018's, `.click_outside(false)`) shows user, database, port and the
  masked password with Reveal, Copy and "Save to keychain" (WB-048 `SecretStore::set(id, SecretKind::Password, ..)`).
  A start that *resumed* a stopped instance (it was in the list) shows a toast instead, with "Save password to
  keychain" only if the keychain has none. chctl ignores port/user/password/database/env on a resume; the dialog
  says so when the chosen name already exists and disables those fields.
- **Stop**: `local postgres stop <name> --version <major> --json` → `{ name, already_stopped, selection? }`.
- **Stop all** (in the project section menu, separate from WB-013's ClickHouse stop-all):
  `local postgres stop-all --json` → `{ servers: [{ name, engine, version?, stopped, error? }] }`.
- **Remove** (stopped only): confirmation "Removes the container and deletes its data directory. This cannot be
  undone." (+ typed name when WB-022's policy asks), then `local postgres remove <name> --version <major> --json`.
- **Write .env** (running only): `local postgres dotenv <name> --version <major> [--local] --json` →
  `{ file, server, vars }`. Default target `.env.local`, because the file contains `POSTGRES_PASSWORD` in
  plaintext; the inspector lists `vars` with the password value masked.
- **Errors**: WB-013's code mapping applies (`port_in_use` → Port field, `server_running` → "Stop it first",
  `server_not_found`, `server_not_running`). Postgres-specific: `docker_unavailable` → the Docker state above;
  `docker_error` → job failed with `message`; `container_name_conflict` → Name field ("a container not managed
  by clickhousectl holds this name"); `postgres_error` → job failed, `message` verbatim (it carries recovery).

## Data and commands

- `local postgres list --json` → `ServerList` (WB-012's model; `engine: "postgres"`).
- `local postgres start [NAME] [-v TAG] [--port P] [--user U] [--database D] [-e K=V]… [--wait-timeout S] --json`
  → `{ name, container_id, image, port, user, password, database }`.
- `local postgres stop|remove|dotenv NAME --version MAJOR [--local] --json`, `local postgres stop-all --json`
  (outputs as WB-013's models).
- Models: `wb-chctl/src/models/local_postgres.rs` — `PostgresStart` (with `password: Secret`, WB-004's zeroizing
  type, registered with WB-048's `Redactor` while shown), `PostgresDotenv`. The list uses WB-006's `ServerList`.
- Keys come from WB-006's `map::pg_key` — `("default", "postgres:17-alpine")` → `default-pg17`.

## UI

- Row builder for `Engine::Postgres` local targets; start dialog (`Dialog`, `Field`, `SegmentedControl`,
  `TextInput`, repeatable env rows); password reveal (shared component); `Toast`.
- Keys: `local_postgres/row/<target-key>`, `local_postgres/docker/<project-id>`, `local_postgres/menu`, `local_postgres/start`,
  `local_postgres/start/{name,version,tag,port,user,database,env,wait,submit}`, `local_postgres/password`,
  `local_postgres/password/keychain`, `local_postgres/dotenv`, `local_postgres/inspector/{start,stop,remove,dotenv}`
  (Remove and Stop all confirm through WB-022's `env_tags/confirm`).
- Scenes: `local-pg-mixed`, `local-pg-docker-down`, `local-pg-start-dialog`, `local-pg-password-once`.

## Acceptance criteria

- [ ] Fixture `local-postgres-list.mixed.json` (one running 18, one stopped 17 under the same name) yields two rows with
      distinct keys and details `pg18 · :5433` and `pg17` — unit test + `--tree` assertion in scene `local-pg-mixed`.
- [ ] Scenario `local-pg-docker-down` (`list` exits 1 with `docker_unavailable`): Postgres rows turn Unknown,
      `local_postgres/docker/<id>` appears, ClickHouse rows in the same section stay Running — `--tree` assertion.
- [ ] The Docker-down source backs off to 30 s and returns to 5 s after success — unit test on the schedule.
- [ ] Start argv for minimal and maximal forms; `POSTGRES_PASSWORD` in env rows is rejected; `--password` is
      never produced — unit tests.
- [ ] Scenario `local-pg-start-fresh`: the reveal dialog shows the masked password; "Save to keychain" stores it
      under the target's id; the password is absent from the command log and from `--tree` text until revealed —
      `rune::Runtime` test with a fake keychain.
- [ ] Stop, remove and dotenv always pass `--version <major>` — unit test on argv.
- [ ] Remove is disabled on running instances — `rune::Runtime` test.
- [ ] Scenes reviewed — `--snap`.

## Out of scope

- `local postgres client` / psql in the app (a later `PsqlTransport`, see 01-architecture.md).
- Pulling images as a separate action (`local install postgres@18`). Cloud Postgres (WB-020).

## Files

- `workbench/crates/wb-app/src/features/local_postgres/` (new): `mod.rs`, `rows.rs`, `start.rs`,
  `actions.rs`, `scenes.rs`.
- `workbench/crates/wb-chctl/src/models/local_postgres.rs` (new) + one line in `models/mod.rs`.
- Fixtures (new, under `fixtures/chctl/`): `local-postgres-list.mixed.json`, `local-postgres-start.fresh.json`
  (password `<redacted>`; tests swap in WB-048's sentinel, which fixtures may not hold), `local-postgres-stop.json`, `local-postgres-dotenv.json` (`<redacted>`), `errors/docker-unavailable.stderr`, `errors/container-name-conflict.stderr`.
- Scenarios (new): `local-pg-mixed`, `local-pg-docker-down`, `local-pg-start-fresh`.
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`.

## Notes

- `local status --json` would list both engines but fails entirely when Docker is down; that is why ClickHouse
  and Postgres use separate list commands.
- Fixture passwords are `<redacted>` (WB-048's guard forbids the sentinel in fixtures); tests and the
  `local-pg-password-once` scene use the sentinel, so the tree guard proves masking.
- The reveal dialog holds WB-018's `SecretReveal` state (redaction, masking, secret copy, keychain save) with a
  local view: the widget's own wording is Cloud's ("ClickHouse Cloud shows this password once").

## Log


- 2026-11-07 — merged. Landed: `features/local_postgres/` — local Postgres instances in the sidebar (WB-012 row
  style), start/stop/remove jobs through WB-022's confirm on the Target menu, connection passwords through WB-048's
  SecretStore and WB-018's `secret_reveal`, FakeChctl scenarios only. Verifier round 1: a blank name resumes
  `default` only while no `default` instance runs (else chctl generates a name, so the job claims no target and
  keeps `--port`/user/database); fresh vs resumed is decided from chctl's output against the keys listed at submit.
  Unit + Runtime tests and a `local-postgres-start.generated.json` fixture. Passed round 2.
