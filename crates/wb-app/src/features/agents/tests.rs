//! WB-045's tests: `launch_spec` goldens for every profile, session directories (0700 / 0600,
//! removed, swept), and `rune::Runtime` tests of the AGENTS rows, the skills offer through
//! `FakeChctl` and the missing-binary flow. Nothing here runs a harness: sessions are replays
//! (`dry_spawn`) and detection uses a `Fixed` prober.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "a test that can't set up has already failed"
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{Env, Runtime};
use serde_json::Value;
use wb_chctl::FakeChctl;
use wb_chctl::fake::{Scenario, fixtures_dir};
use wb_chctl::invocation::shell_quote;

use super::detect::{Detection, Fixed};
use super::mcp_config::{self, Place, Wiring};
use super::profiles::{self, AgentProfile};
use super::scenes::sid;
use super::status::{AgentStatus, WaitReason};
use crate::features::terminal;
use crate::state::AppState;

const SHIM: &str = "/fixture/app/wb-bridge-stdio";
const SOCKET: &str = "/fixture/wb-home/bridge.sock";
const DT: f64 = 1.0 / 60.0;

fn wiring<'a>() -> Wiring<'a> {
    Wiring {
        session: "5e550000-0000-4000-8000-000000000001",
        token: "t0k3n",
        socket: Some(Path::new(SOCKET)),
        shim: Path::new(SHIM),
        context_file: None,
    }
}

fn profile(id: &str) -> AgentProfile {
    profiles::builtins()
        .into_iter()
        .find(|p| p.id == id)
        .expect("a built-in")
}

fn env_map(spec: &wb_term::SpawnSpec) -> BTreeMap<String, String> {
    spec.env.iter().cloned().collect()
}

fn read_json(p: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).expect("read")).expect("json")
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).expect("stat").permissions().mode() & 0o777
}

/// Starts `p` in a fresh session directory: (spec, dir, the tempdir keeping it).
fn launch(p: &AgentProfile, w: &Wiring<'_>) -> (wb_term::SpawnSpec, PathBuf, tempfile::TempDir) {
    let root = tempfile::tempdir().expect("tempdir");
    let dir = mcp_config::create_dir(root.path(), w.session).expect("dir");
    let at = Place {
        shell: Path::new("/bin/zsh"),
        cwd: Path::new("/fixture/acme"),
    };
    let spec = mcp_config::launch_spec(p, w, &at, &dir).expect("spec");
    (spec, dir, root)
}

/// The env a child really gets, from a parent running as the app.
fn child_env(spec: &wb_term::SpawnSpec) -> BTreeMap<String, String> {
    let app = [
        ("CLICKHOUSECTL_ACTOR".to_owned(), "app:workbench".to_owned()),
        ("PATH".to_owned(), "/usr/bin".to_owned()),
    ];
    wb_term::child_env(app, spec).into_iter().collect()
}

/// What every session shares: ids, the bridge contract, the generic config, no app actor.
fn common(spec: &wb_term::SpawnSpec, dir: &Path, w: &Wiring<'_>) {
    let env = env_map(spec);
    assert_eq!(env["WB_SESSION_ID"], w.session);
    assert_eq!(env["CLICKHOUSECTL_SESSION"], w.session);
    assert_eq!(env["WB_BRIDGE_SOCKET"], SOCKET);
    assert_eq!(env["WB_BRIDGE_SESSION"], w.session);
    assert_eq!(env["WB_BRIDGE_TOKEN"], w.token);
    assert_eq!(env["WB_BRIDGE_STDIO"], SHIM);
    let generic = PathBuf::from(&env["WB_MCP_CONFIG"]);
    assert_eq!(generic, dir.join(mcp_config::GENERIC_FILE));
    let g = read_json(&generic);
    let server = &g["mcpServers"]["clickhouse_workbench"];
    assert_eq!(server["command"], SHIM);
    assert_eq!(server["type"], "stdio");
    assert_eq!(server["env"]["WB_BRIDGE_TOKEN"], w.token);
    assert!(
        !spec.env.iter().any(|(_, v)| v == "app:workbench"),
        "the app's actor leaked: {:?}",
        spec.env
    );
    assert_eq!(spec.program, PathBuf::from("/bin/zsh"));
    assert_eq!(spec.cwd, PathBuf::from("/fixture/acme"));
    #[cfg(unix)]
    {
        assert_eq!(mode(dir), 0o700);
        assert_eq!(mode(dir.parent().expect("root")), 0o700);
        for f in [
            mcp_config::CLAUDE_FILE,
            mcp_config::GENERIC_FILE,
            mcp_config::OPENCODE_FILE,
            mcp_config::OWNER_FILE,
        ] {
            assert_eq!(mode(&dir.join(f)), 0o600, "{f}");
        }
    }
}

