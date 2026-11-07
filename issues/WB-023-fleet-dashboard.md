# WB-023 — Fleet dashboard (home)

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | M | WB-012, WB-017, WB-021 | WB-036, WB-051 |

## Summary

The home tab: one card per location (each open project, "all projects", each Cloud organization, each Remote
group) with a row per target, an attention strip built from exact rules, a recent-activity slice, filters, and
empty states that teach the clickhousectl command behind each first step.

## Why

Vision item 1 and the Operator's "fleet status" need: one glance answers "is anything broken, and what changed".
It is the first screen a new user sees, so its empty states are the onboarding.

## User stories

- As an Operator, I open the app and the attention strip says `ch-shard-b` has been unreachable for 3 min and
  `prod-eu` (prod) is stopped.
- As a new user with nothing set up, I see three ways to start, each with the command it runs.
- As an Agent supervisor, I see the last few lifecycle actions without opening the command log.

## Behaviour

- **Tab**: kind `Fleet`, the main pane's home: with no tab open (a fresh workspace) the shell's empty pane shows it
  (`shell/tabs.rs`'s `HOME` seam), and `fleet.open` (⇧⌘H) opens it as a singleton tab. It reads
  `InventoryStore`, `JobRunner`, WB-016's auth state and the activity provider; it starts no chctl calls except
  "Refresh all", which asks WB-006's scheduler to refresh every source now.
- **Filters** (persisted in `workspace.json`): Location (All, Local, Cloud, Remote), Environment (Any, prod,
  staging, test, dev, untagged), Search (case-insensitive substring of name, project, org or group). Filters apply
  to cards, not to the attention strip.
- **Cards** (a wrapping grid, min card width 300 pt, order: open projects in sidebar order, "all projects", Cloud
  orgs by name, Remote groups by name). Card id: `local-<project-id>`, `local-global`, `cloud-<org-id>`,
  `remote-<group>`. Header: title (as the sidebar section) and counts ("3 running · 1 stopped"). Rows: status dot,
  name, env badge, short version, detail (local: `:8123`; Cloud: state word when not running, replicas × memory
  when running; Postgres: `pg17`; remote: `up 3 d` or `unreachable · 3m`). At most 12 rows, then "Show all (N)".
  A row click selects the target (sidebar + inspector); double-click opens its page (Cloud) or focuses it in the
  sidebar (local, remote). A card's header action: "+ Start server" (WB-013), "+ Create service" (WB-018,
  disabled with WB-016's reason when read-only), "+ Add remote" (WB-021). Cards show the same loading, stale and
  auth-needed states as their sidebar section.
- **Attention strip**: `attention(&AttentionInputs) -> Vec<AttentionItem>` (pure). Items, in this order of
  severity, then oldest first within a severity:

| # | Severity | Condition (exact) | Text | Action |
| --- | --- | --- | --- | --- |
| 1 | critical | any target with `Status::Failed` | "<name> failed" (remote auth: "<name>: authentication failed") | select target |
| 2 | critical | any target with `Status::Degraded` | "<name> is <raw state>" | select target |
| 3 | critical | a remote with `Status::Unreachable` | "<name> unreachable for <age since last_seen>" or "<name> never reached" | select target |
| 4 | critical | WB-016 state `NeedsSignIn` or `LoginRequired` | "Cloud sign-in needed" + message | Sign in |
| 5 | critical | a job ended `failed` or `unknown` in the last 60 min, not dismissed | "<job title> failed" / "<job title> needs a re-check" | open the job |
| 6 | warning | a prod-tagged target with `Status::Stopped` (idle does not count) | "<name> (prod) is stopped" | select target |
| 7 | warning | a project with local Postgres targets and a `docker_unavailable` list error | "Docker isn't running (Postgres in <project>)" | Retry |
| 8 | warning | a refresh source failing for more than 2 min | "Couldn't refresh <section> for <age>" | Retry |
| 9 | warning | a prod-tagged Cloud service whose `ipAccessList` contains `0.0.0.0/0` (from the `service get` an open Service page holds: the inventory keeps no access list) | "<name> (prod) accepts connections from any IP" | open Overview |
| 10 | info | one or more jobs running | "<n> job(s) running" | open the Jobs dock |
| 11 | info | targets with a prod suggestion (WB-022) and no tag | "<n> target(s) look like prod but are untagged" | show them (sets the Environment filter to "prod? (untagged)") |

  Items 5, 8 and 11 can be dismissed (×); a dismissal holds until the condition clears and comes back. Unknown
  status (not refreshed, auth needed) is never an attention item by itself (item 4 covers auth). Show 5 items, then
  "<n> more". An empty strip is hidden, not "All good".
- **Recent activity**: the last 8 entries from a `RecentActivity` provider. Until WB-046 registers the
  `ActivityStore` provider, the fallback reads WB-008's command log: only records whose invocation was `mutating`,
  newest first, rendered "12:04 · Workbench · started test in ~/acme" with ✕ and the exit code for failures,
  summarised by `summarize(&CommandRecord) -> String` from the argv (start, stop, stop all, remove, write .env,
  install, use, remove version, create, delete, wake, scale, update, reset password, sign in, sign out; anything
  else: the command itself). Clicking an entry opens that record in the Command log dock. A footer link "Command
  log" / "Activity" (when WB-046 is present) opens the full view.
- **Empty states** (each shows its command in monospace under the button, as principle 2 asks):

| Situation | Message | Button | Command shown |
| --- | --- | --- | --- |
| nothing at all (no project, Cloud signed out, no remotes) | "Workbench shows every ClickHouse you have." | Open a project folder · Sign in to Cloud · Register a server | — · `clickhousectl cloud auth login` · — |
| project with no servers | "No local servers in ~/acme" | Start one | `clickhousectl local clickhouse start` |
| Cloud signed out | "Connect ClickHouse Cloud" | Sign in (read-only) · Use API key (read and write) | `clickhousectl cloud auth login` · `clickhousectl cloud auth login --interactive` |
| org with no services | "No services in <org>" | Create a service | `clickhousectl cloud service create --name <name>` |
| no remotes | "Self-hosted ClickHouse goes here" | Register a server | "(stored by Workbench until clickhousectl supports remotes)" |
| filters match nothing | "No targets match these filters" | Clear filters | — |

## Data and commands

- No new chctl commands. Inputs: `InventoryStore` (targets, statuses, facts, per-source refresh errors and ages),
  `JobRunner` (running and finished jobs), WB-016's `CloudAuthState`, WB-022's `EnvTags`/`suggest`, WB-008's
  `CommandLog`, WB-046's `ActivityStore` when present.
- Types (`features/fleet/`):

```rust
pub struct AttentionInputs<'a> { pub targets: &'a [Target], pub sources: &'a [SourceHealth],
                                 pub jobs: &'a [JobSummary], pub auth: &'a CloudAuthState,
                                 pub tags: &'a EnvTags, pub dismissed: &'a Dismissals, pub now: SystemTime }
pub enum Severity { Critical, Warning, Info }
pub struct AttentionItem { pub key: String, pub severity: Severity, pub text: String,
                           pub target: Option<TargetId>, pub action: AttentionAction, pub dismissible: bool }
pub fn attention(i: &AttentionInputs) -> Vec<AttentionItem>;
pub trait RecentActivity { fn recent(&self, n: usize) -> Vec<ActivityLine>; }
pub fn summarize(r: &CommandRecord) -> String;
```

## UI

- A main tab with a `Toolbar`-like filter row (`Select` ×2, `TextInput`), a wrapping grid of `Card`s with row
  elements styled like `SidebarRow` (`Kit::interactive` for hover), env badges from WB-022's `env_badge` (WB-002's
  `theme::tag_badge`; `rune_kit::Badge` takes no custom colours), an attention strip of compact rows
  with severity glyphs (✕, ▲, •) and `IconButton` dismiss, and a list for recent activity.
