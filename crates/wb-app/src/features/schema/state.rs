//! The schema feature's state: one [`TargetSchema`] per target it has shown, the filter, the
//! toggles, and the channels its workers land through.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::mpsc;
use std::time::Duration;

use rune::{Latest, TextEdit};
use rune_kit::TreeModel;
use wb_core::{TargetId, Visibility};
use wb_query::catalog::{
    CatalogSnapshot, ColumnInfo, DatabaseInfo, DbObjects, ObjectKind, SearchHit,
};

use super::tree::{BuildInput, LoadMark, Node};

/// Seconds between fingerprint checks while the pane shows.
pub const FINGERPRINT_EVERY: f64 = 30.0;
/// The server search waits this long after the last keystroke.
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
/// A build of more nodes than this runs off the UI thread.
pub const BIG_BUILD: usize = 5_000;
/// The tree's element key.
pub const TREE_KEY: &str = "schema/tree";

/// One catalog read.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Job {
    Databases,
    Objects(String),
    Columns(String, String),
    /// `SHOW CREATE` of an object (`kind` and `name`), or of the database (both `None`).
    Ddl {
        kind: Option<ObjectKind>,
        db: String,
        name: Option<String>,
    },
    Fingerprint,
}

/// What a job read.
#[derive(Debug)]
pub enum Payload {
    Databases(Vec<DatabaseInfo>),
    Objects(DbObjects),
    Columns(Vec<ColumnInfo>),
    Ddl(String),
    Fingerprint(u64, String),
}

/// A failed load: the line its placeholder shows and, for the inspector's Details, the full
/// exception or chctl's redacted stderr tail (FU-14).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadError {
    pub message: String,
    pub details: Option<String>,
}

impl LoadError {
    pub fn new(message: impl Into<String>, details: Option<String>) -> LoadError {
        let message = message.into();
        // Details that only repeat the message add nothing.
        let details = details.filter(|d| !d.trim().is_empty() && d.trim() != message.trim());
        LoadError { message, details }
    }
}

impl LoadError {
    /// What the Schema pane's failed row shows (FU-18 17): a short label such as "No access
    /// (497)" when the message starts with a ClickHouse error name, so it fits beside Details
    /// and Retry; the whole message is in the inspector.
    pub fn short_label(&self) -> String {
        let name = self
            .message
            .split_once(':')
            .map(|(n, _)| n.trim())
            .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_uppercase() || c == '_'));
        let Some(name) = name else {
            return self.message.clone();
        };
        let human = match name {
            "ACCESS_DENIED" | "NOT_ENOUGH_PRIVILEGES" => "No access".to_owned(),
            "UNKNOWN_DATABASE" => "No such database".to_owned(),
            "UNKNOWN_TABLE" => "No such table".to_owned(),
            "TIMEOUT_EXCEEDED" => "Timed out".to_owned(),
            "AUTHENTICATION_FAILED" | "REQUIRED_PASSWORD" => "Authentication failed".to_owned(),
            other => {
                let mut w = other.replace('_', " ").to_lowercase();
                if let Some(f) = w.get(..1) {
                    w = f.to_uppercase() + &w[1..];
                }
                w
            }
        };
        let code = [self.details.as_deref(), Some(self.message.as_str())]
            .into_iter()
            .flatten()
            .find_map(|t| {
                let rest = t.split_once("Code: ")?.1;
                let n: String = rest.chars().take_while(char::is_ascii_digit).collect();
                (!n.is_empty()).then_some(n)
            })
            .or_else(|| known_code(name).map(str::to_owned));
        match code {
            Some(c) => format!("{human} ({c})"),
            None => human,
        }
    }
}

/// ClickHouse's code for the error names the short label knows.
fn known_code(name: &str) -> Option<&'static str> {
    Some(match name {
        "ACCESS_DENIED" => "497",
        "UNKNOWN_DATABASE" => "81",
        "UNKNOWN_TABLE" => "60",
        "TIMEOUT_EXCEEDED" => "159",
        "AUTHENTICATION_FAILED" => "516",
        _ => return None,
    })
}

impl From<String> for LoadError {
    fn from(message: String) -> LoadError {
        LoadError::new(message, None)
    }
}

impl From<&str> for LoadError {
    fn from(message: &str) -> LoadError {
        LoadError::new(message, None)
    }
}

/// A worker's answer.
#[derive(Debug)]
pub struct Msg {
    pub target: TargetId,
    pub job: Job,
    pub result: Result<Payload, LoadError>,
}

/// The key DDL is cached under.
pub fn ddl_key(kind: Option<ObjectKind>, db: &str, name: Option<&str>) -> String {
    match (kind, name) {
        (Some(_), Some(n)) => super::tree::NodeId::Object(db.into(), n.into()).id(),
        _ => super::tree::NodeId::Database(db.into()).id(),
    }
}

