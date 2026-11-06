//! Agents' UI actions, landed on the UI thread. None of them runs anything: `OpenQueryTab`
//! opens a query tab with the SQL and leaves it unrun and unfocused, so the keyboard stays in
//! the terminal. Each shows a toast naming the session, with Undo where it applies.

use rune::Tx;
use wb_bridge::{ActionReply, ActionRequest, BridgeAction, DiffSide, ErrorCode, ToolError};
use wb_core::TargetId;

use crate::feature::Selection;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::shell::TabId;
use crate::state::AppState;

/// What the toast's Undo puts back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undo {
    /// Close the tab an action opened.
    CloseTab(TabId),
    /// Restore the active target and selection a `focus_target` replaced.
    Refocus {
        active_target: Option<TargetId>,
        selection: Selection,
    },
}

/// Lands every queued action; true when any did.
pub fn drain(s: &mut AppState, _tx: &mut Tx) -> bool {
    let mut any = false;
    while let Ok(req) = s.bridge.actions_rx.try_recv() {
        let ActionRequest {
            label,
            action,
            reply,
            ..
        } = req;
        let r = apply(s, &label, action);
        let _ = reply.send(r);
        any = true;
    }
    any
}

fn missing(id: &TargetId) -> ToolError {
    ToolError::new(
        ErrorCode::NotFound,
        format!("{} is not in the inventory", id.key()),
    )
}

fn toast(s: &mut AppState, label: &str, did: &str, body: Option<String>, undo: bool) {
    s.bridge.toast_seq += 1;
    s.toasts.push(ToastSpec {
        key: format!("bridge-{}", s.bridge.toast_seq),
        title: format!("{label} {did}"),
        body,
        kind: ToastKind::Info,
        action: undo.then_some(("Undo", "bridge.undo")),
    });
}

/// The first line of `sql`, cut for a toast.
fn first_line(sql: &str) -> String {
    let line = sql
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let cut: String = line.chars().take(60).collect();
    let cut = wb_bridge::policy::redact_sql(&cut);
    if line.chars().count() > 60 {
        format!("{cut}…")
    } else {
        cut
    }
}

/// Applies one action.
pub fn apply(
    s: &mut AppState,
    label: &str,
    action: BridgeAction,
) -> Result<ActionReply, ToolError> {
    match action {
        BridgeAction::OpenQueryTab { target, sql, title } => {
            let name = s
                .inventory
                .store
                .get(&target)
                .map(|t| t.display_name.clone())
                .ok_or_else(|| missing(&target))?;
            let id = open_query_tab(s, &target, &sql);
            let body = title.unwrap_or_else(|| format!("{name}: {}", first_line(&sql)));
            toast(s, label, "opened a query tab", Some(body), true);
            s.bridge.undo = Some(Undo::CloseTab(id));
            Ok(ActionReply {
                tab: Some(id.key()),
            })
        }
        BridgeAction::FocusTarget(target) => {
            let name = s
                .inventory
                .store
                .get(&target)
                .map(|t| t.display_name.clone())
                .ok_or_else(|| missing(&target))?;
            s.bridge.undo = Some(Undo::Refocus {
                active_target: s.query.active_target.clone(),
                selection: s.shell.selection.clone(),
            });
            s.query.active_target = Some(target.clone());
            s.shell.selection = Selection::Item {
                feature: "bridge",
                id: target.key(),
            };
            s.shell.generation += 1;
            toast(s, label, &format!("focused {name}"), None, true);
            Ok(ActionReply::default())
        }
        BridgeAction::ShowLineage { .. } => {
            Err(ToolError::not_available("The lineage graph (WB-035)"))
        }
        BridgeAction::ShowDiff(req) => match (req.left, req.right) {
            (DiffSide::Text { text: l, title: lt }, DiffSide::Text { text: r, title: rt }) => {
                let id = super::diff::open(s, lt, l, rt, r);
                toast(s, label, "opened a diff", None, true);
                s.bridge.undo = Some(Undo::CloseTab(id));
                Ok(ActionReply {
                    tab: Some(id.key()),
                })
            }
            _ => Err(ToolError::not_available("Schema compare (WB-039)")),
        },
    }
}

/// A query tab on `target` holding `sql`, active but not focused, and not run.
pub fn open_query_tab(s: &mut AppState, target: &TargetId, sql: &str) -> TabId {
    let id = crate::features::query::new_tab(s);
    let db = s.query.last_db.get(target).cloned();
    let t = s.query.tab_mut(id);
    t.target = Some(target.clone());
    t.database = db;
    t.set_text(sql);
    // Keep the keyboard where it is (an agent's terminal).
    t.edit.focused = false;
    s.shell.generation += 1;
    id
}

/// The toast's Undo.
pub fn undo(s: &mut AppState) {
    match s.bridge.undo.take() {
        Some(Undo::CloseTab(id)) => {
            if s.shell.tabs.contains(id) {
                // What `shell::tabs::close_now` does: the agent's tab closes without asking.
                s.shell.tabs.close(id);
                s.shell.sync();
            }
            s.bridge.diffs.remove(&id);
        }
        Some(Undo::Refocus {
            active_target,
            selection,
        }) => {
            s.query.active_target = active_target;
            s.shell.selection = selection;
            s.shell.generation += 1;
        }
        None => {}
    }
}
