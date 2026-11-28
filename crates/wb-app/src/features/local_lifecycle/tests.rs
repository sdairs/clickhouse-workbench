#![allow(clippy::expect_used, clippy::unwrap_used)]
//! `rune::Runtime` tests of the lifecycle actions on the inline fake, with `/fixture/acme` open
//! (fake folders): the recorded invocations (argv and cwd), field errors, the confirm dialog,
//! toasts and the command log.

use std::path::Path;
use std::sync::Arc;

use rune::{Env, Runtime};
use wb_chctl::fake::{Scenario, fixtures_dir, scenarios_dir};
use wb_chctl::{CommandSink, FakeChctl, VecSink};

use super::*;
use crate::features::local_servers::scenes::{PROJECT, server};

const DT: f64 = 1.0 / 60.0;

fn scenario(name: &str, extra: &str) -> Scenario {
    let mut sc = Scenario::load(&scenarios_dir().join(name)).expect("scenario");
    if !extra.is_empty() {
        let head = "name = \"extra\"\nchctl_version = \"0.5.0\"\n";
        let more = Scenario::parse(&format!("{head}{extra}"), &fixtures_dir()).expect("extra");
        sc.rules.splice(0..0, more.rules);
    }
    sc
}

fn state_with(sc: Scenario, sink: Option<Arc<dyn CommandSink>>) -> (AppState, Arc<FakeChctl>) {
    let mut s = AppState::default();
    let sink = sink.unwrap_or_else(|| VecSink::new());
    let fake = Arc::new(FakeChctl::new(sc, sink));
    crate::services::start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, PROJECT);
    (s, fake)
}

fn state(name: &str) -> (AppState, Arc<FakeChctl>) {
    state_with(scenario(name, ""), None)
}

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt
}

fn frames(rt: &mut Runtime<AppState>, secs: f64) {
    // Tests change the state directly between frames: the view must re-run.
    rt.invalidate();
    for _ in 0..(secs / DT).ceil() as usize {
        rt.frame(DT);
    }
}

fn shown(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    let els = rt.elements();
    let e = els.iter().find(|e| e.key.as_deref() == Some(key))?;
    Some(
        e.label
            .clone()
            .or_else(|| e.text.clone())
            .unwrap_or_default(),
    )
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| (*s).to_owned()).collect()
}

fn calls_of(f: &FakeChctl, a: &[&str]) -> Vec<wb_chctl::fake::Call> {
    f.calls().into_iter().filter(|c| c.args == a).collect()
}

fn select(rt: &mut Runtime<AppState>, name: &str) {
    rt.state.shell.selection = Selection::Item {
        feature: crate::features::local_servers::FEATURE_ID,
        id: server(name).key(),
    };
    rt.invalidate();
    rt.frame(DT);
}

fn fill(rt: &mut Runtime<AppState>, name: &str, version: Option<&str>, http: &str) {
    let d = rt.state.local_lifecycle.start.as_mut().expect("dialog");
    d.name = TextEdit::new(name);
    d.version = version.map(str::to_owned);
    d.http = TextEdit::new(http);
    rt.invalidate();
    rt.frame(DT);
}

