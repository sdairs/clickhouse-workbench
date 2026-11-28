//! `FakeChctl`, its scenarios and the fixture set (WB-005 acceptance criteria).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use wb_chctl::fake::{self, Pattern, Scenario, ScenarioError};
use wb_chctl::{
    Chctl, ChctlError, ErrorEnvelope, FakeChctl, Invocation, Outcome, Output, Secret, StreamEvent,
    VecSink,
};

fn workbench() -> PathBuf {
    fake::fixtures_dir().parent().unwrap().to_owned()
}

fn scenario(text: &str) -> Scenario {
    Scenario::parse(text, &fake::fixtures_dir()).unwrap()
}

fn fake_of(text: &str) -> (FakeChctl, Arc<VecSink>) {
    let sink = VecSink::new();
    (FakeChctl::new(scenario(text), sink.clone()), sink)
}

fn load(name: &str) -> FakeChctl {
    let s = Scenario::load(&fake::scenarios_dir().join(name)).unwrap();
    FakeChctl::new(s, VecSink::new())
}

fn inv(args: &[&str]) -> Invocation {
    Invocation::new(args.iter().copied())
}

fn stdout(r: Result<Output, ChctlError>) -> String {
    r.unwrap().stdout
}

/// Results compared across `run` and `respond_now` (records differ only in timing).
fn summary(r: &Result<Output, ChctlError>) -> String {
    match r {
        Ok(o) => format!("ok {:?} {:?}", o.stdout, o.record.outcome),
        Err(e) => format!("err {e:?}"),
    }
}

const HEAD: &str = "name = \"t\"\nchctl_version = \"0.5.0\"\n";

#[test]
fn matching_exact_star_tail_and_first_match_wins() {
    let (f, _) = fake_of(&format!(
        r#"{HEAD}
        [[rule]]
        argv = ["local", "list", "--json"]
        stdout_inline = "exact"
        [[rule]]
        argv = ["cloud", "service", "get", "*", "**"]
        stdout_inline = "get"
        [[rule]]
        argv = ["cloud", "service", "get", "x"]
        stdout_inline = "never: shadowed"
        [[rule]]
        argv = ["cloud", "**"]
        stdout_inline = "cloud"
        "#
    ));
    assert_eq!(
        stdout(f.respond_now(&inv(&["local", "list", "--json"]))),
        "exact"
    );
    assert_eq!(
        stdout(f.respond_now(&inv(&["cloud", "service", "get", "x"]))),
        "get"
    );
    assert_eq!(
        stdout(f.respond_now(&inv(&[
            "cloud", "service", "get", "x", "--org-id", "o", "--json"
        ]))),
        "get"
    );
    assert_eq!(
        stdout(f.respond_now(&inv(&["cloud", "service", "get"]))),
        "cloud"
    );
    assert_eq!(stdout(f.respond_now(&inv(&["cloud"]))), "cloud");
    let rules: Vec<_> = f.calls().into_iter().map(|c| c.rule).collect();
    assert_eq!(rules, [Some(0), Some(1), Some(1), Some(3), Some(3)]);
    assert!(f.unmatched().is_empty());

    // `--json` is a normal token, so leaving it off doesn't match.
    let e = f.respond_now(&inv(&["local", "list"])).unwrap_err();
    match e {
        ChctlError::Usage { stderr } => {
            assert_eq!(stderr.trim(), "fake-chctl: no rule for local list");
        }
        other => panic!("{other:?}"),
    }
    let unmatched = f.unmatched();
    assert_eq!(unmatched.len(), 1);
    assert_eq!(unmatched[0].args, ["local", "list"]);
    assert_eq!(unmatched[0].rule, None);
}

