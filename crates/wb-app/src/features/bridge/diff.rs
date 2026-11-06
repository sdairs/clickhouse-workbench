//! `show_diff`'s text diff tab (tab kind `bridge_diff`): two texts an agent sent, in
//! `rune_kit`'s split diff view. Transient: not saved with the workspace.

use rune::{Cx, El, col, text};
use rune_kit::diff::{DiffMode, DiffState, DiffView, FileDiff};

use crate::feature::{CloseVerdict, TabTitle, ViewCtx};
use crate::shell::TabId;
use crate::state::AppState;

pub const KIND: &str = "bridge_diff";

pub struct DiffTab {
    pub title: String,
    pub state: DiffState,
}

/// Opens a diff of `left` → `right`.
pub fn open(
    s: &mut AppState,
    left_title: Option<String>,
    left: String,
    right_title: Option<String>,
    right: String,
) -> TabId {
    let l = left_title.unwrap_or_else(|| "left".into());
    let r = right_title.unwrap_or_else(|| "right".into());
    let mut state = DiffState::new(vec![FileDiff::from_texts(
        format!("{l} → {r}"),
        &left,
        &right,
    )]);
    state.set_mode(DiffMode::Split);
    let id = s.shell.tabs.open(KIND);
    s.bridge.diffs.insert(
        id,
        DiffTab {
            title: format!("Diff: {l} ↔ {r}"),
            state,
        },
    );
    s.shell.sync();
    id
}

pub fn title(s: &AppState, id: TabId) -> TabTitle {
    TabTitle::new(
        s.bridge
            .diffs
            .get(&id)
            .map_or_else(|| "Diff".to_owned(), |d| d.title.clone()),
    )
}

pub fn view(s: &AppState, id: TabId, _: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let body = if s.bridge.diffs.contains_key(&id) {
        DiffView::new(
            move |s: &AppState| match s.bridge.diffs.get(&id) {
                Some(d) => &d.state,
                None => empty_state(),
            },
            move |s: &mut AppState| &mut s.bridge.diffs.entry(id).or_insert_with(empty).state,
        )
        .build(s, k)
    } else {
        text("This diff is gone.")
            .font(k.ty.ui)
            .color(k.c.text_muted)
    };
    col()
        .key(format!("bridge/diff/{}", id.key()))
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(body)
}

thread_local! {
    /// What a handler reads for a diff tab whose state is already gone.
    static EMPTY: &'static DiffState = Box::leak(Box::new(DiffState::new(Vec::new())));
}

fn empty_state() -> &'static DiffState {
    EMPTY.with(|e| *e)
}

fn empty() -> DiffTab {
    DiffTab {
        title: "Diff".into(),
        state: DiffState::new(Vec::new()),
    }
}

pub fn save(_: &AppState, _: TabId) -> Option<serde_json::Value> {
    None
}

pub fn restore(_: &mut AppState, _: TabId, _: &serde_json::Value) -> bool {
    false
}

pub fn close(s: &mut AppState, id: TabId) -> CloseVerdict {
    s.bridge.diffs.remove(&id);
    CloseVerdict::Close
}
