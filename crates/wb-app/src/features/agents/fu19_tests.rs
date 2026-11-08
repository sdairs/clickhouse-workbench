//! FU-19's agent checks: a dormant (restored) agent reads "ended" with the grey ○ in the sidebar
//! and on its dock tab (item 8), and the bridge's sessions match the AGENTS sidebar (item 9).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use rune::{Env, Runtime};

use super::status::AgentStatus;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    scene(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    for _ in 0..10 {
        rt.frame(DT);
    }
    rt
}

/// The `status` dot's label under the element keyed `key`.
fn dot_label(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    let els = rt.elements();
    let parent = els
        .iter()
        .find(|e| e.key.as_deref() == Some(key))?
        .path
        .clone();
    els.iter()
        .find(|e| e.path.starts_with(&parent) && e.key.as_deref() == Some("status"))
        .and_then(|e| e.label.clone())
}

/// Item 8 on `dock-dormant-agent`: not running; "ended" on the sidebar row and the tab.
#[test]
fn a_dormant_agent_reads_ended_in_the_sidebar_and_on_its_tab() {
    let rt = runtime(crate::features::terminal::scenes::dock_dormant_agent);
    let s = &rt.state;
    let t = super::sidebar::agent_sessions(s).next().expect("the agent");
    assert_eq!(super::sidebar::status_of(s, t), AgentStatus::Ended);
    let id = t.id;
    assert_eq!(
        dot_label(&rt, &super::sidebar::row_key(id)).as_deref(),
        Some("ended")
    );
    assert_eq!(
        dot_label(&rt, &format!("terminal/tab/{}", id.key())).as_deref(),
        Some("ended")
    );
}

/// Item 9 on `bridge-settings-listening`: each bridge session's agent is in the AGENTS sidebar
/// under the same name ("Codex · acme", not "codex · acme").
#[test]
fn bridge_sessions_match_the_agents_sidebar() {
    let rt = runtime(crate::features::bridge::scenes::listening);
    let s = &rt.state;
    let rows: Vec<String> = super::sidebar::agent_sessions(s)
        .map(|t| super::sidebar::row_title(s, t))
        .collect();
    let sessions: Vec<String> = s
        .bridge
        .sessions
        .list()
        .into_iter()
        .map(|i| i.label)
        .collect();
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    for label in &sessions {
        assert!(rows.contains(label), "{label} not in {rows:?}");
    }
    assert!(rows.contains(&"Codex · acme".to_owned()), "{rows:?}");
    assert!(rt.find("agents/empty").is_none());
}
