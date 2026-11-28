#![allow(clippy::expect_used, clippy::unwrap_used)]
//! `rune::Runtime` tests of the Postgres rows and lifecycle on the inline fake, with
//! `/fixture/acme` open (fake folders) and an in-memory keychain.

use std::path::Path;
use std::sync::Arc;

use rune::{Env, Runtime};
use wb_chctl::FakeChctl;
use wb_chctl::fake::{Call, Scenario, scenarios_dir};
use wb_core::secrets::{MemoryStore, SecretKind, SecretStore};
use wb_core::{Engine, Lane, RefreshKind, Scheduler, TargetId};

use super::scenes::{SENTINEL, pg};
use super::*;
use crate::features::local_servers::scenes::{PROJECT, server};
use crate::widgets::secret_reveal::MASK;

const DT: f64 = 1.0 / 60.0;

/// `scenario` with the fixtures' `<redacted>` swapped for WB-048's sentinel (fixtures may not
/// hold it).
fn load(scenario: &str) -> Scenario {
    let mut sc = Scenario::load(&scenarios_dir().join(format!("{scenario}.toml"))).unwrap();
    for r in &mut sc.rules {
        for (resp, _) in &mut r.responses {
            resp.stdout = resp.stdout.replace("<redacted>", SENTINEL);
        }
    }
    sc
}

fn app(scenario: &str) -> (AppState, Arc<FakeChctl>, Arc<MemoryStore>) {
    let mut s = AppState::default();
    s.env_tags.use_store(None);
    let fake = Arc::new(FakeChctl::new(load(scenario), crate::services::sink(&s)));
    crate::services::start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, PROJECT);
    let keychain = Arc::new(MemoryStore::new());
    s.local_postgres.secrets = Some(keychain.clone());
    crate::services::tick_now(&mut s, 0.0);
    (s, fake, keychain)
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
    rt.invalidate();
    for _ in 0..(secs / DT).ceil() as usize {
        rt.frame(DT);
    }
}

fn el<'a>(els: &'a [rune::ElementInfo], key: &str) -> Option<&'a rune::ElementInfo> {
    els.iter().find(|e| e.key.as_deref() == Some(key))
}

fn has(rt: &Runtime<AppState>, key: &str) -> bool {
    el(&rt.elements(), key).is_some()
}

/// The status word a row's dot says (its hue's key).
fn dot(rt: &Runtime<AppState>, row_key: &str) -> String {
    let els = rt.elements();
    let k = format!("{row_key}/dot");
    let e = el(&els, &k).unwrap_or_else(|| panic!("no {k}"));
    e.label.clone().unwrap_or_default()
}

fn text_of(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    let els = rt.elements();
    el(&els, key).and_then(|e| e.text.clone().or_else(|| e.label.clone()))
}

