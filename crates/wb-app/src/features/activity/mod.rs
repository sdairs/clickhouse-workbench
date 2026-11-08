//! `activity`: the activity timeline (WB-046, 02-ux "Activity"). One [`wb_core::activity::ActivityStore`]
//! in `State::store`, filled from four sources ([`fetch`]) and read by three views:
//!
//! - the Activity tab (`TabSpec { kind: "activity", singleton }`, [`timeline::view`]);
//! - the Service page's Activity tab ([`PAGE_TAB`], the same timeline for one target);
//! - the Fleet's "Recent activity" strip ([`fleet_strip::view`]).
//!
//! Polling ([`fetch`]): the command log whenever its generation moves; the chctl journal every
//! 10 s (CHG-02: normally absent, so its chip says "not available"); each org's Cloud activity
//! every 60 s while the window shows and at once when the tab opens; each running ClickHouse
//! target's DDL every 15 s over `HttpDirect` only (never the Query API, never an idle service).
//! Failures are source chips with a backoff, never toasts, and a Cloud exit 4 never starts the
//! auth flow: the org waits until the credentials change.
//!
//! Keys: `activity/view`, `activity/list`, `activity/day/<yyyy-mm-dd>`, `activity/row/<event>`,
//! `activity/filter/actor/<a>`, `activity/filter/session/<id>`, `activity/filter/target`,
//! `activity/filter/kind/<k>`, `activity/filter/failed`, `activity/search`, `activity/sources`,
//! `activity/source/<name>`, `activity/inspector`, `activity/inspector/open-query`,
//! `activity/inspector/copy-sql`, `activity/inspector/refresh`, `activity/empty`,
//! `activity/empty/load-30`, `activity/refresh`; the Fleet strip keeps WB-023's
//! `fleet/activity/<i>`.

pub mod fetch;
pub mod filters;
pub mod fleet_strip;
pub mod inspector;
pub mod scenes;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_fu17;
pub mod timeline;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, SystemTime};

use rune::{Cx, El, TextEdit, Tx};
use serde_json::Value;
use wb_core::activity::{
    ActivityFilter, ActivityStore, Context, EventId, Poller, SECOND, Ts, ts_of,
};
use wb_core::{TargetId, Visibility};

use crate::action::Action;
use crate::feature::{CloseVerdict, Feature, Selection, TabSpec, TabTitle, ViewCtx};
use crate::features::cloud_auth::status::Call;
use crate::features::cloud_services::page::ServicePageTab;
use crate::shell::TabId;
use crate::state::AppState;

/// The tab kind, the feature's id and key prefix.
pub const KIND: &str = "activity";
/// The days "Load 30 days" widens the first load to.
pub const WIDE_DAYS: u32 = 30;

pub static FEATURE: Feature = Feature {
    id: KIND,
    tabs: &[TabSpec {
        kind: KIND,
        singleton: true,
        title,
        view: tab_view,
        save: |_, _| Some(Value::Null),
        restore: |_, _, _| true,
        close: |_, _| CloseVerdict::Close,
    }],
    inspector: Some(inspector::inspect),
    poll: Some(poll),
    ..Feature::NONE
};

/// The Service page's Activity tab (WB-017's `PAGE_TABS`).
pub static PAGE_TAB: ServicePageTab = ServicePageTab {
    id: KIND,
    title: "Activity",
    applies: |t| matches!(t, TargetId::CloudService { .. }),
    view: page_view,
    polls: false,
};

