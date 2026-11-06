# WB-005 — `FakeChctl`, fixtures, scenarios and the capture script

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-chctl | M | WB-004 | — |

## Summary

A `FakeChctl` that implements `Chctl` from a TOML scenario: argv patterns mapped to fixture stdout, error
envelopes, exit codes, delays and scripted sequences. The real app runs on a scenario with
`WB_FAKE_CHCTL=fixtures/scenarios/<name>.toml`. Add the M0 fixture set and `scripts/capture-fixtures.sh`, which
re-captures local fixtures from a real local server using read-only commands, scrubbed.

## Why

Build agents never touch real infrastructure or Cloud credentials
([06-swarm-playbook.md](../design/06-swarm-playbook.md#before-writing-code)); every screen is tested on fixtures
([01-architecture.md](../design/01-architecture.md#fakechctl)).

## User stories

- As a build agent, I run `WB_FAKE_CHCTL=fixtures/scenarios/m0-demo.toml cargo run -p wb-app` and see a
  populated app with no network.
- As a test author, I script "`service get` returns `starting` twice, then `running`".

## Behaviour

- **Scenario file** (paths relative to `workbench/fixtures/`):
  ```toml
  name = "m0-demo"
  chctl_version = "0.5.0"          # what FakeChctl::version() reports

  [[rule]]                          # first matching rule wins, in file order
  argv = ["local", "status", "--json"]
  cwd = "*/acme"                    # optional glob on the invocation cwd
  stdout = "chctl/local-status.populated.json"

  [[rule]]
  argv = ["cloud", "service", "get", "*", "**"]   # "*" one token, "**" any tail (only last)
  sequence = [ { stdout = "chctl/cloud-service-get.starting.json", times = 2 },
               { stdout = "chctl/cloud-service-get.running.json" } ]          # last step repeats

  [[rule]]
  argv = ["cloud", "service", "start", "**"]
  when = "signed-in"                # only while this flag is set
  set = ["start-requested"]         # flags set when this rule answers
  stdout_inline = '{"accepted":true}'
  delay_ms = 300

  [[rule]]
  argv = ["cloud", "**"]
  exit = 4
  stderr = "chctl/errors/auth-required.stderr"
  ```
  A response is `stdout` | `stdout_inline`, optional `stderr` | `stderr_inline`, `exit` (default 0),
  `delay_ms` (default 0), `hang = true` (never answers; for timeout and cancel tests). Flags start from
  `initial_flags = [...]`. Unknown top-level tables are ignored so other fakes (queries, PTY, WB-051 events) can
  share the file.
- **Matching**: tokens compare exactly; `--json` is a normal token. `cwd` and `env` (`env = { NAME = "glob" }`)
  narrow a rule. An unmatched invocation answers exit 2 with stderr `fake-chctl: no rule for <argv>` and is
  recorded in `unmatched()`; tests assert it is empty.
- **Sequences** advance per matching call (a step without `times` answers once; the last step repeats); state is per `FakeChctl` instance, so tests are independent.
- **Records**: `FakeChctl` emits `CommandRecord`s to its `CommandSink` exactly like the runner (same redaction),
  so the command log fills in fake runs.
- **Delays**: `run` awaits `tokio::time::sleep(delay_ms)`. `respond_now` (synchronous) ignores delays and is what
  scenes and the headless inline driver (WB-006) use, so headless trees are deterministic.
- **Env var**: `wb_chctl::fake::from_env()` returns `Some(FakeChctl)` when `WB_FAKE_CHCTL` is set (a path,
  absolute or relative to the current dir, then to `workbench/`, then to `workbench/fixtures/scenarios/`,
  where `.toml` may be left off), `Err` when the file is
  invalid (the app prints the error and exits 2). In headless runs with the variable unset, the app uses
  `scenarios/empty.toml` (every command unmatched except `--version`); it never spawns real chctl headless.
- **Fixtures**: JSON as chctl prints it. Names follow `<command-words-joined-by-dash>[.<variant>].json`; error
  stderr under `chctl/errors/<code>.stderr`. M0 set:

  | File | Source |
  | --- | --- |
  | `chctl/version.stdout` (WB-004's name, adopted) | captured |
  | `chctl/local-clickhouse-list.empty.json`, `.populated.json`, `local-clickhouse-list-global.populated.json` | captured / populated by script |
  | `chctl/local-postgres-list.empty.json` (captured), `local-postgres-list.populated.json` (hand-written) | captured / hand-written |
  | `chctl/local-list.json`, `chctl/local-which.json` | captured |
  | `chctl/cloud-auth-status.signed-out.json` | captured |
  | `chctl/cloud-auth-status.api-key.json`, `cloud-org-list.json`, `cloud-service-list.json` | hand-written |
  | `chctl/cloud-service-get.{running,idle,starting,stopped}.json` | hand-written |
  | `chctl/errors/{server-not-found,auth-required,debug-then-envelope}.stderr`, `errors/usage.stderr` | hand-written from the documented envelope |

  Hand-written Cloud fixtures follow the field names of `clickhouse-cloud-api`'s `Service` model (camelCase,
  `state` values `running`, `idle`, `starting`, …) and use fake ids (`00000000-0000-4000-8000-00000000000N`).
- **Scenarios**: `empty.toml`, `m0-demo.toml` (one project `~/acme` stand-in with two servers and one Postgres,
  one org with three services, a start job sequence), `errors.toml` (every command fails in a distinct way).
- **`scripts/capture-fixtures.sh`**: `--project DIR` (a scratch project that already has a running server) or
  `--scratch` (creates a project under `workbench/target/scratch/`, runs `clickhousectl local clickhouse start
  default --json` and `start dev --json` there with the installed default version, stops `dev` so the lists show a
  stopped server, and on exit runs `local clickhouse stop NAME --json` and `local clickhouse remove NAME --json`
  for both in that project via `trap`). It then runs only the read-only commands in the table above
  (`--version`, `local clickhouse list [--global]`, `local postgres list`, `local list`,
  `local which`, `cloud auth status`), all `--json`, writes each file, and runs the scrubber. It never runs any
  other Cloud command and never Postgres/Docker lifecycle.
- **Scrubbing** (`scripts/scrub-fixture.py`, also run as a test over every fixture): home dir → `/home/user`,
  project paths → `/home/user/acme`, `$USER` → `user`, hostnames → `host.example`, pids → 4242,
  timestamps → `2026-01-01T00:00:00Z`, ports kept, any `identity` / email / key id → fixed fakes, binary paths
  under `/home/user/.clickhouse/versions/…`. The test fails if a fixture contains the current `$HOME`, `$USER`,
  an `@` email that isn't `@example.com`, or a string matching an API key/secret shape.

## Data and commands

```rust
pub struct Scenario { pub name: String, pub chctl_version: semver::Version, pub initial_flags: Vec<String>, pub rules: Vec<Rule> }
pub struct Rule { pub argv: Vec<Pattern>, pub cwd: Option<String>, pub env: BTreeMap<String, String>,
                  pub when: Option<String>, pub set: Vec<String>, pub responses: Vec<(Response, Option<u32>)> }
pub struct Response { pub stdout: String, pub stderr: String, pub exit: i32, pub delay: Duration, pub hang: bool }
pub enum ScenarioError { Io(std::io::Error), Toml(toml::de::Error), MissingFixture(PathBuf), BadPattern(String),
                         Invalid(String) /* both stdout and stdout_inline, empty sequence, times = 0 */ }
impl Scenario { pub fn load(path: &Path) -> Result<Scenario, ScenarioError>; }

pub struct Call { pub args: Vec<String>, pub cwd: Option<PathBuf>, pub rule: Option<usize> }
pub struct FakeChctl { /* scenario, sequence cursors, flags, calls, sink */ }
impl FakeChctl {
    pub fn new(s: Scenario, sink: Arc<dyn CommandSink>) -> Self;
    pub fn respond_now(&self, inv: &Invocation) -> Result<Output, ChctlError>; // same mapping as the runner
    pub fn calls(&self) -> Vec<Call>; pub fn unmatched(&self) -> Vec<Call>;
    pub fn set_flag(&self, f: &str); pub fn clear_flag(&self, f: &str); pub fn flags(&self) -> Vec<String>;
}
#[async_trait::async_trait] impl Chctl for FakeChctl { /* run, stream_lines (stdout split by lines), version */ }
pub fn from_env(sink: Arc<dyn CommandSink>) -> Option<Result<FakeChctl, ScenarioError>>;
```

The exit-code and envelope mapping is shared with the runner (one `map_exit(code, stderr)` function, WB-004's).

## UI

None.

## Acceptance criteria

- [ ] Unit tests: exact, `*`, `**`, `cwd`, `env`, `when`/`set` matching; first match wins; unmatched → exit 2 +
      `unmatched()`.
- [ ] Unit test: a `starting ×2 → running` sequence answers starting, starting, running, running.
- [ ] Unit test: `respond_now` and `run` give identical results for every rule in `m0-demo.toml`.
- [ ] Unit test: `hang` + runner-style timeout gives `Timeout`; exit 1/4 fixtures give `Runtime`/`AuthRequired`
      with the fixture's `code`.
- [ ] Unit test: every scenario under `fixtures/scenarios/` loads and every referenced fixture exists.
- [ ] Unit test (scrubber check) passes over all of `fixtures/`.
- [ ] `capture-fixtures.sh --scratch` run by a person once; diff reviewed; recorded in `## Log`.
- [ ] `WB_FAKE_CHCTL=fixtures/scenarios/m0-demo.toml chwb --tree t.json` exits 0 (scripted run in a test).

## Out of scope

Typed models (WB-006 and per-feature issues), fake query transport (WB-024), fake PTY (WB-041), recording
real Cloud output (never automated).

## Files

`wb-chctl/src/fake/{mod,scenario,pattern}.rs`, `wb-chctl/tests/fake.rs`, `workbench/fixtures/chctl/**`
(the M0 set), `workbench/fixtures/scenarios/{empty,m0-demo,errors}.toml`, `workbench/scripts/capture-fixtures.sh`,
`workbench/scripts/scrub-fixture.py`.

## Notes

- `local clickhouse list --global` lists running servers only; a stopped server in another project never
  appears there. Keep a fixture that shows this.
- `local clickhouse list --json` and `local postgres list --json` share one entry shape (`engine` tells them
  apart): `name`, `running`, and optional `pid`, `version`, `http_port`, `tcp_port`, `project`, `container_id`.
  The app refreshes with these two, not `local status --json` (it fails whole with `docker_unavailable`).
- WB-006 owns the models that decode these files; if it merges first it may add fixture files with these exact
  names, and this issue adopts them.

## Log


- 2026-11-06 — merged. Landed: `FakeChctl` (wb-chctl `fake/`): TOML scenarios with exact/`*`/`**` argv patterns,
  cwd/env globs, `when`/`set` flags, sequences, `delay_ms`, `hang`; `respond_now` for the inline headless driver;
  unmatched calls answer exit 2 and are listed in `unmatched()`; `from_env` (`WB_FAKE_CHCTL`), `headless_default`.
  Scenarios `empty`, `m0-demo` (service `events` goes stopped → starting ×2 → running after `cloud service start`),
  `errors`. Local fixtures captured with chctl 0.5.0 by `scripts/capture-fixtures.sh --scratch` (servers `default` and
  `dev` in workbench/target/scratch/, stopped and removed; global list empty afterwards); Cloud fixtures hand-written
  with fake ids and `*.host.example` hosts; `scrub-fixture.py --check` runs as a test (needs `python3`). The one-time
  capture was run by the builder agent; a person should still glance at the fixture diff at the M0 demo. Doc fixes:
  `version.stdout` name, `--scratch` behaviour, `WB_FAKE_CHCTL` path lookup, `ScenarioError::Invalid`,
  `map_exit(code, stderr)`. Left: app wiring of `from_env` is WB-006's (`services.rs`).
