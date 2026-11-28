//! The Query feature's state (WB-025): one [`QueryTab`] per open query tab, the finished-run
//! log other features read, and the worker channel the run pipeline lands through.

use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use rune::TextEdit;
use rune_kit::ComboboxState;
use rune_kit::shell::PaneState;
use wb_core::{Status, Target, TargetId};
use wb_query::error::ResolveError;
use wb_query::session::Session;
use wb_query::split::StatementKind;
use wb_query::transport::{Resolved, Route};

use crate::shell::TabId;

/// Finished runs kept for other features' `poll`s.
pub const FINISHED_RING: usize = 256;
/// Buffers larger than this are not persisted (an untitled one is restored empty).
pub const PERSIST_LIMIT: usize = 1 << 20;
/// Files larger than this are refused on open.
pub const OPEN_LIMIT: u64 = 5 << 20;
/// The side pane's default width (points).
pub const SIDE_WIDTH: f32 = 280.0;

/// Resolves a target to a transport at run time: [`super::conn::wire`] installs WB-024-b's
/// `ConnectionResolver` here; tests install a `ScriptedTransport`. Runs on the worker (a cache
/// miss reads the keychain), never on the UI thread.
pub type Resolver = Arc<dyn Fn(&Target) -> Result<Resolved, ResolveError> + Send + Sync>;

/// A loaded or saved `.sql` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRef {
    pub path: PathBuf,
    /// The file's mtime when the tab last read or wrote it.
    pub mtime: SystemTime,
}

/// What a tab's run plan holds per statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedStatement {
    /// Absolute byte range in the buffer.
    pub range: Range<usize>,
    pub kind: StatementKind,
    /// The statement's own `FORMAT` clause on a row-returning statement: sent as `Format::Raw`.
    pub raw_format: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunMode {
    /// ⌘↩: the statement under the caret, or the selection's statements.
    Current,
    /// ⇧⌘↩: every statement in the buffer.
    All,
}

/// How one statement of a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    Ok,
    /// More rows existed than the cap kept.
    Capped,
    Error,
    Cancelled,
    /// The tab closed (or the worker went away) before it ended.
    Abandoned,
}

/// Where a result entry stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryState {
    Queued,
    Running,
    Done(RunOutcome),
}

/// A statement's result and the tab's results area are WB-026's.
pub use crate::features::results::{ResultEntry, ResultsState};

/// A run in flight on one tab.
pub struct RunState {
    pub id: u64,
    pub route: Route,
    /// Indexes into `results.entries`, in run order.
    pub entries: Vec<usize>,
    /// The worker task (aborted when the tab closes).
    pub task: Option<tokio::task::JoinHandle<()>>,
    pub target: TargetId,
    pub target_name: String,
    pub database: Option<String>,
    pub started: SystemTime,
}

/// The side pane's state, persisted with the tab.
#[derive(Clone, Debug)]
pub struct SideState {
    pub pane: PaneState,
    /// The selected `SIDE_PANES` id.
    pub selected: Option<String>,
}

impl Default for SideState {
    fn default() -> Self {
        SideState {
            pane: PaneState::new(SIDE_WIDTH).range(200.0, 480.0),
            selected: None,
        }
    }
}

impl SideState {
    /// UX v2 full-width default: side pane closed with no pane selected (`07-ux-v2.md`).
    pub fn closed() -> Self {
        let mut pane = PaneState::new(SIDE_WIDTH).range(200.0, 480.0);
        pane.set_open(false);
        SideState {
            pane,
            selected: None,
        }
    }
}

/// One query tab.
pub struct QueryTab {
    pub target: Option<TargetId>,
    pub database: Option<String>,
    pub edit: TextEdit,
    pub file: Option<FileRef>,
    /// [`text_hash`] of the file's text as last loaded or saved.
    pub saved_text_hash: u64,
    /// WB-024-b's session (`SET`/`USE` replay after code 372). The run's worker holds it while
    /// a run is in flight and hands it back with `Msg::Done`.
    pub session: Session,
    pub run: Option<RunState>,
    /// The failing token of the last error, in buffer bytes.
    pub error_mark: Option<Range<usize>>,
    pub results: ResultsState,
    /// `Query N` for untitled tabs.
    pub number: u32,
    /// The text as of the last edit, to shift ranges by the next edit's delta.
    pub prev_text: String,
    pub side: SideState,
    /// The route the last resolve gave (`Query API` for a Cloud target without a password).
    pub route: Option<Route>,
    /// "Nothing to run" in the status bar until this app time.
    pub flash_until: Option<f64>,
    /// WB-027: the status line's live handles and the run's cancel switch.
    pub status: super::status::TabStatus,
    /// UX v2: Cloud saved query id when backed by a Cloud saved query (also read from
    /// `s.history.saved.refs`).
    pub saved_id: Option<String>,
    /// UX v2: published Query API endpoint URL for a saved query tab when known directly.
    pub endpoint_url: Option<String>,
}

