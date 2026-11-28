//! `ChctlRunner` and `locate` against `tests/bin/stub-chctl` (WB-004 acceptance criteria).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use wb_chctl::locate::{LocateEnv, locate_with};
use wb_chctl::{
    Chctl, ChctlError, ChctlRunner, Invocation, LocateError, Located, MIN_VERSION, Outcome,
    RunnerConfig, Secret, StreamEvent, VecSink,
};

const SENTINEL: &str = "wb-sentinel-secret";

fn stub() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/bin/stub-chctl")
}

fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/chctl")
        .join(rel)
}

fn runner_with(cfg: RunnerConfig) -> (ChctlRunner, Arc<VecSink>) {
    let sink = VecSink::new();
    let located = Located {
        bin: stub(),
        version: MIN_VERSION,
    };
    (ChctlRunner::new(located, cfg, sink.clone()), sink)
}

fn runner() -> (ChctlRunner, Arc<VecSink>) {
    runner_with(RunnerConfig::default())
}

fn pid_alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Waits for `path` to hold a pid. The 30 s deadline only turns a hang into a failure.
async fn read_pid(path: &Path) -> String {
    for _ in 0..3000 {
        if let Some(pid) = pid_in(path) {
            return pid;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no pid in {}", path.display());
}

/// The pid in `path`, if one was written.
fn pid_in(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// Waits for `pid` to be gone; the kill is synchronous but reaping can lag a moment. The 30 s
/// deadline only turns a hang into a failure.
async fn assert_gone(pid: &str) {
    for _ in 0..3000 {
        if !pid_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("process {pid} is still alive");
}

// ---- exit mapping ----------------------------------------------------------------------------

#[tokio::test]
async fn exit_0_decodes_stdout() {
    let (r, sink) = runner();
    let inv = Invocation::new(["update", "--check"]).json().env(
        "STUB_STDOUT_FILE",
        fixture("update.up-to-date.json").to_str().unwrap(),
    );
    let report: wb_chctl::models::update::UpdateReport = wb_chctl::json(&r, inv).await.unwrap();
    assert_eq!(report.current_version, "0.5.0");
    let last = sink.latest().pop().unwrap();
    assert_eq!(last.outcome, Outcome::Ok);
    assert_eq!(last.args, ["update", "--check", "--json"]);
}

#[tokio::test]
async fn exit_0_with_bad_json_is_decode_truncated() {
    let (r, _) = runner();
    let big = "x".repeat(70 * 1024);
    let inv = Invocation::new(["a"]).env("STUB_STDOUT", &big);
    match wb_chctl::json::<Value>(&r, inv).await {
        Err(ChctlError::Decode { stdout, .. }) => assert_eq!(stdout.len(), 64 * 1024),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn exit_1_reads_the_envelope() {
    let (r, sink) = runner();
    let stderr = fixture("errors/server-not-found-in-project.stderr");
    let inv = Invocation::new(["local", "clickhouse", "stop", "dev"])
        .json()
        .env("STUB_STDERR_FILE", stderr.to_str().unwrap())
        .env("STUB_EXIT", "1");
    let err = r.run(inv).await.unwrap_err();
    match &err {
        ChctlError::Runtime { code, raw, .. } => {
            assert_eq!(code, "server_not_found");
            assert_eq!(raw["error"]["server"]["name"], "dev");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(err.envelope().unwrap().guidance.len(), 3);
    assert_eq!(
        sink.latest().pop().unwrap().outcome,
        Outcome::Failed {
            exit: 1,
            code: Some("server_not_found".into())
        }
    );
}

#[tokio::test]
async fn exit_1_without_envelope_is_unparsed() {
    let (r, _) = runner();
    let inv = Invocation::new(["a"])
        .env("STUB_STDERR", "warming up\nsomething failed\n")
        .env("STUB_EXIT", "1");
    match r.run(inv).await {
        Err(ChctlError::Runtime { code, message, .. }) => {
            assert_eq!(code, "unparsed");
            assert_eq!(message, "something failed");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn exit_2_is_usage() {
    let (r, sink) = runner();
    let inv = Invocation::new(["a"])
        .env(
            "STUB_STDERR",
            "error: unexpected argument '--bogus' found\n",
        )
        .env("STUB_EXIT", "2");
    match r.run(inv).await {
        Err(ChctlError::Usage { stderr }) => assert!(stderr.contains("--bogus")),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        sink.latest().pop().unwrap().outcome,
        Outcome::Failed {
            exit: 2,
            code: None
        }
    );
}

#[tokio::test]
async fn exit_3_is_cancelled() {
    let (r, sink) = runner();
    let inv = Invocation::new(["a"]).env("STUB_EXIT", "3");
    assert!(matches!(r.run(inv).await, Err(ChctlError::Cancelled)));
    assert_eq!(sink.latest().pop().unwrap().outcome, Outcome::Cancelled);
}

#[tokio::test]
async fn exit_4_is_auth_required() {
    let (r, _) = runner();
    let inv = Invocation::new(["cloud", "service", "list"])
        .env(
            "STUB_STDERR",
            "{\n  \"error\": {\n    \"code\": \"oauth_read_only\",\n    \"message\": \"m\"\n  }\n}\n",
        )
        .env("STUB_EXIT", "4");
    match r.run(inv).await {
        Err(ChctlError::AuthRequired { code, message }) => {
            assert_eq!(code, "oauth_read_only");
            assert_eq!(message, "m");
        }
        other => panic!("{other:?}"),
    }
    let inv = Invocation::new(["a"]).env("STUB_EXIT", "4");
    match r.run(inv).await {
        Err(ChctlError::AuthRequired { code, .. }) => assert_eq!(code, "auth_required"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn exit_137_and_signals_are_crashed() {
    let (r, sink) = runner();
    let inv = Invocation::new(["a"])
        .env("STUB_STDERR", "password=hunter2 boom\n")
        .env("STUB_EXIT", "137");
    match r.run(inv).await {
        Err(ChctlError::Crashed {
            status,
            stderr_tail,
        }) => {
            assert_eq!(status, Some(137));
            assert!(!stderr_tail.contains("hunter2"), "{stderr_tail}");
        }
        other => panic!("{other:?}"),
    }
    let inv = Invocation::new(["a"]).env("STUB_SIGNAL", "KILL");
    match r.run(inv).await {
        Err(ChctlError::Crashed { status, .. }) => assert_eq!(status, None),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        sink.latest().pop().unwrap().outcome,
        Outcome::Failed {
            exit: -1,
            code: None
        }
    );
}

#[tokio::test]
async fn missing_binary_is_spawn_failed() {
    let sink = VecSink::new();
    let located = Located {
        bin: "/nonexistent/clickhousectl".into(),
        version: MIN_VERSION,
    };
    let r = ChctlRunner::new(located, RunnerConfig::default(), sink.clone());
    assert!(matches!(
        r.run(Invocation::new(["a"])).await,
        Err(ChctlError::Spawn(_))
    ));
    assert_eq!(sink.latest().pop().unwrap().outcome, Outcome::SpawnFailed);
}

// ---- timeouts, cancellation, concurrency -----------------------------------------------------

#[tokio::test]
async fn timeout_kills_the_child() {
    let (r, sink) = runner();
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let inv = Invocation::new(["a"])
        .env("STUB_PIDFILE", pidfile.to_str().unwrap())
        .env("STUB_SLEEP", "10")
        .timeout(Duration::from_millis(200));
    // `Timeout` (not `Ok` after the 10 s sleep) shows the runner didn't wait for the child. It
    // kills and reaps the child before returning, so the pidfile can't appear afterwards; on a
    // loaded machine the timeout can land before the child wrote it, and then there is no pid.
    assert!(matches!(r.run(inv).await, Err(ChctlError::Timeout)));
    if let Some(pid) = pid_in(&pidfile) {
        assert_gone(&pid).await;
    }
    assert_eq!(sink.latest().pop().unwrap().outcome, Outcome::TimedOut);
}

#[tokio::test]
async fn dropping_the_future_kills_the_child_and_records_cancelled() {
    let (r, sink) = runner();
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let inv = Invocation::new(["a"])
        .env("STUB_PIDFILE", pidfile.to_str().unwrap())
        .env("STUB_SLEEP", "10");
    let mut fut = Box::pin(r.run(inv));
    // Poll until the child has written its pid, then drop the future.
    let pid = tokio::select! {
        _ = &mut fut => panic!("finished early"),
        pid = read_pid(&pidfile) => pid,
    };
    assert!(pid_alive(&pid));
    drop(fut);
    assert_gone(&pid).await;
    let outcomes: Vec<_> = sink.records().into_iter().map(|r| r.outcome).collect();
    assert_eq!(
        outcomes,
        [Outcome::Queued, Outcome::Running, Outcome::Cancelled]
    );
}

/// Polls `cond` until it holds. A generous deadline only turns a hang into a failure; no
/// assertion depends on how fast the machine is.
async fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn log_starts(log: &Path) -> usize {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with("start"))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrency_is_limited() {
    let (r, sink) = runner_with(RunnerConfig {
        max_concurrent: 2,
        ..RunnerConfig::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let gate = dir.path().join("gate");
    let (log_s, gate_s) = (
        log.to_str().unwrap().to_owned(),
        gate.to_str().unwrap().to_owned(),
    );
    // Each child logs its start, then blocks until the test opens the gate.
    let inv = || {
        Invocation::new(["a"])
            .env("STUB_LOG", &log_s)
            .env("STUB_GATE", &gate_s)
    };
    let mut gate_opened = None;
    let controller = async {
        wait_until("two children to start", || log_starts(&log) == 2).await;
        // Two hold the permits; the other three never got one.
        let outcomes: Vec<_> = sink.latest().into_iter().map(|r| r.outcome).collect();
        let running = outcomes.iter().filter(|o| **o == Outcome::Running).count();
        let queued = outcomes.iter().filter(|o| **o == Outcome::Queued).count();
        assert_eq!((running, queued), (2, 3), "{outcomes:?}");
        assert_eq!(log_starts(&log), 2);
        gate_opened = Some((Instant::now(), std::time::SystemTime::now()));
        std::fs::write(&gate, "").unwrap();
    };
    let results = tokio::join!(
        r.run(inv()),
        r.run(inv()),
        r.run(inv()),
        r.run(inv()),
        r.run(inv()),
        controller
    );
    let finished = Instant::now();
    for res in [results.0, results.1, results.2, results.3, results.4] {
        res.unwrap();
    }
    let (opened, opened_at) = gate_opened.unwrap();
    let text = std::fs::read_to_string(&log).unwrap();
    let (mut now, mut max) = (0i32, 0i32);
    for line in text.lines() {
        if line.starts_with("start") {
            now += 1;
        } else if line.starts_with("end") {
            now -= 1;
        }
        max = max.max(now);
    }
    assert_eq!(text.lines().count(), 10, "{text}");
    assert!(max <= 2, "{max} at once:\n{text}");
    // Every record was queued before it ran.
    let queued_ids: Vec<_> = sink
        .records()
        .iter()
        .filter(|r| r.outcome == Outcome::Queued)
        .map(|r| r.id)
        .collect();
    assert_eq!(queued_ids.len(), 5);
    // The three that waited started only once the gate let a holder finish, and the wait for a
    // permit is not part of their recorded duration: it fits inside gate-open..join-return.
    let window = u64::try_from(finished.duration_since(opened).as_millis()).unwrap();
    let late: Vec<_> = sink
        .latest()
        .into_iter()
        .filter(|rec| rec.started_at >= opened_at)
        .collect();
    assert_eq!(late.len(), 3, "{:?}", sink.latest());
    for rec in late {
        assert_eq!(rec.outcome, Outcome::Ok);
        assert!(rec.duration_ms.unwrap() <= window, "{rec:?} > {window} ms");
    }
}

#[tokio::test]
async fn a_background_child_holding_the_pipes_does_not_block() {
    let (r, _) = runner();
    let dir = tempfile::tempdir().unwrap();
    let orphan_pidfile = dir.path().join("orphan");
    // The orphan holds stdout/stderr far longer than any test run; the runner must return
    // while it is still alive, which no machine load can fake.
    let inv = Invocation::new(["local", "clickhouse", "start"])
        .env("STUB_STDOUT", "{\"ok\":true}")
        .env("STUB_ORPHAN", "300")
        .env("STUB_ORPHAN_PIDFILE", orphan_pidfile.to_str().unwrap());
    let out = r.run(inv).await.unwrap();
    let orphan = read_pid(&orphan_pidfile).await;
    let still_holding = pid_alive(&orphan);
    let _ = std::process::Command::new("kill")
        .arg(orphan.trim())
        .status();
    assert!(still_holding, "the orphan exited before the run returned");
    assert_eq!(out.stdout, "{\"ok\":true}");
    assert_gone(&orphan).await;
}

// ---- env and secrets -------------------------------------------------------------------------

fn read_env(path: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

fn env_get<'a>(env: &'a [(String, String)], k: &str) -> Option<&'a str> {
    env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
}

#[tokio::test]
async fn child_env_has_actor_invocation_id_and_base_env() {
    let (r, sink) = runner_with(RunnerConfig {
        base_env: vec![
            ("HOME".into(), "/wb-test-home".into()),
            ("WB_BASE".into(), "base".into()),
        ],
        ..RunnerConfig::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let dump = dir.path().join("env");
    let inv = Invocation::new(["a"]).env("STUB_ENV_DUMP", dump.to_str().unwrap());
    let out = r.run(inv).await.unwrap();
    let env = read_env(&dump);
    assert_eq!(env_get(&env, "CLICKHOUSECTL_ACTOR"), Some("app:workbench"));
    let id = env_get(&env, "CLICKHOUSECTL_INVOCATION_ID").unwrap();
    let id = uuid::Uuid::parse_str(id).unwrap();
    assert_eq!(id, out.record.invocation_id);
    assert_eq!(env_get(&env, "HOME"), Some("/wb-test-home"));
    assert_eq!(env_get(&env, "WB_BASE"), Some("base"));
    assert_eq!(out.record.actor, "app:workbench");
    assert!(sink.records().iter().all(|r| r.invocation_id == id));
}

#[tokio::test]
async fn invocation_ids_are_fresh_per_run() {
    let (r, _) = runner();
    let a = r.run(Invocation::new(["a"])).await.unwrap().record;
    let b = r.run(Invocation::new(["a"])).await.unwrap().record;
    assert_ne!(a.invocation_id, b.invocation_id);
    assert_ne!(a.id, b.id);
}

#[tokio::test]
async fn cwd_is_passed() {
    let (r, _) = runner();
    let dir = tempfile::tempdir().unwrap();
    let inv = Invocation::new(["a"])
        .cwd(dir.path())
        .env("STUB_ENV_DUMP", "env.out");
    r.run(inv).await.unwrap();
    assert!(dir.path().join("env.out").exists());
}

#[tokio::test]
async fn project_dir_is_passed_with_or_without_cwd() {
    let (r, _) = runner();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("proj");
    let other_cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&other_cwd).unwrap();

    let dump1 = dir.path().join("env1");
    let inv1 = Invocation::new(["a"])
        .project_dir(project.clone())
        .env("STUB_ENV_DUMP", dump1.to_str().unwrap());
    let out1 = r.run(inv1).await.unwrap();
    assert_eq!(
        env_get(&read_env(&dump1), wb_chctl::PROJECT_DIR_ENV),
        Some(project.to_str().unwrap())
    );
    assert!(
        out1.record
            .env_names
            .contains(&wb_chctl::PROJECT_DIR_ENV.to_owned())
    );

    let inv2 = Invocation::new(["a"])
        .cwd(&other_cwd)
        .project_dir(project.clone())
        .env("STUB_ENV_DUMP", "env2");
    r.run(inv2).await.unwrap();
    let env2 = read_env(&other_cwd.join("env2"));
    assert_eq!(
        env_get(&env2, wb_chctl::PROJECT_DIR_ENV),
        Some(project.to_str().unwrap())
    );
}

#[tokio::test]
async fn secrets_reach_the_child_but_never_the_record() {
    let (r, sink) = runner();
    let dir = tempfile::tempdir().unwrap();
    let env_dump = dir.path().join("env");
    let args_dump = dir.path().join("args");
    let stdin_dump = dir.path().join("stdin");
    let inv = Invocation::new([
        "cloud",
        "auth",
        "login",
        "--api-secret",
        SENTINEL,
        "--other",
        SENTINEL,
    ])
    .secret_arg(6)
    .secret_env("CLICKHOUSE_CLOUD_API_SECRET", Secret::from(SENTINEL))
    .stdin_secret(Secret::from(format!("SELECT '{SENTINEL}'")))
    .env("STUB_ENV_DUMP", env_dump.to_str().unwrap())
    .env("STUB_ARGS_DUMP", args_dump.to_str().unwrap())
    .env("STUB_STDIN_DUMP", stdin_dump.to_str().unwrap());
    let display = inv.display();
    let out = r.run(inv).await.unwrap();

    // The child got everything.
    assert_eq!(
        env_get(&read_env(&env_dump), "CLICKHOUSE_CLOUD_API_SECRET"),
        Some(SENTINEL)
    );
    assert_eq!(
        std::fs::read_to_string(&stdin_dump).unwrap(),
        format!("SELECT '{SENTINEL}'")
    );
    assert!(
        std::fs::read_to_string(&args_dump)
            .unwrap()
            .contains(SENTINEL)
    );

    // Nothing the app keeps or shows has it.
    assert!(!display.contains(SENTINEL), "{display}");
    assert_eq!(
        out.record.args,
        [
            "cloud",
            "auth",
            "login",
            "--api-secret",
            "<redacted>",
            "--other",
            "<redacted>"
        ]
    );
    for rec in sink.records() {
        let json = serde_json::to_string(&rec).unwrap();
        assert!(!json.contains(SENTINEL), "{json}");
        assert!(
            rec.env_names
                .contains(&"CLICKHOUSE_CLOUD_API_SECRET".to_owned())
        );
    }
}

// ---- stream_lines ----------------------------------------------------------------------------

#[tokio::test]
async fn stream_lines_yields_lines_then_exit() {
    let (r, sink) = runner();
    let inv = Invocation::new(["update"]).json().env("STUB_LINES", "3");
    let mut s = r.stream_lines(inv).await.unwrap();
    let mut lines = Vec::new();
    let exit = loop {
        match s.next().await.unwrap() {
            StreamEvent::Line(l) => lines.push(l),
            StreamEvent::Exit(e) => break *e,
        }
    };
    assert_eq!(lines, ["line 1", "line 2", "line 3"]);
    assert_eq!(exit.unwrap().outcome, Outcome::Ok);
    assert_eq!(sink.latest().pop().unwrap().outcome, Outcome::Ok);
}

#[tokio::test]
async fn stream_lines_maps_failure() {
    let (r, _) = runner();
    let inv = Invocation::new(["update"])
        .env("STUB_LINES", "1")
        .env("STUB_EXIT", "4");
    let (lines, exit) = r.stream_lines(inv).await.unwrap().collect().await;
    assert_eq!(lines, ["line 1"]);
    assert!(matches!(exit, Err(ChctlError::AuthRequired { .. })));
}

#[tokio::test]
async fn stream_lines_times_out_and_drop_cancels() {
    let (r, sink) = runner();
    let inv = Invocation::new(["update"])
        .env("STUB_SLEEP", "10")
        .timeout(Duration::from_millis(200));
    let (_, exit) = r.stream_lines(inv).await.unwrap().collect().await;
    assert!(matches!(exit, Err(ChctlError::Timeout)));

    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let inv = Invocation::new(["update"])
        .env("STUB_PIDFILE", pidfile.to_str().unwrap())
        .env("STUB_SLEEP", "10");
    let s = r.stream_lines(inv).await.unwrap();
    let pid = read_pid(&pidfile).await;
    drop(s);
    assert_gone(&pid).await;
    for _ in 0..200 {
        if sink.latest().pop().unwrap().outcome == Outcome::Cancelled {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no Cancelled record: {:?}", sink.latest());
}

// ---- locate ----------------------------------------------------------------------------------

/// Writes an executable `--version` script into `dir/name`.
fn fake_bin(dir: &Path, name: &str, version_line: &str, executable: bool) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\necho '{version_line}'\n")).unwrap();
    let mode = if executable { 0o755 } else { 0o644 };
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
    p
}

fn path_of(dirs: &[&Path]) -> LocateEnv {
    LocateEnv {
        clickhousectl: None,
        path: Some(std::env::join_paths(dirs).unwrap()),
    }
}

#[tokio::test]
async fn locate_follows_the_order() {
    let t = tempfile::tempdir().unwrap();
    let (a, b, x) = (t.path().join("a"), t.path().join("b"), t.path().join("x"));
    let set = fake_bin(&t.path().join("set"), "mine", "clickhousectl 0.5.1", true);
    let envbin = fake_bin(
        &t.path().join("env"),
        "clickhousectl",
        "clickhousectl 0.5.2",
        true,
    );
    let in_b = fake_bin(&b, "clickhousectl", "clickhousectl 0.6.0", true);
    let in_x = fake_bin(&x, "clickhousectl", "clickhousectl 0.7.0", true);
    std::fs::create_dir_all(&a).unwrap();
    let mut env = path_of(&[&a, &b]);
    env.clickhousectl = Some(envbin.clone());

    let got = locate_with(Some(&set), &env, std::slice::from_ref(&x))
        .await
        .unwrap();
    assert_eq!(got.bin, set);
    assert_eq!(got.version, semver::Version::new(0, 5, 1));

    let got = locate_with(Some(&t.path().join("missing")), &env, &[])
        .await
        .unwrap();
    assert_eq!(got.bin, envbin);

    env.clickhousectl = None;
    let got = locate_with(None, &env, std::slice::from_ref(&x))
        .await
        .unwrap();
    assert_eq!(got.bin, in_b);

    let got = locate_with(None, &path_of(&[&a]), std::slice::from_ref(&x))
        .await
        .unwrap();
    assert_eq!(got.bin, in_x);
}

#[tokio::test]
async fn locate_falls_back_to_chctl_and_skips_non_executables() {
    let t = tempfile::tempdir().unwrap();
    let (a, b) = (t.path().join("a"), t.path().join("b"));
    fake_bin(&a, "clickhousectl", "clickhousectl 0.9.0", false);
    let chctl = fake_bin(&b, "chctl", "clickhousectl 0.5.0", true);
    // A directory named clickhousectl is not a binary either.
    std::fs::create_dir_all(b.join("clickhousectl")).unwrap();
    let got = locate_with(None, &path_of(&[&a, &b]), &[]).await.unwrap();
    assert_eq!(got.bin, chctl);
    assert_eq!(got.version, MIN_VERSION);
}

#[tokio::test]
async fn locate_reports_what_it_searched() {
    let t = tempfile::tempdir().unwrap();
    match locate_with(None, &path_of(&[t.path()]), &[]).await {
        Err(LocateError::NotFound { searched }) => {
            assert_eq!(
                searched,
                [t.path().join("clickhousectl"), t.path().join("chctl")]
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn locate_gates_on_version() {
    let t = tempfile::tempdir().unwrap();
    let old = fake_bin(
        &t.path().join("old"),
        "clickhousectl",
        "clickhousectl 0.4.2",
        true,
    );
    match locate_with(Some(&old), &LocateEnv::default(), &[]).await {
        Err(LocateError::TooOld { found, min }) => {
            assert_eq!(found, semver::Version::new(0, 4, 2));
            assert_eq!(min, MIN_VERSION);
        }
        other => panic!("{other:?}"),
    }
    let bad = fake_bin(
        &t.path().join("bad"),
        "clickhousectl",
        "something else",
        true,
    );
    match locate_with(Some(&bad), &LocateEnv::default(), &[]).await {
        Err(LocateError::BadVersion { stdout }) => assert_eq!(stdout, "something else\n"),
        other => panic!("{other:?}"),
    }
    // The stub itself passes the gate.
    let got = locate_with(Some(&stub()), &LocateEnv::default(), &[])
        .await
        .unwrap();
    assert_eq!(got.version, MIN_VERSION);
}

// ---- the real binary (manual) ----------------------------------------------------------------

/// Manual check against an installed clickhousectl ≥ 0.5.0, read-only, in an empty temp project:
/// `cargo test -p wb-chctl --test runner -- --ignored real_chctl`. Skips if none is installed.
#[tokio::test]
#[ignore = "needs an installed clickhousectl"]
async fn real_chctl_local_clickhouse_list() {
    let mut extra = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        extra.push(PathBuf::from(home).join(".local/bin"));
    }
    let located = match wb_chctl::locate(None, &extra).await {
        Ok(l) => l,
        Err(LocateError::NotFound { .. }) => {
            eprintln!("skipped: clickhousectl not installed");
            return;
        }
        Err(e) => panic!("{e:?}"),
    };
    let sink = VecSink::new();
    let r = ChctlRunner::new(located, RunnerConfig::default(), sink.clone());
    let project = tempfile::tempdir().unwrap();
    let inv = Invocation::new(["local", "clickhouse", "list"])
        .json()
        .cwd(project.path());
    let v: Value = wb_chctl::json(&r, inv).await.unwrap();
    assert!(v["servers"].is_array(), "{v}");
    assert_eq!(v["total_servers"], 0);
    let inv = Invocation::new(["local", "clickhouse", "dotenv", "wb-missing"])
        .json()
        .cwd(project.path());
    match r.run(inv).await {
        Err(ChctlError::Runtime { code, .. }) => assert_eq!(code, "server_not_found"),
        other => panic!("{other:?}"),
    }
    eprintln!("ran {} with {}", r.version(), r.bin().display());
}

// ---- the Cloud request budget (FU-20) --------------------------------------------------------

#[tokio::test]
async fn a_runner_that_requires_the_budget_never_spawns_an_unbudgeted_cloud_call() {
    let dir = tempfile::tempdir().unwrap();
    let dump = dir.path().join("args");
    let (r, sink) = runner_with(RunnerConfig {
        require_budget: true,
        ..RunnerConfig::default()
    });
    let cloud = || {
        Invocation::new(["cloud", "org", "list", "--json"])
            .env("STUB_ARGS_DUMP", &dump.to_string_lossy())
            .env("STUB_STDOUT", "[]")
    };
    match r.run(cloud()).await {
        Err(ChctlError::Spawn(e)) => assert_eq!(e.to_string(), wb_chctl::runner::UNBUDGETED),
        other => panic!("{other:?}"),
    }
    assert!(r.stream_lines(cloud()).await.is_err());
    assert!(!dump.exists(), "an unbudgeted Cloud call was spawned");
    assert!(
        sink.latest()
            .iter()
            .all(|rec| rec.outcome == Outcome::SpawnFailed)
    );

    // Local commands are not budgeted; a ticket lets the Cloud call through, with its wait.
    let local = Invocation::new(["local", "list"]).env("STUB_STDOUT", "{}");
    assert!(r.run(local).await.is_ok());
    let ticket = wb_chctl::BudgetTicket {
        id: 1,
        granted_at: 0.0,
        queued_ms: 250,
    };
    let out = r.run(cloud().with_ticket(ticket)).await.unwrap();
    assert!(dump.exists());
    assert_eq!(out.record.queued_ms, Some(250));
}
