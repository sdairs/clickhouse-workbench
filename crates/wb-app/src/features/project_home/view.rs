//! The UX v2 Project page (`design/07-ux-v2.md`):
//! - Header (`project-home/header`): project folder name, display path, Cloud access pill, and
//!   primary actions (`Promote to Cloud`, `New Agent`, `Open Map`).
//! - Attention banner (`project-home/attention`): shown only when non-empty — unreachable/failed
//!   targets in this project, failed jobs, Cloud API rate-limit pause notice, and recent agent
//!   `clickhousectl` change markers from `s.bridge.hook_activity` (D-22 Layer 3).
//! - Section switcher (`Overview` | `Saved queries` | `Cloud access`).

use std::path::Path;
use std::time::Duration;

use rune::{Cx, El, ScrollSpec, TextCase, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, SegmentedControl};
use uuid::Uuid;
use wb_chctl::models::saved_query::SavedQueryItem;
use wb_core::history::HistoryEntry;
use wb_core::projects::ProjectId;
use wb_core::{Engine, JobId, JobState, Location, Protocol, RefreshKind, Status, Target, TargetId};

use super::cloud_access::{self, CloudAccessLevel};
use super::{
    Feedback, ProjectPage, Section, display_path, effective_org_id, org_display_name,
    pinned_org_id, project_folder_name,
};
use crate::feature::ViewCtx;
use crate::features::agents::{
    build_promote_to_cloud_context, default_harness_id, ensure_registered, send_to_agent,
};
use crate::features::bridge::AgentChangeMarker;
use crate::features::cloud_auth::chip;
use crate::features::env_tags::badge;
use crate::features::fleet::cards::{part, select_target};
use crate::features::fleet::rows::{counts, shown_status};
use crate::features::history::saved::ListState;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::features::terminal::profiles::ProfileId;
use crate::features::{
    cloud_postgres, cloud_services, history, jobs, live, local_lifecycle, local_postgres,
    local_servers, map, query, terminal,
};
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::{self, StatusHue};

/// Maximum recent agent `clickhousectl` change markers surfaced in the attention banner.
const MAX_AGENT_MARKERS: usize = 5;

/// Severity level for Project Home attention items.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AttentionSeverity {
    Critical,
    Warning,
    Info,
}

/// What clicking an attention item's action button does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttentionAction {
    OpenTarget(TargetId),
    OpenJob(JobId),
    RetryRateLimit,
    OpenAgentSession {
        session_key: String,
        is_cloud: bool,
        org: Option<String>,
    },
}

/// One aggregated attention item for a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttentionItem {
    /// Element-key segment (contains no `/`).
    pub key: String,
    pub severity: AttentionSeverity,
    pub text: String,
    pub action: AttentionAction,
}

/// Whether `target_id` belongs to `project_path` (either local in `project_path` or a Cloud
/// service in `org`).
pub fn target_belongs_to_project(
    target_id: &TargetId,
    project_path: &Path,
    org: Option<&str>,
) -> bool {
    match target_id {
        TargetId::LocalClickHouse { project, .. } | TargetId::LocalPostgres { project, .. } => {
            project == project_path
        }
        TargetId::CloudService { org: o, .. } | TargetId::CloudPostgres { org: o, .. } => {
            org.is_some_and(|want| want == o.as_str())
        }
        TargetId::Remote { .. } => false,
    }
}

fn target_in_project(t: &Target, project_path: &Path, org: Option<&str>) -> bool {
    if target_belongs_to_project(&t.id, project_path, org) {
        return true;
    }
    matches!(&t.location, Location::Local { project } if project == project_path)
}

fn marker_matches_project(
    s: &AppState,
    session_key: &str,
    marker: &AgentChangeMarker,
    project_path: &Path,
) -> bool {
    if let Some(cwd) = marker.cwd.as_deref() {
        return cwd == project_path || cwd.starts_with(project_path);
    }
    if let Some(term) = s
        .terminal
        .sessions
        .iter()
        .find(|t| t.id.key() == session_key)
    {
        return term.cwd == project_path
            || term.cwd.starts_with(project_path)
            || term.current_cwd() == project_path
            || term.current_cwd().starts_with(project_path);
    }
    s.projects.active_path() == Some(project_path)
}