impl Default for QueryTab {
    fn default() -> Self {
        QueryTab {
            target: None,
            database: None,
            edit: TextEdit::new(""),
            file: None,
            saved_text_hash: text_hash(""),
            session: Session::new(),
            run: None,
            error_mark: None,
            results: ResultsState::default(),
            number: 0,
            prev_text: String::new(),
            side: SideState::default(),
            route: None,
            flash_until: None,
            status: super::status::TabStatus::default(),
            saved_id: None,
            endpoint_url: None,
        }
    }
}

impl QueryTab {
    /// Creates a new UX v2 full-width query tab with `side` closed (`07-ux-v2.md`: the editor
    /// takes the full width; schema browsing happens in the sidebar or search).
    pub fn new() -> Self {
        QueryTab {
            side: SideState::closed(),
            ..QueryTab::default()
        }
    }

    /// Unsaved: differs from its file, or an untitled buffer with text in it.
    pub fn dirty(&self) -> bool {
        match &self.file {
            Some(_) => text_hash(&self.edit.text) != self.saved_text_hash,
            None => !self.edit.text.is_empty(),
        }
    }

    /// The file name, else `Query N`.
    pub fn name(&self) -> String {
        match &self.file {
            Some(f) => f
                .path
                .file_name()
                .map_or_else(|| "Query".to_owned(), |n| n.to_string_lossy().into_owned()),
            None => format!("Query {}", self.number.max(1)),
        }
    }

    pub fn running(&self) -> bool {
        self.run.is_some()
    }

    /// Replaces the buffer (a file load, a restore): clears marks, results and history.
    pub fn set_text(&mut self, text: &str) {
        self.edit.replace_text(text);
        self.edit.set_caret(0);
        self.prev_text = text.to_owned();
        self.error_mark = None;
    }
}

/// The hash `saved_text_hash` holds.
pub fn text_hash(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// One statement that reached a terminal state, for history (WB-028), the schema browser
/// (WB-029) and the activity timeline (WB-046), which read entries newer than their last `seq`.
#[derive(Clone, Debug, PartialEq)]
pub struct FinishedRun {
    pub seq: u64,
    pub tab: TabId,
    pub target: TargetId,
    pub target_name: String,
    pub database: Option<String>,
    pub sql: Arc<str>,
    pub kind: StatementKind,
    pub route: Route,
    pub query_id: Option<String>,
    pub outcome: RunOutcome,
    /// `(code, name)` of a server error; code 0 for other failures.
    pub error: Option<(i32, Option<String>)>,
    pub result_rows: Option<u64>,
    pub read_rows: Option<u64>,
    pub read_bytes: Option<u64>,
    pub written_rows: Option<u64>,
    pub elapsed: Duration,
    pub file: Option<PathBuf>,
    pub started: SystemTime,
}

impl FinishedRun {
    #[allow(
        dead_code,
        reason = "read by WB-028's history and WB-029's schema refresh"
    )]
    pub fn ok(&self) -> bool {
        matches!(self.outcome, RunOutcome::Ok | RunOutcome::Capped)
    }
}

/// What a worker sends the UI thread.
#[derive(Debug)]
pub enum Msg {
    /// Statement `index` of run `run` was sent.
    Begin {
        tab: TabId,
        run: u64,
        index: usize,
        query_id: String,
    },
    Event {
        tab: TabId,
        run: u64,
        index: usize,
        ev: wb_query::transport::QueryEvent,
    },
    /// The worker resolved the run's target to this route.
    Routed { tab: TabId, run: u64, route: Route },
    /// The server had lost the tab's session: a new one replayed `replayed` statements.
    SessionRenewed {
        tab: TabId,
        replayed: usize,
        temporary_tables_lost: bool,
    },
    /// The run is over (every statement ended, or it stopped at a failure), with the tab's
    /// session back (`None` from a scene's replay, which never took it).
    Done {
        tab: TabId,
        run: u64,
        session: Option<Session>,
    },
    /// WB-027: progress source, final numbers and cancel outcomes.
    Status(super::status::StatusMsg),
    /// `SHOW DATABASES` answered for a target.
    Databases {
        target: TargetId,
        result: Result<Vec<String>, String>,
    },
}

/// The databases a target lists, fetched sessionless once per target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DbList {
    Loading,
    Ready(Vec<String>),
    Failed(String),
}

/// Why a tab cannot run, and the fix the Run button turns into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readiness {
    NoTarget,
    /// Not in the inventory (yet).
    Missing,
    Unsupported,
    NotReady(Status),
    Ready {
        route: Route,
        wakes: bool,
    },
}

/// A fix the Run button offers in place of Run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    StartServer,
    Wake,
    Refresh,
}

impl Fix {
    pub fn label(self) -> &'static str {
        match self {
            Fix::StartServer => "Start server",
            Fix::Wake => "Wake",
            Fix::Refresh => "Refresh",
        }
    }
}

