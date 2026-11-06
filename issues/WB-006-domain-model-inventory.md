# WB-006 — Domain model, `InventoryStore`, refresh scheduler

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-core, wb-app | M | WB-004 | WB-007, WB-010, WB-011, WB-012, WB-017, WB-021, WB-022, WB-024-b, WB-039, WB-044, WB-047, WB-048, WB-052 |

## Summary

Add the domain types from [01-architecture.md](../design/01-architecture.md#domain-model-wb-core) (`TargetId`,
`Target`, `Status`, …), the chctl models they are mapped from, an `InventoryStore` that merges refreshes by id,
and a sans-IO refresh scheduler with visibility-aware cadence and backoff. Wire it into `wb-app`: start the Tokio
runtime after the first frame, pick real or fake chctl, and land results in `poll`.

## Why

The sidebar, fleet, map and pickers all read one inventory ([00-vision.md](../design/00-vision.md) item 1), and
principle 7 says status comes from chctl, refreshed, not remembered.

## User stories

- As a builder, my servers' dots change within 5 s of starting or stopping one outside the app.
- As anyone, a hidden window runs no chctl commands; showing it refreshes at once.

## Behaviour

- **Models** (`wb-chctl/src/models/`, `#[serde(default)]` on optionals and `#[serde(flatten)] extra` maps):
  `local_servers::ServerList { servers, total_servers, total_running_servers, project_scope, guidance }` and
  `ServerEntry { name, running, pid, version, http_port, tcp_port, project, engine, container_id }` (shared by
  `local clickhouse list [--global]` and `local postgres list`); `cloud_orgs::Org { id, name }`
  (`cloud org list --json`); `cloud_services::Service { id, name, state, provider, region, clickhouseVersion,
  numReplicas, minReplicas, maxReplicas, replicaMemoryGb, minReplicaMemoryGb, maxReplicaMemoryGb, profile,
  idleScaling, idleTimeoutMinutes, isReadonly, endpoints[{ protocol, host, port, username }] }` (`cloud service
  list --json` is a bare array; `get` one object). There is no `tier` field: chctl builds the Cloud API library
  without `deprecated-fields` ([03-chctl-contract.md](../design/03-chctl-contract.md)).
  `state` decodes to `CloudState` with `Other(String)` for unknown values (contract rule 5).
