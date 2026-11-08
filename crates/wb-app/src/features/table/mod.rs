//! `table`: the Table page (WB-033, 02-ux "Table"). A main tab of kind `"table"` per
//! `(target, database, name)` — opening one again re-activates it — for a table, view,
//! materialized view or dictionary:
//!
//! - a header of facts from its `system.tables` row and active parts ([`header`]);
//! - **Data**: a paged grid (WB-026's) with filter chips, server-side ORDER BY on a header click,
//!   LIMIT/OFFSET paging, `SAMPLE` and `FINAL` where the table has them ([`data`], [`filters`],
//!   the SQL in [`sql`]); stream engines are not read (a read consumes their messages);
//! - **Columns** (`system.columns`, [`columns`]), **Parts** (`system.parts`, merges, mutations,
//!   [`parts`]), **DDL** (`SHOW CREATE`, [`ddl`]) and **Lineage** (opens WB-035's tab).
//!
//! Opened from the schema tree's "Open table" and ⌘E (the selected object, or a table name under
//! a query tab's caret that the loaded catalog knows). Only the active tab reads; every read is a
//! sessionless, `readonly` app query tagged `/* chwb:table */` through the query feature's
//! resolver ([`load`]), on the Services runtime (or `TablePages::exec`, for tests).
//!
//! Keys: `table/header`, `table/refresh`, `table/subtab/<data|columns|parts|ddl|lineage>`,
//! `table/data/filters`, `table/data/filter/<i>`, `table/data/add-filter`, `table/data/sql`,
//! `table/data/open-as-query`, `table/data/page`, `table/data/next`, `table/data/prev`,
//! `table/data/sample`, `table/data/final`, `table/data/disabled`, `table/columns`,
//! `table/parts`, `table/parts/group`, `table/parts/inactive`, `table/merges`, `table/ddl`,
//! `table/gone`, and `table/state`, `table/fix`, `table/error`, `table/retry`.

pub mod columns;
pub mod data;
pub mod ddl;
pub mod filters;
pub mod header;
pub mod load;
pub mod parts;
pub mod scenes;
pub mod sql;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender, channel};

use rune::{Cx, El, ScrollSpec, col};
use rune_kit::{SortDir, TableState};
use serde_json::{Value, json};
use wb_core::TargetId;

use crate::action::Action;
use crate::feature::{CloseVerdict, Feature, Selection, TabSpec, TabTitle, ViewCtx};
pub use crate::features::connections::ErrorView;
use crate::shell::TabId;
use crate::state::AppState;
use sql::{DataQuery, Filter, FilterOp};

/// The tab kind, the feature id and its key prefix.
pub const KIND: &str = "table";

pub static FEATURE: Feature = Feature {
    id: KIND,
    tabs: &[TabSpec {
        kind: KIND,
        singleton: false,
        title,
        view: tab_view,
        save,
        restore,
        close,
    }],
    poll: Some(load::poll),
    ..Feature::NONE
};

pub static OPEN: Action = Action {
    id: "table.open",
    title: "Open table",
    section: "Schema",
    keywords: &[
        "data", "rows", "browse", "parts", "columns", "ddl", "viewer",
    ],
    shortcut: Some("cmd+e"),
    enabled: |s| {
        selected_table(s)
            .map(|_| ())
            .ok_or("select a table in the schema tree")
    },
    run: |s, _| {
        if let Some((t, db, name)) = selected_table(s) {
            open(s, t, &db, &name);
        }
    },
    ..Action::BASE
};

pub static OPEN_AS_QUERY: Action = Action {
    id: "table.open_as_query",
    title: "Open table data as a query",
    section: "Schema",
    keywords: &["select", "sql", "query tab"],
    enabled: |s| {
        active_page(s)
            .and_then(data::unpaged_sql)
            .map(|_| ())
            .ok_or("no table page with data is active")
    },
    run: |s, _| data::open_as_query(s),
    ..Action::BASE
};

pub static REFRESH: Action = Action {
    id: "table.refresh",
    title: "Refresh table",
    section: "Schema",
    keywords: &["reload", "parts", "rows"],
    enabled: |s| active(s).map(|_| ()).ok_or("no table page is active"),
    run: |s, _| {
        if let Some(id) = active(s) {
            refresh(s, id);
        }
    },
    ..Action::BASE
};

/// A read in some state.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Load<T> {
    /// Not asked yet (or asked again by Refresh).
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(ErrorView),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(t) => Some(t),
            _ => None,
        }
    }

    pub fn is_idle(&self) -> bool {
        matches!(self, Load::Idle)
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Load::Loading)
    }
}