/// One target's schema as loaded so far, and its tree.
pub struct TargetSchema {
    pub catalog: CatalogSnapshot,
    pub databases_failed: Option<LoadError>,
    pub db_marks: BTreeMap<String, LoadMark>,
    pub col_marks: BTreeMap<(String, String), LoadMark>,
    /// Server search hits under databases not loaded yet (partially loaded).
    pub partial: BTreeMap<String, Vec<SearchHit>>,
    /// `SHOW CREATE` text by node id (object or database).
    pub ddl: HashMap<String, Result<String, String>>,
    pub tree: TreeModel<Node>,
    /// The tree needs rebuilding from the catalog.
    pub dirty: bool,
    /// A build running off the UI thread, by generation.
    pub building: Option<u64>,
    pub generation: u64,
    pub queue: VecDeque<Job>,
    pub pending: HashSet<Job>,
    pub inflight: usize,
    pub fingerprint: Option<(u64, String)>,
    pub next_fingerprint: f64,
    /// The open ids from before the filter was applied (a filter shows its own open state).
    pub unfiltered_open: HashSet<String>,
}

impl Default for TargetSchema {
    fn default() -> Self {
        TargetSchema {
            catalog: CatalogSnapshot::default(),
            databases_failed: None,
            db_marks: BTreeMap::new(),
            col_marks: BTreeMap::new(),
            partial: BTreeMap::new(),
            ddl: HashMap::new(),
            tree: TreeModel::new().key(TREE_KEY),
            dirty: true,
            building: None,
            generation: 0,
            queue: VecDeque::new(),
            pending: HashSet::new(),
            inflight: 0,
            fingerprint: None,
            next_fingerprint: 0.0,
            unfiltered_open: HashSet::new(),
        }
    }
}

impl TargetSchema {
    /// Whether `db`'s objects are loaded (not just search hits).
    pub fn db_loaded(&self, db: &str) -> bool {
        self.catalog.objects(db).is_some()
    }

    /// Whether any load is queued or running.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn busy(&self) -> bool {
        self.inflight > 0 || !self.queue.is_empty()
    }

    /// What a build reads now, with the tree's open ids and selection.
    pub fn build_input(&self, show_system: bool) -> BuildInput {
        BuildInput {
            catalog: self.catalog.clone(),
            databases_failed: self.databases_failed.clone(),
            db_marks: self.db_marks.clone(),
            col_marks: self.col_marks.clone(),
            partial: self.partial.clone(),
            show_system,
            open: if self.tree.is_filtering() {
                self.unfiltered_open.clone()
            } else {
                super::tree::open_ids(&self.tree)
            },
            selected: self.tree.selected().next().map(str::to_owned),
            key: TREE_KEY.to_owned(),
        }
    }
}

/// A server search's answer: for which target and query, and the hits.
pub type SearchAnswer = (TargetId, String, Result<Vec<SearchHit>, String>);

/// `AppState::schema`.
pub struct SchemaState {
    pub targets: HashMap<TargetId, TargetSchema>,
    /// The target the tree shows: the active query tab's, else `host`'s.
    pub current: Option<TargetId>,
    /// Set by a page that embeds the tree (the Service page, WB-017) through `schema::follow`.
    pub host: Option<TargetId>,
    pub filter: TextEdit,
    /// The filter the tree last applied.
    pub applied_filter: String,
    pub search_columns: bool,
    pub show_system: bool,
    pub search: Latest<SearchAnswer>,
    /// The query the last landed or sent search was for.
    pub searched: Option<(TargetId, String, bool)>,
    /// A build that ran off the UI thread: `(target, generation, model)`.
    pub built: Latest<(TargetId, u64, TreeModel<Node>)>,
    /// `FinishedRun::seq` up to which the run log was read.
    pub seen_seq: u64,
    pub visibility: Option<Visibility>,
    pub now: f64,
    /// A test's runtime (a window uses the services').
    pub exec: Option<tokio::runtime::Handle>,
    pub tx: mpsc::Sender<Msg>,
    pub rx: mpsc::Receiver<Msg>,
    /// The model drawn when no target is current.
    pub empty: TreeModel<Node>,
    /// The waker was handed to the `Latest`s.
    pub waker_set: bool,
    /// The failed load's Details in the inspector are open.
    pub error_details_open: bool,
}

impl Default for SchemaState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        SchemaState {
            targets: HashMap::new(),
            current: None,
            host: None,
            filter: TextEdit::new(""),
            applied_filter: String::new(),
            search_columns: false,
            show_system: false,
            search: Latest::default().debounce(SEARCH_DEBOUNCE),
            searched: None,
            built: Latest::default(),
            seen_seq: 0,
            visibility: None,
            now: 0.0,
            exec: None,
            tx,
            rx,
            empty: TreeModel::new().key(TREE_KEY),
            waker_set: false,
            error_details_open: false,
        }
    }
}

impl SchemaState {
    pub fn target_mut(&mut self, t: &TargetId) -> &mut TargetSchema {
        self.targets.entry(t.clone()).or_default()
    }

    /// The current target's schema.
    pub fn cur(&self) -> Option<&TargetSchema> {
        self.targets.get(self.current.as_ref()?)
    }

    /// The model the tree draws.
    pub fn model(&self) -> &TreeModel<Node> {
        self.cur().map_or(&self.empty, |t| &t.tree)
    }

    pub fn model_mut(&mut self) -> &mut TreeModel<Node> {
        if let Some(c) = &self.current
            && let Some(t) = self.targets.get_mut(c)
        {
            return &mut t.tree;
        }
        &mut self.empty
    }

    /// The filter's trimmed text.
    pub fn query(&self) -> &str {
        self.filter.text.trim()
    }
}