/// Aggregates attention items scoped to `project_path`:
/// 1. Unreachable, failed, or degraded targets belonging to this project.
/// 2. Failed or unknown jobs scoped to this project.
/// 3. Cloud API rate-limit pause notice (`s.services.budget_retry_in()`).
/// 4. Recent agent `clickhousectl` change markers from `s.bridge.hook_activity` (D-22 Layer 3).
pub fn collect_attention(s: &AppState, project_path: &Path) -> Vec<AttentionItem> {
    let mut items = Vec::new();
    let org = effective_org_id(s, project_path);

    // 1. Unreachable / failed / degraded targets in this project.
    let mut targets: Vec<&Target> = s
        .inventory
        .store
        .iter()
        .filter(|t| target_in_project(t, project_path, org.as_deref()))
        .collect();
    targets.sort_by(|a, b| a.id.cmp(&b.id));
    for t in targets {
        let st = shown_status(s, t);
        let msg = match st {
            Status::Failed => Some(format!("{} failed", t.display_name)),
            Status::Unreachable => Some(format!("{} is unreachable", t.display_name)),
            Status::Degraded => {
                let raw = t
                    .facts
                    .cloud_state
                    .as_deref()
                    .or(t.facts.raw_state.as_deref())
                    .unwrap_or("degraded");
                Some(format!("{} is {raw}", t.display_name))
            }
            _ => None,
        };
        if let Some(text) = msg {
            items.push(AttentionItem {
                key: format!("target-{}", part(&t.id.key())),
                severity: AttentionSeverity::Critical,
                text,
                action: AttentionAction::OpenTarget(t.id.clone()),
            });
        }
    }

    // 2. Failed or unknown jobs belonging to this project.
    for j in s.jobs.runner.jobs() {
        let text = match &j.state {
            JobState::Failed { error, .. } => {
                if error.message.trim().is_empty() {
                    format!("{} failed", j.spec.title)
                } else {
                    format!("{} failed: {}", j.spec.title, error.message.trim())
                }
            }
            JobState::Unknown { .. } => format!("{} needs a re-check", j.spec.title),
            _ => continue,
        };
        let target_match = j
            .spec
            .target
            .as_deref()
            .and_then(TargetId::from_key)
            .map(|tid| target_belongs_to_project(&tid, project_path, org.as_deref()));
        let cwd_match = j
            .spec
            .steps
            .iter()
            .any(|st| st.inv().cwd.as_deref() == Some(project_path));
        let other_cwd = j.spec.steps.iter().any(|st| {
            st.inv()
                .cwd
                .as_deref()
                .is_some_and(|cwd| cwd != project_path)
        });
        let belongs = match target_match {
            Some(b) => b,
            None => cwd_match || !other_cwd,
        };
        if belongs {
            items.push(AttentionItem {
                key: format!("job-{}", j.id.0),
                severity: AttentionSeverity::Critical,
                text,
                action: AttentionAction::OpenJob(j.id),
            });
        }
    }

    // 3. Cloud API rate-limit pause notice.
    if let Some(secs) = s.services.budget_retry_in() {
        items.push(AttentionItem {
            key: "cloud-rate-limit".to_owned(),
            severity: AttentionSeverity::Warning,
            text: chip::rate_limited_text(secs),
            action: AttentionAction::RetryRateLimit,
        });
    }

    // 4. Recent agent `clickhousectl` change markers from `s.bridge.hook_activity` (D-22 Layer 3).
    let mut markers: Vec<(u64, String, &AgentChangeMarker)> = Vec::new();
    for (sid, act) in &s.bridge.hook_activity {
        for m in &act.recent_chctl_changes {
            if marker_matches_project(s, &sid.0, m, project_path) {
                markers.push((m.timestamp_ms, sid.0.clone(), m));
            }
        }
    }
    markers.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (idx, (ts, sid, m)) in markers.into_iter().take(MAX_AGENT_MARKERS).enumerate() {
        let is_cloud = m
            .chctl_args
            .first()
            .is_some_and(|a| a.eq_ignore_ascii_case("cloud"));
        let (severity, text) = match m.exit_status {
            Some(code) if code != 0 => (
                AttentionSeverity::Warning,
                format!("Agent command `{}` exited {code}", m.command),
            ),
            _ => (
                AttentionSeverity::Info,
                format!("Agent ran `{}`", m.command),
            ),
        };
        items.push(AttentionItem {
            key: format!("agent-{}-{ts}-{idx}", part(&sid)),
            severity,
            text,
            action: AttentionAction::OpenAgentSession {
                session_key: sid,
                is_cloud,
                org: org.clone(),
            },
        });
    }

    items.sort_by_key(|a| a.severity);
    items
}

/// Launches the default agent harness in `project_path` (opening the terminal dock).
pub fn launch_agent_in(s: &mut AppState, project_path: &Path) {
    ensure_registered(s);
    let mut harness = default_harness_id(s);
    if s.terminal
        .profiles
        .get(&ProfileId::new(harness.as_str()))
        .is_none()
    {
        harness = "claude-code".to_owned();
    }
    terminal::dock::new_session_in(s, ProfileId::new(harness), project_path.to_path_buf());
    s.agents.generation += 1;
}

