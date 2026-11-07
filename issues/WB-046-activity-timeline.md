# WB-046 — Activity timeline across chctl, Cloud and DDL

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M4 | wb-core, wb-app | L | WB-008, WB-017, WB-024-b, WB-028, WB-045 | WB-047, WB-051 |

## Summary

One stream of what changed and who did it: the app's own mutating chctl commands (WB-008), the clickhousectl
journal (CHG-02, when present), ClickHouse Cloud organization activity, and DDL from each ClickHouse target's
`system.query_log`. Events are attributed to an actor (you, an agent session, the workbench, the Cloud console, an
API key, Cloud itself, unknown), de-duplicated across sources, grouped by day, filterable, and open into the source
record in the inspector. The Activity tab, the Service page's Activity tab and the Fleet's "Recent activity" strip
all read the same `ActivityStore`.

## Why

The agent supervisor's question is "what did my agents just do to my infrastructure?"
([00-vision.md](../design/00-vision.md) why 1, item 10). The terminal transcript is not a record; this is.

## User stories

- As an agent supervisor, I see "12:04 · agent:claude-code (claude · acme) · default · CREATE TABLE
  analytics.events_hourly" and open the exact statement.
- As an operator, I filter `prod-eu` + DDL for the last day and see every schema change, including ones made from
  the Cloud console.
- As anyone, I can tell an exact attribution from a guess.

## Behaviour

**Sources.**

| Source | When | What becomes an event |
| --- | --- | --- |
| Command log (WB-008) | live, in-process | `CommandRecord`s with `mutating = true` (start/stop/create/delete/scale/install/auth login/logout…), with outcome; reads never |
| chctl journal (CHG-02) | on change (WB-047) or every 10 s; absent → skipped, source chip "journal: not available (CHG-02)" | every mutating entry not produced by this app |
| Cloud activity | every 60 s per org while the window is visible, and on Activity tab open (once a timeline has shown this session) | entries from `cloud activity list` since the per-org watermark |
| `system.query_log` DDL | every 15 s per *running* ClickHouse target that is local, remote, or Cloud with state `running` (once a timeline has shown this session) | statements below |

Never wake an idle Cloud service and never use the Query API path for this: Cloud targets are polled only over
`HttpDirect` while running, and skipped (source chip says why) otherwise. First load reads the last 7 days
(setting), at most 2 000 rows per target; later polls read past the per-target watermark. The store keeps events in
memory (cap 50 000, oldest dropped); nothing is persisted, since every source can be re-read.

**DDL query** (local and remote: `system.query_log`; Cloud: `clusterAllReplicas('default', system.query_log)`):

```sql
SELECT event_time_microseconds, query_id, query_kind, type, user, current_database, databases, tables, query,
       exception_code, exception, interface, client_name, client_hostname, os_user, http_user_agent,
       toString(address) AS address, log_comment, initial_query_id
FROM system.query_log
WHERE event_date >= toDate({since}) - 1 AND event_time_microseconds > {since}
  AND type = 'QueryFinish'                    -- with "Include failed": type IN ('QueryFinish', 'ExceptionBeforeStart', 'ExceptionWhileProcessing')
  AND query_kind IN ('Create', 'Drop', 'Alter', 'Rename', 'Undrop', 'Grant', 'Revoke')
  AND is_initial_query = 1                    -- one row per statement across replicas and ON CLUSTER fan-out
ORDER BY event_time_microseconds
LIMIT 2000
SETTINGS log_queries = 0                -- the poll itself stays out of the log
```

`{since}` is an app-generated `toDateTime64('…', 6, 'UTC')` literal; `event_date` is in the server's time zone, hence the day before, and the row also selects `toUnixTimestamp64Micro(event_time_microseconds) AS event_us` so its time never depends on the server's zone. `Grant`/`Revoke` become kind *auth*; `TRUNCATE` arrives as
`Drop` and is labelled from the statement text. `query_log` is flushed every ~7.5 s by default, so DDL lands with that
delay. Errors: `ACCESS_DENIED` (497), `UNKNOWN_TABLE` (log disabled) or unreachable → per-target source chip
("DDL history unavailable on prod-eu: no access to system.query_log"), polling backs off to 5 min, never a toast.

