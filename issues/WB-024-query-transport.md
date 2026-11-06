# WB-024 — Query transports, connection resolution, streaming decoder

| Part | Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- | --- |
| WB-024-a — query core | M2 | wb-query | M | WB-001 | WB-024-b, WB-025, WB-026, WB-051 |
| WB-024-b — `HttpDirect`, resolver, sessions, `FakeClickHouse` | M2 | wb-query | M | WB-024-a, WB-006, WB-048 | WB-021, WB-027, WB-029, WB-031, WB-032, WB-035, WB-037, WB-039, WB-046, WB-051, WB-052 |
| WB-024-c — `ChctlQueryApi`, `QueryError::Chctl`, `ResolveError` | M2 | wb-query | S | WB-024-a, WB-004, WB-005, WB-006 | WB-025, WB-051 |

## Summary

The engine under every query in the app: a `QueryTransport` trait with two implementations (`HttpDirect` over
ClickHouse's HTTP interface, `ChctlQueryApi` over `clickhousectl cloud service query`), resolution of a
`TargetId` to one of them, a streaming decoder into a column-typed `ResultSet`, a ClickHouse-aware statement
splitter and lexer, per-tab HTTP sessions, error mapping (including exceptions that arrive mid-stream), and
`FakeClickHouse`, a local HTTP server that replays recorded responses so nothing downstream needs a real server.
No UI. This is the long pole of M2, so it is built in three parts, one branch each, matching the README rows:
**WB-024-a** (Part A below), **WB-024-b** (Part B) and **WB-024-c** (Part C).

## Why

The Builder and Analyst personas ([00-vision.md](../design/00-vision.md), item 3) need streaming results,
progress, cancel and per-query settings, which a chctl subprocess per query cannot give ([D-03](../design/04-decisions.md)).
Every M2 screen reads `ResultSet`, `QueryError` and `Statement`; getting them right once keeps ten issues honest.

## User stories

- As a Builder, I run a query against my local server and rows stream in before the query finishes.
- As an Analyst on a Cloud service without a password, my query still runs (via the Query API) and the app
  tells me it cannot show progress or guarantee cancel.
- As any user, a syntax error tells me the exact position, and an error after 40 000 rows keeps those rows and
  says where it failed.

## Behaviour

### Part A (WB-024-a) — pure core (no IO)

Part A also owns the `transport` module's types (`QueryTransport`, `QueryRequest`, `QueryStream`, `QueryEvent`,
`Caps`, `collect`), because Part C and WB-025/026 build on Part A alone, and a `ScriptedTransport` (feature `fake`)
that replays a list of `QueryEvent`s with virtual delays, so UI issues can test before `FakeClickHouse` (Part B)
lands. Part A also declares `Route` and `Resolved` (in `transport`; Part B's `conn` re-exports them). Two
declarations need types that do not exist when Part A is built (it depends on WB-001 alone), so they land with
Part C (wave 3, after WB-004 and WB-006 have merged and before WB-025): the `QueryError::Chctl(wb_chctl::ChctlError)`
variant and `ResolveError` (`NotReady(Status)`, `Unsupported`), so WB-025 can render those states against
`ScriptedTransport`; Part B implements `ConnectionResolver`.

**App marker.** Every query the app generates itself (`QueryRequest::internal`, and requests with `tag` set) starts
with `/* chwb:<kind> */ ` (`<kind>` from `tag`, e.g. `schema`, `connections`, `compare`; `internal` when unset), on
every transport, so Connections (WB-037) and Activity (WB-046) can tell them apart even where no `log_comment` or
`query_id` reaches the server. User SQL from the editor is sent byte-identical (no marker). Error positions in a
marked query are shifted back by the marker's length before they reach the caller.

**Type parser.** `parse_type(&str) -> ChType` for every type name ClickHouse prints in the second header line:
`Nullable(T)`, `LowCardinality(T)`, `Bool`, `(U)Int8…256`, `Float32/64`, `BFloat16`, `Decimal(P, S)` (and
`Decimal32/64/128/256(S)`), `String`, `FixedString(N)`, `Date`, `Date32`, `DateTime[('tz')]`,
`DateTime64(p[, 'tz'])`, `Time`, `Time64(p)`, `UUID`, `IPv4`, `IPv6`, `Enum8/16('a' = 1, …)` (quoted names with
`\'` escapes), `Array(T)`, `Map(K, V)`, `Tuple(T…)` and named `Tuple(a T, …)`, `Nested(…)`, `JSON[(…)]`,
`Object('json')`, `Dynamic[(…)]`, `Variant(T…)`, `Interval*`, `Nothing`, `SimpleAggregateFunction(f, T)` (→ T),
`AggregateFunction(…)`, geo aliases (`Point`, `Ring`, `Polygon`, …). Anything else → `ChType::Other(String)`,
never an error. Type names arrive JSON-escaped (`DateTime64(3, 'Europe\/Berlin')`); unescape first.

**Decoder.** `RowDecoder` takes byte chunks in arbitrary splits and emits `Chunk`s (≤ 4096 rows, columnar).
It has no clock: the transport calls `flush()` after a network read when ≥ 50 ms have passed since the last
emitted chunk, so the first rows of a slow query reach the grid at once and fast streams still batch.
Wire format `JSONCompactEachRowWithNamesAndTypes`: line 1 names, line 2 types, then one JSON array per row.
Wire format `JSONCompactEachRowWithProgress` (servers ≥ 25.1, see Caps): one object per line, `{"meta":[{name,
type}]}`, `{"row":[…]}`, `{"progress":{…}}`, `{"totals":…}`, `{"exception":"…"}`; unknown keys ignored.
Each row is parsed as `Vec<&serde_json::value::RawValue>` and each cell converted by its column's `ChType`, so
no number ever passes through `f64` unless the column is a float:

| Column type | Storage in `Chunk` | Wire forms accepted |
| --- | --- | --- |
| `Bool` | bitset | `true`/`false` |
| `(U)Int8…64` | `Vec<i64>` / `Vec<u64>` | number or quoted number (`output_format_json_quote_64bit_integers` changed default 1→0 between 24.10 and 25.12; accept both) |
| `(U)Int128/256` | string arena + sign/length sort key | number or string; kept exact |
| `Float32/64`, `BFloat16` | `Vec<f64>` | number, `"nan"`, `"inf"`, `"-inf"` (the app sets `output_format_json_quote_denormals=1` so NaN is not `null`) |
| `Decimal(P,S)` | `i128` mantissa + scale (P ≤ 38); string arena for Decimal256 | number or string, exact |
| `String`, `FixedString(N)` | string arena (one `String` + `u32` offsets) | JSON string (`\u0000` padding kept) |
| `Date`, `Date32`, `DateTime*`, `Time*` | string arena (server text, already in the column's timezone) + `i64` sort key | string |
| `UUID`, `IPv4`, `IPv6` | string arena + numeric sort key (`u32` / `u128`) | string |
| `Enum8/16` | `u16` index into the type's names | string name |
| `LowCardinality(T)` | as T, strings interned per chunk | as T |
| `Nullable(T)` | T + null bitset | `null` |
| `Array`, `Map`, `Tuple`, `Nested`, `JSON`, `Object`, `Dynamic`, `Variant`, `AggregateFunction`, `Other` | raw JSON text arena | any JSON (named tuples arrive as objects) |

A row with the wrong arity, invalid JSON, or a cell that does not fit its type is `QueryError::Decode { line }`
unless the remaining bytes parse as an exception (below). A decoder that has seen `max_rows` rows emits
`QueryEvent::Capped` and stops accepting rows (the transport then cancels the query).

**Exception parser.** `parse_exception(text) -> Option<ServerError>` reads ClickHouse's text form
`Code: 62. DB::Exception: <message>. (SYNTAX_ERROR) (version 26.9.1.1312 (official build))`: code, upper-case
name (the last `(NAME)` before `(version`), message, and position. Positions appear as
`failed at position 13 (é) (line 2, col 3)` or `failed at position 21 ('2')`; ClickHouse counts **1-based
bytes** of the query it received (checked on 24.10 and 26.9 with a multi-byte character), so
`ErrorPosition.byte = n - 1` and line/col are kept as given. Mid-stream, after HTTP 200 has been sent, an
exception reaches the client inside the body in one of four framings, all handled by `RowDecoder` (and by
`error::parse_exception_body`, for pre-body error bodies, which use the same framings):
1. **Plain**: the text above appended after the last flushed row (possibly mid-line), then the connection ends
   (24.10 with `http_write_exception_in_output_format=0`).
2. **Tagged**: when the response carries `X-ClickHouse-Exception-Tag: <tag>`, the body ends with
   `\r\n__exception__\r\n<tag>\r\n<message>\n<len> <tag>\r\n__exception__\r\n` (26.9's default, in both
   formats; captured).
3. **In-band**: `{"exception":"Code: …"}` in the `…WithProgress` format (with
   `http_write_exception_in_output_format=1`).
4. **In-format row**: `["Code: …"]`, a one-string row, in `JSONCompactEachRowWithNamesAndTypes` when
   `http_write_exception_in_output_format=1` (24.10's default; also its pre-body errors, after `[]\n[]\n`
   header lines). In a one-`String`-column result it is only an exception when it is the last line.
Rows already decoded are kept; the error is `ServerError { during: Phase::AfterRows(n), .. }`.

**Statement splitter and lexer.** `lex::tokens(sql)` is a linear, allocation-free ClickHouse lexer shared with
highlighting (WB-025) and completion (WB-030): `'…'` strings with `\'` and `''` escapes, `"…"` and `` `…` ``
quoted identifiers with backslash escapes, `--` and `#` line comments (both accepted by ClickHouse; checked),
**nested** `/* /* */ */` block comments (checked), heredocs `$$…$$` and `$tag$…$tag$` (checked), `{name:Type}`
query parameters, numbers incl. `1e-3`, `0x1F`, `inf`/`nan`. An unterminated string/comment runs to the end of
input (token `Error`) and never panics. `split(sql)` cuts at top-level `;` only. `INSERT … FORMAT <name>` with
inline data owns the rest of the buffer as its data, exactly as `clickhouse-client --multiquery` does (checked:
a later `; SELECT` becomes data), and is marked `inline_data`. Each `Statement` carries its trimmed byte range
(leading comments excluded, trailing `;` excluded), its `StatementKind` (first keyword, looking through
leading `(` and `WITH … SELECT`), and an explicit trailing `FORMAT <name>` if any. `statement_at(sql, stmts, caret)`
(it needs the text to find the caret's line)
picks the statement containing the caret; else one ending on the caret's line; else the next one below; else
the last one above.

**Progress.** `Progress` parses the JSON object ClickHouse uses in in-band `{"progress":…}` rows of
`JSONCompactEachRowWithProgress` and in the final `X-ClickHouse-Summary` header (never live
`X-ClickHouse-Progress` headers; see Notes): string-encoded `read_rows`, `read_bytes`,
`written_rows`, `written_bytes`, `total_rows_to_read`, `result_rows`, `result_bytes`, `elapsed_ns`,
`memory_usage` (absent keys = 0; unknown keys kept in `extra`).

### Part B (WB-024-b) — `HttpDirect`, connection resolution, sessions, `FakeClickHouse`

**Resolution.** `ConnectionResolver::resolve(&TargetId)` reads WB-006's `InventoryStore` snapshot and a
`SecretSource` (WB-048 implements it; tests use a map). It never runs chctl at query time.

| `TargetId` | Endpoint from | User / password | Transport |
| --- | --- | --- | --- |
| `LocalClickHouse` | `http_port` of the server in `local clickhouse list --json` (`servers[]`: `name`, `running`, `http_port`, `version`) | `default`, no password | `HttpDirect`, `http://127.0.0.1:<port>` |
| `CloudService` | `service get --json` `endpoints[]` with `protocol: "https"` (port 8443, `username`) | keychain password if present | `HttpDirect` (TLS); without a password → `ChctlQueryApi` |
| `Remote` | registry endpoint (WB-021), scheme from TLS flag (8123 / 8443 usual) | registry user + keychain | `HttpDirect` |
| `LocalPostgres`, `CloudPostgres` | — | — | `ResolveError::Unsupported` (PsqlTransport is later) |

Not running / stopped / no HTTP port → `ResolveError::NotReady(Status)` naming the action that fixes it. An
`Idle` Cloud target resolves normally with `wakes: true` (connect timeout 120 s instead of 10 s; the UI says
the first query wakes the service).

**HTTP request shape.** Always `POST /` with the SQL as the body, unmodified, so error positions map 1:1 to
the editor. Auth via `X-ClickHouse-User` / `X-ClickHouse-Key` headers (never in the URL). URL parameters:
`query_id` (UUIDv4 from `QueryRequest`), `database`, `default_format` (the wire format; a statement's own
`FORMAT` clause wins and the response's `X-ClickHouse-Format` tells the decoder, which then emits
`QueryEvent::Bytes` instead of rows), `session_id` + `session_timeout=600` + `session_check=1` (after the first
request of a session), `param_<name>` for each query parameter, `readonly=2` when `readonly` is set, and, for `Format::Rows`
only (raw exports get the server's own defaults), these pinned settings so decoding is deterministic across
server versions:
`output_format_json_quote_denormals=1`, `output_format_json_validate_utf8=1` (invalid UTF-8 becomes U+FFFD
instead of breaking the JSON), `output_format_json_named_tuples_as_objects=1`,
`output_format_decimal_trailing_zeros=1`, `date_time_output_format=simple`,
and on every request `cancel_http_readonly_queries_on_client_close=1` (dropping the stream cancels a SELECT
server-side), then the request's own `settings`. Statements whose kind returns no rows also get `wait_end_of_query=1`, so failures
arrive as an HTTP error and `X-ClickHouse-Summary` is final. Row-returning statements never get it (it buffers
the whole result server-side). Non-local endpoints add `enable_http_compression=1` + `Accept-Encoding: zstd, gzip`
(reqwest decodes streaming). The row cap is enforced client-side (`max_rows + 1` decoded → `Capped`, stream
dropped, `KILL QUERY … ASYNC` sent); `max_result_rows`/`result_overflow_mode='break'` is not used (see Notes).
If the user's profile is `readonly=1`, every pinned setting fails with code 164 before execution: retry once
with no optional settings and remember that per target. A 164 alone is not enough, because `readonly=2` also
answers 164 ('Cannot execute query in readonly mode') to a write or DDL: on a 164, `HttpDirect` sends a minimal,
sessionless `SELECT getSetting('readonly')` (no `readonly`, no settings) and falls back only when it returns 1 or
more. Otherwise the 164 is returned as a `ServerError`, the statement is not re-sent, and `readonly=2` stays on
every later request (D-12, WB-049).

**Server info probe.** First use of a target runs (sessionless) `SELECT version(), timezone(),
currentUser(), currentDatabase(), (SELECT count() FROM system.formats WHERE name =
'JSONCompactEachRowWithProgress')` and caches `ServerInfo`; `Caps.progress = InBand` when that count is 1, else
`ProcessesPoll`. Response headers kept in `ServerHeaders`: `X-ClickHouse-Query-Id`, `X-ClickHouse-Format`,
`X-ClickHouse-Timezone`, `X-ClickHouse-Server-Display-Name` (never logged or snapshotted: it is a hostname),
`X-ClickHouse-Summary`, `X-ClickHouse-Exception-Code`, `X-ClickHouse-Exception-Tag`.

**Pre-body errors.** Non-2xx status: the code comes from `X-ClickHouse-Exception-Code` (else parsed from the
body), never from the status alone. Code 516, HTTP 401/403 without a ClickHouse code → `QueryError::Auth`.
Connection refused / DNS / TLS / connect timeout → `QueryError::Connect` with a hint (`LocalNotListening`,
`CloudIpAccessList` for Cloud targets when TCP times out, `TlsUntrusted`). EOF inside a chunk with no exception
text → `QueryError::Truncated { rows }`.

**Sessions.** `Session` is owned by a query tab (WB-025). It records the text of every `SET` and `USE` that
succeeded in it. ClickHouse locks a session while a query runs (code 373 `SESSION_IS_LOCKED`), so only the tab's
own statements use it; schema, completion, stats, cancel and probes are sessionless. On code 372
`SESSION_NOT_FOUND` (expired, server restart, or a Cloud load balancer routing to another replica), `Session`
starts a new id, replays the recorded statements, and re-sends the failed statement once (safe: it never ran);
temporary tables are reported lost. `ChctlQueryApi` has no sessions (`Caps.sessions = false`).

**`FakeClickHouse`** (feature `fake`, also used by wb-app tests): a hyper server on `127.0.0.1:0` that matches
each request (SQL exact or regex, plus params) to a cassette and replays status, headers and timed body
chunks; it can end cleanly, abort mid-chunk, or hang until the client disconnects or a `KILL QUERY WHERE
query_id = '…'` request arrives (then it writes a `QUERY_WAS_CANCELLED` (394) exception and closes). It records
every request (params, headers minus `X-ClickHouse-Key`, body) for assertions, and synthesises large results
(`"generate": {"rows": 100000, "columns": [["n","UInt64"],["s","String"]]}`) so fixtures stay small.

### Part C (WB-024-c) — `ChctlQueryApi`

Runs `clickhousectl cloud service query <service-id> --org-id <org> --queries-file - --no-auto-enable --format
<wire-format> [--database <db>]` (cwd = WB-016's `cloud_cwd()`) through WB-004's `Chctl::stream_lines`, with the SQL
on **stdin** via `Invocation::stdin_secret` (argv is visible in `ps` and the command log; SQL can hold secrets,
and a `Secret` is never recorded) and `.timeout(120 s)` (the gateway itself gives up after about 30 s).
`--json` cannot be combined with `--format` until CHG-07 (clap rejects it), so errors arrive as human text on stderr and WB-004
maps exit 1 to `Runtime { code: "unparsed", message: <last stderr line> }`; mapping here uses the exit status:
4 → `QueryError::Auth`; 3 → `Cancelled`; 1 → `QueryError::Chctl`, plus `parse_exception` over stderr and the
stdout tail for a ClickHouse code. One statement per call (the Query API rejects multi-statement);
no settings, sessions, params or `query_id` (`Caps` says so; WB-049 must classify statements client-side
because `readonly` cannot be sent until CHG-07's `--setting`). The `/* chwb:<kind> */` marker is the only way
the server side can tell these queries are the app's. The row cap kills the child. Cancel kills the child and returns
`Cancelled { may_complete: true }`. `--no-auto-enable` stops a query from silently binding the user's API key
to the service's Query API endpoint (a Cloud write); when chctl refuses for that reason, the error offers an
explicit "Enable Query API for this service" action (WB-025) that re-runs once without the flag after a
confirmation naming what changes. Wire format: `JSONCompactEachRowWithNamesAndTypes` (whether the gateway
passes `…WithProgress` through is a live-checklist item).

## Data and commands

- `clickhousectl cloud service query <id> --org-id O --queries-file - --no-auto-enable --format
  JSONCompactEachRowWithNamesAndTypes [--database D]` (checked against 0.5.0 `--help`; stdout streams chunk by chunk).
- SQL: the probe above; cancel `KILL QUERY WHERE query_id = {qid:String} ASYNC` (Cloud targets add
  `ON CLUSTER default`); cap/poll `SELECT read_rows, read_bytes, total_rows_approx, memory_usage,
  peak_memory_usage, elapsed FROM system.processes WHERE query_id = {qid:String}` (Cloud: from
  `clusterAllReplicas(default, system.processes)`). WB-027 owns when these run.
- Public surface (`wb-query`):

```rust
pub mod types   { pub enum ChType { /* as above */ }  pub fn parse_type(s: &str) -> ChType; }
pub mod result  {
    pub struct Schema { pub columns: Vec<ColumnMeta> }          // name, type_text, ty: ChType
    pub struct Chunk { /* columnar, ≤ 4096 rows */ }
    #[derive(Clone)] pub struct ResultSet { /* Arc<Schema>, Vec<Arc<Chunk>>, len, capped */ }
    impl ResultSet { pub fn new(s: Arc<Schema>) -> Self; pub fn push(&mut self, c: Arc<Chunk>);
        pub fn len(&self) -> usize; pub fn schema(&self) -> &Schema; pub fn is_capped(&self) -> bool;
        pub fn cell(&self, row: usize, col: usize) -> CellRef<'_>;
        pub fn cmp_rows(&self, col: usize, a: usize, b: usize) -> std::cmp::Ordering; } // typed, NULLs last
    pub enum CellRef<'a> { Null, Bool(bool), Int(i64), UInt(u64), Big(&'a str), Float(f64),
        Decimal { mantissa: i128, scale: u8 }, BigDecimal(&'a str), Text(&'a str), Temporal(&'a str),
        Uuid(&'a str), Ip(&'a str), Enum(&'a str), Json(&'a str) }
}
pub mod decode  { pub enum WireFormat { CompactWithNamesAndTypes, CompactWithProgress }
    pub struct RowDecoder; impl RowDecoder { pub fn new(wire: WireFormat, max_rows: usize) -> Self;
    pub fn with_exception_tag(self, tag: Option<String>) -> Self;   // X-ClickHouse-Exception-Tag
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<QueryEvent>; pub fn flush(&mut self) -> Option<QueryEvent>;
    pub fn finish(self) -> Vec<QueryEvent>; } }
pub mod lex     { pub enum Tok { Keyword, Ident, QuotedIdent, String, Heredoc, Number, Param, Comment,
    Op, Punct, Semicolon, Space, Error } pub fn tokens(sql: &str) -> impl Iterator<Item = (Tok, Range<usize>)> + '_;
    pub fn quote_ident(name: &str) -> Cow<'_, str>; pub fn quote_string(s: &str) -> String; }
pub mod split   { pub struct Statement { pub range: Range<usize>, pub kind: StatementKind,
    pub format: Option<String>, pub inline_data: bool }
    pub enum StatementKind { Select, Insert, Create, Alter, Drop, Truncate, Rename, Exchange, Attach, Detach,
        Optimize, Delete, Update, Set, Use, Show, Describe, Exists, Explain, System, Kill, Grant, Revoke, Check, Other }
    impl StatementKind { pub fn returns_rows(self) -> bool; pub fn changes_schema(self) -> bool; pub fn writes(self) -> bool; }
    pub fn split(sql: &str) -> Vec<Statement>; pub fn statement_at(sql: &str, s: &[Statement], caret: usize) -> Option<usize>; }
pub mod error   { pub enum QueryError { Server(ServerError), Auth { message: String },
    Connect { message: String, hint: ConnectHint }, Timeout, Cancelled { may_complete: bool },
    Truncated { rows: usize }, Decode { line: u64, message: String },
    Chctl(wb_chctl::ChctlError) /* added by WB-024-c */ }
    pub enum ResolveError { NotReady(wb_core::Status), Unsupported }   // WB-024-c; `conn` re-exports it
    pub struct ServerError { pub code: i32, pub name: Option<String>, pub message: String,
        pub position: Option<ErrorPosition>, pub during: Phase, pub raw: String }
    pub struct ErrorPosition { pub byte: usize, pub line: Option<u32>, pub col: Option<u32> }
    pub enum Phase { BeforeRows, AfterRows(usize) }  pub fn parse_exception(text: &str) -> Option<ServerError>;
    pub fn parse_exception_body(body: &str, tag: Option<&str>) -> Option<ServerError>;  // any of the four framings
    impl ServerError { pub fn unshift(self, marker_len: usize) -> Self; } }
pub mod transport {
    #[async_trait] pub trait QueryTransport: Send + Sync {
        async fn execute(&self, q: QueryRequest) -> Result<QueryStream, QueryError>;
        async fn cancel(&self, query_id: &str) -> Result<(), QueryError>;
        fn capabilities(&self) -> Caps; }
    pub struct QueryRequest { pub sql: String, pub database: Option<String>, pub query_id: String,
        pub settings: BTreeMap<String, String>, pub format: Format, pub max_rows: usize, pub readonly: bool,
        pub kind: StatementKind, pub session: Option<SessionId>, pub params: BTreeMap<String, String>,
        pub tag: Option<&'static str> /* Some → leading `/* chwb:<tag> */`; None → user SQL, unmodified */ }
    pub enum Format { Rows, Raw(String) }   // Rows = JSONCompactEachRow{WithNamesAndTypes|WithProgress}
    pub struct Caps { pub progress: ProgressSource, pub cancel: CancelKind, pub multi_statement: bool,
        pub settings: bool, pub sessions: bool, pub params: bool, pub binary_formats: bool }
    pub enum ProgressSource { InBand, ProcessesPoll, ElapsedOnly }  pub enum CancelKind { KillQuery, KillProcess }
    pub struct SessionId(pub String);   // session_id; impl new() (UUIDv4)
    pub struct ServerHeaders { pub query_id, format, timezone, display_name /* Debug-redacted */: Option<String>,
        pub summary: Option<Progress>, pub exception_code: Option<i32>, pub exception_tag: Option<String> }
    pub struct Finish { pub rows: usize, pub totals: Option<Arc<Chunk>>, pub summary: Option<Progress> }
    pub struct QueryStream { pub query_id: String, /* mpsc receiver */ }
    impl QueryStream { pub fn channel(query_id: String, cap: usize) -> (mpsc::Sender<QueryEvent>, Self);
        pub async fn next(&mut self) -> Option<QueryEvent>; }
    pub enum QueryEvent { Started(ServerHeaders), Schema(Arc<Schema>), Rows(Arc<Chunk>), Bytes(bytes::Bytes),
        Progress(Progress), Capped { at: usize }, Finished(Finish), Failed(QueryError) }
    impl QueryRequest {
        /// The app's own metadata reads (catalog, stats, explain, polls): sessionless, `readonly`,
        /// `max_rows` 100 000, `kind` from `split`, fresh `query_id`, `tag` = "internal".
        pub fn internal(sql: impl Into<String>, params: BTreeMap<String, String>) -> Self;
        pub fn tag(self, kind: &'static str) -> Self;
        pub fn user(sql: impl Into<String>) -> Self;          // editor SQL: no marker, kind from `split`
        pub fn wire_sql(&self) -> Cow<'_, str>;               // marker + sql, exactly as sent
        pub fn unmark(&self, e: QueryError) -> QueryError; }  // transports map every error through this
    pub enum Route { Http, QueryApi }
    pub struct Resolved { pub transport: Arc<dyn QueryTransport>, pub route: Route, pub wakes: bool }
    /// Run a request to completion and collect its rows; past `max_rows`, `ResultSet::is_capped()` is true.
    pub async fn collect(t: &dyn QueryTransport, q: QueryRequest) -> Result<ResultSet, QueryError>; }
pub mod chctl   { pub struct ChctlQueryApi; impl ChctlQueryApi {                                     // Part C
    pub fn new(c: Arc<dyn wb_chctl::Chctl>, org: impl Into<String>, service: impl Into<String>) -> Self;
    pub fn for_target(c: Arc<dyn wb_chctl::Chctl>, t: &TargetId) -> Result<Self, ResolveError>;
    pub fn cwd(self, dir: Option<PathBuf>) -> Self;      // WB-016's cloud_cwd()
    pub fn allow_auto_enable(self) -> Self;              // the one confirmed "Enable Query API" re-run
    pub fn invocation(&self, q: &QueryRequest) -> wb_chctl::Invocation; }
    pub fn refused_auto_enable(e: &QueryError) -> bool; }   // text check on the flag name until CHG-07
pub mod conn    { pub trait SecretSource: Send + Sync { fn password(&self, t: &TargetId) -> Option<wb_chctl::Secret>; }
    pub struct ConnectionResolver; impl ConnectionResolver {
        pub fn resolve(&self, t: &TargetId) -> Result<Resolved, ResolveError>; }
    pub struct Resolved { pub transport: Arc<dyn QueryTransport>, pub route: Route /* Http | QueryApi */, pub wakes: bool } }
pub mod session { pub struct Session; impl Session { pub fn new() -> Self; pub fn id(&self) -> &SessionId;
    pub fn record(&mut self, stmt: &Statement, sql: &str); pub async fn run(&mut self,
        t: &dyn QueryTransport, q: QueryRequest) -> Result<QueryStream, QueryError>; } }
pub mod progress { pub struct Progress { pub read_rows: u64, pub read_bytes: u64, pub written_rows: u64,
    pub written_bytes: u64, pub total_rows_to_read: u64, pub result_rows: u64, pub elapsed_ns: u64,
    pub memory_usage: u64 } pub fn parse_progress(json: &str) -> Option<Progress>; }
#[cfg(feature = "fake")] pub mod scripted { pub struct ScriptedTransport; impl ScriptedTransport {   // Part A
    pub fn new(script: Vec<(Duration, QueryEvent)>, caps: Caps) -> Self; pub fn requests(&self) -> Vec<QueryRequest>; } }
#[cfg(feature = "fake")] pub mod fake { pub struct FakeClickHouse; impl FakeClickHouse {                // Part B
    pub async fn start(cassettes: &Path) -> Self; pub fn url(&self) -> String; pub fn requests(&self) -> Vec<RecordedRequest>; } }
```

## UI

None. wb-app glue (WB-025) forwards `QueryStream` events to the UI thread over a channel plus the Rune waker.

## Acceptance criteria

**WB-024-a (Part A)**

- [ ] Unit: `parse_type` round-trips every type string in `fixtures/http/*/select-types.json` and the table
      above; unknown names become `Other` (no panics: property test over random type strings).
- [ ] Unit: decoding `select-types` yields the exact values (UInt64 max, UInt128 max, Decimal(38,1), NaN vs
      NULL, named tuple, DateTime64 tz text, `ab\0` FixedString) whether 64-bit ints are quoted or not.
- [ ] Property: feeding any fixture body to `RowDecoder` in random chunk splits gives identical events.
- [ ] Unit: `parse_exception` extracts code, name, message and 0-based byte position from the 24.10 and 26.9
      syntax-error texts (`position 21 ('2') (line 2, col 11)` → byte 20, line 2, col 11).
- [ ] Unit: each mid-stream framing fixture (`midstream-plain`, `midstream-tagged`, `midstream-inband`) keeps the
      rows before the error and reports `Phase::AfterRows(n)` with the right code.
- [ ] Property: `split` never panics, ranges are in order and non-overlapping, and joining statement texts with
      `;` re-splits to the same statements; unit cases for `#`, nested comments, heredocs, `\'`, backticks,
      `{p:String}`, `INSERT … FORMAT CSV` inline data, unterminated strings.
- [ ] Unit: `QueryRequest::internal(..)` and `.tag("schema")` produce SQL starting `/* chwb:internal */` and
      `/* chwb:schema */`; a request with `tag: None` is sent byte-identical; a server error position in a marked
      query maps back to the caller's SQL.
- [ ] Unit: `ScriptedTransport` replays its events in order with virtual delays and records requests.
- [ ] Bench (`--profile perf`, ignored test): decoding 1M rows × 10 mixed columns ≥ 1M rows/s on one core and
      `ResultSet` memory ≤ 2× the wire size.

**WB-024-b (Part B)**

- [ ] Integration on `FakeClickHouse`: request has `query_id`, `default_format`, the pinned settings, `readonly=2`
      when asked, no credentials in the URL, SQL body byte-identical to the input.
- [ ] Integration: 100 000 generated rows stream with the first `Rows` event before the body ends; with
      `max_rows = 1000` the stream ends `Capped { at: 1000 }` and a `KILL QUERY` request reaches the fake.
- [ ] Integration: `session-not-found` triggers replay of recorded `SET`s then a single re-send; `session-locked`
      surfaces as `ServerError` code 373 (no retry); `readonly-setting` (164) retries once without pinned settings
      once the profile check confirms `readonly=1`; `readonly-write` (164 to a `readonly=2` DROP) is not retried.
- [ ] Integration: `auth-failed` → `QueryError::Auth`; refused port → `Connect { hint: LocalNotListening }`;
      `truncated-chunked` → `Truncated`; `explicit-format-csv` → `Bytes` events, no `Schema`.
- [ ] Unit: `ConnectionResolver` over a fixture inventory picks the transport in each row of the table, and
      `NotReady` / `Unsupported` for stopped and Postgres targets.
- [ ] Unit: `SecretSource` returns `wb_chctl::Secret`; no password appears in a recorded request's params, URL or
      `Debug` output (sentinel `wb-sentinel-secret`).

**WB-024-c (Part C)**

- [ ] `ChctlQueryApi` on WB-005's `FakeChctl`: argv is exactly as above with SQL only on stdin; exit 4 → `Auth`;
      killed child → `Cancelled { may_complete: true }`; stdout lines decode to the same `ResultSet` as HTTP.
- [ ] `ChctlQueryApi` runs with cwd = `cloud_cwd()`, and an internal request's stdin starts `/* chwb:`.

## Out of scope

Progress UI, polling cadence and cancel UX (WB-027); editor, tabs and running (WB-025); grid rendering (WB-026);
export file writing (WB-032); catalog queries (WB-029); `PsqlTransport`; native TCP protocol.

## Files

- Part A: `workbench/crates/wb-query/src/{lib,types,result,decode,lex,split,error,transport,progress,scripted}.rs`,
  `src/decode/cells.rs` (per-column builders, split out to keep `decode.rs` under 800 lines),
  `wb-query/Cargo.toml` (serde_json `raw_value`). Part B: `src/{conn,session}.rs`, `src/http/{mod,request,exception}.rs`,
  `src/fake/{mod,cassette}.rs` (adds reqwest 0.13 with `rustls`, `gzip`, `zstd` (`Response::chunk` streams, so no
  `stream`), rustls (only to classify an untrusted certificate); hyper, hyper-util, http-body-util, regex and base64
  for the fake). Part C: `src/chctl.rs`, plus `QueryError::Chctl` and
  `ResolveError` in `src/error.rs` and the `wb-chctl` dependency in `wb-query/Cargo.toml`.
- `impl conn::SecretSource for wb_core::secrets::CachedSecrets` in `conn.rs` (WB-048's type; the orphan rule puts
  the impl here), called off the UI thread because a cache miss reads the keychain.
- `wb-query/tests/{decode,split,http,session,chctl}.rs`; `wb-query/examples/capture_http.rs` (fixture capture).
- `workbench/fixtures/http/<server-version>/<case>.json` (new files only) and `fixtures/chctl/cloud-service-query-*`.

## Notes

- **Parts.** Three branches, each its own commit and verifier, as the README rows say: WB-024-a (pure core, plus
  the transport types and `ScriptedTransport`), WB-024-b (HttpDirect, resolver, sessions, fake server, fixtures),
  WB-024-c (ChctlQueryApi). WB-025/026 start on WB-024-a and `ScriptedTransport`.
- Part B defines `SecretSource` so WB-048 plugs in; remote endpoints resolve once WB-021 puts remotes in the
  inventory. WB-006's `Endpoint.username` supplies the user (local `default` when absent).
- **Progress headers.** `send_progress_in_http_headers=1` makes ClickHouse emit `X-ClickHouse-Progress` lines
  *inside the response head* until the first body byte. reqwest/hyper only return the head when it is complete,
  so live header progress is invisible to them, and hyper rejects heads over 100 headers (≈10 s of progress at the
  100 ms `http_headers_progress_interval_ms` default). So this design does not set it: live progress is in-band
  (`JSONCompactEachRowWithProgress`, ≥ 25.1) or polled from `system.processes` (older servers). If header
  progress on old servers is wanted, it needs a hand-rolled HTTP/1.1 head reader: a follow-up issue.
- **Why no `result_overflow_mode='break'`.** ClickHouse documents that `max_result_rows` is also checked for
  subqueries and on remote shards; `break` there could silently truncate an inner result. Verify on a captured
  server before ever enabling it; until then the cap is client-side plus cancel.
- **`readonly=2`, not 1.** With `readonly=1` the server refuses every other setting in the same request (code 164),
  including the pinned output settings. `readonly=2` still forbids writes and DDL (D-12, WB-049).
- **Exception framing.** The tagged `__exception__` block (with `X-ClickHouse-Exception-Tag`) and the
  `http_write_exception_in_output_format` default (1 on 24.10, 0 on 25.12/26.9, checked via `system.settings`)
  vary by version: capture `midstream-*` on both 24.10 and 26.9 and pin the parser to what is recorded.
- **Fixture shape** (WB-024-a captured the first set with a socket-level script against scratch local 24.10.4 and
  26.9.1 servers; Part B's `cassette.rs` reads the same shape): `{ "server_version", "case", "note", "request":
  { "sql", "params" }, "response": { "status", "headers": [[name, value]…], "chunks": [{ "delay_ms", "body" }
  | { "delay_ms", "body_b64" }] } }`. `body_b64` holds a chunk that is not UTF-8 (24.10 cuts `é` in half in its
  error text). Query ids are deterministic, the exception tag is replaced consistently in header and body,
  `session_timezone=UTC` is set, and `Date`, `Connection`, `Keep-Alive` and `X-ClickHouse-Server-Display-Name`
  are dropped. Midstream cases use `sleepEachRow` so rows are flushed before the error on every run.
- **Cassette extensions (WB-024-b).** Hand-written cassettes live in `fixtures/http/handwritten/` (skipped by the
  decode property test, since they may be arrays or synthesised). On top of the captured shape: a file may hold an
  array of cassettes; `request.sql_regex` instead of `sql`; `request.params` match as a subset, ignoring `query_id`;
  `request.absent: [names]`; `times: n` (used up, the next match answers); `response.generate` instead of `chunks`;
  `response.end: clean | abort | hang`. Unmatched probe and `KILL QUERY` requests get built-in answers; anything
  else unmatched is HTTP 500 code 0. The response's `X-ClickHouse-Query-Id` is rewritten to the request's id.
- **Checked on a scratch 26.6 server (WB-024-b).** 372 and 373 arrive as HTTP 500 with the code header (captured:
  `fixtures/http/26.6/session-not-found.json`); a `readonly=1` user may send `default_format`, `session_*` and
  `wait_end_of_query`, so the minimal retry keeps them; `enable_http_compression=1` answers `Content-Encoding:
  zstd`; the probe's subquery column is `Nullable(UInt64)`. `live_local` in `tests/http.rs` (ignored) repeats this
  against `WB_LIVE_CLICKHOUSE_PORT`.
- **`execute` and pre-body errors.** `HttpDirect::execute` returns once the response head is in, so a non-2xx
  response is the `Err` of `execute` (that is what `Session` branches on for 372); later errors are `Failed` events.
- **Fixtures.** Hand-write cassettes first (`"server_version": "handwritten"`), then a person runs
  `cargo run -p wb-query --features fake --example capture_http -- --url http://127.0.0.1:8123 --out fixtures/http/26.9`
  against their own local server (and again on 24.10). The capture keeps chunk boundaries and inter-chunk delays,
  replaces query ids with deterministic ones, and drops `X-ClickHouse-Server-Display-Name`.
- A running Query API query holds one of WB-004's four chctl permits for up to two minutes; if inventory refresh
  starves in practice, give queries their own permit (orchestrator decision, WB-004 owns the semaphore).
- **chctl gap ([CHG-07](CHG-07-query-api-json-errors-settings.md)).** `cloud service query --json --format F`
  (format on stdout, the JSON error envelope on stderr) and `--setting K=V`. Until then `ChctlQueryApi` cannot
  branch on error codes ([03 rule 4](../design/03-chctl-contract.md#rules-the-app-follows)) or send `readonly`.

## Log


- 2026-11-06 — WB-024-a merged. Landed: `wb-query` pure core — `ChType` parser, columnar `ResultSet`, `RowDecoder` for
  both JSONCompactEachRow wire formats with exact big numbers and four mid-stream exception framings, `parse_exception`,
  allocation-free lexer and splitter (`statement_at(sql, stmts, caret)`), `Progress`, the `QueryTransport` types with
  the `/* chwb:<kind> */` marker, and `ScriptedTransport` (feature `fake`). 16 HTTP fixtures captured from local 24.10
  and 26.9 in a scratch project (servers removed). Decode bench: 1M rows × 10 columns at 2.38M rows/s, 1.22× wire size.
  Drift: `QueryError::Chctl` and `ResolveError` move to WB-024-c (they need WB-004 and WB-006 types), so WB-024-c now
  also depends on WB-006 (catalogue updated). Left: Parts B and C.

- 2026-11-06 — WB-024-c merged. Landed: `ChctlQueryApi` (`cloud service query <svc> --org-id <org> --queries-file -
  --no-auto-enable --format JSONCompactEachRowWithNamesAndTypes [--database D]`, SQL only on stdin, decoded by the same
  `RowDecoder`), exit mapping per the CHG-07 fallback (4 → Auth, 3/signal/cancel → `Cancelled { may_complete: true }`,
  1 with `Code: N.` → `ServerError` with positions unmarked), `allow_auto_enable` for WB-025's confirmed re-run, and
  `for_target`; `QueryError::Chctl` and `ResolveError` (moved from Part A). Hand-written fixtures from chctl 0.5.0's
  source; 13 tests incl. a real stub process. Left: cancel can't stop a query still waiting for a runner permit; the
  refusal is detected by flag name in the message (only text check, until CHG-07); a person should check whether the
  gateway passes `…WithProgress` through.

- 2026-11-06 — WB-024-b merged. Landed: `HttpDirect` (ClickHouse HTTP with `JSONCompactEachRowWithProgress` on ≥ 25.1,
  `system.processes` polling below, `KILL QUERY` cancel on a second connection, client-side row cap), the connection
  resolver over inventory endpoints and WB-048 secrets, per-tab sessions, `FakeClickHouse` replaying cassettes, and
  HTTP fixtures. Verifier round 1: a readonly=2 write refusal (code 164) must not trigger the minimal-settings
  fallback; the fallback now needs `SELECT getSetting('readonly')` ≥ 1 first, with a regression test that the DROP is
  sent once and later requests keep readonly=2. Note: a profile with readonly=2 also goes minimal (the server still
  enforces it).
