use super::*;

fn texts<'a>(sql: &'a str, p: &[PlannedStatement]) -> Vec<&'a str> {
    p.iter().map(|s| &sql[s.range.clone()]).collect()
}

const THREE: &str = "SELECT 1;\n-- between\nSELECT 2; SELECT 3;\n/* tail */";

#[test]
fn plan_picks_the_statement_under_the_caret() {
    let at = |c: usize| texts(THREE, &plan(THREE, c..c, c, RunMode::Current));
    assert_eq!(at(0), ["SELECT 1"]);
    assert_eq!(at(3), ["SELECT 1"]);
    // At the end of a statement (before its `;`) it is still that one.
    assert_eq!(at(8), ["SELECT 1"]);
    // Same line, after the `;` and before the next statement: the one ending on this line.
    let second_end = THREE.find("SELECT 2;").unwrap_or(0) + 9;
    assert_eq!(at(second_end), ["SELECT 2"]);
    // Inside the comment line between statements: the next one below.
    let comment = THREE.find("between").unwrap_or(0);
    assert_eq!(at(comment), ["SELECT 2"]);
    // In the trailing comment: the last one above.
    let tail = THREE.find("tail").unwrap_or(0);
    assert_eq!(at(tail), ["SELECT 3"]);
}

#[test]
fn plan_ranges_are_absolute() {
    let c = THREE.find("SELECT 3").unwrap_or(0) + 2;
    let p = plan(THREE, c..c, c, RunMode::Current);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].range.start, THREE.find("SELECT 3").unwrap_or(0));
    assert_eq!(p[0].kind, StatementKind::Select);
}

#[test]
fn plan_splits_a_selection_spanning_two_statements() {
    let a = THREE.find("1;").unwrap_or(0) - 7;
    let b = THREE.find("SELECT 2").unwrap_or(0) + 8;
    let p = plan(THREE, a..b, b, RunMode::Current);
    assert_eq!(texts(THREE, &p), ["SELECT 1", "SELECT 2"]);
    assert_eq!(p[1].range.start, THREE.find("SELECT 2").unwrap_or(0));
    // A selection that is only a comment plans nothing.
    let c = THREE.find("-- between").unwrap_or(0);
    assert!(plan(THREE, c..c + 10, c, RunMode::Current).is_empty());
}

#[test]
fn run_all_is_every_statement_whatever_the_selection() {
    let all = plan(THREE, 0..3, 1, RunMode::All);
    assert_eq!(texts(THREE, &all), ["SELECT 1", "SELECT 2", "SELECT 3"]);
    assert_eq!(all, plan(THREE, 0..0, 0, RunMode::All));
    assert!(plan("-- nothing\n  ", 0..0, 0, RunMode::All).is_empty());
    assert!(plan("", 0..0, 0, RunMode::Current).is_empty());
}

#[test]
fn own_format_runs_raw() {
    let sql = "SELECT 1 FORMAT CSV; INSERT INTO t FORMAT CSV\n1,2";
    let p = plan(sql, 0..0, 0, RunMode::All);
    assert_eq!(p[0].raw_format.as_deref(), Some("CSV"));
    assert_eq!(p[1].raw_format, None, "inline data is input, not output");
}

#[test]
fn use_targets() {
    assert_eq!(use_target("USE analytics").as_deref(), Some("analytics"));
    assert_eq!(use_target("use `my db`").as_deref(), Some("my db"));
    assert_eq!(use_target("/* x */ USE db2").as_deref(), Some("db2"));
    assert_eq!(use_target("SELECT 1"), None);
}

