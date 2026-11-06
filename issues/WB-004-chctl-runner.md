# WB-004 — `ChctlRunner`: locate, version gate, spawn, `--json`, error envelope, exit codes

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-chctl | M | WB-001 | WB-005, WB-006, WB-008, WB-016, WB-050 |

## Summary

Implement the clickhousectl boundary from [01-architecture.md](../design/01-architecture.md#the-clickhousectl-boundary):
find the binary, check its version, run it with `--json`, decode stdout, turn exit status and the stderr
envelope into a typed `ChctlError`, enforce timeouts, cancellation and a concurrency limit, keep secrets out of
argv and logs, and emit a `CommandRecord` for every invocation. UI-free; used through the `Chctl` trait so
`FakeChctl` (WB-005) is a drop-in.

## Why

Principle 1 and 2 of [00-vision.md](../design/00-vision.md#principles): every control-plane action is a chctl
subprocess, and every one is shown. One correct runner keeps the [contract rules](../design/03-chctl-contract.md#rules-the-app-follows)
in one place.

## User stories

- As a builder, a failed action shows chctl's own `message`, expandable `details`, and the exact command.
- As an agent supervisor, every command the app ran is in the command log with secrets redacted.

## Behaviour

- **Locate** (`locate`): in order, the `settings.chctl_path` value, `$CLICKHOUSECTL`, every `PATH` entry for
  `clickhousectl`, then every `PATH` entry for `chctl`, then `extra_dirs` (same two passes) supplied by the caller (WB-050 passes the login-shell PATH and
  well-known install dirs). The first existing executable file wins. None → `LocateError::NotFound { searched }`.
- **Version gate**: run `<bin> --version` (timeout 5 s), parse `clickhousectl X.Y.Z` from stdout. Below
  `MIN_VERSION` (0.5.0, the release this design was checked against) → `LocateError::TooOld { found, min }`; the
  app then offers one action, "Update clickhousectl", which runs `clickhousectl update --json` via `stream_lines`.
  Unparseable output → `LocateError::BadVersion { stdout }`.
- **Spawn**: `tokio::process::Command` with `kill_on_drop(true)`, `stdin(null)` unless `stdin_secret` is set,
  piped stdout/stderr, `cwd` from the invocation (local commands always pass the project dir; Cloud commands pass
  WB-016's `cloud_cwd()`: the active project, else `~/.clickhouse/workbench/home/`), environment =
  the process environment + `RunnerConfig::base_env` (WB-050 sets `PATH`) + `CLICKHOUSECTL_ACTOR=app:workbench`
  (`RunnerConfig::actor`; CHG-02's vocabulary, harmless until chctl reads it) + `CLICKHOUSECTL_INVOCATION_ID=<uuid>`
  (fresh per invocation, kept as `CommandRecord.invocation_id`, so CHG-02's journal line merges with the record) +
  the invocation's `env` and `secret_env`. `Invocation::json()` appends `--json`; the runner never relies on agent detection.
- **Concurrency**: one `tokio::sync::Semaphore` with `RunnerConfig::max_concurrent` permits (default 4,
  [D-02](../design/04-decisions.md)). Waiting for a permit doesn't count towards the timeout or the recorded
  duration; the record is emitted as `Queued` first.
- **Timeouts**: per invocation, default 30 s for reads and 120 s for `mutating`. On expiry the child is killed
  and the result is `Timeout`. A mutating timeout is never retried here (contract rule 3); callers decide.
- **Cancellation**: dropping the future kills the child (`kill_on_drop`) and records `Cancelled`. There is no
  separate cancel API.
- **Exit mapping**:

  | Exit | Result |
  | --- | --- |
  | 0 | stdout decoded as `T`; decode failure → `Decode { stdout, err }` (stdout truncated to 64 KiB) |
  | 1 | `Runtime { code, message, details, raw }` from the envelope; no envelope → code `"unparsed"`, message = last non-empty stderr line |
  | 2 | `Usage { stderr }` (clap text; an app bug: logged at error level) |
  | 3 | `Cancelled` |
  | 4 | `AuthRequired { code, message }` from the envelope, default code `"auth_required"` |
  | other / signal | `Crashed { status: Option<i32>, stderr_tail }` |

- **Error envelope**: scan stderr from the end for the last line that parses as a JSON object with an `error`
  object holding string `code` and `message`; earlier lines (debug, progress) are ignored. If no single line
  parses, try the last balanced `{…}` block. Keep `raw` whole; `ErrorEnvelope::from_raw` reads optional
  `details`, `command`, `guidance[]` (`action`, `message`, `command`) and `project_scope`. Never branch on
  message text.
- **Secrets**: `secret_env` values and `stdin_secret` are `Secret` (zeroized on drop, `Debug` and `Display` print
  `•••`). `Secret` is the app's one secret type: every crate (keychain, query passwords, reveal dialogs) uses
  `wb_chctl::Secret`; none defines its own. `stdin_secret` also carries SQL (`ChctlQueryApi`, saved queries),
  since SQL can hold secrets and never goes in argv.
  `secret_args` indexes argv entries that must be redacted (only for commands with no env/stdin alternative,
  see Notes). Records, logs and errors are built from `redact::args`, which replaces those entries and the value
  after `--api-secret`, `--password`, `--api-key` with `<redacted>`; `secret_env` shows as `NAME=<redacted>`.
  stderr kept in errors passes through `redact::text` (URL userinfo, `key=value` for secret-ish keys).
- **Records**: every call emits `CommandRecord` to the `CommandSink` at queue, start and finish.
- `stream_lines` yields stdout lines as they arrive (for `update`, and later install progress); the final item
  carries the exit mapping above.

## Data and commands

`clickhousectl --version`; `clickhousectl update --json` (fields `current_version`, `latest_version`, `action`).

```rust
pub const MIN_VERSION: semver::Version; // 0.5.0
pub struct Located { pub bin: PathBuf, pub version: semver::Version }
pub enum LocateError { NotFound { searched: Vec<PathBuf> }, TooOld { found: semver::Version, min: semver::Version },
                       BadVersion { stdout: String }, Spawn(std::io::Error) }
pub async fn locate(setting: Option<&Path>, extra_dirs: &[PathBuf]) -> Result<Located, LocateError>;

pub struct Secret(/* zeroizing String */); impl Secret { pub fn new(s: String) -> Self; pub fn expose(&self) -> &str; }
pub struct Invocation { pub args: Vec<String>, pub cwd: Option<PathBuf>, pub env: Vec<(String, String)>,
    pub secret_env: Vec<(String, Secret)>, pub stdin_secret: Option<Secret>, pub timeout: Option<Duration>,
    pub mutating: bool, pub secret_args: Vec<usize>, pub label: Option<String>, pub target: Option<String> }
impl Invocation {
    pub fn new<I: IntoIterator<Item = S>, S: Into<String>>(args: I) -> Self;
    pub fn json(self) -> Self; pub fn cwd(self, p: impl Into<PathBuf>) -> Self; pub fn env(self, k: &str, v: &str) -> Self;
    pub fn secret_env(self, k: &str, v: Secret) -> Self; pub fn stdin_secret(self, v: Secret) -> Self;
    pub fn timeout(self, d: Duration) -> Self; pub fn mutating(self) -> Self;
    pub fn label(self, l: impl Into<String>) -> Self; pub fn target(self, key: impl Into<String>) -> Self;
    pub fn display(&self) -> String; // redacted, shell-quoted, starts with "clickhousectl"
}
pub enum ChctlError { Usage { stderr: String }, Runtime { code: String, message: String, details: Option<String>, raw: serde_json::Value },
    Cancelled, AuthRequired { code: String, message: String }, Spawn(std::io::Error), Timeout,
    Decode { stdout: String, err: serde_json::Error }, Crashed { status: Option<i32>, stderr_tail: String } }
pub struct ErrorEnvelope { pub code: String, pub message: String, pub details: Option<String>, pub command: Option<String>,
    pub guidance: Vec<Guidance>, pub project_scope: Option<serde_json::Value> }
pub struct Guidance { pub action: Option<String>, pub message: Option<String>, pub command: Option<String> }
impl ErrorEnvelope { pub fn from_raw(raw: &serde_json::Value) -> Option<Self>; pub fn parse_stderr(stderr: &str) -> Option<(Self, serde_json::Value)>; }

pub struct Output { pub stdout: String, pub record: CommandRecord }
#[async_trait::async_trait]
pub trait Chctl: Send + Sync {
    async fn run(&self, inv: Invocation) -> Result<Output, ChctlError>;
    async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError>;
    fn version(&self) -> &semver::Version;
}
pub async fn json<T: serde::de::DeserializeOwned>(c: &dyn Chctl, inv: Invocation) -> Result<T, ChctlError>;

pub struct RunnerConfig { pub max_concurrent: usize, pub base_env: Vec<(String, String)>, pub actor: String }
pub struct ChctlRunner { /* bin, version, limit: Semaphore, sink: Arc<dyn CommandSink>, cfg */ }
impl ChctlRunner { pub fn new(located: Located, cfg: RunnerConfig, sink: Arc<dyn CommandSink>) -> Self; }

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct CommandRecord { pub id: u64, pub invocation_id: Uuid, pub args: Vec<String> /* redacted */, pub cwd: Option<PathBuf>,
    pub env_names: Vec<String>, pub started_at: std::time::SystemTime, pub duration_ms: Option<u64>,
    pub outcome: Outcome, pub mutating: bool, pub actor: String, pub label: Option<String>, pub target: Option<String> }
pub enum Outcome { Queued, Running, Ok, Failed { exit: i32, code: Option<String> }, Cancelled, TimedOut, SpawnFailed }
pub trait CommandSink: Send + Sync { fn record(&self, r: &CommandRecord); }
pub struct VecSink(/* Mutex<Vec<CommandRecord>> */); // tests
```

## UI

None (no-chctl and too-old pages are WB-050 / the shell's empty state).

## Acceptance criteria

- [ ] Unit tests for `ErrorEnvelope::parse_stderr`: envelope alone; debug lines then envelope; pretty-printed
      multi-line envelope; no envelope; two envelopes (last wins); envelope with `guidance` and `project_scope`.
- [ ] Integration tests against a stub executable (a small test-only binary or shell script under
      `wb-chctl/tests/bin/`) that prints given stdout/stderr and exits with a given code: exit 0/1/2/3/4/137
      map to the table above.
- [ ] Integration test: a stub that sleeps 10 s with `timeout(200ms)` returns `Timeout` within 1 s and the
      child process is gone (check with `kill -0` on its pid file).
- [ ] Integration test: dropping a running future kills the child and records `Cancelled`.
- [ ] Integration test: with `max_concurrent = 2`, five stubs that each sleep 300 ms never run more than two
      at once (stub writes start/end timestamps).
- [ ] Unit test: `Invocation::display` and `CommandRecord.args` redact `--api-secret V`, `secret_args`, and
      never contain a `secret_env` or `stdin_secret` value (sentinel `wb-sentinel-secret`).
- [ ] Unit test: the child env contains `CLICKHOUSECTL_ACTOR=app:workbench`, a UUID `CLICKHOUSECTL_INVOCATION_ID`
      equal to the record's `invocation_id`, and `base_env` overrides.
- [ ] Unit tests for `locate` with a temp dir PATH: order, `chctl` fallback, non-executable skipped, version
      parse, too-old, unparseable.
- [ ] Manual check recorded in `## Log`: `locate` + `run(local clickhouse list --json)` against the installed 0.5.0.

## Out of scope

Typed models for each command (the issue that first uses a command), `FakeChctl` (WB-005), the command log
store and UI (WB-008), keychain (WB-048), Finder PATH discovery (WB-050).

## Files

`wb-chctl/src/{lib,locate,invocation,runner,error,envelope,record,redact,secret,stream}.rs`,
`wb-chctl/tests/runner.rs`, `wb-chctl/tests/bin/stub-chctl` (or a `[[bin]]` used only by tests).

## Notes

- `cloud auth login` takes the API secret only as `--api-secret` (or a `--interactive` prompt); chctl reads
  `CLICKHOUSE_CLOUD_API_KEY/SECRET` from the environment for individual commands but does not save them on
  login. WB-016 therefore drives `cloud auth login --interactive` in a PTY (chctl reads the secret from
  `/dev/tty`) and writes a hand-made `CommandRecord` until CHG-08 adds a stdin path; the runner's `secret_args`
  stays for any other command with no env or stdin alternative.
- [01-architecture.md](../design/01-architecture.md) shows `log: CommandLog` on the runner; this issue uses an
  `Arc<dyn CommandSink>` so the store (WB-008, in wb-core) can live above wb-chctl.
- `Crashed` and `LocateError::BadVersion` are additions to the architecture's enum.
- If the app is launched from an agent's terminal, chctl's agent detection (`is_ai_agent`) sees inherited
  variables like `CLAUDECODE`. Output mode is explicit so behaviour is unaffected; attribution is what
  `CLICKHOUSECTL_ACTOR` is for. CHG-02's precedence is the explicit variable, then chctl's agent detection, then
  `human`, so the app's explicit `app:workbench` wins over inherited agent variables.
- Killing chctl mid-`local clickhouse start` may leave a server starting; that is why mutating cancellations
  surface as "unknown — re-check" in jobs (WB-010).

## Log


- 2026-11-06 — merged. Landed: the full `wb-chctl` runner surface (`locate`, `Chctl`, `ChctlRunner`, `json`/`decode`,
  `ChctlError` with exit mapping, `ErrorEnvelope`, `Secret` and redaction, `CommandRecord`/`Outcome`/`CommandSink`,
  `CommandTracker`, `LineStream`/`StreamEvent`), the `update --json` model, fixtures (version, update, two
  `server_not_found` envelopes), 24 unit and 24 integration tests against a shell stub. Beyond the spec: drop kills and
  reaps the child; pipes drain for at most 250 ms after exit (`DRAIN_GRACE`) so an inherited pipe can't hang a run;
  `StreamEvent::Exit` is boxed; exit 3 records `Outcome::Cancelled`. Manual check against installed chctl 0.5.0 passed
  (`cargo test -p wb-chctl --test runner -- --ignored real_chctl`: locate, `local clickhouse list --json`, and a
  missing-server `dotenv` → `server_not_found`). Doc fixes: locate order wording; `update --json` row in 03. Left: none.