/// Every label, text and help in the tree, joined.
fn tree_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .iter()
        .flat_map(|e| [e.label.clone(), e.text.clone(), e.help.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    rt.invalidate();
    rt.frame(DT);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    frames(rt, 0.1);
}

fn calls(f: &FakeChctl, prefix: &[&str]) -> Vec<Call> {
    f.calls()
        .into_iter()
        .filter(|c| c.args.len() >= prefix.len() && c.args[..prefix.len()] == *prefix)
        .collect()
}

fn select(rt: &mut Runtime<AppState>, id: &TargetId) {
    super::select(&mut rt.state, id.key());
    rt.state.shell.inspector.set_open(true);
    frames(rt, 0.05);
}

fn row(id: &TargetId) -> String {
    crate::features::sidebar_v2::projects_section::local_row_key(id)
}

#[test]
fn one_name_two_majors_are_two_rows_after_the_clickhouse_rows() {
    let (mut s, _, _) = app("local-pg-mixed");
    scenes::mixed(&mut s);
    let rt = runtime(s);
    let (r18, r17) = (row(&pg("default-pg18")), row(&pg("default-pg17")));
    assert_ne!(r18, r17);
    // UX v2 keeps sidebar rows compact; version & port live in the tooltip/detail formatter.
    let t18 = rt.state.inventory.store.get(&pg("default-pg18")).unwrap();
    let t17 = rt.state.inventory.store.get(&pg("default-pg17")).unwrap();
    assert_eq!(rows::sidebar_detail(&rt.state, t18), "pg18 · :5433");
    assert_eq!(rows::sidebar_detail(&rt.state, t17), "pg17");
    assert_eq!(dot(&rt, &r18), "running");
    assert_eq!(dot(&rt, &r17), "stopped");
    let y = |k: &str| rt.find(k).unwrap_or_else(|| panic!("no {k}")).1;
    let ch = crate::features::sidebar_v2::projects_section::local_row_key(&server("test"));
    assert!(
        y(&ch) < y(&r17) && y(&r17) < y(&r18),
        "ClickHouse first, then pg17, pg18"
    );
    assert!(has(&rt, "local_postgres/inspector/status"));
    assert!(!has(&rt, &rows::docker_key(Path::new(PROJECT))));
}

#[test]
fn docker_down_turns_postgres_unknown_and_leaves_clickhouse_running() {
    let (mut s, _, _) = app("local-pg-docker-down");
    scenes::docker_down(&mut s);
    let rt = runtime(s);
    for k in ["default-pg18", "default-pg17"] {
        assert_eq!(dot(&rt, &row(&pg(k))), "unknown");
    }
    let t18 = rt.state.inventory.store.get(&pg("default-pg18")).unwrap();
    assert!(rows::sidebar_detail(&rt.state, t18).contains(rows::DOCKER_DETAIL));
    let ch = crate::features::sidebar_v2::projects_section::local_row_key(&server("default"));
    assert_eq!(dot(&rt, &ch), "running");
    let msg = text_of(&rt, "local_postgres/inspector/message").unwrap();
    assert!(msg.contains("docker context show"), "{msg}");
}

#[test]
fn the_docker_down_lane_backs_off_to_thirty_seconds_and_returns_to_five() {
    let mut s = Scheduler::default();
    let kind = RefreshKind::LocalProject(PROJECT.into());
    s.watch(kind.clone());
    let lane = Lane {
        kind: kind.clone(),
        engine: Some(Engine::Postgres),
    };
    let docker = wb_chctl::ChctlError::Runtime {
        code: DOCKER_UNAVAILABLE.into(),
        message: "Docker is not available".into(),
        details: None,
        raw: serde_json::Value::Null,
    };
    let mut seen = Vec::new();
    for i in 0..6 {
        let t = f64::from(i) * 100.0;
        s.refresh_now(&kind);
        s.due_lanes(t);
        s.completed_lane(&lane, Err(&docker), t);
        seen.push(s.interval(&lane, t).unwrap());
    }
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
    assert_eq!(seen.last(), Some(&30.0));
    s.refresh_now(&kind);
    s.due_lanes(700.0);
    s.completed_lane(&lane, Ok(()), 700.0);
    assert_eq!(s.interval(&lane, 700.0), Some(5.0));
}

#[test]
fn a_fresh_start_reveals_the_password_once_and_saves_it_under_the_target() {
    let (s, fake, keychain) = app("local-pg-start-fresh");
    let mut rt = runtime(s);
    start::open(&mut rt.state, PROJECT.into());
    rt.state.local_postgres.start.as_mut().unwrap().name = rune::TextEdit::new("app");
    frames(&mut rt, 0.05);
    assert_eq!(
        text_of(&rt, "local_postgres/start/preview").as_deref(),
        Some("clickhousectl local postgres start app --version 18 --json")
    );
    click(&mut rt, "local_postgres/start/submit");
    frames(&mut rt, 0.5);
    let starts = calls(&fake, &["local", "postgres", "start"]);
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].cwd.as_deref(), Some(Path::new(PROJECT)));
    assert!(rt.state.local_postgres.start.is_none(), "the dialog closed");
    assert!(has(&rt, "local_postgres/password"));
    assert_eq!(
        text_of(&rt, "local_postgres/password/value").as_deref(),
        Some(MASK)
    );
    assert_eq!(
        text_of(&rt, "local_postgres/password/port").as_deref(),
        Some("5434")
    );
    assert!(!tree_text(&rt).contains(SENTINEL), "masked until revealed");
    let log = serde_json::to_string(&rt.state.commandlog.log.records()).unwrap();
    assert!(
        log.contains("\"start\"") && !log.contains(SENTINEL),
        "{log}"
    );
    click(&mut rt, "local_postgres/password/keychain");
    let id = pg("app-pg18");
    let saved = keychain.get(&id, SecretKind::Password).unwrap();
    assert_eq!(
        saved.map(|s| s.expose().to_owned()).as_deref(),
        Some(SENTINEL)
    );
    assert!(has(&rt, "local_postgres/password/saved"));
    click(&mut rt, "local_postgres/password/reveal");
    assert_eq!(
        text_of(&rt, "local_postgres/password/value").as_deref(),
        Some(SENTINEL)
    );
    click(&mut rt, "local_postgres/password/done");
    assert!(rt.state.local_postgres.reveal.is_none());
    frames(&mut rt, 6.0);
    assert!(has(&rt, &row(&id)), "the next list shows app");
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
}

