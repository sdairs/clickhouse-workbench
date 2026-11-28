//! The AGENTS sidebar section, its rows' context menu, the toolbar's "New agent session ▾" and
//! its profile menu (WB-045).
//!
//! A row is `<profile> · <project basename>` with a status dot and the elapsed time; a click
//! focuses its tab (opening the dock). The context menu: Focus, Stop (WB-042's close flow), Copy
//! MCP config path, Install skills.
//!
//! One vocabulary for the sidebar and the dock's tabs ([`dot`], [`badge`]; FU-10): ● running;
//! ● with a neutral "needs input" badge (waiting is a resting state of a live session, so not the
//! amber of a transition); ○ "exited"; ○ "ended" (restored dormant after a restart, FU-19);
//! ✕ "exited n".

use std::time::Duration;

use rune::{Cx, El, PointerPress, Tx, col, el, icon, row, text};
use rune_kit::{MenuItem, Placement, SidebarRow, SidebarSection, popover, scrim};

use super::detect::Detection;
use super::status::AgentStatus;
use super::{launch, profiles};
use crate::feature::ViewCtx;
use crate::features::terminal::{self, SessionId, TerminalSession};
use crate::shell;
use crate::state::AppState;
use crate::theme::{self, StatusHue};

pub const SECTION: &str = "agents/section";
pub const ROW_MENU: &str = "agents/row-menu";
pub const MENU: &str = "agents/menu";
pub const NEW: &str = "agents/new";
/// The AGENTS section's `+`.
pub const SECTION_NEW: &str = "agents/section/new";

pub fn row_key(id: SessionId) -> String {
    format!("agents/row/{}", id.key())
}

/// `12s`, `4m`, `1h 05m`.
pub fn elapsed(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        _ => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
    }
}

/// The agent sessions in tab order.
pub fn agent_sessions(s: &AppState) -> impl Iterator<Item = &TerminalSession> {
    s.terminal
        .sessions
        .iter()
        .filter(|t| t.is_agent(&s.terminal.profiles))
}

/// What a session's row reads: its status (exited from WB-042's state when nothing observed it).
pub fn status_of(s: &AppState, t: &TerminalSession) -> AgentStatus {
    match t.state {
        terminal::SessionState::Exited { code, .. } => return AgentStatus::Exited { code },
        // Restored dormant: it isn't running until the person starts it again (FU-19).
        terminal::SessionState::Dormant => return AgentStatus::Ended,
        _ => {}
    }
    s.agents
        .observers
        .get(&t.id)
        .map_or(AgentStatus::Running, |o| o.status)
}

fn hue(st: &AgentStatus) -> StatusHue {
    match st {
        AgentStatus::Running | AgentStatus::Waiting { .. } => StatusHue::Running,
        AgentStatus::Exited { code: Some(0) } | AgentStatus::Ended => StatusHue::Stopped,
        AgentStatus::Exited { .. } => StatusHue::Failed,
    }
}

/// The status dot of [`hue`], named by the status word (`running`, `needs input`, `exited 1`).
pub fn dot(th: &theme::Theme, st: &AgentStatus) -> El {
    theme::status_dot(th.t, hue(st), false)
        .key("status")
        .label(st.label())
}

/// The word beside the name or title: "needs input" (neutral), "exited" (muted), "exited n"
/// (danger); nothing while running.
pub fn badge(th: &theme::Theme, st: &AgentStatus) -> Option<El> {
    let k = th.kit;
    let (fg, bg) = match st {
        AgentStatus::Running => return None,
        AgentStatus::Waiting { .. } => (k.c.text_strong, k.c.layer_03),
        AgentStatus::Exited { code: Some(0) }
        | AgentStatus::Exited { code: None }
        | AgentStatus::Ended => (k.c.text_muted, k.c.layer_02),
        AgentStatus::Exited { .. } => (k.c.danger.fg, k.c.danger.bg),
    };
    let label = st.label();
    Some(
        row()
            .key("badge")
            .px(6.0)
            .h(16.0)
            .center_y()
            .radius(8.0)
            .fill(bg)
            .child(text(label).font(k.ty.text_xsmall_medium).color(fg))
            .a11y_hidden(),
    )
}