/// Triggers Promote to Cloud handoff (D-21) for `project_path`.
pub fn promote_to_cloud(s: &mut AppState, pid: &ProjectId, project_path: &Path) {
    let item = build_promote_to_cloud_context(s, project_path);
    if let Err(e) = send_to_agent(s, project_path, item) {
        if let Some(page) = s.project_home.page_mut(pid) {
            page.feedback = Some(Feedback::Error(e.clone()));
        }
        s.project_home.toast_seq += 1;
        let seq = s.project_home.toast_seq;
        s.toasts.push(ToastSpec {
            key: format!("project_home-promote-{seq}"),
            title: "Could not send promotion context to agent".to_owned(),
            body: Some(e),
            kind: ToastKind::Failure,
            action: None,
        });
    }
    s.project_home.changed();
}

/// Opens a new query tab targeting `target_id`.
fn open_query_for(s: &mut AppState, target_id: &TargetId) {
    s.query.active_target = Some(target_id.clone());
    query::new_tab(s);
}

/// Refreshes local project inventory and (if pinned/active) Cloud services for `project_path`.
fn refresh_project(s: &mut AppState, project_path: &Path) {
    s.inventory
        .scheduler
        .refresh_now(&RefreshKind::LocalProject(project_path.to_path_buf()));
    if let Some(org) = effective_org_id(s, project_path) {
        s.inventory
            .scheduler
            .refresh_now(&RefreshKind::CloudServices { org: org.clone() });
        s.inventory
            .scheduler
            .refresh_now(&RefreshKind::CloudPostgres { org });
    }
}

/// Main tab view entry point (`TabSpec::view`).
pub fn view(s: &AppState, tab: TabId, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some((pid, page)) = s.project_home.page_for_tab(tab) else {
        return col()
            .key("project-home/tab")
            .w_full()
            .h_full()
            .padding(20.0)
            .child(
                text("This tab has no project.")
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
            );
    };
    let pid = pid.clone();

    let mut body = col()
        .w_full()
        .padding(20.0)
        .gap(16.0)
        .child(header(s, &pid, page, vcx));

    let attention_items = collect_attention(s, &page.path);
    if !attention_items.is_empty() {
        body = body.child(attention_banner(&page.path, &attention_items, vcx));
    }

    body = body.child(section_switcher(&pid, page.section, k));

    let content = match page.section {
        Section::Overview => overview_section(s, &pid, page, vcx),
        Section::SavedQueries => saved_queries_section(s, page, vcx),
        Section::CloudAccess => cloud_access::view(s, &pid, page, vcx),
    };
    body = body.child(content);

    col()
        .key("project-home/tab")
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(body)
}

fn header(s: &AppState, pid: &ProjectId, page: &ProjectPage, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let folder_name = project_folder_name(&page.path);
    let path_display = display_path(s, &page.path);
    let level = cloud_access::classify_cloud_access(s, &page.path);

    let pid_pill = pid.clone();
    let pill = cloud_access_pill(level, pid_pill, vcx);

    let pid_promote = pid.clone();
    let path_promote = page.path.clone();
    let promote_btn = Button::new("Promote to Cloud")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            promote_to_cloud(s, &pid_promote, &path_promote);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key("project-home/action/promote-to-cloud");

    let path_agent = page.path.clone();
    let agent_btn = Button::new("New Agent")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            launch_agent_in(s, &path_agent);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key("project-home/action/new-agent");

    let map_btn = Button::new("Open Map")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
            map::open(s);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key("project-home/action/open-map");

    let title_block = col()
        .gap(2.0)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .flex_wrap()
                .child(
                    text(folder_name)
                        .key("project-home/title")
                        .role("heading")
                        .font(k.ty.body_medium)
                        .color(k.c.text_strong),
                )
                .child(pill),
        )
        .child(
            text(path_display)
                .key("project-home/path")
                .font(k.ty.small)
                .color(k.c.text_muted),
        );

    row()
        .key("project-home/header")
        .w_full()
        .gap(12.0)
        .center_y()
        .flex_wrap()
        .child(title_block)
        .child(spacer())
        .child(
            row()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(promote_btn)
                .child(agent_btn)
                .child(map_btn),
        )
}

fn cloud_access_pill(level: CloudAccessLevel, pid: ProjectId, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let label = level.label();
    let hue = level.hue();
    let tokens = th.t;
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .help("Open Cloud access settings for this project")
        .label_with(move |font, ink| {
            row()
                .gap(6.0)
                .center_y()
                .child(theme::status_dot(tokens, hue, false))
                .child(text(label).font(font).color(ink))
        })
        .on_press(move |s: &mut AppState| {
            if let Some(p) = s.project_home.page_mut(&pid) {
                p.section = Section::CloudAccess;
            }
            s.project_home.changed();
        })
        .build(k)
        .key("project-home/cloud-pill")
}

