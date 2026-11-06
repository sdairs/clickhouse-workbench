# WB-021 — Remote self-hosted targets: register, test, health

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-core, wb-app | M | WB-006, WB-024-b, WB-048 | WB-023, WB-051 |

## Summary

Lets a person register self-hosted ClickHouse servers (Kubernetes, on-prem, VMs) by host, ports, TLS and user,
with the password in the OS keychain, test the connection, and see them in the sidebar under "Remote · <group>"
with a live health status. Stored in `~/.clickhouse/workbench/remotes.toml` until clickhousectl can hold them
(CHG-03).

## Why

Vision item 1 and the Operator persona: prod is often self-hosted, and nothing shows it next to local test and
Cloud. chctl has no remote targets yet (D-08), so the app keeps a temporary registry.

## User stories

- As an Operator, I add `ch-shard-a` in group `k8s-onprem` at `ch-a.db.internal:8443` with our CA bundle, test it,
  and see "ClickHouse 24.12 · up 3 d".
- As an Operator, I see `ch-shard-b` turn red with "unreachable · 3m" and the TLS error, and press Retry after the
  VPN reconnects.

## Behaviour

- **Add / edit dialog** (`remotes.add` from a Remote section's "+", the Fleet empty state, or the palette; Edit
  from a row's menu):

| Field | Stored | Rules |
| --- | --- | --- |
| Name | `name` | required; unique within its group |
| Group | `group` | Combobox of existing groups or a new name; default `remote` |
| Host | `host` | hostname or IP; a pasted `https://h:8443/` is split into host, TLS and port |
| HTTP(S) port | `http_port` | 1–65535; default 8443 with TLS, 8123 without |
| Native port | `native_port` | optional; shown for reference (no native transport in the prototype) |
| TLS | `tls` | switch, default on |
| CA certificate | `ca_path` | optional; "Choose…" uses `tx.open_file` filtered to `pem`, `crt`; must be readable PEM |
| User | `user` | default `default` |
| Password | keychain only | masked; on edit, blank means "keep the saved one"; "No password" checkbox clears it |
| Environment | `env-tags.toml` (WB-022) | WB-022's picker; untagged by default |
| Default database | `database` | optional |

  Buttons: Test connection, Save, Cancel; in edit mode also Delete (confirm: "Removes it from Workbench and its
  saved password. The server is not touched."). Save writes `remotes.toml` and the keychain entry (WB-048,
  account `password/<TargetId::key()>` for `TargetId::Remote { id }`, never keyed by user name; the user stays in
  `remotes.toml`) and inserts the target; a successful test is not required.
- **Test connection**: builds an `HttpDirect` from the form (not yet saved) and runs
  `collect(&t, QueryRequest::internal("SELECT version(), uptime()", ..))` (WB-024: sessionless, read-only) with a
  5 s timeout. Success: "Connected · ClickHouse <version> · up <uptime> · <ms> ms". Failure classes come from WB-024's
  `QueryError` variant, never from message text: `Connect { hint }` → DNS lookup failed / connection refused / TLS
  handshake failed (adds "Is the CA certificate right?") per `ConnectHint`; `Timeout` → timed out; `Auth`, or
  `Server` with `code == 516` (AUTHENTICATION_FAILED) → authentication failed; any other `Server` → "<code>:
  <message>". (WB-024's `ConnectHint` has no DNS or refused hint for remotes, so only `TlsUntrusted` gets its own
  class; every other `Connect` reads "Could not connect: <message>".)
