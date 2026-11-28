//! `agents` (WB-045): the agent launcher. "New agent session ▾" (toolbar, the AGENTS section's
//! `+`, the dock's profile menu) starts a harness in a dock terminal tab with cwd = the selected
//! project, the context bridge in its MCP config and an actor identity in its environment.
//!
//! - [`profiles`]: ClickCode, Claude Code, Codex, OpenCode and the Shell, registered into
//!   WB-042's `ProfileRegistry` (`settings.toml`'s `[terminal.agents.<id>]` adjusts them).
//! - [`start`] is WB-042's `dock::start` hook: every real session (agent or shell) gets a 0700
//!   `$TMPDIR/chwb-sessions/<id>/` with its MCP configs ([`mcp_config`]), a bridge token from
//!   WB-044's `SessionTokens`, and the environment in [`env`]. The directory and token go when
//!   the session ends; directories no live app owns are swept at start.
//! - [`detect`]: which harnesses are installed, off the UI thread, cached for the run.
//! - [`status`]: running / waiting for input / exited per agent session, every poll and on a 1 s
//!   wake while one runs; [`sidebar`] draws them under AGENTS.
//! - [`banners`]: what sits above a session's grid, and the missing-harness panel.
//! - [`skills`]: the once-per-project offer of `clickhousectl skills --agent <id> --json`.
//! - Sessions are published to `wb_core::agents::AgentSessions` ([`State::registry`]) for WB-046.
//!
//! Keys: `agents/new`, `agents/menu`, `agents/profile/<id>`, `agents/section`,
//! `agents/section/new`, `agents/empty`, `agents/row/<session-id>`,
//! `agents/row/<session-id>/avatar/status` (rune-kit's avatar slot), `agents/row-menu`, `agents/skills-offer` (`/install`,
//! `/global`, `/dismiss`, `/command`), `agents/missing/<id>` (`/choose`, `/install-help`,
//! `/close`), `agents/bridge-unavailable` (`/dismiss`).

pub mod banners;
pub mod detect;
pub mod env;
#[cfg(test)]
mod fu19_tests;
pub mod mcp_config;
pub mod profiles;
pub mod scenes;
pub mod send;
pub mod sidebar;
pub mod skills;
pub mod status;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, SystemTime};

use rune::Tx;
use wb_core::agents::{AgentSessionInfo, AgentSessions};
use wb_term::{BackendConfig, TermSize};

use crate::action::Action;
use crate::feature::{Feature, SidebarSpec, ToolbarSlot, ToolbarSpec};
use crate::features::terminal::profiles::ProfileId;
use crate::features::terminal::{self, SessionId, SessionState, TermView};
use crate::state::AppState;

pub(crate) use banners::banner_row;
pub use banners::{banners, session_body};
use detect::{Detection, Prober};
use profiles::AgentProfile;
#[allow(
    dead_code,
    unused_imports,
    reason = "registered in actions.rs and used by callers"
)]
pub use send::{
    PROMOTE_TO_CLOUD, PendingDraft, SEND_ACTIVE_QUERY_ERROR, build_promote_to_cloud_context,
    default_harness_id, send_to_agent,
};
#[allow(
    dead_code,
    unused_imports,
    reason = "public helper for sidebar and tests"
)]
pub use sidebar::active_tool_summary;
use status::{AgentStatus, Observer, Sample};

pub const FEATURE_ID: &str = "agents";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    sidebar: Some(SidebarSpec {
        order: 400,
        sections: sidebar::sections,
    }),
    toolbar: &[ToolbarSpec {
        // After the project picker: the trailing slot is full at narrow widths.
        slot: ToolbarSlot::Leading,
        order: 200,
        build: sidebar::toolbar,
    }],
    overlays: Some(sidebar::overlays),
    poll: Some(poll),
    ..Feature::NONE
};

macro_rules! new_action {
    ($name:ident, $id:literal, $profile:literal, $title:literal) => {
        #[doc = concat!("`", $id, "`: ", $title, ".")]
        pub static $name: Action = Action {
            id: $id,
            title: $title,
            section: "Agents",
            keywords: &["agent", "harness", "terminal", "session", "mcp"],
            run: |s, _| launch(s, $profile),
            ..Action::BASE
        };
    };
}