#[test]
fn starting_dev_on_latest_runs_the_exact_argv_in_the_project_and_the_row_turns_green() {
    let (s, fake) = state("local-start-ok.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.2);
    start::open(&mut rt.state, PROJECT.into(), None);
    frames(&mut rt, 0.2);
    fill(&mut rt, "dev", Some("latest"), "");
    assert_eq!(
        shown(&rt, "local_lifecycle/start/preview").as_deref(),
        Some("clickhousectl local clickhouse start dev --version latest --json")
    );
    click(&mut rt, "local_lifecycle/start/submit");
    frames(&mut rt, 1.0);
    let want = args(&[
        "local",
        "clickhouse",
        "start",
        "dev",
        "--version",
        "latest",
        "--json",
    ]);
    let starts = calls_of(&fake, &want.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(starts.len(), 1, "{:?}", fake.calls());
    assert_eq!(starts[0].cwd.as_deref(), Some(Path::new(PROJECT)));
    assert!(
        rt.state.local_lifecycle.start.is_none(),
        "success closes it"
    );
    let row = crate::features::sidebar_v2::projects_section::local_row_key(&server("dev"));
    assert_eq!(
        shown(&rt, &format!("{row}/dot")).as_deref(),
        Some("running")
    );
    let toast = rt.elements().into_iter().find(|e| {
        e.key
            .as_deref()
            .is_some_and(|k| k.starts_with("toast/job-"))
            && e.label.as_deref() == Some("Started dev")
    });
    assert!(toast.is_some(), "a precise toast");
    // What it started with is remembered for one-click Start.
    assert_eq!(
        rt.state
            .local_lifecycle
            .last_start
            .get(&server("dev").key())
            .and_then(|l| l.version.as_deref()),
        Some("latest")
    );
}

#[test]
fn port_in_use_lands_on_the_http_port_and_nothing_starts_twice() {
    let (s, fake) = state("local-start-port-in-use.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.2);
    start::open(&mut rt.state, PROJECT.into(), None);
    frames(&mut rt, 0.2);
    fill(&mut rt, "dev", None, "8123");
    click(&mut rt, "local_lifecycle/start/submit");
    frames(&mut rt, 1.0);
    assert!(
        rt.state.local_lifecycle.start.is_some(),
        "the dialog stays open"
    );
    let err = shown(&rt, "local_lifecycle/start/http-port/error").expect("error on the field");
    assert!(!err.is_empty());
    assert!(shown(&rt, "local_lifecycle/start/tcp-port/error").is_none());
    assert!(shown(&rt, "local_lifecycle/start/http-port/auto").is_some());
    frames(&mut rt, 3.0);
    let starts: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|c| c.args.starts_with(&args(&["local", "clickhouse", "start"])))
        .collect();
    assert_eq!(starts.len(), 1, "never retried: {starts:?}");
    assert_eq!(
        starts[0].args,
        args(&[
            "local",
            "clickhouse",
            "start",
            "dev",
            "--http-port",
            "8123",
            "--json"
        ])
    );
    // "Use automatic port" clears the field and its error.
    click(&mut rt, "local_lifecycle/start/http-port/auto");
    frames(&mut rt, 1.0);
    assert!(shown(&rt, "local_lifecycle/start/http-port/error").is_none());
    assert_eq!(
        rt.state.local_lifecycle.start.as_ref().unwrap().http.text,
        ""
    );
}

const REMOVE_RULE: &str = r#"
[[rule]]
argv = ["local", "clickhouse", "remove", "test", "--json"]
cwd = "/fixture/acme"
stdout = "chctl/local-clickhouse-remove.json"
"#;

#[test]
fn remove_is_disabled_on_running_rows_and_runs_after_the_confirm_on_stopped_ones() {
    let (s, fake) = state_with(scenario("local-servers-mixed.toml", REMOVE_RULE), None);
    let mut rt = runtime(s);
    frames(&mut rt, 0.2);
    select(&mut rt, "default");
    assert_eq!((REMOVE.enabled)(&rt.state), Err("Stop it first"));
    select(&mut rt, "test");
    assert_eq!((REMOVE.enabled)(&rt.state), Ok(()));
    assert!(REMOVE.destructive && STOP.destructive);
    let t = rt
        .state
        .inventory
        .store
        .get(&server("test"))
        .cloned()
        .unwrap();
    remove::remove(&mut rt.state, &t);
    frames(&mut rt, 0.2);
    assert_eq!(rt.state.env_tags.confirm.title(), Some("Remove test?"));
    assert!(calls_of(&fake, &["local", "clickhouse", "remove", "test", "--json"]).is_empty());
    click(&mut rt, "env_tags/confirm/ok");
    frames(&mut rt, 0.5);
    let removes = calls_of(&fake, &["local", "clickhouse", "remove", "test", "--json"]);
    assert_eq!(removes.len(), 1);
    assert_eq!(removes[0].cwd.as_deref(), Some(Path::new(PROJECT)));
}

#[test]
fn a_prod_server_needs_its_name_typed_to_remove() {
    let (s, _) = state_with(scenario("local-servers-mixed.toml", REMOVE_RULE), None);
    let mut rt = runtime(s);
    frames(&mut rt, 0.2);
    let id = server("test");
    let mut t = rt.state.inventory.store.get(&id).cloned().unwrap();
    rt.state.env_tags.tags.set(&id, wb_core::EnvTag::Prod);
    t.env = Some(wb_core::EnvTag::Prod);
    remove::remove(&mut rt.state, &t);
    frames(&mut rt, 0.2);
    assert!(shown(&rt, "env_tags/confirm/typed").is_some());
    assert!(!crate::features::env_tags::confirm::can_confirm(&rt.state));
}

#[test]
fn dotenv_writes_the_local_file_and_the_toast_and_inspector_name_it() {
    let (s, fake) = state("local-dotenv-ok.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.2);
    select(&mut rt, "default");
    assert_eq!((DOTENV.enabled)(&rt.state), Ok(()));
    dotenv::open(&mut rt.state, &server("default"));
    frames(&mut rt, 0.1);
    click(&mut rt, "local_lifecycle/dotenv/submit");
    frames(&mut rt, 0.5);
    let runs: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|c| c.args.get(2).is_some_and(|a| a == "dotenv"))
        .collect();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[0].args,
        args(&[
            "local",
            "clickhouse",
            "dotenv",
            "default",
            "--local",
            "--json"
        ])
    );
    assert!(!runs[0].args.iter().any(|a| a.contains("password")));
    assert_eq!(runs[0].cwd.as_deref(), Some(Path::new(PROJECT)));
    let toast = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("toast/job-"))
        })
        .expect("toast");
    assert!(toast.label.unwrap_or_default().contains(".env.local"));
    assert!(shown(&rt, "local_lifecycle/inspector/var/CLICKHOUSE_HTTP_PORT").is_some());
    assert!(rt.state.local_lifecycle.dotenv.is_none());
}

