# WB-019 — Cloud service start / stop / wake / scale / update / delete / reset password

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | M | WB-010, WB-017, WB-018, WB-022, WB-048 | WB-051 |

## Summary

The lifecycle actions for a Cloud ClickHouse service. Each runs a clickhousectl mutation and then a Job that polls
`cloud service get` (or waits for the service to disappear) until the intended state, a failure state or a
timeout. Destructive actions confirm first; delete and prod stops require typing the service name.

## Why

M1's demo: "wake an idle service". The Operator needs safe, visible operations on prod (principle 4) and the
Builder wants the command each one runs (principle 2). chctl deliberately returns when a change is accepted, so
the app must follow the state itself.

## User stories

- As an Operator, I wake `staging` and watch it go idle → awaking → running.
- As an Operator, I stop `prod-eu` only after typing `prod-eu`.
- As an Operator, I scale a service to 3 replicas of 32 GiB and the job ends when `get` reports those values.
- As a Builder, I delete a running test service and the app stops it first, then deletes it, then confirms it is gone.

## Behaviour

| Action | Enabled when `state` is | Command (always `--org-id O --json`) | Job ends when `get` reports | Fails on | Timeout | Confirm |
| --- | --- | --- | --- | --- | --- | --- |
| Start | `stopped` | `cloud service start ID` | `running` | `failed`, `terminated` | 15 min | none |
| Stop | `running`, `idle`, `degraded`, `partially_running` | `cloud service stop ID` | `stopped` or `idle` | `failed`, `terminated` | 15 min | simple; typed name if prod |
| Wake | `idle` | `cloud service wake ID` | `running` | `failed`, `stopped` | 10 min | none |
| Scale… | `running`, `idle`, `stopped` | `cloud service scale ID <changed flags>` | `running`, `idle` or `stopped` (then the scale check below) | `failed` | 15 min | simple, shows before → after; typed if prod |
| Update… | any except `terminating`, `softdeleting` | `cloud service update ID <changed flags>` | — (a single `Run`; its output is the updated service) | — | 60 s | simple; typed if prod |
| Reset password | `running`, `idle`, `stopped` | `cloud service reset-password ID` | — (response has the password) | — | 60 s | simple; typed if prod |
| Delete | any except `terminating`, `softdeleting` | stop step if needed, then `cloud service delete ID` | `get` → `resource_not_found`, or `state` `terminated`/`softdeleted` | `failed` | 20 min | typed name, always |

- **Where actions appear**: WB-009 `Action`s in section `"Cloud service"` (not `"Target"`: WB-012's local menu
  lists every `"Target"` action, so seven disabled Cloud items would join it), each `enabled` checking the selected target's
  kind and `state` per the table, `destructive` for stop, delete and reset. The Service page header (WB-017) shows
  Start, Wake, Stop and Scale (this issue appends their ids to WB-017's `HEADER_ACTIONS`); the sidebar context menu,
  the inspector and the palette show every applicable action.
- **Write ability**: when WB-016 reports `NeedsApiKey` or `SignedOut`, every action here is disabled with
  "Needs an API key — OAuth is read-only" and a "Use API key…" link.
- **One job per target**: while a lifecycle job runs on a service, its other lifecycle actions are disabled.
  The job's Cancel is labelled "Stop watching": it ends polling only; the Cloud operation continues.
- **Jobs** (WB-010 `JobSpec`, `target` = `TargetId::key()`, built by `job_for(action, &Service, form)`): a `Run`
  of the mutation, then a `PollUntil` on `cloud service get ID --org-id O --json` with the `Check` from the table
  (`pointer: "/state"`, `done`, `failed`, `timeout_secs`). The mutation's own JSON (`start`, `stop`, `wake`,
  `scale`, `update` print the service object) is applied to the inventory at once. WB-010 handles backoff,
  boosts, persistence across restarts, Re-check and Unknown. While a job polls a service, WB-017's page poll for
  it defers to the job.
- **Scale check**: `PollUntil` `/state` done `running`, `idle`, `stopped`. When it succeeds, `scale_mismatch(
  &requested, &Service)` compares the requested fields with the last `get`; a difference becomes a warning on the
  job result ("Requested 32 GiB, service reports 16 GiB"), not a failure.
