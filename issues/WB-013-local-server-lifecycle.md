# WB-013 — Local server start / stop / remove / dotenv

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | M | WB-010, WB-012, WB-022 | WB-015, WB-051 |

## Summary

Adds the lifecycle actions for local ClickHouse servers: a Start dialog (name, version, ports, custom config,
extra server args), Stop, Stop all, Remove (with a data-loss confirmation) and Write `.env`. Each runs as a Job
that shows the exact clickhousectl command, and every chctl error envelope lands on the right field or toast.

## Why

Milestone M1's demo starts a local server on `latest`. The Builder wants the same operations as
`local clickhouse start/stop/remove/dotenv` without memorising flags, and to see the command so they can script it.

## User stories

- As a Builder, I start `dev` on `stable` with HTTP port 8124 and watch it go from starting to running.
- As a Builder, I ask for port 8123 while it is taken and the dialog tells me so on the port field.
- As a Builder, I remove a stopped `test` server after confirming that its data is deleted.
- As a Builder, I write `.env.local` for `default` and see which variables were written.

## Behaviour

**Start dialog** (action `local.start`; from the toolbar, a project section's "+", the empty-state row, or
"Start with options…" on a row). Fields map one-to-one onto `local clickhouse start --help`:

| Field | Flag | Rules |
| --- | --- | --- |
| Name | `[NAME]` positional | Optional. Blank: chctl uses `default`, or a generated name if `default` is running. Reject `/`, `\`, `..` inline. |
| Version | `-v, --version` | Combobox: "Default (<`local which` version>)" (omits the flag), `latest` (rolling master build), `stable`, `lts`, installed exact versions (`local list --json`), downloadable minors (`local list --remote --json`, fetched when the combobox first opens), or typed text. |
| HTTP port | `--http-port` | Optional, 1–65535. Blank: 8123 if free else auto. `0` rejected inline (chctl: `unsupported_argument`). |
| TCP port | `--tcp-port` | Same rules; blank: 9000 if free else auto. |
| Config | `--config <NAME>` | Select from `local clickhouse configs --json` `configs[]`, plus "None". Shows `dir` under the field. |
| Extra server args | `-- <ARG>...` | Collapsed "Advanced" text field, split with shell-word rules. `--config`, `--config-file`, `-C` rejected inline. |

  Not exposed: `--foreground` (the app never owns the server process) and `--no-wait` (the app wants
  readiness). A live command preview under the form shows the argv the dialog will run.

- **Start job** "Start <name> in ~/acme" (a WB-010 `JobSpec`, `target` = `TargetId::key()` when the name is
  known): optional `Run` "Install <v>" (`local install <v> --json`) only when the version is an exact or minor
  version not in `local list` (indeterminate progress, see WB-014 and CHG-06); then `Run` "Start"
  (`local clickhouse start …`). No `PollUntil`: a background start already waits for HTTP and TCP readiness.
  `timeout_secs`: 900 when the step may download (any channel, or a version not installed), else 90. On success
  the toast shows name, version and ports from the JSON, and `Scheduler::refresh_now(LocalProject(p))` runs.
- **One-click Start** on a stopped row runs `local clickhouse start <name> --json` with the options the app last
  used for that target (kept in `workspace.json` under `local_lifecycle.last_start`), because chctl drops a
  previous `--config` when a later start omits it. The inspector says "Last started by Workbench with --config X".
- **Stop** (running rows): `local clickhouse stop <name> --json`. For a row in "all projects":
  `local clickhouse stop <name> --global --project <project path> --json`. `already_stopped: true` → toast
  "Already stopped". Confirmation from WB-022's `confirmation_for(ActionKind::Stop, target)` (none for untagged
  local).
- **Stop all** (project section header menu): confirm "Stop N running servers in ~/acme?", then
  `local clickhouse stop-all --json`. Global section header: "Stop all running servers on this machine…" →
  `local clickhouse stop-all --global --json` with a confirm that lists the projects affected. The result lists
  each `servers[]` entry; entries with `stopped: false` show their `error` and mark the job "partly failed".
- **Remove** (stopped rows only; disabled with "Stop it first" on running rows): WB-022's confirm dialog titled
  "Remove <name>?" stating "Deletes this server's data directory in ~/acme/.clickhouse. This cannot be undone.",
  a destructive "Remove" button, and the typed-name field when `confirmation_for(ActionKind::Remove, target)` is
  `TypedName` (staging and prod).
  Runs `local clickhouse remove <name> --json`; on success the row disappears on the next refresh (forced).
- **Write .env** (running rows): dialog with target file (`.env` / `.env.local` via `--local`, default
  `.env.local`), optional User (`--user`) and Database (`--database`). No password field: `--password` would put
  a secret in argv, and local servers have no default password. Runs `local clickhouse dotenv <name> [--local]
  [--user U] [--database D] --json` with cwd = project; the toast names `file` and the inspector lists `vars`.
- **Error envelopes** (exit 1). Branch only on `error.code`:

| Code | Where it shows |
| --- | --- |
| `port_in_use` | Port field (which one: the field that was set; both if both) + "Use automatic port" (clears it) |
| `server_running` | Start: toast "<name> is already running" + "Show it". Remove: "Stop it first" |
| `invalid_server_name` | Name field |
| `config_not_found`, `invalid_config_name` | Config field |
| `unsupported_argument` | Extra args field (or port field when a port was `0`) |
| `invalid_version`, `version_unavailable`, `version_not_installed`, `download_failed`, `network_error` | Version field, with `command` as copyable text |
| `server_not_found` | Toast; forces a refresh (the row was removed elsewhere) |
| `server_not_running` | Dotenv: "Start <name> first" button |
| `startup_exit`, `startup_timeout`, `unsupported_platform`, `binary_not_launchable`, others | Job failed: `message`, expandable `details`, "Copy command" |

  `command` and `guidance[].command` render as buttons only when they are safe reads (`local clickhouse list`,
  `local server list`, `local clickhouse configs`, `local list`, `local list --remote`, with or without
  `--global`); otherwise copyable text. A failed start or remove is never retried automatically.

## Data and commands

- `local clickhouse start [NAME] [-v V] [--http-port P] [--tcp-port P] [--config N] --json [-- ARGS]` →
  `{ name, pid, http_port, tcp_port, version }`.
- `local clickhouse configs --json` → `{ dir, configs: [string] }`.
- `local clickhouse stop NAME [--global --project P] --json` → `{ name, already_stopped, selection? }`.
- `local clickhouse stop-all [--global] --json` → `{ servers: [{ name, engine, version?, stopped, error? }] }`.
- `local clickhouse remove NAME --json` → `{ name, selection? }`.
- `local clickhouse dotenv NAME [--local] [--user U] [--database D] --json` → `{ file, server, vars: [{ key, value }] }`.
- `local which --json` → `{ version, binary_path }`; `local list [--remote] --json` (models owned by WB-014).
- Every invocation runs with cwd = the target's project and `mutating: true` except `configs`, `which`, `list`.
- Models: `wb-chctl/src/models/local_server_ops.rs` (`ServerStart`, `ServerConfigs`, `ServerStop`,
  `ServerStopAll`, `ServerRemove`, `ServerDotenv`, `DotenvVar`).
- `pub fn start_args(form: &StartForm) -> Result<Vec<String>, Vec<FieldError>>` — pure, unit-tested argv builder.

## UI

- `rune_kit::Dialog` (`.click_outside(false)` while a job step runs), `Field` + `TextInput`, `Combobox` for
  version, `Select` for config, `Collapsible` for Advanced, `Button` (destructive variant for Remove), `Toast`.
- Keys: `local_lifecycle/start`, `local_lifecycle/start/name`, `/version`, `/http-port`, `/tcp-port`, `/config`,
  `/args`, `/preview`, `/submit`; `local_lifecycle/remove`, `/remove/typed`, `/remove/confirm`;
  `local_lifecycle/dotenv`, `/dotenv/file`, `/dotenv/submit`. As built, Remove, Stop and Stop all confirm through
  WB-022's shared dialog, so their keys are `env_tags/confirm` (`…/typed`, `…/ok`, `…/cancel`), not
  `local_lifecycle/remove…` or `local_lifecycle/stop-all-confirm`; field groups carry `…/input` and `…/error`.
- Actions (WB-009 `Action`s, section `"Target"`, `enabled` reads the selected target and its status, `destructive`
  set for stop and remove): `local.start`, `local.start-with-options`, `local.stop`, `local.stop-all`,
  `local.stop-all-global`, `local.remove`, `local.dotenv`; each has a `command_preview`.
- Scenes: `local-start-dialog`, `local-start-port-in-use`, `local-start-running-job`, `local-remove-confirm`,
  `local-dotenv-done`, `local-stop-all-partial`.

## Acceptance criteria

- [ ] `start_args` produces the exact argv for minimal (all blank) and maximal (every field) forms, and field
      errors for name `a/b`, port `0`, port `70000`, args containing `-C` — unit tests.
- [ ] Scenario `local-start-ok`: submitting the dialog with name `dev`, version `stable` runs
      `local clickhouse start dev --version stable --json` with cwd `/fixture/acme`; the job completes and the
      `dev` row turns green — scripted walkthrough with `--tree` assertions at marks.
- [ ] Scenario `local-start-installs`: version `25.12` not in `local list` adds an "Install 25.12" step before
      "Start" — unit test on the job plan plus `--tree` of the Jobs tab.
- [ ] Scenario `local-start-port-in-use`: a `port_in_use` envelope puts its message on `/http-port`, the dialog
      stays open, and no second start is issued — `rune::Runtime` test on recorded invocations.
- [ ] Remove is disabled on running rows; on a stopped row the dialog's Remove runs
      `local clickhouse remove test --json` — `rune::Runtime` test over scenario `local-servers-mixed`.
- [ ] Scenario `local-stop-all-partial`: an entry with `stopped: false, error` marks the job "partly failed"
      and lists that entry's error — `--tree` assertion.
- [ ] A stop from the "all projects" section passes `--global --project /fixture/billing` — unit test.
- [ ] Dotenv never passes `--password`; result toast shows `file` — unit test on argv + `rune::Runtime` test
      over scenario `local-dotenv-ok`; scenario `local-dotenv-not-running` shows "Start dev first".
- [ ] One-click Start reuses the last `--config` the app used for that target — unit test.
- [ ] Every action appears in the command log with its exact argv — `rune::Runtime` test reading WB-008's log.
- [ ] Scenes reviewed — `--snap`.

## Out of scope

- Installing or removing versions as their own actions (WB-014). Postgres lifecycle (WB-015). Editing config
  files (the app shows `configs.dir`; editing is the user's editor). `local client` (the query tab replaces it).

## Files

- `workbench/crates/wb-app/src/features/local_lifecycle/` (new): `mod.rs`, `start.rs`, `stop.rs`,
  `remove.rs`, `dotenv.rs`, `errors.rs` (code → field mapping), `scenes.rs`.
- `workbench/crates/wb-chctl/src/models/local_server_ops.rs` (new) + one line in `models/mod.rs`.
- Fixtures (new, under `fixtures/chctl/`): `local-clickhouse-start.dev.json`, `local-clickhouse-configs.json`,
  `local-clickhouse-stop.stopped.json`, `local-clickhouse-stop.already.json`, `local-clickhouse-stop-all.partial.json`,
  `local-clickhouse-remove.json`, `local-clickhouse-dotenv.json`, `errors/port-in-use.stderr`,
  `errors/server-running.stderr`, `errors/server-not-running.stderr`, `errors/startup-timeout.stderr`.
- Scenarios (new): `local-start-ok`, `local-start-installs`, `local-start-port-in-use`, `local-stop-all-partial`,
  `local-dotenv-ok`, `local-dotenv-not-running`.
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`.