fn section_switcher(pid: &ProjectId, current: Section, k: &Kit) -> El {
    let labels: Vec<&str> = Section::ALL.iter().map(|s| s.title()).collect();
    let pid_c = pid.clone();
    SegmentedControl::new(&labels, Some(current.index()))
        .label("Project sections")
        .fit()
        .on_pick(move |s: &mut AppState, i: usize, tx: &mut Tx| {
            if let Some(p) = s.project_home.page_mut(&pid_c) {
                p.section = Section::from_index(i);
            }
            s.project_home.changed();
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key("project-home/sections")
}

fn attention_banner(project_path: &Path, items: &[AttentionItem], vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let mut list = col()
        .key("project-home/attention")
        .role("list")
        .label("Project attention")
        .w_full()
        .padding(8.0)
        .gap(4.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted);

    list = list.child(
        text("Attention")
            .role("heading")
            .text_case(TextCase::Uppercase)
            .font(k.ty.text_xsmall_medium)
            .color(k.c.text_muted)
            .px(4.0),
    );

    for item in items {
        let hue = match item.severity {
            AttentionSeverity::Critical => StatusHue::Failed,
            AttentionSeverity::Warning => StatusHue::Transition,
            AttentionSeverity::Info => StatusHue::Running,
        };
        let key = format!("project-home/attention/{}", item.key);
        let btn_label = match &item.action {
            AttentionAction::OpenTarget(_) => "Show",
            AttentionAction::OpenJob(_) => "Open job",
            AttentionAction::RetryRateLimit => "Retry now",
            AttentionAction::OpenAgentSession { .. } => "Refresh",
        };
        let act = item.action.clone();
        let proj = project_path.to_path_buf();
        let btn = Button::new(btn_label)
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                run_attention_action(s, &proj, &act, tx);
            })
            .build(k)
            .key(format!("{key}/action"));

        list = list.child(
            row()
                .key(key)
                .role("listitem")
                .label(item.text.clone())
                .w_full()
                .min_h(28.0)
                .px(6.0)
                .gap(8.0)
                .center_y()
                .radius(k.radius.md)
                .child(theme::status_dot(th.t, hue, false))
                .child(
                    text(item.text.clone())
                        .font(k.ty.ui)
                        .color(match item.severity {
                            AttentionSeverity::Info => k.c.text_muted,
                            _ => k.c.text_base,
                        })
                        .truncate()
                        .help_when_truncated(item.text.clone())
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .a11y_hidden(),
                )
                .child(btn),
        );
    }

    list
}

fn run_attention_action(
    s: &mut AppState,
    project_path: &Path,
    action: &AttentionAction,
    tx: &mut Tx,
) {
    match action {
        AttentionAction::OpenTarget(tid) => {
            select_target(s, tid);
            match tid {
                TargetId::CloudService { .. } => {
                    cloud_services::page::open(s, tid);
                }
                TargetId::CloudPostgres { .. } => {
                    cloud_postgres::page::open(s, tid);
                }
                _ => {
                    s.shell.sidebar.set_open(true);
                }
            }
            s.shell.sync();
        }
        AttentionAction::OpenJob(id) => {
            jobs::select(s, *id);
            jobs::open_dock(s);
        }
        AttentionAction::RetryRateLimit => {
            s.services.budget.retry_now();
        }
        AttentionAction::OpenAgentSession {
            session_key,
            is_cloud,
            org,
        } => {
            if *is_cloud {
                if let Some(o) = org {
                    s.inventory
                        .scheduler
                        .refresh_now(&RefreshKind::CloudServices { org: o.clone() });
                    s.inventory
                        .scheduler
                        .refresh_now(&RefreshKind::CloudPostgres { org: o.clone() });
                }
            } else {
                s.inventory
                    .scheduler
                    .refresh_now(&RefreshKind::LocalProject(project_path.to_path_buf()));
            }
            if let Some(tid) = s
                .terminal
                .sessions
                .iter()
                .find(|t| t.id.key() == *session_key)
                .map(|t| t.id)
            {
                terminal::dock::activate(s, tid);
            }
        }
    }
    tx.wake_after(Duration::ZERO);
}

fn overview_section(
    s: &AppState,
    pid: &ProjectId,
    page: &ProjectPage,
    vcx: &mut ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let path_refresh = page.path.clone();
    let status_bar = row()
        .key("project-home/overview/status")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(live::indicator::view(s, vcx))
        .child(spacer())
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    refresh_project(s, &path_refresh);
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key("project-home/overview/refresh"),
        );

    col()
        .key("project-home/overview")
        .w_full()
        .gap(14.0)
        .child(status_bar)
        .child(local_servers_card(s, page, vcx))
        .child(cloud_services_card(s, pid, page, vcx))
}

