//! WB-049's scenes, over `cloud-services-mixed` with `prod-eu` tagged prod and reached over
//! HTTP (as with a saved password): `prodsafety-locked` (a SELECT on a locked tab),
//! `prodsafety-write-warning` (locked, DROP typed and run), `prodsafety-unlocked`,
//! `prodsafety-drop-confirm` (unlocked, DROP run, the typed-name dialog open), and the review's
//! `query-prod-locked` (a read that ran read-only, with results) and `query-prod-unlocked` (an
//! INSERT on an unlocked tab, warned).

use wb_core::{EnvTag, Target};
use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::transport::{QueryEvent, Route};

use super::{gate, lock};
use crate::features::query::run::{plan, replay};
use crate::features::query::state::RunMode;
use crate::shell::TabId;
use crate::state::AppState;

/// The prod target's display name.
pub const PROD: &str = "prod-eu";
pub const PROJECT: &str = "/fixture/acme";

/// The shell over `cloud-services-mixed` with `prod-eu` tagged prod, and one query tab on it
/// holding `text`, its route HTTP.
pub fn prod_tab(s: &mut AppState, text: &str) -> TabId {
    if let Err(e) = crate::services::prime(s, "cloud-services-mixed.toml", PROJECT) {
        s.services.error = Some(format!("cloud-services-mixed: {e}"));
    }
    s.env_tags.use_store(None);
    let target = prod(s).map(|t| t.id.clone());
    if let Some(id) = &target {
        s.env_tags.tags.set(id, EnvTag::Prod);
    }
    s.query.active_target = target;
    let id = crate::features::query::new_tab(s);
    let t = s.query.tab_mut(id);
    t.set_text(text);
    let end = t.edit.text.len();
    t.edit.set_caret(end);
    t.edit.focused = true;
    t.database = Some("default".into());
    t.route = Some(Route::Http);
    // The editor at full width: the frame and the warning are what these scenes show.
    if t.side.pane.is_open() {
        t.side.pane.toggle();
    }
    id
}

fn prod(s: &AppState) -> Option<&Target> {
    s.inventory.store.iter().find(|t| t.display_name == PROD)
}

/// Runs the gate on the whole buffer, as ⇧⌘↩ would.
fn run_all(s: &mut AppState, id: TabId) {
    let Some(target) = prod(s).cloned() else {
        return;
    };
    let text = s.query.tabs[&id].edit.text.clone();
    let planned = plan(&text, 0..0, 0, RunMode::All);
    let _ = gate(s, id, &target, &planned);
}

pub fn locked(s: &mut AppState) {
    prod_tab(
        s,
        "SELECT toStartOfHour(ts) AS h, count() AS n\nFROM events\nGROUP BY h ORDER BY h;\n",
    );
}

pub fn write_warning(s: &mut AppState) {
    let id = prod_tab(s, "DROP TABLE events_old;\n");
    run_all(s, id);
}

pub fn unlocked(s: &mut AppState) {
    let id = prod_tab(s, "SELECT count() FROM events;\n");
    lock::unlock(s, id);
}

pub fn drop_confirm(s: &mut AppState) {
    let id = prod_tab(s, "DROP TABLE events_old;\n");
    lock::unlock(s, id);
    run_all(s, id);
}

pub fn query_locked(s: &mut AppState) {
    let id = prod_tab(
        s,
        "SELECT toStartOfHour(ts) AS h, count() AS n\nFROM events\nGROUP BY h ORDER BY h;\n",
    );
    let text = s.query.tabs[&id].edit.text.clone();
    let planned = plan(&text, 0..0, 0, RunMode::All);
    let body = "[\"h\",\"n\"]\n[\"DateTime\",\"UInt64\"]\n\
                [\"2026-11-06 00:00:00\",\"51204\"]\n[\"2026-11-06 01:00:00\",\"48977\"]\n";
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100_000);
    let mut evs: Vec<QueryEvent> = d.feed(body.as_bytes());
    evs.extend(d.finish());
    replay(s, id, planned, Route::Http, vec![evs]);
}

pub fn query_unlocked(s: &mut AppState) {
    let id = prod_tab(
        s,
        "INSERT INTO events_daily\nSELECT toDate(ts), count() FROM events GROUP BY 1;\n",
    );
    lock::unlock(s, id);
    run_all(s, id);
}
