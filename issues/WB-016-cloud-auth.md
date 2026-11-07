# WB-016 — Cloud auth: status, OAuth and API-key login, read-only indicator

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | M | WB-003, WB-004, WB-041-A | WB-017, WB-051 |

## Summary

Shows which ClickHouse Cloud credentials clickhousectl will use and whether they can write, lets a person sign in
with the OAuth device flow (read-only) or an API key (read and write) without the secret ever touching argv, signs
out, and handles exit code 4 from every Cloud command in one place.

## Why

Principle 6: local-only users never see a login wall, and Cloud appears when configured. Principle 1: auth is
chctl's. The Operator needs to know before clicking "Stop" that their session is OAuth and cannot write.

## User stories

- As an Analyst, I sign in with the browser and see my organizations, and the app tells me I am read-only.
- As an Operator, I paste an API key and secret; the secret never appears in `ps`, the command log or a file the
  app writes.
- As an Operator whose key was revoked, every Cloud row turns to "auth needed" and one banner tells me to sign in
  again, instead of a toast per failed refresh.

## Behaviour

- **Cloud cwd** (`cloud_cwd()`, defined here and used by every Cloud caller: WB-004's runner callers, WB-017–WB-020,
  WB-024-c, WB-028, WB-046): every Cloud invocation runs with cwd = the active project
  (WB-011), because chctl saves API keys to `<cwd>/.clickhouse/credentials.json` and reads
  `CLICKHOUSE_CLOUD_API_KEY`/`_SECRET` from `<cwd>/.env`. With no project open, cwd =
  `~/.clickhouse/workbench/home/` (created on demand). OAuth tokens are global (`~/.clickhouse/tokens.json`).
  Re-run status on every project switch.
- **Status**: `cloud auth status --json` (always exits 0; checks whoami with a 5 s timeout). Run after the first
  frame, on project switch, after login/logout, after an exit 4, and on window focus if the last check is older
  than 5 min. Invocation timeout 15 s. Map it with `parse_auth_status` (unit-tested):
  - the active source = the `sources[]` row with `active == "yes"`; its `type` (`"OAuth"`, `"API key"`,
    `"Env vars"`, `"CLI flags"`) → `AuthSource`; its `scope` (`"read-only"`, `"read/write"`) → `AuthScope`;
    an Env vars `status` containing `"(from <path>)"` → `EnvFile(path)`.
  - `verification`: `verified` → identity shown; `rejected` → `NeedsSignIn { message: warning }`;
    `unavailable` → active but unverified (offline badge, `warning` in the popover); `skipped` → no active source.
  - `oauth_warning` present with no active source → `LoginRequired { message }` (an old or unreadable OAuth file).
  - no active row → `SignedOut`. Unknown strings → `Unknown(String)`, shown verbatim.
