//! `compare`: two ClickHouse targets side by side (WB-039, 02-ux "Compare"). One Compare tab
//! (kind `"compare"`, a singleton) that opens on the pair picker: remembered pairs
//! (`wb_core::compare_pairs`, `compare-pairs.toml`) and a new pair from the header's target
//! `Combobox`es and database `Select`s. Running a pair reads both sides in parallel ([`load`],
//! read-only, tagged `compare`), compares them ([`compare::compare`] over [`normalize`]) and shows
//! Objects (summary + split diff), Version, Settings ([`settings_tab`]) and Row counts.
//!
//! Never writes to either side: every statement is a `SELECT` or `SHOW` with `readonly`, and an
//! idle Cloud side asks before the first query wakes it. [`open_pair`] is the entry point for
//! WB-036's pair edges and WB-044's `show_diff` with targets.
//!
//! Keys: `compare/view`, `compare/header`, `compare/left`, `compare/right`, `compare/left-db`,
//! `compare/right-db`, `compare/swap`, `compare/run`, `compare/generate`, `compare/send-to-agent`,
//! `compare/pairs`,
//! `compare/pair/<index>`, `compare/tab/{objects,version,settings,rows}`, `compare/side/{left,right}`
//! (`…/wake`, `…/error`), `compare/db-engine`, `compare/chip/<category>`, `compare/search`,
//! `compare/summary`, `compare/summary/row/<name>`, `compare/diff`, `compare/raw`,
//! `compare/diff-disabled`, `compare/version`, `compare/settings`, `compare/rows`, `compare/count`;
//! FU-10: `compare/{left,right}-db/box`, `compare/side/<side>/{retry,details-toggle,details}`,
//! `compare/diff-pane`, `compare/rows/<name>/count/<i>` (`…/remote/<i>`), and the inspector's
//! `inspector/compare` (`…/left`, `…/right`, `…/sql/<side>`).

#[allow(
    clippy::module_inception,
    reason = "WB-039 names the comparison's file `compare.rs`"
)]
pub mod compare;
pub mod inspector;
pub mod load;
pub mod normalize;
mod objects_view;
pub mod pages;
pub mod scenes;
pub mod settings_tab;
pub mod summary;
#[cfg(test)]
mod tests;
pub mod view;
#[cfg(test)]
mod view_tests;
mod worker;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::SystemTime;

use rune::{KeyEvent, TextEdit, Tx};
use rune_kit::diff::{DiffState, FileDiff};
use rune_kit::{ComboboxState, TableState};
use serde_json::{Value, json};
use wb_bridge::StagedItem;
use wb_core::compare_pairs::{ComparePair, ComparePairStore};
use wb_core::{Engine, Status, TargetId};

use crate::action::Action;
use crate::feature::{CloseVerdict, Feature, TabSpec, TabTitle};
use crate::features::connections::ErrorView;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::features::palette::{PaletteItem, PaletteProvider, ProviderQuery, fuzzy};
use crate::shell::TabId;
use crate::state::AppState;
use compare::{Category, Comparison};
use load::SideData;

/// The tab kind, the feature's id and key prefix.
pub const KIND: &str = "compare";

pub static FEATURE: Feature = Feature {
    id: KIND,
    tabs: &[TabSpec {
        kind: KIND,
        singleton: true,
        title,
        view: view::tab_view,
        save,
        restore,
        close,
    }],
    overlays: None,
    poll: Some(poll),
    on_key: Some(on_key),
    inspector: Some(inspector::inspector),
    ..Feature::NONE
};

pub static OPEN: Action = Action {
    id: "compare.open",
    title: "Compare targets",
    section: "Compare",
    keywords: &["diff", "schema", "drift", "environments", "pair"],
    run: |s, _| {
        open(s);
    },
    ..Action::BASE
};

/// ⌘K: "Compare <left> ⇄ <right>" for each remembered pair.
pub static PAIRS: PaletteProvider = PaletteProvider {
    id: "compare-pairs",
    prefix: None,
    title: "Compare pairs",
    query: ProviderQuery::Sync(pair_items),
    choose: choose_pair,
};