- Keys: `fleet/tab`, `fleet/filter/location`, `fleet/filter/env`, `fleet/search`, `fleet/refresh-all`,
  `fleet/card/<card-id>`, `fleet/card/<card-id>/row/<target-key>`, `fleet/card/<card-id>/empty`,
  `fleet/card/<card-id>/action`, `fleet/card/<card-id>/more`, `fleet/attention`, `fleet/attention/<item-key>`,
  `fleet/attention/<item-key>/dismiss`, `fleet/attention/more`, `fleet/activity`, `fleet/activity/<i>`,
  `fleet/empty` (`<target-key>` = WB-006's `TargetId::key()`).
- Scenes: `fleet-first-run`, `fleet-populated`, `fleet-attention`, `fleet-signed-out`, `fleet-filtered-none`,
  `fleet-loading`, `fleet-stale`. Plus `fleet-populated` at 1100×700 and 1600×1000 to check wrapping.

## Acceptance criteria

- [ ] `attention` produces each of the 11 items from minimal inputs, orders them by severity then age, ignores
      filters, treats idle prod as not attention, and honours dismissals until the condition clears — unit test
      per row plus an ordering test.
- [ ] `summarize` covers every listed command and falls back to the argv — unit tests over fixture records.
- [ ] Scenario `fleet-mixed`: cards for `/fixture/acme`, "Cloud · Acme Example" and "Remote · k8s-onprem" in that
      order with the fixtures' rows — `--tree` assertions on `fleet/card/<id>/row/<key>`.
- [ ] Scenario `fleet-attention`: the strip shows the failed service, the unreachable remote, the failed job and
      "prod-eu (prod) is stopped" in that order (critical before warning, oldest first); dismissing the job item hides it — `rune::Runtime` test.
- [ ] Without WB-046 the activity list shows only mutating command-log records, newest first — `rune::Runtime`
      test with a pre-filled command log.
- [ ] First-run scene shows the three entry points with their commands; the project empty state's button opens
      WB-013's start dialog — `--tree` assertion + `rune::Runtime` test.
- [ ] Filters by environment `prod` hide non-prod rows but not attention items; filters persist across restart —
      `rune::Runtime` test + unit test on workspace state.
- [ ] Opening the Fleet tab and changing filters issues no chctl invocations — test on `FakeChctl`'s record.
- [ ] Scenes reviewed at both sizes — `--snap`.

## Out of scope

- Table sizes, query rates or any metric that needs SQL (M2/M3). Upgrade windows (`cloud service upgrade-window
  get`, shown in the 02-ux wireframe) — a follow-up. The infra map (WB-036). The full activity timeline (WB-046).

## Files

- `workbench/crates/wb-app/src/features/fleet/` (new): `mod.rs`, `cards.rs`, `rows.rs`, `attention.rs`, `activity.rs`,
  `summarize.rs`, `empty.rs`, `filters.rs`, `scenes.rs`, `tests.rs`, `tests_runtime.rs`; `workbench/crates/wb-app/tests/fleet.rs` (`--tree`).
- Scenarios (new): `workbench/fixtures/scenarios/fleet-mixed.toml`, `fleet-attention.toml`, `fleet-first-run.toml`
  (they reuse WB-012/WB-015/WB-017/WB-020/WB-021 fixtures); `fixtures/chctl/cloud-service-list.fleet-attention.json`;
  `fixtures/fleet/activity.jsonl` (command-log records for `summarize` and the activity list).
- Registration lines: `features/mod.rs`, `state.rs`, `actions.rs`, `scenes.rs`, `persist.rs` (filters restore/save),
  and the one-line `HOME` seam in `shell/tabs.rs` replacing the "Nothing open" placeholder (the tab is a `TabSpec { kind: "fleet",
  singleton: true, .. }` in this feature).

## Notes

- No chctl output has sizes, so the card shows ports (02-ux: sizes appear only where a query supplies them). A size
  column can come from WB-029's schema queries later.
- Source health comes from WB-006's `InventoryStore::health(&Scope)` (`ScopeHealth::Stale { since, code }`,
  `AuthRequired`); `SourceHealth` above is a thin view over it. Jobs come from WB-010's `JobRunner` (`JobState`).
- Attention rules are deliberately few and exact so a verifier can check each one; add new rules as new rows.

## Log


- 2026-11-07 — merged. Landed: `features/fleet/` — the home view: one card per kind (Local, Cloud, Remote) built from
  the inventory only (WB-012/015 local servers and Postgres, WB-017/019/020 Cloud, WB-021 remotes, WB-022 env tags,
  WB-010 jobs), status counts per card, an attention list, filter, stale/loading/empty states, PG pill on Postgres
  rows, entry points through existing action ids. First run did not build: the builder took the user's relayed
  status question as its task and stopped; re-run with the standing instruction. Verifier round 1: split
  `cards.rs`/`tests.rs` under the 800-line limit (`rows.rs`, `tests_runtime.rs`), card header counts on their own
  wrapping line (no truncation at 1100–1600 wide), PG pill to tell the two `default` rows apart. Passed round 2.
