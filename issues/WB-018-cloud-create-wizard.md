# WB-018 — Cloud service create wizard

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | M | WB-017, WB-010 | — |

## Summary

A wizard that builds a `cloud service create` command from real options (organization, provider, region,
autoscaling, replicas, memory, idle, IP allow list, release channel, tags), shows the exact command before running
it, reveals the one-time password with an offer to store it in the keychain, and follows the new service as a Job
until it is running.

## Why

Vision item 2. The Builder ships local work to Cloud; the create flags are many and some have traps (no
`--ip-allow` means open to the internet; the password is printed once). The wizard makes the traps explicit and
still teaches the CLI.

## User stories

- As a Builder, I create `analytics-staging` in `aws/eu-west-1` with 2 replicas, idle after 15 min, open only to
  my office CIDR, and copy the command for my runbook.
- As a Builder, I save the generated password to the keychain so the query tab can use it later.
- As an Operator signed in with OAuth, I see that creating needs an API key before I fill in the form.

## Behaviour

- **Open** from the org section's "+" (`cloud.create`), the empty-org row, the palette, or the Fleet empty state.
  If WB-016's `write_ability()` is `NeedsApiKey` or `SignedOut`, the wizard opens with a banner and Create disabled
  ("Creating a service needs an API key" + "Use API key…").
- **Steps** (one `Dialog`, width 640, steps as a `SegmentedControl`; Back/Next; every step validates inline):

| Step | Field | Flag | Rules |
| --- | --- | --- | --- |
| Basics | Name | `--name` | required, trimmed |
| | Organization | `--org-id` | Select of known orgs; preselected from the section it was opened from |
| | Provider | `--provider` | `aws` (default), `gcp`, `azure` |
| | Region | `--region` | Combobox filtered by provider (list in Notes), free text accepted (server validates) |
| Size | Autoscaling | `--autoscaling-mode` | `vertical` (default, flag omitted) / `horizontal` |
| | Replicas (vertical) | `--num-replicas` | blank = server default; 1–50; hint "the first service in a warehouse needs at least 2" |
| | Memory per replica (vertical) | `--min-replica-memory-gb`, `--max-replica-memory-gb` | multiples of 4, min ≥ 8, min ≤ max, max ≤ 356; hint at > 120 "unpaid organizations allow up to 120" |
| | Replicas (horizontal) | `--min-replicas`, `--max-replicas` | 1–50, min ≤ max |
| | Memory per replica (horizontal) | both memory flags, equal | one field, multiple of 4, ≥ 8 |
| | Instance profile | `--profile` | Select from `cloud service profile list --region R --org-id O --json` (`profile`, `cpuCores`, `memoryGi`); hidden when the list is empty or the call fails (enterprise/BYOC only) |
| Idle | Scale to zero when idle | `--idle-scaling` | on by default (flag omitted); off → `--idle-scaling false` |
| | Idle after (minutes) | `--idle-timeout-minutes` | blank = server default; ≥ 5 |
| Network | Access | `--ip-allow CIDR[=DESCRIPTION]` (repeated) | radio "Only these addresses" (rows: CIDR + description, IPv4/IPv6 parse) or "Anywhere"; "Anywhere" requires ticking "I understand this service will accept connections from any IP (0.0.0.0/0)" |
| Options | Release channel | `--release-channel` | none / `slow` / `default` / `fast` (production services only) |
| | Tags | `--tag KEY[=VALUE]` (repeated) | rows |
| | MySQL endpoint | `--enable-endpoint mysql` | switch |
| | Password | `--dotenv [FILE]` | radio: "Show it once and offer the keychain" (default) or "Write it with the connection settings to a file in ~/acme" (file name field, default `.env`) |
| Review | — | — | summary, the full argv with `--json`, Create |

- **Command preview**: the Review step shows `clickhousectl cloud service create --name … --org-id … --json`
  exactly as it will run, with Copy. `create_args(&form)` is pure and the single source for both.
