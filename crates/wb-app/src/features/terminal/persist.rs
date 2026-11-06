//! The tab list in `workspace.json` (WB-042), under `terminal`: each tab's profile id, cwd and
//! the name the person gave it, in order, and which was focused. Never scrollback (it can hold
//! secrets) and never env values. After a restart the tabs come back dormant: a shell starts
//! when its tab is first shown, an agent waits for Start, and a tab whose profile is gone shows
//! "Profile missing".

use std::path::PathBuf;

use wb_core::persist::{Settings, WorkspaceFile};

use super::profiles::{ProfileId, ProfileRegistry};
use super::session::TerminalSession;
use crate::state::AppState;

/// The `workspace.json` key.
pub const KEY: &str = "terminal";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PersistedTab {
    pub profile: ProfileId,
    pub cwd: PathBuf,
    /// The name the person gave the tab; OSC titles aren't kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PersistedTabs {
    pub tabs: Vec<PersistedTab>,
    /// Index of the tab that was on screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<usize>,
}

/// The tab list as it is now.
pub fn snapshot(t: &super::State) -> PersistedTabs {
    PersistedTabs {
        tabs: t
            .sessions
            .iter()
            .map(|s| PersistedTab {
                profile: s.profile.clone(),
                cwd: s.cwd.clone(),
                title: s.title.user.clone(),
            })
            .collect(),
        focused: t.active.and_then(|id| t.index_of(id)),
    }
}

/// Writes the tab list into `ws` (`persist::save_workspace`).
pub fn save_to(t: &super::State, ws: &mut WorkspaceFile) {
    match serde_json::to_value(snapshot(t)) {
        Ok(v) => {
            ws.extra.insert(KEY.to_owned(), v);
        }
        Err(e) => log::warn!("terminal: can't encode the tab list: {e}"),
    }
}

/// At start (`persist::start`): the profiles (built-ins, this machine's shells unless
/// headless, `settings.toml`'s), then the tab list from `ws`, every tab dormant.
pub fn restore(s: &mut AppState, ws: &WorkspaceFile, settings: &Settings) {
    let mut profiles = if rune::is_headless() {
        ProfileRegistry::default()
    } else {
        ProfileRegistry::detect()
    };
    for skipped in profiles.add_settings(&settings.extra) {
        log::warn!("settings.toml: {skipped}");
    }
    s.terminal.profiles = profiles;
    let saved = ws
        .extra
        .get(KEY)
        .and_then(|v| serde_json::from_value::<PersistedTabs>(v.clone()).ok())
        .unwrap_or_default();
    apply(&mut s.terminal, saved);
}

/// Replaces the sessions with dormant ones for `saved`.
pub fn apply(t: &mut super::State, saved: PersistedTabs) {
    t.sessions = saved
        .tabs
        .into_iter()
        .map(|p| {
            let mut s = TerminalSession::new(p.profile, p.cwd);
            s.title.user = p.title;
            s
        })
        .collect();
    t.active = saved
        .focused
        .and_then(|i| t.sessions.get(i))
        .or(t.sessions.first())
        .map(|s| s.id);
    t.touch();
    t.take_unsaved();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::terminal::session::SessionState;

    #[test]
    fn the_list_round_trips_without_scrollback_or_env() {
        let mut t = super::super::State::default();
        let mut a = TerminalSession::new(ProfileId::new("login"), PathBuf::from("/w/acme"));
        a.title.user = Some("build".into());
        let b = TerminalSession::new(ProfileId::new("claude"), PathBuf::from("/w/acme"));
        let focused = b.id;
        t.sessions = vec![a, b];
        t.active = Some(focused);
        let mut ws = WorkspaceFile::default();
        save_to(&t, &mut ws);
        let json = serde_json::to_string(&ws).unwrap_or_default();
        assert!(json.contains("\"terminal\""), "{json}");
        for absent in ["scrollback", "env", "osc"] {
            assert!(!json.contains(absent), "{absent} in {json}");
        }
        let back: WorkspaceFile = serde_json::from_str(&json).unwrap_or_default();
        let saved: PersistedTabs =
            serde_json::from_value(back.extra[KEY].clone()).unwrap_or_else(|e| panic!("tabs: {e}"));
        assert_eq!(saved, snapshot(&t));
        assert_eq!(saved.focused, Some(1));
        let mut again = super::super::State::default();
        apply(&mut again, saved);
        assert_eq!(again.sessions.len(), 2);
        assert!(
            again
                .sessions
                .iter()
                .all(|s| s.state == SessionState::Dormant && s.view.is_none())
        );
        assert_eq!(again.sessions[0].title.user.as_deref(), Some("build"));
        assert_eq!(again.active, Some(again.sessions[1].id));
        assert!(!again.take_unsaved(), "restoring is not a change");
    }
}