#[test]
fn claude_code_gets_its_mcp_config_file_and_its_actor() {
    let w = wiring();
    let (spec, dir, _keep) = launch(&profile("claude-code"), &w);
    common(&spec, &dir, &w);
    let cfg = dir.join(mcp_config::CLAUDE_FILE);
    let settings = dir.join(mcp_config::CLAUDE_SETTINGS_FILE);
    assert_eq!(
        spec.args,
        [
            "-l".to_owned(),
            "-c".to_owned(),
            format!(
                "exec claude --mcp-config {} --settings {}",
                shell_quote(&cfg.to_string_lossy()),
                shell_quote(&settings.to_string_lossy()),
            )
        ]
    );
    assert!(!spec.args[2].contains("--strict-mcp-config"));
    assert_eq!(
        read_json(&cfg)["mcpServers"]["clickhouse_workbench"]["command"],
        SHIM
    );
    #[cfg(unix)]
    assert_eq!(mode(&settings), 0o600);
    let hooks_json = read_json(&settings);
    let hooks = hooks_json["hooks"].as_object().expect("hooks object");
    for event in ["PreToolUse", "PostToolUse", "Notification", "Stop"] {
        let entries = hooks[event].as_array().expect("hook event array");
        assert_eq!(entries.len(), 1, "{event}");
        let cmd = entries[0]["hooks"][0]["command"]
            .as_str()
            .expect("hook command");
        assert_eq!(
            cmd,
            format!("/fixture/app/wb-bridge-hook --harness claude-code --event {event}")
        );
    }
    assert_eq!(env_map(&spec)["CLICKHOUSECTL_ACTOR"], "agent:claude-code");
    assert_eq!(child_env(&spec)["CLICKHOUSECTL_ACTOR"], "agent:claude-code");
    // Pre-approval and the person's own args.
    let p = AgentProfile {
        preapprove: true,
        extra_args: vec!["--model".into(), "opus".into()],
        ..profile("claude-code")
    };
    let (spec, _, _keep) = launch(&p, &w);
    assert!(
        spec.args[2].ends_with(" --allowedTools mcp__clickhouse_workbench --model opus"),
        "{}",
        spec.args[2]
    );
}

#[test]
fn claude_hooks_settings_shell_quotes_paths_with_spaces() {
    let bin = Path::new("/Applications/ClickHouse Workbench.app/Contents/MacOS/wb-bridge-hook");
    let v = mcp_config::claude_hooks_settings_json(bin);
    for event in ["PreToolUse", "PostToolUse", "Notification", "Stop"] {
        let cmd = v["hooks"][event][0]["hooks"][0]["command"]
            .as_str()
            .expect("command");
        assert_eq!(
            cmd,
            format!(
                "'/Applications/ClickHouse Workbench.app/Contents/MacOS/wb-bridge-hook' --harness claude-code --event {event}"
            )
        );
    }
    assert!(!v.to_string().contains(".claude"));
}

#[test]
fn codex_gets_toml_overrides_and_never_its_config_file() {
    let w = wiring();
    let (spec, dir, _keep) = launch(&profile("codex"), &w);
    common(&spec, &dir, &w);
    let overrides = mcp_config::codex_overrides(&w);
    assert_eq!(overrides.len(), 4);
    let mut cmd = "exec codex".to_owned();
    for o in &overrides {
        cmd.push(' ');
        cmd.push_str(&shell_quote(o));
    }
    assert_eq!(spec.args[2], cmd);
    assert!(!spec.args[2].contains("config.toml"));
    // Each `-c` value parses as TOML and names the shim and the bridge env.
    let mut merged = toml::Table::new();
    for o in overrides.iter().filter(|o| *o != "-c") {
        let t: toml::Table = toml::from_str(o).unwrap_or_else(|e| panic!("{o}: {e}"));
        let server = t["mcp_servers"]["clickhouse_workbench"]
            .as_table()
            .expect("table");
        for (k, v) in server {
            merged.insert(k.clone(), v.clone());
        }
    }
    assert_eq!(merged["command"].as_str(), Some(SHIM));
    assert_eq!(merged["env"]["WB_BRIDGE_TOKEN"].as_str(), Some(w.token));
    assert_eq!(merged["env"]["WB_BRIDGE_SOCKET"].as_str(), Some(SOCKET));
    assert_eq!(env_map(&spec)["CLICKHOUSECTL_ACTOR"], "agent:codex");
}