/// Left or right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub const BOTH: [Side; 2] = [Side::Left, Side::Right];

    pub fn i(self) -> usize {
        self as usize
    }

    pub fn id(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }
}

/// The header's choice, before it runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub left: Option<TargetId>,
    pub right: Option<TargetId>,
    pub left_db: String,
    /// `None`: the same name as the left.
    pub right_db: Option<String>,
}

impl Draft {
    pub fn right_db(&self) -> &str {
        self.right_db.as_deref().unwrap_or(&self.left_db)
    }

    pub fn of(p: &ComparePair) -> Draft {
        Draft {
            left: Some(p.left.clone()),
            right: Some(p.right.clone()),
            left_db: p.left_db.clone(),
            right_db: p.is_mapped().then(|| p.right_db.clone()),
        }
    }

    /// The pair it would run, when both targets are chosen.
    pub fn pair(&self, now: SystemTime) -> Option<ComparePair> {
        let mut p = ComparePair::new(self.left.clone()?, self.right.clone()?, &self.left_db, now);
        p.right_db = self.right_db().to_owned();
        Some(p)
    }
}

/// One side of a run.
#[derive(Clone, Debug, PartialEq)]
pub enum SideState {
    /// An idle Cloud service: the first query would wake it, so it asks first.
    NeedsWake,
    Loading {
        step: usize,
        what: &'static str,
    },
    Ready(Box<SideData>),
    Failed(ErrorView),
}

impl SideState {
    pub fn data(&self) -> Option<&SideData> {
        match self {
            SideState::Ready(d) => Some(d),
            _ => None,
        }
    }
}

/// A Cloud service's configured settings (`cloud service settings list`).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum CloudSettings {
    #[default]
    NotCloud,
    Loading,
    Ready(Vec<(String, String)>),
    Failed(String),
}

/// "Count exactly".
#[derive(Clone, Debug, Default)]
pub struct Counts {
    pub running: bool,
    pub stop: Arc<AtomicBool>,
    pub exact: [BTreeMap<String, Result<u64, String>>; 2],
}

/// A pair being (or having been) compared.
#[derive(Clone, Debug)]
pub struct Run {
    pub pair: ComparePair,
    pub run_id: u64,
    pub sides: [SideState; 2],
    pub cloud: [CloudSettings; 2],
    pub counts: Counts,
    pub comparison: Option<Comparison>,
}

/// The tab's pages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Objects,
    Version,
    Settings,
    Rows,
}

impl Page {
    pub const ALL: [Page; 4] = [Page::Objects, Page::Version, Page::Settings, Page::Rows];

    pub fn id(self) -> &'static str {
        match self {
            Page::Objects => "objects",
            Page::Version => "version",
            Page::Settings => "settings",
            Page::Rows => "rows",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Page::Objects => "Objects",
            Page::Version => "Version",
            Page::Settings => "Settings",
            Page::Rows => "Row counts",
        }
    }
}

/// What workers hand back.
pub enum Msg {
    Progress {
        run_id: u64,
        side: Side,
        step: usize,
        what: &'static str,
    },
    Side {
        run_id: u64,
        side: Side,
        result: Result<Box<SideData>, ErrorView>,
    },
    Cloud {
        run_id: u64,
        side: Side,
        result: Result<Vec<(String, String)>, String>,
    },
    Count {
        run_id: u64,
        side: Side,
        name: String,
        result: Result<u64, String>,
    },
    CountsDone {
        run_id: u64,
    },
}

/// `AppState::compare`.
pub struct State {
    pub tab: Option<TabId>,
    pub store: ComparePairStore,
    pub store_loaded: bool,
    pub draft: Draft,
    pub left_combo: ComboboxState,
    pub right_combo: ComboboxState,
    /// The database `Select` that is open.
    pub db_open: Option<Side>,
    /// The failed side whose error details are expanded.
    pub error_open: Option<Side>,
    pub run: Option<Run>,
    pub page: Page,
    /// Categories the summary hides (chips toggled off).
    pub hidden: BTreeSet<Category>,
    pub search: TextEdit,
    pub table: TableState,
    /// The summary's rows: indices into the comparison's objects, after chips and search.
    pub rows: Vec<usize>,
    pub selected: Option<String>,
    pub diff: DiffState,
    /// Annotation id → its text.
    pub notes: BTreeMap<String, String>,
    /// "Show raw DDL": normalization off.
    pub raw: bool,
    /// The diff pane's width at its last layout: split only while each side fits its longest line.
    pub diff_w: Option<f32>,
    /// WB-040's "Generate migration"; until it registers, the button explains.
    pub on_generate: Option<fn(&mut AppState)>,
    /// Where workers run; `None` uses the Services runtime.
    pub exec: Option<tokio::runtime::Handle>,
    pub tx: Sender<Msg>,
    rx: Receiver<Msg>,
    run_id: u64,
    /// The summary and diff need deriving again.
    pub dirty: bool,
    /// A row to scroll the diff to at the next `poll` (set without a `Tx`).
    pub scroll_to: Option<usize>,
}