new_action!(
    NEW_CLAUDE_CODE,
    "agents.new-claude-code",
    "claude-code",
    "New Claude Code session"
);
new_action!(
    NEW_CLICKCODE,
    "agents.new-clickcode",
    "clickcode",
    "New ClickCode session"
);
new_action!(NEW_CODEX, "agents.new-codex", "codex", "New Codex session");
new_action!(
    NEW_OPENCODE,
    "agents.new-opencode",
    "opencode",
    "New OpenCode session"
);
new_action!(
    NEW_SHELL,
    "agents.new-shell",
    "login",
    "New shell with workbench context"
);

/// `agents.install-skills`: the skills offer over the active agent session.
pub static INSTALL_SKILLS: Action = Action {
    id: "agents.install-skills",
    title: "Install ClickHouse skills for this agent",
    section: "Agents",
    keywords: &["skills", "claude", "codex", "opencode", "clickcode"],
    enabled: |s| {
        let t = s
            .terminal
            .active_session()
            .ok_or("No agent session is open")?;
        let tp = t
            .profile(&s.terminal.profiles)
            .ok_or("No agent session is open")?;
        profiles::for_terminal(tp, &s.agents.profiles)
            .skills_agent
            .map(|_| ())
            .ok_or("This session's harness has no ClickHouse skills")
    },
    run: |s, _| {
        if let Some(id) = s.terminal.active {
            skills::reoffer(s, id);
        }
    },
    ..Action::BASE
};

/// `agents.detect`: looks for the harnesses again.
pub static DETECT: Action = Action {
    id: "agents.detect",
    title: "Detect installed agent harnesses",
    section: "Agents",
    keywords: &["claude", "codex", "opencode", "clickcode", "refresh"],
    run: |s, _| detect_start(s, true),
    ..Action::BASE
};

/// What a started session was wired with.
#[derive(Clone, Debug)]
pub struct Wiring {
    /// The session's directory (`None` when it couldn't be written).
    pub dir: Option<PathBuf>,
    /// The bridge listened (or was starting) when the session started.
    pub bridge_ok: bool,
    /// Why the config couldn't be written.
    pub error: Option<String>,
}

impl Wiring {
    /// The Claude-style config (`mcp.json`).
    pub fn mcp_config_path(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(mcp_config::CLAUDE_FILE))
    }
}

/// Counts a harness's children, by pid.
pub type ChildProbe = Arc<dyn Fn(u32) -> Option<bool> + Send + Sync>;

/// `AppState::agents`.
pub struct State {
    pub profiles: Vec<AgentProfile>,
    registered: bool,
    pub detections: BTreeMap<String, Detection>,
    detect_started: bool,
    /// The prober; `None` uses the login PATH in a window and nothing headless or in tests.
    pub prober: Option<Arc<dyn Prober>>,
    detect_rx: Option<mpsc::Receiver<(String, Detection)>>,
    pub observers: BTreeMap<SessionId, Observer>,
    /// When an observed session exited (app clock).
    pub ended_at: BTreeMap<SessionId, f64>,
    /// Keystrokes typed into each session (WB-042's input hook).
    pub keys: BTreeMap<SessionId, u64>,
    pub wiring: BTreeMap<SessionId, Wiring>,
    /// Sessions whose harness wasn't found, with the profile id.
    pub missing: BTreeMap<SessionId, String>,
    pub dismissed: BTreeSet<SessionId>,
    pub offer: Option<skills::Offer>,
    pub(crate) skills_tx: mpsc::Sender<skills::Done>,
    skills_rx: mpsc::Receiver<skills::Done>,
    /// Counts the harness's children; `None` uses `sysinfo`.
    pub child_probe: Option<ChildProbe>,
    probing: Option<mpsc::Receiver<(SessionId, f64, Option<bool>)>>,
    /// Seconds of silence before the quiet rule (a setting, 3 s).
    pub quiet_after: f64,
    /// Published for WB-046.
    pub registry: AgentSessions,
    swept: bool,
    pub menu_open: bool,
    /// The button the profile menu opened from, which it opens under (FU-10): the toolbar's
    /// `agents/new` or the AGENTS section's `+`.
    pub menu_anchor: &'static str,
    pub row_menu: Option<(SessionId, Option<rune::PointerPress>)>,
    /// `None` = auto (collapsed when no agent sessions exist, expanded once one starts).
    pub collapsed: Option<bool>,
    /// Staged bracketed-paste drafts waiting for newly launched agent sessions to settle (D-22).
    pub pending_drafts: Vec<PendingDraft>,
    pub toast_seq: u64,
    /// Moves when something drawn changed outside `observers`.
    pub generation: u64,
    seen: u64,
    pub now: f64,
}

