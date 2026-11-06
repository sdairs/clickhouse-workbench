# WB-037 — Connections: who connects to a service

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M3 | wb-core, wb-app | M | WB-017, WB-022, WB-024-b | WB-051 |

## Summary

The Connections tab of a ClickHouse target (Service page tab and its own tab kind): a **Live** half from
`system.processes` with a confirmed kill, a **Last N hours** half that groups `system.query_log` by user, client,
interface and address with classified client names, and, for Cloud services, the ClickPipes and Query API
endpoints that point at the service. Any client group can be pinned as a named consumer, which WB-036 draws.

## Why

Vision item 7 and the Operator persona: "what connects to prod?" is asked before every risky change, and today it
means hand-written `query_log` SQL in a terminal.

## User stories

- As an operator, I open Connections on `prod-eu`, see Grafana, a Python service, two agents using clickhousectl and
  a ClickPipe, and pin the Python service as `orders-api`.
- As an agent supervisor, I see a long query an agent started, and kill it after confirming.
- As a builder, I see that my local server has no `query_log` and how to turn it on.

## Behaviour

**Live** (refresh every 2 s while visible over `HttpDirect`; every 10 s over `ChctlQueryApi`; paused when hidden).
Rows: user, client (classified), interface, address, elapsed, memory, query (first line,
mono, expandable), replica (Cloud, in the interface column's place so the identity columns fit beside the
inspector at 1280 px). Selecting a row expands it in the inspector: the full query, query id, replica and read
rows/bytes (kept out of the table so the query's first line stays readable at 1280 px). The app's own queries start with the comment `/* chwb:connections */` (WB-024's
`tag`, on every transport) and, where the transport takes settings (`Caps.settings`; `ChctlQueryApi` does not until
CHG-07's `--setting`), also carry `log_comment = 'chwb:connections'`; both are hidden unless
"Show workbench queries" is on.

**Kill**: a row's ✕ opens a `Dialog` with user, elapsed, replica and the first 300 characters of the query. On
`prod` targets the confirm field requires the target's name (D-12, policy from WB-022/WB-049). Confirm runs the
kill statement below, then refreshes; the row shows "cancelling" until it leaves `system.processes` or 10 s pass
("still running — the server may be unable to cancel it"). Kill is disabled with a tooltip when the transport is
`ChctlQueryApi` on OAuth credentials (read-only), and for queries of other users without the `KILL QUERY` grant
(the server's error is shown, not predicted).

**Last N hours** (window 1 h / 6 h / 24 h / 7 d, default 24 h; runs on open, on window change and on ⟳, not on a
timer): the aggregation below, one row per (user, client_name, http_user_agent, interface, address,
client_hostname), classified and then merged by (user, class, product, address) for display, with the raw
variants listed in the inspector. Columns: client, user, interface, address, queries, errors, read bytes, last
seen; written rows and tables (first 5) are in the inspector, so the identity columns stay readable beside it at
1280 px. Sorted by last seen; a search field filters. If `system.query_log` does not exist,
the half shows "query_log is off on this server" with the `<query_log>` config snippet and, for a local server,
"Add it with a custom config: `clickhousectl local clickhouse configs`". Errors use the envelope (`message`,
expandable `details`).

**Client classification** (pure, in `features/connections/classify.rs`): rules are data
(`features/connections/clients.toml`, `include_str!`), applied in order, first match wins. Each rule names a field
(`http_user_agent`, `client_name`, `interface`, `user`), an operator (`prefix`, `contains`, `token`, `equals`), a
class (`Agent`, `Cli`, `Workbench`, `Driver`, `Bi`, `Ide`, `Script`, `Browser`, `Cloud`, `Wire`, `Unknown`) and a product
label. `token` matches a `name/version` token anywhere in the string, so `superset/4.0 clickhouse-connect/0.8.1
(lv:py/3.11; …)` is classified by its first BI token before its driver token.

| Order | Match | Class · product |
| --- | --- | --- |
| 1 | `log_comment` starts `chwb:` or query starts `/* chwb:` | Workbench (hidden by default) |
| 2 | UA prefix `clickhousectl/` with `(agent=<id>)` | Agent · `<id>` via clickhousectl |
| 3 | UA prefix `clickhousectl/` | Cli · clickhousectl |
| 4 | UA/client_name token `grafana`, `grafana-clickhouse-datasource` | Bi · Grafana |
| 5 | token `metabase`, `superset`, `tableau`, `looker`, `redash`, `hex` | Bi · that product |
| 6 | token `DBeaver`, `DataGrip`, `JetBrains` | Ide · that product |
| 7 | UA prefix `clickhouse-connect/` | Driver · Python (clickhouse-connect) |
| 8 | client_name contains `python-driver` | Driver · Python (clickhouse-driver) |
| 9 | client_name or UA token `clickhouse-go` | Driver · Go |
| 10 | UA contains `ClickHouse-JdbcDriver`, `clickhouse-java`, `ClickHouse-JavaClient` | Driver · Java/JDBC |
| 11 | UA prefix `clickhouse-js/` | Driver · Node.js |
| 12 | UA prefix `clickhouse-rs/` | Driver · Rust |
| 13 | client_name prefix `ClickHouse` and interface 1 | Cli · clickhouse-client |
| 14 | interface 6 | Cli · clickhouse-local |
| 15 | user prefix `sql-console:` | Cloud · SQL console |
| 16 | UA prefix `Mozilla/` | Browser (Play UI or a web app) |
| 17 | UA prefix `curl/`, `Wget/`, `python-requests/`, `python-httpx/`, `Go-http-client/`, `okhttp/`, `axios/` | Script · that library |
| 18 | interface 4 / 5 | Wire · MySQL / PostgreSQL protocol (+ client_name) |
| 19 | anything else | Unknown · raw `client_name` or UA (first 60 chars) |

Interfaces: 1 TCP, 2 HTTP, 3 gRPC, 4 MySQL, 5 PostgreSQL, 6 Local, 7 TCP interserver, other values "other (n)".
Addresses: `::ffff:a.b.c.d` shows as `a.b.c.d`, loopback as "this machine", with `client_hostname` when non-empty.

**Cloud side** (Cloud ClickHouse targets only, via `ChctlRunner`, 60 s cache): ClickPipes into this service
(name, source kind, destination `database.table`, state) and Query API endpoints (service endpoint config: roles,
open API key ids, allowed origins; saved endpoints: name, database, roles, allowed origins, URL, owner type). A chctl
failure (exit 4, permission) shows a chip on that section only.

**Cloud transport.** A Cloud service with no stored password queries through `ChctlQueryApi` (`clickhousectl cloud
service query`), one subprocess per statement, so Live slows to 10 s and progress is elapsed-only. An idle service is
not queried (a query wakes it): the tab shows "prod-eu is idle — Wake to see connections" with WB-019's wake action.

**Pin as consumer**: on a group row, "Pin as consumer…" asks for a name (default: product) and saves a matcher
(target, user, class, product, optional address) in `ConsumerStore`. Pinned consumers list first with last seen and
queries in the window, and a pin icon; unpin from the inspector. WB-036 reads the store.

## Data and commands

Live (`{cluster_prefix}` is empty locally and on remotes; on Cloud the table is
`clusterAllReplicas('default', system.processes)` and `hostName() AS replica` is added):

```sql
SELECT query_id, user, client_name, http_user_agent, interface, toString(address) AS address, client_hostname,
       elapsed, read_rows, read_bytes, memory_usage, query_kind, substring(query, 1, 4000) AS query,
       is_cancelled, current_database, Settings['log_comment'] AS log_comment
FROM system.processes
WHERE is_initial_query
ORDER BY elapsed DESC
LIMIT 500
```

Kill, the same statement WB-024 uses for cancel: `KILL QUERY WHERE query_id = {qid:String} ASYNC`; on Cloud
`KILL QUERY ON CLUSTER default WHERE query_id = {qid:String} ASYNC`. Over `ChctlQueryApi` (no params) the id is
inlined with `wb_query::lex::quote_string`. Runs with `readonly = false` (kill is not a read)
through the same transport, only after the confirm.

Last N hours (`{h}` is the window in hours, an integer the app formats; Cloud reads
`clusterAllReplicas('default', system.query_log)`):

```sql
SELECT user, client_name, http_user_agent, interface, toString(initial_address) AS address, client_hostname,
       count() AS queries,
       countIf(type IN ('ExceptionBeforeStart', 'ExceptionWhileProcessing')) AS errors,
       sum(read_bytes) AS read_bytes, sum(written_rows) AS written_rows, sum(query_duration_ms) AS total_duration_ms,
       min(event_time) AS first_seen, max(event_time) AS last_seen,
       groupUniqArray(8)(query_kind) AS query_kinds,
       groupUniqArrayArray(20)(tables) AS tables
FROM system.query_log
WHERE event_date >= toDate(now() - toIntervalHour({h})) AND event_time >= now() - toIntervalHour({h})
  AND type != 'QueryStart' AND is_initial_query
  AND NOT startsWith(log_comment, 'chwb:') AND NOT startsWith(query, '/* chwb:')
GROUP BY user, client_name, http_user_agent, interface, address, client_hostname
ORDER BY last_seen DESC, queries DESC
LIMIT 2000
```

(Checked for syntax on 26.9 against a table with `query_log`'s column types.) Probe first:
`SELECT count() FROM system.tables WHERE database = 'system' AND name = 'query_log'`.

chctl (checked against 0.5.0 help; all read-only):
`cloud clickpipe list <SERVICE_ID> --org-id <ORG> --json` (bare array; `name`, `state`, `source.<kind>`,
`destination.database/table`), `cloud service query-endpoint get <SERVICE_ID> --org-id <ORG> --json`
(`id`, `roles`, `openApiKeys`, `allowedOrigins` — a comma-separated string), `cloud query-api-endpoint list <SERVICE_ID> --org-id <ORG> --json`
(`{items[], pagination}` in 0.5.0, items with `id`, `name`, `database`, `roles`, `allowedOrigins`, `url`, `ownerType`).

```rust
// wb-core/src/consumers.rs — persisted as ~/.clickhouse/workbench/consumers.toml
pub struct ConsumerPin { pub id: Uuid, pub target: TargetId, pub name: String, pub user: Option<String>,
                         pub class: String, pub product: String, pub address: Option<String> }
pub struct ConsumerStore { /* load, save, add, remove, matching(&TargetId, &ClientGroup) -> Option<&ConsumerPin> */ }
// wb-app/src/features/connections/classify.rs
pub struct ClientClass { pub class: ClientKind, pub product: String, pub version: Option<String>, pub agent: Option<String> }
pub fn classify(row: &ClientRow, rules: &[Rule]) -> ClientClass;
```

## UI

```
 Connections · prod-eu        Live ● 2s                                   [Show workbench queries ☐]
 user     client                    iface  address      elapsed  mem     query
 default  ◆ claude via clickhousectl HTTP   10.0.4.17    12.4 s   410 MiB SELECT … FROM events …   ✕
 ─────────────────────────────────────────────────────────────────────────────────────────────────────────────
 Last [24 h ▾]   ⟳                                                                 [Search clients]
 client                user          iface  address        queries  errors  read     last seen
 📌 orders-api (Python) svc_orders    HTTP   10.0.8.3        48 210       3  88 GiB   12:04:51
 Grafana               grafana_ro    HTTP   10.0.9.12        9 877       0  1.1 TiB  12:04:40
 ─────────────────────────────────────────────────────────────────────────────────────────────────────────────
 ClickPipes → this service: kafka-events (Kafka → raw.events_in) ● Running · s3-logs (Object storage) ● Running
 Query API endpoints: 2 saved endpoints · service endpoint: roles sql_console_read_only, 1 key
```

Components: `rune_kit` `Table` (both halves), `Dialog` + `TextInput` (kill confirm, pin name), `Select` (window),
`Badge`, `Switch`, `Toast`. Element keys: `connections/live`, `connections/live/row/<query_id>`,
`connections/live/kill/<query_id>`, the kill confirm (WB-022's shared `env_tags/confirm` dialog), `connections/history`,
`connections/history/row/<group key>`, `connections/window`, `connections/pin/<group key>`, `connections/pipes`,
`connections/endpoints`. Scenes: `connections-local`, `connections-cloud`, `connections-no-query-log`,
`connections-kill-confirm`, `connections-kill-prod`, `connections-idle`, `connections-error`.

## Acceptance criteria

- [ ] `classify` maps every row of `fixtures/connections/clients.json` (one row per rule, plus 10 real-shaped
      strings) to its expected class and product; unit test.
- [ ] The SQL builders produce the statements above for local and Cloud (exact string compare) and quote a
      query id containing `'` safely; unit tests.
- [ ] Confirming a kill sends exactly one `KILL QUERY … ASYNC` through the transport; Cancel sends none; on a `prod`
      target Confirm stays disabled until the name is typed; `rune::Runtime` test over `FakeClickHouse` (WB-024), which records requests.
- [ ] Kill is disabled for an OAuth-only Cloud target; `--tree` assertion on `connections-cloud`.
- [ ] Missing `query_log` renders the explanation, not an error; `--tree` assertion on `connections-no-query-log`.
- [ ] Pinning a group writes `consumers.toml` and the group then lists first with a pin; reloading the store
      restores it; unit test + `rune::Runtime` test.
- [ ] An idle Cloud target issues no queries; unit test over `FakeChctl` (no `cloud service query` call recorded).
- [ ] Live refresh stops while the tab is hidden; `rune::Runtime` test counting `FakeClickHouse` requests over 10 virtual seconds.
- [ ] All scenes reviewed as `--snap` PNGs against the Connections wireframe in 02-ux.md.

## Out of scope

Network-level connections (sockets, `system.metrics` TCP/HTTP connection counts), per-user grants and quotas,
alerting, and the map rendering of consumers (WB-036).

## Files

`workbench/crates/wb-app/src/features/connections/` (`mod.rs`, `sql.rs`, `classify.rs`, `clients.toml`, `view.rs`,
`kill.rs`, `cloud.rs`, `scenes.rs`, plus `rows.rs`, `pin.rs`, `fetch.rs`, `panels.rs`, `history_view.rs`, `tests.rs`), `workbench/crates/wb-core/src/consumers.rs`
(and `FileKind::Consumers` in `persist/paths.rs`), `workbench/fixtures/connections/`, chctl fixtures
`cloud-service-query-endpoint-get.json`, `cloud-query-api-endpoint-list.json` (`cloud-clickpipe-list.json` already
existed from WB-034), `wb-chctl/src/models/query_endpoints.rs`, scenario `fixtures/scenarios/connections-cloud.toml`.
Registration points: `features/mod.rs`, `state.rs`, `actions.rs` (`connections.open`), `scenes.rs`,
`cloud_services/page.rs` (`PAGE_TABS`), `wb-chctl/src/models/mod.rs`, `wb-core/src/lib.rs`.

## Notes

- Beyond its listed dependencies it uses WB-049's prod policy, the wake action (WB-019) and persistence (WB-007),
  all earlier waves, so none blocks. Built before WB-019 and WB-049: the prod check is WB-022's `SafetyPolicy::is_prod`,
  and the idle state's Wake button appears only once an action `cloud_lifecycle.wake` is registered.
- `ConsumerStore` lives in wb-core so WB-036 can read it without importing a wb-app feature; it persists to
  `consumers.toml` (01-architecture's persistence table).
- Verify on the live checklist: the exact `client_name` clickhouse-client sends, what ClickPipes and the Cloud SQL
  console look like in `query_log` (add rules from captured rows), and whether `KILL QUERY ON CLUSTER 'default'`
  is accepted on Cloud; if not, a plain `KILL QUERY` only reaches the replica the request lands on, and the dialog
  must say so.
- `user` values on Cloud can be e-mail-shaped (`sql-console:…`); never send them through the context bridge.

## Log


- 2026-11-06 — merged. Landed: `features/connections/` — the Connections view for a target using CHG-07's
  fallback: live `system.processes` and Last N hours `system.query_log` aggregation through the query resolver
  with `/* chwb:<kind> */` tags, inspector, and a confirmed KILL QUERY through WB-022 (typed name on prod), all on
  FakeClickHouse/FakeChctl. Verifier rounds: identity and query columns widened so client, user, address and the
  query read at 1280×800; Last N hours re-runs on open and on target change (Runtime test asserts a second
  `query_log` request); history half split out to `history_view.rs` to keep files under the size limit. Passed
  after round 3.
  Merge-time fix (orchestrator): rebased over WB-020 — `PAGE_TABS` keeps both new tabs (Postgres page, then
  Connections) and `wb-chctl` models keep both `query_endpoints` and `saved_query`.
