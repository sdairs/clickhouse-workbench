# 03 — The clickhousectl contract

What the app runs, why, and what it reads back. Checked against `clickhousectl 0.5.0` `--help` and read-only runs
on 2026-11-06. Build agents re-check `--help` for each command they wire and capture a fixture (see
[06-swarm-playbook.md](06-swarm-playbook.md)). Output contracts: [automation reference](../../docs/reference/automation.md).

Commands run with `--json` where they accept it (the exception is `cloud service query`, where `--format` and
`--json` conflict). Local commands run with `cwd` = the project directory; Cloud commands run in `cloud_cwd()`
(the active project, else `~/.clickhouse/workbench/home/`), because API-key credentials and `.env` are read from cwd.

## Output shapes the app depends on

| Command | Shape (0.5.0) |
| --- | --- |
| `local clickhouse list --json` | `{servers[], total_servers, total_running_servers, project_scope{kind, path, parent_projects_searched}, guidance[]{action, message, command?}}`; each server: `name`, `running` (bool, not a state), `pid?`, `version?`, `http_port?`, `tcp_port?`, `engine`, `container_id?`. Stopped servers omit version, ports and pid. |
| `local clickhouse list --global --json` | Running ClickHouse servers only, found by process discovery (slow), each with `project`; no `project_scope` |
| `local status --json` | ClickHouse and Postgres in one `servers[]`, told apart by `engine`; fails whole with `docker_unavailable` if a project has Postgres and Docker is down — so the app doesn't use it for refresh |
| `local init --json` | `paths[]` created by that run only (top-level: `.clickhouse/`, `clickhouse/`, `postgres/`; `[]` when already initialized); `io_error` envelope on failure |
| `local clickhouse start [NAME] [-v V] [--http-port P] [--tcp-port P] [--config N] --json [-- ARGS]` | `{name, pid, http_port, tcp_port, version}` once HTTP and TCP answer (a background start waits up to 30 s; no `--wait` needed). Errors: `port_in_use` (message names HTTP or TCP), `server_running`, `invalid_server_name`, `config_not_found`, `invalid_config_name`, `unsupported_argument` (port `0`, `--config`/`-C` after `--`), `startup_exit`, `startup_timeout`, the version codes |
| `local clickhouse configs --json` | `{dir, configs[]}` (names `--config` accepts, from `~/.clickhouse/configs/`) |
| `local clickhouse stop NAME [--global --project P] --json` · `remove NAME --json` | `{name, already_stopped, selection?}` · `{name, selection?}`; remove of a running server is `server_running` |
| `local clickhouse stop-all [--global] --json` | `{servers[]{name, engine, version?, stopped, error?}}`, exit 0 even when an entry has `stopped: false` |
| `local clickhouse dotenv NAME [--local] [--user U] [--database D] --json` | `{file, server, vars[]{key, value}}`; `server_not_running` when it isn't running. `--password` exists but puts a secret in argv: the app never passes it |
| `local list --remote --json` | Minor versions with an `installed` flag; no channel, no sizes. Install progress is hidden in JSON mode (CHG-06) |
| `local which --json` · `local list --json` | `{version, binary_path}` · `{versions[]{version, default}}` (exact builds, newest first). No default: `which` fails with `version_selection_required` (or `version_not_installed` for a stale marker) |
| `local install V` · `use V [--no-global]` · `remove V [--force]` (`--json`) | `{version, set_as_default}` · `{version}` · `{version, was_default}`. `remove` refuses with `version_is_default` or `server_running` (any project) unless `--force`; `install` may answer `version_already_installed` |
| `cloud auth status --json` | `{sources[]{type, status, scope, active}, identity, verification, warning?, oauth_warning?}`, always exit 0. `type`/`status`/`scope`/`active` are display strings (`"OAuth"`, `"API key"`, `"Env vars"`, `"CLI flags"`; `"read-only"`/`"read/write"`; `"yes"`/`"-"`), mapped in `wb-chctl`. `identity` is whoami's user or key object; `verification` ∈ verified, rejected, unavailable, skipped |
| `cloud auth login` (OAuth) | No TTY needed. Prints `Code:` and `URL:` as text even with `--json`, then `{saved, identity, verification, warning?}` |
| `cloud auth logout --json` | No JSON; the exit code is the result |
| `cloud service get --json` | `id`, `name`, `state` (starting, stopping, terminating, softdeleting, awaking, partially_running, provisioning, running, stopped, terminated, softdeleted, degraded, failed, idle), `provider`, `region`, `clickhouseVersion`, `endpoints[]{protocol: https\|nativesecure\|mysql, host, port, username}`, `numReplicas`, `min/maxReplicas`, `min/maxReplicaMemoryGb`, `replicaMemoryGb`, `profile`, `idleScaling`, `idleTimeoutMinutes`, `ipAccessList[]`, `privateEndpointIds`, `dataWarehouseId`, `isPrimary`, `isReadonly`, `releaseChannel`, `tags[]{key, value}`, `createdAt`, and optionally `autoscalingMode`, `currentScaling{effective…}`, `scalingSchedule`, `byocId`, `hasTransparentDataEncryption`, `complianceType`. **No `tier`** (behind the unreleased `deprecated-fields` feature) |
| `cloud service start/stop/wake/scale/update --json` | The Service object as accepted; jobs then poll `get`. `stop` settles at `stopped` or `idle`. `scale` takes `--min/max-replica-memory-gb`, `--num-replicas`, `--min/max-replicas`, `--autoscaling-mode`, `--idle-scaling`, `--idle-timeout-minutes` (no `--profile`) |
| `cloud service delete ID --json` · `reset-password ID --json` | `{status?, requestId?}` (a 409 while running is `http_4xx` saying to stop first) · `{password?}` (generated, shown once; absent only with `--new-password-hash`) |
| `cloud service profile list --region R --org-id O --json` | Bare array of instance profiles `{profile?, cpuCores?, memoryGi?}` (enterprise/BYOC; empty otherwise); no command lists providers or regions |
| `cloud postgres list --json` | Bare array of `{id, name, state, provider, region, size, postgresVersion, haType, isPrimary, tags[]{key, value}, createdAt}`; `state` ∈ creating, restarting, running, replaying_wal, restoring_backup, finalizing_restore, unavailable, stopped, deleting (others kept verbatim) |
| `cloud postgres get\|restart\|delete --json` | One `PostgresService`: the list fields plus `hostname`, `username`, `storageSize` (GB), `ipAccessList[]{id, source, portRange, description}` (IPv4 only), `earliestRestoreTime`; `delete` prints the service as it was. Only `create` adds `password` and `connectionString` (it embeds the password) |
| `cloud postgres reset-password --generate --json` | `{password}`, shown once; no endpoint (use `get`) |
| `cloud service create … --json` | `{password?, service?}` (the Cloud API's `ServicePostResponse`); `password` is shown once. No `--dotenv`; `--region` is checked by chctl against its own list |
| Error envelopes | Cloud: `code`, `message`, `host?`, `port?`, `command?`, `api_key_id?`, `ip_access_list?`. Local: `code`, `message`, `command?`, `details?`, `guidance?`, `project_scope?`, `server?`. Recovery commands may be spelled `local server …` (hidden alias), so allowlists accept both |
| Update notice | Without `--json`, chctl ends every command with a blank line and "There is a new version of clickhousectl. Update with `clickhousectl update`." on stderr when its cached update check found a newer release. `wb_chctl::notice::strip` removes it before `map_exit` reads stderr, so it never becomes the error message; a failure with nothing else on stderr reads "clickhousectl exited N with no error message" (FU-14). Fixture `fixtures/chctl/cloud-service-query-access-denied-notice.stderr` |

## Local

| App action | Command | Issue |
| --- | --- | --- |
| ClickHouse servers in this project | `local clickhouse list --json` | WB-012 |
| Running servers in every project | `local clickhouse list --global --json` (only while that section, or the Versions page, is open; every 15 s focused, 60 s unfocused, 20 s timeout; cwd = the active project, else the app home) | WB-012 |
| Initialise a project | `local init --json` | WB-011 |
| Start a server | `local clickhouse start [NAME] --version V --json` (+ the port and config flags `--help` lists) | WB-013 |
| Custom configs | `local clickhouse configs --json` (read when the Start dialog opens) | WB-013 |
| Stop / stop all (ClickHouse only) | `local clickhouse stop NAME --json` · `local clickhouse stop-all --json` | WB-013 |
| Stop from another project | `local clickhouse stop NAME --global --project P --json` | WB-013 |
| Remove (data too) | `local clickhouse remove NAME --json` | WB-013 |
| Write `.env` | `local clickhouse dotenv NAME [--local] [--user U] [--database D] --json` (never `--password`) | WB-013 |
| Versions | `local list --json` · `local list --remote --json` · `local which --json` | WB-014; WB-040's `#[ignore]` round trip reads `which` for the `clickhouse local` binary |
| Install / use / remove version | `local install V --json` · `local use V --json` · `local remove V --json` | WB-014 |
| Postgres instances | `local postgres list --json` (Postgres key = `<name>-pg<major>`) | WB-015 |
| Postgres lifecycle | `local postgres start [NAME] --version TAG [--port P] [--user U] [--database D] [-e K=V]… [--wait-timeout S] --json` → `{name, container_id, image, port, user, password, database}` (chctl generates the password and prints it once; never `--password`, never `-e POSTGRES_PASSWORD`; a resume ignores port/user/database/env) · `stop NAME --version MAJOR --json` · `stop-all --json` · `remove NAME --version MAJOR --json` · `dotenv NAME --version MAJOR [--local] --json` (`vars` hold `POSTGRES_PASSWORD` in plaintext). Codes: `docker_unavailable`, `docker_error`, `container_name_conflict`, `postgres_error`, plus WB-013's. Fixtures `fixtures/chctl/local-postgres-*` | WB-015 |

## Cloud

| App action | Command | Issue |
| --- | --- | --- |
| Auth state / identity | `cloud auth status --json` · `cloud auth whoami --json` | WB-016 |
| OAuth login (read-only) | `cloud auth login --json` as a captured subprocess (`stream_lines`); show `Code:`/`URL:`, then read the trailing `{saved, identity, verification, warning?}` | WB-016 |
| Account signup | `cloud auth signup --json` (`0.6.1+`): opens the Cloud sign-up page in the user's browser and returns `{url, browser_opened}` | WB-016 |
| API key login (writes) | No longer uses brittle `cloud auth login --interactive` over a PTY: Workbench supplies credentials via `.env` / environment variables (`CLICKHOUSE_CLOUD_API_KEY`, `CLICKHOUSE_CLOUD_API_SECRET`) or direct credential login (`cloud auth login --api-key … --api-secret … --json`, writing `.clickhouse/credentials.json` without a PTY); CHG-08 tracks stdin secret input if needed later | WB-016 |
| Logout | `cloud auth logout [--oauth \| --api-keys] --json` (prints text even with `--json`; exit code only) | WB-016 |
| Organizations | `cloud org list --json` (every 10 min) | WB-017 |
| Services / detail | `cloud service list --org-id O --json` (bare array; only for *expanded* organizations, plus one fetch of an active one never loaded: every 30 s, 90 s unfocused, none after 60 s unfocused or while hidden, one refresh on focus; D-18, FU-21) · `cloud service get ID --org-id O --json` | WB-017, FU-21 |
| Instance profiles | `cloud service profile list --region R --org-id O --json` | WB-018 |
| Create | `cloud service create --name N … --org-id O --json` (service + one-time password; mutating, 120 s), then a job polling `service get` until `running` | WB-018 |
| Start / stop / wake / scale / update | `cloud service start\|stop\|wake\|scale\|update ID [changed flags] --org-id O --json` (mutating), then poll `get` (update: one call) | WB-019 |
| Delete | `cloud service delete ID --org-id O --json` (fails on a running service; the app stops first, never `--force`), then poll `get` until `terminated`/`softdeleted` or `resource_not_found` | WB-019 |
| Reset password | `cloud service reset-password ID --org-id O --json` (a direct call, 60 s; shown once, offered to the keychain; never `--new-password-hash`) | WB-019 |
| Settings | `cloud service settings list ID --org-id O --json` → `{settings?[]{name?, value?}}` (values strings or integers, kept typed; read-only, `control-plane:service:view`). Fixture `fixtures/chctl/cloud-service-settings-list.json` | WB-039 |
| Query (no password) | `cloud service query ID --org-id O --queries-file - --no-auto-enable --format JSONCompactEachRowWithNamesAndTypes [--database D]`, SQL on stdin. `--no-auto-enable` because auto-enable binds the key and can create a Query API endpoint — a Cloud write. Errors are text here (no `--json`), so the app maps exit status only (CHG-07): 4 → auth, 3 or killed → cancelled (may complete), 1 → the ClickHouse `Code: N.` in the last stderr line or stdout tail, else the chctl error. Fixtures `fixtures/chctl/cloud-service-query-*` | WB-024 |
| Export (no password) | The same `cloud service query` with `--format CSVWithNames \| TabSeparatedWithNames \| JSONEachRow` (never `Parquet`: binary formats need a direct connection), SQL on stdin; stdout lines are written to the file with `\n` restored. The gateway stops after about 30 s, so the app warns first; a timeout fails the job and leaves no file | WB-032 |
| Saved queries | `cloud saved-query list SERVICE_ID --org-id O --limit 100 [--cursor C] --json` (`{result[]{id, name, database}, limit, totalCount, nextCursor?}`, followed until no `nextCursor`) · `get SERVICE_ID ID --org-id O --json` (`{id, name, sql, database, parameters}`) · `create SERVICE_ID --org-id O --name N --database D --sql-file - [--param k=v]… --json` · `update SERVICE_ID ID --org-id O --new-name N --database D --sql-file - [--param k=v]… --json` (replaces the whole query, so every field and parameter is passed) · `delete SERVICE_ID ID --org-id O --json`. SQL on stdin; writes are mutating, need an API key (OAuth exits 4) and are never retried. Fixtures `fixtures/chctl/cloud-saved-query-*` | WB-028 |
| ClickPipes | `cloud clickpipe list SERVICE_ID --org-id O --json` · `cloud clickpipe get SERVICE_ID ID --json` (service id positional). Running services only, the Map's first 20 per open, cached 10 min per service in `wb_core::FactsCache` and shared by the Map and Lineage (FU-21) | WB-034, WB-035, WB-036, FU-21 |
| Query API endpoints | `cloud service query-endpoint get ID --org-id O --json` (one object: `id`, `roles`, `openApiKeys`, `allowedOrigins` as a comma-separated string; `resource_not_found` = not enabled) · `cloud query-api-endpoint list SERVICE_ID --org-id O --json` (`{items[], pagination}`; items `id`, `name`, `database`, `roles`, `allowedOrigins[]`, `url`, `ownerType`) | WB-037 |
| Activity | `cloud activity list --org-id O --from-date D --to-date D --json` for the active organization only, paused while Cloud is dormant (FU-21) (bare array of `Activity`, oldest first; whole UTC days, and `--to-date` is **exclusive**: from = to returns nothing, checked read-only on 0.5.1, so the app asks up to tomorrow and filters `createdAt` past its own watermark; exit 4 without `control-plane:organization:view-activities`) · `cloud activity get ID --org-id O --json` (the inspector's Refresh record). Fixture `fixtures/chctl/cloud-activity-list.json` | WB-046 |
| Postgres services | `cloud postgres list --org-id O --json` (the organizations `cloud service list` polls, FU-21: every 30 s, 10 s while one is transitional) · `get ID --org-id O --json` · `create --name N --region R --size S [--provider gcp] [--pg-version V] [--ha-type H] [--ip-allow SRC:PORTS[=DESC]]… \| [--block-public-access] [--tag K=V]… --org-id O --json` (mutating, 120 s) · `restart\|delete ID --org-id O --json`, then a job polling `get`; `reset-password ID --generate --org-id O --json` (never `--password`). No start/stop. Replicas carry `isPrimary` but no link to their primary, so the app groups them under "Read replicas". `cloud postgres update` has no deletion-protection flag (0.5.1) | WB-020 |

## Other

| App action | Command | Issue |
| --- | --- | --- |
| Version gate | `clickhousectl --version` (with the resolved login-shell PATH, WB-050) | WB-004, WB-050 |
| Update chctl | `clickhousectl update --json` (streamed; `{current_version, latest_version, action}`, action ∈ up_to_date, update_available, updated) · `update --check --json` to look without installing | WB-004, WB-050 |
| Agent skills | `clickhousectl skills --agent <claude\|codex\|opencode\|…> --json`. Without `--global` and a TTY it installs into the cwd's project, and the universal `.agents/skills` target always too. No ClickCode value (`--agent agents` = universal only) | WB-045 |

## clickhousectl 0.6.1 alignment

The contract table above was initially captured against `0.5.0`/`0.5.1`. `clickhousectl 0.6.1` introduces several
changes that Workbench aligns with (especially for UX v2, [D-19](04-decisions.md#d-19--ux-v2-projects)):

- **`cloud clickhouse` (`ch`) replaces `cloud service`.** `clickhouse` is now the canonical subcommand with
  visible alias `ch`; `service` remains as a hidden compatibility alias (and `cloud postgres` adds visible alias
  `pg`). New commands emitted by Workbench should prefer `cloud clickhouse` while continuing to accept `service`
  in allowlists and fixtures.
- **`cloud use` (`.clickhouse/context.json`).** `clickhousectl cloud use --org-id <ID>` or `--org <NAME>`
  (alias `--org-name`) pins one Cloud organization per project in `.clickhouse/context.json` (gitignored beside
  `.clickhouse/credentials.json` and bound to the normalized API base URL). Bare `cloud use [--json]` prints the
  pin; `cloud use --clear` removes it; explicit `--org`/`--org-id` overrides it. This natively backs UX v2's
  one-org-per-project model.
- **`cloud auth signup`.** Opens the ClickHouse Cloud sign-up page in a browser; with `--json`, returns
  `{url, browser_opened}`.
- **API-key login without `--interactive` PTY.** Workbench drops the brittle `cloud auth login --interactive`
  over a PTY dance in favor of `.env` / environment variables (`CLICKHOUSE_CLOUD_API_KEY`,
  `CLICKHOUSE_CLOUD_API_SECRET`) or direct credential login (`cloud auth login --api-key … --api-secret … --json`),
  keeping credentials out of the command log via `Secret` redaction.
- **`CLICKHOUSECTL_PROJECT_DIR` and `.clickhouse/` parent-directory walk-up.** Setting
  `CLICKHOUSECTL_PROJECT_DIR=<dir>` explicitly pins the project root and skips discovery (rejecting missing,
  non-directory, or `$HOME` paths). When unset, `clickhousectl` now walks upward from `cwd` to the nearest
  user-owned `.clickhouse/` directory (like Git), stopping before `$HOME` so `~/.clickhouse/` remains global
  state — meaning commands and terminal agents work from any subdirectory of a project.
- **`debug-log` JSONL feature (proto-`CHG-02`).** An internal, non-default Cargo feature (`--features debug-log`,
  never shipped in released binaries) that, when `CLICKHOUSECTL_DEBUG_LOG=<path>` is set, appends one unredacted
  JSON line per invocation (`argv`, `cwd`, `CLICKHOUSE_*`/`CLICKHOUSECTL_*`/`CHCTL_*` env, `.env` vars, detected
  agent, `json_output`, `outcome`, `exit_code`, `duration_ms`). Useful as a prototype for the structured command
  journal (`CHG-02`), though not a substitute for a redacted, release-shipped journal.
- **Cloud Postgres graduation from Beta.** `cloud postgres` (`pg`) graduated from Beta and expanded beyond the
  0.5.1 surface: `--standby-count` (0–2, validated against `--ha-type`) on `create`/`update`,
  `--deletion-protection` on `update`, `cloud postgres private-endpoint` (`get`/`create`/`update`/`delete`, AWS
  PrivateLink, Beta), and operational/observability coverage including blocking queries, `logs`, `metrics`,
  `slow-queries`, `prometheus`, and `backup list`.

## Rules the app follows

1. **Avoid leaking secrets or SQL in argv.** SQL goes on stdin (`--queries-file -`, `--sql-file -`); generated
   passwords use `--generate` or server generation. For API-key login, Workbench drops brittle `--interactive`
   over a PTY in favor of `.env` / environment variables (`CLICKHOUSE_CLOUD_API_KEY`,
   `CLICKHOUSE_CLOUD_API_SECRET`) or direct credential login with `Secret` redaction in logs (CHG-08 tracks
   stdin secret input if added to chctl later).
2. **No `--wait`.** Mutations return when accepted; jobs poll the getter with backoff (2 s → 15 s cap) until the
   target state. Timeouts per [automation reference](../../docs/reference/automation.md#wait-for-completion-and-retry-deliberately).
3. **Never retry writes blindly.** A Query API timeout may have completed; a failed mutation may have partly
   applied. The job shows "unknown — re-check" and offers a refresh, not "retry".
4. **Branch on codes.** `error.code` and exit status only. `guidance[]` entries with a `command` render as buttons
   only if the command is in the app's allowlist of safe reads; others render as copyable text.
5. **Tolerate change.** Unknown fields ignored, missing optional fields defaulted, unknown enum values mapped to
   `Unknown(String)` and shown verbatim.
6. **Budget every Cloud call** ([D-18](04-decisions.md#d-18--cloud-request-budget-and-the-active-organization),
   FU-20). Every `cloud …` invocation, `cloud service query` and the auth commands included, takes a token from
   one app-wide bucket (`wb_core::budget`) before it is spawned: burst 8, 2 per second, from `settings.toml`
   `[cloud] burst = …, rate = …` (clamped to 1–32 and 0.2–10/s). Writes go first, then reads a person asked for,
   then background polls (`Invocation::background`, or the inventory's driver); identical reads (same argv, cwd and
   env, no secrets; `cloud service query` only with the same SQL) queued or in flight share one spawn. Waiting is
   not part of the timeout; the record carries it as `queued_ms`. Local commands are not budgeted. The app's
   runner refuses an unbudgeted Cloud invocation (`RunnerConfig::require_budget`).
7. **429 pauses everything.** A `rate_limited` envelope (or `http_status: 429`) pauses the whole budget: for the
   envelope's `retry_after` seconds when present (chctl 0.5.x sends none), else 5 s doubling to 2 min (±10 %
   jitter), reset by the next success; then one call probes before the queue drains. Reads are retried through
   the pause (up to 6 attempts) and never failed by it; writes are not retried. The chip shows one
   "Cloud API rate-limited · retrying in N s" with Retry now. Fixture `fixtures/chctl/cloud-rate-limited.stderr`
   (shape from `clickhousectl`'s `CloudErrorDetail`; message from the API error's display), scenario
   `fixtures/scenarios/cloud-scale.toml`.

## Gaps (become `CHG-NN` issues)

Things the app needs that clickhousectl does not do today. Each would be a normal clickhousectl change (issue + PR +
tests + docs) if the prototype graduates; until then the prototype uses the fallback.

| Gap | Why the app needs it | Prototype fallback | Issue |
| --- | --- | --- | --- |
| Structured local query | SQL on a local server with rows back as data and chctl's port/auth resolution | `HttpDirect` to the port from `local clickhouse list --json` | CHG-01 |
| Command journal | What humans and agents did with chctl, with actor, session, target and outcome | The app's own command log; DDL from `query_log` | CHG-02 |
| Remote targets | Register self-hosted ClickHouse once for chctl and the app | `~/.clickhouse/workbench/remotes.toml` + keychain | CHG-03 |
| Connection info as JSON | host/port/user/TLS for any target without writing `.env` | Parse list/get JSON | CHG-04 |
| One state vocabulary | Local `running: bool` vs Cloud's 14 states vs Postgres | Map per command in `wb-chctl` | CHG-05 |
| Progress as JSON lines | Install and image-pull progress | Indeterminate spinner | CHG-06 |
| Query API: JSON errors and settings | `cloud service query` with `--format` + JSON error envelope, and `--setting K=V` (for `readonly`, `log_comment`) | Exit status only; prod read-only enforced in the app | CHG-07 |
| Login secret from stdin | `cloud auth login --api-key K` reading the secret from stdin | `.env` / env vars or direct credential login (dropped `--interactive` PTY) | CHG-08 |