#[test]
fn matching_cwd_and_env() {
    let (f, _) = fake_of(&format!(
        r#"{HEAD}
        [[rule]]
        argv = ["local", "clickhouse", "list", "--json"]
        cwd = "*/acme"
        stdout_inline = "acme"
        [[rule]]
        argv = ["cloud", "org", "list", "--json"]
        env = {{ CLICKHOUSE_CLOUD_API_KEY = "test-*" }}
        stdout_inline = "env"
        "#
    ));
    let list = || inv(&["local", "clickhouse", "list", "--json"]);
    assert_eq!(
        stdout(f.respond_now(&list().cwd("/home/user/acme"))),
        "acme"
    );
    assert!(f.respond_now(&list().cwd("/home/user/other")).is_err());
    assert!(
        f.respond_now(&list()).is_err(),
        "no cwd never matches a cwd rule"
    );

    let orgs = || inv(&["cloud", "org", "list", "--json"]);
    assert_eq!(
        stdout(f.respond_now(&orgs().env("CLICKHOUSE_CLOUD_API_KEY", "test-key"))),
        "env"
    );
    assert_eq!(
        stdout(f.respond_now(
            &orgs().secret_env("CLICKHOUSE_CLOUD_API_KEY", Secret::from("test-secret"))
        )),
        "env"
    );
    assert!(
        f.respond_now(&orgs().env("CLICKHOUSE_CLOUD_API_KEY", "prod"))
            .is_err()
    );
    assert!(f.respond_now(&orgs()).is_err());
    assert_eq!(f.unmatched().len(), 4);
}

#[test]
fn matching_project_dir_and_cloud_clickhouse_aliases() {
    let (f, _) = fake_of(&format!(
        r#"{HEAD}
        [[rule]]
        argv = ["cloud", "service", "list", "--org-id", "*", "--json"]
        stdout_inline = "listed"
        [[rule]]
        argv = ["cloud", "use", "--json"]
        env = {{ CLICKHOUSECTL_PROJECT_DIR = "*/acme" }}
        stdout = "chctl/cloud-use.pinned.json"
        "#
    ));
    for group in ["service", "clickhouse", "ch"] {
        let call = inv(&["cloud", group, "list", "--org-id", "o", "--json"]);
        assert_eq!(stdout(f.respond_now(&call)), "listed", "{group}");
    }
    let ok = inv(&["cloud", "use", "--json"]).project_dir(PathBuf::from("/home/user/acme"));
    let out = stdout(f.respond_now(&ok));
    let pinned: wb_chctl::models::cloud_use::CloudUse = wb_chctl::decode(&out).unwrap();
    assert!(pinned.is_pinned());
    let miss = inv(&["cloud", "use", "--json"]).project_dir(PathBuf::from("/home/user/other"));
    assert!(f.respond_now(&miss).is_err());
}

#[test]
fn when_and_set_flags() {
    let (f, _) = fake_of(&format!(
        r#"{HEAD}
        initial_flags = ["signed-in"]
        [[rule]]
        argv = ["cloud", "service", "start", "**"]
        when = "signed-in"
        set = ["start-requested"]
        stdout_inline = "accepted"
        [[rule]]
        argv = ["cloud", "service", "get", "*"]
        when = "start-requested"
        stdout_inline = "starting"
        [[rule]]
        argv = ["cloud", "service", "get", "*"]
        stdout_inline = "stopped"
        "#
    ));
    assert_eq!(f.flags(), ["signed-in"]);
    let get = || inv(&["cloud", "service", "get", "s"]);
    assert_eq!(stdout(f.respond_now(&get())), "stopped");
    assert_eq!(
        stdout(f.respond_now(&inv(&["cloud", "service", "start", "s"]))),
        "accepted"
    );
    assert_eq!(f.flags(), ["signed-in", "start-requested"]);
    assert_eq!(stdout(f.respond_now(&get())), "starting");
    f.clear_flag("start-requested");
    assert_eq!(stdout(f.respond_now(&get())), "stopped");
    f.clear_flag("signed-in");
    assert!(
        f.respond_now(&inv(&["cloud", "service", "start", "s"]))
            .is_err()
    );
    f.set_flag("start-requested");
    assert_eq!(stdout(f.respond_now(&get())), "starting");
}

#[test]
fn starting_twice_then_running_repeats() {
    let f = load("m0-demo.toml");
    let get = || {
        inv(&[
            "cloud",
            "service",
            "get",
            "00000000-0000-4000-8000-000000000004",
            "--org-id",
            "o",
        ])
        .json()
    };
    let state = |r| {
        let v: serde_json::Value = serde_json::from_str(&stdout(r)).unwrap();
        v["state"].as_str().unwrap().to_owned()
    };
    assert_eq!(state(f.respond_now(&get())), "stopped");
    f.set_flag("start-requested");
    let seen: Vec<String> = (0..4).map(|_| state(f.respond_now(&get()))).collect();
    assert_eq!(seen, ["starting", "starting", "running", "running"]);
    assert!(f.unmatched().is_empty());
}

