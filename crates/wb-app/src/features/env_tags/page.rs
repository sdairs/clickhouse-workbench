//! The "Environments" tab: every target in the inventory with its tag badge or suggestion and a
//! "Set environment…" button, grouped Local / Cloud / Remote, and the inspector for a selected
//! row (the picker and what the tag means for the safety policy). It is where tags are managed
//! until the sidebar rows (WB-012, WB-017, WB-021) carry the same badge and menu.

use rune::{Cx, El, ScrollSpec, col, el, row, text};
use wb_core::{ActionKind, Confirmation, Location, SafetyPolicy, Status, Target, TargetId};

use crate::feature::{CloseVerdict, Inspector, Selection, TabTitle, ViewCtx};
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::{self, StatusHue};

use super::{badge, menu, picker, suggest_ui};

pub const KIND: &str = "env_tags";
const FEATURE: &str = "env_tags";

/// A row's key: `env_tags/row/<target key>`.
pub fn row_key(id: &TargetId) -> String {
    format!("env_tags/row/{}", id.key())
}

pub fn title(_: &AppState, _: TabId) -> TabTitle {
    TabTitle::new("Environments")
}

pub fn save(_: &AppState, _: TabId) -> Option<serde_json::Value> {
    Some(serde_json::json!({}))
}

pub fn restore(_: &mut AppState, _: TabId, _: &serde_json::Value) -> bool {
    true
}

pub fn close(_: &mut AppState, _: TabId) -> CloseVerdict {
    CloseVerdict::Close
}

/// The status dot's hue (02-ux status vocabulary).
pub fn status_hue(st: Status) -> (StatusHue, bool) {
    match st {
        Status::Running => (StatusHue::Running, false),
        Status::Idle => (StatusHue::Transition, false),
        Status::Starting | Status::Stopping | Status::Awaking | Status::Provisioning => {
            (StatusHue::Transition, true)
        }
        Status::Stopped => (StatusHue::Stopped, false),
        Status::Failed | Status::Unreachable | Status::Degraded => (StatusHue::Failed, false),
        Status::Unknown => (StatusHue::Unknown, false),
    }
}

fn status_word(st: Status) -> &'static str {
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

/// "ClickHouse · acme", "Cloud · aws eu-west-1", "Remote · k8s".
fn detail(t: &Target) -> String {
    let engine = match t.kind {
        wb_core::Engine::ClickHouse => "ClickHouse",
        wb_core::Engine::Postgres => "Postgres",
    };
    let place = match &t.location {
        Location::Local { project } => format!(
            "local · {}",
            project.file_name().map_or_else(
                || project.display().to_string(),
                |n| n.to_string_lossy().into_owned()
            )
        ),
        Location::Cloud { provider, region } => format!("cloud · {provider} {region}"),
        Location::Remote { group } => format!("remote · {group}"),
    };
    format!("{engine} · {place}")
}

fn group(t: &Target) -> usize {
    match t.location {
        Location::Local { .. } => 0,
        Location::Cloud { .. } => 1,
        Location::Remote { .. } => 2,
    }
}

const GROUPS: [&str; 3] = ["LOCAL", "CLOUD", "REMOTE"];

fn selected(s: &AppState) -> Option<&str> {
    match &s.shell.selection {
        Selection::Item {
            feature: FEATURE,
            id,
        } => Some(id.as_str()),
        _ => None,
    }
}

fn target_row(s: &AppState, vcx: &ViewCtx<'_>, t: &Target) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = row_key(&t.id);
    let (hue, pulsing) = status_hue(t.status);
    let tag = s.env_tags.tags.get(&t.id);
    let mut trailing = row().gap(8.0).center_y();
    if let Some(b) = badge::row_badge(&key, tag, th) {
        trailing = trailing.child(b);
    } else if let Some(sg) = suggest_ui::row_suggestion(s, vcx, &key, t) {
        trailing = trailing.child(sg);
    }
    if let Some(raw) = s.env_tags.tags.unrecognised(&t.id) {
        trailing = trailing.child(
            text(format!("unrecognised tag {raw}"))
                .key(format!("{key}/unrecognised"))
                .font(k.ty.small)
                .color(k.c.warning.fg),
        );
    }
    trailing = trailing.child(menu::trigger(s, vcx, &key, &t.id));
    let is_selected = selected(s) == Some(t.id.key().as_str());
    let id = t.id.key();
    let e = row()
        .key(key)
        .role("row")
        .label(t.display_name.clone())
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .radius(6.0)
        .on_press(move |s: &mut AppState| {
            s.shell.selection = Selection::Item {
                feature: FEATURE,
                id: id.clone(),
            };
        })
        .child(theme::status_dot(th.t, hue, pulsing))
        .child(
            text(t.display_name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_strong),
        )
        .child(
            text(format!("{} · {}", status_word(t.status), detail(t)))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .shrink(),
        )
        .child(el().grow(1.0))
        .child(trailing);
    if is_selected {
        crate::shell::sidebar_row(th, e, true)
    } else {
        k.interactive(e)
    }
}