#[test]
fn token_at_finds_the_failing_token() {
    let text = "SELECT 1;\nSELECT 1,\nFROM t AS 2 2;";
    let start = text.find("SELECT 1,").unwrap_or(0);
    let stmt = start..text.len() - 1;
    let abs = start + 20;
    assert_eq!(&text[abs..abs + 1], "2");
    let r = token_at(text, stmt.clone(), abs);
    assert_eq!(&text[r], "2");
    // A position on whitespace points at the token before it.
    let r = token_at(text, stmt.clone(), start + 19);
    assert_eq!(&text[r], "AS");
    // Past the end: the last token.
    let r = token_at(text, stmt.clone(), stmt.end);
    assert_eq!(&text[r], "2");
}

#[test]
fn edit_deltas() {
    assert_eq!(edit_delta("abc", "abXc"), (2, 2, 3));
    assert_eq!(edit_delta("abc", "ac"), (1, 2, 1));
    assert_eq!(edit_delta("aaa", "aaaa"), (3, 3, 4));
    assert_eq!(edit_delta("", "x"), (0, 0, 1));
}

#[test]
fn readiness_by_status_and_location() {
    use std::path::PathBuf;
    use wb_core::{Source, TargetFacts, TargetId};
    let t = |status, location, kind| Target {
        id: TargetId::LocalClickHouse {
            project: PathBuf::from("/fixture"),
            name: "x".into(),
        },
        display_name: "x".into(),
        kind,
        location,
        env: None,
        status,
        version: None,
        endpoints: Vec::new(),
        facts: TargetFacts::default(),
        last_refreshed: 0.0,
        source: Source::LocalClickHouseList,
    };
    let local = || Location::Local {
        project: PathBuf::from("/fixture"),
    };
    let cloud = || Location::Cloud {
        provider: "aws".into(),
        region: "eu-west-1".into(),
    };
    assert_eq!(
        readiness_of(&t(Status::Running, local(), Engine::ClickHouse)),
        Readiness::Ready {
            route: Route::Http,
            wakes: false
        }
    );
    assert_eq!(
        readiness_of(&t(Status::Idle, cloud(), Engine::ClickHouse)),
        Readiness::Ready {
            route: Route::QueryApi,
            wakes: true
        }
    );
    assert_eq!(
        readiness_of(&t(Status::Stopped, local(), Engine::ClickHouse)),
        Readiness::NotReady(Status::Stopped)
    );
    assert_eq!(
        readiness_of(&t(Status::Running, local(), Engine::Postgres)),
        Readiness::Unsupported
    );
}