#[test]
fn m0_service_list_follows_the_start() {
    let f = load("m0-demo.toml");
    let svc = "00000000-0000-4000-8000-000000000004";
    let call = |verb: &str| {
        let mut args = vec!["cloud", "service", verb];
        if verb != "list" {
            args.push(svc);
        }
        args.extend(["--org-id", "o"]);
        f.respond_now(&inv(&args).json())
    };
    let listed = |r| {
        let v: serde_json::Value = serde_json::from_str(&stdout(r)).unwrap();
        let events = v
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == svc)
            .unwrap()
            .clone();
        events["state"].as_str().unwrap().to_owned()
    };
    assert_eq!(listed(call("list")), "stopped");
    call("start").unwrap();
    assert_eq!(listed(call("list")), "starting");
    for _ in 0..2 {
        call("get").unwrap();
        assert_eq!(listed(call("list")), "starting", "list ran ahead of get");
    }
    call("get").unwrap();
    assert_eq!(listed(call("list")), "running");
    assert!(f.unmatched().is_empty());
}

#[test]
fn sequences_are_per_instance() {
    let text = format!(
        "{HEAD}[[rule]]\nargv = [\"x\"]\nsequence = [ {{ stdout_inline = \"1\" }}, {{ stdout_inline = \"2\" }} ]\n"
    );
    let (a, _) = fake_of(&text);
    let (b, _) = fake_of(&text);
    assert_eq!(stdout(a.respond_now(&inv(&["x"]))), "1");
    assert_eq!(stdout(a.respond_now(&inv(&["x"]))), "2");
    assert_eq!(stdout(b.respond_now(&inv(&["x"]))), "1");
}

/// An invocation that `rule` matches: `*` → a token, `**` → nothing, globs filled in.
fn invocation_for(rule: &wb_chctl::fake::Rule) -> Invocation {
    let args: Vec<String> = rule
        .argv
        .iter()
        .filter_map(|p| match p {
            Pattern::Exact(t) => Some(t.clone()),
            Pattern::One => Some("x".to_owned()),
            Pattern::Tail => None,
        })
        .collect();
    let fill = |g: &str| g.replace('*', "/home/user").replace('?', "a");
    let mut i = Invocation::new(args);
    if let Some(c) = &rule.cwd {
        i = i.cwd(fill(c));
    }
    for (k, v) in &rule.env {
        i = i.env(k, &fill(v));
    }
    i
}

#[tokio::test(start_paused = true)]
async fn respond_now_and_run_agree_on_every_m0_rule() {
    let s = Scenario::load(&fake::scenarios_dir().join("m0-demo.toml")).unwrap();
    for (i, rule) in s.rules.iter().enumerate() {
        let now = FakeChctl::new(s.clone(), VecSink::new());
        let run = FakeChctl::new(s.clone(), VecSink::new());
        for f in [&now, &run] {
            for flag in f.flags() {
                f.clear_flag(&flag);
            }
            if let Some(flag) = &rule.when {
                f.set_flag(flag);
            }
        }
        let call = invocation_for(rule);
        // Three calls each, so sequences are compared step by step.
        for _ in 0..3 {
            let a = now.respond_now(&call);
            let b = run.run(call.clone()).await;
            assert_eq!(summary(&a), summary(&b), "rule {i}: {:?}", call.args);
        }
        assert_eq!(now.calls()[0].rule, Some(i), "rule {i} is shadowed");
        assert_eq!(now.calls(), run.calls());
        assert_eq!(now.flags(), run.flags());
    }
}

#[tokio::test(start_paused = true)]
async fn hang_times_out_like_the_runner() {
    let (f, sink) = fake_of(&format!("{HEAD}[[rule]]\nargv = [\"x\"]\nhang = true\n"));
    let r = f.run(inv(&["x"]).timeout(Duration::from_millis(50))).await;
    assert!(matches!(r, Err(ChctlError::Timeout)), "{r:?}");
    assert!(matches!(
        f.respond_now(&inv(&["x"])),
        Err(ChctlError::Timeout)
    ));
    let outcomes: Vec<_> = sink.latest().into_iter().map(|r| r.outcome).collect();
    assert_eq!(outcomes, [Outcome::TimedOut, Outcome::TimedOut]);

    // A delay longer than the timeout is a timeout too; a shorter one answers.
    let (f, _) = fake_of(&format!(
        "{HEAD}[[rule]]\nargv = [\"x\"]\nstdout_inline = \"late\"\ndelay_ms = 500\n"
    ));
    let r = f.run(inv(&["x"]).timeout(Duration::from_millis(100))).await;
    assert!(matches!(r, Err(ChctlError::Timeout)));
    assert_eq!(stdout(f.run(inv(&["x"])).await), "late");
}

