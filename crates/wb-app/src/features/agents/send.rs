//! Workbench → Agent handoff ("Send to agent") and hybrid Promote-to-Cloud context assembly
//! (D-21 & D-22).
//!
//! Stages deterministic, secret-redacted markdown into `<project>/.clickhouse/workbench/staged/`
//! via [`wb_bridge::stage_for_agent`], focuses an already-running agent session in that project
//! (or launches the default agent harness), and injects the `@.clickhouse/workbench/staged/…`
//! prompt via bracketed paste with **no trailing Enter** so the user always inspects and confirms
//! before submitting.

#![allow(
    dead_code,
    reason = "PROMOTE_TO_CLOUD and SEND_ACTIVE_QUERY_ERROR are registered in actions.rs after Wave 3"
)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::Tx;
use wb_bridge::{StagedItem, StagedPrompt};
use wb_core::{Engine, Location, Status, Target, TargetId};
use wb_query::catalog::ObjectKind;
use wb_query::error::QueryError;
use wb_query::result::CellRef;

use super::detect::Detection;
use crate::action::Action;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::features::terminal::profiles::ProfileId;
use crate::features::terminal::{self, SessionId, SessionState, TermView, TerminalSession};
use crate::state::AppState;

/// Default settle delay (seconds) before pasting a staged draft into a freshly launched agent.
pub const DRAFT_DELAY_SECS: f64 = 1.5;
/// Maximum extra seconds a pending draft waits for a starting session before timing out.
const DRAFT_MAX_WAIT_SECS: f64 = 15.0;
/// Fallback order when `[terminal] default_agent` is not set in `settings.toml`.
const HARNESS_FALLBACK_ORDER: &[&str] = &["claude-code", "codex", "opencode", "clickcode"];

/// A bracketed-paste draft queued for a newly launched agent session until its harness is ready.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingDraft {
    pub session: SessionId,
    pub text: String,
    pub ready_at: f64,
}

/// `agents.promote-to-cloud`: assemble local project context and hand it off to an agent (D-21).
#[allow(dead_code, reason = "registered in actions.rs after Wave 3")]
pub static PROMOTE_TO_CLOUD: Action = Action {
    id: "agents.promote-to-cloud",
    title: "Promote local project to Cloud (via Agent)",
    section: "Agents",
    keywords: &[
        "promote",
        "cloud",
        "migrate",
        "local",
        "agent",
        "clickpipes",
        "sharedmergetree",
    ],
    enabled: crate::features::projects::require_project,
    run: |s, _| {
        let Some(project_dir) = s.projects.active_path().map(Path::to_path_buf) else {
            return;
        };
        let item = build_promote_to_cloud_context(s, &project_dir);
        if let Err(e) = send_to_agent(s, &project_dir, item) {
            push_error_toast(s, "Could not send promotion context to agent", e);
        }
    },
    ..Action::BASE
};

/// `agents.send-query-context`: stage the active query tab's SQL & error/result for an agent.
#[allow(dead_code, reason = "registered in actions.rs after Wave 3")]
pub static SEND_ACTIVE_QUERY_ERROR: Action = Action {
    id: "agents.send-query-context",
    title: "Send current query / error to Agent",
    section: "Agents",
    keywords: &["send", "agent", "query", "error", "debug", "sql"],
    enabled: has_active_query_context,
    run: |s, _| {
        let Some((project_dir, item)) = build_active_query_context(s) else {
            return;
        };
        if let Err(e) = send_to_agent(s, &project_dir, item) {
            push_error_toast(s, "Could not send query context to agent", e);
        }
    },
    ..Action::BASE
};

#[allow(dead_code, reason = "used by SEND_ACTIVE_QUERY_ERROR")]
fn has_active_query_context(s: &AppState) -> Result<(), &'static str> {
    let id = crate::features::query::active(s).ok_or("No query tab is active")?;
    let tab = s.query.tabs.get(&id).ok_or("No query tab is active")?;
    if tab.edit.text.trim().is_empty() && tab.results.active_entry().is_none() {
        return Err("The active query tab is empty");
    }
    Ok(())
}