**Cloud activity.** `clickhousectl cloud activity list --org-id O --from-date <UTC date of watermark>
--to-date <UTC tomorrow> --json` (dates are whole UTC days and `--to-date` is exclusive, so filter `createdAt > watermark` locally). Fields read:
`id`, `type`, `createdAt`, `actorType` (`user`/`support`/`system`/`api`), `actorId`, `actorDetails`,
`actorIpAddress`, `userAgent`, `serviceId`, `organizationId`, `targetResourceIds`, `keyUpdateType`; unknown
`type` values are shown verbatim. Kinds: `service_*`/`postgres_action`/`backup_*` → lifecycle, `user_*`/`key_*`/
`organization_member_*`/`*_role*` → auth, the rest → other. Exit 4 or a permission error (the key needs
`control-plane:organization:view-activities`) shows a source chip with the code and stops polling that org until
auth changes — it never starts the auth flow from a background poll.

**Attribution** (`attribution.rs`; first rule that matches wins; each event carries `Confidence::{Exact, Inferred}`
or the actor `Unknown`):

1. Command log record (`CommandRecord.mutating`, `actor = "app:workbench"`) → **You via the workbench**: app
   mutations are clicked by a person. Shown as **Workbench** only if WB-004 later marks automatic runs (it has no
   such field today); Exact.
2. Journal entry → the entry's `actor.id` in CHG-02's vocabulary (`agent:<profile>` → Agent; `human` → You;
   `app:workbench` → dropped as a duplicate of 1; `ci` → Unknown with hint "CI"; `unknown` → Unknown);
   if the entry's `session` matches an `AgentSessionInfo` (WB-045, set as `CLICKHOUSECTL_SESSION`), link the
   session; Exact.
3. query_log row whose `query_id` is in this app's query history (WB-024/WB-028) → You (SQL editor); Exact.
   `HttpDirect` only: `ChctlQueryApi` sends no `query_id` (WB-024), so those statements fall to later rules. A row
   whose query starts with `/* chwb:` is the app's own internal query (WB-024's marker, every transport) and is
   never an event (DDL never carries it).
4. query_log `log_comment` that parses as `{"chctl": "<invocation_id>", "actor": "...", "session": "..."}` (CHG-02's
   opt-in correlation, see Notes) → that actor, linked to the journal entry with that `invocation_id`; Exact.