impl Default for State {
    fn default() -> Self {
        let (tx, rx) = channel();
        State {
            tab: None,
            store: ComparePairStore::new(),
            store_loaded: false,
            draft: Draft {
                left_db: "default".into(),
                ..Draft::default()
            },
            left_combo: ComboboxState::default(),
            right_combo: ComboboxState::default(),
            db_open: None,
            error_open: None,
            run: None,
            page: Page::Objects,
            hidden: BTreeSet::new(),
            search: TextEdit::new(""),
            table: TableState::new().key("compare/summary"),
            rows: Vec::new(),
            selected: None,
            diff: DiffState::new(Vec::new()),
            notes: BTreeMap::new(),
            raw: false,
            diff_w: None,
            on_generate: Some(crate::features::migration::open_preview),
            exec: None,
            tx,
            rx,
            run_id: 0,
            dirty: true,
            scroll_to: None,
        }
    }
}

impl State {
    pub fn comparison(&self) -> Option<&Comparison> {
        self.run.as_ref().and_then(|r| r.comparison.as_ref())
    }
}

/// The target's display name, else its key.
pub fn target_name(s: &AppState, t: &TargetId) -> String {
    crate::features::lineage::target_name(s, t)
}

/// The one pair notation (FU-10), as the header reads: `<left> · <db> ⇄ <right> · <db>`.
pub fn pair_title(s: &AppState, p: &ComparePair) -> String {
    let (l, r) = (target_name(s, &p.left), target_name(s, &p.right));
    format!("{l} · {} ⇄ {r} · {}", p.left_db, p.right_db)
}

/// ClickHouse targets a side can pick (Postgres excluded).
pub fn clickhouse_targets(s: &AppState) -> Vec<&wb_core::Target> {
    let mut v: Vec<_> = s
        .inventory
        .store
        .iter()
        .filter(|t| t.kind == Engine::ClickHouse)
        // The active organization's Cloud services only (FU-21).
        .filter(|t| s.inventory.in_active_scope(t))
        .collect();
    v.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    v
}

/// Opens (or focuses) the Compare tab.
pub fn open(s: &mut AppState) -> TabId {
    // The next poll derives the page (and asks for a frame when called outside a handler).
    s.compare.dirty = true;
    if let Some(id) = s.compare.tab.filter(|id| s.shell.tabs.contains(*id)) {
        s.shell.tabs.activate(id);
        return id;
    }
    let id = s.shell.tabs.open(KIND);
    s.compare.tab = Some(id);
    s.shell.sync();
    id
}

/// Opens the tab on `left` ⇄ `right` (and `object`, once compared) and runs it.
pub fn open_pair(
    s: &mut AppState,
    left: TargetId,
    right: TargetId,
    left_db: &str,
    right_db: &str,
    object: Option<String>,
) -> TabId {
    let id = open(s);
    s.compare.draft = Draft {
        left: Some(left),
        right: Some(right),
        left_db: left_db.to_owned(),
        right_db: (left_db != right_db).then(|| right_db.to_owned()),
    };
    s.compare.page = Page::Objects;
    run_draft(s);
    s.compare.selected = object;
    id
}

/// Runs the header's pair: remembers it, then reads both sides.
pub fn run_draft(s: &mut AppState) {
    let Some(pair) = s.compare.draft.pair(SystemTime::now()) else {
        return;
    };
    remember(s, pair.clone());
    start(s, pair);
}