/// The "Enable Query API" confirmation: re-run this tab's last failed statement once without
/// `--no-auto-enable`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnableApi {
    pub tab: TabId,
    pub target: TargetId,
    pub service: String,
}

/// Runs a fix (WB-013 / WB-019 / WB-048 install theirs); `None` explains where to do it.
pub type FixHook = fn(&mut crate::state::AppState, &TargetId, Fix, &mut rune::Tx);

/// `AppState::query`.
pub struct QueryFeatureState {
    pub tabs: HashMap<TabId, QueryTab>,
    pub finished: VecDeque<FinishedRun>,
    pub next_seq: u64,
    pub next_number: u32,
    pub next_run: u64,
    pub resolver: Resolver,
    /// The confirmed "Enable Query API" re-run's resolver (WB-024-c's `allow_auto_enable`).
    pub enable_resolver: Option<Resolver>,
    pub on_fix: Option<FixHook>,
    /// The target new tabs open on until the toolbar's picker (WB-012/WB-017) sets it.
    pub active_target: Option<TargetId>,
    /// Each target's last database.
    pub last_db: HashMap<TargetId, String>,
    pub databases: HashMap<TargetId, DbList>,
    pub target_combo: ComboboxState,
    pub db_open: bool,
    pub enable_api: Option<EnableApi>,
    /// "Overwrite changes made outside the workbench?" is open for this tab.
    pub overwrite: Option<TabId>,
    /// The last poll's app time.
    pub now: f64,
    pub tx: mpsc::Sender<Msg>,
    pub rx: mpsc::Receiver<Msg>,
    /// What [`super::conn::wire`] installed in `resolver` / `enable_resolver`.
    pub wiring: super::conn::Wiring,
}

impl Default for QueryFeatureState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        let wiring = super::conn::Wiring::default();
        QueryFeatureState {
            tabs: HashMap::new(),
            finished: VecDeque::new(),
            next_seq: 1,
            next_number: 1,
            next_run: 1,
            resolver: wiring.resolver.clone(),
            enable_resolver: None,
            on_fix: None,
            active_target: None,
            last_db: HashMap::new(),
            databases: HashMap::new(),
            target_combo: ComboboxState::default(),
            db_open: false,
            enable_api: None,
            overwrite: None,
            now: 0.0,
            tx,
            rx,
            wiring,
        }
    }
}

impl QueryFeatureState {
    /// The tab's state, created empty if missing (Rune accessors need a place to write).
    pub fn tab_mut(&mut self, id: TabId) -> &mut QueryTab {
        self.tabs.entry(id).or_default()
    }

    /// Appends to the finished-run log, dropping the oldest past [`FINISHED_RING`].
    pub fn push_finished(&mut self, mut run: FinishedRun) {
        run.seq = self.next_seq;
        self.next_seq += 1;
        if self.finished.len() == FINISHED_RING {
            self.finished.pop_front();
        }
        self.finished.push_back(run);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_tab_new_defaults_side_pane_closed() {
        let t = QueryTab::new();
        assert!(
            !t.side.pane.is_open(),
            "UX v2 new SQL tabs default full-width"
        );
        assert!(t.side.selected.is_none());
        assert!(t.saved_id.is_none());
        assert!(t.endpoint_url.is_none());
    }

    #[test]
    fn dirty_and_names() {
        let mut t = QueryTab {
            number: 3,
            ..QueryTab::default()
        };
        assert!(!t.dirty());
        assert_eq!(t.name(), "Query 3");
        t.edit.insert("SELECT 1");
        assert!(t.dirty());
        t.file = Some(FileRef {
            path: PathBuf::from("/fixture/report.sql"),
            mtime: SystemTime::UNIX_EPOCH,
        });
        t.saved_text_hash = text_hash("SELECT 1");
        assert!(!t.dirty());
        assert_eq!(t.name(), "report.sql");
    }

    #[test]
    fn finished_ring_keeps_the_last_256() {
        let mut s = QueryFeatureState::default();
        let run = FinishedRun {
            seq: 0,
            tab: TabId(1),
            target: TargetId::LocalClickHouse {
                project: PathBuf::from("/fixture/acme"),
                name: "default".into(),
            },
            target_name: "r".into(),
            database: None,
            sql: "SELECT 1".into(),
            kind: StatementKind::Select,
            route: Route::Http,
            query_id: None,
            outcome: RunOutcome::Ok,
            error: None,
            result_rows: None,
            read_rows: None,
            read_bytes: None,
            written_rows: None,
            elapsed: Duration::ZERO,
            file: None,
            started: SystemTime::UNIX_EPOCH,
        };
        for _ in 0..300 {
            s.push_finished(run.clone());
        }
        assert_eq!(s.finished.len(), FINISHED_RING);
        assert_eq!(s.finished.front().map(|r| r.seq), Some(45));
        assert_eq!(s.finished.back().map(|r| r.seq), Some(300));
        assert!(s.finished[0].ok());
    }
}
