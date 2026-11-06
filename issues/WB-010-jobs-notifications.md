# WB-010 — `JobRunner`, jobs dock tab, toasts

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-core, wb-app | M | WB-003, WB-006 | WB-013, WB-014, WB-018, WB-019, WB-020 |

## Summary

Long operations (start a Cloud service, install a version, create a server) become `Job`s: a sequence of steps
that issue a chctl command and then poll a getter with backoff until the intended state, a failure state, or a
timeout. Jobs show in a **Jobs** dock tab and a toolbar indicator, end with a toast, follow contract rule 3
("unknown — re-check", never blind retry), and are listed again after a restart.

## Why

chctl has no `--wait` by design ([03-chctl-contract.md](../design/03-chctl-contract.md#rules-the-app-follows)
rules 2 and 3); the automation reference prescribes polling the getter. People need to see what is in flight and
how it ended, across tab switches and restarts ([01-architecture.md](../design/01-architecture.md#domain-model-wb-core)).

## User stories

- As an operator, I wake an idle service, switch tabs, and get a toast when it is running.
- As a builder, I quit while a service is starting; on relaunch the job is still there and finishes.

## Behaviour

- **Steps**: `Run` issues one invocation once. `PollUntil` repeats a read invocation and evaluates a
  serialisable `Check` on its JSON (a JSON pointer and value sets), with backoff 2 s → ×1.5 → cap 15 s
  (contract rule 2) and a timeout (default 10 min; create 20 min; local start 3 min).
- **Job states**: `Queued → Running { step } → Succeeded | Failed { error } | Unknown { reason } | Cancelled`.

  | Situation | Result |
  | --- | --- |
  | `Run` exit 0 | next step |
  | `Run` exit 1 with envelope | `Failed` with `code`/`message`/`details`; if `mutating`, the message adds "it may have partly applied" and offers **Re-check** |
  | `Run` exit 4 | `Failed { auth_required }` with "Sign in" (WB-016 action) |
  | `Run` timed out, cancelled, crashed, or interrupted by quit (mutating) | `Unknown` ("we don't know if it applied") with **Re-check** |
  | `PollUntil` value in `done` | next step / `Succeeded` |
  | `PollUntil` value in `failed` | `Failed` naming the state |
  | `PollUntil` transient error (`transport`, `timeout`, `rate_limited`, `http_5xx`) | keep polling with backoff; 5 in a row → `Unknown` |
  | `PollUntil` `resource_not_found` | per check: `not_found = Done` (delete jobs) or `Failed` |
  | `PollUntil` timeout | `Unknown` ("still `starting` after 10 min") with **Re-check** |

  **Re-check** runs the job's last `PollUntil` once (or a refresh of its target when there is none) and settles
  the job from what it sees; there is no "Retry" for mutating steps anywhere.
- **Cancel** (✕ on a running job) drops the in-flight invocation (kills it) and marks `Cancelled` before a
  mutating `Run` started, `Unknown` if it was in flight, `Cancelled` during polling (the change itself proceeds;
  the message says so).
- **Boost**: while a job runs on a target, the scheduler boosts that target's refresh kind (WB-006
  `Scheduler::boost`), and each successful poll's JSON is also applied to the inventory when it is a getter the
  inventory maps (`service get`).
- **Persistence**: on every state change, pending jobs are saved to `jobs.json` (WB-007) with their spec, step
  index, step start as wall-clock time, and attempt count; the last 20 finished jobs are kept for display. On
  start: a job that was in `PollUntil` resumes polling with its remaining timeout (wall clock); a job whose
  mutating `Run` had started becomes `Unknown` ("the app quit during this step"); a job that had not started its
  first `Run` becomes `Cancelled`. No mutating command is ever re-issued on restart.
- **Driver**: `JobRunner` is sans-IO like the scheduler: `tick(now, wall, driver)` submits due invocations and
  consumes completions, so headless runs (InlineDriver) are deterministic on the virtual clock.
- **Jobs dock tab** (`DockSpec` item `jobs`, title `Jobs` + running count badge): one row per job, newest first —
  status icon (spinner / ✓ / ✕ / ? / ⊘), title, target, current step label, elapsed, and per-row actions
  (Cancel, Re-check, Show commands). Selecting a row fills the inspector with steps, timings, the error envelope
  (message, expandable details, guidance as text) and `commands` = every invocation's display string.
- **Toolbar indicator** (`ToolbarSpec` trailing, `jobs/indicator`): "⟳ N jobs" while any run, hidden otherwise;
  click opens the dock on Jobs.
- **Toasts** (`rune_kit::ToastRegion` in the shell overlay layer, bottom-right): one per finished job;
  success auto-dismisses after 6 s (a `wake_after` deadline), failure and unknown stay until closed. Max three
  visible; older ones collapse into "+N more" that opens Jobs. Other features can raise toasts through
  `Toasts::push`.
- **M0 demo**: an action `jobs.demo` ("Debug: run a demo job"), enabled only on a fake chctl, runs
  `cloud service start` then polls `service get` through the `m0-demo.toml` `starting ×2 → running` sequence.

## Data and commands

Getters used by checks: `cloud service get ID --org-id O --json` (`/state`), `local clickhouse list --json` / `local postgres list --json` (by name),
`cloud postgres get` (later). Each job's commands come from the issue that defines the job.

```rust
// wb-core/src/jobs.rs
pub struct JobId(pub u64);
#[derive(Serialize, Deserialize)] pub struct JobSpec { pub title: String, pub target: Option<String> /* TargetId::key */, pub steps: Vec<StepSpec> }
#[derive(Serialize, Deserialize)] pub enum StepSpec {
    Run { label: String, inv: InvocationSpec },
    PollUntil { label: String, inv: InvocationSpec, check: Check, timeout_secs: u64 },
}
#[derive(Serialize, Deserialize)] pub struct InvocationSpec { pub args: Vec<String>, pub cwd: Option<PathBuf>, pub mutating: bool, pub timeout_secs: Option<u64> }
#[derive(Serialize, Deserialize)] pub struct Check { pub pointer: String, pub done: Vec<String>, pub failed: Vec<String>,
    pub not_found: NotFound, pub select: Option<Select> }
pub enum NotFound { Done, Failed }
pub struct Select { pub array_pointer: String, pub key: String, pub equals: String } // pick an element, e.g. a server by name
pub enum JobState { Queued, Running { step: usize, attempt: u32 }, Succeeded, Failed { error: JobError, maybe_applied: bool },
                    Unknown { reason: String }, Cancelled }
pub struct JobError { pub code: String, pub message: String, pub details: Option<String>, pub guidance: Vec<String> }
pub struct Job { pub id: JobId, pub spec: JobSpec, pub state: JobState, pub started: std::time::SystemTime,
                 pub history: Vec<StepRecord>, pub command_ids: Vec<u64> }
pub struct JobEvent { pub id: JobId, pub state: JobState } // for toasts
impl JobRunner {
    pub fn new(store: Option<Arc<dyn JobStore>>) -> Self;   // loads jobs.json and applies the restart rules (JobStore: WB-007's RawStore seam)
    pub fn start(&mut self, spec: JobSpec) -> JobId;
    pub fn cancel(&mut self, id: JobId); pub fn recheck(&mut self, id: JobId);
    pub fn tick(&mut self, now: AppTime, wall: std::time::SystemTime, d: &mut dyn Driver) -> Vec<JobEvent>;
    pub fn next_wake(&self, now: AppTime) -> Option<AppTime>;
    pub fn jobs(&self) -> impl Iterator<Item = &Job>; pub fn running(&self) -> usize;
    pub fn sync_inventory(&mut self, inv: &mut Inventory, now: AppTime) -> bool; // boost + apply `service get` polls
}
pub struct Backoff { pub initial: f64, pub factor: f64, pub cap: f64 } // 2.0, 1.5, 15.0

// wb-app/src/features/jobs/
pub struct Toasts { /* queue */ } impl Toasts { pub fn push(&mut self, t: ToastSpec); }
pub struct ToastSpec { pub key: String, pub title: String, pub body: Option<String>, pub kind: ToastKind, pub action: Option<(&'static str, &'static str)> }
pub enum ToastKind { Success, Failure, Unknown, Info }
```

## UI

Keys: `jobs/table`, `jobs/row/<id>`, `jobs/row/<id>/cancel`, `jobs/row/<id>/recheck`, `jobs/indicator`,
`jobs/empty`, `toast/<key>`, `toast/<key>/close`, `toast/more`. Scenes: `jobs-running` (demo job mid-poll),
`jobs-finished` (one each: succeeded, failed with envelope, unknown), `jobs-toasts` (three toasts + "+2 more"),
`jobs-empty`.

## Acceptance criteria

- [ ] Unit tests (sans-IO, FakeChctl + InlineDriver): every row of the situation table, including backoff
      timings 2, 3, 4.5, … capped at 15 s, and a poll timeout giving `Unknown`.
- [ ] Unit test: Re-check on `Unknown` issues exactly one read and no mutating command.
- [ ] Unit test: cancel during `Run` → `Unknown`; before → `Cancelled`; during poll → `Cancelled`.
- [ ] Unit test: restart rules — save mid-poll, reload: polling resumes with the remaining timeout; save mid-`Run`
      (mutating), reload: `Unknown`; `FakeChctl::calls()` shows no repeated mutating command.
- [ ] Unit test: a running job boosts its target's refresh kind and stops boosting when it ends.
- [ ] `rune::Runtime` test: `jobs.demo` → indicator shows "1 job" → after the sequence completes on the virtual
      clock a success toast appears and auto-dismisses 6 s later; `poll` is false in between when nothing changed.
- [ ] `--tree` assertion on `jobs-finished`: three rows with distinct status roles/labels; the unknown row has
      `jobs/row/<id>/recheck` and no retry control.
- [ ] `--snap` reviewed: four scenes.

## Out of scope

Specific jobs (each lifecycle issue defines its `JobSpec`), system notifications (`rune_mac` has them; later),
progress percentages (CHG-06).

## Files

`wb-core/src/jobs/{mod,spec,runner,check,persist}.rs`, `wb-app/src/features/jobs/{mod,dock,indicator,toasts,inspector}.rs`,
scene files. Registration points: `features/mod.rs` (+2), `actions.rs` (+3: `jobs.demo`, `jobs.show`,
`jobs.cancel-selected`), `scenes.rs` (+4), `state.rs` (+2: `jobs`, `toasts`).

## Notes

- Persisting `InvocationSpec` (not `Invocation`) keeps secrets out of `jobs.json`: a step that needs a secret
  re-reads it from the keychain (WB-048) when it runs, and a resumed job only ever re-runs reads.
- Wall-clock time is used only for restart arithmetic; everything else uses `AppTime` so headless runs are exact.
- As built: `Job` also carries `commands` (every distinct invocation's display string), `note`, `last_value` and
  `secs`; `JobRunner` adds `load(store, wall)` (tests), `job(id)`, `generation()` and `sync_inventory`, which the
  app's `poll` calls because `tick` doesn't see the scheduler or the store.
- `jobs.json` goes through `wb_core::jobs::JobStore`, a two-method stand-in for WB-007's `RawStore`; the app runs
  `JobRunner::new(None)` until WB-007 lands, then implements `JobStore` for its store.
- The runner needs its own driver (`Services::jobs_driver`): `Inventory::tick` drains every completion and drops ids
  it doesn't know. `Driver` has no cancel, so Cancel drops the in-flight result rather than killing the child; a
  `Driver::cancel` (WB-006) would let `TokioDriver` abort it.
- Until WB-009's `Action` registry exists, `features::jobs::ACTIONS` lists the three actions as plain fns.

## Log


- 2026-11-06 — merged. Landed: wb-core `jobs/` (serde `JobSpec`/`StepSpec`/`Check`, backoff, a sans-IO `JobRunner`
  covering the situation table, Cancel and a read-only Re-check, restart rules that never re-issue a write, the last
  20 finished jobs, `sync_inventory` boosting refresh); wb-app `features/jobs/` (Jobs dock tab, toolbar indicator,
  inspector with envelope and commands, bottom-right toasts capped at three, `Toasts::push`), four scenes, a Runtime
  demo-job test and a `--tree` test. `services.rs` gained a separate jobs driver. Left: `jobs.json` sits behind a
  `JobStore` seam and the three job actions aren't in the palette (both FU-02); Cancel drops the result but doesn't
  kill the child (no `Driver::cancel` yet, FU-02); "Sign in" waits for WB-016; m0-demo's `cloud service list` still
  says `events` is stopped, which fights the demo job's `get` (FU-02 fixture fix).
