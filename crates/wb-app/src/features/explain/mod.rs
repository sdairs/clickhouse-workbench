//! `explain` (WB-031): two results panes for a statement, registered in WB-026's
//! `results/panes.rs`. **Explain** shows the plan as a tree (`plan.rs`), the pipeline
//! (`pipeline.rs`), the index analysis (`indexes.rs`, read from the plan's JSON) and the
//! estimate (`estimate.rs`); **Stats** shows what the server's `system.query_log` recorded for
//! the finished query (`stats.rs`). Parsing and the lookup itself are `wb_query::explain` and
//! `wb_query::query_log`.
//!
//! Opening a pane (or switching to a view not loaded yet) runs its queries for that entry once,
//! from `poll`: WB-026's sub-tab switcher only records the pane on the entry. Results stay with
//! the entry ([`EntryKey`]: the tab and the entry's query id) until the next run replaces the
//! entry; Re-run repeats them. Every request is sessionless (`QueryRequest::internal`), tagged
//! `/* chwb:explain */` or `/* chwb:stats */`, and runs with the tab's read-only policy.
//!
//! Keys: `explain/pane`, `explain/view` (its segments `explain/view/segment<i>`, in
//! [`ExplainView::ALL`] order), `explain/plan-tree`, `explain/pipeline-tree`, `explain/indexes`,
//! `explain/estimate`, `explain/rerun`, `explain/error`, `explain/loading`, `explain/stats`,
//! `explain/stats/facts`, `explain/stats/waiting`, `explain/stats/events`,
//! `explain/stats/retry`, `explain/stats/find-by-text`, `explain/stats/matched`,
//! `explain/stats/settings`, `explain/stats/note`.

pub mod estimate;
pub mod indexes;
pub mod pipeline;
pub mod plan;
pub mod scenes;
pub mod stats;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, SegmentedControl, TableState, TreeModel};
use wb_core::{Location, SafetyPolicy, Target, TargetId};
use wb_query::error::QueryError;
use wb_query::explain::{EstimateRow, ExplainKind, PipeNode, PlanNode};
use wb_query::lex::{Tok, tokens};
use wb_query::result::ResultSet;
use wb_query::split::{StatementKind, split};
use wb_query::transport::{Route, collect};

use crate::action::Action;
use crate::feature::{AppTime, Feature, ViewCtx};
use crate::features::query::state::{EntryState, ResultEntry, RunOutcome};
use crate::features::results::panes::PaneSpec;
use crate::shell::TabId;
use crate::state::AppState;

pub const ID: &str = "explain";

/// The Explain pane's sub-views.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ExplainView {
    #[default]
    Plan,
    Pipeline,
    Indexes,
    Estimate,
}

impl ExplainView {
    pub const ALL: [ExplainView; 4] = [
        ExplainView::Plan,
        ExplainView::Pipeline,
        ExplainView::Indexes,
        ExplainView::Estimate,
    ];

    pub fn title(self) -> &'static str {
        match self {
            ExplainView::Plan => "Plan",
            ExplainView::Pipeline => "Pipeline",
            ExplainView::Indexes => "Indexes",
            ExplainView::Estimate => "Estimate",
        }
    }

    /// The query the view needs (Indexes reads the Plan's JSON).
    pub fn kind(self) -> ExplainKind {
        match self {
            ExplainView::Plan | ExplainView::Indexes => ExplainKind::Plan,
            ExplainView::Pipeline => ExplainKind::Pipeline,
            ExplainView::Estimate => ExplainKind::Estimate,
        }
    }
}

/// Where a request stands.
#[derive(Debug, Default, PartialEq)]
pub enum Load<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(QueryError),
}

impl<T> Load<T> {
    pub fn is_idle(&self) -> bool {
        matches!(self, Load::Idle)
    }
}

