# CHG-02 — A local command journal with actor, target and outcome

| Area | Needed by | Fallback in the app |
| --- | --- | --- |
| Cross-cutting (`main.rs` dispatch, new `src/journal.rs`) | WB-046, WB-047 (and WB-008's actor marking) | The app's own command log, plus DDL from `system.query_log` |

## Problem

When a person, an agent and the workbench all run clickhousectl against the same machine and org, nothing records
who ran what. The workbench can see its own commands, and DDL in `query_log`, but not "claude-code ran `cloud
service scale` on prod-eu at 12:04 and it failed with `http_4xx`", and it has to poll to notice changes at all.
Telemetry is anonymous by design (no identifiers, values or targets) and is sent away, so it can't serve this.

## Proposal

Every invocation appends one JSON line to `~/.clickhouse/journal/journal.jsonl` (directory `0700`, file `0600`) when
it ends; mutating commands also append a `start` line with the same `id`, so long operations show while running.

```json
{"v":1,"id":"01930f4e-…","invocation_id":"01930f4e-…","session":"claude-acme-1","phase":"end","ts":"2026-11-06T12:04:51.123Z","duration_ms":812,"chctl_version":"0.6.0",
 "actor":{"id":"agent:claude-code","kind":"agent","name":"claude-code","source":"detected"},
 "command":"cloud service scale","flags":["org-id","num-replicas","json"],"positionals":["service_id"],
 "mutating":true,"targets":[{"kind":"cloud_service","org_id":"…","service_id":"…"}],
 "project":"/Users/me/acme","outcome":"error","exit_code":1,"error_code":"http_4xx",
 "failure":{"stage":null,"kind":"http_4xx","http_status":"403"},"pid":4242,"ppid":4100}
```

- **Actor vocabulary** (`actor.id`, the compact form consumers branch on; WB-046's attribution reads it): `human`,
  `agent:<profile>`, `app:workbench` (any `app:<name>`), `ci`, `unknown`. `<profile>`/`<name>` match
  `[a-z0-9][a-z0-9-]{0,31}`. `kind` is the part before `:` and `name` the part after it.
- **Precedence**: `CLICKHOUSECTL_ACTOR` first, when it holds a valid vocabulary value (`source: "env"`; the
  workbench sets `app:workbench` on its own runs and `agent:<profile>` in agent terminals, WB-004/WB-045; CI
  systems set `ci`); then `is_ai_agent::detect()` (`agent:<id>`, `source: "detected"`); else `human`
  (`source: "default"`). An invalid value is ignored (`source: "invalid"`) and resolution continues.
- **Correlation**: `invocation_id` is `CLICKHOUSECTL_INVOCATION_ID` when it is a UUID (the workbench sets one per
  command, so its command log and the journal line merge exactly), else `id`; `session` is `CLICKHOUSECTL_SESSION`
  when it matches `[A-Za-z0-9._-]{1,64}` (set by the workbench for every dock terminal session, WB-045), else absent.
- **Command shape** reuses telemetry's closed vocabulary (`telemetry::capture`): command path, flag names and
  positional slot names only. The journal must keep working in `--no-default-features` builds, so that capture code
  moves out of the telemetry feature gate (or into a shared module both use).
- **Targets** are recorded by handlers at the boundary where they resolve them (`journal::target(TargetRef)`):
  local server or Postgres instance name plus project path, Cloud org id with service, Postgres, ClickPipe or key id,
  and remote name (CHG-03). These are identifiers, not argv: a handler records what it resolved, never a raw flag value.
- **Outcome** uses the dispatch outcome and exit code telemetry already derives; `error_code` is the JSON envelope's
  `code`; `failure` is copied from `CloudError.failure` as classified by `failure::classify_api_error` (never derived
  from message text, per AGENTS.md #450 rules). Local failures record the local error code.
- **Never recorded**: SQL text or query files, any flag value other than resolved target identifiers, secrets,
  passwords, API keys, tokens, `.env` contents, response bodies, error messages and `details`, native arguments after
  `--`. A line is capped at 4 KiB (targets truncated with `"truncated": true`).
- **Writes** are one `write(2)` per line with `O_APPEND`; rotation at 8 MiB to `journal.1.jsonl` (keep 3) under an
  advisory lock on `journal.lock`. A journal failure never changes the command's output or exit code.
- **Controls**: `clickhousectl journal status|enable|disable` (persisted in `~/.clickhouse/journal/config.json`),
  `CLICKHOUSECTL_JOURNAL=0` for an environment, and `clickhousectl journal list [--since <RFC3339>] [--limit <N>]
  [--actor <KIND>] [--json]` to read it (JSON: object with `entries`, newest last). The file never leaves the machine.

## Tests

- Clap: `try_parse_from` for `journal list|status|enable|disable` flags, `--since` parsing, `--actor` value enum.
- Pure logic: inline tests for actor precedence (truth table over a valid, invalid or absent `CLICKHOUSECTL_ACTOR`
  and agent detection, including `app:workbench` winning over an inherited `CLAUDECODE`), line serialization and
  the 4 KiB cap, rotation with a temp dir, and a proptest that no argv value reaches the line unless a handler
  registered it as a target.
- Local subprocess: new `tests/journal_test.rs` with a temp `HOME`: `local list --json` writes one `end` line;
  `CLICKHOUSECTL_JOURNAL=0` writes none; a failing local command records its error code; 20 parallel invocations
  leave 20 valid lines; `--no-default-features` build still journals (CI's existing no-default-features check).
- Cloud subprocess + wiremock: one case in `tests/cli_request_shape_test.rs` asserting `cloud service get` records
  `cloud_service` org and service ids and a 403 records `failure` without the response body.
- Classifier entries for `src/journal.rs` and `tests/journal_test.rs` in both scripts.

## Docs to update

New `docs/reference/journal.md` (format, fields, privacy, controls) linked from `docs/README.md`; a sentence in
`docs/reference/telemetry.md` distinguishing the local journal from telemetry; `docs/reference/automation.md` row for
`journal list --json`; AGENTS.md "Workspace" note that `~/.clickhouse/journal/` is global user data.

## Open questions

- Should chctl detect CI itself (→ `ci`) or a missing TTY (→ `unknown`) before defaulting to `human`? Recommend not
  in v1: precedence stays explicit variable → agent detection → `human`, and CI sets `CLICKHOUSECTL_ACTOR=ci`.
- Default on or off? Recommend on: it is local, like shell history, and holds no secrets; the first-run telemetry
  notice can mention it. `DO_NOT_TRACK` should not disable it (it is not tracking); state that explicitly.
- Should `targets` include the project path for local targets (it can reveal directory names)? Recommend yes, local only.
- Server-side correlation (asked for by WB-046): when the journal is on, chctl's own query paths (`local client`,
  `cloud service query`, CHG-01, CHG-03 `remote query`) could set `log_comment` to
  `{"chctl":"<invocation_id>","actor":"agent:claude-code","session":"…"}` so DDL in `query_log` links to its journal
  line, and the User-Agent could carry the actor next to `agent=`. That puts identifiers in a server's logs (Cloud
  included), so recommend opt-in (`journal enable --correlate`), not default.
- Read API: is `journal list` enough for the workbench, or should it tail the file directly? Recommend both: the
  format is the contract, `list` is for agents.