/// `<profile> · <project basename>`.
pub fn row_title(s: &AppState, t: &TerminalSession) -> String {
    let name = t
        .profile(&s.terminal.profiles)
        .map_or_else(|| t.profile.as_str().to_owned(), |p| p.name.clone());
    let base = t.cwd.file_name().map_or_else(
        || t.cwd.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    format!("{name} · {base}")
}

pub fn sections(s: &AppState, vcx: &mut ViewCtx<'_>) -> Vec<SidebarSection> {
    let th = vcx.th;
    let k = th.kit;
    let list: Vec<&TerminalSession> = agent_sessions(s).collect();
    let add = rune_kit::IconButton::new(&PLUS)
        .variant(rune_kit::IconButtonVariant::GhostMuted)
        .control_size(rune_kit::ControlSize::Small)
        .label("New agent session")
        .on_press(|s: &mut AppState| open_menu_at(s, SECTION_NEW))
        .build(k)
        .key(SECTION_NEW);
    let collapsed = s.agents.collapsed.unwrap_or(list.is_empty());
    let mut sec = SidebarSection::new("Agents")
        .key(SECTION)
        .count(list.len())
        .collapsed(collapsed)
        .action(add)
        .on_toggle(|s: &mut AppState, _: &mut Tx| {
            let cur = s
                .agents
                .collapsed
                .unwrap_or_else(|| agent_sessions(s).next().is_none());
            s.agents.collapsed = Some(!cur);
            s.agents.generation += 1;
        });
    let showing = terminal::showing(s);
    for t in &list {
        sec = sec.row(agent_row(s, t, showing, vcx));
    }
    if list.is_empty() {
        let r = SidebarRow::new("No agents — Start one")
            .on_select(|s: &mut AppState, _: &mut Tx| open_menu_at(s, SECTION_NEW))
            .build(k);
        sec = sec.row(shell::sidebar_row(th, r, false).key("agents/empty"));
    }
    vec![sec]
}

/// + (rune-kit has no plus glyph; the terminal strip's).
static PLUS: rune::Icon = rune::Icon {
    name: "wb-agents-plus",
    view: 16.0,
    body: r#"<path d="M8 3.5V12.5M3.5 8H12.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" fill="none"/>"#,
};

/// Maximum Unicode characters kept in a sidebar active-tool subtitle.
const MAX_TOOL_SUMMARY_CHARS: usize = 44;

/// Compact activity subtitle for an agent session currently executing a tool (`PreToolUse`,
/// D-22 Layer 3), e.g. `chctl cloud clickhouse scale` or `Read: schema.sql`.
pub fn active_tool_summary(s: &AppState, id: SessionId) -> Option<String> {
    let act = s
        .bridge
        .hook_activity
        .get(&wb_bridge::SessionId(id.key()))?;
    let raw = match (&act.active_tool, &act.active_command) {
        (Some(tool), Some(cmd)) if !cmd.trim().is_empty() => {
            if matches!(
                tool.to_ascii_lowercase().as_str(),
                "bash" | "shell" | "terminal" | "execute_command" | "run_shell_command"
            ) {
                cmd.trim().to_owned()
            } else {
                format!("{}: {}", tool.trim(), cmd.trim())
            }
        }
        (None, Some(cmd)) if !cmd.trim().is_empty() => cmd.trim().to_owned(),
        (Some(tool), _) if !tool.trim().is_empty() => tool.trim().to_owned(),
        _ => return None,
    };
    Some(truncate_compact(&raw, MAX_TOOL_SUMMARY_CHARS))
}

fn truncate_compact(s: &str, max_chars: usize) -> String {
    let single: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        return single;
    }
    let keep = max_chars.saturating_sub(1);
    match single.char_indices().nth(keep) {
        Some((idx, _)) => format!("{}…", &single[..idx]),
        None => single,
    }
}

