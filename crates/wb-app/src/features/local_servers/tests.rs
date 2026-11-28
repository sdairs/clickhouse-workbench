#![allow(clippy::expect_used, clippy::unwrap_used)]
//! `rune::Runtime` tests of the local servers sidebar on the inline fake, with `/fixture/acme`
//! open (fake folders).

use std::path::Path;
use std::sync::Arc;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_chctl::fake::{Scenario, scenarios_dir};
use wb_chctl::{FakeChctl, VecSink};
use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::projects::project_id;
use wb_core::{JobSpec, Status};

use super::scenes::{BILLING, PROJECT, server};
use super::*;

const DT: f64 = 1.0 / 60.0;
const LIST: [&str; 4] = ["local", "clickhouse", "list", "--json"];
const GLOBAL_ARGS: [&str; 5] = ["local", "clickhouse", "list", "--global", "--json"];

fn state(scenario: &str) -> (AppState, Arc<FakeChctl>) {
    let sc = Scenario::load(&scenarios_dir().join(scenario)).expect("scenario");
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
    let mut s = AppState::default();
    crate::services::start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, PROJECT);
    (s, fake)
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
    for _ in 0..(secs / DT).ceil() as usize {
        rt.frame(DT);
    }
}

fn label(rt: &Runtime<AppState>, key: &str) -> Option<String> {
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

fn right_click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    frames(rt, 0.1);
}

fn count(f: &FakeChctl, argv: &[&str]) -> usize {
    f.calls().iter().filter(|c| c.args == argv).count()
}

fn row(name: &str) -> String {
    rows::row_key(&server(name))
}

fn dot(rt: &Runtime<AppState>, name: &str) -> Option<String> {
    label(rt, &format!("{}/dot", row(name)))
}

