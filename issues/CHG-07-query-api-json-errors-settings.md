# CHG-07 — `cloud service query`: JSON errors with `--format`, and `--setting`

| Area | Needed by | Fallback in the app |
| --- | --- | --- |
| `cloud service query` (`ServiceCommands::Query` in `src/cloud/services.rs`; `run_query*` in `clickhouse-cloud-api`) | WB-024-c (`ChctlQueryApi` errors), WB-049 (prod read-only on Query API tabs), WB-037 and WB-046 (`log_comment` on the app's own queries) | Map exit status only; prod read-only enforced in the app by statement classification; the `/* chwb:<kind> */` comment as the only marker |

## Problem

`cloud service query` is the only way the workbench can query a Cloud service it has no password for (D-03). The
app needs rows in a ClickHouse format **and** a machine-readable error, but `--format` is declared
`conflicts_with = "json"`, so an explicit `--json --format JSONCompactEachRowWithNamesAndTypes` is a clap usage
error (exit 2). Without `--json` a failure is human text on stderr, so the app can only branch on the exit status,
against the automation contract's "branch on `error.code`". The odd part: chctl already produces exactly the wanted
shape when it *detects* a coding agent (`json_output()` in `main.rs` is true, `--format` wins for stdout, and
`cloud::output::print_error` writes the envelope to stderr). Callers that are not agents can't ask for it.

Second, the command sends only `sql`, `database` and `format`. There is no way to pass ClickHouse settings, so a
caller can't send `readonly=2` for a prod read-only tab, `log_comment` to mark its own queries for `query_log`, or
`max_execution_time` to bound a query. The workbench classifies statements client-side instead, which is weaker
than the server refusing writes.

## Proposal

```
clickhousectl cloud service query <SERVICE_ID | --name N> (-q <SQL> | --queries-file <PATH>)
    [--database <DB>] [--format <FORMAT>] [--setting <NAME=VALUE>]... [--no-auto-enable] [--json]
```

- **`--json` with `--format`**: drop `conflicts_with = "json"` on `format`. Explicit `--json` then behaves exactly as
  agent-detected JSON mode does today: stdout carries the server's bytes in `--format`'s format, unchanged; on
  failure stderr carries one Cloud error envelope and nothing else; the exit code is unchanged (1, 3 cancelled, 4
  auth). `--json` alone keeps today's default of `JSONEachRow`. Nothing changes for callers that pass neither flag.

  ```json
  {"error":{"code":"sql_error","message":"…","sql_code":"62"}}
  ```

  Codes are today's `CloudErrorCode` values (`sql_error`, `query_timeout`, `auth_required`, `service_stopped`,
  `query_key_*`, …). For a SQL-level rejection the envelope adds one optional field, `sql_code`: the ClickHouse
  error code exactly as the structured `Error::Sql { code, .. }` variant already carries it (a string), never
  parsed from message text (AGENTS.md #450). `message` keeps today's text.
- **`--setting NAME=VALUE`** (repeatable, `value_parser` splitting on the first `=`, both halves non-empty): each
  pair is sent with the query as a ClickHouse setting through the Query API's own mechanism (see Open questions),
  never by rewriting the SQL. `NAME` must match `[A-Za-z_][A-Za-z0-9_]*`; a bad pair is a usage error (exit 2).
  Values are opaque strings; the server validates them and an unknown or forbidden setting comes back as a normal
  SQL error envelope.
- `clickhouse-cloud-api`: `run_query` and `run_query_bearer` gain a `settings: &[(String, String)]` argument (or a
  `RunQueryOptions` struct, so later options don't break callers again), as a library-only change first, then the
  CLI exposure, per AGENTS.md.
- Telemetry and the journal (CHG-02) record the flag name `setting` only, never names or values.

## Tests

- Clap (`src/cloud/services.rs`, next to the definition): `--json --format CSV` parses; `--setting` repeats and keeps
  order; `--setting readonly` (no `=`), `--setting =2` and `--setting 'a b=1'` are rejected; existing selector and
  `-q`/`--queries-file` conflicts unchanged.
- API library (`crates/clickhouse-cloud-api/tests/run_query_test.rs`): settings reach the request in the chosen
  shape for both Basic and Bearer auth, and an empty slice sends exactly today's request.
- Cloud subprocess + wiremock (`tests/cli_request_shape_test.rs`): with `--json --format JSONCompactEachRow` a
  success writes the mock's body to stdout byte for byte and nothing JSON-shaped to stderr; a SQL error writes one
  envelope with `code: sql_error` and `sql_code` to stderr, an empty stdout and exit 1; a 401 writes the auth envelope and exits 4; `--setting
  readonly=2 --setting log_comment=x` reach the request; without `--json` the stderr text is unchanged.
- Help: structural assertions only (the `cli-help-text` skill), no wording pins.

## Docs to update

`docs/reference/query-api.md` (the `--format`/`--json` paragraph and a `--setting` section),
`docs/reference/automation.md` (the `cloud service query` row: "`--format` overrides agent auto-JSON and conflicts
with explicit `--json`" becomes "`--format` sets stdout's format; `--json` makes errors JSON"), help text through the
`cli-help-text` skill (flag help for `--setting`; a CONTEXT line that errors are JSON on stderr under `--json`), and
`crates/clickhouse-cloud-api/README.md` for the library signature change.

## Open questions

- How does the Query API (`POST /service/{id}/run`, body `{runId, sql, database}`, `format` as a query parameter)
  accept per-request settings: extra query parameters as the ClickHouse HTTP interface does, or a body field? If it
  accepts neither, `--setting` needs a Query API change first and only the `--json` half ships. Ask the Query API
  owners before building.
- Does the Query API honour `readonly=2` from the request when the caller's role already allows writes, and does
  OAuth's read-only SELECT path reject other settings? Verify on a scratch service.
- Is the request's `runId` the server-side `query_id`? If so, a `--query-id <UUID>` flag would let the workbench
  link Query API statements to `query_log` exactly (WB-046 rule 3) and cancel them with `KILL QUERY`. Recommend
  investigating with this issue, filing separately.
- Should a non-agent, non-`--json` run keep printing human text for SQL errors? Recommend yes: unchanged default.