pub static OPEN: Action = Action {
    id: "activity.open",
    title: "Open Activity",
    section: "View",
    keywords: &[
        "timeline",
        "what changed",
        "who did it",
        "agent",
        "ddl",
        "audit",
        "history of changes",
    ],
    run: |s, tx| {
        open(s);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

/// A Cloud read in flight.
pub struct CloudCall {
    pub org: String,
    pub since: Ts,
    pub call: Call,
}

/// What DDL workers hand back.
pub struct DdlMsg {
    pub target: TargetId,
    pub result: Result<Vec<wb_core::activity::QueryLogRow>, (String, String)>,
    /// The route said no direct connection: nothing was sent.
    pub skipped: Option<String>,
}

/// `AppState::activity`.
pub struct State {
    pub store: ActivityStore,
    pub poller: Poller,
    pub filter: ActivityFilter,
    pub search: TextEdit,
    pub selected: Option<EventId>,
    /// Local time's offset east of UTC (seconds); day headers and times use it. Tests and scenes
    /// keep 0 (UTC); a window sets the machine's at start.
    pub offset_secs: i32,
    /// A fixed wall clock (scenes, tests); `None` reads the system clock.
    pub clock: Option<SystemTime>,
    /// The journal file; `None` until a window resolves `~/.clickhouse/journal/journal.jsonl`.
    pub journal_path: Option<PathBuf>,
    pub journal_offset: u64,
    /// Cloud and DDL reads stop (scenes prime them instead).
    pub paused: bool,
    /// A timeline view (the tab or a Service page's Activity tab) has shown this session: Cloud
    /// and DDL reads run from then on. Before, only the command log and the journal are read, so
    /// a session that never looks at activity sends no extra Cloud calls or queries.
    pub warm: bool,
    pub cloud_calls: Vec<CloudCall>,
    /// The inspector's "Refresh record" in flight: `(event, call)`.
    pub refresh_call: Option<(EventId, String, Call)>,
    /// Where DDL reads run; `None` uses the Services runtime.
    pub exec: Option<tokio::runtime::Handle>,
    pub tx: Sender<DdlMsg>,
    rx: Receiver<DdlMsg>,
    /// Statements the SQL editor sent over `HttpDirect` (rule 3), beyond what history holds.
    pub app_query_ids: HashSet<String>,
    /// This machine, for rule 7.
    pub host_name: Option<String>,
    pub os_user: Option<String>,
    /// The target picker is open.
    pub target_open: bool,
    /// What the timeline lists, derived in `poll`.
    pub days: Vec<timeline::Day>,
    derived: Option<(u64, ActivityFilter, i32, String)>,
    /// What context sync last saw: sessions, history, inventory generations.
    seen: (u64, u64, u64),
    /// The command log's generation and the running jobs' count `land_commands` last saw.
    seen_log: Option<(u64, Vec<u64>)>,
    /// The Fleet strip's lines as last shown.
    pub strip: Vec<String>,
    seen_auth: Option<crate::features::cloud_auth::state::Check>,
    /// Bumped when a filter changes (the virtual list's version).
    pub version: u64,
    pub now: f64,
}

impl Default for State {
    fn default() -> Self {
        let (tx, rx) = channel();
        State {
            store: ActivityStore::default(),
            poller: Poller::default(),
            filter: ActivityFilter::default(),
            search: TextEdit::new(""),
            selected: None,
            offset_secs: 0,
            clock: None,
            journal_path: None,
            journal_offset: 0,
            paused: false,
            warm: false,
            cloud_calls: Vec::new(),
            refresh_call: None,
            exec: None,
            tx,
            rx,
            app_query_ids: HashSet::new(),
            host_name: None,
            os_user: None,
            target_open: false,
            days: Vec::new(),
            derived: None,
            seen: (u64::MAX, u64::MAX, u64::MAX),
            seen_log: None,
            strip: Vec::new(),
            seen_auth: None,
            version: 0,
            now: 0.0,
        }
    }
}

/// The wall clock as a [`Ts`].
pub fn now_ts(s: &AppState) -> Ts {
    ts_of(s.activity.clock.unwrap_or_else(SystemTime::now))
}

/// `/`-free key parts. Event ids are built from `TargetId::key()` (already `/`-free) and ids, so
/// this only guards against a stray `/`.
pub fn key_part(s: &str) -> String {
    s.replace('/', "%2F")
}

/// The target's display name, else its key.
pub fn target_name(s: &AppState, t: &TargetId) -> String {
    s.inventory.store.get(t).map_or_else(
        || wb_core::activity::dedup::target_name(t, s.activity.store.context()),
        |x| x.display_name.clone(),
    )
}

/// An agent's name as the sidebar shows it ("Claude Code"), from its profile id; the id when
/// no profile has it.
pub fn agent_name(s: &AppState, profile: &str) -> String {
    let find = |list: &[crate::features::agents::profiles::AgentProfile]| {
        list.iter()
            .find(|p| p.id == profile)
            .map(|p| p.name.clone())
    };
    find(&s.agents.profiles)
        .or_else(|| find(&crate::features::agents::profiles::builtins()))
        .unwrap_or_else(|| profile.to_owned())
}

/// A dock session as the sidebar's row names it (FU-17): "Claude Code · acme".
pub fn session_text(s: &AppState, info: &wb_core::agents::AgentSessionInfo) -> String {
    let name = agent_name(s, &info.profile);
    match info.project.file_name() {
        Some(base) => format!("{name} · {}", base.to_string_lossy()),
        None => name,
    }
}

/// Opens (or re-activates) the Activity tab; Cloud activity is read at once.
pub fn open(s: &mut AppState) -> TabId {
    let id = s.shell.tabs.open(KIND);
    s.activity.warm = true;
    s.activity.poller.cloud_now();
    s.shell.sync();
    id
}

/// Selects event `id` (the inspector follows).
pub fn select(s: &mut AppState, id: Option<EventId>) {
    s.activity.selected = id.clone();
    s.shell.selection = match id {
        Some(id) => Selection::Item { feature: KIND, id },
        None => Selection::None,
    };
}

/// "Load 30 days": every source is read again from 30 days back.
pub fn load_wide(s: &mut AppState) {
    s.activity.poller.reset(WIDE_DAYS);
    s.activity.journal_offset = 0;
    s.activity.poller.cloud_now();
}

/// "Include failed": the DDL read asks for failed statements too, from the start again.
pub fn set_include_failed(s: &mut AppState, on: bool) {
    if s.activity.filter.include_failed == on {
        return;
    }
    s.activity.filter.include_failed = on;
    if on {
        s.activity.poller.reset_ddl();
    }
    s.activity.version += 1;
}

/// ⟳: every source due now.
pub fn refresh(s: &mut AppState) {
    s.activity.poller.cloud_now();
    s.activity.poller.journal.next = None;
    for slot in s.activity.poller.ddl.values_mut() {
        if !slot.busy {
            slot.next = None;
        }
    }
}

fn title(_s: &AppState, _id: TabId) -> TabTitle {
    TabTitle::new("Activity")
}

fn tab_view(s: &AppState, _id: TabId, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    timeline::view(s, None, vcx)
}

fn page_view(s: &AppState, tab: TabId, vcx: &mut ViewCtx<'_>) -> El {
    match s.cloud_services.pages.get(&tab) {
        Some(p) => view_for(s, Some(&p.target), vcx),
        None => rune::text("This tab has no service").font(vcx.th.kit.ty.ui),
    }
}

/// The timeline for one target (the Service page), or every target.
pub fn view_for(s: &AppState, target: Option<&TargetId>, vcx: &mut ViewCtx<'_>) -> El {
    timeline::view(s, target, vcx)
}

/// The local offset for "now" (seconds east of UTC), from the C library's time zone.
#[cfg(unix)]
pub fn local_offset_secs() -> i32 {
    let now = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let t = libc::time_t::try_from(now).unwrap_or(0);
    // SAFETY: `localtime_r` writes only into `tm`, which we own; `t` is a valid time_t.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if ok {
        i32::try_from(tm.tm_gmtoff).unwrap_or(0)
    } else {
        0
    }
}

#[cfg(not(unix))]
pub fn local_offset_secs() -> i32 {
    0
}

/// The `FEATURE` poll: keep attribution's context current, land what workers sent, start what
/// is due, re-derive the list, schedule the next wake.
fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.activity.now = now;
    let ts = now_ts(s);
    let rev = s.activity.store.revision();
    fetch::sync_context(s);
    fetch::land_commands(s, ts);
    fetch::land_cloud(s, ts);
    fetch::land_ddl(s, ts);
    fetch::land_refresh(s);
    fetch::auth_watch(s);
    if s.inventory.scheduler.visibility() != Visibility::Hidden {
        fetch::journal(s, ts);
        if !s.activity.warm && timeline_showing(s) {
            s.activity.warm = true;
            s.activity.poller.cloud_now();
        }
        if s.activity.warm && !s.activity.paused {
            fetch::cloud(s, ts);
            fetch::ddl(s, ts);
        }
    }
    let days = timeline::derive(s);
    if !s.activity.cloud_calls.is_empty() || s.activity.refresh_call.is_some() {
        tx.wake_after(Duration::from_millis(50));
    } else if let Some(next) = s.activity.poller.next_due() {
        let wait = (next - ts).max(0) as f64 / SECOND as f64;
        tx.wake_after(Duration::from_secs_f64(wait.min(300.0)));
    }
    // Only what a view shows counts (WB-052): the store is read by the timelines, the Fleet's
    // strip and the inspector on an activity selection.
    let moved = s.activity.store.revision() != rev;
    let reads = timeline_showing(s)
        || matches!(&s.shell.selection, Selection::Item { feature, .. } if *feature == KIND);
    days || (moved && reads) || (moved && fleet_strip::moved(s))
}

/// Whether a timeline shows now: the Activity tab, or a Service page on its Activity tab.
pub fn timeline_showing(s: &AppState) -> bool {
    let Some(id) = s.shell.tabs.active() else {
        return false;
    };
    match s.shell.tabs.get(id).map(|t| t.kind) {
        Some(KIND) => true,
        Some(crate::features::cloud_services::page::KIND) => s
            .cloud_services
            .pages
            .get(&id)
            .is_some_and(|p| p.tab == KIND),
        _ => false,
    }
}

/// What the Activity feature knows for attribution, built from the app's state.
pub fn context(s: &AppState) -> Context {
    let names = crate::features::fleet::activity::cloud_names(s);
    let mut ids = s.activity.app_query_ids.clone();
    ids.extend(
        s.history
            .entries
            .iter()
            .filter(|e| e.route == wb_core::history::Route::Http)
            .filter_map(|e| e.query_id.clone()),
    );
    Context {
        sessions: s.agents.registry.list(),
        app_query_ids: ids,
        host_name: s.activity.host_name.clone(),
        os_user: s.activity.os_user.clone(),
        names,
    }
}