impl Default for State {
    fn default() -> Self {
        let (skills_tx, skills_rx) = mpsc::channel();
        State {
            profiles: profiles::builtins(),
            registered: false,
            detections: BTreeMap::new(),
            detect_started: false,
            prober: None,
            detect_rx: None,
            observers: BTreeMap::new(),
            ended_at: BTreeMap::new(),
            keys: BTreeMap::new(),
            wiring: BTreeMap::new(),
            missing: BTreeMap::new(),
            dismissed: BTreeSet::new(),
            offer: None,
            skills_tx,
            skills_rx,
            child_probe: None,
            probing: None,
            quiet_after: status::QUIET_AFTER,
            registry: AgentSessions::new(),
            swept: false,
            menu_open: false,
            menu_anchor: sidebar::NEW,
            row_menu: None,
            collapsed: None,
            pending_drafts: Vec::new(),
            toast_seq: 0,
            generation: 0,
            seen: 0,
            now: 0.0,
        }
    }
}

impl State {
    pub fn profile(&self, id: &str) -> Option<&AgentProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }
}

/// Tests and headless runs never run a harness or count processes.
fn inline() -> bool {
    cfg!(test) || rune::is_headless()
}

/// Registers the agent profiles (with `settings.toml`'s changes) into WB-042's registry, once.
pub fn ensure_registered(s: &mut AppState) {
    if s.agents.registered {
        return;
    }
    s.agents.registered = true;
    let (list, skipped) = profiles::with_settings(&s.store.settings.extra);
    for e in skipped {
        log::warn!("settings.toml: {e}");
    }
    s.agents.profiles = list;
    register(s);
}

fn register(s: &mut AppState) {
    for p in &s.agents.profiles {
        if p.is_agent() {
            s.terminal.profiles.register(p.terminal_profile());
        }
    }
}

/// A new session of profile `id`, through WB-042 (which calls [`start`]).
pub fn launch(s: &mut AppState, id: &str) {
    ensure_registered(s);
    s.agents.menu_open = false;
    terminal::new_session(s, ProfileId::new(id));
    s.agents.generation += 1;
}

/// Starts detection (once per run unless `force`).
pub fn detect_start(s: &mut AppState, force: bool) {
    ensure_registered(s);
    if s.agents.detect_started && !force {
        return;
    }
    let prober = match (&s.agents.prober, inline()) {
        (Some(p), _) => p.clone(),
        (None, false) => detect::real(),
        (None, true) => return,
    };
    s.agents.detect_started = true;
    let todo: Vec<(String, String)> = s
        .agents
        .profiles
        .iter()
        .filter(|p| p.needs_binary())
        .map(|p| (p.id.clone(), p.binary.clone()))
        .collect();
    for (id, _) in &todo {
        s.agents.detections.insert(id.clone(), Detection::Checking);
    }
    s.agents.generation += 1;
    if inline() {
        for (id, bin) in todo {
            let d = prober.probe(&bin);
            s.agents.detections.insert(id, d);
        }
        return;
    }
    let (tx, rx) = mpsc::channel();
    let wake = crate::services::wake(&s.services);
    let spawned = std::thread::Builder::new()
        .name("chwb-agent-detect".into())
        .spawn(move || {
            for (id, bin) in todo {
                if tx.send((id, prober.probe(&bin))).is_err() {
                    return;
                }
                wake();
            }
        });
    match spawned {
        Ok(_) => s.agents.detect_rx = Some(rx),
        Err(e) => log::warn!("agents: can't start detection: {e}"),
    }
}

fn land_detections(s: &mut AppState) -> bool {
    let Some(rx) = &s.agents.detect_rx else {
        return false;
    };
    let mut changed = false;
    while let Ok((id, d)) = rx.try_recv() {
        s.agents.detections.insert(id, d);
        changed = true;
    }
    changed
}

/// The shim next to the app binary (`target/<profile>/` in dev, `Contents/MacOS/` packaged).
pub fn shim_path() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let here = dir.join(status::SHIM);
    if here.exists() {
        return here;
    }
    // Test binaries live in `deps/`, one below the shim.
    match dir.parent() {
        Some(up) if up.join(status::SHIM).exists() => up.join(status::SHIM),
        _ => here,
    }
}