#[test]
fn opencode_reads_its_session_config_from_the_env() {
    let w = wiring();
    let (spec, dir, _keep) = launch(&profile("opencode"), &w);
    common(&spec, &dir, &w);
    assert_eq!(spec.args[2], "exec opencode --standalone");
    let env = env_map(&spec);
    let cfg = PathBuf::from(&env["OPENCODE_CONFIG"]);
    assert_eq!(cfg, dir.join(mcp_config::OPENCODE_FILE));
    let j = read_json(&cfg);
    let server = &j["mcp"]["clickhouse_workbench"];
    assert_eq!(server["type"], "local");
    assert_eq!(server["command"][0], SHIM);
    assert_eq!(server["enabled"], true);
    assert_eq!(server["environment"]["WB_BRIDGE_SESSION"], w.session);
    assert_eq!(env["CLICKHOUSECTL_ACTOR"], "agent:opencode");
}

#[test]
fn clickcode_takes_the_generic_contract() {
    let w = Wiring {
        context_file: Some(Path::new("/fixture/acme/.clickhouse/workbench/context.md")),
        ..wiring()
    };
    let (spec, dir, _keep) = launch(&profile("clickcode"), &w);
    common(&spec, &dir, &w);
    assert_eq!(spec.args[2], "exec clickcode");
    let env = env_map(&spec);
    assert_eq!(env["CLICKHOUSECTL_ACTOR"], "agent:clickcode");
    assert_eq!(
        env["WB_CONTEXT_FILE"],
        "/fixture/acme/.clickhouse/workbench/context.md"
    );
    assert!(!env.contains_key("OPENCODE_CONFIG"));
}

#[test]
fn a_shell_exports_the_contract_but_no_actor() {
    let w = wiring();
    let (spec, dir, _keep) = launch(&profile("login"), &w);
    common(&spec, &dir, &w);
    assert_eq!(spec.args, ["-l"]);
    assert!(!env_map(&spec).contains_key("CLICKHOUSECTL_ACTOR"));
    assert!(spec.env_remove.iter().any(|k| k == "CLICKHOUSECTL_ACTOR"));
    // The app's own actor never reaches the person's shell.
    assert!(!child_env(&spec).contains_key("CLICKHOUSECTL_ACTOR"));
}

#[test]
fn session_dirs_are_removed_and_swept() {
    let root = tempfile::tempdir().expect("tempdir");
    let a = mcp_config::create_dir(root.path(), "a").expect("a");
    let b = mcp_config::create_dir(root.path(), "b").expect("b");
    let other = mcp_config::create_dir(root.path(), "other").expect("other");
    // Another app instance, still running, owns `other`.
    mcp_config::write_private(&other.join(mcp_config::OWNER_FILE), b"4242").expect("owner");
    assert!(mcp_config::create_dir(root.path(), "../x").is_err());
    mcp_config::remove_dir(&a).expect("remove");
    assert!(!a.exists());
    mcp_config::remove_dir(&a).expect("gone already is fine");
    let gone = mcp_config::sweep(root.path(), |n| n == "live", |pid| pid == 4242);
    assert_eq!(gone, std::slice::from_ref(&b));
    assert!(other.exists());
    let gone = mcp_config::sweep(root.path(), |_| false, |_| false);
    assert_eq!(gone, [other]);
}

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 900.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..30 {
        rt.frame(DT);
    }
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn label_of(rt: &Runtime<AppState>, path_end: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.path.ends_with(path_end))
        .and_then(|e| e.label)
}

#[test]
fn agents_rows_show_four_states_and_a_click_focuses_the_tab() {
    let mut s = AppState::default();
    super::scenes::sidebar_states(&mut s);
    let mut rt = runtime(s);
    let want = [
        (1, "running", AgentStatus::Running),
        (
            2,
            "needs input",
            AgentStatus::Waiting {
                reason: WaitReason::Notified,
            },
        ),
        (3, "exited", AgentStatus::Exited { code: Some(0) }),
        (4, "exited 1", AgentStatus::Exited { code: Some(1) }),
    ];
    for (n, label, st) in want {
        let key = super::sidebar::row_key(sid(n));
        assert!(rt.find(&key).is_some(), "no {key}");
        assert_eq!(
            label_of(&rt, &format!("{}/avatar/status", rune::path_segment(&key))).as_deref(),
            Some(label),
            "{key}"
        );
        let t = rt.state.terminal.session(sid(n)).expect("session");
        assert_eq!(super::sidebar::status_of(&rt.state, t), st, "{key}");
    }
    assert_eq!(rt.state.terminal.active, Some(sid(1)));
    let row3 = super::sidebar::row_key(sid(3));
    rt.update(|_, tx| tx.scroll_into_view(row3.clone()));
    settle(&mut rt);
    click(&mut rt, &row3);
    assert_eq!(rt.state.terminal.active, Some(sid(3)));
    assert!(terminal::showing(&rt.state));
}