/// One entry's Explain and Stats results, kept until the entry is replaced.
pub struct EntryExplain {
    pub view: ExplainView,
    pub plan: Load<Arc<Vec<PlanNode>>>,
    pub pipeline: Load<Arc<Vec<PipeNode>>>,
    pub estimate: Load<Arc<Vec<EstimateRow>>>,
    pub stats: stats::StatsLoad,
    pub plan_tree: TreeModel<plan::PlanRow>,
    pub pipe_tree: TreeModel<pipeline::PipeRow>,
    pub idx_table: TableState,
    pub est_table: TableState,
    pub ev_table: TableState,
    pub settings_open: bool,
    /// Bumped by Re-run: answers of an older generation are dropped.
    pub generation: u64,
}

impl Default for EntryExplain {
    /// Keyed models and tables ([`EntryExplain::new`]).
    fn default() -> Self {
        EntryExplain::new()
    }
}

impl EntryExplain {
    pub fn new() -> Self {
        EntryExplain {
            view: ExplainView::default(),
            plan: Load::Idle,
            pipeline: Load::Idle,
            estimate: Load::Idle,
            stats: stats::StatsLoad::Idle,
            plan_tree: TreeModel::new().key(plan::TREE_KEY),
            pipe_tree: TreeModel::new().key(pipeline::TREE_KEY),
            idx_table: TableState::new().key(indexes::TABLE_KEY),
            est_table: TableState::new().key(estimate::TABLE_KEY),
            ev_table: TableState::new().key(stats::TABLE_KEY),
            settings_open: false,
            generation: 0,
        }
    }

    fn load_of(&self, kind: ExplainKind) -> bool {
        match kind {
            ExplainKind::Plan => self.plan.is_idle(),
            ExplainKind::Pipeline => self.pipeline.is_idle(),
            ExplainKind::Estimate => self.estimate.is_idle(),
        }
    }
}

/// Which entry a result belongs to: its tab and query id (the SQL when it never started).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EntryKey {
    pub tab: TabId,
    pub id: String,
}

impl EntryKey {
    pub fn of(tab: TabId, e: &ResultEntry) -> EntryKey {
        EntryKey {
            tab,
            id: e
                .query_id
                .clone()
                .unwrap_or_else(|| format!("sql:{}", e.sql)),
        }
    }
}

/// What workers send back.
pub enum Msg {
    Explain {
        key: EntryKey,
        generation: u64,
        kind: ExplainKind,
        result: Result<ResultSet, QueryError>,
        prefix: usize,
    },
    Stats(stats::StatsMsg),
}

/// `AppState::explain`.
pub struct ExplainState {
    pub entries: HashMap<EntryKey, EntryExplain>,
    /// ProfileEvents descriptions, by server version (else target key).
    pub events: HashMap<String, Arc<HashMap<String, String>>>,
    /// Descriptions being fetched, by the same key.
    pub events_loading: std::collections::HashSet<String>,
    /// A runtime a test installs (else the services').
    pub exec: Option<tokio::runtime::Handle>,
    /// What the view's fn-pointer accessors fall back to when no entry is current.
    pub empty: EntryExplain,
    pub tx: mpsc::Sender<Msg>,
    pub rx: mpsc::Receiver<Msg>,
}

impl Default for ExplainState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        ExplainState {
            entries: HashMap::new(),
            events: HashMap::new(),
            events_loading: Default::default(),
            exec: None,
            empty: EntryExplain::new(),
            tx,
            rx,
        }
    }
}

pub static FEATURE: Feature = Feature {
    id: ID,
    poll: Some(poll),
    ..Feature::NONE
};

pub static EXPLAIN_PANE: PaneSpec = PaneSpec {
    id: "explain",
    title: "Explain",
    view,
    available: explain_available,
};

pub static STATS_PANE: PaneSpec = PaneSpec {
    id: "stats",
    title: "Stats",
    view: stats::view,
    available: stats::available,
};

/// A statement `EXPLAIN` takes: a `SELECT`, or an `INSERT … SELECT`, without its own `FORMAT`.
pub fn explain_available(e: &ResultEntry) -> bool {
    let first = split(&e.sql).into_iter().next();
    if first.as_ref().is_some_and(|s| s.format.is_some()) {
        return false;
    }
    match e.kind {
        StatementKind::Select => true,
        StatementKind::Insert => tokens(&e.sql)
            .any(|(t, r)| t == Tok::Keyword && e.sql[r].eq_ignore_ascii_case("SELECT")),
        _ => false,
    }
}