5. `http_user_agent` or Cloud `userAgent` containing `(agent=<id>)` (chctl's User-Agent under a detected agent) →
   Agent(id); Inferred session if exactly one app session of that profile was running then.
6. Cloud `actorType`: `system` → Cloud (system); `support` → ClickHouse support; `user` with a browser user agent →
   Cloud console (`actorDetails` as the name); `api` → API key (`actorId`), Exact.
7. Native-protocol DDL (`interface = 1`) from this machine (`client_hostname` = local host name, `os_user` = current
   user) while exactly one app agent session had a journal `local client` entry for that target within ±5 s →
   that session, Inferred; while one or more agent sessions were merely running → Unknown with the hint "this
   machine, during claude · acme" (never guessed as an agent).
8. Otherwise **Unknown**, showing `user`, `client_name`, `address`.

**Dedup and linking.** Event identity is `(source, source_key)`: command log record id, journal entry id, Cloud
activity `id`, `(target, query_id)`. Then: (a) a command log record and a journal entry for the same invocation
(same `invocation_id`: WB-004 sets `CLICKHOUSECTL_INVOCATION_ID` and CHG-02 records it; else same argv + start
within 1 s) merge, command log wins; (b) a chctl
mutation on a Cloud service and a Cloud activity of the matching type for the same `serviceId` within 120 s merge
into one event with both records (chctl actor kept, Cloud adds the server-side time); (c) DDL rows linked to a journal
`local client` / `cloud service query` entry show as children of that entry's event. Merged events list every
source record in the inspector.

**Timeline UI.** Grouped by local day with sticky day headers (`.sticky_top`), newest first, in a virtualized list
(`virtual_rows`, rows keyed by event id so live inserts don't jump). Row: time, actor badge (with Inferred shown as an
outline badge with "?" and the reason as a tooltip: Rune has no dashed strokes at the pinned rev), target chip, one-line summary, outcome icon. Filters (chips + search): actor (you,
agent — with one sub-chip per session —, workbench, Cloud console, Cloud system, API key, unknown), target (picker),
kind (lifecycle, DDL, auth, data, other), "Include failed", free text over summary and SQL. A source health strip
lists each source's state (ok / not available / error with code / last fetched). Empty: "Nothing changed in the last
7 days" with a "Load 30 days" action. Selecting a row fills the inspector with each source record: chctl argv
(redacted) + cwd + exit + error code + duration + "Copy command"; the Cloud activity fields; the DDL statement in a
selectable mono block with query_id, user, client, "Open in query tab" (on that target, not run) and "Copy".

## Data and commands

`cloud activity list --org-id O --from-date D --to-date D --json` (bare JSON array of `Activity`, camelCase as in
`clickhouse-cloud-api`'s `models/activity.rs`); `cloud activity get ID --org-id O --json` for the inspector's
"Refresh record". Fixtures: `fixtures/chctl/cloud-activity-list.json` (hand-written from the model: user, api with
`clickhousectl/0.5.0 (agent=claude-code)`, system, support), `fixtures/query/query-log-ddl.json`.

```rust
pub struct ActivityEvent { pub id: EventId, pub at: Ts /* µs since the epoch, UTC: no chrono in wb-core */, pub actor: Actor, pub confidence: Confidence,
    pub target: Option<TargetId>, pub kind: ActivityKind, pub summary: String, pub outcome: Outcome,
    pub sources: Vec<SourceRecord>, pub children: Vec<EventId>, pub session: Option<SessionId> }
pub enum Actor { You, Agent { id: String, session: Option<SessionId> }, Workbench, CloudConsole { user: Option<String> },
    ApiKey { key_id: String }, CloudSystem, CloudSupport, Unknown { hint: String } }
pub enum ActivityKind { Lifecycle, Ddl, Auth, Data, Other }
pub enum SourceRecord { Command(CommandRecord), Journal(JournalEntry), Cloud(CloudActivity), Ddl(DdlRow) } // the redacted record, for the inspector
pub struct ActivityStore; impl ActivityStore {
    pub fn query(&self, f: &ActivityFilter) -> Vec<&ActivityEvent>;          // newest first
    pub fn ingest(&mut self, batch: SourceBatch) -> IngestOutcome;          // attribution + dedup, returns new/merged ids
    pub fn health(&self) -> Vec<SourceHealth>;
    pub fn subscribe(&self) -> watch::Receiver<u64>; }                     // revision counter for views and WB-047
pub trait ActivitySource: Send { fn poll(&mut self, since: Watermark) -> BoxFuture<'_, Result<SourceBatch, SourceError>>; }
pub fn journal_tail(path: &Path, from_offset: u64) -> io::Result<(Vec<JournalEntry>, u64)>;  // used by WB-047
```

`JournalEntry` follows CHG-02's schema (decode with `#[serde(flatten)] extra` so field changes don't break it).

## UI

Element keys: `activity/list`, `activity/day/<yyyy-mm-dd>`, `activity/row/<event-id>`, `activity/filter/actor/<a>`,
`activity/filter/session/<id>`, `activity/filter/target`, `activity/filter/kind/<k>`, `activity/filter/failed`,
`activity/search`, `activity/sources`, `activity/source/<name>`, `activity/inspector`,
`activity/inspector/open-query`, `activity/empty`. Components: `Badge`, `SegmentedControl`/chips, `TextInput`,
`Tooltip`, the inspector pane. Scenes (FakeChctl + fixture query transport): `activity-populated` (3 days, every
actor kind, merged and child events), `activity-filtered-agent`, `activity-empty`, `activity-sources-degraded`
(journal missing, Cloud 403, one target without query_log access), `activity-inspector-ddl`,
`activity-inspector-cloud`, `fleet-recent-activity`.

## Acceptance criteria

- [ ] Attribution table test: one case per rule 1–8, plus precedence conflicts (journal says agent, UA says nothing;
      command log + journal for one invocation). Check: unit tests.
- [ ] Dedup tests: command log + journal → one event; chctl `service start` + Cloud `service_start` within 120 s →
      one event with two sources, at 121 s → two; same DDL on three replicas → one event. Check: unit tests.
- [ ] The DDL SQL above is built per target kind (plain vs `clusterAllReplicas`) with the watermark literal, and a
      decode test reads `query-log-ddl.json`. Check: unit tests.
- [ ] Cloud activity decode accepts unknown `type`/`actorType` values and missing optional fields. Check: decode test.
- [ ] No poll ever targets an idle/stopped Cloud service (FakeChctl `service get` says `idle`). Check: unit test on
      the scheduler asserting no transport call.
- [ ] Source failures (exit 4, 403, 497) show in `activity/sources` and back off; no toast, no auth flow.
      Check: `rune::Runtime` test + `--tree` on `activity-sources-degraded`.
- [ ] Day grouping in local time, newest first; inserting a live event keeps the viewport's top row. Check:
      `rune::Runtime` test.
- [ ] Filters combine (actor ∧ target ∧ kind ∧ text); the agent filter lists one chip per known session.
      Check: `rune::Runtime` test.
- [ ] Scripted walkthrough: a fixture journal entry from `agent:claude-code` + a DDL row on `default` appear as one
      linked event, and the inspector shows the statement. Check: `--script` with `--tree` marks.
- [ ] Scenes render and are reviewed (`--snap`).

## Out of scope

The file watcher and refresh-on-change (WB-047); writing the journal (CHG-02); Postgres DDL history; data-change
events (INSERT volumes) beyond the `Data` kind placeholder; persisting the timeline; exporting it.

## Files

- `workbench/crates/wb-core/src/activity/` — `mod.rs`, `store.rs`, `attribution.rs`, `dedup.rs`, `filter.rs`,
  `sources/{command_log,journal,cloud,query_log}.rs`.
- `workbench/crates/wb-chctl/src/models/activity.rs`; `fixtures/chctl/cloud-activity-list.json`;
  `fixtures/query/query-log-ddl.json`.
- `workbench/crates/wb-app/src/features/activity/` — `mod.rs`, `timeline.rs`, `filters.rs`, `inspector.rs`,
  `fleet_strip.rs`.
- Registration points: `features/mod.rs`, `actions.rs` (open Activity), `scenes.rs`, `wb-chctl/src/models/mod.rs`;
  the Service page's Activity tab and Fleet strip mount `activity::view_for(target)` (one line each in their files).

## Notes

- CHG-02 records `actor.id`, `session` (`CLICKHOUSECTL_SESSION`) and `invocation_id` (`CLICKHOUSECTL_INVOCATION_ID`);
  its JSON `log_comment` from `local client` and `cloud service query` (which makes rule 4 exact for agent DDL) and
  the actor in chctl's User-Agent are opt-in open questions there, not built here.
- Without CHG-02, agent DDL through `clickhousectl local client` is mostly Unknown or Inferred: `query_log` has no
  process or env information. That is the honest result and the UI must show it as such.
- Rule 3 needs WB-028's history store, which is not a dependency; without it rule 3 matches only `query_id`s the
  running session recorded.
- Cloud `query_log` on SharedMergeTree services: confirm `clusterAllReplicas('default', …)` is the right cluster
  name for the service and that `is_initial_query = 1` removes replicated DDL copies (check on a scratch service).

## Log

- 2026-11-07 — merged. `wb-core::activity` store (order-independent re-derivation, attribution rules with
  exact/inferred, dedup, filters, poller that never touches idle/stopped targets and backs off) over command log,
  CHG-02 journal (fallback "not available"), `cloud activity list` and DDL from `query_log` (HttpDirect only,
  `redact_sql`). Activity tab with day headers, filters, source health strip, inspector; same store on the Service
  page and Fleet "Recent activity". Cloud fixture shaped from one read-only run in the CLICKHOUSECTL_CLI org. Doc drift:
  `--to-date` is exclusive, time-zone-safe DDL SQL, outline "?" badge for inferred. Passed round 1.