fn label(s: &AppState, id: SessionId) -> String {
    s.terminal
        .session(id)
        .map(|t| sidebar::row_title(s, t))
        .unwrap_or_default()
}

/// WB-042's `dock::start` hook: starts session `id` with its wiring. Returns false to let WB-042
/// start it (`dry_spawn` replays: scenes and tests, which never spawn a harness).
pub fn start(s: &mut AppState, id: SessionId) -> bool {
    ensure_registered(s);
    let Some(t) = s.terminal.session(id) else {
        return false;
    };
    let Some(tp) = t.profile(&s.terminal.profiles).cloned() else {
        return false;
    };
    let cwd = t.cwd.clone();
    let p = profiles::for_terminal(&tp, &s.agents.profiles);
    end_session(s, id);
    s.agents.missing.remove(&id);
    if p.is_agent()
        && p.needs_binary()
        && s.agents.detections.get(&p.id) == Some(&Detection::Missing)
    {
        mark_missing(s, id, &p);
        return true;
    }
    if p.is_agent() {
        skills::maybe_offer(s, id, &p, &cwd);
    }
    s.agents.generation += 1;
    if s.terminal.dry_spawn {
        return false;
    }
    if !cwd.is_dir() {
        // WB-042 shows "folder not found" with Retry in $HOME.
        return false;
    }
    let shell = wb_term::shell_env::login_shell();
    let key = id.key();
    let bsid = wb_bridge::SessionId(key.clone());
    let token = s.bridge.sessions.mint(bsid.clone());
    let title = label(s, id);
    s.bridge.sessions.set_label(&bsid, title);
    let socket = s
        .bridge
        .socket
        .clone()
        .or_else(crate::features::bridge::State::socket_path);
    let context = s
        .bridge
        .context_file_on(&cwd)
        .then(|| wb_bridge::context_file::path(&cwd));
    let shim = shim_path();
    let w = mcp_config::Wiring {
        session: &key,
        token: token.expose(),
        socket: socket.as_deref(),
        shim: &shim,
        context_file: context.as_deref(),
    };
    let at = mcp_config::Place {
        shell: &shell,
        cwd: &cwd,
    };
    let made = mcp_config::create_dir(&mcp_config::sessions_root(), &key)
        .and_then(|dir| mcp_config::launch_spec(&p, &w, &at, &dir).map(|spec| (dir, spec)));
    let (dir, spec, error) = match made {
        Ok((dir, spec)) => (Some(dir), spec, None),
        Err(e) => {
            // The session still starts, with its ids and no bridge.
            let spec = terminal::profiles::spawn_spec(&tp, &shell, &cwd, &env::ids(&p, &key));
            (None, spec, Some(e.to_string()))
        }
    };
    let bridge_ok = matches!(
        s.bridge.status,
        crate::features::bridge::Status::Listening(_) | crate::features::bridge::Status::Starting
    );
    let size = s.terminal.view().map_or(TermSize::default(), |v| v.size);
    let cfg = BackendConfig {
        scrollback: s.terminal.scrollback,
        ..BackendConfig::default()
    };
    let result = TermView::spawn(spec, size, cfg, s.services.waker());
    let pid = result.as_ref().ok().and_then(TermView::pid);
    if let Some(t) = s.terminal.session_mut(id) {
        match result {
            Ok(v) => {
                t.view = Some(v);
                t.state = SessionState::Starting;
                t.started_at = SystemTime::now();
            }
            Err(e) => {
                t.view = None;
                t.state = SessionState::SpawnFailed(format!("{}: {e}", shell.display()));
            }
        }
        t.activity = false;
        t.bell = false;
    }
    s.agents.wiring.insert(
        id,
        Wiring {
            dir,
            bridge_ok,
            error,
        },
    );
    s.agents.registry.upsert(AgentSessionInfo {
        session: id.0,
        profile: p.id.clone(),
        actor: p.actor.clone().unwrap_or_default(),
        project: cwd,
        pid,
        started: SystemTime::now(),
        ended: None,
    });
    true
}

