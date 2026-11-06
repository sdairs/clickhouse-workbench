//! The results grid's scenes (WB-026), each a query tab on the `m0-demo` inventory's `default`
//! server with events replayed as a transport would send them: `results-types` (every type from
//! `fixtures/http/26.9/select-types.json`), `results-100k` (generated rows, scrolled midway),
//! `results-capped`, `results-multi` (three entries, the last an error), `results-expand` (a
//! `Map(String, Array(UInt64))` cell open), `results-empty`, `results-raw` (CSV output) and
//! `results-loading` (a statement still running).

use std::fmt::Write as _;
use std::time::Duration;

use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::error::{QueryError, parse_exception};
use wb_query::progress::Progress;
use wb_query::transport::{Finish, QueryEvent, Route};

use crate::features::query::run::{plan, replay};
use crate::features::query::state::RunMode;
use crate::shell::TabId;
use crate::state::AppState;

const TYPES: &str = include_str!("../../../../../fixtures/http/26.9/select-types.json");

/// The 26.9 text of an unknown-table error, as the server prints it.
pub const UNKNOWN_TABLE: &str = "Code: 60. DB::Exception: Unknown table expression identifier 'analytics.missing' in scope SELECT * FROM analytics.missing. (UNKNOWN_TABLE) (version 26.9.1.1312 (official build))";

/// A query tab on `default` with `sql` in it.
fn tab(s: &mut AppState, sql: &str) -> TabId {
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", "/fixture/acme") {
        s.services.error = Some(format!("m0-demo: {e}"));
    }
    s.query.active_target = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == "default")
        .map(|t| t.id.clone());
    let id = crate::features::query::new_tab(s);
    let t = s.query.tab_mut(id);
    t.set_text(sql);
    t.database = Some("analytics".into());
    t.edit.focused = false;
    crate::features::schema::scenes::prime_catalog(s);
    id
}

/// Runs every statement of the tab's buffer with `events`, one list per statement, then gives
/// each entry `ms` of elapsed time.
fn run(s: &mut AppState, id: TabId, events: Vec<Vec<QueryEvent>>, ms: u64) {
    let planned = plan(&s.query.tabs[&id].edit.text, 0..0, 0, RunMode::All);
    replay(s, id, planned, Route::Http, events);
    for e in &mut s.query.tab_mut(id).results.entries {
        e.elapsed = Duration::from_millis(ms);
    }
}

/// `body` decoded as `JSONCompactEachRowWithNamesAndTypes`, capped at `max_rows`, ending with
/// `Finished` (or `Capped`).
pub fn decode(body: &str, max_rows: usize, tag: Option<String>) -> Vec<QueryEvent> {
    let mut d =
        RowDecoder::new(WireFormat::CompactWithNamesAndTypes, max_rows).with_exception_tag(tag);
    let mut evs = d.feed(body.as_bytes());
    let capped = evs.iter().any(|e| matches!(e, QueryEvent::Capped { .. }));
    if !capped {
        evs.extend(d.finish());
    }
    if !evs
        .iter()
        .any(|e| matches!(e, QueryEvent::Finished(_) | QueryEvent::Capped { .. }))
    {
        evs.push(QueryEvent::Finished(Finish::default()));
    }
    evs
}

/// The select-types fixture's SQL and its replayed events.
pub fn types_events() -> (String, Vec<QueryEvent>) {
    let v: serde_json::Value = serde_json::from_str(TYPES).unwrap_or_default();
    let sql = v["request"]["sql"]
        .as_str()
        .unwrap_or("SELECT 1")
        .to_owned();
    let tag = v["response"]["headers"].as_array().and_then(|h| {
        h.iter()
            .find(|p| p[0] == "X-ClickHouse-Exception-Tag")
            .and_then(|p| p[1].as_str().map(str::to_owned))
    });
    let body: String = v["response"]["chunks"]
        .as_array()
        .map(|cs| cs.iter().filter_map(|c| c["body"].as_str()).collect())
        .unwrap_or_default();
    (sql, decode(&body, 100_000, tag))
}

/// `n` generated rows: id, ts, user, a nullable count, a ratio with NaN, and tags.
pub fn generated(n: usize) -> String {
    let mut b = String::with_capacity(n * 96);
    b.push_str("[\"id\",\"ts\",\"user\",\"hits\",\"ratio\",\"tags\"]\n");
    b.push_str(
        "[\"UInt64\",\"DateTime\",\"String\",\"Nullable(Int32)\",\"Float64\",\"Array(String)\"]\n",
    );
    const USERS: [&str; 5] = ["ada", "grace", "linus", "barbara", "ken"];
    for i in 0..n {
        let (h, m, sec) = ((i / 3600) % 24, (i / 60) % 60, i % 60);
        let hits = if i % 7 == 3 {
            "null".to_owned()
        } else {
            ((i * 7919) % 100_000).to_string()
        };
        let ratio = if i % 11 == 5 {
            "\"nan\"".to_owned()
        } else {
            format!("{:.4}", ((i * 37) % 1000) as f64 / 1000.0)
        };
        let _ = writeln!(
            b,
            "[{},\"2026-11-06 {h:02}:{m:02}:{sec:02}\",\"{}\",{hits},{ratio},[\"t{}\",\"x\"]]",
            1_000_000 + i,
            USERS[i % 5],
            i % 13
        );
    }
    b
}

