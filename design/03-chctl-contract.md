# 03 — The clickhousectl contract

What the app runs, why, and what it reads back. Checked against `clickhousectl 0.5.0` help on 2026-11-06. Build
agents re-check `--help` for each command they wire and capture a fixture (see
[06-swarm-playbook.md](06-swarm-playbook.md)). Output contracts: [automation reference](../../docs/reference/automation.md).

Every command below is run with `--json` and, for local commands, with `cwd` set to the project directory.

## Local

| App action | Command | Reads | Issue |
| --- | --- | --- | --- |
| Project status (servers + Postgres) | `local status --json` | `servers[]`, totals, `project_scope`, `guidance[]` | WB-012 |
| Servers in this project | `local clickhouse list --json` | `servers[]` with name, state, version, ports, pid | WB-012 |
| Servers in every project | `local clickhouse list --global --json` | same, plus each server's project | WB-012 |
| Initialise a project | `local init --json` | created paths | WB-011 |
| Start a server | `local clickhouse start [NAME] --version V --json` (+ flags for ports, config) | started server | WB-013 |
| Custom configs | `local clickhouse configs --json` | config names | WB-013 |
| Stop / stop all | `local clickhouse stop NAME --json` · `local clickhouse stop-all --json` | outcome | WB-013 |
| Stop from another project | `local clickhouse stop NAME --global --project P --json` | outcome | WB-013 |
| Remove (data too) | `local clickhouse remove NAME --json` | outcome | WB-013 |
| Write `.env` | `local clickhouse dotenv NAME [--local] --json` | path, variables | WB-013 |
| Installed versions | `local list --json` | versions, default | WB-014 |
| Downloadable versions | `local list --remote --json` | minor versions | WB-014 |
| Install / use / remove version | `local install V --json` · `local use V --json` · `local remove V --json` | outcome | WB-014 |
| Default version | `local which --json` | version | WB-014 |
| Postgres instances | `local postgres list --json` | instances | WB-015 |
| Postgres lifecycle | `local postgres start [NAME] -v 18 --json` · `stop` · `stop-all` · `remove` · `dotenv` | outcome | WB-015 |
| Local UDFs (later) | `local udf list --json` | `udfs[]` | — |

## Cloud

| App action | Command | Reads | Issue |
| --- | --- | --- | --- |
| Auth state | `cloud auth status --json` | method (OAuth / API key / env), API URL, write capable | WB-016 |
| Identity | `cloud auth whoami --json` | user / key identity | WB-016 |
| OAuth login (read-only) | `cloud auth login` in a terminal tab (device flow) | exit status, then `status` | WB-016 |
| API key login (writes) | `cloud auth login --api-key K --api-secret S` — secret passed via env, not argv | exit status | WB-016 |
| Logout | `cloud auth logout --json` | outcome | WB-016 |
| Organizations | `cloud org list --json` | orgs (id, name) | WB-017 |
| Services | `cloud service list --org-id O --json` | bare array of services | WB-017 |
| Service detail | `cloud service get ID --org-id O --json` | state, endpoints, tier, replicas, idle, version, IP access | WB-017 |
| Profiles (create wizard) | `cloud service profile … --json` | providers, regions, tiers | WB-018 |
| Create | `cloud service create --name N … --json` | service + one-time password | WB-018 |
| Start / stop / wake | `cloud service start ID` · `stop` · `wake` (`--json`) | accepted; then poll `get` | WB-019 |
| Scale / update | `cloud service scale ID …` · `cloud service update ID …` | accepted; then poll `get` | WB-019 |
| Delete | `cloud service delete ID --json` | accepted; then poll `list` | WB-019 |
| Reset password | `cloud service reset-password ID --json` | new password (shown once, offered to keychain) | WB-019 |
| Settings | `cloud service settings list ID --json` | `settings` | WB-039 |
| Query (no password) | `cloud service query ID --query SQL --format JSONCompactEachRowWithNamesAndTypes` | ClickHouse-format stdout | WB-024 |
| Saved queries | `cloud saved-query list/get/create … --json` | saved queries | WB-028 |
| ClickPipes | `cloud clickpipe list --service-id ID --json` · `get` | pipes (source, destination table, state) | WB-034, WB-036 |
| Query API endpoints | `cloud service query-endpoint get ID --json` | endpoint config | WB-037 |
| Activity | `cloud activity list --org-id O --json` · `get` | activity entries | WB-046 |
| Postgres services | `cloud postgres list/get/create/delete/restart … --json` | services | WB-020 |
| Backups (later) | `cloud backup list … --json` | backups | — |

## Other

| App action | Command | Issue |
| --- | --- | --- |
| Version gate | `clickhousectl --version` | WB-004 |
| Update chctl | `clickhousectl update` (streamed) | WB-004 |
| Agent skills | `clickhousectl skills --agent claude --json` (and `codex`, `opencode`, …) | WB-045 |

## Rules the app follows

1. **Never put secrets in argv.** API secrets and passwords go through environment variables chctl already
   reads (check `cloud auth login --help` and `docs/reference/authentication.md`) or stdin; argv is visible in
   `ps` and in the command log.
2. **No `--wait`.** Mutations return when accepted; jobs poll the getter with backoff (2 s → 15 s cap) until the
   target state. Timeouts per [automation reference](../../docs/reference/automation.md#wait-for-completion-and-retry-deliberately).
3. **Never retry writes blindly.** A Query API timeout may have completed; a failed mutation may have partly
   applied. The job shows "unknown — re-check" and offers a refresh, not "retry".
4. **Branch on codes.** `error.code` and exit status only. `guidance[]` entries with a `command` render as buttons
   only if the command is in the app's allowlist of safe reads; others render as copyable text.
5. **Tolerate change.** Unknown fields ignored, missing optional fields defaulted, unknown enum values mapped to
   `Unknown(String)` and shown verbatim.

## Gaps (become `CHG-NN` issues)

These are things the app needs that clickhousectl does not do today. Each would be a normal clickhousectl
change (issue + PR + tests + docs) if the prototype graduates; until then the prototype uses the stated fallback.

| Gap | Why the app needs it | Prototype fallback | Issue |
| --- | --- | --- | --- |
| Structured local query | Run SQL on a local server and get rows back as data, with the same auth/port resolution chctl does | `HttpDirect` to the port from `local clickhouse list --json` | CHG-01 |
| Command journal | Know what humans and agents did with chctl, with actor, target and outcome, to drive the Activity timeline and live refresh | The app's own command log only; DDL from `query_log` | CHG-02 |
| Remote targets | Register self-hosted ClickHouse (host, port, TLS, user, secret ref) once and use it from both chctl and the app | `~/.clickhouse/workbench/remotes.toml` + keychain, app-only | CHG-03 |
| Connection info as JSON | Get host/port/user/TLS for any target without writing a `.env` file | Parse `list`/`get` JSON | CHG-04 |
| Stable state enums | One documented state vocabulary for local servers, local Postgres and Cloud services | Map per command in `wb-chctl` | CHG-05 |
| Machine-readable progress | Install/pull progress as JSON lines on stderr | Spinner without percentage | CHG-06 |