/// Records `pair` as just used and writes `compare-pairs.toml`.
pub fn remember(s: &mut AppState, pair: ComparePair) {
    load_store(s);
    s.compare.store.touch(pair);
    s.compare.store.save_to(s.store.store().as_ref());
}

/// Whether `t` is an idle Cloud service (a query would wake it).
pub fn is_idle(s: &AppState, t: &TargetId) -> bool {
    matches!(t, TargetId::CloudService { .. })
        && s.inventory
            .store
            .get(t)
            .is_some_and(|x| x.status == Status::Idle)
}

/// Starts reading both sides of `pair` (a new run: older answers are dropped).
pub fn start(s: &mut AppState, pair: ComparePair) {
    s.compare.run_id += 1;
    let run_id = s.compare.run_id;
    let side = |t: &TargetId| {
        if is_idle(s, t) {
            SideState::NeedsWake
        } else {
            SideState::Loading {
                step: 0,
                what: "starting",
            }
        }
    };
    let sides = [side(&pair.left), side(&pair.right)];
    let cloud = |t: &TargetId| match t {
        TargetId::CloudService { .. } => CloudSettings::Loading,
        _ => CloudSettings::NotCloud,
    };
    s.compare.run = Some(Run {
        cloud: [cloud(&pair.left), cloud(&pair.right)],
        pair,
        run_id,
        sides,
        counts: Counts::default(),
        comparison: None,
    });
    s.compare.selected = None;
    s.compare.table.clear_selection();
    s.compare.dirty = true;
    for side in Side::BOTH {
        if matches!(
            s.compare.run.as_ref().map(|r| &r.sides[side.i()]),
            Some(SideState::Loading { .. })
        ) {
            worker::load_side(s, side);
        }
        worker::cloud_settings(s, side);
    }
}

/// "Wake <name> to compare": the first query wakes it.
pub fn wake(s: &mut AppState, side: Side) {
    let Some(r) = s.compare.run.as_mut() else {
        return;
    };
    r.sides[side.i()] = SideState::Loading {
        step: 0,
        what: AWAKING,
    };
    s.compare.dirty = true;
    worker::load_side(s, side);
}

/// What a side being woken says (02-ux's word).
pub const AWAKING: &str = "awaking";

/// Retry on a side that failed to read: that side reads again.
pub fn retry(s: &mut AppState, side: Side) {
    let Some(r) = s.compare.run.as_mut() else {
        return;
    };
    r.sides[side.i()] = SideState::Loading {
        step: 0,
        what: "starting",
    };
    r.comparison = None;
    s.compare.error_open = None;
    s.compare.dirty = true;
    worker::load_side(s, side);
}

/// Whether a side of the run waits for a wake or is waking: "Compare again" waits for both to be
/// awake (FU-10).
pub fn waiting_for_wake(s: &AppState) -> bool {
    s.compare.run.as_ref().is_some_and(|r| {
        r.sides.iter().any(|x| {
            matches!(x, SideState::NeedsWake)
                || matches!(x, SideState::Loading { what, .. } if *what == AWAKING)
        })
    })
}

/// Swap: everything changes sides, and a shown comparison runs again swapped.
pub fn swap(s: &mut AppState) {
    let d = &s.compare.draft;
    let left_db = d.right_db().to_owned();
    let right_db = (left_db != d.left_db).then(|| d.left_db.clone());
    s.compare.draft = Draft {
        left: d.right.clone(),
        right: d.left.clone(),
        left_db,
        right_db,
    };
    if s.compare.run.is_some() {
        run_draft(s);
    }
}

/// "Generate migration": WB-040's when registered.
pub fn generate(s: &mut AppState) {
    if let Some(f) = s.compare.on_generate {
        return f(s);
    }
    s.toasts.push(ToastSpec {
        key: "compare-generate".into(),
        title: "Migration scripts come with WB-040".into(),
        body: Some("The comparison is ready for it; nothing was written to either side.".into()),
        kind: ToastKind::Info,
        action: None,
    });
}