#[test]
fn a_container_name_conflict_lands_on_the_name_field() {
    let (s, _, _) = app("local-pg-start-fresh");
    let mut rt = runtime(s);
    start::open(&mut rt.state, PROJECT.into());
    rt.state.local_postgres.start.as_mut().unwrap().name = rune::TextEdit::new("taken");
    frames(&mut rt, 0.3);
    click(&mut rt, "local_postgres/start/submit");
    frames(&mut rt, 0.3);
    let e = text_of(&rt, "local_postgres/start/name/error").expect("name error");
    assert!(e.contains("not managed by clickhousectl"), "{e}");
    assert!(rt.state.local_postgres.reveal.is_none());
}

#[test]
fn a_resumed_start_offers_the_keychain_only_when_it_has_none() {
    let (s, fake, keychain) = app("local-pg-mixed");
    let mut rt = runtime(s);
    select(&mut rt, &pg("default-pg17"));
    click(&mut rt, "local_postgres/inspector/start");
    assert!(
        has(&rt, "local_postgres/start/resume"),
        "the dialog says it resumes"
    );
    click(&mut rt, "local_postgres/start/submit");
    frames(&mut rt, 0.3);
    let starts = calls(&fake, &["local", "postgres", "start"]);
    assert_eq!(
        starts[0].args,
        [
            "local",
            "postgres",
            "start",
            "default",
            "--version",
            "17",
            "--json"
        ]
    );
    assert!(
        rt.state.local_postgres.reveal.is_none(),
        "no reveal dialog on a resume"
    );
    assert!(crate::action::find(password::SAVE_ACTION).is_some());
    assert!(
        password::can_save(&rt.state).is_ok(),
        "the keychain had none"
    );
    (actions::SAVE_PASSWORD.run)(&mut rt.state, &mut rune::Tx::default());
    frames(&mut rt, 0.1);
    let saved = keychain
        .get(&pg("default-pg17"), SecretKind::Password)
        .unwrap();
    assert_eq!(
        saved.map(|s| s.expose().to_owned()).as_deref(),
        Some(SENTINEL)
    );
    assert!(rt.state.local_postgres.resumed.is_none());
}

#[test]
fn a_blank_name_with_default_running_starts_fresh_with_a_generated_name() {
    let (s, fake, _) = app("local-pg-mixed");
    let mut rt = runtime(s);
    start::open(&mut rt.state, PROJECT.into());
    {
        let d = rt.state.local_postgres.start.as_mut().unwrap();
        d.major = 1;
        d.port = rune::TextEdit::new("5440");
    }
    frames(&mut rt, 0.05);
    assert!(
        !has(&rt, "local_postgres/start/resume"),
        "default-pg18 runs, so chctl generates a name: nothing resumes"
    );
    assert_eq!(
        text_of(&rt, "local_postgres/start/preview").as_deref(),
        Some("clickhousectl local postgres start --version 17 --port 5440 --json")
    );
    click(&mut rt, "local_postgres/start/submit");
    frames(&mut rt, 0.5);
    assert_eq!(
        calls(&fake, &["local", "postgres", "start"])[0].args,
        [
            "local",
            "postgres",
            "start",
            "--version",
            "17",
            "--port",
            "5440",
            "--json"
        ]
    );
    assert!(has(&rt, "local_postgres/password"), "a fresh start reveals");
    assert!(
        rt.state.local_postgres.resumed.is_none(),
        "not the resume toast"
    );
    assert_eq!(
        text_of(&rt, "local_postgres/password/port").as_deref(),
        Some("5440")
    );
    let r = rt.state.local_postgres.reveal.as_ref().unwrap();
    assert_eq!(r.secret.target, pg("quiet-heron-pg17"));
}