- **Mapping** (pure functions, one per source):

  | Source | `TargetId` | `Status` | Endpoints / facts |
  | --- | --- | --- | --- |
  | local entry, `engine = "clickhouse"` | `LocalClickHouse { project, name }` (project = cwd of the call, or `project` for `--global`) | `running` → Running, else Stopped | `http_port` → Http, `tcp_port` → Native on `localhost`; pid |
  | local entry, `engine = "postgres"` | `LocalPostgres { project, key: pg_key(name, version) }` (`<name>-pg<major>`, chctl's own on-disk key; display name `<name>`) | same | `tcp_port` → Postgres; version without the `postgres:` prefix |
  | Cloud service | `CloudService { org, id }` | running→Running, stopped→Stopped, starting→Starting, stopping→Stopping, idle→Idle, awaking→Awaking, provisioning→Provisioning, partially_running/degraded→Degraded, failed→Failed, terminating/softdeleting→Stopping (+`facts.lifecycle`), terminated/softdeleted→removed, `Other(s)`→Unknown (+`facts.raw_state = s`) | endpoints by protocol (https, nativesecure, mysql); replicas, memory, profile, idle settings; provider/region in `Location::Cloud` |

  `env` is left `None`; WB-022 applies tags. `source` names the command (`Source::LocalClickHouseList`, …).
  `pg_key(name, version)` lives in `map`: `("default", "postgres:17-alpine")` → `default-pg17`; WB-015 uses it.
- **`InventoryStore`**: `BTreeMap<TargetId, Target>`. `apply(Update)` replaces everything inside the update's
  `Scope` (targets in the scope but not in the update are removed; targets outside it are untouched) and returns
  `Changes { added, removed, changed }`. A target whose visible fields are equal is not "changed", and
  `last_refreshed` alone never counts, so an unchanged refresh returns empty `Changes` and `poll` returns false.
  `generation()` increments only on non-empty changes (`health_generation()` on any scope-health change).
  Ownership between overlapping lists: a project's lists own that project's targets; `--global` owns only what it
  alone found, never overwrites a project-owned target, and a project list adopts a global one with the same id.
- **Failures**: `apply_failure(scope, &ChctlError, now)` keeps the scope's targets and data and sets
  `ScopeHealth::Stale { since, code }`. `AuthRequired` on a Cloud scope sets `ScopeHealth::AuthRequired` and the
  scope's statuses to Unknown ("? auth needed"). Three consecutive failures of a local scope set its statuses to
  Unknown. Remote scopes are WB-021's (Unreachable).
- **Project refresh**: `LocalProject(p)` runs `local clickhouse list --json` and `local postgres list --json`
  separately (cwd = `p`), never `local status --json`, which fails whole with `docker_unavailable` when Docker is
  down and would hide the ClickHouse rows. Each command is its own source with its own in-flight flag, backoff and
  scope (`Scope::LocalProject { project, engine }`), so a failed Postgres list never touches ClickHouse rows. The
  Postgres source caps its backoff at 30 s on `docker_unavailable` (WB-015).
- **Scheduler** (sans-IO, time is `AppTime` seconds from `poll`, virtual when headless):

  | Kind | Focused | Visible, unfocused | Hidden |
  | --- | --- | --- | --- |
  | `LocalProject(p)` | 5 s | 15 s | paused |
  | `LocalGlobal` (WB-012: process discovery is slow; 20 s timeout) | 15 s | 60 s | paused |
  | `CloudOrgs`, `CloudServices { org }` | 30 s | 90 s | paused |
  | boosted (a target under a job) | 2 s rising to 5 s | same | paused |

  Hidden → focused/visible makes every watched kind due immediately. A kind is never in flight twice. On failure
  the interval doubles per consecutive failure, capped at 60 s (local) and 300 s (Cloud), reset on success.
  `AuthRequired` pauses all Cloud kinds until `resume_cloud()` (WB-016 calls it after login). `refresh_now(kind)`
  makes it due regardless of backoff. `next_wake(now)` gives the earliest due time for `Tx::wake_after`.
- **Drivers**: `TokioDriver` runs invocations on the Tokio runtime and wakes the UI through a callback;
  `InlineDriver` answers synchronously with `FakeChctl::respond_now` during `poll`. Headless runs always use
  `InlineDriver`, so a scene or script sees the same tree every run.
- **App wiring** (`wb-app/src/services.rs`): in `AppSpec::setup` keep the waker; in `App::on_ready` (after the
  first frame, [D-11](../design/04-decisions.md)) build a multi-thread Tokio runtime (2 workers), run `locate`,
  and create `ChctlRunner` + `TokioDriver`, or the fake from `WB_FAKE_CHCTL` (WB-005). Until WB-011 the app
  watches `LocalGlobal` (WB-012: only while "all projects" is open), `CloudOrgs` (then `CloudServices` per org found) and the process cwd as a project.
  `App::on_focus` and `AppHandle::is_visible()` feed `set_visibility`.
- Large inventories: 500 targets map and merge in < 2 ms (unit-tested), so `poll` stays far under 8 ms.

## Data and commands

`local clickhouse list --json` and `local postgres list --json` (cwd = project), `local clickhouse list --global
--json`, `cloud org list --json`, `cloud service list --org-id O --json`, `cloud service get ID --org-id O --json`
(Cloud commands run in WB-016's `cloud_cwd()`).

```rust
pub enum TargetId { LocalClickHouse { project: PathBuf, name: String }, LocalPostgres { project: PathBuf, key: String /* <name>-pg<major> */ },
                    CloudService { org: String, id: String }, CloudPostgres { org: String, id: String }, Remote { id: Uuid } }
impl TargetId { pub fn key(&self) -> String; pub fn from_key(s: &str) -> Option<TargetId>; }
// key(): "<kind>:<part>[:<part>]", kind ∈ local-clickhouse | local-postgres | cloud-service | cloud-postgres | remote,
// each part percent-encoded for `%`, `:` and `/` so the key is safe inside a Rune element key
// (Rune's find/scripts treat `/` as a path separator). e.g. "local-clickhouse:%2Fhome%2Fuser%2Facme:default".
pub enum Engine { ClickHouse, Postgres }
pub enum Location { Local { project: PathBuf }, Cloud { provider: String, region: String }, Remote { group: String } }
pub enum EnvTag { Dev, Test, Staging, Prod, Custom(String) }
pub enum Status { Running, Stopped, Starting, Stopping, Idle, Awaking, Provisioning, Degraded, Failed, Unknown, Unreachable }
pub enum Protocol { Http, Https, Native, NativeTls, MySql, Postgres }
pub struct Endpoint { pub protocol: Protocol, pub host: String, pub port: u16, pub tls: bool, pub username: Option<String> }
pub struct TargetFacts { pub pid: Option<u32>, pub replicas: Option<i64>, pub replicas_range: Option<(i64, i64)>,
    pub memory_gb: Option<(f64, f64)>, pub profile: Option<String>, pub idle_scaling: Option<bool>, pub idle_timeout_min: Option<f64>,
    pub read_only: Option<bool>, pub lifecycle: Option<String>, pub raw_state: Option<String> }
pub enum Source { LocalClickHouseList, LocalPostgresList, LocalGlobal, CloudServiceList, CloudServiceGet, Remote }
pub struct Target { pub id: TargetId, pub display_name: String, pub kind: Engine, pub location: Location,
    pub env: Option<EnvTag>, pub status: Status, pub version: Option<String>, pub endpoints: Vec<Endpoint>,
    pub facts: TargetFacts, pub last_refreshed: AppTime, pub source: Source }

pub type AppTime = f64;
pub enum Scope { LocalProject { project: PathBuf, engine: Engine }, LocalGlobal, CloudOrg(String), CloudService { org: String, id: String }, Remote(Uuid) }
pub struct Update { pub scope: Scope, pub targets: Vec<Target>, pub at: AppTime }
pub struct Changes { pub added: Vec<TargetId>, pub removed: Vec<TargetId>, pub changed: Vec<TargetId> }
pub enum ScopeHealth { Fresh, Stale { since: AppTime, code: String }, AuthRequired }
impl InventoryStore {
    pub fn apply(&mut self, u: Update) -> Changes; pub fn apply_failure(&mut self, s: &Scope, e: &ChctlError, now: AppTime) -> Changes;
    pub fn get(&self, id: &TargetId) -> Option<&Target>; pub fn iter(&self) -> impl Iterator<Item = &Target>;
    pub fn health(&self, s: &Scope) -> ScopeHealth; pub fn generation(&self) -> u64; pub fn health_generation(&self) -> u64;
}
pub mod map { pub fn local(project: &Path, l: &ServerList, at: AppTime) -> Vec<Target>;
              pub fn pg_key(name: &str, version: &str) -> String;
              pub fn local_global(l: &ServerList, at: AppTime) -> Vec<Target>;
              pub fn cloud_service(org: &str, s: &Service, at: AppTime) -> Option<Target>;
              pub fn cloud_service_get(org: &str, s: &Service, at: AppTime) -> Option<Target>; /* Source::CloudServiceGet */ }

pub enum RefreshKind { LocalProject(PathBuf), LocalGlobal, CloudOrgs, CloudServices { org: String }, Remote(Uuid) }
pub enum Visibility { Focused, Visible, Hidden }
pub struct Cadence { pub local: f64, pub local_unfocused: f64, pub cloud: f64, pub cloud_unfocused: f64,
                     pub boost_min: f64, pub boost_max: f64, pub local_backoff_cap: f64, pub cloud_backoff_cap: f64 }
impl Scheduler {
    pub fn new(c: Cadence) -> Self; pub fn watch(&mut self, k: RefreshKind); pub fn unwatch(&mut self, k: &RefreshKind);
    pub fn set_visibility(&mut self, v: Visibility, now: AppTime); pub fn boost(&mut self, k: RefreshKind, until: AppTime);
    pub fn due(&mut self, now: AppTime) -> Vec<RefreshKind>; pub fn completed(&mut self, k: &RefreshKind, ok: Result<(), &ChctlError>, now: AppTime);
    pub fn refresh_now(&mut self, k: &RefreshKind); pub fn resume_cloud(&mut self); pub fn next_wake(&self, now: AppTime) -> Option<AppTime>;
    // A kind runs one Lane per command (a project: ClickHouse and Postgres), each with its own in-flight flag and backoff.
    pub fn due_lanes(&mut self, now: AppTime) -> Vec<Lane>; pub fn completed_lane(&mut self, l: &Lane, ok: Result<(), &ChctlError>, now: AppTime);
}
pub struct Lane { pub kind: RefreshKind, pub engine: Option<Engine> /* LocalProject lanes only */ }
pub struct Request { pub id: u64, pub inv: Invocation }
pub struct Completion { pub id: u64, pub result: Result<Output, ChctlError> }
pub trait Driver: Send { fn submit(&mut self, r: Request); fn drain(&mut self) -> Vec<Completion>;
                         fn cancel(&mut self, id: u64) {} /* TokioDriver aborts the task, killing the child (FU-02) */ }
pub struct Inventory { pub store: InventoryStore, pub scheduler: Scheduler, pub orgs: Vec<Org>, pub orgs_health: ScopeHealth,
                       pub cloud_cwd: Option<PathBuf> /* + in-flight map */ }
impl Inventory { pub fn tick(&mut self, now: AppTime, d: &mut dyn Driver) -> bool;  // submit due, drain, map, apply
                 pub fn prime(&mut self, fake: &Arc<FakeChctl>, now: AppTime) -> bool; } // tick on an InlineDriver (scenes)
```

## UI

None visible; `AppState` gains `pub inventory: wb_core::Inventory` and `pub services: Services` (registration
point `state.rs`). Scenes that need targets call `services::prime(s, "m0-demo.toml", "/home/user/acme")`, which
lands the scenario through `respond_now` + `map` before the first frame. Until the sidebar rows exist (WB-012,
WB-017) the inventory shows only as a zero-size polite live region, `services/status` (role `status`), labelled
e.g. "Inventory: 6 targets, 3 running · Cloud: Acme Example": read by screen readers and asserted in `--tree`.

## Acceptance criteria

- [ ] Decode test per fixture: `local-clickhouse-list.{empty,populated}`, `local-postgres-list.populated`,
      `local-clickhouse-list-global.populated`,
      `cloud-org-list`, `cloud-service-list`, `cloud-service-get.*`; a fixture with an extra unknown field and an
      unknown `state` still decodes.
- [ ] Unit tests for every row of the mapping table, including `terminated` removal and `Other(s)` → Unknown;
      no mapped `TargetFacts` carries a tier.
- [ ] Unit test: `pg_key` handles `postgres:17`, `postgres:17-alpine`, `postgres:18.1`.
- [ ] Unit test: a `docker_unavailable` failure of the Postgres source marks only `Scope::LocalProject { engine:
      Postgres }` stale; the project's ClickHouse targets and their health are unchanged.
- [ ] Unit tests: `TargetId::key`/`from_key` round-trip for every variant, including names and paths with `:`, `%` and `/`; no key contains `/`.
- [ ] Unit tests: merge by scope (remove-missing inside, untouched outside); identical refresh → empty
      `Changes` and unchanged `generation`.
- [ ] Unit tests: scheduler cadence table, hidden → nothing due for 600 s, show → all due, backoff doubling and
      cap, reset on success, AuthRequired pause and `resume_cloud`, no double in-flight.
- [ ] Unit test: 500 targets map + apply in < 2 ms (release-mode test, `#[ignore]` in debug).
- [ ] `rune::Runtime` test in wb-app with `InlineDriver` on `m0-demo.toml`: after `frame()`s covering 6 virtual
      seconds, `FakeChctl::calls()` shows exactly two `local clickhouse list` and two `local postgres list` calls
      and no `local status`; `poll` returned false on frames with no new data.

## Out of scope

Projects UI (WB-011), env tags (WB-022), Cloud Postgres mapping (WB-020), remotes (WB-021), journal/fs watching
(WB-047), sidebar rows (WB-012, WB-017).

## Files

`wb-core/src/{model,target_id,inventory,scheduler,driver,map}.rs`, `wb-chctl/src/models/{local_servers,cloud_orgs,cloud_services}.rs`,
`wb-core/src/refresh.rs` (`Inventory`), `wb-app/src/services.rs`. Registration points: `wb-chctl/src/models/mod.rs` (+3),
`state.rs` (+2), `features/mod.rs` (+1: `services::FEATURE`, whose `poll` steps the inventory), and `main.rs`
(`mod services`, `setup`, `services::preflight()` → exit 2, `services::install(App::new(spec))`).

## Notes

- `Target.env` is `Option<EnvTag>` (untagged allowed) and `Status::Unknown` carries the raw value in
  `facts.raw_state`; both are small departures from the architecture sketch.
- Rune reports minimized and occluded windows as visible; this issue treats them as `Visible`. Check Rune for an
  occlusion signal (`FrameEncoded::outcome() == Skipped`) if WB-052 shows polling while covered.
- CHG-05 would replace the per-command state mapping with one vocabulary.

## Log


- 2026-11-06 — merged. Landed: wb-chctl models `local_servers`, `cloud_orgs`, `cloud_services` (with
  `CloudState::Other`); wb-core `model`, `target_id` (percent-encoded keys, never `/`), `map` (every mapping-table row),
  `InventoryStore` (merge by scope; `--global` never overwrites a project target; Stale/Unknown rules; Docker down marks
  only the Postgres scope), `Scheduler` (cadences, hidden pause, backoff caps, boost, auth pause, one lane per command),
  `InlineDriver`/`TokioDriver`, `Inventory`. wb-app `services.rs`: `WB_FAKE_CHCTL` preflight (invalid → exit 2),
  headless defaults to `empty.toml`, a 2-worker Tokio runtime in `on_ready`, the `services` feature's `poll`, `prime`
  for scenes, and a zero-size `services/status` live region. Runtime test: 6 virtual seconds on m0-demo issue exactly
  two `local clickhouse list` and two `local postgres list`, no `local status`, and `poll` stays false at rest.
  `tests/fake_scenario.rs` now asserts the m0-demo inventory label. Doc fixes in this issue and `Target.last_refreshed:
  AppTime` in 01. Left: the windowed start path (locate + real runner) has no automated test; command records drop
  until WB-008; `cloud_cwd` until WB-016; remotes until WB-021.