fn agent_row(s: &AppState, t: &TerminalSession, showing: bool, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let id = t.id;
    let st = status_of(s, t);
    let is_sel = showing && s.terminal.active == Some(id);
    let started = s.agents.observers.get(&id).map(|o| o.started_at);
    let until = s.agents.ended_at.get(&id).copied().unwrap_or(s.agents.now);
    let elapsed_text = started.map(|a| elapsed(until - a)).unwrap_or_default();
    let activity = active_tool_summary(s, id);
    let detail = match (&activity, elapsed_text.is_empty()) {
        (Some(act), false) => format!("{act} · {elapsed_text}"),
        (Some(act), true) => act.clone(),
        (None, _) => elapsed_text,
    };
    let dot = dot(th, &st);
    let mut r = SidebarRow::new(row_title(s, t))
        .avatar(dot)
        .detail(detail)
        .selected(is_sel)
        .on_select(move |s: &mut AppState, tx: &mut Tx| {
            focus(s, id);
            tx.wake_after(Duration::ZERO);
        });
    if let Some(b) = badge(th, &st) {
        r = r.trailing(b);
    }
    let mut row_el = shell::sidebar_row(th, r.build(k), is_sel)
        .key(row_key(id))
        .on_secondary_press(move |s: &mut AppState, p: PointerPress, tx: &mut Tx| {
            s.agents.row_menu = Some((id, Some(p)));
            s.agents.generation += 1;
            tx.wake_after(Duration::ZERO);
        });
    if let Some(full_cmd) = s
        .bridge
        .hook_activity
        .get(&wb_bridge::SessionId(id.key()))
        .and_then(|a| a.active_command.as_deref().or(a.active_tool.as_deref()))
        .filter(|c| !c.trim().is_empty())
    {
        row_el = row_el.help(format!("Running: {full_cmd}"));
    }
    row_el
}

/// A row's click: its tab, the dock open on it.
pub fn focus(s: &mut AppState, id: SessionId) {
    terminal::dock::activate(s, id);
}

/// The toolbar's "New agent session ▾" (`agents/new`).
pub fn toolbar(s: &AppState, vcx: &mut ViewCtx<'_>) -> Option<El> {
    let k = vcx.th.kit;
    let e = row()
        .key(NEW)
        .role("button")
        .label("New agent session")
        .expanded(s.agents.menu_open)
        .h(24.0)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .radius(k.radius.md)
        .focusable(true)
        .focus_ring(2.0, 0.0, k.c.border_focus)
        .on_press(open_menu)
        .child(
            // Short: it sits between the project picker and the palette field.
            text("New agent")
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .a11y_hidden(),
        )
        .child(
            icon(k.glyph.chevron_down, 12.0)
                .color(k.c.text_muted)
                .a11y_hidden(),
        );
    Some(k.interactive(e))
}

/// Opens (or closes) the profile menu under the toolbar's button; the first opening starts
/// detection.
pub fn open_menu(s: &mut AppState) {
    open_menu_at(s, NEW);
}

/// Opens (or closes) the profile menu under `anchor` (an element key).
pub fn open_menu_at(s: &mut AppState, anchor: &'static str) {
    s.agents.menu_anchor = anchor;
    s.agents.menu_open ^= true;
    if s.agents.menu_open {
        super::detect_start(s, false);
    }
    s.agents.generation += 1;
}

fn close_menu(s: &mut AppState) {
    s.agents.menu_open = false;
    s.agents.generation += 1;
}

/// The menu's detail for a profile: the Shell's "login shell", else what detection found.
pub fn detail(s: &AppState, p: &profiles::AgentProfile) -> (String, bool) {
    if !p.needs_binary() {
        return ("login shell".to_owned(), false);
    }
    let d = s
        .agents
        .detections
        .get(&p.id)
        .cloned()
        .unwrap_or(Detection::Checking);
    let missing = d == Detection::Missing;
    (d.detail(), missing)
}

/// Overlays: the profile menu under `agents/new`, and a row's context menu.
pub fn overlays(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    menu(s, vcx);
    row_menu(s, cx, vcx);
}

fn menu(s: &AppState, vcx: &mut ViewCtx<'_>) {
    if !s.agents.menu_open {
        return;
    }
    let k = vcx.th.kit;
    let mut rows = col().items_stretch();
    for p in &s.agents.profiles {
        let id = p.id.clone();
        let (detail, missing) = detail(s, p);
        let label = format!("{}, {detail}", p.name);
        // A missing harness reads disabled; pressing it opens the install hint (FU-10).
        let detail = if missing {
            "Install…".to_owned()
        } else {
            detail
        };
        let content = row()
            .grow(1.0)
            .gap(12.0)
            .center_y()
            .a11y_hidden()
            .child(
                text(p.name.clone())
                    .font(k.ty.ui_compact)
                    .color(if missing {
                        k.c.text_faint
                    } else {
                        k.c.text_base
                    }),
            )
            .child(el().grow(1.0))
            .child(
                text(detail)
                    .key("detail")
                    .font(k.ty.small)
                    .color(if missing {
                        k.c.text_faint
                    } else {
                        k.c.text_muted
                    }),
            );
        rows = rows.child(
            row()
                .key(format!("agents/profile/{}", p.id))
                .role("menuitem")
                .label(label)
                .focusable(true)
                .h(28.0)
                .px(8.0)
                .radius(4.0)
                .center_y()
                .focus_highlight(k.c.hover)
                .on_press(move |s: &mut AppState| {
                    close_menu(s);
                    launch(s, &id);
                })
                .child(content),
        );
    }
    vcx.layer.push(scrim("agents/menu-scrim", close_menu));
    let surface = popover::raised(
        k,
        col()
            .key(MENU)
            .role("menu")
            .label("New agent session")
            .focus_group()
            .min_w(240.0)
            .padding(4.0)
            .items_stretch()
            .child(rows)
            .modal(true, close_menu),
        k.radius.md,
    );
    // Under the button it opened from, starting at its leading edge.
    vcx.layer.push(popover::anchored(
        k,
        surface,
        s.agents.menu_anchor,
        Placement::BottomStart,
        4.0,
    ));
}

