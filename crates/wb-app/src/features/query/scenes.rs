//! The Query tab's scenes (WB-025), over the `m0-demo` inventory: `query-empty`, `query-typed`
//! (a highlighted multi-statement buffer), `query-running`, `query-results`, `query-error-mark`
//! (a syntax error underlined), `query-dirty` (an edited file), `query-api-route` (a Cloud
//! service without a password) and `query-not-ready` (a stopped local server).

use std::path::PathBuf;
use std::time::SystemTime;

use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::error::{QueryError, parse_exception};
use wb_query::transport::{Finish, QueryEvent, Route};

use super::run::{plan, replay};
use super::state::{FileRef, RunMode, text_hash};
use crate::shell::TabId;
use crate::state::AppState;

/// Three statements: a comment, a highlighted aggregate, and a parameterised read.
pub const TYPED: &str = "-- Hourly events for the last day\n\
SELECT toStartOfHour(ts) AS h, count() AS n\n\
FROM analytics.events FINAL\n\
PREWHERE ts > now() - INTERVAL 1 DAY # recent only\n\
GROUP BY h ORDER BY h;\n\
\n\
SELECT id, payload::JSON, $$raw$$ AS tag\n\
FROM analytics.events\n\
WHERE id = {id:UInt64};\n\
\n\
SHOW TABLES FROM analytics;\n";

/// Statement 2 fails at byte 20 of itself (ClickHouse's position 21), as captured from 26.9.
pub const ERRORING: &str = "SELECT 1;\nSELECT 1,\nFROM t AS 2 2;\n";

/// The 26.9 syntax-error text for `SELECT 1,\nFROM t AS 2 2` (fixtures/http/26.9/syntax-error.json).
pub const SYNTAX_ERROR: &str = "Code: 62. DB::Exception: Syntax error: failed at position 21 ('2') (line 2, col 11): 2 2. Expected one of: token, Comma, OpenBracket, OpenSquareBracket. (SYNTAX_ERROR) (version 26.9.1.1312 (official build))";

/// The shell over the `m0-demo` inventory, with one query tab on `target` (by display name).
pub(super) fn behind(s: &mut AppState, target: &str, text: &str) -> TabId {
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", "/fixture/acme") {
        s.services.error = Some(format!("m0-demo: {e}"));
    }
    let target = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == target)
        .map(|t| t.id.clone());
    s.query.active_target = target;
    let id = super::new_tab(s);
    let t = s.query.tab_mut(id);
    t.set_text(text);
    t.edit.focused = true;
    t.database = Some("analytics".into());
    crate::features::schema::scenes::prime_catalog(s);
    id
}

fn caret_in_second(s: &mut AppState, id: TabId) {
    let t = s.query.tab_mut(id);
    let at = t.edit.text.find("payload").unwrap_or(0);
    t.edit.set_caret(at);
}

pub fn empty(s: &mut AppState) {
    let id = behind(s, "default", "");
    s.query.tab_mut(id).database = None;
}

pub fn typed(s: &mut AppState) {
    let id = behind(s, "default", TYPED);
    caret_in_second(s, id);
}

/// The rows of a two-column result, decoded as a transport would.
fn rows_events() -> Vec<QueryEvent> {
    let body = "[\"h\",\"n\"]\n[\"DateTime\",\"UInt64\"]\n\
                [\"2026-11-06 00:00:00\",\"51204\"]\n[\"2026-11-06 01:00:00\",\"48977\"]\n\
                [\"2026-11-06 02:00:00\",\"50311\"]\n";
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100_000);
    let mut evs = d.feed(body.as_bytes());
    evs.extend(d.finish());
    if !evs.iter().any(|e| matches!(e, QueryEvent::Finished(_))) {
        evs.push(QueryEvent::Finished(Finish {
            rows: 3,
            ..Finish::default()
        }));
    }
    evs
}

pub fn running(s: &mut AppState) {
    let id = behind(s, "default", TYPED);
    caret_in_second(s, id);
    let t = &s.query.tabs[&id];
    let planned = plan(&t.edit.text, 0..0, 0, RunMode::All);
    replay(s, id, planned, Route::Http, vec![rows_events(), Vec::new()]);
}

pub fn results(s: &mut AppState) {
    let id = behind(s, "default", TYPED);
    let t = &s.query.tabs[&id];
    let planned = plan(&t.edit.text, 0..0, 0, RunMode::All);
    let tables = vec![QueryEvent::Finished(Finish::default())];
    replay(
        s,
        id,
        planned,
        Route::Http,
        vec![rows_events(), rows_events(), tables],
    );
}

pub fn error_mark(s: &mut AppState) {
    let id = behind(s, "default", ERRORING);
    let t = &s.query.tabs[&id];
    let planned = plan(&t.edit.text, 0..0, 0, RunMode::All);
    let err = parse_exception(SYNTAX_ERROR).map(QueryError::Server);
    let fail = err.map_or_else(Vec::new, |e| vec![QueryEvent::Failed(e)]);
    replay(
        s,
        id,
        planned,
        Route::Http,
        vec![vec![QueryEvent::Finished(Finish::default())], fail],
    );
}

pub fn dirty(s: &mut AppState) {
    let id = behind(s, "default", "SELECT count() FROM analytics.events;\n");
    let t = s.query.tab_mut(id);
    t.file = Some(FileRef {
        path: PathBuf::from("/fixture/acme/queries/report.sql"),
        mtime: SystemTime::UNIX_EPOCH,
    });
    t.saved_text_hash = text_hash(&t.edit.text);
    let end = t.edit.text.len();
    t.edit.set_caret(end);
    t.edit.insert("SELECT 2;\n");
    t.prev_text = t.edit.text.clone();
}

pub fn api_route(s: &mut AppState) {
    let id = behind(s, "analytics", "SELECT count() FROM system.tables;\n");
    s.query.tab_mut(id).database = None;
}

pub fn not_ready(s: &mut AppState) {
    let id = behind(s, "dev", "SELECT 1;\n");
    s.query.tab_mut(id).database = None;
}
