//! The snapshot publisher: builds the bridge's [`ContextSnapshot`] from `AppState` on the UI
//! thread. [`fingerprint`] is cheap and runs every poll; [`build`] runs only when it moved, at
//! most every [`super::PUBLISH_EVERY`] seconds. Nothing secret goes in: targets carry no
//! passwords, and SQL is redacted by the bridge's tools on the way out.

use std::hash::{Hash, Hasher};
use std::time::SystemTime;

use wb_bridge::snapshot::{
    ColumnSummary, ContextSnapshot, EndpointSummary, OpenQuery, ResultError, ResultSummary,
    Selection, TabSummary, TargetFacts, TargetSummary,
};
use wb_core::{Engine, Location, Protocol, Status, Target, TargetId};
use wb_query::error::QueryError;
use wb_query::result::CellRef;

use crate::feature::{self, Selection as ShellSelection};
use crate::shell::TabId;
use crate::state::AppState;

/// Rows kept per result for `sample_rows` (the bridge's cap).
const ROWS: usize = wb_bridge::policy::MAX_SAMPLE_ROWS;

/// A hash of everything the snapshot shows that can change without a generation bump
/// (typing): generations, the active tab, the selection, each query tab's length and caret.
pub fn fingerprint(s: &AppState) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.shell.generation.hash(&mut h);
    s.shell.tabs.active().hash(&mut h);
    s.shell.tabs.len().hash(&mut h);
    format!("{:?}", s.shell.selection).hash(&mut h);
    s.inventory.store.generation().hash(&mut h);
    s.env_tags.tags.generation().hash(&mut h);
    s.query.next_seq.hash(&mut h);
    s.query.active_target.hash(&mut h);
    s.projects
        .projects
        .active()
        .map(|p| p.path.clone())
        .hash(&mut h);
    let mut tabs: Vec<_> = s.query.tabs.iter().collect();
    tabs.sort_by_key(|(id, _)| **id);
    for (id, t) in tabs {
        id.hash(&mut h);
        t.edit.text.len().hash(&mut h);
        t.edit.anchor.hash(&mut h);
        t.edit.focus.hash(&mut h);
        t.target.hash(&mut h);
        t.database.hash(&mut h);
        t.results.entries.len().hash(&mut h);
        t.results.active.hash(&mut h);
        t.running().hash(&mut h);
    }
    h.finish()
}

pub fn status_word(st: Status) -> &'static str {
    match st {
        Status::Running => "running",
        Status::Stopped => "stopped",
        Status::Starting => "starting",
        Status::Stopping => "stopping",
        Status::Idle => "idle",
        Status::Awaking => "awaking",
        Status::Provisioning => "provisioning",
        Status::Degraded => "degraded",
        Status::Failed => "failed",
        Status::Unknown => "unknown",
        Status::Unreachable => "unreachable",
    }
}

fn protocol(p: Protocol) -> &'static str {
    match p {
        Protocol::Http => "http",
        Protocol::Https => "https",
        Protocol::Native => "native",
        Protocol::NativeTls => "native-tls",
        Protocol::MySql => "mysql",
        Protocol::Postgres => "postgres",
    }
}

/// The clickhousectl commands for a target, as the inspector would show them.
pub fn chctl(t: &Target) -> Vec<String> {
    match &t.id {
        TargetId::LocalClickHouse { project, name } => {
            let cwd = project.display();
            vec![
                format!("clickhousectl local client {name}  # in {cwd}"),
                format!("clickhousectl local clickhouse list --json  # in {cwd}"),
            ]
        }
        TargetId::LocalPostgres { project, .. } => vec![format!(
            "clickhousectl local postgres list --json  # in {}",
            project.display()
        )],
        TargetId::CloudService { org, id } => vec![
            format!("clickhousectl cloud service get {id} --org-id {org} --json"),
            format!("clickhousectl cloud service query {id} --org-id {org} --query 'SELECT 1'"),
        ],
        TargetId::CloudPostgres { org, id } => vec![format!(
            "clickhousectl cloud postgres get {id} --org-id {org} --json"
        )],
        TargetId::Remote { .. } => Vec::new(),
    }
}

pub fn summary(t: &Target) -> TargetSummary {
    TargetSummary {
        id: t.id.key(),
        name: t.display_name.clone(),
        engine: match t.kind {
            Engine::ClickHouse => "clickhouse",
            Engine::Postgres => "postgres",
        }
        .into(),
        location: match t.location {
            Location::Local { .. } => "local",
            Location::Cloud { .. } => "cloud",
            Location::Remote { .. } => "remote",
        }
        .into(),
        env: t
            .env
            .as_ref()
            .map(|e| e.label().to_owned())
            .unwrap_or_default(),
        status: status_word(t.status).into(),
        version: t.version.clone(),
        endpoints: t
            .endpoints
            .iter()
            .map(|e| EndpointSummary {
                host: e.host.clone(),
                port: e.port,
                protocol: protocol(e.protocol).into(),
                tls: e.tls,
            })
            .collect(),
        chctl: chctl(t),
        facts: TargetFacts {
            replicas: t.facts.replicas,
            memory_gb: t.facts.memory_gb,
            profile: t.facts.profile.clone(),
            idle_scaling: t.facts.idle_scaling,
            idle_timeout_min: t.facts.idle_timeout_min,
        },
    }
}

