# CHG-03 — Remote self-hosted targets in chctl

| Area | Needed by | Fallback in the app |
| --- | --- | --- |
| New top-level `remote` command group (beside `local` and `cloud`) | WB-021, WB-023, WB-036 (D-08) | `~/.clickhouse/workbench/remotes.toml` + OS keychain, app-only |

## Problem

clickhousectl knows local servers and Cloud services, but not the self-hosted ClickHouse a team runs on Kubernetes,
VMs or bare metal. `local client --host` connects once, with nothing remembered. An agent and the workbench therefore
can't share one inventory: the app keeps its own `remotes.toml`, which agents never see.

## Proposal

```
clickhousectl remote add <NAME> --host <HOST> [--port <PORT>] [--http-port <PORT>] [--secure]
                         [--user <USER>] [--password-stdin | --password-env <VAR> | --keychain]
                         [--database <DB>] [--cluster <CLUSTER>] [--group <GROUP>] [--json]
clickhousectl remote list [--group <GROUP>] [--json]
clickhousectl remote get <NAME> [--json]
clickhousectl remote update <NAME> [the add flags] [--json]
clickhousectl remote remove <NAME> [--json]
clickhousectl remote test <NAME> [--json]                  # SELECT version(), uptime(), currentUser()
clickhousectl remote client <NAME> [-- <ARGS>...]           # clickhouse-client, as `local client --host`
clickhousectl remote query <NAME> (-q <SQL> | --queries-file <PATH>) [CHG-01's flags]
clickhousectl remote dotenv <NAME> [--local] [--json]
```

- Names follow local server naming rules (`invalid_server_name` for separators and `..`). `--port` is the native port
  (default 9000, or 9440 with `--secure`); `--http-port` defaults to 8123 / 8443.
- Registry: `~/.clickhouse/remotes.json`, global like `tokens.json` (a person's machines, not a project's), written
  atomically, mode `0600`. **No secret is ever stored in it.** A secret is a reference:

```json
{"remotes":[{"name":"ch-shard-a","group":"k8s-onprem","host":"ch-a.internal.example","native_port":9440,
  "http_port":8443,"secure":true,"user":"default","database":"default","cluster":"prod",
  "secret":{"kind":"keychain","service":"clickhousectl","account":"remote:ch-shard-a"},
  "created_at":"2026-11-06T12:00:00Z","updated_at":"2026-11-06T12:00:00Z"}]}
```

  `secret.kind` is `keychain` (OS keychain via the `keyring` crate, written by `--keychain` or `--password-stdin`),
  `env` (`{"kind":"env","var":"CH_SHARD_A_PASSWORD"}`, read at use time) or `none`. Passwords never go in argv: there is
  no `--password <VALUE>` flag.
- `list`/`get` JSON prints the registry entries as stored (secret references, never values). `test` JSON:
  `{"name","reachable","version","uptime_seconds","user","latency_ms"}`; a failure uses the envelope with new codes
  `remote_unreachable`, `remote_auth_failed`, `remote_tls_failed`; registry errors `remote_not_found`, `remote_exists`,
  `secret_unavailable` (keychain locked or env var unset).
- `remote query` follows CHG-01's event-line contract exactly, so one parser serves local and remote.
- The workbench switches WB-021 to these commands and imports `remotes.toml` once with `remote add`, keeping keychain
  entries in place: the imported `secret` reference names the app's existing entry (`"service":
  "com.clickhouse.workbench", "account": "password/remote:<uuid>"`, WB-048's `password/<TargetId key>` form), so
  nobody re-enters a password. `remote add` therefore accepts an explicit keychain service and account (for example
  `--keychain-ref SERVICE/ACCOUNT`) besides its own default naming.

## Tests

- Clap: `try_parse_from` in the new `src/remote/cli.rs`: `--password-stdin`, `--password-env` and `--keychain` are
  mutually exclusive; port defaults switch with `--secure`; `--group` on `list`; `NAME` required; trailing args after
  `--` on `client`.
- Pure logic: registry load/save/merge with a temp dir, name validation, atomic replace, secret resolution order, and a
  test that serializing a registry with a resolved password present in memory still writes only the reference.
- Local subprocess: new `tests/remote_registry_test.rs` (temp `HOME`): add/list/get/update/remove round trip and JSON
  shapes; `remote_exists` and `remote_not_found` envelopes; the file contains no password after `--password-stdin`
  (keychain mocked through `keyring`'s mock backend). New `tests/remote_query_test.rs` against a mock HTTP server for
  `test` and `query`. Classifier entries for every new file.
- Telemetry: the new command paths are recorded by name; `NAME` as a positional slot, never its value.

## Docs to update

New `docs/guides/remote-servers.md` linked from `docs/README.md`; root `README.md` capability list (self-hosted
ClickHouse joins local and Cloud); `docs/reference/automation.md` output rows and the new error codes; AGENTS.md
"Workspace" note that `~/.clickhouse/remotes.json` is global user data like `tokens.json`; help text through the
`cli-help-text` skill (parent `remote` gets the CONTEXT block: secrets by reference, typical flow
`remote add` → `remote test` → `remote query`).

## Open questions

- Global or project-scoped? A team may want a checked-in `.clickhouse/remotes.json` (no secrets) for its shared
  clusters. Recommend global now, with a project file merged over it later.
- Cluster discovery: should `remote add --cluster` import every host in `system.clusters` as a separate remote, or keep
  one entry per cluster endpoint? Recommend one entry; the workbench expands clusters itself.
- `keyring` is a new dependency: check it against `cargo audit`, the MSRV in all three manifests, and Linux secret
  service availability in CI (mock backend in tests).