/// Builds a [`StagedItem::CompareDiff`] from the active comparison run.
pub fn build_compare_staged_item(s: &AppState) -> Option<StagedItem> {
    const MAX_DIFF_BYTES: usize = 64 * 1024;
    let run = s.compare.run.as_ref()?;
    let c = run.comparison.as_ref()?;

    let left_target = format!("{} ({})", target_name(s, &run.pair.left), run.pair.left_db);
    let right_target = format!(
        "{} ({})",
        target_name(s, &run.pair.right),
        run.pair.right_db
    );

    let counts: Vec<String> = Category::ALL
        .iter()
        .filter_map(|&cat| {
            let n = c.count(cat);
            (n > 0).then(|| format!("{n} {}", cat.label()))
        })
        .collect();
    let mut summary_lines = Vec::new();
    if counts.is_empty() {
        summary_lines.push("No objects found on either side.".to_owned());
    } else {
        summary_lines.push(counts.join(", "));
    }
    if let Some(db_note) = c.database_note() {
        summary_lines.push(db_note);
    }
    for o in &c.objects {
        if o.category.is_drift() {
            let detail = if o.reason.is_empty() {
                o.category.label().to_owned()
            } else {
                format!("{}: {}", o.category.label(), o.reason)
            };
            summary_lines.push(format!("- {} ({}, {detail})", o.name, o.kind()));
        }
    }
    let summary = summary_lines.join("\n");

    let mut diff_text = String::new();
    let db = &run.pair.left_db;
    let raw = s.compare.raw;
    let mut truncated = false;
    for o in &c.objects {
        if o.category == Category::Same {
            continue;
        }
        if diff_text.len() >= MAX_DIFF_BYTES {
            truncated = true;
            break;
        }
        let path = format!("{db}.{}", o.name);
        let side_raw = |side: &compare::SideInventory| {
            side.objects
                .get(&o.name)
                .map(|x| normalize::canonical(&x.ddl))
                .unwrap_or_default()
        };
        let (l_text, r_text) = if raw {
            (side_raw(&c.left), side_raw(&c.right))
        } else {
            (
                o.left.as_ref().map(|n| n.text.clone()).unwrap_or_default(),
                o.right.as_ref().map(|n| n.text.clone()).unwrap_or_default(),
            )
        };
        let _ = writeln!(diff_text, "--- left/{path}");
        let _ = writeln!(diff_text, "+++ right/{path}");
        if o.category == Category::ExpectedOnly && !raw {
            let _ = writeln!(diff_text, "# {}", o.reason);
            for (_, exp) in o
                .left
                .iter()
                .chain(o.right.iter())
                .flat_map(|n| n.expected.iter())
            {
                let _ = writeln!(diff_text, "# {}", exp.describe());
            }
            diff_text.push('\n');
            continue;
        }
        let fd = FileDiff::from_texts(path, &l_text, &r_text);
        for h in &fd.hunks {
            let _ = writeln!(
                diff_text,
                "@@ -{},{} +{},{} @@",
                h.old_start, h.old_count, h.new_start, h.new_count
            );
            for line in &h.lines {
                let prefix = match (line.old.is_some(), line.new.is_some()) {
                    (true, false) => '-',
                    (false, true) => '+',
                    _ => ' ',
                };
                let body = line.text.trim_end_matches(['\r', '\n']);
                let _ = writeln!(diff_text, "{prefix}{body}");
            }
        }
        diff_text.push('\n');
    }
    if truncated {
        diff_text.push_str("# ... diff truncated for agent context size limit.\n");
    }
    if diff_text.trim().is_empty() {
        diff_text.push_str("# No schema differences between left and right.\n");
    }

    Some(StagedItem::CompareDiff {
        left_target,
        right_target,
        summary,
        diff_text,
    })
}

fn compare_project_dir(s: &AppState) -> Option<PathBuf> {
    s.projects.active_path().map(Path::to_path_buf).or_else(|| {
        let run = s.compare.run.as_ref()?;
        [&run.pair.left, &run.pair.right]
            .into_iter()
            .find_map(|t| match t {
                TargetId::LocalClickHouse { project, .. }
                | TargetId::LocalPostgres { project, .. } => Some(project.clone()),
                _ => None,
            })
    })
}