/// A short text form of a cell.
fn cell(c: CellRef<'_>) -> String {
    match c {
        CellRef::Null => "NULL".into(),
        CellRef::Bool(b) => b.to_string(),
        CellRef::Int(i) => i.to_string(),
        CellRef::UInt(u) => u.to_string(),
        CellRef::Float(f) => f.to_string(),
        CellRef::Decimal { mantissa, scale } => {
            if scale == 0 {
                mantissa.to_string()
            } else {
                let p = 10u128.pow(u32::from(scale));
                let m = mantissa.unsigned_abs();
                let sign = if mantissa < 0 { "-" } else { "" };
                format!("{sign}{}.{:0w$}", m / p, m % p, w = usize::from(scale))
            }
        }
        CellRef::Big(t)
        | CellRef::BigDecimal(t)
        | CellRef::Text(t)
        | CellRef::Temporal(t)
        | CellRef::Uuid(t)
        | CellRef::Ip(t)
        | CellRef::Enum(t)
        | CellRef::Json(t) => wb_bridge::policy::cut_cell(t),
    }
}

fn result(s: &AppState, id: TabId) -> Option<ResultSummary> {
    let t = s.query.tabs.get(&id)?;
    let e = t
        .results
        .entries
        .get(t.results.active)
        .or_else(|| t.results.entries.last())?;
    let rs = &e.rows;
    let width = rs.schema().columns.len();
    let rows = (0..rs.len().min(ROWS))
        .map(|r| (0..width).map(|c| cell(rs.cell(r, c))).collect())
        .collect();
    let error = e.error.as_ref().map(|err| match err {
        QueryError::Server(se) => ResultError {
            code: Some(se.code),
            name: se.name.clone(),
            message: se.message.clone(),
            position: se.position.map(|p| p.byte),
        },
        other => ResultError {
            code: None,
            name: None,
            message: other.to_string(),
            position: None,
        },
    });
    let target = t
        .run
        .as_ref()
        .map(|r| r.target.clone())
        .or_else(|| t.target.clone());
    Some(ResultSummary {
        tab: id.key(),
        target: target.map(|t| t.key()),
        sql: e.sql.to_string(),
        columns: rs
            .schema()
            .columns
            .iter()
            .map(|c| ColumnSummary {
                name: c.name.clone(),
                ty: c.type_text.clone(),
            })
            .collect(),
        row_count: rs.len() as u64,
        truncated: rs.is_capped(),
        elapsed_ms: u64::try_from(e.elapsed.as_millis()).unwrap_or(u64::MAX),
        read_rows: e.progress.as_ref().map(|p| p.read_rows),
        read_bytes: e.progress.as_ref().map(|p| p.read_bytes),
        memory_bytes: e.progress.as_ref().map(|p| p.memory_usage),
        error,
        rows,
    })
}

fn open_query(s: &AppState, id: TabId) -> Option<OpenQuery> {
    let t = s.query.tabs.get(&id)?;
    let text = &t.edit.text;
    let caret = t.edit.focus.min(text.len());
    let (a, b) = (t.edit.anchor.min(text.len()), caret);
    let stmts = wb_query::split::split(text);
    let cursor_statement = wb_query::split::statement_at(text, &stmts, caret)
        .and_then(|i| stmts.get(i))
        .and_then(|st| text.get(st.range.clone()))
        .map(str::to_owned);
    Some(OpenQuery {
        tab: id.key(),
        title: t.name(),
        target: t.target.as_ref().map(TargetId::key),
        target_name: t
            .target
            .as_ref()
            .and_then(|tid| s.inventory.store.get(tid))
            .map(|tg| tg.display_name.clone()),
        database: t.database.clone(),
        sql: text.clone(),
        caret,
        selection: (a != b).then(|| (a.min(b), a.max(b))),
        cursor_statement,
        dirty: t.dirty(),
        file: t.file.as_ref().map(|f| f.path.clone()),
    })
}

fn selection(s: &AppState) -> Selection {
    match &s.shell.selection {
        ShellSelection::Item { id, .. } if TargetId::from_key(id).is_some() => {
            Selection::Target { target: id.clone() }
        }
        _ => Selection::None,
    }
}

/// The snapshot of `s` now.
pub fn build(s: &AppState) -> ContextSnapshot {
    let mut targets: Vec<&Target> = s.inventory.store.iter().collect();
    targets.sort_by(|a, b| a.id.cmp(&b.id));
    let tabs: Vec<TabSummary> = s
        .shell
        .tabs
        .iter()
        .map(|t| TabSummary {
            id: t.id.key(),
            kind: t.kind.to_owned(),
            title: feature::tab_spec(t.kind)
                .map(|spec| (spec.title)(s, t.id).text)
                .unwrap_or_default(),
        })
        .collect();
    let query_tabs: Vec<TabId> = s
        .shell
        .tabs
        .iter()
        .filter(|t| t.kind == crate::features::query::KIND)
        .map(|t| t.id)
        .collect();
    ContextSnapshot {
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        project: s.projects.projects.active().map(|p| p.path.clone()),
        active_target: s
            .query
            .active_target
            .as_ref()
            .and_then(|id| s.inventory.store.get(id))
            .map(summary),
        selection: selection(s),
        tabs,
        active_tab: s.shell.tabs.active().map(TabId::key),
        open_queries: query_tabs
            .iter()
            .filter_map(|id| open_query(s, *id))
            .collect(),
        last_results: query_tabs.iter().filter_map(|id| result(s, *id)).collect(),
        targets: targets.into_iter().map(summary).collect(),
        recent_activity: Vec::new(),
        activity_available: false,
        generated_at: SystemTime::now(),
    }
}

/// Equal but for `generated_at`.
pub fn same(a: &ContextSnapshot, b: &ContextSnapshot) -> bool {
    ContextSnapshot {
        generated_at: b.generated_at,
        ..a.clone()
    } == *b
}