fn local_targets_for<'a>(s: &'a AppState, project_path: &Path) -> Vec<&'a Target> {
    let here: Vec<&Target> = s
        .inventory
        .store
        .iter()
        .filter(|t| local_servers::rows::project_of(t) == Some(project_path))
        .collect();
    let mut out = Vec::new();
    for engine in [Engine::ClickHouse, Engine::Postgres] {
        let mut mine: Vec<&Target> = here.iter().copied().filter(|t| t.kind == engine).collect();
        local_servers::rows::sort(&mut mine);
        out.extend(mine);
    }
    out
}

fn local_servers_card(s: &AppState, page: &ProjectPage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let targets = local_targets_for(s, &page.path);
    let summary = counts(s, &targets).join(" · ");

    let path_ch = page.path.clone();
    let start_ch = Button::new("+ Start ClickHouse")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| {
            local_lifecycle::start::open(s, path_ch.clone(), None);
        })
        .build(k)
        .key("project-home/overview/local/start-ch");

    let path_pg = page.path.clone();
    let start_pg = Button::new("+ Start Postgres")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| {
            local_postgres::start::open(s, path_pg.clone());
        })
        .build(k)
        .key("project-home/overview/local/start-pg");

    let mut header_row = row().w_full().gap(8.0).center_y().flex_wrap().child(
        text("Local servers")
            .role("heading")
            .font(k.ty.ui_medium)
            .color(k.c.text_strong),
    );
    if !summary.is_empty() {
        header_row = header_row.child(text(summary).font(k.ty.small).color(k.c.text_faint));
    }
    header_row = header_row.child(spacer()).child(start_ch).child(start_pg);

    let mut card = col()
        .key("project-home/overview/local")
        .role("group")
        .label("Local servers")
        .w_full()
        .padding(14.0)
        .gap(8.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(header_row);

    if targets.is_empty() {
        card = card.child(
            text(
                "No local ClickHouse or Postgres servers in this project yet. Start one above \
                 to query locally.",
            )
            .key("project-home/overview/local/empty")
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap(),
        );
    } else {
        for t in targets {
            card = card.child(local_server_row(s, t, &page.path, vcx));
        }
    }

    card
}

fn local_server_row(s: &AppState, t: &Target, project_path: &Path, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = format!("project-home/overview/local/row/{}", part(&t.id.key()));
    let overlay = local_servers::rows::job_overlay(s, &t.id);
    let busy = overlay.is_some();
    let status = if busy {
        local_servers::rows::row_status(t, overlay.as_ref())
    } else {
        shown_status(s, t)
    };
    let (hue, pulse) = local_servers::rows::status_hue(status);
    let detail = match (&overlay, t.kind) {
        (Some(o), _) => o.label.clone(),
        (None, Engine::Postgres) => local_postgres::rows::detail_at(s, t),
        (None, Engine::ClickHouse) => {
            let mut parts = Vec::new();
            if let Some(v) = t.version.as_deref().filter(|v| !v.is_empty()) {
                parts.push(local_servers::rows::short_version(v));
            }
            if status == Status::Running
                && let Some(port) = local_servers::rows::port(t, Protocol::Http)
            {
                parts.push(format!(":{port}"));
            }
            if parts.is_empty() {
                local_servers::rows::status_word(status).to_owned()
            } else {
                parts.join(" · ")
            }
        }
    };

    let mut r = row()
        .key(key.clone())
        .role("listitem")
        .label(t.display_name.clone())
        .w_full()
        .min_h(34.0)
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .child(theme::status_dot(th.t, hue, pulse))
        .child(
            text(t.display_name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .truncate()
                .shrink(),
        );

    if t.kind == Engine::Postgres {
        r = r.child(small_pill(k, "PG"));
    }
    if let Some(b) = badge::row_badge(&key, t.env.as_ref(), th) {
        r = r.child(b);
    }
    if !detail.is_empty() {
        r = r.child(text(detail).font(k.ty.small).color(k.c.text_faint));
    }
    r = r.child(spacer());

    if t.kind == Engine::ClickHouse && status == Status::Running {
        let tid = t.id.clone();
        r = r.child(
            Button::new("Query")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| open_query_for(s, &tid))
                .build(k)
                .key(format!("{key}/query")),
        );
    }

    if !busy {
        match (t.kind, status) {
            (Engine::ClickHouse, Status::Stopped) => {
                let tid = t.id.clone();
                r = r.child(
                    Button::new("Start")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            local_lifecycle::start::one_click(s, &tid);
                        })
                        .build(k)
                        .key(format!("{key}/start")),
                );
            }
            (Engine::ClickHouse, Status::Running) => {
                let target_c = t.clone();
                r = r.child(
                    Button::new("Stop")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            local_lifecycle::stop::stop(s, &target_c);
                        })
                        .build(k)
                        .key(format!("{key}/stop")),
                );
            }
            (Engine::Postgres, Status::Stopped) => {
                let proj = project_path.to_path_buf();
                let pre = local_postgres::rows::name_major(t);
                r = r.child(
                    Button::new("Start")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            local_postgres::start::open(s, proj.clone());
                            if let (Some((name, major)), Some(d)) =
                                (&pre, s.local_postgres.start.as_mut())
                            {
                                d.name = rune::TextEdit::new(name);
                                d.major = local_postgres::start::MAJORS
                                    .iter()
                                    .position(|m| *m == major.as_str())
                                    .unwrap_or(0);
                            }
                        })
                        .build(k)
                        .key(format!("{key}/start")),
                );
            }
            (Engine::Postgres, Status::Running) => {
                let target_c = t.clone();
                r = r.child(
                    Button::new("Stop")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            local_postgres::actions::stop(s, &target_c);
                        })
                        .build(k)
                        .key(format!("{key}/stop")),
                );
            }
            _ => {}
        }
    }

    r
}