#[test]
fn dotenv_on_a_stopped_server_offers_start_first() {
    let (s, fake) = state("local-dotenv-not-running.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.2);
    // FU-18 18: the list agrees with the dialog: dev is stopped.
    assert_eq!(
        rt.state
            .inventory
            .store
            .get(&server("dev"))
            .map(|t| t.status),
        Some(wb_core::Status::Stopped)
    );
    select(&mut rt, "dev");
    dotenv::open(&mut rt.state, &server("dev"));
    frames(&mut rt, 0.1);
    click(&mut rt, "local_lifecycle/dotenv/submit");
    frames(&mut rt, 0.5);
    assert_eq!(
        shown(&rt, "local_lifecycle/dotenv/start-first").as_deref(),
        Some("Start dev first")
    );
    click(&mut rt, "local_lifecycle/dotenv/start-first");
    frames(&mut rt, 0.5);
    assert_eq!(
        calls_of(&fake, &["local", "clickhouse", "start", "dev", "--json"]).len(),
        1
    );
}

#[test]
fn the_inspector_says_which_config_the_app_last_started_with() {
    let (s, _) = state("local-start-ok.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.2);
    rt.state.local_lifecycle.last_start.insert(
        server("test").key(),
        start::LastStart {
            config: Some("low-memory.xml".into()),
            ..start::LastStart::default()
        },
    );
    select(&mut rt, "test");
    rt.state.shell.inspector.set_open(true);
    frames(&mut rt, 0.1);
    let line = shown(&rt, "local_lifecycle/inspector/last-config").expect("line");
    assert!(line.contains("low-memory.xml"));
    // And one-click Start passes it.
    assert_eq!(
        start_preview_of(&rt.state).as_deref(),
        Some(
            "cd /fixture/acme && clickhousectl local clickhouse start test --config low-memory.xml --json"
        )
    );
}

fn start_preview_of(s: &AppState) -> Option<String> {
    START.command_preview.and_then(|f| f(s))
}

const ALL_RULES: &str = r#"
[[rule]]
argv = ["local", "clickhouse", "start", "test", "--json"]
cwd = "/fixture/acme"
stdout_inline = "{\"name\": \"test\", \"pid\": 4343, \"http_port\": 8124, \"tcp_port\": 9001, \"version\": \"26.9.1.1312\"}\n"

[[rule]]
argv = ["local", "clickhouse", "stop", "default", "--json"]
cwd = "/fixture/acme"
stdout = "chctl/local-clickhouse-stop.stopped.json"

[[rule]]
argv = ["local", "clickhouse", "stop-all", "--json"]
cwd = "/fixture/acme"
stdout = "chctl/local-clickhouse-stop-all.partial.json"

[[rule]]
argv = ["local", "clickhouse", "dotenv", "default", "--local", "--json"]
cwd = "/fixture/acme"
stdout = "chctl/local-clickhouse-dotenv.json"
"#;

#[test]
fn every_action_lands_in_the_command_log_with_its_exact_argv() {
    let mut s0 = AppState::default();
    crate::features::commandlog::attach(&mut s0);
    let sink = crate::services::sink(&s0);
    let sc = scenario(
        "local-servers-mixed.toml",
        &format!("{ALL_RULES}{REMOVE_RULE}"),
    );
    let fake = Arc::new(FakeChctl::new(sc, sink));
    crate::services::start_inline(&mut s0, fake.clone());
    crate::features::projects::fixture(&mut s0, PROJECT);
    let mut rt = runtime(s0);
    frames(&mut rt, 0.2);
    let defaults = rt
        .state
        .inventory
        .store
        .get(&server("default"))
        .cloned()
        .unwrap();
    let test = rt
        .state
        .inventory
        .store
        .get(&server("test"))
        .cloned()
        .unwrap();
    start::one_click(&mut rt.state, &test.id);
    frames(&mut rt, 0.3);
    stop::stop(&mut rt.state, &defaults);
    frames(&mut rt, 0.3);
    dotenv::open(&mut rt.state, &defaults.id);
    dotenv::submit(&mut rt.state);
    frames(&mut rt, 0.3);
    stop::stop_all(&mut rt.state, Path::new(PROJECT));
    crate::features::env_tags::confirm::resolve(&mut rt.state, true);
    frames(&mut rt, 0.3);
    remove::remove(&mut rt.state, &test);
    crate::features::env_tags::confirm::resolve(&mut rt.state, true);
    frames(&mut rt, 0.3);
    let logged: Vec<Vec<String>> = rt
        .state
        .commandlog
        .log
        .records()
        .into_iter()
        .filter(|r| r.mutating)
        .map(|r| {
            assert_eq!(r.cwd.as_deref(), Some(Path::new(PROJECT)), "{r:?}");
            r.args
        })
        .collect();
    let want = [
        args(&["local", "clickhouse", "start", "test", "--json"]),
        args(&["local", "clickhouse", "stop", "default", "--json"]),
        args(&[
            "local",
            "clickhouse",
            "dotenv",
            "default",
            "--local",
            "--json",
        ]),
        args(&["local", "clickhouse", "stop-all", "--json"]),
        args(&["local", "clickhouse", "remove", "test", "--json"]),
    ];
    assert_eq!(logged, want);
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
}

#[test]
fn a_partly_failed_stop_all_ends_failed_in_the_jobs_dock() {
    let (s, _) = state_with(scenario("local-servers-mixed.toml", ALL_RULES), None);
    let mut rt = runtime(s);
    frames(&mut rt, 0.2);
    stop::stop_all(&mut rt.state, Path::new(PROJECT));
    crate::features::env_tags::confirm::resolve(&mut rt.state, true);
    frames(&mut rt, 0.3);
    crate::features::jobs::open_dock(&mut rt.state);
    frames(&mut rt, 0.1);
    let j = rt.state.jobs.runner.jobs().last().cloned().expect("a job");
    let key = format!("jobs/row/{}", j.id.0);
    let row = shown(&rt, &key).expect("the job's dock row");
    assert!(row.ends_with(": failed"), "{row}");
    let els = rt.elements();
    let row_path = els
        .iter()
        .find(|e| e.key.as_deref() == Some(key.as_str()))
        .map(|e| e.path.clone())
        .expect("the row");
    let under: Vec<_> = els
        .iter()
        .filter(|e| !e.exiting && e.path.starts_with(&row_path))
        .collect();
    let glyphs: Vec<String> = under
        .iter()
        .filter(|e| e.role == "image")
        .filter_map(|e| e.label.clone())
        .collect();
    assert_eq!(glyphs, ["failed"], "the row's status glyph");
    assert!(
        !under.iter().any(|e| e.text.as_deref() == Some("Done")),
        "no Done line"
    );
}

/// Whether the button keyed `key` is disabled (a disabled button can't take focus).
fn disabled(rt: &Runtime<AppState>, key: &str) -> bool {
    let els = rt.elements();
    let e = els
        .iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no {key}"));
    !e.focusable
}

/// FU-12 15: while the HTTP port still says "already in use", Start is disabled and pressing it
/// runs nothing; changing the field enables it again.
#[test]
fn start_waits_for_a_change_while_the_port_error_stands() {
    let (s, fake) = state("local-start-port-in-use.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.2);
    start::open(&mut rt.state, PROJECT.into(), None);
    frames(&mut rt, 0.2);
    fill(&mut rt, "dev", None, "8123");
    click(&mut rt, "local_lifecycle/start/submit");
    frames(&mut rt, 1.0);
    assert!(shown(&rt, "local_lifecycle/start/http-port/error").is_some());
    assert!(disabled(&rt, "local_lifecycle/start/submit"));
    start::submit(&mut rt.state);
    frames(&mut rt, 1.0);
    let starts = |f: &FakeChctl| {
        f.calls()
            .into_iter()
            .filter(|c| c.args.starts_with(&args(&["local", "clickhouse", "start"])))
            .count()
    };
    assert_eq!(starts(&fake), 1, "a blocked Start runs nothing");
    rt.state.local_lifecycle.start.as_mut().unwrap().http = TextEdit::new("8125");
    frames(&mut rt, 0.1);
    assert!(!disabled(&rt, "local_lifecycle/start/submit"));
}

/// FU-12 13: a server a Start job is still creating has a "starting" row in its project section
/// before any list has it.
#[test]
fn a_start_in_flight_shows_a_starting_row() {
    let (mut s, _) = state("local-start-ok.toml");
    s.local_lifecycle.tap.set_pace(Some(600.0));
    let mut rt = runtime(s);
    frames(&mut rt, 0.2);
    start::open(&mut rt.state, PROJECT.into(), None);
    frames(&mut rt, 0.2);
    fill(&mut rt, "dev", Some("latest"), "");
    click(&mut rt, "local_lifecycle/start/submit");
    frames(&mut rt, 0.5);
    assert!(rt.state.inventory.store.get(&server("dev")).is_none());
    let row = crate::features::sidebar_v2::projects_section::local_row_key(&server("dev"));
    assert!(rt.find(&row).is_some(), "a pending row for dev");
    let dot = shown(&rt, &format!("{row}/dot")).expect("its dot");
    assert_eq!(
        dot,
        crate::theme::StatusHue::Transition.key(),
        "the amber ◐"
    );
}

/// FU-12 14: after a partly failed Stop all, the inventory matches the count: `default`
/// stopped, `dev` still running.
#[test]
fn stop_all_refreshes_the_inventory_to_match_its_count() {
    let mut s = AppState::default();
    scenes::stop_all_partial(&mut s);
    let st = |n: &str| s.inventory.store.get(&server(n)).map(|t| t.status);
    assert_eq!(st("default"), Some(wb_core::Status::Stopped));
    assert_eq!(st("dev"), Some(wb_core::Status::Running));
}