## Notes

- With no `--version` and no default set, `start` installs `latest` (~150 MB) first with no progress output in
  JSON mode; the long timeout covers it.
- `local clickhouse stop-all` stops ClickHouse only in 0.5.0 (check `--help` at build time; some older docs say
  both engines).
- The dialog's typed-name confirmation uses WB-022's confirm API; WB-049 later adds more triggers.

## Log


- 2026-11-06 — merged. Landed: `features/local_lifecycle/` — the Start dialog (name, version combobox over
  Default/latest/stable/lts/installed/downloadable, ports, config from `local clickhouse configs`, extra args, live
  command preview; pure `start_args`; an "Install <v>" step with an indeterminate spinner for versions not in
  `local list`, CHG-06's fallback; 900 s/90 s timeouts), one-click Start with the last options (workspace.json
  `extra.local_lifecycle.last_start`), Stop and Stop all (with `--global --project P` for projects not open),
  Remove through WB-022's confirm (typed name for staging/prod; disabled while running), Write .env (never
  `--password`), errors mapped by `error.code` onto fields or toasts, never retried. WB-012's empty row and Target
  menu now carry these actions (its menu tree test updated). Doc drift fixed in 03-chctl-contract (output shapes)
  and the issue's key list (shared `env_tags/confirm*` keys). Verifier passed round 1.