- **Health probe**: `wb_core::remotes::ProbeScheduler` per registered remote (`watch` on add, `unwatch` on
  delete; WB-006's `Scheduler` has no remote cadence, backoff or in-flight cap), driving the same query over an
  `HttpDirect` built from the registry entry with its CA bundle (WB-024's `ConnectionResolver` reads inventory
  endpoints, which carry no CA path), every 30 s while the window is visible, 5 s timeout, at most 4 probes in
  flight; results go to `Scope::Remote(uuid)`. Success → `Running`, version,
  uptime, `last_seen`. Failure → backoff 30 → 60 → 120 → 240 → 300 s cap (after 1, 2, 3, 4, 5+ failures in a
  row), reset on success; Retry probes now.
  All remotes probe on window focus. Paused while hidden.

| Situation | `Status` | Row detail |
| --- | --- | --- |
| not probed yet | Unknown | — |
| last probe ok | Running | version shortened (`24.12`) |
| one failure after a success | Running (unchanged) | version + faint "retrying" |
| two consecutive failures, or never reached | Unreachable | `unreachable · <age since last_seen>` or `never reached` |
| authentication failed | Failed | `auth failed` |

- **Unreachable**: the row stays, red, with the age; the inspector shows the failure class and message, last seen
  time, last probe time, Retry and Edit. Nothing is removed automatically.
- **Sidebar**: one section per group, "Remote · k8s-onprem", rows ordered by name: status dot, name, env badge,
  detail per the table. No remotes at all: one row "Register a self-hosted server…" (key `remotes/empty`).
- **Inspector**: host, ports, TLS and CA path (abbreviated), user, password "saved in keychain" / "none", version,
  uptime, last seen, and the probe SQL. There is no chctl command to show; the inspector says "Stored by Workbench
  in ~/.clickhouse/workbench/remotes.toml (until clickhousectl supports remotes, CHG-03)".
- **File handling**: `remotes.toml` is read at start and re-read on window focus when its bytes changed (hand
  edits are allowed; as WB-022 does for `env-tags.toml`). Written atomically (temp file + rename) with mode 0600. Unknown keys are preserved. A parse
  error keeps the last good registry in memory and shows a toast with the line and column; the app never
  overwrites a file it could not parse.

## Data and commands

- No clickhousectl commands (CHG-03 is the gap). Data plane: WB-024's `HttpDirect`.
- `remotes.toml`:

```toml
version = 1

[[remote]]
id = "8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a10"   # uuid v4, the TargetId; never reused
name = "ch-shard-a"
group = "k8s-onprem"
host = "ch-a.db.internal"
http_port = 8443
native_port = 9440                            # optional
tls = true
ca_path = "/etc/ssl/onprem-ca.pem"            # optional
user = "default"
secret_ref = "password/remote:8d6c3a52-…"     # WB-048 keychain account; written by the app, never a secret
database = "analytics"                        # optional
added_at = "2026-11-06T12:00:00Z"
```

  No secrets and no env tag in this file (passwords: keychain; tags: `env-tags.toml`).
- Types (`wb-core/src/remotes.rs`):

```rust
pub struct RemoteTarget { pub id: Uuid, pub name: String, pub group: String, pub host: String,
                          pub http_port: u16, pub native_port: Option<u16>, pub tls: bool,
                          pub ca_path: Option<PathBuf>, pub user: String, pub secret_ref: Option<String>, pub database: Option<String>,
                          pub added_at: String /* RFC 3339 UTC; the workspace has no chrono */, extra: toml::Table }
pub struct RemoteRegistry { /* load, save, add, update, remove, groups(), by_id() */ }
pub fn parse_endpoint(input: &str) -> ParsedEndpoint;          // "https://h:8443/" → host, tls, port
pub enum HealthState { Unknown, Ok { version: String, uptime: Duration, at: SystemTime },
                       Failing { class: ProbeFailure, message: String, consecutive: u32, last_seen: Option<SystemTime>,
                                 version: Option<String> /* kept for the "retrying" row */ } }
pub struct ProbeScheduler { /* watch, unwatch, due(now), completed, retry, focused, set_visibility, next_wake */ }
pub fn status_for(h: &HealthState) -> Status;                  // the table above
pub fn next_probe_delay(h: &HealthState) -> Duration;          // 30 s, backoff to 300 s
```

## UI

- `SidebarSection` per group; `Dialog` with `Field`, `TextInput`, `Combobox` (group), `Switch` (TLS), `Button`
  "Choose…" (`tx.open_file`), `Checkbox`; a result line with `Spinner` while testing.
- Keys: `remotes/section/<group>`, `remotes/row/<target-key>`, `remotes/empty`, `remotes/inspector`, `remotes/retry`,
  `remotes/dialog`, `remotes/dialog/{name,group,host,http-port,native-port,tls,ca,ca-choose,user,password,
  no-password,env,database,test,test-result,save,delete}`.
- Actions: `remotes.add`, `remotes.edit`, `remotes.retry`, `remotes.delete`.
- Scenes: `remotes-empty`, `remotes-two-groups` (one ok, one unreachable), `remotes-dialog-new`,
  `remotes-test-ok`, `remotes-test-tls-error`, `remotes-auth-failed`.

## Acceptance criteria

- [ ] `remotes.toml` round-trips, preserves unknown keys, and is written with mode 0600 — unit tests in a temp dir.
- [ ] A malformed `remotes.toml` leaves the in-memory registry unchanged and is not overwritten — unit test.
- [ ] `parse_endpoint` handles `h`, `h:8123`, `https://h`, `https://h:8443/`, `http://[::1]:8123` — unit tests.
- [ ] `status_for` and `next_probe_delay` implement the table and backoff — unit tests.
- [ ] Saving a remote stores the password only in the (fake) keychain; `remotes.toml` contains no password — unit
      test reading the file.
- [ ] Test connection with WB-024's `FakeClickHouse` returning `24.12.3.47`, `273000` shows "Connected · ClickHouse
      24.12.3.47 · up 3 d 3 h" on `remotes/dialog/test-result` — `rune::Runtime` test.
- [ ] A fake TLS failure (a connector returning `Connect { hint: TlsUntrusted }`: `FakeClickHouse` speaks plain
      HTTP) shows the TLS class and the CA hint; a fake exception 516 shows "authentication failed" —
      `rune::Runtime` tests.
- [ ] Scene `remotes-two-groups`: "Remote · k8s-onprem" with `ch-shard-a` green and `ch-shard-b` red
      "unreachable · 3m" — `--tree` assertion on `remotes/row/<key>`.
- [ ] Probes pause while hidden and at most 4 run at once — unit test on the scheduler with a fake clock.
- [ ] Deleting a remote removes its file entry, keychain entry and env tag — unit test.
- [ ] Scenes reviewed — `--snap`.

## Out of scope

- A native-protocol transport (ports are stored only). mTLS client certificates. SSH tunnels. Discovery of
  cluster replicas (`system.clusters`, later with the infra map, WB-036). Moving the registry into chctl (CHG-03).

## Files

- `workbench/crates/wb-core/src/remotes.rs` and `remotes/health.rs` (new, split for the 800-line rule) and tests.
- `workbench/crates/wb-app/src/features/remotes/` (new): `mod.rs`, `sidebar.rs`, `dialog.rs`, `form.rs`, `probe.rs`,
  `inspector.rs`, `scenes.rs`, `tests.rs`.
- `workbench/fixtures/remotes/remotes.toml`, `remotes-bad.toml`, `http-version-uptime.json` (new; hosts under
  `example.invalid`).
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`.

## Notes

- Uses `HttpDirect` from WB-024-b. If the transport's connection type cannot take an unsaved form, add a
  constructor there in one line rather than duplicating HTTP code here.
- CHG-03 will move remote targets into clickhousectl. The fields above are chosen to map one-to-one (name, group,
  host, ports, TLS, CA, user, secret reference), so migration is a copy plus a keychain re-key.
- TLS verification is always on; there is no "skip verify" option. WB-024's `HttpDirect` must accept a CA bundle
  path for remotes; check it does, and add it there if not.
- WB-024's resolver reads "registry user + keychain" for remotes: it reads this issue's `RemoteRegistry`.
- Fixture and scene hosts must not be real hostnames.

## Log


- 2026-11-06 — merged. Landed: `features/remotes/` — self-hosted remote servers using CHG-03's fallback
  (`remotes.toml` under WB_HOME; passwords only in WB-048's SecretStore, never in the file or argv). Add/Edit
  dialog with Test connection (FakeClickHouse in tests), Remote sidebar section in WB-012/017 row style with env
  badges, retry and delete. Verifier round 1 asked for the row context menu (`remotes/menu`: Edit, Retry, Delete
  with disabled reasons; Runtime test right-clicks a row and opens Edit) and a TLS label in the dialog's field-label
  style; both done, passed round 2.