const SKILLS: &str = r#"
name = "agents-skills"
chctl_version = "0.5.0"

[[rule]]
argv = ["--version"]
stdout = "chctl/version.stdout"

[[rule]]
argv = ["skills", "--agent", "claude", "--json"]
cwd = "/fixture/acme"
stdout = "chctl/skills-agent-claude.json"
"#;

/// A state on the skills scenario with `/fixture/acme` active and replayed sessions.
fn on_fake() -> (AppState, Arc<FakeChctl>) {
    let mut s = AppState::default();
    s.terminal.dry_spawn = true;
    let sc = Scenario::parse(SKILLS, &fixtures_dir()).expect("scenario");
    let fake = Arc::new(FakeChctl::new(sc, crate::services::sink(&s)));
    crate::services::start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, "/fixture/acme");
    s.shell.dock.height = 360.0;
    (s, fake)
}

#[test]
fn the_skills_offer_runs_exactly_the_command_once_per_project_and_profile() {
    let (s, fake) = on_fake();
    let mut rt = runtime(s);
    super::launch(&mut rt.state, "claude-code");
    settle(&mut rt);
    let first = rt.state.terminal.active.expect("a session");
    assert_eq!(
        rt.state.terminal.session(first).map(|t| t.cwd.clone()),
        Some(PathBuf::from("/fixture/acme"))
    );
    assert!(rt.find(super::skills::KEY).is_some(), "no offer");
    click(&mut rt, "agents/skills-offer/install");
    let skills: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|c| c.args.first().map(String::as_str) == Some("skills"))
        .collect();
    assert_eq!(skills.len(), 1, "{skills:?}");
    assert_eq!(skills[0].args, ["skills", "--agent", "claude", "--json"]);
    assert_eq!(skills[0].cwd.as_deref(), Some(Path::new("/fixture/acme")));
    assert!(skills[0].rule.is_some(), "unanswered: {skills:?}");
    let rec = rt
        .state
        .commandlog
        .log
        .records()
        .into_iter()
        .find(|r| r.args.first().map(String::as_str) == Some("skills"))
        .expect("a command record");
    assert_eq!(rec.args, ["skills", "--agent", "claude", "--json"]);
    assert_eq!(rec.cwd.as_deref(), Some(Path::new("/fixture/acme")));
    assert!(rec.mutating);
    assert!(rt.state.agents.offer.is_none());
    assert!(rt.find(super::skills::KEY).is_none());
    // Remembered: a second Claude Code session in the project isn't asked again.
    super::launch(&mut rt.state, "claude-code");
    settle(&mut rt);
    assert_ne!(rt.state.terminal.active, Some(first));
    assert!(rt.state.agents.offer.is_none());
    assert!(super::skills::offered(
        &rt.state.store.settings.extra,
        Path::new("/fixture/acme"),
        "claude-code"
    ));
    // Codex is another profile: it gets its own offer.
    super::launch(&mut rt.state, "codex");
    settle(&mut rt);
    assert_eq!(
        rt.state.agents.offer.as_ref().map(|o| o.agent),
        Some("codex")
    );
    // The Shell has no skills.
    super::launch(&mut rt.state, "login");
    settle(&mut rt);
    let n = fake
        .calls()
        .iter()
        .filter(|c| c.args.first().map(String::as_str) == Some("skills"))
        .count();
    assert_eq!(n, 1);
}