/// The page's sub-tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SubTab {
    #[default]
    Data,
    Columns,
    Parts,
    Ddl,
    Lineage,
}

impl SubTab {
    pub const ALL: [SubTab; 5] = [
        SubTab::Data,
        SubTab::Columns,
        SubTab::Parts,
        SubTab::Ddl,
        SubTab::Lineage,
    ];

    pub fn id(self) -> &'static str {
        match self {
            SubTab::Data => "data",
            SubTab::Columns => "columns",
            SubTab::Parts => "parts",
            SubTab::Ddl => "ddl",
            SubTab::Lineage => "lineage",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            SubTab::Data => "Data",
            SubTab::Columns => "Columns",
            SubTab::Parts => "Parts",
            SubTab::Ddl => "DDL",
            SubTab::Lineage => "Lineage",
        }
    }

    pub fn from_id(id: &str) -> Option<SubTab> {
        SubTab::ALL.into_iter().find(|t| t.id() == id)
    }
}

/// The total a Data page shows after its range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Total {
    #[default]
    Unknown,
    /// The `count()` runs after the page.
    Counting,
    Rows(u64),
}

/// The "+ Filter" editor's draft.
#[derive(Clone, Debug, Default)]
pub struct Draft {
    pub column: String,
    pub op: Option<FilterOp>,
    pub value: rune::TextEdit,
    /// Which picker is open: `"column"` or `"op"`.
    pub open: Option<&'static str>,
}

/// The Data tab.
pub struct DataView {
    pub query: DataQuery,
    /// The page on screen (kept while the next one loads).
    pub entry: Option<crate::features::results::ResultEntry>,
    pub status: Load<()>,
    pub total: Total,
    /// The SQL of the page on screen (or loading).
    pub sql: String,
    /// The page must be read again (a filter, the order, the page or a toggle changed).
    pub stale: bool,
    /// The newest page request; older answers are dropped.
    pub generation: u64,
    pub sql_open: bool,
    pub draft: Option<Draft>,
    pub sample_edit: rune::TextEdit,
}

impl Default for DataView {
    fn default() -> Self {
        DataView {
            query: DataQuery::default(),
            entry: None,
            status: Load::Idle,
            total: Total::Unknown,
            sql: String::new(),
            stale: true,
            generation: 0,
            sql_open: true,
            draft: None,
            sample_edit: rune::TextEdit::new("0.1"),
        }
    }
}

/// The Parts tab.
pub struct PartsView {
    pub inactive: bool,
    pub grouped: bool,
    pub rows: Load<Vec<parts::PartRow>>,
    pub groups: Load<Vec<parts::PartitionRow>>,
    /// More than [`sql::PARTS_CAP`] parts matched.
    pub capped: bool,
    pub generation: u64,
    pub table: TableState,
}

impl Default for PartsView {
    fn default() -> Self {
        PartsView {
            inactive: false,
            grouped: false,
            rows: Load::Idle,
            groups: Load::Idle,
            capped: false,
            generation: 0,
            table: TableState::new().key("table-parts"),
        }
    }
}

/// One open Table page.
pub struct TablePage {
    pub target: TargetId,
    pub db: String,
    pub name: String,
    pub subtab: SubTab,
    pub info: Load<header::Header>,
    pub columns: Load<Vec<columns::ColumnRow>>,
    pub data: DataView,
    pub parts: PartsView,
    pub ddl: Load<String>,
    /// The object was dropped since the tab opened.
    pub gone: bool,
    pub columns_table: TableState,
    /// The Columns tab's client-side order.
    pub columns_order: Option<(String, SortDir)>,
    /// A failed read's Details is open (the shared envelope, FU-16 item 7).
    pub details_open: bool,
}

impl TablePage {
    pub fn new(target: TargetId, db: &str, name: &str) -> Self {
        TablePage {
            target,
            db: db.to_owned(),
            name: name.to_owned(),
            subtab: SubTab::Data,
            info: Load::Idle,
            columns: Load::Idle,
            data: DataView::default(),
            parts: PartsView::default(),
            ddl: Load::Idle,
            gone: false,
            columns_table: TableState::new().key("table-columns"),
            columns_order: None,
            details_open: false,
        }
    }

    /// The object's catalog row, once read.
    pub fn table(&self) -> Option<&wb_query::catalog::TableInfo> {
        self.info.ready().map(|h| &h.table)
    }
}

/// `AppState::table`.
pub struct TablePages {
    pub pages: BTreeMap<TabId, TablePage>,
    /// Where reads run; `None` uses the Services runtime.
    pub exec: Option<tokio::runtime::Handle>,
    pub tx: Sender<load::Msg>,
    pub rx: Receiver<load::Msg>,
    pub now: f64,
}