#[test]
fn exit_one_and_four_fixtures_keep_their_codes() {
    let (f, _) = fake_of(&format!(
        r#"{HEAD}
        [[rule]]
        argv = ["local", "clickhouse", "dotenv", "*", "--json"]
        exit = 1
        stderr = "chctl/errors/server-not-found-in-project.stderr"
        [[rule]]
        argv = ["cloud", "service", "get", "*", "--json"]
        exit = 1
        stderr = "chctl/errors/debug-then-envelope.stderr"
        [[rule]]
        argv = ["cloud", "**"]
        exit = 4
        stderr = "chctl/errors/auth-required.stderr"
        "#
    ));
    match f.respond_now(&inv(&["local", "clickhouse", "dotenv", "dev", "--json"])) {
        Err(e @ ChctlError::Runtime { .. }) => {
            assert_eq!(e.code(), Some("server_not_found"));
            assert_eq!(e.envelope().unwrap().guidance.len(), 3);
        }
        other => panic!("{other:?}"),
    }
    match f.respond_now(&inv(&["cloud", "service", "get", "s", "--json"])) {
        Err(e @ ChctlError::Runtime { .. }) => assert_eq!(e.code(), Some("resource_not_found")),
        other => panic!("{other:?}"),
    }
    match f.respond_now(&inv(&["cloud", "org", "list", "--json"])) {
        Err(ChctlError::AuthRequired { code, .. }) => assert_eq!(code, "auth_required"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn errors_scenario_fails_every_command_distinctly() {
    let f = load("errors.toml");
    let kind = |args: &[&str]| match f.respond_now(&inv(args)) {
        Ok(o) => match wb_chctl::decode::<serde_json::Value>(&o.stdout) {
            Ok(_) => "ok".to_owned(),
            Err(_) => "decode".to_owned(),
        },
        Err(e) => match e {
            ChctlError::Runtime { code, .. } => format!("runtime:{code}"),
            ChctlError::AuthRequired { code, .. } => format!("auth:{code}"),
            ChctlError::Usage { .. } => "usage".to_owned(),
            ChctlError::Cancelled => "cancelled".to_owned(),
            ChctlError::Timeout => "timeout".to_owned(),
            ChctlError::Crashed { status, .. } => format!("crashed:{status:?}"),
            other => format!("{other:?}"),
        },
    };
    let seen = [
        kind(&["local", "clickhouse", "list", "--json"]),
        kind(&["local", "clickhouse", "list", "--global", "--json"]),
        kind(&["local", "postgres", "list", "--json"]),
        kind(&["local", "list", "--json"]),
        kind(&["local", "which", "--json"]),
        kind(&["local", "clickhouse", "stop", "dev", "--json"]),
        kind(&["cloud", "auth", "status", "--json"]),
        kind(&["cloud", "service", "list", "--json"]),
        kind(&["cloud", "service", "get", "s", "--json"]),
        kind(&["cloud", "org", "list", "--json"]),
        kind(&["update", "--json"]),
    ];
    assert_eq!(
        seen,
        [
            "runtime:resource_not_found",
            "timeout",
            "runtime:docker_unavailable",
            "decode",
            "usage",
            "runtime:server_not_found",
            "crashed:Some(137)",
            "cancelled",
            "runtime:unparsed",
            "auth:auth_required",
            "runtime:server_not_found",
        ]
    );
    assert!(f.unmatched().is_empty());
    assert_eq!(
        stdout(f.respond_now(&inv(&["--version"]))).trim(),
        "clickhousectl 0.5.0"
    );
}

#[tokio::test]
async fn records_match_the_runner_shape() {
    let (f, sink) = fake_of(&format!(
        "{HEAD}[[rule]]\nargv = [\"cloud\", \"auth\", \"login\", \"**\"]\nexit = 1\nstderr_inline = \"nope\"\n"
    ));
    let call = inv(&[
        "cloud",
        "auth",
        "login",
        "--api-key",
        "k",
        "--api-secret",
        "wb-sentinel",
    ])
    .label("Log in")
    .mutating();
    let _ = f.run(call).await;
    let records = sink.records();
    let outcomes: Vec<_> = records.iter().map(|r| r.outcome.clone()).collect();
    assert_eq!(
        outcomes,
        [
            Outcome::Queued,
            Outcome::Running,
            Outcome::Failed {
                exit: 1,
                code: Some("unparsed".to_owned())
            }
        ]
    );
    let last = records.last().unwrap();
    assert!(last.mutating);
    assert_eq!(last.label.as_deref(), Some("Log in"));
    assert_eq!(last.actor, "app:workbench");
    assert!(last.duration_ms.is_some());
    let shown = format!("{:?} {:?}", records, f.calls());
    assert!(!shown.contains("wb-sentinel"), "{shown}");
}

#[tokio::test]
async fn stream_lines_splits_stdout() {
    let (f, _) = fake_of(&format!(
        "{HEAD}[[rule]]\nargv = [\"update\", \"--json\"]\nstdout_inline = \"a\\nb\\n\"\n[[rule]]\nargv = [\"x\"]\nexit = 3\n"
    ));
    let (lines, exit) = f
        .stream_lines(inv(&["update", "--json"]))
        .await
        .unwrap()
        .collect()
        .await;
    assert_eq!(lines, ["a", "b"]);
    assert_eq!(exit.unwrap().outcome, Outcome::Ok);
    let mut s = f.stream_lines(inv(&["x"])).await.unwrap();
    match s.next().await {
        Some(StreamEvent::Exit(r)) => assert!(matches!(*r, Err(ChctlError::Cancelled))),
        other => panic!("{other:?}"),
    }
    assert_eq!(f.version(), &semver::Version::new(0, 5, 0));
}

#[test]
fn every_scenario_loads_with_its_fixtures() {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(fake::scenarios_dir()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "toml") {
            // `load` reads every referenced fixture, so a missing one is `MissingFixture`.
            let s = Scenario::load(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert_eq!(path.file_stem().unwrap().to_string_lossy(), s.name);
            names.push(s.name);
        }
    }
    names.sort();
    // Whatever scenarios exist load; the ones other tests name are among them.
    for want in ["empty", "m0-demo"] {
        assert!(names.iter().any(|n| n == want), "{want} missing: {names:?}");
    }
    let missing = Scenario::parse(
        &format!("{HEAD}[[rule]]\nargv = [\"x\"]\nstdout = \"chctl/nope.json\"\n"),
        &fake::fixtures_dir(),
    );
    assert!(matches!(missing, Err(ScenarioError::MissingFixture(_))));
}

#[test]
fn empty_scenario_answers_only_version() {
    let f = fake::headless_default(VecSink::new()).unwrap();
    assert_eq!(f.scenario().name, "empty");
    assert!(f.respond_now(&inv(&["--version"])).is_ok());
    assert!(
        f.respond_now(&inv(&["local", "clickhouse", "list", "--json"]))
            .is_err()
    );
    assert_eq!(f.unmatched().len(), 1);
}

#[test]
fn resolve_tries_cwd_then_workbench_then_scenarios() {
    let m0 = fake::scenarios_dir().join("m0-demo.toml");
    let same = |p: PathBuf| p.canonicalize().unwrap() == m0.canonicalize().unwrap();
    assert!(same(fake::resolve("fixtures/scenarios/m0-demo.toml")));
    assert!(same(fake::resolve("m0-demo.toml")));
    assert!(same(fake::resolve("m0-demo")));
    assert!(same(fake::resolve(m0.to_str().unwrap())));
    assert_eq!(fake::resolve("nope.toml"), Path::new("nope.toml"));
    assert!(matches!(
        Scenario::load(&fake::resolve("nope.toml")),
        Err(ScenarioError::Io(_))
    ));
}

#[test]
fn every_json_fixture_parses_and_every_envelope_reads() {
    let chctl = fake::fixtures_dir().join("chctl");
    for entry in std::fs::read_dir(&chctl).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "json") {
            let text = std::fs::read_to_string(&path).unwrap();
            serde_json::from_str::<serde_json::Value>(&text)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        }
    }
    for entry in std::fs::read_dir(chctl.join("errors")).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let parsed = ErrorEnvelope::parse_stderr(&text);
        // clap's usage text is the one stderr fixture with no envelope.
        let is_usage = path.file_name().is_some_and(|n| n == "usage.stderr");
        assert_eq!(parsed.is_none(), is_usage, "{}", path.display());
    }
}