pub fn types(s: &mut AppState) {
    let (sql, evs) = types_events();
    let id = tab(s, &format!("{sql};\n"));
    run(s, id, vec![evs], 2);
}

pub fn hundred_k(s: &mut AppState) {
    let id = tab(
        s,
        "SELECT id, ts, user, hits, ratio, tags FROM analytics.events LIMIT 100000;\n",
    );
    run(s, id, vec![decode(&generated(100_000), 100_000, None)], 412);
    if let Some(e) = s.query.tab_mut(id).results.entries.first_mut() {
        e.reveal = Some(50_000);
    }
}

pub fn capped(s: &mut AppState) {
    let id = tab(
        s,
        "SELECT id, ts, user, hits, ratio, tags FROM analytics.events;\n",
    );
    run(s, id, vec![decode(&generated(100_050), 100_000, None)], 380);
}

pub fn multi(s: &mut AppState) {
    let id = tab(
        s,
        "SELECT toStartOfHour(ts) AS h, count() AS n FROM analytics.events GROUP BY h ORDER BY h;\n\
         INSERT INTO analytics.daily SELECT * FROM analytics.events_hourly;\n\
         SELECT * FROM analytics.missing;\n",
    );
    let rows = decode(
        "[\"h\",\"n\"]\n[\"DateTime\",\"UInt64\"]\n\
         [\"2026-11-06 00:00:00\",51204]\n[\"2026-11-06 01:00:00\",48977]\n\
         [\"2026-11-06 02:00:00\",50311]\n",
        100_000,
        None,
    );
    let insert = vec![QueryEvent::Finished(Finish {
        summary: Some(Progress {
            written_rows: 1_234,
            read_rows: 1_234,
            ..Progress::default()
        }),
        ..Finish::default()
    })];
    let fail = parse_exception(UNKNOWN_TABLE)
        .map(QueryError::Server)
        .map_or_else(Vec::new, |e| vec![QueryEvent::Failed(e)]);
    run(s, id, vec![rows, insert, fail], 120);
}

/// Three rows whose `attrs` is a `Map(String, Array(UInt64))`.
pub const MAP_ROWS: &str = "[\"id\",\"name\",\"attrs\"]\n\
    [\"UInt64\",\"String\",\"Map(String, Array(UInt64))\"]\n\
    [1,\"alpha\",{\"clicks\":[3,1,4],\"views\":[15,9,26,53]}]\n\
    [2,\"beta\",{}]\n\
    [3,\"gamma\",{\"clicks\":[2,7]}]\n";

pub fn map_tab(s: &mut AppState) -> TabId {
    let id = tab(s, "SELECT id, name, attrs FROM analytics.profiles;\n");
    run(s, id, vec![decode(MAP_ROWS, 100_000, None)], 9);
    id
}

pub fn expand(s: &mut AppState) {
    let id = map_tab(s);
    if let Some(e) = s.query.tab_mut(id).results.entries.first_mut() {
        e.table.select("0");
        e.cursor_col = 2;
        e.expanded = Some((0, 2));
    }
}

pub fn empty(s: &mut AppState) {
    let id = tab(
        s,
        "SELECT id, ts, user FROM analytics.events WHERE id = 0;\n",
    );
    let evs = decode(
        "[\"id\",\"ts\",\"user\"]\n[\"UInt64\",\"DateTime\",\"String\"]\n",
        100_000,
        None,
    );
    run(s, id, vec![evs], 3);
}

pub fn raw(s: &mut AppState) {
    let id = tab(
        s,
        "SELECT number AS n, toString(number * 7) AS s FROM numbers(40) FORMAT CSV;\n",
    );
    let mut csv = String::new();
    for i in 0..40 {
        let _ = writeln!(csv, "{i},\"{}\"", i * 7);
    }
    let evs = vec![
        QueryEvent::Bytes(csv.into_bytes().into()),
        QueryEvent::Finished(Finish::default()),
    ];
    run(s, id, vec![evs], 4);
}

pub fn loading(s: &mut AppState) {
    let id = tab(
        s,
        "SELECT user, count() FROM analytics.events GROUP BY user;\n",
    );
    run(s, id, vec![Vec::new()], 0);
}