fn cloud_services_card(s: &AppState, pid: &ProjectId, page: &ProjectPage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let pinned = pinned_org_id(s, &page.path);
    let org_id = effective_org_id(s, &page.path);

    let pid_access = pid.clone();
    let access_btn = Button::new("Cloud access")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| {
            if let Some(p) = s.project_home.page_mut(&pid_access) {
                p.section = Section::CloudAccess;
            }
            s.project_home.changed();
        })
        .build(k)
        .key("project-home/overview/cloud/access");

    let Some(org_id) = org_id else {
        return col()
            .key("project-home/overview/cloud")
            .role("group")
            .label("Cloud services")
            .w_full()
            .padding(14.0)
            .gap(8.0)
            .radius(k.radius.lg)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_muted)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .child(
                        text("Cloud services")
                            .role("heading")
                            .font(k.ty.ui_medium)
                            .color(k.c.text_strong),
                    )
                    .child(spacer())
                    .child(access_btn),
            )
            .child(
                text(
                    "No ClickHouse Cloud organization is pinned to this project yet. Open Cloud \
                     access to sign in or pin an organization.",
                )
                .key("project-home/overview/cloud/empty")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
            );
    };

    let org_name = org_display_name(s, &org_id);
    let mut services: Vec<&Target> =
        cloud_services::rows::ordered(s.inventory.store.iter(), &org_id)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
    services.extend(
        cloud_postgres::rows::ordered(
            s.inventory.store.iter(),
            &org_id,
            &s.cloud_postgres.replica_of,
        )
        .into_iter()
        .map(|(_, t)| t),
    );
    let summary = counts(s, &services).join(" · ");

    let mut header_row = row().w_full().gap(8.0).center_y().flex_wrap().child(
        text(format!("Cloud · {org_name}"))
            .role("heading")
            .font(k.ty.ui_medium)
            .color(k.c.text_strong),
    );
    if pinned.is_some() {
        header_row = header_row.child(small_pill(k, "pinned"));
    }
    if !summary.is_empty() {
        header_row = header_row.child(text(summary).font(k.ty.small).color(k.c.text_faint));
    }
    header_row = header_row.child(spacer()).child(access_btn);

    let mut card = col()
        .key("project-home/overview/cloud")
        .role("group")
        .label(format!("Cloud · {org_name}"))
        .w_full()
        .padding(14.0)
        .gap(8.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(header_row);

    if services.is_empty() {
        card = card.child(
            text(format!("No Cloud services loaded for {org_name}."))
                .key("project-home/overview/cloud/empty")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        );
    } else {
        for t in services {
            card = card.child(cloud_service_row(t, vcx));
        }
    }

    card
}

fn cloud_service_row(t: &Target, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = format!("project-home/overview/cloud/row/{}", part(&t.id.key()));
    let (hue, pulse) = cloud_services::rows::status_hue(t);
    let detail = match t.kind {
        Engine::Postgres => cloud_postgres::status::row_detail(t),
        Engine::ClickHouse => cloud_services::rows::row_detail(t),
    };

    let mut r = row()
        .key(key.clone())
        .role("listitem")
        .label(t.display_name.clone())
        .w_full()
        .min_h(34.0)
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .child(theme::status_dot(th.t, hue, pulse))
        .child(
            text(t.display_name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .truncate()
                .shrink(),
        );

    if t.kind == Engine::Postgres {
        r = r.child(small_pill(k, "PG"));
    }
    if let Some(b) = badge::row_badge(&key, t.env.as_ref(), th) {
        r = r.child(b);
    }
    if !detail.is_empty() {
        r = r.child(text(detail).font(k.ty.small).color(k.c.text_faint));
    }
    r = r.child(spacer());

    if t.kind == Engine::ClickHouse {
        let tid = t.id.clone();
        r = r.child(
            Button::new("Query")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| open_query_for(s, &tid))
                .build(k)
                .key(format!("{key}/query")),
        );
    }

    let open_id = t.id.clone();
    r = r.child(
        Button::new("Open")
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                select_target(s, &open_id);
                match open_id {
                    TargetId::CloudService { .. } => {
                        cloud_services::page::open(s, &open_id);
                    }
                    TargetId::CloudPostgres { .. } => {
                        cloud_postgres::page::open(s, &open_id);
                    }
                    _ => {}
                }
                s.shell.sync();
                tx.wake_after(Duration::ZERO);
            })
            .build(k)
            .key(format!("{key}/open")),
    );

    r
}