impl Default for TablePages {
    fn default() -> Self {
        let (tx, rx) = channel();
        TablePages {
            pages: BTreeMap::new(),
            exec: None,
            tx,
            rx,
            now: 0.0,
        }
    }
}

/// The active tab when it is a Table page.
pub fn active(s: &AppState) -> Option<TabId> {
    let id = s.shell.tabs.active()?;
    (s.shell.tabs.get(id)?.kind == KIND && s.table.pages.contains_key(&id)).then_some(id)
}

pub fn active_page(s: &AppState) -> Option<&TablePage> {
    active(s).and_then(|id| s.table.pages.get(&id))
}

pub fn active_page_mut(s: &mut AppState) -> Option<&mut TablePage> {
    let id = active(s)?;
    s.table.pages.get_mut(&id)
}

/// Opens (or re-activates) the Table page for `db`.`name` on `target`.
pub fn open(s: &mut AppState, target: TargetId, db: &str, name: &str) -> TabId {
    if let Some(id) = s
        .table
        .pages
        .iter()
        .find(|(id, p)| {
            p.target == target && p.db == db && p.name == name && s.shell.tabs.contains(**id)
        })
        .map(|(id, _)| *id)
    {
        s.shell.tabs.activate(id);
        s.shell.sync();
        return id;
    }
    let id = s.shell.tabs.open(KIND);
    s.table.pages.insert(id, TablePage::new(target, db, name));
    s.shell.sync();
    id
}

/// ⌘E's table: the schema tree's selected object (or a column's table), else a name under the
/// active query tab's caret that the target's loaded catalog knows.
pub fn selected_table(s: &AppState) -> Option<(TargetId, String, String)> {
    use crate::features::schema::tree::NodeId;
    if let Selection::Item { feature, id } = &s.shell.selection
        && *feature == crate::features::schema::ID
        && let Some(target) = s.schema.current.clone()
    {
        match NodeId::parse(id) {
            Some(NodeId::Object(db, name)) | Some(NodeId::Column(db, name, _)) => {
                return Some((target, db, name));
            }
            _ => {}
        }
    }
    caret_table(s)
}

/// The `[db.]name` under the active query tab's caret, when the loaded catalog has it.
fn caret_table(s: &AppState) -> Option<(TargetId, String, String)> {
    use wb_query::lex::{Tok, tokens};
    let tab = crate::features::query::active(s)?;
    let t = s.query.tabs.get(&tab)?;
    let target = t.target.clone()?;
    let catalog = &s.schema.targets.get(&target)?.catalog;
    let text = &t.edit.text;
    let caret = t.edit.focus;
    let toks: Vec<(Tok, std::ops::Range<usize>)> = tokens(text).collect();
    let i = toks.iter().position(|(k, r)| {
        matches!(k, Tok::Ident | Tok::QuotedIdent | Tok::Keyword)
            && r.start <= caret
            && caret <= r.end
    })?;
    let word = |j: usize| -> Option<String> {
        let (k, r) = toks.get(j)?;
        let w = &text[r.clone()];
        match k {
            Tok::Ident | Tok::Keyword => Some(w.to_owned()),
            Tok::QuotedIdent if w.len() >= 2 => Some(w[1..w.len() - 1].replace("\\`", "`")),
            _ => None,
        }
    };
    let dot = |j: usize| toks.get(j).is_some_and(|(_, r)| &text[r.clone()] == ".");
    let (db, name) = if i >= 2 && dot(i - 1) {
        (word(i - 2)?, word(i)?)
    } else if dot(i + 1) {
        (word(i)?, word(i + 2)?)
    } else {
        (
            t.database.clone().unwrap_or_else(|| "default".into()),
            word(i)?,
        )
    };
    catalog.objects(&db)?.table(&name)?;
    Some((target, db, name))
}

/// Refresh: everything is read again (the page on screen stays until the new one lands).
pub fn refresh(s: &mut AppState, id: TabId) {
    if let Some(p) = s.table.pages.get_mut(&id) {
        p.info = Load::Idle;
        p.columns = Load::Idle;
        p.parts.rows = Load::Idle;
        p.parts.groups = Load::Idle;
        p.ddl = Load::Idle;
        p.data.stale = true;
        p.gone = false;
    }
}

/// Switches `id` to `sub`.
pub fn set_subtab(s: &mut AppState, id: TabId, sub: SubTab) {
    if let Some(p) = s.table.pages.get_mut(&id) {
        p.subtab = sub;
    }
}

