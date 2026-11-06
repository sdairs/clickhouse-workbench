//! One dock terminal session (WB-042): its profile, cwd, title, state and (once started) its
//! [`TermView`]. The cwd rule for new sessions lives here too.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use uuid::Uuid;
use wb_core::TargetId;

use super::TermView;
use super::profiles::{CwdRule, ProfileId, ProfileKind, ProfileRegistry, TerminalProfile};
use crate::feature::Selection;
use crate::state::AppState;

/// A session's id: a uuid, so `terminal/tab/<id>` keys are stable and never contain `/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub Uuid);

impl SessionId {
    pub fn new() -> SessionId {
        SessionId(Uuid::new_v4())
    }

    /// The key part: the hyphenated uuid.
    pub fn key(&self) -> String {
        self.0.to_string()
    }
}

impl Default for SessionId {
    fn default() -> Self {
        SessionId::new()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// Restored after a restart, not started: a shell starts when its tab is first shown, an
    /// agent waits for Start.
    Dormant,
    Starting,
    Running,
    Exited {
        code: Option<i32>,
        at: SystemTime,
    },
    /// Why it couldn't start (shell missing, cwd gone).
    SpawnFailed(String),
}

/// What the tab shows as its name: a name the person gave wins over the OSC title, which wins
/// over `<profile> · <cwd basename>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Title {
    /// Renamed by double-click.
    pub user: Option<String>,
}

pub struct TerminalSession {
    pub id: SessionId,
    pub profile: ProfileId,
    pub title: Title,
    /// Where it started; OSC 7 updates land in the view's `cwd` and win for links and "New tab
    /// here".
    pub cwd: PathBuf,
    pub state: SessionState,
    /// The grid and the process (the PTY lives inside the view). `None` until started.
    pub view: Option<TermView>,
    pub started_at: SystemTime,
    /// Output since it was last on screen.
    pub activity: bool,
    /// A BEL or OSC 9/777 since it was last on screen.
    pub bell: bool,
    /// Tests and scenes: the name of a foreground job to pretend is running (no process
    /// exists). `None` asks the PTY.
    pub fake_job: Option<String>,
}

impl TerminalSession {
    pub fn new(profile: ProfileId, cwd: PathBuf) -> TerminalSession {
        TerminalSession {
            id: SessionId::new(),
            profile,
            title: Title::default(),
            cwd,
            state: SessionState::Dormant,
            view: None,
            started_at: SystemTime::now(),
            activity: false,
            bell: false,
            fake_job: None,
        }
    }

    /// The cwd links resolve against: the shell's last OSC 7, else where it started.
    pub fn current_cwd(&self) -> &Path {
        self.view
            .as_ref()
            .and_then(|v| v.cwd.as_deref())
            .unwrap_or(&self.cwd)
    }

    /// The tab's name: the person's, else the sanitised OSC 0/2 title, else
    /// `<profile> · <cwd basename>`.
    pub fn title_text(&self, profiles: &ProfileRegistry) -> String {
        if let Some(u) = self.title.user.as_ref().filter(|u| !u.trim().is_empty()) {
            return u.clone();
        }
        if let Some(t) = self
            .view
            .as_ref()
            .and_then(|v| v.title.as_deref())
            .map(sanitise_title)
            .filter(|t| !t.trim().is_empty())
        {
            return t;
        }
        let name = profiles
            .get(&self.profile)
            .map_or_else(|| self.profile.as_str().to_owned(), |p| p.name.clone());
        let base = self
            .current_cwd()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.current_cwd().display().to_string());
        format!("{name} · {base}")
    }

    /// The profile, if it still exists.
    pub fn profile<'a>(&self, profiles: &'a ProfileRegistry) -> Option<&'a TerminalProfile> {
        profiles.get(&self.profile)
    }

    pub fn is_agent(&self, profiles: &ProfileRegistry) -> bool {
        self.profile(profiles)
            .is_some_and(|p| p.kind == ProfileKind::Agent)
    }

    /// The exit marker the tab shows: `✓` for 0, `✕ <code>` otherwise.
    pub fn exit_marker(&self) -> Option<String> {
        match &self.state {
            SessionState::Exited { code: Some(0), .. } => Some("✓".to_owned()),
            SessionState::Exited { code: Some(c), .. } => Some(format!("✕ {c}")),
            SessionState::Exited { code: None, .. } => Some("✕".to_owned()),
            _ => None,
        }
    }
}

/// An OSC title as a tab shows it: control characters dropped, at most 80 characters.
pub fn sanitise_title(t: &str) -> String {
    t.chars().filter(|c| !c.is_control()).take(80).collect()
}

/// `$HOME`, else `/`.
pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The cwd rule (WB-042): the selected target's project directory when it is local, else the
/// active project, else `home`.
pub fn cwd_rule(
    selected: Option<&TargetId>,
    active_project: Option<&Path>,
    home: PathBuf,
) -> PathBuf {
    match selected {
        Some(
            TargetId::LocalClickHouse { project, .. } | TargetId::LocalPostgres { project, .. },
        ) => project.clone(),
        _ => active_project.map_or(home, Path::to_path_buf),
    }
}

/// The selected target, when the selection names one the inventory has.
pub fn selected_target(s: &AppState) -> Option<TargetId> {
    let Selection::Item { id, .. } = &s.shell.selection else {
        return None;
    };
    let id = TargetId::from_key(id)?;
    s.inventory.store.get(&id).map(|_| id)
}

/// Where a new session of `rule` starts in this state.
pub fn new_cwd(s: &AppState, rule: &CwdRule) -> PathBuf {
    match rule {
        CwdRule::Project => cwd_rule(
            selected_target(s).as_ref(),
            s.projects.active_path(),
            home(),
        ),
        CwdRule::Home => home(),
        CwdRule::Fixed(p) => p.clone(),
    }
}