/// Stages the active comparison diff and hands it off to a terminal agent (D-21 & D-22).
pub fn send_to_agent(s: &mut AppState) {
    let Some(item) = build_compare_staged_item(s) else {
        return;
    };
    let Some(project_dir) = compare_project_dir(s) else {
        s.agents.toast_seq += 1;
        s.toasts.push(ToastSpec {
            key: format!("compare-send-agent-{}", s.agents.toast_seq),
            title: "Open a project first".into(),
            body: Some(
                "Open a project folder before sending a schema comparison to an agent.".into(),
            ),
            kind: ToastKind::Info,
            action: None,
        });
        return;
    };
    if let Err(e) = crate::features::agents::send_to_agent(s, &project_dir, item) {
        s.agents.toast_seq += 1;
        s.toasts.push(ToastSpec {
            key: format!("compare-send-agent-{}", s.agents.toast_seq),
            title: "Could not send comparison to agent".into(),
            body: Some(e),
            kind: ToastKind::Failure,
            action: None,
        });
    }
}

/// Selects summary row `name` and scrolls the diff to it.
pub fn select(s: &mut AppState, name: &str, tx: Option<&mut Tx>) {
    s.compare.selected = Some(name.to_owned());
    s.compare.table.select(name.to_owned());
    // The inspector shows the selected object (FU-10).
    s.shell.selection = inspector::selection(name);
    let Some(i) = s.compare.diff.file_index(&file_path(s, name)) else {
        return;
    };
    match tx {
        Some(tx) => s.compare.diff.scroll_to_file(i, tx),
        None => s.compare.scroll_to = Some(i),
    }
}

/// The diff file's path for object `name`: `<db>.<name>`.
pub fn file_path(s: &AppState, name: &str) -> String {
    let db = s
        .compare
        .run
        .as_ref()
        .map_or("", |r| r.pair.left_db.as_str());
    format!("{db}.{name}")
}

/// Lands a side's data (workers, scenes).
pub fn land_side(s: &mut AppState, side: Side, result: Result<Box<SideData>, ErrorView>) {
    let Some(r) = s.compare.run.as_mut() else {
        return;
    };
    r.sides[side.i()] = match result {
        Ok(d) => SideState::Ready(d),
        Err(e) => SideState::Failed(e),
    };
    r.comparison = match (r.sides[0].data(), r.sides[1].data()) {
        (Some(l), Some(rt)) => Some(compare::compare(&l.inv, &rt.inv, &r.pair)),
        _ => None,
    };
    s.compare.dirty = true;
}

fn land(s: &mut AppState, m: Msg) {
    let run_id = match &m {
        Msg::Progress { run_id, .. }
        | Msg::Side { run_id, .. }
        | Msg::Cloud { run_id, .. }
        | Msg::Count { run_id, .. }
        | Msg::CountsDone { run_id } => *run_id,
    };
    if s.compare.run.as_ref().map(|r| r.run_id) != Some(run_id) {
        return;
    }
    match m {
        Msg::Progress {
            side, step, what, ..
        } => {
            if let Some(r) = s.compare.run.as_mut()
                && matches!(r.sides[side.i()], SideState::Loading { .. })
            {
                r.sides[side.i()] = SideState::Loading { step, what };
            }
        }
        Msg::Side { side, result, .. } => land_side(s, side, result),
        Msg::Cloud { side, result, .. } => {
            if let Some(r) = s.compare.run.as_mut() {
                r.cloud[side.i()] = match result {
                    Ok(v) => CloudSettings::Ready(v),
                    Err(e) => CloudSettings::Failed(e),
                };
            }
        }
        Msg::Count {
            side, name, result, ..
        } => {
            if let Some(r) = s.compare.run.as_mut() {
                r.counts.exact[side.i()].insert(name, result);
            }
        }
        Msg::CountsDone { .. } => {
            if let Some(r) = s.compare.run.as_mut() {
                r.counts.running = false;
            }
        }
    }
    s.compare.dirty = true;
}

/// Loads `compare-pairs.toml` once.
fn load_store(s: &mut AppState) -> bool {
    if s.compare.store_loaded {
        return false;
    }
    s.compare.store_loaded = true;
    match ComparePairStore::load_from(s.store.store().as_ref()) {
        Ok(p) => s.compare.store = p,
        Err(e) => log::warn!("{e}"),
    }
    true
}