/// Returns whether a Cloud saved query has a published Query API endpoint, checking both
/// `s.connections.views` (`QueryApiEndpointList`) and `item.extra` metadata fields.
pub fn saved_query_has_api_endpoint(
    s: &AppState,
    service_target: &TargetId,
    item: &SavedQueryItem,
) -> bool {
    if let Some(view) = s.connections.views.get(service_target)
        && let Some(Ok(list)) = &view.cloud.saved
        && list.endpoints().iter().any(|ep| {
            ep.id.as_deref() == Some(item.id.as_str())
                || (!ep.name.is_empty() && ep.name == item.name)
        })
    {
        return true;
    }
    item.extra
        .get("published")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
        || item
            .extra
            .get("queryEndpoint")
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))
        || item
            .extra
            .get("apiEndpoint")
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))
        || item
            .extra
            .get("endpoint")
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))
}

fn saved_queries_section(s: &AppState, page: &ProjectPage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let org = effective_org_id(s, &page.path);

    let mut cloud_services_in_project: Vec<(String, String, String, TargetId)> = Vec::new();
    if let Some(org_id) = &org {
        for (_, t) in cloud_services::rows::ordered(s.inventory.store.iter(), org_id) {
            if let TargetId::CloudService { org: o, id } = &t.id {
                cloud_services_in_project.push((
                    o.clone(),
                    id.clone(),
                    t.display_name.clone(),
                    t.id.clone(),
                ));
            }
        }
    }

    let mut cloud_rows: Vec<El> = Vec::new();
    let mut unloaded_services: Vec<(String, String, String)> = Vec::new();

    for (org_id, service_id, service_name, tid) in &cloud_services_in_project {
        match s.history.saved.lists.get(service_id) {
            Some(ListState::Ready { items, .. }) => {
                for item in items {
                    let published = saved_query_has_api_endpoint(s, tid, item);
                    cloud_rows.push(cloud_saved_query_row(
                        org_id,
                        service_id,
                        service_name,
                        item,
                        published,
                        k,
                    ));
                }
            }
            Some(ListState::Loading) => {
                cloud_rows.push(
                    text(format!("Loading saved queries for {service_name}…"))
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                );
            }
            Some(ListState::Failed(err)) => {
                let (o, sv) = (org_id.clone(), service_id.clone());
                cloud_rows.push(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(format!(
                                "Couldn't load saved queries for {service_name}: {}",
                                err.message
                            ))
                            .font(k.ty.small)
                            .color(k.c.danger.fg)
                            .wrap()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                        )
                        .child(
                            Button::new("Retry")
                                .variant(ButtonVariant::GhostMuted)
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut AppState| {
                                    history::saved::refresh(s, &o, &sv)
                                })
                                .build(k),
                        ),
                );
            }
            None => {
                unloaded_services.push((org_id.clone(), service_id.clone(), service_name.clone()));
            }
        }
    }

    let mut pinned: Vec<&HistoryEntry> = s
        .history
        .entries
        .iter()
        .filter(|e| e.pinned && target_belongs_to_project(&e.target, &page.path, org.as_deref()))
        .collect();
    pinned.sort_by_key(|a| std::cmp::Reverse(a.ts));

    let has_cloud = !cloud_rows.is_empty() || !unloaded_services.is_empty();
    let has_pinned = !pinned.is_empty();

    let mut container = col().key("project-home/saved-queries").w_full().gap(14.0);

    if has_cloud {
        let mut card = col()
            .key("project-home/saved-queries/cloud")
            .role("group")
            .label("Cloud saved queries")
            .w_full()
            .padding(14.0)
            .gap(8.0)
            .radius(k.radius.lg)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_muted)
            .child(
                text("Cloud saved queries")
                    .role("heading")
                    .font(k.ty.ui_medium)
                    .color(k.c.text_strong),
            );
        for r in cloud_rows {
            card = card.child(r);
        }
        for (o, sv, name) in unloaded_services {
            let sv_key = part(&sv);
            card = card.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(format!("Saved queries for {name} haven't been loaded yet."))
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    )
                    .child(
                        Button::new("Load")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut AppState| history::saved::refresh(s, &o, &sv))
                            .build(k)
                            .key(format!("project-home/saved/load/{sv_key}")),
                    ),
            );
        }
        container = container.child(card);
    }

    if has_pinned {
        let mut card = col()
            .key("project-home/saved-queries/pinned")
            .role("group")
            .label("Pinned history queries")
            .w_full()
            .padding(14.0)
            .gap(8.0)
            .radius(k.radius.lg)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_muted)
            .child(
                text("Pinned queries")
                    .role("heading")
                    .font(k.ty.ui_medium)
                    .color(k.c.text_strong),
            );
        for entry in pinned {
            card = card.child(pinned_history_row(s, entry, k));
        }
        container = container.child(card);
    }

    if !has_cloud && !has_pinned {
        let first_ch = local_targets_for(s, &page.path)
            .into_iter()
            .find(|t| t.kind == Engine::ClickHouse)
            .map(|t| t.id.clone());
        container = container.child(
            col()
                .key("project-home/saved/empty")
                .role("group")
                .label("No saved queries")
                .w_full()
                .padding(18.0)
                .gap(10.0)
                .radius(k.radius.lg)
                .fill(k.c.layer_01)
                .border(1.0, k.c.border_muted)
                .child(
                    text("No saved queries in this project yet")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_strong),
                )
                .child(
                    text(
                        "Pin statements in Query History or save queries to a Cloud service in \
                         this project to access them here.",
                    )
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .wrap(),
                )
                .child(
                    row().child(
                        Button::new("New query tab")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut AppState| {
                                if let Some(tid) = &first_ch {
                                    open_query_for(s, tid);
                                } else {
                                    query::new_tab(s);
                                }
                            })
                            .build(k)
                            .key("project-home/saved/new-query"),
                    ),
                ),
        );
    }

    container
}