/// Whether WB-035's lineage feature is registered (the Lineage sub-tab shows only then).
pub fn lineage_registered() -> bool {
    crate::features::FEATURES
        .iter()
        .any(|f| f.id == crate::features::lineage::KIND)
}

fn title(s: &AppState, id: TabId) -> TabTitle {
    let Some(p) = s.table.pages.get(&id) else {
        return TabTitle::new("Table");
    };
    TabTitle {
        text: p.name.clone(),
        busy: p.info.is_loading() || p.data.status.is_loading(),
        tag: s
            .inventory
            .store
            .get(&p.target)
            .and_then(|x| x.env.as_ref())
            .map(|e| {
                (
                    crate::features::env_tags::badge::hue(e),
                    e.label().to_owned(),
                )
            }),
        ..TabTitle::default()
    }
}

fn tab_view(s: &AppState, id: TabId, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let Some(p) = s.table.pages.get(&id) else {
        return rune::text("This tab has no table").font(vcx.th.kit.ty.ui);
    };
    let body = header::page(s, id, p, vcx);
    col()
        .key("table/view")
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(body)
}

fn dir_text(d: SortDir) -> &'static str {
    match d {
        SortDir::Ascending => "asc",
        SortDir::Descending => "desc",
    }
}

fn op_id(op: FilterOp) -> &'static str {
    match op {
        FilterOp::Eq => "eq",
        FilterOp::Ne => "ne",
        FilterOp::Lt => "lt",
        FilterOp::Le => "le",
        FilterOp::Gt => "gt",
        FilterOp::Ge => "ge",
        FilterOp::Like => "like",
        FilterOp::ILike => "ilike",
        FilterOp::NotLike => "not_like",
        FilterOp::In => "in",
        FilterOp::IsNull => "is_null",
        FilterOp::IsNotNull => "is_not_null",
        FilterOp::Expr => "expr",
    }
}

fn save(s: &AppState, id: TabId) -> Option<Value> {
    let p = s.table.pages.get(&id)?;
    let q = &p.data.query;
    let filters: Vec<Value> = q
        .filters
        .iter()
        .map(|f| json!({ "column": f.column, "op": op_id(f.op), "value": f.value }))
        .collect();
    Some(json!({
        "target": p.target.key(),
        "database": p.db,
        "table": p.name,
        "subtab": p.subtab.id(),
        "data": {
            "filters": filters,
            "order": q.order.as_ref().map(|(c, d)| json!({ "column": c, "dir": dir_text(*d) })),
            "page_size": q.page_size,
            "sample": q.sample,
            "final": q.final_,
        },
    }))
}

fn restore(s: &mut AppState, id: TabId, v: &Value) -> bool {
    let Some(target) = v
        .get("target")
        .and_then(Value::as_str)
        .and_then(TargetId::from_key)
    else {
        return false;
    };
    let (Some(db), Some(name)) = (
        v.get("database").and_then(Value::as_str),
        v.get("table").and_then(Value::as_str),
    ) else {
        return false;
    };
    let mut p = TablePage::new(target, db, name);
    if let Some(sub) = v
        .get("subtab")
        .and_then(Value::as_str)
        .and_then(SubTab::from_id)
    {
        p.subtab = sub;
    }
    let d = &v["data"];
    let q = &mut p.data.query;
    if let Some(fs) = d.get("filters").and_then(Value::as_array) {
        for f in fs {
            let op = f
                .get("op")
                .and_then(Value::as_str)
                .and_then(|o| FilterOp::ALL.into_iter().find(|x| op_id(*x) == o));
            if let Some(op) = op {
                q.filters.push(Filter {
                    column: f["column"].as_str().unwrap_or_default().to_owned(),
                    op,
                    value: f["value"].as_str().unwrap_or_default().to_owned(),
                });
            }
        }
    }
    if let Some(o) = d.get("order").filter(|o| !o.is_null()) {
        let dir = match o["dir"].as_str() {
            Some("desc") => SortDir::Descending,
            _ => SortDir::Ascending,
        };
        if let Some(c) = o["column"].as_str() {
            q.order = Some((c.to_owned(), dir));
        }
    }
    if let Some(n) = d
        .get("page_size")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| sql::PAGE_SIZES.contains(n))
    {
        q.page_size = n;
    }
    q.sample = d.get("sample").and_then(Value::as_f64);
    q.final_ = d.get("final").and_then(Value::as_bool).unwrap_or(false);
    if let Some(k) = q.sample {
        p.data.sample_edit = rune::TextEdit::new(format!("{k}"));
    }
    s.table.pages.insert(id, p);
    true
}

fn close(s: &mut AppState, id: TabId) -> CloseVerdict {
    s.table.pages.remove(&id);
    CloseVerdict::Close
}