fn close_row_menu(s: &mut AppState) {
    s.agents.row_menu = None;
    s.agents.generation += 1;
}

fn row_menu(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    let Some((id, at)) = s.agents.row_menu else {
        return;
    };
    let Some(t) = s.terminal.session(id) else {
        return;
    };
    let k = vcx.th.kit;
    let point = at.or_else(|| {
        cx.window_layout(&row_key(id)).map(|r| PointerPress {
            x: r[0] + 12.0,
            y: r[1] + r[3],
        })
    });
    let Some(point) = point else {
        return;
    };
    let config = s.agents.wiring.get(&id).and_then(|w| w.mcp_config_path());
    let skills = t
        .profile(&s.terminal.profiles)
        .map(|tp| profiles::for_terminal(tp, &s.agents.profiles))
        .and_then(|p| p.skills_agent);
    let running = matches!(
        status_of(s, t),
        AgentStatus::Running | AgentStatus::Waiting { .. }
    );
    let mut menu = rune_kit::context_menu(
        ROW_MENU,
        el().key(ROW_MENU)
            .role("menu")
            .label("Agent session")
            .size(0.0, 0.0),
        Some(point),
    )
    .on_close(close_row_menu)
    .item(MenuItem::new("Focus").on_select(move |s: &mut AppState| {
        close_row_menu(s);
        focus(s, id);
    }));
    let mut stop = MenuItem::new("Stop");
    stop = if running {
        stop.on_select(move |s: &mut AppState| {
            close_row_menu(s);
            terminal::close::request_close(s, id);
        })
    } else {
        stop.disabled(true).description("It has exited")
    };
    menu = menu.item(stop);
    let mut copy = MenuItem::new("Copy MCP config path");
    copy = match config {
        Some(p) => {
            let p = p.to_string_lossy().into_owned();
            copy.on_select_tx(move |s: &mut AppState, tx: &mut Tx| {
                close_row_menu(s);
                tx.copy(p.clone());
            })
        }
        None => copy
            .disabled(true)
            .description("This session has no MCP config"),
    };
    menu = menu.item(copy);
    let mut install = MenuItem::new("Install skills…");
    install = if skills.is_some() {
        install.on_select(move |s: &mut AppState| {
            close_row_menu(s);
            super::skills::reoffer(s, id);
        })
    } else {
        install
            .disabled(true)
            .description("No ClickHouse skills for this harness")
    };
    menu = menu.item(install);
    let trigger = menu.build(k, vcx.layer);
    vcx.layer.push(trigger);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_reads_short() {
        assert_eq!(elapsed(-1.0), "0s");
        assert_eq!(elapsed(12.4), "12s");
        assert_eq!(elapsed(250.0), "4m");
        assert_eq!(elapsed(3900.0), "1h 05m");
    }

    #[test]
    fn status_hues_follow_the_vocabulary() {
        assert_eq!(hue(&AgentStatus::Running), StatusHue::Running);
        assert_eq!(
            hue(&AgentStatus::Waiting {
                reason: super::super::status::WaitReason::Quiet
            }),
            StatusHue::Running
        );
        assert_eq!(
            hue(&AgentStatus::Exited { code: Some(0) }),
            StatusHue::Stopped
        );
        assert_eq!(
            hue(&AgentStatus::Exited { code: Some(1) }),
            StatusHue::Failed
        );
    }
}