fn scrubber() -> Command {
    let mut c = Command::new("python3");
    c.arg(workbench().join("scripts/scrub-fixture.py"));
    c
}

#[test]
fn scrubber_check_passes_over_all_fixtures() {
    let out = scrubber()
        .arg("--check")
        .arg(fake::fixtures_dir())
        .output()
        .expect("python3 runs scripts/scrub-fixture.py");
    assert!(
        out.status.success(),
        "fixtures leak: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn scrubber_scrubs_and_check_catches_leaks() {
    let home = std::env::var("HOME").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let leak = dir.path().join("leak.json");
    let raw = format!(
        r#"{{"servers":[{{"name":"default","pid":123,"project":"{home}/code/acme","started":"2026-03-04T05:06:07Z","email":"someone@corp.invalid"}}]}}"#
    );
    std::fs::write(&leak, &raw).unwrap();
    let check = || scrubber().arg("--check").arg(dir.path()).output().unwrap();
    assert!(
        !check().status.success(),
        "a $HOME path must fail the check"
    );

    let st = scrubber()
        .arg("--project")
        .arg(format!("{home}/code/acme"))
        .arg(&leak)
        .status()
        .unwrap();
    assert!(st.success());
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&leak).unwrap()).unwrap();
    let s = &v["servers"][0];
    assert_eq!(s["pid"], 4242);
    assert_eq!(s["project"], "/home/user/acme");
    assert_eq!(s["started"], "2026-01-01T00:00:00Z");
    assert_eq!(s["email"], "user@example.com");
    assert!(check().status.success(), "scrubbed file still leaks");

    for bad in [
        "contact: ops@corp.invalid".to_owned(),
        r#"{"api_secret": "4b1dABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"}"#.to_owned(),
    ] {
        std::fs::write(&leak, bad).unwrap();
        assert!(!check().status.success());
    }
}

