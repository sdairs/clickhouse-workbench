//! The bridge's scenes, over the `env-tags-basic` scenario (`/fixture/acme`; Cloud `prod-eu`
//! tagged prod). The socket path is a fixture path, never the real home.
//!
//! `bridge-settings-listening` (two sessions, one sharing prod rows, the context file on),
//! `bridge-settings-empty` (listening, no sessions), `bridge-settings-starting`,
//! `bridge-settings-conflict` (another instance owns the socket), `bridge-settings-error`,
//! `bridge-action-toast` (an agent in the dock opened a query tab: toast with Undo, the
//! terminal keeps the keyboard) and `bridge-diff` (an agent's text diff).

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use wb_bridge::{BridgeAction, DiffRequest, DiffSide, SessionId};
use wb_core::{Engine, EnvTag};

use super::Status;
use crate::state::AppState;

pub const SOCKET: &str = "/fixture/wb-home/bridge.sock";
const PROJECT: &str = crate::features::env_tags::scenes::PROJECT;

/// 2026-11-06 10:42:07 UTC.
fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_793_961_727)
}

/// The scenario primed with `prod-eu` tagged prod (in memory), and the settings tab open.
fn base(s: &mut AppState, status: Status) {
    if let Err(e) = crate::services::prime(s, crate::features::env_tags::scenes::SCENARIO, PROJECT)
    {
        s.services.error = Some(e.to_string());
    }
    s.env_tags.use_store(None);
    if let Some(id) = crate::features::env_tags::scenes::find(s, "prod-eu", Engine::ClickHouse) {
        s.env_tags.tags.set(&id, EnvTag::Prod);
        let tags = s.env_tags.tags.clone();
        s.inventory.store.set_env_tags(&tags);
    }
    s.bridge.socket = Some(PathBuf::from(SOCKET));
    s.bridge.status = status;
}

fn session(s: &mut AppState, id: &str, label: &str, connected: bool, calls: u64) -> SessionId {
    let sid = SessionId(id.into());
    let tok = s.bridge.sessions.mint(sid.clone());
    s.bridge.sessions.set_label(&sid, label);
    if connected {
        // Admitting a hello counts a connection; the receiver is dropped, the count stays.
        let _ = s.bridge.sessions.verify(id, tok.expose());
    }
    for i in 0..calls {
        s.bridge
            .sessions
            .record_call_at(&sid, at() - Duration::from_secs(calls - i));
    }
    sid
}

/// The agent sessions the bridge lists, in the dock and the AGENTS sidebar too (FU-19): each
/// `(profile id, profile name)` running in the project.
fn agents(s: &mut AppState, list: &[(&str, &str)]) {
    use crate::features::terminal::profiles::{ProfileId, ProfileKind, TerminalProfile};
    use crate::features::terminal::{SessionState, TerminalSession};
    for (id, name) in list {
        s.terminal.profiles.register(TerminalProfile {
            id: ProfileId::new(*id),
            name: (*name).to_owned(),
            program: (*id).to_owned(),
            kind: ProfileKind::Agent,
            ..TerminalProfile::login()
        });
        let mut t = TerminalSession::new(ProfileId::new(*id), PathBuf::from(PROJECT));
        t.state = SessionState::Running;
        s.terminal.sessions.push(t);
    }
}

pub fn listening(s: &mut AppState) {
    base(s, Status::Listening(PathBuf::from(SOCKET)));
    agents(s, &[("claude-code", "Claude Code"), ("codex", "Codex")]);
    session(s, "3f6c1e2a-claude", "Claude Code · acme", true, 14);
    let codex = session(s, "8b0d4c7e-codex", "Codex · acme", false, 3);
    s.bridge.sessions.set_prod_rows(&codex, true);
    // The switch shows on; nothing is written by a scene (no poll runs before the snap's).
    let p = PathBuf::from(PROJECT);
    super::set_context_file(s, &p, true);
    super::open_settings(s);
}

pub fn empty(s: &mut AppState) {
    base(s, Status::Listening(PathBuf::from(SOCKET)));
    super::open_settings(s);
}

pub fn starting(s: &mut AppState) {
    base(s, Status::Starting);
    super::open_settings(s);
}

pub fn conflict(s: &mut AppState) {
    base(s, Status::Conflict(PathBuf::from(SOCKET)));
    super::open_settings(s);
}

pub fn error(s: &mut AppState) {
    base(
        s,
        Status::Error(format!(
            "{SOCKET} could not be bound: Permission denied (os error 13)"
        )),
    );
    super::open_settings(s);
}

/// Claude in the dock asked for a query tab on `default`: the tab is open, unrun, the toast
/// shows with Undo, and the terminal still has the keyboard.
pub fn action_toast(s: &mut AppState) {
    base(s, Status::Listening(PathBuf::from(SOCKET)));
    session(s, "3f6c1e2a-claude", "Claude Code · acme", true, 6);
    crate::features::terminal::scenes::claude(s);
    if let Some(v) = s.terminal.view_mut() {
        v.focused = true;
    }
    // Room for the new tab's SQL above the agent's terminal.
    s.shell.dock.height = 330.0;
    let Some(target) = crate::features::env_tags::scenes::find(s, "default", Engine::ClickHouse)
    else {
        return;
    };
    let _ = super::drain::apply(
        s,
        "Claude Code · acme",
        BridgeAction::OpenQueryTab {
            target,
            sql: "-- Hourly rollup the agent proposes\nCREATE TABLE analytics.events_hourly\n(\n    h DateTime,\n    n UInt64\n)\nENGINE = SummingMergeTree\nORDER BY h;\n".into(),
            title: Some("events_hourly rollup for review".into()),
        },
    );
    crate::features::schema::scenes::prime_catalog(s);
}

pub fn diff(s: &mut AppState) {
    base(s, Status::Listening(PathBuf::from(SOCKET)));
    let _ = super::drain::apply(
        s,
        "Claude Code · acme",
        BridgeAction::ShowDiff(DiffRequest {
            left: DiffSide::Text {
                text: "CREATE TABLE analytics.events\n(\n    id UInt64,\n    ts DateTime,\n    payload String\n)\nENGINE = MergeTree\nORDER BY id;\n".into(),
                title: Some("local default".into()),
            },
            right: DiffSide::Text {
                text: "CREATE TABLE analytics.events\n(\n    id UInt64,\n    ts DateTime64(3),\n    payload String,\n    source LowCardinality(String)\n)\nENGINE = MergeTree\nORDER BY (ts, id);\n".into(),
                title: Some("prod-eu".into()),
            },
        }),
    );
}
