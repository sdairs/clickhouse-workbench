# CHG-04 — Connection info for any target as JSON

| Area | Needed by | Fallback in the app |
| --- | --- | --- |
| `local clickhouse`, `local postgres`, `cloud service`, `cloud postgres`, `remote` (CHG-03) | WB-024 (connection resolution), WB-042/WB-045 (terminal env for agents), WB-012/WB-017 inspectors | Parse `local clickhouse list --json`, `local postgres list --json`, `cloud service get --json`; build the rest in `wb-chctl` |

## Problem

The only way to get "host, port, user, TLS, database" for a target is to parse a list or get command whose shape differs
per kind (`http_port`/`tcp_port` on local servers, an `endpoints[]` array on Cloud services, a container port on
Postgres) or to run `dotenv`, which writes a file. Every consumer re-derives the same thing, and the `.env` variable
names chctl chooses are not available without touching disk.

## Proposal

One subcommand per target kind, one JSON shape:

```
clickhousectl local clickhouse connection [NAME] [--show-password] [--json]
clickhousectl local postgres connection [NAME] [--version <MAJOR>] [--show-password] [--json]
clickhousectl cloud service connection <SERVICE_ID> [--json]
clickhousectl cloud postgres connection <ID> [--json]
clickhousectl remote connection <NAME> [--show-password] [--json]
```

```json
{"target":{"kind":"local_clickhouse","name":"default","project":"/Users/me/acme"},
 "engine":"clickhouse","state":"running",
 "endpoints":[{"protocol":"http","host":"localhost","port":8123,"tls":false,"url":"http://localhost:8123"},
              {"protocol":"native","host":"localhost","port":9000,"tls":false}],
 "user":"default","database":"default",
 "password":{"source":"none","value":null},
 "env":[{"key":"CLICKHOUSE_HOST","value":"localhost"},{"key":"CLICKHOUSE_PORT","value":"8123"}]}
```

- `target.kind`: `local_clickhouse`, `local_postgres`, `cloud_service`, `cloud_postgres`, `remote`, with the ids each
  kind needs (`org_id` + `service_id` for Cloud). `state` uses CHG-05's vocabulary.
- `endpoints[].protocol`: `http`, `native`, `mysql`, `postgres`; `tls` explicit; `url` where one exists. Cloud services
  map the API's `endpoints[]` (`https` 8443, `nativesecure` 9440, `mysql`); Cloud Postgres the host and 5432 with
  `sslmode` in `options`.
- `password.source`: `none` (local ClickHouse `default` user), `local_metadata` (local Postgres, the password chctl
  generated), `keychain` or `env` (remotes, CHG-03), `not_retrievable` (Cloud: shown once at create/reset). `value` is
  `null` unless `--show-password` is passed and the source can supply it; the human view prints `********`.
- `env` is exactly what `dotenv` would write for that target (same builder, so the two never drift), with the password
  entry's value redacted unless `--show-password`. `dotenv` is refactored to render from this structure.
- Errors: existing codes (`server_not_found`, `server_not_running` is not an error here: a stopped server still has
  connection info and reports `state: "stopped"`), Cloud codes as today.

## Tests

- Clap: `try_parse_from` next to each new subcommand (`--show-password` absent on Cloud kinds, `NAME` defaults,
  `--version` on Postgres).
- Pure logic: inline tests building `ConnectionInfo` from server metadata, Postgres instance metadata, and service /
  Postgres API fixtures; a test that `dotenv` output equals `ConnectionInfo.env` for each kind; redaction without
  `--show-password`.
- Local subprocess: new `tests/local_connection_info_test.rs` for both local kinds (running and stopped, JSON shape,
  no password without the flag).
- Cloud subprocess + wiremock: cases in `tests/cli_request_shape_test.rs` asserting `cloud service connection` issues
  only the service GET and maps `endpoints[]`; same for `cloud postgres connection`.
- Classifier entries for the new test file and any new source module.

## Docs to update

`docs/reference/automation.md` (output row for `… connection --json`, the shared shape), `docs/guides/local-development.md`
and `docs/guides/cloud-service.md` (connecting an application), `docs/guides/managed-postgres.md`; help text through
the `cli-help-text` skill (CONTEXT: "Cloud passwords are not retrievable; `cloud service reset-password`").

## Open questions

- A `connection` verb per kind, or `dotenv --stdout --json`? `dotenv` is about files; recommend the new verb and
  keeping `dotenv` as the file writer.
- Should `connection` include a ready-made `clickhouse-client` / `psql` argv? Useful for agents, but argv with a
  password would leak in `ps`; recommend argv without the password plus the env var name to set.
- `state` depends on CHG-05; until it lands, emit `running: bool` as today and add `state` with CHG-05.