- **Scale dialog**: prefilled from the current service — autoscaling mode, vertical memory min/max and
  `numReplicas`, or horizontal `minReplicas`/`maxReplicas` and per-replica memory, idle scaling and idle timeout,
  and the instance profile shown read-only when the service has one (`cloud service scale` has no `--profile` at
  0.5.x). Validation as in WB-018 (memory multiples of 4, ≥ 8; replicas 1–50). Only changed fields become flags
  (`--min-replica-memory-gb`, `--max-replica-memory-gb`, `--num-replicas`, `--min-replicas`, `--max-replicas`,
  `--autoscaling-mode`, `--idle-scaling`, `--idle-timeout-minutes`); no change → Apply disabled.
- **Update dialog**: rename (`--new-name`), add IP allow rows (`--add-ip-allow CIDR[=DESC]`), remove existing
  entries (checkbox per `ipAccessList` entry → `--remove-ip-allow SOURCE`), release channel (`--release-channel`),
  add tags (`--add-tag`) or remove tags (`--remove-tag`) — not both in one update (chctl rejects it; the dialog
  says "Add and remove tags in separate updates"), MySQL endpoint (`--enable-endpoint mysql` /
  `--disable-endpoint mysql`). Removing the last allow entry warns that an empty list is not "closed" — check the
  result's `ipAccessList`.
- **Delete**: the dialog states what is lost: "Deletes <name> (<id>) in <provider>/<region> and all its data.
  Its endpoints stop working. clickhousectl also removes Query API keys it stored for it." It requires typing the
  name. Steps: if `state` is `running`, `idle` or `starting` when the job is built, `Run` `cloud service stop ID`
  and `PollUntil` `/state` ∈ `stopped`, `idle`; then `Run` `cloud service delete ID`; then `PollUntil` `get` with
  `done: ["terminated", "softdeleted"]`, `not_found: Done`. It never uses `--force` (that blocks inside chctl for
  minutes with progress on stderr). A conflict (`http_4xx`) on delete shows the envelope message and "Stop it
  first". On success the target's keychain entry is deleted (WB-048) and its env tag kept (WB-022 keeps tags).
- **Reset password**: confirm "Existing connections that use the old password will fail to authenticate." Then a
  direct mutating invocation (not a job: its output is needed and there is nothing to poll); the `{ password }`
  response opens WB-018's `secret_reveal`; "Save to keychain" replaces an existing entry for the
  target (it says "Replace saved password"). `--new-password-hash` is not used.
- **Failures** (rule 3):
  - exit 1 envelope on the mutation (`http_4xx`, `http_5xx`, `rate_limited`, `other`): job failed with `message`
    and "Copy command"; nothing is retried. `resource_not_found` → the service is gone; remove it from the store.
  - `timeout` / `transport` on the mutation: job state "Unknown — re-check" with "Re-check", which runs one `get`
    and resumes polling if the state shows the change was accepted; it never re-sends the mutation.
  - poll timeout: "Still <state> after <n> min" with Re-check and Stop watching.
  - exit 4: WB-016's handler; the job ends "needs API key" or "sign in again".
- **Confirmation levels** come from WB-022's `confirmation_for(action, target)`; this issue declares Delete as
  always typed for Cloud services. WB-049 later adds more rules without changing these call sites.

## Data and commands