fn poll(s: &mut AppState, _now: f64, tx: &mut Tx) -> bool {
    let mut changed = load_store(s);
    while let Ok(m) = s.compare.rx.try_recv() {
        land(s, m);
        changed = true;
    }
    if let Some(id) = s.compare.tab
        && !s.shell.tabs.contains(id)
    {
        s.compare.tab = None;
        changed = true;
    }
    if s.compare.dirty {
        s.compare.dirty = false;
        summary::build_diff(s);
        summary::derive_rows(s);
        if let Some(name) = s.compare.selected.clone()
            && s.compare
                .comparison()
                .is_some_and(|c| c.get(&name).is_some())
        {
            select(s, &name, Some(tx));
        }
        changed = true;
    }
    if let Some(i) = s.compare.scroll_to.take() {
        s.compare.diff.scroll_to_file(i, tx);
        changed = true;
    }
    changed
}

/// `j`/`k` (hunks) and `]`/`[` (files) in the diff, while the Objects page shows, also with the
/// summary focused (the diff's own `key` steps aside for any focus).
fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let shown = s.compare.tab.is_some() && s.shell.tabs.active() == s.compare.tab;
    if !shown || s.compare.page != Page::Objects || s.compare.search.focused {
        return false;
    }
    let plain = !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt;
    let d = &mut s.compare.diff;
    match &ev.key {
        rune::Key::Text(t) if plain => match t.as_str() {
            "j" => d.next_hunk(true, tx),
            "k" => d.next_hunk(false, tx),
            "]" => d.next_file(true, tx),
            "[" => d.next_file(false, tx),
            _ => false,
        },
        _ => d.key(ev, tx),
    }
}

fn title(s: &AppState, _: TabId) -> TabTitle {
    let busy = s.compare.run.as_ref().is_some_and(|r| {
        r.sides
            .iter()
            .any(|x| matches!(x, SideState::Loading { .. }))
    });
    TabTitle {
        text: match &s.compare.run {
            Some(r) => format!(
                "Compare: {} ⇄ {}",
                target_name(s, &r.pair.left),
                target_name(s, &r.pair.right)
            ),
            None => "Compare".to_owned(),
        },
        busy,
        ..TabTitle::default()
    }
}

fn save(s: &AppState, _: TabId) -> Option<Value> {
    let d = &s.compare.draft;
    Some(json!({
        "left": d.left.as_ref().map(TargetId::key),
        "right": d.right.as_ref().map(TargetId::key),
        "left_db": d.left_db,
        "right_db": d.right_db,
    }))
}

fn restore(s: &mut AppState, id: TabId, v: &Value) -> bool {
    let t = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .and_then(TargetId::from_key)
    };
    let d = &mut s.compare.draft;
    d.left = t("left");
    d.right = t("right");
    if let Some(db) = v.get("left_db").and_then(Value::as_str) {
        d.left_db = db.to_owned();
    }
    d.right_db = v.get("right_db").and_then(Value::as_str).map(str::to_owned);
    s.compare.tab = Some(id);
    true
}

fn close(s: &mut AppState, _: TabId) -> CloseVerdict {
    s.compare.tab = None;
    s.compare.run = None;
    s.compare.dirty = true;
    CloseVerdict::Close
}

fn pair_items(s: &AppState, q: &str) -> Vec<PaletteItem> {
    s.compare
        .store
        .pairs()
        .iter()
        .filter_map(|p| {
            let title = format!(
                "Compare {} ⇄ {}",
                target_name(s, &p.left),
                target_name(s, &p.right)
            );
            let score = fuzzy::score(q, &title)?;
            Some(PaletteItem {
                id: p.key(),
                subtitle: Some(format!("{} ⇄ {}", p.left_db, p.right_db)),
                title,
                score,
                provider: PAIRS.id,
                ..PaletteItem::default()
            })
        })
        .collect()
}

fn choose_pair(s: &mut AppState, id: &str, _: &mut Tx) {
    if let Some((_, p)) = s.compare.store.by_key(id) {
        let p = p.clone();
        open_pair(s, p.left, p.right, &p.left_db, &p.right_db, None);
    }
}