/// The active query tab and its active entry.
pub fn active(s: &AppState) -> Option<(TabId, &ResultEntry)> {
    let id = crate::features::query::active(s)?;
    Some((id, s.query.tabs.get(&id)?.results.active_entry()?))
}

fn current_key(s: &AppState) -> Option<EntryKey> {
    active(s).map(|(id, e)| EntryKey::of(id, e))
}

/// The active entry's results (an empty set when none is kept yet).
pub fn current(s: &AppState) -> &EntryExplain {
    current_key(s)
        .and_then(|k| s.explain.entries.get(&k))
        .unwrap_or(&s.explain.empty)
}

/// [`current`], mutable (the empty set when none is kept, so accessors always have a place).
pub fn current_mut(s: &mut AppState) -> &mut EntryExplain {
    match current_key(s) {
        Some(k) if s.explain.entries.contains_key(&k) => s
            .explain
            .entries
            .get_mut(&k)
            .unwrap_or_else(|| unreachable!("checked above")),
        _ => &mut s.explain.empty,
    }
}

/// The runtime work runs on: a test's, else the services'.
fn handle(s: &AppState) -> Option<tokio::runtime::Handle> {
    s.explain
        .exec
        .clone()
        .or_else(|| s.services.runtime_handle())
}

/// What a request for an entry of tab `tab` needs: the target it ran on and its database.
pub struct RunCtx {
    pub target: Target,
    pub database: Option<String>,
    pub readonly: bool,
    pub cluster: bool,
    pub route: Route,
    pub started: std::time::SystemTime,
    pub elapsed: Duration,
}

/// The entry's run: from the finished-run log when it is there, else the tab's target.
pub fn run_ctx(s: &AppState, tab: TabId, e: &ResultEntry) -> Option<RunCtx> {
    let fin = e.query_id.as_ref().and_then(|q| {
        s.query
            .finished
            .iter()
            .rev()
            .find(|f| f.tab == tab && f.query_id.as_deref() == Some(q.as_str()))
    });
    let t = s.query.tabs.get(&tab)?;
    let (target_id, database, route, started, elapsed) = match fin {
        Some(f) => (
            f.target.clone(),
            f.database.clone(),
            f.route,
            f.started,
            f.elapsed,
        ),
        None => (
            t.target.clone()?,
            t.database.clone(),
            t.route.unwrap_or(Route::Http),
            std::time::SystemTime::now(),
            e.elapsed,
        ),
    };
    let target = s.inventory.store.get(&target_id)?.clone();
    Some(RunCtx {
        readonly: SafetyPolicy::new(&s.env_tags.tags).query_readonly_default(&target),
        cluster: matches!(target.location, Location::Cloud { .. }),
        target,
        database,
        route,
        started,
        elapsed,
    })
}

/// Starts `kind` for the active entry if it is not loaded or loading.
fn start_explain(s: &mut AppState, key: &EntryKey, kind: ExplainKind) -> bool {
    let Some((tab, e)) = active(s) else {
        return false;
    };
    let Some(ctx) = run_ctx(s, tab, e) else {
        return false;
    };
    let Some(h) = handle(s) else {
        return false;
    };
    let stmt = e.sql.to_string();
    let resolver = s.query.resolver.clone();
    let tx = s.explain.tx.clone();
    let wake = crate::services::wake(&s.services);
    let x = s.explain.entries.entry(key.clone()).or_default();
    let generation = x.generation;
    match kind {
        ExplainKind::Plan => x.plan = Load::Loading,
        ExplainKind::Pipeline => x.pipeline = Load::Loading,
        ExplainKind::Estimate => x.estimate = Load::Loading,
    }
    let key = key.clone();
    h.spawn(async move {
        let (mut q, prefix) = wb_query::explain::request(kind, &stmt);
        q.database = ctx.database.clone();
        q.readonly = ctx.readonly;
        let result = match resolver(&ctx.target) {
            Ok(r) => collect(r.transport.as_ref(), q).await,
            Err(e) => Err(QueryError::Connect {
                message: e.to_string(),
                hint: wb_query::error::ConnectHint::None,
            }),
        };
        let _ = tx.send(Msg::Explain {
            key,
            generation,
            kind,
            result,
            prefix,
        });
        wake();
    });
    true
}