#[allow(
    dead_code,
    reason = "used by PROMOTE_TO_CLOUD and SEND_ACTIVE_QUERY_ERROR"
)]
fn push_error_toast(s: &mut AppState, title: &str, body: String) {
    s.agents.toast_seq += 1;
    s.toasts.push(ToastSpec {
        key: format!("agents-send-{}", s.agents.toast_seq),
        title: title.to_owned(),
        body: Some(body),
        kind: ToastKind::Failure,
        action: None,
    });
}

/// Resolves the default agent harness profile id:
/// 1. `settings.toml` `[terminal] default_agent` if configured and non-empty;
/// 2. the first detected installed harness in `(claude-code, codex, opencode, clickcode)`;
/// 3. `"claude-code"`.
#[allow(dead_code, reason = "called by send_to_agent and tests")]
pub fn default_harness_id(s: &AppState) -> String {
    if let Some(configured) = s
        .store
        .settings
        .extra
        .get("terminal")
        .and_then(|t| t.get("default_agent"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return configured.to_owned();
    }
    for &id in HARNESS_FALLBACK_ORDER {
        if matches!(
            s.agents.detections.get(id),
            Some(Detection::Installed { .. })
        ) {
            return id.to_owned();
        }
    }
    "claude-code".to_owned()
}

/// Whether `t` is a live/running agent session rooted in `project_dir`.
fn is_running_agent_in(s: &AppState, t: &TerminalSession, project_dir: &Path) -> bool {
    t.is_agent(&s.terminal.profiles)
        && matches!(t.state, SessionState::Running)
        && t.view.as_ref().is_some_and(|v| v.exit.is_none())
        && (t.cwd == project_dir || t.current_cwd() == project_dir)
}

/// Whether a terminal view has already produced visible output (or is a running live PTY).
fn has_initial_output(t: &TerminalSession, v: &TermView) -> bool {
    if v.is_live() {
        return matches!(t.state, SessionState::Running);
    }
    v.snap.rows.iter().any(|r| !r.text().trim().is_empty())
}

/// Stages `item` into `<project_dir>/.clickhouse/workbench/staged/`, opens the terminal dock,
/// focuses an already-running agent session in `project_dir` (or starts the default harness),
/// and injects the single-line draft via bracketed paste without pressing Enter (D-22).
#[allow(dead_code, reason = "called by actions and tests")]
pub fn send_to_agent(
    s: &mut AppState,
    project_dir: &Path,
    item: StagedItem,
) -> Result<StagedPrompt, String> {
    super::ensure_registered(s);
    let staged = wb_bridge::stage_for_agent(project_dir, &item)
        .map_err(|e| format!("failed to stage context file: {e}"))?;

    terminal::open_dock(s);

    // Prefer the active session if it is already a running agent in `project_dir`, else any
    // running agent session in `project_dir`.
    let existing = s
        .terminal
        .active
        .and_then(|id| s.terminal.session(id))
        .filter(|t| is_running_agent_in(s, t, project_dir))
        .map(|t| t.id)
        .or_else(|| {
            s.terminal
                .sessions
                .iter()
                .find(|t| is_running_agent_in(s, t, project_dir))
                .map(|t| t.id)
        });

    let (id, reused) = match existing {
        Some(id) => {
            terminal::dock::activate(s, id);
            (id, true)
        }
        None => {
            let mut harness = default_harness_id(s);
            if s.terminal
                .profiles
                .get(&ProfileId::new(harness.as_str()))
                .is_none()
            {
                harness = "claude-code".to_owned();
            }
            let id =
                terminal::dock::new_session_in(s, ProfileId::new(harness), project_dir.to_owned())
                    .ok_or_else(|| "no agent profile is registered".to_owned())?;
            (id, false)
        }
    };

    if let Some(v) = s.terminal.view_mut() {
        v.focused = true;
    }

    let ready_now = reused
        && s.terminal
            .session(id)
            .and_then(|t| t.view.as_ref().map(|v| has_initial_output(t, v)))
            .unwrap_or(false);

    if ready_now && terminal::dock::paste_draft(s, id, &staged.draft_text) {
        s.agents.generation += 1;
        return Ok(staged);
    }

    s.agents.pending_drafts.push(PendingDraft {
        session: id,
        text: staged.draft_text.clone(),
        ready_at: s.agents.now + DRAFT_DELAY_SECS,
    });
    s.agents.generation += 1;
    Ok(staged)
}

/// Drains queued [`PendingDraft`]s whose target session is running and past its settle delay.
pub fn drain_pending_drafts(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    if s.agents.pending_drafts.is_empty() {
        return false;
    }
    let drafts = std::mem::take(&mut s.agents.pending_drafts);
    let mut keep = Vec::with_capacity(drafts.len());
    let mut changed = false;
    let mut next_wake: Option<f64> = None;

    for draft in drafts {
        let Some(state) = s.terminal.session(draft.session).map(|t| t.state.clone()) else {
            // Session was closed.
            changed = true;
            continue;
        };
        match state {
            SessionState::Exited { .. } | SessionState::SpawnFailed(_) | SessionState::Dormant => {
                changed = true;
                continue;
            }
            SessionState::Running => {
                if now >= draft.ready_at {
                    if terminal::dock::paste_draft(s, draft.session, &draft.text) {
                        changed = true;
                    } else if now < draft.ready_at + DRAFT_MAX_WAIT_SECS {
                        next_wake = Some(next_wake.map_or(now + 0.1, |w| w.min(now + 0.1)));
                        keep.push(draft);
                    }
                } else {
                    next_wake = Some(next_wake.map_or(draft.ready_at, |w| w.min(draft.ready_at)));
                    keep.push(draft);
                }
            }
            SessionState::Starting => {
                if now < draft.ready_at + DRAFT_MAX_WAIT_SECS {
                    let at = draft.ready_at.max(now + 0.1);
                    next_wake = Some(next_wake.map_or(at, |w| w.min(at)));
                    keep.push(draft);
                } else {
                    changed = true;
                }
            }
        }
    }

    s.agents.pending_drafts = keep;
    if let Some(at) = next_wake {
        tx.wake_after(Duration::from_secs_f64((at - now).max(0.05)));
    }
    changed
}

/// Deterministically assembles a local project's inventory, cached schema/DDL, materialized views,
/// external sources/lineage, and active Cloud organization/region into a
/// [`StagedItem::PromoteToCloud`] (D-21).
#[allow(dead_code, reason = "called by PROMOTE_TO_CLOUD and tests")]
pub fn build_promote_to_cloud_context(s: &AppState, project_dir: &Path) -> StagedItem {
    let project_name = project_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .or_else(|| {
            s.projects
                .projects
                .by_path(project_dir)
                .map(|p| p.display.clone())
        })
        .unwrap_or_else(|| project_dir.display().to_string());

    let mut targets: Vec<&Target> = s.inventory.store.iter().collect();
    targets.sort_by(|a, b| a.id.cmp(&b.id));

    let mut local_ch_ids: Vec<TargetId> = Vec::new();
    let mut local_servers: Vec<String> = Vec::new();
    let mut local_postgres: Vec<String> = Vec::new();

    for t in &targets {
        let in_project = match &t.id {
            TargetId::LocalClickHouse { project, .. } | TargetId::LocalPostgres { project, .. } => {
                project == project_dir
            }
            _ => matches!(&t.location, Location::Local { project } if project == project_dir),
        };
        if !in_project {
            continue;
        }
        match t.kind {
            Engine::ClickHouse => {
                local_ch_ids.push(t.id.clone());
                local_servers.push(format_local_target(t));
            }
            Engine::Postgres => {
                local_postgres.push(format_local_target(t));
            }
        }
    }

    let mut ddls = BTreeSet::new();
    let mut materialized_views = BTreeSet::new();
    let mut sources = BTreeSet::new();

    for tid in &local_ch_ids {
        collect_schema_facts(s, tid, &mut ddls, &mut materialized_views, &mut sources);
        collect_bridge_cached_schema(s, tid, &mut ddls, &mut materialized_views, &mut sources);
        collect_lineage_facts(s, tid, &mut ddls, &mut materialized_views, &mut sources);
    }

    let target_org = s
        .inventory
        .active_org_entry()
        .map(|o| {
            if o.name.is_empty() {
                o.id.clone()
            } else {
                format!("{} ({})", o.name, o.id)
            }
        })
        .or_else(|| s.inventory.active_org().map(str::to_owned));

    let active_org_id = s.inventory.active_org();
    let cloud_targets_in_org: Vec<&Target> = targets
        .iter()
        .copied()
        .filter(|t| match &t.id {
            TargetId::CloudService { org, .. } | TargetId::CloudPostgres { org, .. } => {
                active_org_id.is_none_or(|a| a == org.as_str())
            }
            _ => false,
        })
        .collect();

    let target_region = cloud_targets_in_org.iter().find_map(|t| match &t.location {
        Location::Cloud { provider, region } if !region.is_empty() => {
            Some(if provider.is_empty() {
                region.clone()
            } else {
                format!("{provider}/{region}")
            })
        }
        _ => None,
    });

    let notes = if cloud_targets_in_org.is_empty() {
        None
    } else {
        let names: Vec<String> = cloud_targets_in_org
            .iter()
            .map(|t| format!("{} ({})", t.display_name, status_label(t.status)))
            .collect();
        Some(format!(
            "Existing Cloud targets in active organization: {}",
            names.join(", ")
        ))
    };

    StagedItem::PromoteToCloud {
        project_name,
        local_servers,
        local_postgres,
        ddls: ddls.into_iter().collect(),
        materialized_views: materialized_views.into_iter().collect(),
        sources: sources.into_iter().collect(),
        target_org,
        target_region,
        notes,
    }
}

/// Builds a [`StagedItem`] (plus target project dir) from the active query tab's SQL and latest
/// error or result set.
#[allow(dead_code, reason = "called by SEND_ACTIVE_QUERY_ERROR and tests")]
pub fn build_active_query_context(s: &AppState) -> Option<(PathBuf, StagedItem)> {
    let tab_id = crate::features::query::active(s)?;
    let tab = s.query.tabs.get(&tab_id)?;
    let target_name = tab
        .target
        .as_ref()
        .map(|tid| {
            s.inventory
                .store
                .get(tid)
                .map_or_else(|| tid.key(), |t| t.display_name.clone())
        })
        .unwrap_or_else(|| "unknown target".to_owned());

    let project_dir = s
        .projects
        .active_path()
        .map(Path::to_path_buf)
        .or_else(|| match tab.target.as_ref() {
            Some(
                TargetId::LocalClickHouse { project, .. } | TargetId::LocalPostgres { project, .. },
            ) => Some(project.clone()),
            _ => None,
        })
        .unwrap_or_else(terminal::session::home);

    let entry = tab
        .results
        .active_entry()
        .or_else(|| tab.results.entries.last());

    let item = if let Some(e) = entry
        && let Some(err) = &e.error
    {
        let (error_code, error_message) = match err {
            QueryError::Server(se) => (Some(se.code), se.message.clone()),
            other => (None, other.to_string()),
        };
        let sql = if e.sql.trim().is_empty() {
            tab.edit.text.clone()
        } else {
            e.sql.to_string()
        };
        StagedItem::QueryError {
            target: target_name,
            database: tab.database.clone(),
            sql,
            error_code,
            error_message,
        }
    } else if let Some(e) = entry {
        let rs = &e.rows;
        let columns: Vec<(String, String)> = rs
            .schema()
            .columns
            .iter()
            .map(|c| (c.name.clone(), c.type_text.clone()))
            .collect();
        let width = columns.len();
        let sample_rows: Vec<Vec<String>> =
            (0..rs.len().min(wb_bridge::staged_context::MAX_STAGED_ROWS))
                .map(|r| (0..width).map(|c| cell_text(rs.cell(r, c))).collect())
                .collect();
        let sql = if e.sql.trim().is_empty() {
            tab.edit.text.clone()
        } else {
            e.sql.to_string()
        };
        StagedItem::QueryResult {
            target: target_name,
            database: tab.database.clone(),
            sql,
            row_count: rs.len() as u64,
            columns,
            sample_rows,
        }
    } else {
        StagedItem::QueryResult {
            target: target_name,
            database: tab.database.clone(),
            sql: tab.edit.text.clone(),
            row_count: 0,
            columns: Vec::new(),
            sample_rows: Vec::new(),
        }
    };

    Some((project_dir, item))
}

fn cell_text(c: CellRef<'_>) -> String {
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

fn status_label(st: Status) -> &'static str {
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

fn format_local_target(t: &Target) -> String {
    let engine = match t.kind {
        Engine::ClickHouse => "ClickHouse",
        Engine::Postgres => "Postgres",
    };
    let mut details = Vec::new();
    match &t.version {
        Some(v) if !v.is_empty() => details.push(format!("{engine} {v}")),
        _ => details.push(engine.to_owned()),
    }
    details.push(status_label(t.status).to_owned());
    if let Some(ep) = t.endpoints.first() {
        details.push(format!("{}:{}", ep.host, ep.port));
    }
    format!("{} ({})", t.display_name, details.join(", "))
}

fn is_system_db(db: &str) -> bool {
    matches!(db, "system" | "information_schema" | "INFORMATION_SCHEMA")
}

fn is_mv_ddl(ddl: &str) -> bool {
    let upper = ddl.to_ascii_uppercase();
    upper.contains("CREATE MATERIALIZED VIEW") || upper.contains("CREATE LIVE VIEW")
}

fn is_external_source_engine(engine: &str) -> bool {
    matches!(
        engine.to_ascii_lowercase().as_str(),
        "kafka"
            | "s3"
            | "s3queue"
            | "postgresql"
            | "materializedpostgresql"
            | "mysql"
            | "materializedmysql"
            | "rabbitmq"
            | "nats"
            | "url"
            | "hdfs"
            | "iceberg"
            | "icebergs3"
            | "deltalake"
            | "mongodb"
            | "azureblobstorage"
            | "azurequeue"
    )
}

fn collect_schema_facts(
    s: &AppState,
    tid: &TargetId,
    ddls: &mut BTreeSet<String>,
    mvs: &mut BTreeSet<String>,
    sources: &mut BTreeSet<String>,
) {
    let Some(ts) = s.schema.targets.get(tid) else {
        return;
    };
    let mut ddl_entries: Vec<(&String, &String)> = ts
        .ddl
        .iter()
        .filter_map(|(k, v)| {
            v.as_ref()
                .ok()
                .filter(|d| !d.trim().is_empty())
                .map(|d| (k, d))
        })
        .collect();
    ddl_entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut ddl_keys = BTreeSet::new();
    for (k, ddl) in ddl_entries {
        ddl_keys.insert(k.clone());
        if is_mv_ddl(ddl) {
            mvs.insert(ddl.trim().to_owned());
        } else {
            ddls.insert(ddl.trim().to_owned());
        }
    }

    for db in ts.catalog.loaded_databases() {
        if is_system_db(&db) {
            continue;
        }
        let Some(objs) = ts.catalog.objects(&db) else {
            continue;
        };
        for table in &objs.tables {
            if is_external_source_engine(&table.engine) {
                let eng = if table.engine_full.is_empty() {
                    &table.engine
                } else {
                    &table.engine_full
                };
                sources.insert(format!("{}.{} (engine: {eng})", table.database, table.name));
            }
            let obj_key = crate::features::schema::state::ddl_key(
                Some(table.kind),
                &table.database,
                Some(&table.name),
            );
            if ddl_keys.contains(&obj_key) {
                continue;
            }
            let eng = if table.engine_full.is_empty() {
                &table.engine
            } else {
                &table.engine_full
            };
            match table.kind {
                ObjectKind::MaterializedView => {
                    let target_note = match &table.mv_target {
                        Some((tdb, ttbl)) => format!(" TO {tdb}.{ttbl}"),
                        None => String::new(),
                    };
                    mvs.insert(format!(
                        "-- Materialized view {}.{}{target_note} (engine: {eng})",
                        table.database, table.name
                    ));
                }
                ObjectKind::Table | ObjectKind::View => {
                    ddls.insert(format!(
                        "-- {} {}.{} (ENGINE = {eng})",
                        if table.kind == ObjectKind::View {
                            "View"
                        } else {
                            "Table"
                        },
                        table.database,
                        table.name
                    ));
                }
                ObjectKind::Dictionary => {}
            }
        }
        for dict in &objs.dicts {
            if !dict.source.trim().is_empty() {
                sources.insert(format!(
                    "Dictionary {db}.{} (source: {})",
                    dict.name,
                    dict.source.trim()
                ));
            }
        }
    }
}

fn collect_bridge_cached_schema(
    s: &AppState,
    tid: &TargetId,
    ddls: &mut BTreeSet<String>,
    mvs: &mut BTreeSet<String>,
    sources: &mut BTreeSet<String>,
) {
    let Some(schema) = s.bridge.provider.cached_any(tid) else {
        return;
    };
    for db in &schema.databases {
        if is_system_db(&db.name) {
            continue;
        }
        for table in &db.tables {
            if is_external_source_engine(&table.engine) {
                sources.insert(format!(
                    "{}.{} (engine: {})",
                    db.name, table.name, table.engine
                ));
            }
            if let Some(ddl) = &table.ddl
                && !ddl.trim().is_empty()
            {
                if table.engine == "MaterializedView" || is_mv_ddl(ddl) {
                    mvs.insert(ddl.trim().to_owned());
                } else {
                    ddls.insert(ddl.trim().to_owned());
                }
            }
        }
    }
}

fn collect_lineage_facts(
    s: &AppState,
    tid: &TargetId,
    ddls: &mut BTreeSet<String>,
    mvs: &mut BTreeSet<String>,
    sources: &mut BTreeSet<String>,
) {
    let Some(data) = s.lineage.data(tid) else {
        return;
    };
    for row in &data.inputs.tables {
        if is_system_db(&row.database) {
            continue;
        }
        if is_external_source_engine(&row.engine) {
            let eng = if row.engine_full.is_empty() {
                &row.engine
            } else {
                &row.engine_full
            };
            sources.insert(format!("{}.{} (engine: {eng})", row.database, row.name));
        }
        if !row.create_table_query.trim().is_empty() {
            if row.engine == "MaterializedView" || is_mv_ddl(&row.create_table_query) {
                mvs.insert(row.create_table_query.trim().to_owned());
            } else {
                ddls.insert(row.create_table_query.trim().to_owned());
            }
        }
    }
    for node in &data.graph.nodes {
        if node.role == wb_lineage::Role::Source {
            let suffix = node
                .engine
                .as_deref()
                .filter(|e| !e.is_empty())
                .map(|e| format!(" [{e}]"))
                .unwrap_or_default();
            sources.insert(format!("{} ({:?}{suffix})", node.label, node.kind));
        }
    }
    for pipe in &data.inputs.clickpipes {
        if let Some(name) = pipe.name.as_deref().filter(|n| !n.is_empty()) {
            let state = pipe.state.as_deref().unwrap_or("unknown");
            sources.insert(format!("ClickPipe {name} ({state})"));
        }
    }
}