- `cloud service start|stop|wake ID --org-id O --json` → `Service`.
- `cloud service scale ID [flags] --org-id O --json` → `Service`.
- `cloud service update ID [flags] --org-id O --json` → `Service`.
- `cloud service delete ID --org-id O --json` → the delete response (decoded loosely as `serde_json::Value`).
- `cloud service reset-password ID --org-id O --json` → `{ password }`.
- `cloud service get ID --org-id O --json` (WB-006's `cloud_services::Service`, with WB-017's added fields) for polling; `resource_not_found` envelope = gone.
- All mutations `mutating: true`, cwd = `cloud_cwd()`.
- `pub fn scale_args(current: &Service, form: &ScaleForm) -> Result<Vec<String>, Vec<FieldError>>`,
  `update_args(current, form)`, `job_for(action, &Service, form) -> JobSpec` (uses WB-010's `StepSpec`/`Check`) and
  `scale_mismatch(..)` — pure, unit-tested against the table above.

## UI

- `Button`s in the page header, `Menu` items, `Dialog`s for scale, update, delete and reset, `Field`/`TextInput`,
  `SegmentedControl` (mode), `Checkbox` rows, WB-022's typed-confirm widget, WB-018's `secret_reveal`, `Toast`s.
- Keys: `cloud_lifecycle/start`, `/stop`, `/wake`, `/scale`, `/update`, `/reset-password`, `/delete` (buttons and
  menu items share the action id); `cloud_lifecycle/scale-dialog`, `/scale-dialog/{mode,min-mem,max-mem,replicas,
  min-replicas,max-replicas,idle,idle-timeout,profile,apply}`; `cloud_lifecycle/update-dialog`,
  `/update-dialog/{name,ip-add,ip-add/description,ip-remove/<i>,channel,tag-add,tag-remove/<i>,mysql,apply}`;
  the delete (and every other) confirmation is WB-022's dialog, keyed `env_tags/confirm` (`…/typed`, `…/ok`);
  `cloud_lifecycle/job/<target>`.
- Scenes: `cloud-lifecycle-actions-running`, `-idle`, `-stopped`, `cloud-scale-dialog`, `cloud-update-dialog`,
  `cloud-delete-confirm`, `cloud-job-waking`, `cloud-job-unknown`.

## Acceptance criteria

- [ ] `job_for` builds the steps and `Check` of every row of the table, including `stop` ending at `idle` and
      delete's conditional stop — unit tests asserting on `JobSpec`.
- [ ] `scale_args` emits only changed flags; mode change adds `--autoscaling-mode`; invalid memory is a field
      error — unit tests. `update_args` rejects add + remove tags together — unit test.
- [ ] Scenario `cloud-wake-ok` (`wake` → `awaking`; `get`: `awaking`, `awaking`, `running`): the job ends done and
      the row goes amber → green — scripted walkthrough with marks.
- [ ] Scenario `cloud-stop-prod` (target tagged prod): Stop opens the typed confirmation; Confirm stays disabled
      until `prod-eu` is typed; then `cloud service stop <id> --org-id <org> --json` runs — `rune::Runtime` test.
- [ ] Scenario `cloud-delete-running`: the job runs `stop`, polls to `stopped`, runs `delete`, and ends when `get`
      returns `resource_not_found`; the row is gone; `--force` never appears — test on recorded argv.
- [ ] Scenario `cloud-start-timeout` (`start` → `timeout`): job shows "Unknown — re-check"; Re-check issues a
      `get`, never a second `start` — test on recorded argv.
- [ ] Scenario `cloud-reset-password`: the reveal dialog opens with the fixture password; Save replaces the
      keychain entry — `rune::Runtime` test with a fake keychain.
- [ ] Scenario `cloud-lifecycle-readonly` (OAuth): every action is disabled with the API-key tooltip — `--tree`.
- [ ] While a job runs on a target its other actions are disabled; "Stop watching" ends the job without any chctl
      call — `rune::Runtime` test.
- [ ] Scenes reviewed — `--snap`.

## Out of scope

- Scaling schedules, upgrade windows, private endpoints, query endpoints, backups, TDE key rotation, settings
  (WB-039). Waking automatically before a query (the query path, WB-024/WB-025).

## Files

- `workbench/crates/wb-app/src/features/cloud_lifecycle/` (new): `mod.rs`, `actions.rs`, `jobs.rs`,
  `scale.rs`, `update.rs`, `delete.rs`, `reset_password.rs`, `scenes.rs`.
- `workbench/crates/wb-chctl/src/models/cloud_service_ops.rs` (new: `PasswordReset`, `DeleteResponse`) + one line
  in `models/mod.rs`.
- Fixtures (new under `fixtures/chctl/`): `cloud-service-start.json`, `cloud-service-stop.json`,
  `cloud-service-wake.json`, `cloud-service-scale.json`, `cloud-service-update.json`, `cloud-service-delete.json`,
  `cloud-service-reset-password.json` (sentinel password), `cloud-service-get.{stopping,awaking,scaled}.json`
  (WB-005 has `running`, `idle`, `starting`, `stopped`).
- Scenarios (new): `cloud-wake-ok`, `cloud-start-ok`, `cloud-stop-prod`, `cloud-scale-ok`, `cloud-delete-running`,
  `cloud-start-timeout`, `cloud-reset-password`, `cloud-lifecycle-readonly`.
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`.

## Notes

- The typed confirmation comes from WB-022, since WB-049 lands after this issue. The password reveal is WB-018's
  widget. Keychain writes use WB-048.
- chctl's own `delete --force` treats `stopped` or `idle` as stopped before deleting; this issue mirrors that.
- An idle service also wakes on its own when queried; Wake is the explicit path.

## As built

- Action ids `cloud.start`, `cloud.wake`, `cloud.stop`, `cloud.scale`, `cloud.update`, `cloud.reset-password`,
  `cloud.delete`. The Cloud row's context menu (`cloud_lifecycle/menu`, right-click or ⇧F10) is this feature's
  overlay; WB-017's `sidebar.rs` gained the one `on_secondary_press` line that opens it. Inspector buttons are keyed
  `cloud_lifecycle/inspector/<verb>` (rune-kit `MenuItem`s take no keys), shown for every applicable action WB-017's
  inspector row doesn't already show; disabled ones carry their reason as `help`.
- `job_for(op, org, &Service, flags, cwd)`: the org is a parameter (a `Service` doesn't carry it), and `scale_args` /
  `update_args` take it too. Delete reads the state when the confirmation resolves.
- The mutation's JSON reaches the inventory through a tap on the jobs driver (`jobs::Tap`, as WB-013's), which also
  keeps each service's last `get` for the scale check.
- chctl's own `timeout`/`transport` envelopes (exit 1) end a WB-010 `Run` as `Failed { maybe_applied }`, not
  `Unknown`; the job panel shows those as "Unknown — re-check". Re-check is WB-010's (one `get`); when it reads an
  accepted state (`starting`, `stopping`, `awaking`, …) this feature starts a poll-only job that keeps watching.
- `secret_reveal` gained `replacing` ("Replace saved password" when the keychain already holds one).
- Extra fixtures: `cloud-service-stop.analytics.json`, `cloud-service-get.analytics-{stopping,stopped}.json`,
  `cloud-service-list.{staging-awaking,staging-running,prod-eu-stopping,prod-eu-scaled,analytics-stopping,
  analytics-deleted}.json`. Extra scenes: `cloud-lifecycle-readonly`, `cloud-reset-password`.

## Log


- 2026-11-06 — merged. Landed: `features/cloud_lifecycle/` — start, wake, stop, scale, update, reset-password and
  delete for Cloud services, each disabled with a reason (OAuth read-only first, then a running job, then the state
  rule). `job_for` builds every job; delete stops a running/idle/starting service first and never passes `--force`.
  Pure `scale_args`/`update_args`/`scale_mismatch` (mismatch is a warning). Timeout/transport mutations show
  "Unknown — re-check" and block further actions until one `get` re-check. Reset password opens WB-018's
  `secret_reveal` (new "Replace saved password" mode). Cloud row context menu (`cloud_lifecycle/menu`), inspector
  actions and job panel. `PasswordReset`/`DeleteResponse` models, 8 FakeChctl scenarios; no Cloud command run for
  real. Doc drift fixed: action section is "Cloud service" (not "Target", which WB-012's local menu lists);
  `cloud service scale` has no `--profile` at 0.5.x, so the profile is read-only; delete polls `get`; contract
  rows for `delete`/`reset-password` output. Left: WB-010's runner maps chctl's own `timeout`/`transport` envelope
  to `Failed`, so the Jobs dock row shows ✕ where this feature shows Unknown (FU-07); `jobs.recheck` toast action
  still unregistered (FU-02). Verifier passed round 1.
