# CHG-01 — `local clickhouse query` with structured, streaming output

| Area | Needed by | Fallback in the app |
| --- | --- | --- |
| `local clickhouse` (ServerCommands) | WB-024 (and D-03's revisit) | `HttpDirect` to the HTTP port from `local clickhouse list --json` |

## Problem

`local client -q` hands off to `clickhouse-client`; its output stays native "even with --json or a coding agent"
(its help says so), so a program or agent gets text, not data, and no structured error. Anything that wants rows
(the workbench, agents, scripts) re-implements server lookup, port resolution and the HTTP protocol. `cloud service
query` exists for Cloud; locally there is no equivalent.

## Proposal

```
clickhousectl local clickhouse query [NAME] (-q <SQL> | --queries-file <PATH>)
    [--database <DB>] [--param <NAME=VALUE>]... [--setting <NAME=VALUE>]... [--query-id <ID>]
    [--max-rows <N>] [--progress] [--format <FORMAT>] [--json]
```

- `NAME` defaults to `default`, resolved exactly like `local client` (project-scoped, same error codes:
  `server_not_found`, `server_not_running`, `server_selection_required`). Runs over the server's HTTP port with the
  existing HTTP client, not by spawning `clickhouse-client`.
- `--param` maps to ClickHouse query parameters (`param_<name>`), `--setting` to URL settings; both repeatable.
- `--format` passes a ClickHouse format through and writes the server's bytes to stdout unchanged (as
  `cloud service query --format` does); with `--json` (explicit or agent-detected) errors are still the JSON
  envelope on stderr, the shape [CHG-07](CHG-07-query-api-json-errors-settings.md) asks for on `cloud service
  query`. Human mode without `--format` prints a table.
- JSON mode (explicit or agent-detected) without `--format` writes JSON lines to stdout, one event per line:

```json
{"type":"meta","statement":0,"query_id":"6d1f…","columns":[{"name":"h","type":"DateTime"},{"name":"c","type":"UInt64"}]}
{"type":"rows","statement":0,"rows":[["2026-11-06 00:00:00","51204"],["2026-11-06 01:00:00","48977"]]}
{"type":"progress","statement":0,"read_rows":1200000,"read_bytes":39845888,"total_rows_to_read":1200000,"written_rows":0,"elapsed_ms":38}
{"type":"summary","statement":0,"query_id":"6d1f…","result_rows":24,"read_rows":1200000,"read_bytes":39845888,"elapsed_ms":41,"truncated":false}
```

  Values use ClickHouse's JSONCompact encoding with 64-bit integers quoted (`output_format_json_quote_64bit_integers`
  stays at its default 1), documented as such. `rows` batches hold at most 1 000 rows or 64 KiB. `progress` lines
  appear only with `--progress`, at most 10 a second, from in-band progress rows (`JSONCompactEachRowWithProgress`,
  servers ≥ 25.1) or, on older servers, from polling `system.processes` by `query_id` on a second connection. Not
  from `X-ClickHouse-Progress` headers: they arrive only in the response head, and hyper rejects heads over 100
  headers, which a long query passes in about ten seconds (D-03). `--max-rows` stops reading after N rows, cancels the query and sets `truncated: true`.
  `--queries-file` runs statements in order, one `meta`…`summary` group each; the first failure stops the run.
- Errors: the standard envelope on stderr. New local codes: `query_failed` (the server rejected the statement;
  `message` is a summary, `details` carries ClickHouse's exception text, as `udf_query_failed` does) and
  `server_unreachable`. Exit 1. A failure after rows were written still exits non-zero (the automation reference
  already warns that partial output is not success).
- Cancellation: SIGINT or SIGTERM sends `KILL QUERY WHERE query_id = '<id>' ASYNC` on a second connection, prints the
  `cancelled` envelope and exits 3. Without `--query-id` a UUID is generated and reported in `meta`.
- Telemetry already records flag names only, never SQL or values; no change.

## Tests

- Clap: `Cli::try_parse_from` next to the definition in `src/local/cli.rs`: `-q` conflicts with `--queries-file`,
  `--format` combines with `--json`, `--param` and `--setting` repeat and require `NAME=VALUE`, `--max-rows` parses
  as an integer, `NAME` defaults.
- Pure logic: inline `mod tests` for the encoder (a recorded `JSONCompactEachRowWithNamesAndTypes` body plus
  in-band progress rows → the exact event lines), batching limits, `--param` URL encoding.
- Local subprocess: new `tests/local_clickhouse_query_test.rs` spawning the real binary against a mock HTTP server
  registered as a project server: JSON lines on stdout, `query_failed` envelope and exit 1, `--format` passthrough
  bytes, SIGINT → a KILL request and exit 3, `--max-rows` truncation. Classifier entries for the new test and any
  new source file.

## Docs to update

`docs/guides/local-development.md` (querying a local server), `docs/reference/automation.md` (output table row,
the event-line contract, `query_failed` and `server_unreachable` in "Local error codes"), help text through the
`cli-help-text` skill (a CONTEXT line for the output contract and cancellation).

## Open questions

- Native protocol instead of HTTP, for parity with `local client`? HTTP gives in-band progress rows and simpler
  cancellation; recommend HTTP.
- Should `local client --json` route here instead of adding a command? It would change a documented contract
  ("native output stays native"); recommend the new command.
- Once this exists, D-03 can route local queries through chctl; the per-query process cost (10–40 ms) is the trade-off.