#[test]
fn a_missing_harness_shows_how_to_install_and_takes_a_chosen_binary() {
    let (mut s, _fake) = on_fake();
    s.agents.prober = Some(Arc::new(Fixed(BTreeMap::from([(
        "claude".to_owned(),
        Detection::Installed {
            path: "/fixture/bin/claude".into(),
            version: Some("2.0.14".into()),
        },
    )]))));
    let mut rt = runtime(s);
    click(&mut rt, super::sidebar::NEW);
    assert!(rt.find(super::sidebar::MENU).is_some());
    assert_eq!(
        label_of(&rt, &rune::path_segment("agents/profile/claude-code")).as_deref(),
        Some("Claude Code, 2.0.14")
    );
    assert_eq!(
        label_of(&rt, &rune::path_segment("agents/profile/codex")).as_deref(),
        Some("Codex, Not installed")
    );
    click(&mut rt, "agents/profile/codex");
    let id = rt.state.terminal.active.expect("a session");
    assert!(rt.find("agents/missing/codex").is_some());
    assert!(
        rt.state
            .terminal
            .session(id)
            .is_some_and(|t| t.view.is_none())
    );
    click(&mut rt, "agents/missing/codex/choose");
    assert!(rt.file_dialog().is_some());
    rt.resolve_file_dialog(Some("/fixture/bin/codex".into()))
        .expect("dialog");
    settle(&mut rt);
    assert!(rt.find("agents/missing/codex").is_none());
    assert_eq!(
        rt.state.agents.profile("codex").map(|p| p.binary.clone()),
        Some("/fixture/bin/codex".to_owned())
    );
    let t = rt.state.terminal.session(id).expect("session");
    assert!(t.view.is_some(), "it started");
    let kept = rt.state.store.settings.extra["terminal"]["agents"]["codex"]["binary"]
        .as_str()
        .map(str::to_owned);
    assert_eq!(kept.as_deref(), Some("/fixture/bin/codex"));
}

#[test]
fn keystrokes_into_the_active_session_are_counted() {
    let (s, _fake) = on_fake();
    let mut rt = runtime(s);
    super::launch(&mut rt.state, "codex");
    settle(&mut rt);
    let id = rt.state.terminal.active.expect("a session");
    click(&mut rt, "terminal/grid");
    rt.key(rune::KeyEvent {
        key: rune::Key::Text("y".into()),
        mods: rune::Mods::default(),
    });
    settle(&mut rt);
    assert!(rt.state.agents.keys.get(&id).copied().unwrap_or(0) >= 1);
}

#[test]
fn every_agent_profile_is_registered_with_the_dock() {
    let mut s = AppState::default();
    super::ensure_registered(&mut s);
    for id in ["clickcode", "claude-code", "codex", "opencode"] {
        let p = s
            .terminal
            .profiles
            .get(&terminal::profiles::ProfileId::new(id))
            .expect("registered");
        assert_eq!(p.kind, terminal::ProfileKind::Agent, "{id}");
    }
}

#[test]
fn default_harness_id_checks_settings_then_detected_then_fallback() {
    let mut s = AppState::default();
    assert_eq!(super::send::default_harness_id(&s), "claude-code");

    s.agents.detections.insert(
        "codex".into(),
        Detection::Installed {
            path: "/fixture/bin/codex".into(),
            version: Some("0.46.0".into()),
        },
    );
    assert_eq!(super::send::default_harness_id(&s), "codex");

    s.store.settings.extra = toml::from_str(
        r#"
        [terminal]
        default_agent = "opencode"
        "#,
    )
    .expect("toml");
    assert_eq!(super::send::default_harness_id(&s), "opencode");
}

