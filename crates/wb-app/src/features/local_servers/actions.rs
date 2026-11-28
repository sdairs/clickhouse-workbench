//! The Target context menu and this feature's read actions.
//!
//! Right-click on a server row (or ⇧F10 on the selected one) selects it and opens
//! `local_servers/menu`: every registered action in section [`SECTION`], in registry order, each
//! enabled by its own `enabled(&AppState)` reading the selection; disabled ones show their reason.
//! This issue registers only reads ([`SHOW_DETAILS`], [`COPY_HTTP_URL`], [`COPY_COMMAND`]);
//! WB-013 adds Start, Stop, Remove and Write .env to the same section.

use rune::{KeyEvent, PointerPress, Tx, el};
use rune_kit::MenuItem;
use wb_core::{Engine, Status, Target, TargetId};

use crate::action::{Action, Chord};
use crate::actions::ACTIONS;
use crate::feature::{Selection, ViewCtx};
use crate::state::AppState;

use super::{FEATURE_ID, MenuOpen, inspector, rows};

/// The context menu's action section.
pub const SECTION: &str = "Target";
/// The menu's key.
pub const MENU: &str = "local_servers/menu";

const NO_SERVER: &str = "Select a local server first";
const NOT_RUNNING: &str = "The server isn't running";

/// The selected local ClickHouse server, whichever feature selected it (the palette's `@` too).
pub fn selected_server(s: &AppState) -> Option<&Target> {
    let Selection::Item { id, .. } = &s.shell.selection else {
        return None;
    };
    let id = TargetId::from_key(id)?;
    if !matches!(id, TargetId::LocalClickHouse { .. }) {
        return None;
    }
    s.inventory
        .store
        .get(&id)
        .filter(|t| t.kind == Engine::ClickHouse)
}

fn require_server(s: &AppState) -> Result<(), &'static str> {
    selected_server(s).map(|_| ()).ok_or(NO_SERVER)
}

fn running_url(s: &AppState) -> Result<String, &'static str> {
    let t = selected_server(s).ok_or(NO_SERVER)?;
    if t.status != Status::Running {
        return Err(NOT_RUNNING);
    }
    rows::http_url(t).ok_or(NOT_RUNNING)
}

/// `local.show-details`: the selected server in the inspector.
pub static SHOW_DETAILS: Action = Action {
    id: "local.show-details",
    title: "Show details",
    section: SECTION,
    keywords: &["local", "server", "inspector", "ports", "pid"],
    enabled: require_server,
    run: |s, _| {
        if let Some(t) = selected_server(s) {
            let key = t.id.key();
            s.shell.selection = Selection::Item {
                feature: FEATURE_ID,
                id: key,
            };
            s.shell.inspector.set_open(true);
        }
    },
    ..Action::BASE
};

/// `local.copy-http-url`: `http://localhost:<http_port>` of the selected running server.
pub static COPY_HTTP_URL: Action = Action {
    id: "local.copy-http-url",
    title: "Copy HTTP URL",
    section: SECTION,
    keywords: &["local", "server", "url", "http", "port"],
    enabled: |s| running_url(s).map(|_| ()),
    run: |s, tx| {
        if let Ok(url) = running_url(s) {
            tx.copy(url);
        }
    },
    ..Action::BASE
};

/// `local.copy-command`: the `local clickhouse list` command behind the selected server.
pub static COPY_COMMAND: Action = Action {
    id: "local.copy-command",
    title: "Copy command",
    section: SECTION,
    keywords: &["local", "server", "command", "clickhousectl"],
    command_preview: Some(|s| selected_server(s).and_then(inspector::command_for)),
    enabled: require_server,
    run: |s, tx| {
        if let Some(c) = selected_server(s).and_then(inspector::command_for) {
            tx.copy(c);
        }
    },
    ..Action::BASE
};

/// The registered actions of the Target section, in the inspector's order (FU-12 11, FU-18
/// 21): the lifecycle action first, then reads, then the other writes, destructive last;
/// within a rank, registry order.
pub fn target_actions() -> impl Iterator<Item = &'static Action> {
    let mut v: Vec<&'static Action> = ACTIONS
        .iter()
        .copied()
        .filter(|a| a.section == SECTION)
        .collect();
    v.sort_by_key(|a| menu_rank(a));
    v.into_iter()
}

fn menu_rank(a: &Action) -> u8 {
    match a.id {
        "local.start" | "local.stop" => 0,
        "local.start-with-options" => 1,
        "local.show-details" | "local.copy-http-url" | "local.copy-command" => 2,
        "local.dotenv" => 3,
        "local.remove" => 6,
        _ if a.destructive => 5,
        _ => 4,
    }
}

/// The menu is at least this wide, so the longest item reads whole.
pub const MENU_MIN_WIDTH: f32 = 220.0;

pub fn close(s: &mut AppState) {
    s.local_servers.menu = None;
}

/// ⇧F10 on a selected server opens its menu under its row.
pub fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Ok(chord) = Chord::parse("shift+f10") else {
        return false;
    };
    if !chord.matches(ev, tx) {
        return false;
    }
    let Some(t) = selected_server(s) else {
        return false;
    };
    s.local_servers.menu = Some(MenuOpen {
        target: t.id.clone(),
        at: None,
    });
    true
}

/// The open menu, at the pointer or (from the keyboard) under the row.
pub fn overlay(s: &AppState, cx: &mut rune::Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    let Some(m) = &s.local_servers.menu else {
        return;
    };
    let k = vcx.th.kit;
    let point = m.at.or_else(|| {
        [
            crate::features::sidebar_v2::projects_section::local_row_key(&m.target),
            rows::row_key(&m.target),
            rows::global_key(&m.target),
        ]
        .iter()
        .find_map(|key| cx.window_layout(key))
        .map(|r| PointerPress {
            x: r[0] + 12.0,
            y: r[1] + r[3],
        })
    });
    // Before the row has a rect (the first frame), there is nowhere to open yet.
    let Some(point) = point else {
        return;
    };
    let mut menu = rune_kit::context_menu(
        MENU,
        el().key(MENU)
            .role("menu")
            .label("Target actions")
            .size(0.0, 0.0),
        Some(point),
    )
    .min_width(MENU_MIN_WIDTH)
    .on_close(close);
    for a in target_actions() {
        let mut item = MenuItem::new(a.title);
        match (a.enabled)(s) {
            Ok(()) => {
                let run = a.run;
                item = item.on_select_tx(move |s: &mut AppState, tx: &mut Tx| {
                    close(s);
                    if (a.enabled)(s).is_ok() {
                        run(s, tx);
                    }
                });
            }
            Err(why) => item = item.disabled(true).description(why),
        }
        menu = menu.item(item);
    }
    let trigger = menu.build(k, vcx.layer);
    vcx.layer.push(trigger);
}