#[test]
fn the_project_lane_runs_clickhouse_list_in_the_project_never_status() {
    let (s, fake) = state("local-servers-mixed.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 6.0);
    let calls = fake.calls();
    let lists: Vec<_> = calls.iter().filter(|c| c.args == LIST).collect();
    assert_eq!(lists.len(), 2, "once at once, once at 5 s: {calls:?}");
    assert!(
        lists
            .iter()
            .all(|c| c.cwd.as_deref() == Some(Path::new(PROJECT)))
    );
    assert!(
        !calls.iter().any(|c| c
            .args
            .starts_with(&["local".to_owned(), "status".to_owned()])),
        "{calls:?}"
    );
}

#[test]
fn mixed_rows_put_default_first_with_short_versions() {
    let (s, _) = state("local-servers-mixed.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.1);
    let section = format!("projects/section/{}", project_id(Path::new(PROJECT)));
    assert_eq!(
        label(&rt, &section).as_deref(),
        Some("Local · /fixture/acme")
    );
    let y = |rt: &Runtime<AppState>, k: &str| rt.find(k).unwrap_or_else(|| panic!("no {k}")).1;
    assert!(y(&rt, &row("default")) < y(&rt, &row("test")));
    assert_eq!(dot(&rt, "default").as_deref(), Some("running"));
    assert_eq!(dot(&rt, "test").as_deref(), Some("stopped"));
    let els = rt.elements();
    let texts_under = |key: &str| -> Vec<String> {
        let i = els
            .iter()
            .position(|e| e.key.as_deref() == Some(key))
            .unwrap();
        els.iter()
            .enumerate()
            .filter(|(j, e)| {
                let mut p = e.parent;
                while let Some(k) = p {
                    if k == i {
                        return true;
                    }
                    p = els[k].parent;
                }
                *j == i
            })
            .filter_map(|(_, e)| e.text.clone())
            .collect()
    };
    let d = texts_under(&row("default"));
    assert!(d.iter().any(|t| t == "26.9"), "{d:?}");
    let t = texts_under(&row("test"));
    assert!(
        !t.iter().any(|t| t.contains('.')),
        "a stopped server shows no version: {t:?}"
    );
}

#[test]
fn a_server_started_elsewhere_keeps_its_key_and_turns_green() {
    let (s, fake) = state("local-servers-transition.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.1);
    assert_eq!(dot(&rt, "test").as_deref(), Some("stopped"));
    let before = rt.find(&row("test"));
    frames(&mut rt, 5.5);
    assert_eq!(count(&fake, &LIST), 2);
    assert_eq!(
        dot(&rt, "test").as_deref(),
        Some("running"),
        "same key, now green"
    );
    assert_eq!(rt.find(&row("test")).map(|p| p.1), before.map(|p| p.1));
}

#[test]
fn no_global_list_while_all_projects_is_collapsed() {
    let (s, fake) = state("local-servers-mixed.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 20.0);
    assert_eq!(count(&fake, &GLOBAL_ARGS), 0, "collapsed: no --global");
    assert!(!rt.state.inventory.scheduler.is_watched(&GLOBAL));

    click(&mut rt, "local_servers/section/global/section-header");
    frames(&mut rt, 0.1);
    assert!(rt.state.local_servers.global_open);
    assert_eq!(count(&fake, &GLOBAL_ARGS), 1, "opening runs it at once");
    let billing = wb_core::TargetId::LocalClickHouse {
        project: BILLING.into(),
        name: "billing".into(),
    };
    assert!(rt.find(&rows::global_key(&billing)).is_some());
    frames(&mut rt, 15.5);
    assert_eq!(count(&fake, &GLOBAL_ARGS), 2, "every 15 s while open");

    click(&mut rt, "local_servers/section/global/section-header");
    frames(&mut rt, 60.0);
    assert_eq!(
        count(&fake, &GLOBAL_ARGS),
        2,
        "collapsed again: no more --global"
    );
    assert!(
        !rt.state
            .inventory
            .store
            .iter()
            .any(|t| t.source == wb_core::Source::LocalGlobal),
        "the global-only rows went with it"
    );
}

#[test]
fn a_global_server_of_the_open_project_shows_only_in_its_section() {
    let (mut s, _) = state("local-servers-global.toml");
    set_global_open(&mut s, true);
    let mut rt = runtime(s);
    frames(&mut rt, 0.1);
    assert!(rt.find(&row("default")).is_some());
    assert!(rt.find(&rows::global_key(&server("default"))).is_none());
    let header = format!(
        "local_servers/global/project/{}",
        project_id(Path::new(BILLING))
    );
    assert_eq!(label(&rt, &header).as_deref(), Some(BILLING));
    let billing = wb_core::TargetId::LocalClickHouse {
        project: BILLING.into(),
        name: "billing".into(),
    };
    assert!(rt.find(&rows::global_key(&billing)).is_some());
    assert_eq!(
        label(&rt, "local_servers/section/global").as_deref(),
        Some("Local · all projects")
    );
}

#[test]
fn a_failed_refresh_keeps_the_rows_dimmed_under_a_footer() {
    let (s, _) = state("local-servers-error.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.1);
    let id = project_id(Path::new(PROJECT));
    let stale = format!("local_servers/stale/{id}");
    assert!(rt.find(&stale).is_none());
    frames(&mut rt, 5.5);
    assert!(rt.find(&stale).is_some(), "the footer after the failure");
    let els = rt.elements();
    let opacity = |k: &str| {
        els.iter()
            .find(|e| e.key.as_deref() == Some(k))
            .map(|e| e.opacity)
            .unwrap()
    };
    assert!(opacity(&row("default")) < 0.6, "dimmed");
    assert!(opacity(&row("test")) < 0.6, "dimmed");
    assert!(label(&rt, &stale).unwrap().starts_with("Couldn't refresh"));

    // Selecting the footer shows the envelope's message; Retry runs the list at once.
    click(&mut rt, &stale);
    // FU-18 11: a human message, the raw code behind Details, and when the list last worked.
    let els = rt.elements();
    let root = els
        .iter()
        .find(|e| e.key.as_deref() == Some("local_servers/inspector/stale"))
        .expect("the stale note");
    let under: String = els
        .iter()
        .filter(|e| e.path.starts_with(&root.path))
        .flat_map(|e| [e.label.clone(), e.text.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(under.contains("Local I/O operation failed"), "{under}");
    assert!(
        under.contains("Showing the last successful list (from "),
        "{under}"
    );
    assert!(!under.contains("just now (io_error)"), "{under}");
    let fake = rt.state.services.fake().cloned().unwrap();
    let n = count(&fake, &LIST);
    click(&mut rt, &format!("{stale}/retry"));
    frames(&mut rt, 0.1);
    assert_eq!(count(&fake, &LIST), n + 1);
}

#[test]
fn an_empty_project_offers_start_which_opens_wb013s_dialog() {
    let (s, _) = state("local-servers-empty.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.1);
    let key = format!("local_servers/empty/{}", project_id(Path::new(PROJECT)));
    assert!(rt.find(&key).is_some());
    assert!(crate::action::find(sections::START_ACTION).is_some());
    click(&mut rt, &key);
    frames(&mut rt, 0.1);
    assert!(rt.state.local_lifecycle.start.is_some());
}

#[test]
fn before_the_first_answer_the_section_shows_a_question_dot() {
    let mut s = AppState::default();
    super::scenes::loading(&mut s);
    let mut rt = runtime(s);
    frames(&mut rt, 0.5);
    let key = format!("local_servers/loading/{}", project_id(Path::new(PROJECT)));
    assert_eq!(
        label(&rt, &format!("{key}/dot")).as_deref(),
        Some("unknown")
    );
    assert_eq!(
        label(&rt, "local_servers/global/loading/dot").as_deref(),
        Some("unknown")
    );
}

#[test]
fn selecting_a_running_row_fills_the_inspector() {
    let (s, _) = state("local-servers-mixed.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.1);
    click(&mut rt, &row("default"));
    frames(&mut rt, 0.1);
    assert_eq!(
        label(&rt, "shell/inspector/title").as_deref(),
        Some("default")
    );
    let has = |k: &str, want: &str| {
        let els = rt.elements();
        let i = els
            .iter()
            .position(|e| e.key.as_deref() == Some(k))
            .unwrap_or_else(|| panic!("no {k}"));
        els.iter().any(|e| {
            e.parent == Some(i) && e.text.as_deref() == Some(want)
                || e.text.as_deref() == Some(want) && e.key.as_deref() == Some(k)
        })
    };
    assert!(has("local_servers/inspector/pid", "4242"));
    assert!(has("local_servers/inspector/http-port", "8123"));
    assert!(has("local_servers/inspector/tcp-port", "9000"));
    assert_eq!(
        label(&rt, "local_servers/inspector/url/text").as_deref(),
        Some("http://localhost:8123")
    );
    assert!(rt.find("local_servers/inspector/persists").is_some());
    let els = rt.elements();
    assert!(
        els.iter()
            .any(|e| e.text.as_deref() == Some("$ clickhousectl local clickhouse list --json")),
        "the command behind it, clickhousectl first"
    );
    assert!(
        !els.iter().any(|e| e
            .text
            .as_deref()
            .is_some_and(|t| t.contains("cd /fixture/acme"))),
        "one line: the directory is not shown ahead of clickhousectl"
    );
    click(&mut rt, "local_servers/inspector/url/copy");
    let copied = rt
        .copy_request
        .as_ref()
        .map(|c| c.content().text().to_owned());
    assert_eq!(copied.as_deref(), Some("http://localhost:8123"));
}

#[test]
fn right_click_opens_the_target_menu_and_copy_url_needs_a_running_server() {
    let (s, _) = state("local-servers-mixed.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.1);
    right_click(&mut rt, &row("test"));
    assert!(rt.find(actions::MENU).is_some(), "the menu opened");
    assert_eq!(
        actions::selected_server(&rt.state).map(|t| t.display_name.as_str()),
        Some("test"),
        "right-click selects the row"
    );
    assert_eq!(
        (COPY_HTTP_URL.enabled)(&rt.state),
        Err("The server isn't running")
    );
    assert!((SHOW_DETAILS.enabled)(&rt.state).is_ok());
    let items: Vec<String> = actions::target_actions()
        .map(|a| a.title.to_owned())
        .collect();
    for want in ["Show details", "Copy HTTP URL", "Copy command"] {
        assert!(items.iter().any(|i| i == want), "{items:?}");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(want)),
            "{want} not in the menu"
        );
    }
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    frames(&mut rt, 0.1);
    assert!(rt.state.local_servers.menu.is_none(), "Escape closes it");

    right_click(&mut rt, &row("default"));
    assert!((COPY_HTTP_URL.enabled)(&rt.state).is_ok());
    let item = rt
        .elements()
        .iter()
        .find(|e| e.text.as_deref() == Some("Copy HTTP URL"))
        .map(|e| (e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0))
        .expect("the item");
    rt.pointer_down(item.0, item.1);
    rt.pointer_up(item.0, item.1);
    frames(&mut rt, 0.1);
    let copied = rt
        .copy_request
        .as_ref()
        .map(|c| c.content().text().to_owned());
    assert_eq!(copied.as_deref(), Some("http://localhost:8123"));
    assert!(rt.state.local_servers.menu.is_none(), "choosing closes it");
}

#[test]
fn shift_f10_opens_the_menu_on_the_selected_server() {
    let (s, _) = state("local-servers-mixed.toml");
    let mut rt = runtime(s);
    frames(&mut rt, 0.1);
    rt.update(|s, _| sections::select(s, server("default").key()));
    rt.frame(DT);
    rt.key(KeyEvent {
        key: Key::Function(10),
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    });
    frames(&mut rt, 0.1);
    let m = rt.state.local_servers.menu.clone().expect("menu state");
    assert_eq!(m.target, server("default"));
    assert!(rt.find(actions::MENU).is_some());
}

#[test]
fn a_start_job_overlays_starting_with_its_step() {
    let (mut s, _) = state("local-servers-mixed.toml");
    let test = server("test");
    s.jobs.runner.start(JobSpec {
        title: "Start test".into(),
        target: Some(test.key()),
        steps: vec![StepSpec::Run {
            label: "Start the server".into(),
            inv: InvocationSpec::mutating(["local", "clickhouse", "start", "test", "--json"]),
        }],
    });
    let ov = rows::job_overlay(&s, &test).expect("an overlay");
    assert_eq!(ov.status, Status::Starting);
    assert_eq!(ov.label, "Start the server");
    assert!(rows::job_overlay(&s, &server("default")).is_none());
}

#[test]
fn all_projects_open_survives_a_restart() {
    let mut s = AppState::default();
    s.local_servers.global_open = true;
    let mut ws = wb_core::persist::WorkspaceFile::default();
    save_to(&s.local_servers, &mut ws);
    let mut back = AppState::default();
    restore(&mut back, &ws);
    assert!(back.local_servers.global_open);
    restore(&mut back, &wb_core::persist::WorkspaceFile::default());
    assert!(
        back.local_servers.global_open,
        "nothing saved changes nothing"
    );
}

#[test]
fn the_list_command_keeps_the_tilde_unquoted() {
    assert_eq!(
        inspector::list_command(Path::new("/fixture/my acme")),
        "cd '/fixture/my acme' && clickhousectl local clickhouse list --json"
    );
}

/// FU-18 21: in `local-servers-menu`, every item's label is whole inside the menu, and the
/// items follow the inspector's order (the lifecycle action first, destructive last).
#[test]
fn the_local_server_menu_fits_every_label() {
    let k = crate::theme::kit();
    let mut s = AppState::default();
    super::scenes::menu(&mut s);
    let mut rt = runtime(s);
    frames(&mut rt, 0.5);
    let els = rt.elements();
    let menu = els
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("local_servers/menu-menu"))
        .map(|e| e.rect)
        .expect("the open menu");
    let menu_seg = rune::path_segment("local_servers/menu-menu");
    let menu_seg: &str = &menu_seg;
    let mut titles = Vec::new();
    for e in els
        .iter()
        .filter(|e| !e.exiting && e.path.contains(menu_seg) && e.path.ends_with("/label"))
    {
        let t = e.text.clone().unwrap_or_default();
        let need = rune::text::measure(&t, &[], k.ty.ui_compact, None).0;
        assert!(e.rect[2] + 0.5 >= need, "{t} cut: {} < {need}", e.rect[2]);
        assert!(
            e.rect[0] >= menu[0] - 0.5 && e.rect[0] + e.rect[2] <= menu[0] + menu[2] + 0.5,
            "{t} outside the menu"
        );
        titles.push(t);
    }
    assert!(
        titles.iter().any(|t| t == "Stop all on this Mac…"),
        "{titles:?}"
    );
    assert!(titles.iter().any(|t| t == "Start Postgres…"), "{titles:?}");
    assert_eq!(
        titles.first().map(String::as_str),
        Some("Start"),
        "{titles:?}"
    );
    assert_eq!(
        titles.last().map(String::as_str),
        Some("Remove…"),
        "{titles:?}"
    );
}
