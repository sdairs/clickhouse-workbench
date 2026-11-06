# WB-048 — Secrets in the OS keychain; redaction everywhere

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M5 | wb-core | S | WB-006 | WB-015, WB-018, WB-019, WB-020, WB-021, WB-024-b |

## Summary

Store the secrets the app holds — remote passwords, Cloud service passwords the user pastes or gets from
`reset-password` / `create` — in the OS keychain through the `keyring` crate, keyed by `TargetId`. Add a
value-based `Redactor` that every output path (command log, error messages, logs, context bridge, fixtures)
runs text through, so a secret the app knows never leaves memory in clear.

## Why

[01-architecture.md](../design/01-architecture.md#persistence-clickhouseworkbench): secrets live in the
keychain, "never in these files, never in logs, never in the context bridge". [D-12](../design/04-decisions.md):
the bridge never exposes prod passwords.

## User stories

- As an operator, I save `prod-eu`'s password once; queries work after a restart and the password isn't in any
  file under `~/.clickhouse/workbench/`.
- As an agent supervisor, an agent reading the context bridge sees `<redacted>` where a password would be.

## Behaviour

- **Keychain layout**: service `com.clickhouse.workbench`, account `<kind>/<TargetId::key()>`, where kind is
  `password` (ClickHouse/Postgres user password) or `username` (non-secret, but stored beside it for remotes).
  One entry per (kind, target). Values are UTF-8.
- **API**: `SecretStore` trait with `KeyringStore` (real) and `MemoryStore` (tests, headless, and
  `WB_SECRETS=memory`). Headless runs never touch the keychain. All calls are blocking and run off the UI
  thread (Tokio `spawn_blocking`); the UI asks through an intent and gets the result in `poll`. macOS may show a
  keychain prompt the first time an unsigned build reads an entry; that is expected.
- **Lifecycle**: set on save (remote form, "save password" after create/reset), read on first use per session
  then cached in memory as `Secret` (zeroized on drop), delete when the target is removed (remote deleted,
  Cloud service deleted via WB-019) or on "Forget password". A missing entry is `Ok(None)`, not an error.
  `keyring` errors map to `SecretError::{Unavailable, Denied, Other(String)}` and surface as an inline error with
  "Try again"; the app never falls back to writing the secret anywhere else.
- **Redactor**: holds the set of secret values currently loaded (registered on every get/set, removed on delete)
  plus WB-004's flag rules. `redact(&str) -> Cow<str>` replaces every occurrence of a registered value of length
  ≥ 6 with `<redacted>` (a shorter password is stored but not registered, since replacing short strings would
  mangle unrelated text; the form warns "too short to redact from logs"), then applies
  pattern rules: URL userinfo (`https://u:p@h` → `https://u:<redacted>@h`), `password=`, `secret=`,
  `X-ClickHouse-Key:` headers, `CLICKHOUSE_CLOUD_API_SECRET=…`, `--api-secret X`. Replacement is longest-first so
  overlapping secrets don't leak suffixes.
- **Where it applies** (callers wire it; this issue provides it and the test): `CommandLog` before storing
  (WB-008), `ChctlError` messages and `details` shown in the UI, `log`/`tracing` output (a `Write` wrapper for the
  app's logger), the context-bridge snapshot (WB-044), query error text (WB-024), and job error records (WB-010).
- **Query transport hook**: `CachedSecrets` (an `Arc<dyn SecretStore>` plus the session cache) implements WB-024's
  `wb_query::conn::SecretSource`, which returns `wb_chctl::Secret` (the app's one secret type; no other exists); a
  cache miss reads the keychain, so WB-024 must call it off the UI thread.
- **Fixtures guard**: a test greps every file under `workbench/fixtures/` and every `--tree` JSON produced by the
  scene runner for `wb-sentinel-secret`, and fails if found. Scenes that show password fields use the sentinel
  so the guard proves the masking.
- **Never in files**: `Settings`, `WorkspaceFile`, `remotes.toml`, `jobs.json` contain no secret fields (WB-007's
  field-name test); a remote's `secret_ref` is the keychain account string, not the value.

## Data and commands

No chctl commands. Rust surface:

```rust
// wb-core/src/secrets/mod.rs
pub use wb_chctl::Secret;
pub enum SecretKind { Password, Username }
pub enum SecretError { Unavailable(String), Denied, Other(String) }
pub trait SecretStore: Send + Sync {
    fn get(&self, id: &TargetId, kind: SecretKind) -> Result<Option<Secret>, SecretError>;
    fn set(&self, id: &TargetId, kind: SecretKind, value: &Secret) -> Result<(), SecretError>;
    fn delete(&self, id: &TargetId, kind: SecretKind) -> Result<(), SecretError>;
    fn backend(&self) -> Backend;   // Keychain | Memory, so the UI says "Saved in Keychain" only when true
}
pub struct KeyringStore { service: String, /* platform store, built on first use */ }   // "com.clickhouse.workbench"
pub struct MemoryStore { /* Mutex<HashMap> */ }
pub fn account(id: &TargetId, kind: SecretKind) -> String;   // "password/<key>"
pub fn store_from_env(headless: bool) -> Arc<dyn SecretStore>;
pub fn store_for(headless: bool, env: Option<&str>, keychain: impl FnOnce() -> Arc<dyn SecretStore>) -> Arc<dyn SecretStore>;
pub struct CachedSecrets { /* store + Mutex<HashMap<String, Secret>> */ }
impl CachedSecrets { pub fn new(store: Arc<dyn SecretStore>) -> Self; pub fn invalidate(&self, id: &TargetId);
                     /* get, set, delete, delete_target, get_async (spawn_blocking) */ }
// impl wb_query::conn::SecretSource for CachedSecrets lives in wb-query (the trait's crate; orphan rule)

// wb-core/src/secrets/redact.rs
pub struct Redactor { /* RwLock<Vec<Secret>> sorted longest-first */ }
impl Redactor {
    pub fn global() -> &'static Redactor;
    pub fn register(&self, s: &Secret); pub fn forget(&self, s: &Secret);
    pub fn redact<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str>;
    pub fn redact_json(&self, v: &mut serde_json::Value);   // every string leaf, and keys named like secrets
}
pub struct RedactingWriter<W: std::io::Write>(pub W);       // for the logger
```

`KeyringStore` builds a `keyring_core::Entry` for `(service, account)` from a `CredentialStore`
(`get_password`, `set_password`, `delete_credential`). keyring 4 split the crate: apps link `keyring-core` plus the
platform store (`cargo add -p wb-core keyring-core`, and `apple-native-keyring-store --features keychain` under
`cfg(target_os = "macos")`), and tests pass `keyring_core::mock::Store` to `KeyringStore::with_backend`. The
`keyring` crate's own `v1` mode always installs the real platform store, so it can't be mocked.

## UI

None of its own. Password inputs elsewhere use `rune_kit::TextInput::secure()` (and `TextEdit::secure()`),
and show "Saved in Keychain" with a Forget button; keys belong to those features.

## Acceptance criteria

- [ ] Unit tests on `MemoryStore`: set/get/delete, missing → `Ok(None)`, account format per `TargetId` variant.
- [ ] Unit tests on `Redactor`: registered value replaced everywhere in a string; two overlapping secrets; URL
      userinfo; header and env forms; `redact_json` walks nested values and keys; text without secrets is
      returned borrowed (`Cow::Borrowed`).
- [ ] Unit test: a `Secret` dropped is zeroized (check via a test hook) and `Debug` prints `•••`.
- [ ] Unit test: the fixtures/tree guard finds the sentinel when planted in a temp copy and passes on the repo.
- [ ] Integration test, `#[ignore]` (run by a person on macOS, recorded in `## Log`): `KeyringStore` round-trip
      with a test service name, then delete.
- [ ] Unit test: `store_from_env(true)` is a `MemoryStore`; no `keyring` call happens in headless runs (a counter
      in a test double).

## Out of scope

Cloud API keys (chctl owns them in its credentials file and env precedence; the app never stores them), SSO,
Postgres `.pgpass`, encrypting app files.

## Files

`wb-core/src/secrets/{mod,keyring_store,memory,redact}.rs`, `wb-core/tests/secrets_guard.rs`.

## Notes

- WB-004 already owns `Secret` and flag-based argv redaction in `wb-chctl` (wb-chctl can't depend on wb-core);
  this issue adds value-based redaction on top and re-exports.
- Every feature (WB-015, WB-018, WB-019, WB-020, WB-021) stores passwords under `password/<TargetId::key()>`, one
  entry per target, never keyed by user name, so two remotes with the same user never collide.
- `keyring` on macOS uses the login keychain; ad hoc signed rebuilds (WB-050) are a new code identity each time,
  so each rebuild can re-prompt for access. Signing later fixes that.
- Cloud API secrets for `cloud auth login` are never stored by the app; see WB-004's note on argv.

## Log


- 2026-11-06 — merged. Landed: wb-core `secrets/` — keychain storage via `keyring` under `password/<TargetId key>`
  (automated tests use an in-memory backend; the real-keychain check is an ignored test for a person), `CachedSecrets`,
  and redaction by value plus by secret-looking key. Verifier round 1 fixes: usernames are never redacted; deleting one
  target keeps a password another target shares redacted; key matching works on whole segments (`max_tokens` stays,
  `api_secret`/`X-ClickHouse-Key` match). Known limits: the word after "password:" in free text is redacted; a shared
  password whose other holder was only invalidated can stop being redacted.