#[test]
fn fixtures_dir_resolves_at_run_time() {
    let here = fake::fixtures_dir();
    assert!(
        here.join("scenarios/m0-demo.toml").is_file(),
        "{}",
        here.display()
    );
    let workbench = here.parent().unwrap().to_owned();

    // The override wins, as given.
    let other = PathBuf::from("/fixture/elsewhere/fixtures");
    let got = fake::fixtures_dir_from(Some(other.clone().into()), None, None);
    assert_eq!(got, other);

    // From the repo root and from a crate dir (as `cargo test` runs).
    let from_root = fake::fixtures_dir_from(None, Some(workbench.clone()), None);
    assert_eq!(from_root, workbench.join("fixtures"));
    let from_crate = fake::fixtures_dir_from(None, Some(workbench.join("crates/wb-chctl")), None);
    assert_eq!(from_crate, workbench.join("fixtures"));

    // Both standalone repos (`<repo>/fixtures`) and nested `checkout/workbench/fixtures` layouts
    // resolve from inside the repo, from a nested checkout parent, and from the executable path,
    // with cwd beating exe, which beats the build-time path.
    let dir = tempfile::tempdir().unwrap();
    let standalone = dir.path().join("standalone");
    std::fs::create_dir_all(standalone.join("fixtures/scenarios")).unwrap();
    std::fs::create_dir_all(standalone.join("crates/wb-chctl")).unwrap();
    assert_eq!(
        fake::fixtures_dir_from(None, Some(standalone.clone()), None),
        standalone.join("fixtures")
    );
    assert_eq!(
        fake::fixtures_dir_from(None, Some(standalone.join("crates/wb-chctl")), None),
        standalone.join("fixtures")
    );

    let copy = dir.path().join("checkout/workbench");
    std::fs::create_dir_all(copy.join("fixtures/scenarios")).unwrap();
    std::fs::create_dir_all(copy.join("crates/wb-chctl")).unwrap();
    let from_nested_root = fake::fixtures_dir_from(None, Some(dir.path().join("checkout")), None);
    assert_eq!(from_nested_root, copy.join("fixtures"));

    let exe = copy.join("target/debug/deps/fake-0123");
    let got = fake::fixtures_dir_from(None, Some(dir.path().join("nowhere")), Some(exe.clone()));
    assert_eq!(got, copy.join("fixtures"));
    let got = fake::fixtures_dir_from(None, Some(workbench.clone()), Some(exe));
    assert_eq!(got, workbench.join("fixtures"));

    // Nothing found: the checkout this crate was built in.
    let got = fake::fixtures_dir_from(None, Some(dir.path().join("nowhere")), None);
    assert!(got.join("scenarios").is_dir(), "{}", got.display());
}