/// Lands one EXPLAIN answer: parses it, builds the view's model, or marks the error in the
/// editor as a run error would be.
fn land_explain(
    s: &mut AppState,
    key: EntryKey,
    kind: ExplainKind,
    result: Result<ResultSet, QueryError>,
    prefix: usize,
) {
    let result = result.map_err(|e| wb_query::explain::unprefix(e, prefix));
    if let Err(QueryError::Server(se)) = &result
        && let Some(p) = se.position
    {
        mark_error(s, &key, p.byte);
    }
    let Some(x) = s.explain.entries.get_mut(&key) else {
        return;
    };
    apply(x, kind, result);
}

/// Puts an EXPLAIN answer into `x` (also what scenes call).
pub fn apply(x: &mut EntryExplain, kind: ExplainKind, result: Result<ResultSet, QueryError>) {
    use wb_query::explain::{estimate_rows, explain_text, parse_pipeline, parse_plan_json};
    match (kind, result) {
        (ExplainKind::Plan, Ok(rs)) => {
            x.plan = match parse_plan_json(&explain_text(&rs)) {
                Ok(p) => {
                    x.plan_tree = plan::build(&p);
                    Load::Ready(Arc::new(p))
                }
                Err(e) => Load::Failed(QueryError::Decode {
                    line: 0,
                    message: e.to_string(),
                }),
            }
        }
        (ExplainKind::Pipeline, Ok(rs)) => {
            let p = parse_pipeline(&explain_text(&rs));
            x.pipe_tree = pipeline::build(&p);
            x.pipeline = Load::Ready(Arc::new(p));
        }
        (ExplainKind::Estimate, Ok(rs)) => x.estimate = Load::Ready(Arc::new(estimate_rows(&rs))),
        (ExplainKind::Plan, Err(e)) => x.plan = Load::Failed(e),
        (ExplainKind::Pipeline, Err(e)) => x.pipeline = Load::Failed(e),
        (ExplainKind::Estimate, Err(e)) => x.estimate = Load::Failed(e),
    }
}

/// The error mark at statement byte `at` of `key`'s entry, as a run error sets it.
fn mark_error(s: &mut AppState, key: &EntryKey, at: usize) {
    let Some(t) = s.query.tabs.get_mut(&key.tab) else {
        return;
    };
    let Some(range) = t
        .results
        .entries
        .iter()
        .find(|e| EntryKey::of(key.tab, e) == *key)
        .and_then(|e| e.range.clone())
    else {
        return;
    };
    let abs = (range.start + at).min(range.end);
    t.error_mark = Some(crate::features::query::run::token_at(
        &t.edit.text,
        range,
        abs,
    ));
}

fn land(s: &mut AppState) -> bool {
    let mut changed = false;
    while let Ok(m) = s.explain.rx.try_recv() {
        changed = true;
        match m {
            Msg::Explain {
                key,
                generation,
                kind,
                result,
                prefix,
            } => {
                if s.explain
                    .entries
                    .get(&key)
                    .is_none_or(|x| x.generation != generation)
                {
                    continue;
                }
                land_explain(s, key, kind, result, prefix);
            }
            Msg::Stats(m) => stats::land(s, m),
        }
    }
    changed
}

/// Drops results of entries that no longer exist (a new run, a closed tab).
fn prune(s: &mut AppState) {
    if s.explain.entries.is_empty() {
        return;
    }
    let live: std::collections::HashSet<EntryKey> = s
        .query
        .tabs
        .iter()
        .flat_map(|(id, t)| t.results.entries.iter().map(|e| EntryKey::of(*id, e)))
        .collect();
    s.explain.entries.retain(|k, _| live.contains(k));
}