#[test]
fn remove_is_disabled_on_a_running_instance_and_runs_on_a_stopped_one() {
    let (s, fake, _) = app("local-pg-mixed");
    let mut rt = runtime(s);
    select(&mut rt, &pg("default-pg18"));
    assert_eq!((actions::REMOVE.enabled)(&rt.state), Err("Stop it first"));
    click(&mut rt, "local_postgres/inspector/remove");
    assert!(!rt.state.env_tags.confirm.is_open(), "no confirm");
    assert!(calls(&fake, &["local", "postgres", "remove"]).is_empty());
    select(&mut rt, &pg("default-pg17"));
    click(&mut rt, "local_postgres/inspector/remove");
    assert!(rt.state.env_tags.confirm.is_open());
    frames(&mut rt, 0.05);
    assert!(tree_text(&rt).contains(actions::LOST));
    crate::features::env_tags::confirm::resolve(&mut rt.state, true);
    frames(&mut rt, 0.3);
    assert_eq!(
        calls(&fake, &["local", "postgres", "remove"])[0].args,
        [
            "local",
            "postgres",
            "remove",
            "default",
            "--version",
            "17",
            "--json"
        ]
    );
}

#[test]
fn stop_and_dotenv_pass_the_major_and_the_password_stays_masked() {
    let (s, fake, _) = app("local-pg-mixed");
    let mut rt = runtime(s);
    select(&mut rt, &pg("default-pg18"));
    click(&mut rt, "local_postgres/inspector/dotenv");
    assert!(has(&rt, "local_postgres/dotenv"));
    click(&mut rt, "local_postgres/dotenv/submit");
    frames(&mut rt, 0.3);
    assert_eq!(
        calls(&fake, &["local", "postgres", "dotenv"])[0].args,
        [
            "local",
            "postgres",
            "dotenv",
            "default",
            "--version",
            "18",
            "--local",
            "--json"
        ]
    );
    let pw = text_of(&rt, "local_postgres/inspector/var/POSTGRES_PASSWORD");
    assert!(pw.is_none() || pw.as_deref() == Some("POSTGRES_PASSWORD"));
    let tree = tree_text(&rt);
    assert!(tree.contains(MASK) && !tree.contains(SENTINEL), "{tree}");
    select(&mut rt, &pg("default-pg18"));
    click(&mut rt, "local_postgres/inspector/stop");
    frames(&mut rt, 0.3);
    assert_eq!(
        calls(&fake, &["local", "postgres", "stop"])[0].args,
        [
            "local",
            "postgres",
            "stop",
            "default",
            "--version",
            "18",
            "--json"
        ]
    );
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
}

#[test]
fn stop_all_asks_then_stops_only_postgres() {
    let (s, fake, _) = app("local-pg-mixed");
    let mut rt = runtime(s);
    select(&mut rt, &pg("default-pg18"));
    (actions::STOP_ALL.run)(&mut rt.state, &mut rune::Tx::default());
    let title = rt.state.env_tags.confirm.title().unwrap().to_owned();
    assert!(title.starts_with("Stop 1 Postgres instance"), "{title}");
    crate::features::env_tags::confirm::resolve(&mut rt.state, true);
    frames(&mut rt, 0.3);
    assert_eq!(calls(&fake, &["local", "postgres", "stop-all"]).len(), 1);
    assert!(calls(&fake, &["local", "clickhouse", "stop-all"]).is_empty());
}

/// FU-12 10: the Docker-down inspector shows only the innermost cause, then each guidance line
/// as its own paragraph.
#[test]
fn docker_down_shows_the_innermost_cause_then_the_guidance() {
    let msg = "Docker is not available: Docker daemon is not reachable: the Docker socket was not found.\nOn macOS, start Docker Desktop. Verify the active context with `docker context show`.";
    let p = super::inspector::docker_paragraphs(msg);
    assert_eq!(p[0], "The Docker socket was not found.");
    assert_eq!(p.len(), 2);
    assert!(
        p[1].contains("`docker context show`"),
        "code spans stay for mono"
    );
}