#[test]
fn hook_notifications_drive_sidebar_activity_and_exact_waiting_status() {
    let mut s = AppState::default();
    super::scenes::sidebar_states(&mut s);
    let mut rt = runtime(s);
    let id = sid(1);
    let bsid = wb_bridge::SessionId(id.key());

    // PreToolUse exposes compact active tool summary and keeps status Running.
    crate::features::bridge::on_hook_notification(
        &mut rt.state,
        wb_bridge::HookNotification {
            session: bsid.clone(),
            label: "Claude Code · acme".into(),
            event: wb_bridge::HookEvent::from_claude_hook_json(
                "PreToolUse",
                &serde_json::json!({
                    "tool_name": "Bash",
                    "tool_input": { "command": "chctl cloud clickhouse scale svc-1" }
                }),
                "claude-code",
            ),
        },
    );
    rt.frame(DT);
    assert_eq!(
        super::sidebar::active_tool_summary(&rt.state, id).as_deref(),
        Some("chctl cloud clickhouse scale svc-1")
    );
    let t = rt.state.terminal.session(id).expect("session");
    assert_eq!(
        super::sidebar::status_of(&rt.state, t),
        AgentStatus::Running
    );

    // Notification marks exact HookNotification waiting immediately (no 3s silence wait).
    crate::features::bridge::on_hook_notification(
        &mut rt.state,
        wb_bridge::HookNotification {
            session: bsid.clone(),
            label: "Claude Code · acme".into(),
            event: wb_bridge::HookEvent::from_claude_hook_json(
                "Notification",
                &serde_json::json!({
                    "notification_type": "permission_prompt",
                    "message": "Claude needs approval"
                }),
                "claude-code",
            ),
        },
    );
    rt.frame(DT);
    let t = rt.state.terminal.session(id).expect("session");
    assert_eq!(
        super::sidebar::status_of(&rt.state, t),
        AgentStatus::Waiting {
            reason: WaitReason::HookNotification
        }
    );

    // Keystroke clears HookNotification immediately.
    rt.state.terminal.active = Some(id);
    super::keystroke(&mut rt.state);
    rt.frame(DT);
    let t = rt.state.terminal.session(id).expect("session");
    assert_eq!(
        super::sidebar::status_of(&rt.state, t),
        AgentStatus::Running
    );

    // Stop marks exact HookStop waiting and clears active tool.
    crate::features::bridge::on_hook_notification(
        &mut rt.state,
        wb_bridge::HookNotification {
            session: bsid.clone(),
            label: "Claude Code · acme".into(),
            event: wb_bridge::HookEvent::from_claude_hook_json(
                "Stop",
                &serde_json::json!({ "message": "Turn complete" }),
                "claude-code",
            ),
        },
    );
    rt.frame(DT);
    assert!(super::sidebar::active_tool_summary(&rt.state, id).is_none());
    let t = rt.state.terminal.session(id).expect("session");
    assert_eq!(
        super::sidebar::status_of(&rt.state, t),
        AgentStatus::Waiting {
            reason: WaitReason::HookStop
        }
    );

    // Next PreToolUse clears HookStop back to Running.
    crate::features::bridge::on_hook_notification(
        &mut rt.state,
        wb_bridge::HookNotification {
            session: bsid,
            label: "Claude Code · acme".into(),
            event: wb_bridge::HookEvent::from_claude_hook_json(
                "PreToolUse",
                &serde_json::json!({
                    "tool_name": "Read",
                    "tool_input": { "file_path": "schema.sql" }
                }),
                "claude-code",
            ),
        },
    );
    rt.frame(DT);
    assert_eq!(
        super::sidebar::active_tool_summary(&rt.state, id).as_deref(),
        Some("Read: schema.sql")
    );
    let t = rt.state.terminal.session(id).expect("session");
    assert_eq!(
        super::sidebar::status_of(&rt.state, t),
        AgentStatus::Running
    );
}