fn cloud_saved_query_row(
    org: &str,
    service: &str,
    service_name: &str,
    item: &SavedQueryItem,
    published_api: bool,
    k: &Kit,
) -> El {
    let key = format!(
        "project-home/saved/cloud/{}/{}",
        part(service),
        part(&item.id)
    );
    let db = item.database.as_deref().unwrap_or("default");
    let (o, sv, id) = (org.to_owned(), service.to_owned(), item.id.clone());

    let mut title_row = row().gap(8.0).center_y().child(
        text(item.name.clone())
            .font(k.ty.ui_medium)
            .color(k.c.text_strong)
            .truncate()
            .shrink(),
    );
    if published_api {
        title_row = title_row.child(api_badge(k, format!("{key}/api-badge")));
    }

    let r = row()
        .key(key)
        .role("listitem")
        .label(format!("{} · {service_name}", item.name))
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .on_press(move |s: &mut AppState| history::saved::open(s, &o, &sv, &id))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(title_row)
                .child(
                    text(format!("{service_name} · {db}"))
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        )
        .child(text("Open →").font(k.ty.small).color(k.c.text_muted));
    k.interactive(r)
}

fn pinned_history_row(s: &AppState, entry: &HistoryEntry, k: &Kit) -> El {
    let key = format!("project-home/saved/pinned/{}", entry.id);
    let id: Uuid = entry.id;
    let first_line = entry
        .sql
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("(empty query)")
        .to_owned();
    let target = history::target_name(s, entry);
    let subtitle = match &entry.database {
        Some(db) if !db.is_empty() => format!("{target} · {db}"),
        _ => target,
    };

    let r = row()
        .key(key)
        .role("listitem")
        .label(first_line.clone())
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .on_press(move |s: &mut AppState| {
            history::open(s, id);
        })
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(first_line)
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(text(subtitle).font(k.ty.small).color(k.c.text_faint)),
        )
        .child(small_pill(k, "Pinned"))
        .child(text("Open →").font(k.ty.small).color(k.c.text_muted));
    k.interactive(r)
}

fn small_pill(k: &Kit, label: &str) -> El {
    row()
        .a11y_hidden()
        .h(18.0)
        .px(6.0)
        .center()
        .radius(9.0)
        .fill(k.c.layer_03)
        .child(
            text(label.to_owned())
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
}

fn api_badge(k: &Kit, key: String) -> El {
    row()
        .key(key)
        .role("status")
        .label("Published API endpoint")
        .h(18.0)
        .px(6.0)
        .center()
        .radius(4.0)
        .fill(k.c.info.bg)
        .border(1.0, k.c.info.border)
        .child(
            text("API")
                .font(k.ty.small_medium)
                .color(k.c.info.fg)
                .a11y_hidden(),
        )
}