/// Starts what the active entry's open pane needs. True when something started.
fn ensure(s: &mut AppState) -> bool {
    let Some((tab, e)) = active(s) else {
        return false;
    };
    let pane = e.pane_id();
    let key = EntryKey::of(tab, e);
    match pane {
        "explain" if explain_available(e) => {
            let view = s
                .explain
                .entries
                .get(&key)
                .map(|x| x.view)
                .unwrap_or_default();
            let kind = view.kind();
            let idle = s.explain.entries.get(&key).is_none_or(|x| x.load_of(kind));
            idle && start_explain(s, &key, kind)
        }
        "stats" if stats::available(e) => {
            let idle = s
                .explain
                .entries
                .get(&key)
                .is_none_or(|x| x.stats == stats::StatsLoad::Idle);
            idle && stats::start(s, &key, false)
        }
        _ => false,
    }
}

fn pending(s: &AppState) -> bool {
    s.explain.entries.values().any(|x| {
        matches!(x.plan, Load::Loading)
            || matches!(x.pipeline, Load::Loading)
            || matches!(x.estimate, Load::Loading)
            || x.stats.pending()
    })
}

fn poll(s: &mut AppState, _now: AppTime, tx: &mut Tx) -> bool {
    let mut changed = land(s);
    prune(s);
    changed |= ensure(s);
    if pending(s) && s.services.waker().is_none() {
        // Tests have no waker: look again next frame while a request is out.
        tx.wake_after(Duration::from_millis(16));
    }
    changed
}

/// Re-runs the active entry's open pane: drops what it loaded and asks again.
pub fn rerun(s: &mut AppState) {
    let Some(key) = current_key(s) else {
        return;
    };
    let x = s.explain.entries.entry(key).or_default();
    let view = x.view;
    *x = EntryExplain {
        view,
        generation: x.generation + 1,
        settings_open: x.settings_open,
        ..EntryExplain::new()
    };
}

/// Shows the Explain pane on the active entry.
pub fn open(s: &mut AppState) {
    let Some(id) = crate::features::query::active(s) else {
        return;
    };
    if let Some(t) = s.query.tabs.get_mut(&id) {
        let a = t.results.active;
        if let Some(e) = t.results.entries.get_mut(a)
            && explain_available(e)
        {
            e.pane = Some("explain");
        }
    }
}

fn can_explain(s: &AppState) -> Result<(), &'static str> {
    active(s)
        .filter(|(_, e)| explain_available(e))
        .map(|_| ())
        .ok_or("the active result is not a SELECT")
}

fn can_rerun(s: &AppState) -> Result<(), &'static str> {
    active(s)
        .filter(|(_, e)| matches!(e.pane_id(), "explain" | "stats"))
        .map(|_| ())
        .ok_or("Explain or Stats is not open")
}

pub static OPEN: Action = Action {
    id: "explain.open",
    title: "Explain statement",
    section: "Results",
    keywords: &["plan", "pipeline", "indexes", "granules", "estimate"],
    enabled: can_explain,
    run: |s, _| open(s),
    ..Action::BASE
};

pub static RERUN: Action = Action {
    id: "explain.rerun",
    title: "Re-run Explain or Stats",
    section: "Results",
    keywords: &["explain", "query_log", "refresh"],
    enabled: can_rerun,
    run: |s, _| rerun(s),
    ..Action::BASE
};