fn notice(vcx: &ViewCtx<'_>, key: &str, line: String) -> El {
    let k = vcx.th.kit;
    row()
        .key(key.to_owned())
        .role("alert")
        .w_full()
        .padding(10.0)
        .radius(6.0)
        .fill(k.c.danger.bg)
        .border(1.0, k.c.danger.border)
        .child(text(line).font(k.ty.ui).color(k.c.danger.fg).wrap())
}

pub fn view(s: &AppState, _: TabId, _: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let st = &s.env_tags;
    let storage = match (st.file(), &st.error) {
        (_, Some(_)) => "Changes aren't saved until the file is fixed.".to_owned(),
        (Some(_), None) => format!("Saved in {}.", wb_core::env_tags::FILE),
        (None, None) => "Kept in memory for this run.".to_owned(),
    };
    let mut page = col()
        .key("env_tags/page")
        .w_full()
        .padding(20.0)
        .gap(16.0)
        .child(
            col()
                .gap(4.0)
                .child(
                    text("Environments")
                        .role("heading")
                        .level(1)
                        .font(k.ty.body_medium)
                        .color(k.c.text_strong),
                )
                .child(
                    text(
                        "Tag targets dev, test, staging or prod. Prod targets ask for their name \
                         before destructive actions and start queries read-only.",
                    )
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .wrap(),
                )
                .child(
                    text(storage)
                        .key("env_tags/storage")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    if let Some(e) = &st.error {
        page = page.child(notice(vcx, "env_tags/error", e.clone()));
    }
    if let Some(e) = &st.save_error {
        page = page.child(notice(vcx, "env_tags/save-error", e.clone()));
    }
    let mut targets: Vec<&Target> = s.inventory.store.iter().collect();
    if targets.is_empty() {
        let (title, line) = if s.inventory.busy() {
            ("Looking for servers and services…", "")
        } else {
            (
                "No targets yet",
                "Local servers, Cloud services and remotes appear here as they're found.",
            )
        };
        page = page.child(
            col()
                .key("env_tags/empty")
                .w_full()
                .py(40.0)
                .gap(4.0)
                .center()
                .child(text(title).font(k.ty.ui_medium).color(k.c.text_muted))
                .child(text(line).font(k.ty.small).color(k.c.text_faint)),
        );
    }
    targets.sort_by_key(|t| (group(t), t.display_name.to_lowercase()));
    for (g, name) in GROUPS.iter().enumerate() {
        let rows: Vec<El> = targets
            .iter()
            .filter(|t| group(t) == g)
            .map(|t| target_row(s, vcx, t))
            .collect();
        if rows.is_empty() {
            continue;
        }
        page = page.child(
            col()
                .key(format!("env_tags/group/{}", name.to_lowercase()))
                .w_full()
                .gap(2.0)
                .child(
                    text(*name)
                        .font(k.ty.text_xsmall_medium)
                        .color(k.c.text_muted)
                        .px(12.0)
                        .pb(4.0),
                )
                .children(rows),
        );
    }
    col()
        .key("env_tags/scroll")
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(page.max_w(960.0))
}

fn level_word(c: Confirmation) -> &'static str {
    match c {
        Confirmation::None => "no confirmation",
        Confirmation::Simple => "confirm",
        Confirmation::TypedName => "type the name",
    }
}

pub fn inspector(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item {
        feature: FEATURE,
        id,
    } = sel
    else {
        return None;
    };
    let tid = TargetId::from_key(id)?;
    let t = s.inventory.store.get(&tid)?;
    let k = vcx.th.kit;
    let field = |label: &str, value: El| {
        col()
            .gap(4.0)
            .child(
                text(label.to_owned())
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            )
            .child(value)
    };
    let mut body = col()
        .key("env_tags/inspector")
        .gap(12.0)
        .child(field(
            "Kind",
            text(detail(t)).font(k.ty.ui).color(k.c.text_base),
        ))
        .child(field("Environment", picker::env_picker(s, vcx, &tid)));
    if let Some(raw) = s.env_tags.tags.unrecognised(&tid) {
        body = body.child(
            text(format!("unrecognised tag {raw}"))
                .font(k.ty.small)
                .color(k.c.warning.fg),
        );
    } else if let Some(sg) = suggest_ui::suggestion(s, t) {
        body = body.child(
            text(format!("Suggested: {} ({})", sg.tag.label(), sg.reason))
                .key("env_tags/inspector/suggestion")
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    let policy = SafetyPolicy::new(&s.env_tags.tags);
    let destroy = match t.location {
        Location::Local { .. } => ActionKind::Remove,
        _ => ActionKind::Delete,
    };
    let lines = [
        format!(
            "Stop: {}",
            level_word(policy.confirmation_for(ActionKind::Stop, t))
        ),
        format!(
            "{}: {}",
            if destroy == ActionKind::Remove {
                "Remove"
            } else {
                "Delete"
            },
            level_word(policy.confirmation_for(destroy, t))
        ),
        format!(
            "Queries: {}",
            if policy.query_readonly_default(t) {
                "read-only by default"
            } else {
                "read/write"
            }
        ),
    ];
    body = body.child(field(
        "Safety",
        col().key("env_tags/inspector/safety").gap(2.0).children(
            lines
                .into_iter()
                .map(|l| text(l).font(k.ty.ui).color(k.c.text_base)),
        ),
    ));
    Some(Inspector {
        title: t.display_name.clone(),
        body,
        commands: Vec::new(),
    })
}