#[test]
fn build_promote_to_cloud_context_assembles_inventory_schema_and_lineage() {
    use wb_core::{
        Endpoint, Engine, Location, Protocol, Scope, Source, Status, Target, TargetFacts, TargetId,
        Update,
    };

    let mut s = AppState::default();
    let proj = PathBuf::from("/fixture/acme");
    crate::features::projects::fixture(&mut s, "/fixture/acme");

    let ch_id = TargetId::LocalClickHouse {
        project: proj.clone(),
        name: "default".into(),
    };
    let pg_id = TargetId::LocalPostgres {
        project: proj.clone(),
        key: "orders-pg17".into(),
    };
    let cloud_id = TargetId::CloudService {
        org: "org-acme".into(),
        id: "svc-prod".into(),
    };

    s.inventory.store.apply(Update {
        scope: Scope::LocalProject {
            project: proj.clone(),
            engine: Engine::ClickHouse,
        },
        targets: vec![Target {
            id: ch_id.clone(),
            display_name: "default".into(),
            kind: Engine::ClickHouse,
            location: Location::Local {
                project: proj.clone(),
            },
            env: None,
            status: Status::Running,
            version: Some("25.8".into()),
            endpoints: vec![Endpoint {
                protocol: Protocol::Http,
                host: "127.0.0.1".into(),
                port: 8123,
                tls: false,
                username: None,
            }],
            facts: TargetFacts::default(),
            last_refreshed: 0.0,
            source: Source::LocalClickHouseList,
        }],
        at: 0.0,
    });
    s.inventory.store.apply(Update {
        scope: Scope::LocalProject {
            project: proj.clone(),
            engine: Engine::Postgres,
        },
        targets: vec![Target {
            id: pg_id,
            display_name: "orders-pg".into(),
            kind: Engine::Postgres,
            location: Location::Local {
                project: proj.clone(),
            },
            env: None,
            status: Status::Running,
            version: Some("17".into()),
            endpoints: vec![Endpoint {
                protocol: Protocol::Postgres,
                host: "127.0.0.1".into(),
                port: 5432,
                tls: false,
                username: None,
            }],
            facts: TargetFacts::default(),
            last_refreshed: 0.0,
            source: Source::LocalPostgresList,
        }],
        at: 0.0,
    });
    s.inventory.orgs.push(wb_chctl::models::cloud_orgs::Org {
        id: "org-acme".into(),
        name: "Acme Cloud".into(),
        ..Default::default()
    });
    s.inventory.set_active_org("org-acme");
    s.inventory.store.apply(Update {
        scope: Scope::CloudOrg("org-acme".into()),
        targets: vec![Target {
            id: cloud_id,
            display_name: "prod-eu".into(),
            kind: Engine::ClickHouse,
            location: Location::Cloud {
                provider: "aws".into(),
                region: "us-east-1".into(),
            },
            env: None,
            status: Status::Running,
            version: Some("25.8".into()),
            endpoints: Vec::new(),
            facts: TargetFacts::default(),
            last_refreshed: 0.0,
            source: Source::CloudServiceList,
        }],
        at: 0.0,
    });

    // Cached schema DDLs (table + MV) and Kafka table engine in schema state.
    let ts = s.schema.target_mut(&ch_id);
    ts.ddl.insert(
        "obj/analytics/events".into(),
        Ok("CREATE TABLE analytics.events (id UInt64) ENGINE = MergeTree ORDER BY id".into()),
    );
    ts.ddl.insert(
        "obj/analytics/events_mv".into(),
        Ok("CREATE MATERIALIZED VIEW analytics.events_mv TO mart.daily AS SELECT id FROM analytics.events".into()),
    );
    ts.catalog.set_objects(
        "analytics",
        wb_query::catalog::DbObjects::new(
            vec![wb_query::catalog::TableInfo {
                database: "analytics".into(),
                name: "raw_kafka".into(),
                engine: "Kafka".into(),
                engine_full: "Kafka('broker:9092', 'orders', 'cg', 'JSONEachRow')".into(),
                kind: wb_query::catalog::ObjectKind::Table,
                badge: "Kafka",
                uuid: String::new(),
                total_rows: None,
                total_bytes: None,
                comment: String::new(),
                partition_key: String::new(),
                sorting_key: String::new(),
                primary_key: String::new(),
                sampling_key: String::new(),
                refreshable: false,
                mv_target: None,
                modified: String::new(),
            }],
            std::collections::HashMap::new(),
            Vec::new(),
        ),
    );

    let item = super::send::build_promote_to_cloud_context(&s, &proj);
    let wb_bridge::StagedItem::PromoteToCloud {
        project_name,
        local_servers,
        local_postgres,
        ddls,
        materialized_views,
        sources,
        target_org,
        target_region,
        notes,
    } = item
    else {
        panic!("expected PromoteToCloud");
    };
    assert_eq!(project_name, "acme");
    assert_eq!(local_servers.len(), 1);
    assert!(local_servers[0].contains("default"));
    assert!(local_servers[0].contains("127.0.0.1:8123"));
    assert_eq!(local_postgres.len(), 1);
    assert!(local_postgres[0].contains("orders-pg"));
    assert!(
        ddls.iter()
            .any(|d| d.contains("CREATE TABLE analytics.events"))
    );
    assert!(
        materialized_views
            .iter()
            .any(|m| m.contains("CREATE MATERIALIZED VIEW analytics.events_mv"))
    );
    assert!(
        sources
            .iter()
            .any(|src| src.contains("analytics.raw_kafka"))
    );
    assert_eq!(target_org.as_deref(), Some("Acme Cloud (org-acme)"));
    assert_eq!(target_region.as_deref(), Some("aws/us-east-1"));
    assert!(notes.as_deref().is_some_and(|n| n.contains("prod-eu")));
}