fn mark_missing(s: &mut AppState, id: SessionId, p: &AgentProfile) {
    s.agents.missing.insert(id, p.id.clone());
    if let Some(t) = s.terminal.session_mut(id) {
        t.view = None;
        t.state = SessionState::SpawnFailed(format!("{} is not installed", p.binary));
    }
    s.agents.generation += 1;
}

/// Lets go of a session's wiring: revokes its token, removes its directory, stamps it ended.
fn end_session(s: &mut AppState, id: SessionId) {
    let Some(w) = s.agents.wiring.remove(&id) else {
        return;
    };
    let bsid = wb_bridge::SessionId(id.key());
    s.bridge.sessions.revoke(&bsid);
    s.bridge.hook_activity.remove(&bsid);
    if let Some(dir) = &w.dir
        && let Err(e) = mcp_config::remove_dir(dir)
    {
        log::warn!("agents: can't remove {}: {e}", dir.display());
    }
    s.agents.registry.end(id.0, SystemTime::now());
}

/// WB-042's input hook: a key went into the active session.
pub fn keystroke(s: &mut AppState) {
    if let Some(id) = s.terminal.active {
        *s.agents.keys.entry(id).or_default() += 1;
        let bsid = wb_bridge::SessionId(id.key());
        if let Some(act) = s.bridge.hook_activity.get_mut(&bsid) {
            act.waiting_from_hook = None;
        }
    }
}

/// What a poll reads off a session's view.
fn sample(
    v: &TermView,
    keys: u64,
    exited: Option<Option<i32>>,
    hook_wait: Option<crate::features::bridge::HookWait>,
    hook_seq: u64,
) -> Sample {
    let snap = &v.snap;
    Sample {
        rows_sig: status::rows_sig(snap.rows.iter().map(|r| r.version)),
        bells: v.bells,
        keys,
        cursor_visible: snap.cursor.visible,
        row_text: snap
            .rows
            .get(snap.cursor.row as usize)
            .map(|r| r.text())
            .unwrap_or_default(),
        exited: exited.or_else(|| v.exit.as_ref().map(|e| Some(e.exit_code() as i32))),
        hook_wait,
        hook_seq,
    }
}

/// Counts `pid`'s children for session `id`: inline headless and in tests, else on a thread.
fn probe_children(s: &mut AppState, id: SessionId, pid: u32, now: f64) {
    if s.agents.probing.is_some() {
        return;
    }
    let probe: ChildProbe = s
        .agents
        .child_probe
        .clone()
        .unwrap_or_else(|| Arc::new(status::busy_children));
    if inline() {
        let busy = probe(pid).unwrap_or(true);
        if let Some(o) = s.agents.observers.get_mut(&id) {
            o.set_children(now, busy);
        }
        return;
    }
    let (tx, rx) = mpsc::channel();
    let wake = crate::services::wake(&s.services);
    let spawned = std::thread::Builder::new()
        .name("chwb-agent-children".into())
        .spawn(move || {
            let _ = tx.send((id, now, probe(pid)));
            wake();
        });
    if spawned.is_ok() {
        s.agents.probing = Some(rx);
    }
}

fn land_probe(s: &mut AppState) {
    let Some(rx) = &s.agents.probing else {
        return;
    };
    match rx.try_recv() {
        Ok((id, at, busy)) => {
            s.agents.probing = None;
            if let Some(o) = s.agents.observers.get_mut(&id) {
                o.set_children(at, busy.unwrap_or(true));
            }
        }
        Err(mpsc::TryRecvError::Disconnected) => s.agents.probing = None,
        Err(mpsc::TryRecvError::Empty) => {}
    }
}

/// Removes session directories no live app owns (once, at the first poll of a window).
fn sweep_once(s: &mut AppState) {
    if s.agents.swept || inline() {
        return;
    }
    s.agents.swept = true;
    let live: BTreeSet<String> = s.agents.wiring.keys().map(SessionId::key).collect();
    let gone = mcp_config::sweep(
        &mcp_config::sessions_root(),
        |n| live.contains(n),
        status::running,
    );
    if !gone.is_empty() {
        log::info!("agents: swept {} stale session directories", gone.len());
    }
}