/// FU-07: the parameters bar's values reach the server, and the Query API route can't run them.
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod params {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use rune::{Env, Runtime, TextEdit};
    use wb_core::{Protocol, Scope, TargetId, Update};
    use wb_query::fake::{FakeClickHouse, cassette};

    use super::*;
    use crate::features::history::params::{NEEDS_DIRECT, NEEDS_DIRECT_GUESS};

    const DT: f64 = 1.0 / 60.0;
    const PROJECT: &str = "/home/user/acme";
    /// `analytics` in m0-demo: a running Cloud service with no password saved (Query API).
    const ANALYTICS: &str = "00000000-0000-4000-8000-000000000002";

    fn primed() -> AppState {
        let mut s = AppState::default();
        crate::services::prime(&mut s, "m0-demo.toml", PROJECT)
            .unwrap_or_else(|e| panic!("m0-demo: {e}"));
        let workers = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("runtime: {e}"));
        s.services.set_runtime(workers);
        s.completion.enabled = false;
        s
    }

    fn tab_on(s: &mut AppState, target: TargetId, text: &str) -> TabId {
        let id = crate::features::query::new_tab(s);
        crate::features::query::target_chip::set_target(s, id, target);
        crate::features::query::tests::close_side_pane(s, id);
        let t = s.query.tab_mut(id);
        t.set_text(text);
        t.edit.focused = false;
        id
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
        rt.frame(DT);
        rt
    }

    fn set_param(rt: &mut Runtime<AppState>, id: TabId, name: &str, value: &str) {
        let (name, value) = (name.to_owned(), value.to_owned());
        rt.update(move |s, _| {
            let p = s.history.params.get_mut(&id).expect("the tab's parameters");
            assert!(p.list.iter().any(|(n, _)| *n == name), "{:?}", p.list);
            p.values.insert(name, TextEdit::new(&value));
        });
        rt.frame(DT);
    }

    #[test]
    fn each_statement_sends_the_parameters_it_uses_as_param_name() {
        let tokio = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("{e}"));
        let dir = wb_chctl::fake::fixtures_dir().join("http/handwritten");
        let mut cs = Vec::new();
        for case in ["select-param", "select-one"] {
            cs.extend(
                cassette::load(&dir.join(format!("{case}.json"))).unwrap_or_else(|e| panic!("{e}")),
            );
        }
        let fake = tokio.block_on(FakeClickHouse::with(cs));
        let mut s = primed();
        // The local servers' HTTP endpoints point at the fake.
        let targets: Vec<_> = s
            .inventory
            .store
            .iter()
            .filter(|t| {
                t.kind == Engine::ClickHouse && matches!(t.location, Location::Local { .. })
            })
            .cloned()
            .map(|mut t| {
                for e in &mut t.endpoints {
                    if e.protocol == Protocol::Http {
                        e.port = fake.port();
                    }
                }
                t
            })
            .collect();
        s.inventory.store.apply(Update {
            scope: Scope::LocalProject {
                project: PathBuf::from(PROJECT),
                engine: Engine::ClickHouse,
            },
            targets,
            at: 0.0,
        });
        let default = TargetId::LocalClickHouse {
            project: PathBuf::from(PROJECT),
            name: "default".into(),
        };
        let id = tab_on(&mut s, default, "SELECT {n:UInt8} AS n;\nSELECT 1 AS n");
        let mut rt = runtime(s);
        set_param(&mut rt, id, "n", "7");
        assert!(!params_need_direct(&rt.state, id), "HTTP takes parameters");
        assert!(rt.update_if(|s, tx| start(s, id, RunMode::All, tx)));
        let until = Instant::now() + Duration::from_secs(20);
        while rt.state.query.tabs[&id].running() {
            assert!(Instant::now() < until, "the run never finished");
            rt.frame(DT);
            std::thread::sleep(Duration::from_millis(5));
        }
        let ran: Vec<_> = fake
            .requests()
            .into_iter()
            .filter(|r| r.body.starts_with("SELECT") && r.body.ends_with("AS n"))
            .collect();
        assert_eq!(ran.len(), 2, "{ran:?}");
        assert_eq!(ran[0].param("param_n"), Some("7"));
        assert_eq!(
            ran[1].param("param_n"),
            None,
            "only where the statement uses it"
        );
        let entries = &rt.state.query.tabs[&id].results.entries;
        assert!(
            entries.iter().all(|e| !e.is_error()),
            "both statements ran: {:?}",
            entries.iter().map(|e| &e.state).collect::<Vec<_>>()
        );
    }

    fn wait_idle(rt: &mut Runtime<AppState>, id: TabId) {
        let until = Instant::now() + Duration::from_secs(20);
        while rt.state.query.tabs[&id].running() {
            assert!(Instant::now() < until, "the run never finished");
            rt.frame(DT);
            std::thread::sleep(Duration::from_millis(5));
        }
        rt.frame(DT);
    }

    fn analytics() -> TargetId {
        TargetId::CloudService {
            org: crate::features::jobs::DEMO_ORG.into(),
            id: ANALYTICS.into(),
        }
    }

    /// The parameters bar's Query API note, if shown.
    fn note(rt: &Runtime<AppState>) -> Option<String> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("history/params/needs-direct") && !e.exiting)
            .map(|e| e.text.clone().unwrap_or_default())
    }

    /// Whether the Run button takes focus (is enabled).
    fn run_enabled(rt: &Runtime<AppState>) -> bool {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("query/run"))
            .expect("Run")
            .focusable
    }

    #[test]
    fn run_is_disabled_on_the_query_api_while_the_tab_has_parameters() {
        let mut s = primed();
        let id = tab_on(&mut s, analytics(), "SELECT {n:UInt8} AS n");
        let mut rt = runtime(s);
        // The inventory guesses the Query API, but only a resolve knows (a saved password makes
        // it HTTP): a fresh tab runs, and the worker refuses the parameterised statement.
        assert_eq!(rt.state.query.tabs[&id].route, None);
        assert!(!params_need_direct(&rt.state, id));
        // A fresh tab with no saved password: the bar's note says the run will fail without one,
        // and Run stays enabled (only the worker can read the keychain).
        assert_eq!(note(&rt).as_deref(), Some(NEEDS_DIRECT_GUESS));
        assert!(run_enabled(&rt), "Run is enabled before a resolve");
        assert_eq!((crate::features::query::RUN.enabled)(&rt.state), Ok(()));
        assert!(rt.update_if(|s, tx| start(s, id, RunMode::Current, tx)));
        wait_idle(&mut rt, id);
        let tab = &rt.state.query.tabs[&id];
        assert_eq!(tab.route, Some(Route::QueryApi));
        let e = &tab.results.entries[0];
        assert!(e.is_error(), "{:?}", e.state);
        assert!(
            matches!(&e.error, Some(QueryError::Connect { message, .. }) if message == NEEDS_DIRECT),
            "{:?}",
            e.error
        );

        // Now the route is known: Run and Run all are disabled while there are parameters.
        assert!(params_need_direct(&rt.state, id));
        assert_eq!(note(&rt).as_deref(), Some(NEEDS_DIRECT));
        let els = rt.elements();
        for key in ["query/run", "query/run-all"] {
            let b = els
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("no {key}"));
            assert!(!b.focusable, "{key} is disabled");
            let help = b.help.as_deref().unwrap_or_default();
            assert!(help.starts_with(NEEDS_DIRECT), "{key}: {help}");
        }
        assert_eq!(
            (crate::features::query::RUN.enabled)(&rt.state),
            Err(NEEDS_DIRECT)
        );
        assert!(!rt.update_if(|s, tx| start(s, id, RunMode::Current, tx)));

        // Without parameters it runs on the Query API as before.
        rt.update(move |s, _| s.query.tab_mut(id).set_text("SELECT 1"));
        rt.frame(DT);
        rt.frame(DT);
        assert!(!params_need_direct(&rt.state, id));
        assert_eq!((crate::features::query::RUN.enabled)(&rt.state), Ok(()));
        assert!(run_enabled(&rt));
    }

    #[test]
    fn saving_the_service_password_lets_a_query_api_tab_with_parameters_run_again() {
        use crate::widgets::secret_reveal::SecretReveal;
        use wb_core::secrets::{MemoryStore, Secret, SecretKind, SecretStore};

        let mut s = primed();
        let id = tab_on(&mut s, analytics(), "SELECT {n:UInt8} AS n");
        let mut rt = runtime(s);
        assert!(rt.update_if(|s, tx| start(s, id, RunMode::Current, tx)));
        wait_idle(&mut rt, id);
        assert_eq!(rt.state.query.tabs[&id].route, Some(Route::QueryApi));
        assert!(params_need_direct(&rt.state, id));
        assert!(!run_enabled(&rt), "Run is disabled");

        // The user follows the hint: a reset password's dialog saves it for the service.
        let store = Arc::new(MemoryStore::new());
        let dyn_store: Arc<dyn SecretStore> = store.clone();
        rt.update(move |s, _| {
            s.cloud_lifecycle.reveal = Some(SecretReveal::new(
                analytics(),
                "analytics",
                "default",
                Secret::from("wb-test-password"),
                dyn_store,
            ));
        });
        for _ in 0..30 {
            rt.frame(DT);
        }
        let (x, y) = rt.find("secret_reveal/keychain").expect("the save button");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        let until = Instant::now() + Duration::from_secs(20);
        while !rt
            .state
            .cloud_lifecycle
            .reveal
            .as_ref()
            .is_some_and(|r| r.saved())
        {
            assert!(Instant::now() < until, "the save never landed");
            rt.frame(DT);
            std::thread::sleep(Duration::from_millis(5));
        }
        rt.frame(DT);
        assert!(
            store
                .get(&analytics(), SecretKind::Password)
                .expect("get")
                .is_some(),
            "saved"
        );

        // The tab resolves again on its next run: Run is enabled.
        assert_eq!(rt.state.query.tabs[&id].route, None);
        assert!(!params_need_direct(&rt.state, id));
        assert_eq!((crate::features::query::RUN.enabled)(&rt.state), Ok(()));
        rt.update(|s, _| s.cloud_lifecycle.reveal = None);
        rt.frame(DT);
        assert!(run_enabled(&rt), "Run is enabled again");
    }

    #[test]
    fn a_cloud_service_with_a_saved_password_sends_parameters_on_a_fresh_tab() {
        use wb_core::secrets::{CachedSecrets, MemoryStore, Secret, SecretKind};
        use wb_query::conn::ConnectionResolver;
        use wb_query::http::{HttpDirect, HttpEndpoint};
        use wb_query::transport::Resolved;

        let tokio = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("{e}"));
        let dir = wb_chctl::fake::fixtures_dir().join("http/handwritten");
        let cs = cassette::load(&dir.join("select-param.json")).unwrap_or_else(|e| panic!("{e}"));
        let fake = tokio.block_on(FakeClickHouse::with(cs));
        let mut s = primed();
        // `analytics` with a password in the in-memory store: the real resolver picks HTTP. The
        // Cloud endpoint is TLS, so the transport it picked is pointed at the fake instead.
        let secrets = Arc::new(CachedSecrets::new(Arc::new(MemoryStore::new())));
        secrets
            .set(
                &analytics(),
                SecretKind::Password,
                Secret::from("wb-test-password"),
            )
            .expect("set");
        let conn = Arc::new(ConnectionResolver::new(secrets));
        let port = fake.port();
        s.query.resolver = Arc::new(move |t: &Target| {
            conn.insert(t.clone());
            let r = conn.resolve(&t.id)?;
            assert_eq!(r.route, Route::Http, "a saved password goes over HTTP");
            let ep = HttpEndpoint::local(port).password(Some(Secret::from("wb-test-password")));
            Ok(Resolved {
                transport: Arc::new(HttpDirect::new(ep).expect("client")),
                route: r.route,
                wakes: r.wakes,
            })
        });
        let id = tab_on(&mut s, analytics(), "SELECT {n:UInt8} AS n");
        let mut rt = runtime(s);
        set_param(&mut rt, id, "n", "7");
        assert_eq!(rt.state.query.tabs[&id].route, None, "a fresh tab");
        assert!(!params_need_direct(&rt.state, id));
        assert_eq!((crate::features::query::RUN.enabled)(&rt.state), Ok(()));
        assert!(run_enabled(&rt), "Run is enabled");
        assert_eq!(note(&rt).as_deref(), Some(NEEDS_DIRECT_GUESS), "the guess");
        assert!(rt.update_if(|s, tx| start(s, id, RunMode::Current, tx)));
        wait_idle(&mut rt, id);
        let ran: Vec<_> = fake
            .requests()
            .into_iter()
            .filter(|r| r.body.starts_with("SELECT"))
            .collect();
        assert_eq!(ran.len(), 1, "{ran:?}");
        assert_eq!(ran[0].param("param_n"), Some("7"));
        let tab = &rt.state.query.tabs[&id];
        assert_eq!(tab.route, Some(Route::Http));
        assert!(
            !tab.results.entries[0].is_error(),
            "{:?}",
            tab.results.entries[0].error
        );
        assert!(!params_need_direct(&rt.state, id));
        assert_eq!(note(&rt), None, "HTTP takes parameters");
    }
}