#[test]
fn send_to_agent_stages_file_queues_fresh_session_and_pastes_existing_without_enter() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut s = AppState::default();
    s.terminal.dry_spawn = true;
    super::ensure_registered(&mut s);
    let mut rt = runtime(s);

    // 1. Fresh project with no agent session: stages file, launches default agent, queues draft.
    let item1 = wb_bridge::StagedItem::PromoteToCloud {
        project_name: "demo".into(),
        local_servers: vec!["default (ClickHouse 25.8)".into()],
        local_postgres: Vec::new(),
        ddls: vec!["CREATE TABLE t (id UInt64) ENGINE = MergeTree ORDER BY id".into()],
        materialized_views: Vec::new(),
        sources: Vec::new(),
        target_org: Some("acme".into()),
        target_region: Some("us-east-1".into()),
        notes: None,
    };
    let staged1 = super::send::send_to_agent(&mut rt.state, dir.path(), item1).expect("staged");
    assert!(staged1.file_path.exists());
    assert!(terminal::showing(&rt.state));
    let sid1 = rt.state.terminal.active.expect("launched session");
    assert_eq!(rt.state.terminal.sessions.len(), 1);
    assert_eq!(
        rt.state.terminal.session(sid1).map(|t| t.cwd.as_path()),
        Some(dir.path())
    );
    // Fresh session queues PendingDraft instead of pasting immediately.
    assert_eq!(rt.state.agents.pending_drafts.len(), 1);
    assert!(
        rt.state
            .terminal
            .session(sid1)
            .and_then(|t| t.view.as_ref())
            .expect("view")
            .sent()
            .is_empty()
    );

    // Advance clock past DRAFT_DELAY_SECS: poll drains PendingDraft without trailing Enter.
    rt.frame(super::send::DRAFT_DELAY_SECS + 0.5);
    assert!(rt.state.agents.pending_drafts.is_empty());
    let sent1 = String::from_utf8(
        rt.state
            .terminal
            .session(sid1)
            .and_then(|t| t.view.as_ref())
            .expect("view")
            .sent()
            .to_vec(),
    )
    .expect("utf8");
    assert!(
        sent1.contains(&format!("@{}", staged1.relative_ref)),
        "{sent1}"
    );
    assert!(
        !sent1.contains('\n') && !sent1.contains('\r'),
        "must never auto-submit: {sent1:?}"
    );

    // 2. Existing running session with output + DEC ?2004 bracketed paste enabled:
    //    reuses the tab and injects immediately wrapped in \x1b[200~ ... \x1b[201~ with no Enter.
    if let Some(v) = rt
        .state
        .terminal
        .session_mut(sid1)
        .and_then(|t| t.view.as_mut())
    {
        v.feed(b"claude > \x1b[?2004h");
    }
    rt.frame(DT);
    let prev_len = rt
        .state
        .terminal
        .session(sid1)
        .and_then(|t| t.view.as_ref())
        .expect("view")
        .sent()
        .len();

    let item2 = wb_bridge::StagedItem::QueryError {
        target: "default".into(),
        database: Some("analytics".into()),
        sql: "SELECT * FROM missing".into(),
        error_code: Some(60),
        error_message: "Table missing does not exist".into(),
    };
    let staged2 = super::send::send_to_agent(&mut rt.state, dir.path(), item2).expect("staged2");
    assert!(staged2.file_path.exists());
    assert_eq!(rt.state.terminal.sessions.len(), 1, "reused existing agent");
    assert!(
        rt.state.agents.pending_drafts.is_empty(),
        "pasted immediately"
    );
    let all_sent = rt
        .state
        .terminal
        .session(sid1)
        .and_then(|t| t.view.as_ref())
        .expect("view")
        .sent();
    let delta = String::from_utf8(all_sent[prev_len..].to_vec()).expect("utf8");
    assert!(delta.starts_with("\x1b[200~"), "{delta:?}");
    assert!(delta.ends_with("\x1b[201~"), "{delta:?}");
    assert!(
        delta.contains(&format!("@{}", staged2.relative_ref)),
        "{delta:?}"
    );
    assert!(!delta.contains('\r') && !delta.contains('\n'), "{delta:?}");
}

#[test]
fn build_active_query_context_packages_error_from_active_query_tab() {
    let mut s = AppState::default();
    crate::features::projects::fixture(&mut s, "/fixture/acme");
    let tab_id = crate::features::query::new_tab(&mut s);
    let sql = "SELECT * FROM analytics.missing_table";
    let tab = s.query.tab_mut(tab_id);
    tab.database = Some("analytics".into());
    tab.set_text(sql);
    let mut entry = crate::features::results::ResultEntry::new(
        sql.into(),
        wb_query::split::StatementKind::Select,
        0..sql.len(),
    );
    entry.state = crate::features::query::state::EntryState::Done(
        crate::features::query::state::RunOutcome::Error,
    );
    entry.error = Some(wb_query::error::QueryError::Server(
        wb_query::error::ServerError {
            code: 60,
            name: Some("UNKNOWN_TABLE".into()),
            message: "Table analytics.missing_table does not exist".into(),
            position: None,
            during: wb_query::error::Phase::BeforeRows,
            raw: "Code: 60. DB::Exception: Table analytics.missing_table does not exist. (UNKNOWN_TABLE)".into(),
        },
    ));
    tab.results.entries.push(entry);

    let (proj, item) = super::send::build_active_query_context(&s).expect("query context");
    assert_eq!(proj, PathBuf::from("/fixture/acme"));
    match item {
        wb_bridge::StagedItem::QueryError {
            database,
            sql: staged_sql,
            error_code,
            error_message,
            ..
        } => {
            assert_eq!(database.as_deref(), Some("analytics"));
            assert_eq!(staged_sql, sql);
            assert_eq!(error_code, Some(60));
            assert!(error_message.contains("missing_table"));
        }
        other => panic!("expected QueryError, got {other:?}"),
    }
}