/// The view switch and Re-run, over the view's content.
fn view(s: &AppState, _tab: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let x = current(s);
    let titles: Vec<&str> = ExplainView::ALL.iter().map(|v| v.title()).collect();
    let sel = ExplainView::ALL.iter().position(|v| *v == x.view);
    let switch = SegmentedControl::new(&titles, sel)
        .label("Explain view")
        .fit()
        .on_pick(|s: &mut AppState, i: usize, _| {
            if let Some(key) = current_key(s) {
                let x = s.explain.entries.entry(key).or_default();
                x.view = ExplainView::ALL[i.min(3)];
            }
        })
        .build(k)
        .key("explain/view");
    let bar = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(switch)
        .child(rune::el().grow(1.0))
        .child(
            Button::new("Re-run")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(rerun)
                .build(k)
                .key("explain/rerun"),
        );
    let body = match x.view {
        ExplainView::Plan => load_view(s, &x.plan, vcx, plan::view),
        ExplainView::Pipeline => load_view(s, &x.pipeline, vcx, pipeline::view),
        ExplainView::Indexes => load_view(s, &x.plan, vcx, indexes::view),
        ExplainView::Estimate => load_view(s, &x.estimate, vcx, estimate::view),
    };
    col()
        .key("explain/pane")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .child(bar)
        .child(body)
}

type ReadyView<T> = fn(&AppState, &T, &mut ViewCtx<'_>) -> El;

fn load_view<T>(s: &AppState, l: &Load<T>, vcx: &mut ViewCtx<'_>, ready: ReadyView<T>) -> El {
    match l {
        Load::Ready(v) => ready(s, v, vcx),
        Load::Failed(e) => error_view(s, e, vcx),
        Load::Idle | Load::Loading => loading(vcx, "Asking the server…", "explain/loading"),
    }
}

/// The amber spinner and a muted line (FU-05: every loading spinner is the transition amber).
pub fn loading(vcx: &mut ViewCtx<'_>, words: &str, key: &str) -> El {
    let k = vcx.th.kit;
    row()
        .key(key.to_owned())
        .padding(12.0)
        .gap(8.0)
        .center_y()
        .child(
            rune_kit::Spinner::new()
                .size(12.0)
                .color(vcx.th.t.status(crate::theme::StatusHue::Transition))
                .build(k),
        )
        .child(
            text(words.to_owned())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .shrink(),
        )
}

/// An EXPLAIN that failed: the code and message as Messages shows a run error, with "Show in
/// editor" when the error points into the statement.
fn error_view(s: &AppState, e: &QueryError, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let (head, detail) = match e {
        QueryError::Server(se) => (
            match &se.name {
                Some(n) => format!("Code {} · {n}", se.code),
                None => format!("Code {}", se.code),
            },
            se.message.clone(),
        ),
        other => ("EXPLAIN failed".to_owned(), other.to_string()),
    };
    let mut c = col()
        .key("explain/error")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(k.radius.md)
        .fill(k.c.danger.bg)
        .child(
            text(head)
                .key("code")
                .font(k.ty.small_medium)
                .color(k.c.danger.fg),
        )
        .child(
            text(detail)
                .key("text")
                .font(k.ty.small)
                .color(k.c.text_base)
                .wrap()
                .selectable(true)
                .selection_color(k.selection()),
        );
    let tab = crate::features::query::active(s);
    let marked = tab
        .and_then(|id| s.query.tabs.get(&id))
        .is_some_and(|t| t.error_mark.is_some());
    if let (Some(id), true, QueryError::Server(_)) = (tab, marked, e) {
        c = c.child(
            row().child(
                Button::new("Show in editor")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| {
                        if let Some(t) = s.query.tabs.get_mut(&id)
                            && let Some(m) = t.error_mark.clone()
                        {
                            t.edit.set_selection(m.start, m.end);
                            t.edit.focused = true;
                        }
                    })
                    .build(k)
                    .key("explain/show-error"),
            ),
        );
    }
    col().w_full().child(c)
}

/// Whether the entry ended in a way the server logged: finished, cancelled, or a server error.
pub fn logged_end(e: &ResultEntry) -> bool {
    match e.state {
        EntryState::Done(RunOutcome::Ok | RunOutcome::Capped | RunOutcome::Cancelled) => true,
        EntryState::Done(RunOutcome::Error) => matches!(e.error, Some(QueryError::Server(_))),
        _ => false,
    }
}

/// The key used to cache event descriptions for `target`: its version, else its id.
pub fn events_key(t: &TargetId, version: Option<&str>) -> String {
    version.map_or_else(|| t.key(), str::to_owned)
}
