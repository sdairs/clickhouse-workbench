//! The launcher's scenes, over the `env-tags-basic` scenario (`/fixture/acme`). Sessions are
//! replays with fixed ids; nothing spawns and no harness runs.
//!
//! `agents-menu-detected` (the profile menu: Claude Code and Codex installed, ClickCode and
//! OpenCode not), `agents-sidebar-states` (AGENTS with a running, a waiting, an exited-0 and an
//! exited-1 session), `agents-skills-offer` (the banner over a new Claude Code session) and
//! `agents-missing-binary` (Codex isn't installed).

use std::path::PathBuf;
use std::time::SystemTime;

use uuid::Uuid;
use wb_term::{BackendConfig, ExitStatus, TermSize};

use super::detect::Detection;
use super::profiles::AgentProfile;
use super::skills::Offer;
use super::status::{AgentStatus, Observer, WaitReason};
use crate::features::terminal::profiles::ProfileId;
use crate::features::terminal::scenes::{CLAUDE, PROJECT, SHELL_PROMPT};
use crate::features::terminal::{SessionId, SessionState, TermView, TerminalSession, open_dock};
use crate::state::AppState;

/// The fixed session ids the scenes (and `tests/agents_tree.rs`) use.
pub fn sid(n: u128) -> SessionId {
    SessionId(Uuid::from_u128(
        0x5e55_0000_0000_4000_8000_0000_0000_0000 | n,
    ))
}

fn base(s: &mut AppState) {
    if let Err(e) = crate::services::prime(s, crate::features::env_tags::scenes::SCENARIO, PROJECT)
    {
        s.services.error = Some(e.to_string());
    }
    s.terminal.dry_spawn = true;
    super::ensure_registered(s);
    s.bridge.status = crate::features::bridge::Status::Listening(PathBuf::from(
        crate::features::bridge::scenes::SOCKET,
    ));
}

fn installed(v: &str, bin: &str) -> Detection {
    Detection::Installed {
        path: PathBuf::from(format!("/fixture/bin/{bin}")),
        version: Some(v.to_owned()),
    }
}

/// Claude Code and Codex found, ClickCode and OpenCode not.
fn detected(s: &mut AppState) {
    s.agents.detect_started = true;
    let d = &mut s.agents.detections;
    d.insert("claude-code".into(), installed("2.0.14", "claude"));
    d.insert("codex".into(), installed("0.46.0", "codex"));
    d.insert("clickcode".into(), Detection::Missing);
    d.insert("opencode".into(), Detection::Missing);
}

/// A replayed session of `profile` with id `n`, started `ago` seconds before the scene's clock.
fn add(
    s: &mut AppState,
    n: u128,
    profile: &str,
    (bytes, cols, rows): (&[u8], u16, u16),
    ago: f64,
) -> SessionId {
    let v = TermView::replay(bytes, TermSize::cells(cols, rows), BackendConfig::default());
    let mut t = TerminalSession::new(ProfileId::new(profile), PathBuf::from(PROJECT));
    t.id = sid(n);
    t.state = SessionState::Running;
    t.view = Some(v);
    let id = t.id;
    s.terminal.sessions.push(t);
    s.agents
        .observers
        .insert(id, Observer::new(s.agents.now - ago));
    id
}

fn exit(s: &mut AppState, id: SessionId, code: i32, ago: f64) {
    if let Some(t) = s.terminal.session_mut(id) {
        if let Some(v) = &mut t.view {
            v.mark_exited(ExitStatus::with_exit_code(code as u32));
            v.exit = v.session.exit_status();
        }
        t.state = SessionState::Exited {
            code: Some(code),
            at: SystemTime::UNIX_EPOCH,
        };
    }
    s.agents.ended_at.insert(id, s.agents.now - ago);
    if let Some(o) = s.agents.observers.get_mut(&id) {
        o.status = AgentStatus::Exited { code: Some(code) };
    }
}

fn show(s: &mut AppState, id: SessionId, rows: u16) {
    s.terminal.active = Some(id);
    if let Some(v) = s.terminal.view_mut() {
        v.focused = true;
    }
    let line = crate::features::terminal::metrics::LINE_HEIGHT;
    s.shell.dock.height = (rows as f32 * line + 12.0 + 40.0 + 28.0 + 30.0 + 40.0).max(240.0);
    open_dock(s);
}

pub fn menu_detected(s: &mut AppState) {
    base(s);
    detected(s);
    s.agents.menu_open = true;
}

pub fn sidebar_states(s: &mut AppState) {
    base(s);
    detected(s);
    let claude = add(s, 1, "claude-code", CLAUDE, 754.0);
    let codex = add(s, 2, "codex", SHELL_PROMPT, 191.0);
    let opencode = add(s, 3, "opencode", SHELL_PROMPT, 3_720.0);
    let clickcode = add(s, 4, "clickcode", SHELL_PROMPT, 64.0);
    // Codex rang the bell: it waits for an answer.
    if let Some(v) = s.terminal.session_mut(codex).and_then(|t| t.view.as_mut()) {
        v.bells = 1;
    }
    if let Some(o) = s.agents.observers.get_mut(&codex) {
        o.status = AgentStatus::Waiting {
            reason: WaitReason::Notified,
        };
    }
    exit(s, opencode, 0, 1_200.0);
    exit(s, clickcode, 1, 20.0);
    // The Cloud section folded and a short dock, so AGENTS is in view.
    let orgs: Vec<String> = s.inventory.orgs.iter().map(|o| o.id.clone()).collect();
    s.cloud_services.collapsed.extend(orgs);
    show(s, claude, 4);
}

pub fn skills_offer(s: &mut AppState) {
    base(s);
    detected(s);
    let id = add(s, 1, "claude-code", CLAUDE, 2.0);
    let p = s
        .agents
        .profile("claude-code")
        .cloned()
        .unwrap_or_else(|| AgentProfile::clone(&super::profiles::builtins()[1]));
    s.agents.offer = Some(Offer {
        session: id,
        profile: p.id.clone(),
        name: p.name.clone(),
        agent: "claude",
        project: PathBuf::from(PROJECT),
        running: None,
    });
    show(s, id, CLAUDE.2);
}

pub fn missing_binary(s: &mut AppState) {
    base(s);
    detected(s);
    s.agents
        .detections
        .insert("codex".into(), Detection::Missing);
    let mut t = TerminalSession::new(ProfileId::new("codex"), PathBuf::from(PROJECT));
    t.id = sid(1);
    let id = t.id;
    s.terminal.sessions.push(t);
    if let Some(p) = s.agents.profile("codex").cloned() {
        super::mark_missing(s, id, &p);
    }
    show(s, id, 14);
}