- **Create**, in two parts (WB-010's `JobSpec` steps cannot take the new id from an earlier step):
  1. The wizard runs `cloud service create … --json` itself (`Invocation::mutating()`, timeout 120 s, recorded in
     the command log like any invocation) while showing "Creating…". Output `{ password?, service }`. The service is
     inserted into the inventory at once from `service` (usually `provisioning`) and selected in the sidebar.
  2. Unless `--dotenv` was chosen, the password reveal dialog opens (below).
  3. The wizard closes and starts a WB-010 job "Create <name>" (`target` = the new `TargetId::key()`) with one
     `PollUntil` on `cloud service get <id> --org-id <org> --json`, `Check { pointer: "/state", done: ["running"],
     failed: ["failed", "terminated"], not_found: Failed }`, `timeout_secs: 1200`. `degraded` and
     `partially_running` simply keep polling. Timeout → WB-010's "Unknown" with Re-check. WB-010 applies each poll
     to the inventory.
  4. Done: toast "<name> is running" with "Open service".
  If WB-010 later lets a step read an earlier step's output, fold step 1 into the job.
- **Create failures** (rule 3, never retry writes blindly):
  - exit 1 with an envelope (`http_4xx`, `http_5xx`, `other`): the wizard returns to Review with `message`; the
    person edits and presses Create again.
  - `timeout` or `transport` on step 1: "The request may have been accepted. Check the service list before
    creating again." with "Refresh list" and no Create button until the list has refreshed.
  - exit 4: WB-016's handler; the wizard stays open with its form.
  - exit 2: an app bug (WB-004 reports it); the form is kept.
- **Password reveal** (`secret_reveal`, a shared widget this issue owns; WB-015, WB-019 and WB-020 reuse it):
  `Dialog` "Save the password for <name>" with username (from the `https` endpoint's `username`, else `default`),
  the password masked, Reveal, Copy, "Save to keychain" (WB-048 `SecretStore::set(&id, SecretKind::Password,
  &secret)`) with a saved tick, and Done. `.click_outside(false)`;
  Done without Save or Copy asks "You won't see this password again. Reset it later with Reset password." The
  password is a WB-004 `Secret`, registered with WB-048's `Redactor` while the dialog lives, and is never in the
  command log (stdout is not logged), the inventory, `--tree` (until Reveal), or workspace files.

## Data and commands

- `cloud service profile list --region R --org-id O --json` → `[{ profile, cpuCores, memoryGi }]`.
- `cloud service create --name N [--provider P] [--region R] [--autoscaling-mode M] [--num-replicas K]
  [--min-replicas A --max-replicas B] [--min-replica-memory-gb X] [--max-replica-memory-gb Y] [--profile F]
  [--idle-scaling false] [--idle-timeout-minutes T] [--ip-allow CIDR=DESC]… [--release-channel C] [--tag K=V]…
  [--enable-endpoint mysql] [--dotenv FILE] --org-id O --json` → `{ password?, service: Service }`.
- `cloud service get ID --org-id O --json` (WB-006's `cloud_services::Service`, with WB-017's added fields) for polling.
- Models: `wb-chctl/src/models/cloud_service_create.rs` — `ServiceCreated { password: Option<Secret>,
  service: Option<Service> }`, `ServiceProfile`.
- `pub fn create_args(form: &CreateForm) -> Result<Vec<String>, Vec<FieldError>>`.

## UI

- `Dialog` (`.width(640.0)`, `.click_outside(false)`), `SegmentedControl` for steps and autoscaling mode,
  `Field`/`TextInput`, `Select` (org, provider, channel, profile), `Combobox` (region), `Switch`, `RadioGroup`,
  `Checkbox`, repeatable rows, selectable monospace text for the command preview.
- Keys: `cloud_create/wizard`, `cloud_create/step/<basics|size|idle|network|options|review>`, `cloud_create/name`,
  `/org`, `/provider`, `/region`, `/mode`, `/replicas`, `/min-mem`, `/max-mem`, `/min-replicas`, `/max-replicas`,
  `/profile`, `/idle`, `/idle-timeout`, `/ip/<i>`, `/ip/add`, `/ip-anywhere`, `/ip-anywhere-ack`, `/channel`,
  `/tag/<i>`, `/mysql`, `/password-mode`, `/dotenv-file`, `/preview`, `/create`, `/error`, `/readonly-banner`;
  `secret_reveal`, `secret_reveal/value`, `/reveal`, `/copy`, `/keychain`, `/done`.
- Scenes: `cloud-create-basics`, `cloud-create-size-horizontal`, `cloud-create-network-anywhere`,
  `cloud-create-review`, `cloud-create-readonly`, `cloud-create-password`, `cloud-create-job-provisioning`. Light and dark.

## Acceptance criteria

- [ ] `create_args` yields the exact argv for a minimal form (`--name x --org-id o --json` plus defaults omitted)
      and a maximal one, and field errors for memory 6, 10, min > max, idle 3, a bad CIDR — unit tests.
- [ ] "Anywhere" access cannot reach Review without the acknowledgement; "Only these addresses" with zero rows is
      an error — `rune::Runtime` test.
- [ ] Scenario `cloud-create-profiles`: the Profile field lists the fixture's two profiles; scenario without
      profiles hides it — `--tree` assertions.
- [ ] Scenario `cloud-create-ok` (create returns `provisioning` + password; get returns `provisioning` twice then
      `running`): the row appears at once, the reveal dialog opens, and the job ends done with the row green —
      scripted walkthrough with marks.
- [ ] "Save to keychain" stores the password under the new target's id; the password never appears in the command
      log or in `--tree` before Reveal — `rune::Runtime` test with a fake keychain.
- [ ] `--dotenv` mode passes `--dotenv .env` and does not open the reveal dialog — unit + `rune::Runtime` test.
- [ ] Scenario `cloud-create-4xx`: the envelope message shows on `cloud_create/error` and the form keeps its
      values — `rune::Runtime` test.
- [ ] Scenario `cloud-create-timeout`: no Create button until "Refresh list" has run; no second `create` is issued
      — test on recorded argv.
- [ ] Scenario `cloud-create-readonly` (OAuth): Create disabled with `cloud_create/readonly-banner` — `--tree`.
- [ ] Scenes reviewed in light and dark — `--snap`.

## Out of scope

- Restoring from a backup (`--backup-id`), read replicas of a warehouse (`--data-warehouse-id`, `--readonly`),
  TDE, compliance types, BYOC, private-preview terms, core dumps. A follow-up can add them to Options.
- Detecting the person's public IP for the allow list.

## Files

- `workbench/crates/wb-app/src/features/cloud_create/` (new): `mod.rs`, `form.rs`, `args.rs`, `steps.rs`,
  `regions.rs`, `job.rs`, `scenes.rs`.
- `workbench/crates/wb-app/src/widgets/secret_reveal.rs` (new, shared).
- `workbench/crates/wb-chctl/src/models/cloud_service_create.rs` (new) + one line in `models/mod.rs`.
- Fixtures (new under `fixtures/chctl/`, password = WB-048's sentinel `wb-sentinel-secret`):
  `cloud-service-create.provisioning.json`, `cloud-service-get.provisioning.json`, `cloud-service-profile-list.json`,
  `cloud-service-profile-list.empty.json`, `errors/http-4xx.stderr`, `errors/timeout.stderr`.
- Scenarios (new): `cloud-create-ok`, `cloud-create-profiles`, `cloud-create-4xx`, `cloud-create-timeout`,
  `cloud-create-readonly`.
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`.

## Notes

- There is no tier option: `cloud service create` has no `--tier`, and `--profile` is enterprise/BYOC only.
  03-chctl-contract.md says `cloud service profile` gives "providers, regions, tiers"; it gives instance
  profiles for one region only.
- No clickhousectl command lists providers or regions. `regions.rs` copies the values accepted by the Cloud API
  library at 0.5.0 — aws: ap-northeast-1, ap-northeast-2, ap-south-1, ap-southeast-1, ap-southeast-2,
  ca-central-1, eu-central-1, eu-west-1, eu-west-2, il-central-1, us-east-1, us-east-2, us-west-2; gcp: us-east1,
  us-central1, europe-west2, europe-west4, asia-southeast1, asia-northeast1; azure: eastus, eastus2, westus3,
  germanywestcentral, centralus. Free text stays allowed. Candidate chctl gap: a region/provider listing.
- Uses WB-048 (keychain, wave 3), not in the dependency column. The shared `secret_reveal` widget is wanted by
  WB-015, WB-019 and WB-020 in the same wave: schedule this issue first in wave 6, or let the first to land create
  it and the others adopt it.
- Check Rune for a clipboard write from a handler (the README documents `tx.read_clipboard`).