/// The `FEATURE` poll: registration, detection and install results, session ends, statuses.
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.agents.now = now;
    ensure_registered(s);
    sweep_once(s);
    let mut changed = land_detections(s);
    changed |= skills::poll(s);
    changed |= send::drain_pending_drafts(s, now, tx);
    land_probe(s);
    // Sessions that ended or closed let go of their wiring.
    let ended: Vec<SessionId> = s
        .agents
        .wiring
        .keys()
        .copied()
        .filter(|id| {
            s.terminal.session(*id).is_none_or(|t| {
                matches!(
                    t.state,
                    SessionState::Exited { .. } | SessionState::SpawnFailed(_)
                ) || t.view.as_ref().is_some_and(|v| v.exit.is_some())
            })
        })
        .collect();
    for id in ended {
        end_session(s, id);
    }
    let live: BTreeSet<SessionId> = s.terminal.sessions.iter().map(|t| t.id).collect();
    let before = s.agents.observers.len() + s.agents.missing.len();
    s.agents.observers.retain(|id, _| live.contains(id));
    s.agents.ended_at.retain(|id, _| live.contains(id));
    s.agents.keys.retain(|id, _| live.contains(id));
    s.agents.missing.retain(|id, _| live.contains(id));
    s.agents.dismissed.retain(|id| live.contains(id));
    if s.agents
        .offer
        .as_ref()
        .is_some_and(|o| !live.contains(&o.session))
    {
        s.agents.offer = None;
        changed = true;
    }
    changed |= before != s.agents.observers.len() + s.agents.missing.len();
    let mut any_running = false;
    let agents: Vec<(SessionId, Option<regex::Regex>, bool)> = s
        .terminal
        .sessions
        .iter()
        .filter(|t| t.view.is_some() && t.is_agent(&s.terminal.profiles))
        .map(|t| {
            let p = t
                .profile(&s.terminal.profiles)
                .map(|tp| profiles::for_terminal(tp, &s.agents.profiles));
            let needs = p.as_ref().is_some_and(AgentProfile::needs_binary);
            (t.id, p.and_then(|p| p.waiting_hint), needs)
        })
        .collect();
    for (id, hint, needs_binary) in agents {
        let keys = s.agents.keys.get(&id).copied().unwrap_or(0);
        let Some(t) = s.terminal.session(id) else {
            continue;
        };
        let exited = match t.state {
            SessionState::Exited { code, .. } => Some(code),
            _ => None,
        };
        let started_wall = t.started_at;
        let Some(v) = &t.view else {
            continue;
        };
        let (hook_wait, hook_seq) = s
            .bridge
            .hook_activity
            .get(&wb_bridge::SessionId(id.key()))
            .map_or((None, 0), |a| (a.waiting_from_hook, a.seq));
        let sm = sample(v, keys, exited, hook_wait, hook_seq);
        let pid = v.pid();
        let quiet = s.agents.quiet_after;
        let o = s
            .agents
            .observers
            .entry(id)
            .or_insert_with(|| Observer::new(now));
        o.observe(now, &sm);
        let wants = pid.is_some() && o.wants_children(now, &sm, quiet);
        if let Some(pid) = pid.filter(|_| wants) {
            probe_children(s, id, pid, now);
        }
        let Some(o) = s.agents.observers.get_mut(&id) else {
            continue;
        };
        let st = status::status(&o.inputs(now, &sm, hint.as_ref(), quiet));
        if st != o.status {
            o.status = st;
            changed = true;
        }
        match st {
            AgentStatus::Exited { code } => {
                if let std::collections::btree_map::Entry::Vacant(e) = s.agents.ended_at.entry(id) {
                    e.insert(now);
                    changed = true;
                }
                // `exec` of a harness that isn't there: the login shell's 127, at once.
                let quick = started_wall
                    .elapsed()
                    .is_ok_and(|d| d < Duration::from_secs(10));
                if code == Some(127) && needs_binary && quick && !s.agents.missing.contains_key(&id)
                {
                    let prof = s
                        .terminal
                        .session(id)
                        .map(|t| t.profile.as_str().to_owned());
                    if let Some(p) = prof.and_then(|p| s.agents.profile(&p).cloned()) {
                        s.agents.detections.insert(p.id.clone(), Detection::Missing);
                        mark_missing(s, id, &p);
                    }
                }
            }
            _ => any_running = true,
        }
    }
    if any_running {
        tx.wake_after(Duration::from_secs(1));
    }
    if s.agents.generation != s.agents.seen {
        s.agents.seen = s.agents.generation;
        changed = true;
    }
    changed
}