- **Toolbar chip** `cloud_auth/chip` (right side): `Cloud · read-only` (OAuth), `Cloud · read/write` (API key or
  env), `Cloud · signed out`, `Cloud · sign in again` (red). Clicking opens a popover with identity (user email and
  name with organizations, or API key name and `keyId`), source and where it is stored ("API key saved in
  ~/acme" / "OAuth, all projects" / "Env vars from ~/acme/.env"), verification, and buttons: Sign in, Use API key,
  Sign out, Refresh, plus the `cloud auth status --json` command with copy.
- **Signed out**: this feature's own `SidebarSpec { order: 200, .. }` returns a "Cloud" section only when signed
  out, login-required, needing sign-in or when the check itself failed (so it works before WB-017 lands): a panel
  with the reason (`oauth_warning` when login is required), **Sign in to Cloud** and **Use API key…** (FU-13
  replaced the two rows), or the banner row below. No modal, ever, on start.
- **OAuth device login**: a `Dialog` "Sign in to ClickHouse Cloud" runs `cloud auth login --json` through
  `ChctlRunner::stream_lines` (it needs no TTY). chctl prints, before its JSON, the lines `  Code: <code>` and
  `  URL:  <url>` and opens the browser itself. The dialog parses those two lines (`parse_device_prompt`), shows
  the code large with Copy, "Open browser again", a spinner "Waiting for approval in the browser…" and Cancel
  (kills the subprocess; nothing is saved). If no code line arrives within 20 s it shows the raw stdout lines.
  Exit 0 → parse the trailing JSON object `{ saved, identity, verification, warning? }`, close, re-run status.
  Exit 1 → the envelope `message` (e.g. timed out) with "Try again". Timeout 15 min.
- **API key login**: a `Dialog` "Use an API key" with Key ID and Secret (masked) fields, a "Create API keys" link
  (`https://clickhouse.com/docs/cloud/manage/openapi`), and where chctl will save it ("Saved by clickhousectl in
  ~/acme/.clickhouse/credentials.json — this project only"). Submit runs
  `clickhousectl cloud auth login --interactive --json` **in a pseudo-terminal** (`wb_term::Pty`, WB-041's crate):
  wait for `API Key: `, write the key and `\r`; wait for `API Secret: `, write the secret and `\r`; read to EOF;
  zeroize the secret buffer. chctl reads the key from stdin and the secret from `/dev/tty`, so a pipe is not
  enough. Outcomes: exit 0 with `verification: "verified"` → success; `"unverified"` → saved with the warning
  shown (offline); exit 4 → "The API rejected this key. Nothing was saved." with the envelope message; prompt not
  seen within 10 s or total 30 s → kill, "Login did not respond", show the last output line. The PTY transcript is
  never logged; the command log gets a hand-made `CommandRecord` (argv `cloud auth login --interactive --json`,
  exit, duration) through WB-008's `CommandSink::record`. WB-004's `Invocation::stdin_secret` does not work here:
  chctl reads the secret from `/dev/tty`, not stdin. When chctl has [CHG-08](CHG-08-login-secret-stdin.md)
  (`cloud auth login --api-key K --api-secret-stdin`), the driver switches to that through the normal runner with
  the secret as `stdin_secret`; the PTY path stays as the fallback for older chctl.
- **Sign out** menu: "Sign out everywhere" → `cloud auth logout --json`; "Remove OAuth login" → `--oauth`;
  "Remove this project's API key" → `--api-keys`. A confirm states the scope (OAuth is global; API keys are this
  project's). chctl prints text, not JSON, for logout: success = exit 0. Re-run status after.
- **Write ability** for other features: `CloudAuthState::write_ability() -> WriteAbility { Yes, NeedsApiKey,
  SignedOut, Unknown }`. Write actions in WB-018/019/020 are disabled with tooltip "Needs an API key — OAuth is
  read-only" and a "Use API key…" link when it is `NeedsApiKey`. `Unknown` allows (chctl decides).
- **Exit 4 everywhere**: refresh failures already set `ScopeHealth::AuthRequired`, turn the scope's statuses to
  Unknown and pause Cloud kinds (WB-006); jobs fail with `auth_required` (WB-010). This issue observes those, shows
  the banner, and calls `Scheduler::resume_cloud()` after a successful login or a status that is usable again. For
  every other Cloud invocation (dialogs, one-off reads), `AuthAware<C: Chctl>` wraps the `Chctl`. On
  `ChctlError::AuthRequired` from any of these:
  - if the invocation is `mutating` and the scope is read-only → toast "This needs an API key (you are signed in
    with OAuth, which is read-only)" + "Use API key…"; auth state unchanged.
  - otherwise → state `NeedsSignIn { message }`, one banner row (`cloud_auth/banner`) with the message and Sign in /
    Use API key; status re-runs once. Repeated exit 4s while in this state produce no further toasts.

## Data and commands

- `cloud auth status --json` → `{ sources: [{ type, status, scope, active }], identity: Whoami | null,
  verification: "verified"|"rejected"|"unavailable"|"skipped", warning?, oauth_warning? }`.
- `Whoami`: `{ actorType: "user", userId, email, name, organizations: [{ organizationId, organizationName }] }` or
  `{ actorType: "apiKey", keyId, name, organizationId }`; anything else kept raw.
- `cloud auth login --json` (OAuth), `cloud auth login --interactive --json` (PTY) → stdout text lines, then
  `{ saved, identity, verification: "verified"|"unverified", warning? }`.
- `cloud auth logout [--oauth | --api-keys] --json` → exit status only.
- Models `wb-chctl/src/models/cloud_auth.rs`: `AuthStatus`, `AuthSourceRow`, `Whoami` (untagged by `actorType`),
  `LoginReport`. Pure functions: `parse_auth_status`, `parse_device_prompt(&[String]) -> Option<(code, url)>`,
  `trailing_json(&str) -> Option<Value>`.

## UI

- `Button` chip (WB-003 `ToolbarSpec`, trailing), `Popover`, two `Dialog`s, `TextInput` (secret field: check Rune
  for the secure-entry option; `Runtime::element_is_secure` exists), `Spinner`, `Toast`, and the sidebar section above.
- Keys: `cloud_auth/chip`, `cloud_auth/popover`, `cloud_auth/signin`, `cloud_auth/use-key`, `cloud_auth/banner`,
  `cloud_auth/oauth`, `cloud_auth/oauth/code`, `cloud_auth/oauth/cancel`, `cloud_auth/key`, `cloud_auth/key/id`,
  `cloud_auth/key/secret`, `cloud_auth/key/submit`, `cloud_auth/key/error`, `cloud_auth/logout`.
- Actions: `cloud.sign-in`, `cloud.use-api-key`, `cloud.sign-out`, `cloud.auth-status`.
- Scenes: `cloud-auth-signed-out`, `cloud-auth-oauth`, `cloud-auth-api-key`, `cloud-auth-rejected`,
  `cloud-auth-oauth-dialog`, `cloud-auth-key-dialog-error`.

## Acceptance criteria

- [ ] `parse_auth_status` maps fixtures `cloud-auth-status.{signed-out,oauth,api-key,env,rejected,login-required}.json`
      to the states above, and an unknown `type` string to `Unknown` — unit tests.
- [ ] `parse_device_prompt` and `trailing_json` handle the exact OAuth stdout (human lines then pretty JSON) —
      unit test on fixture `cloud-auth-login.oauth.txt`.
- [ ] Scenario `cloud-auth-oauth-login`: the dialog shows the fixture's code; on exit 0 the chip reads
      `Cloud · read-only` — scripted walkthrough with `--tree` at marks.
- [ ] The API-key driver writes the key after `API Key: ` and the secret after `API Secret: `, never passes either
      in argv or env, and records argv `cloud auth login --interactive --json` — unit test with a fake PTY.
- [ ] Exit 4 from the API-key login shows `cloud_auth/key/error` and leaves the state unchanged — `rune::Runtime` test.
- [ ] Scenario `cloud-auth-exit4-write` (OAuth active; `service start` exits 4): a toast offers "Use API key…" and
      Cloud rows keep their status — `rune::Runtime` test.
- [ ] Scenario `cloud-auth-revoked` (`service list` exits 4 under an API key): `cloud_auth/banner` appears once,
      Cloud rows become Unknown, no further `service list` runs until a login succeeds, and then
      `resume_cloud()` restarts them — test on recorded argv.
- [ ] Every Cloud invocation's cwd is the active project, or `~/.clickhouse/workbench/home/` with none — unit test.
- [ ] The secret never appears in the command log, `--tree` output or any file under `~/.clickhouse/workbench/` —
      test that greps them after the key-login scenario.
- [ ] Scenes reviewed — `--snap`.

## Out of scope

- `cloud auth signup` (opens a browser page; can be a plain link later). Managing API keys (`cloud key …`).
- Running the OAuth flow in a terminal tab (WB-042 lands in M4; the captured subprocess needs no TTY).

## Files

- `workbench/crates/wb-app/src/features/cloud_auth/` (new): `mod.rs`, `state.rs`, `status.rs`, `oauth.rs`,
  `api_key.rs` (PTY driver behind a `LoginDriver` trait), `auth_aware.rs`, `chip.rs`, `scenes.rs`.
- `workbench/crates/wb-chctl/src/models/cloud_auth.rs` (new) + one line in `models/mod.rs`.
- Fixtures (new under `fixtures/chctl/`, fake identities and UUIDs): `cloud-auth-status.{oauth,env,rejected,
  login-required}.json` (WB-005 has `.signed-out` and `.api-key`), `cloud-auth-login.oauth.txt` (stdout incl.
  the Code/URL lines), `cloud-auth-login.key.txt` (PTY transcript), `cloud-auth-login.key-rejected.txt`; reuses
  `errors/auth-required.stderr`.
- Scenarios (new): `cloud-auth-oauth-login`, `cloud-auth-exit4-write`, `cloud-auth-revoked`, plus one per status fixture.
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`.

## Notes

- Why a PTY: `cloud auth login` reads no env vars (env credentials are used per command but never saved), and
  `--api-key/--api-secret` put the secret in argv. `--interactive` reads the secret with rpassword from
  `/dev/tty`. Injecting `CLICKHOUSE_CLOUD_API_*` into every invocation was rejected: a saved credentials file
  outranks env vars, and agents in the terminal would not share the login. Writing `credentials.json` directly
  was rejected: chctl owns that format.
- Mapping `auth status` depends on display strings (`"OAuth"`, `"read-only"`, `"yes"`). Candidate chctl gap:
  machine fields (`source`, `can_write`, `api_url`) in `auth status --json`, and a JSON event for the device code.

## Log


- 2026-11-06 — merged. Landed: `cloud_auth` models and parsers (`AuthStatus`, `Whoami`, `LoginReport`, device-prompt
  and trailing-JSON parsing), status/login fixtures with fake identities, ten `cloud-auth-*` scenarios; the
  `cloud_auth` feature: `cloud_cwd()` (active project else `<WB root>/home`), status checks on start / project switch /
  login / logout / exit 4 / refresh / stale focus, toolbar chip and popover, signed-out section and banner, OAuth device
  dialog, API-key login over a PTY driving `--interactive --json` (CHG-08 fallback; secret only after the prompt and an
  echo settle, masked), sign-out with scope confirm, `write_ability()`, `AuthAware`/`aware_chctl()`, exit-4 handling
  that pauses Cloud until a usable login, four actions, 12 scenes, Runtime and `--script` tests (the secret never
  appears in the tree, log, fake calls or WB_HOME). No real login was run. `services.rs` gained `chctl`/`chctl_bin`,
  `fake()`, `runtime_handle()`. Left: active project until WB-011; records drop until WB-008; WB-017–020 adopt
  `aware_chctl()`; secret bytes handed to the PTY writer thread can't be zeroized.
