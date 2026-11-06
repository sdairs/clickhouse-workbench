//! History and saved-query scenes over `scenarios/saved-queries.toml` (project `/fixture/acme`):
//! `history-pane` (two pinned and twenty runs), `history-search` (a query typed, filtered),
//! `history-empty`, `history-loading`, `history-saved` (the Cloud list), `history-saved-oauth`
//! (writes disabled), `history-saved-empty`, `history-saved-error`, `history-save-dialog` and
//! `history-params` (the bar with two parameters). History clocks are fixed, so relative times
//! never change between runs.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wb_core::TargetId;
use wb_core::history::{EntryStats, HistoryEntry, Outcome, Route};

use super::{Load, PANE_ID, SAVED_PANE_ID};
use crate::features::query::side_pane;
use crate::shell::TabId;
use crate::state::AppState;

pub const PROJECT: &str = "/fixture/acme";
pub const ORG: &str = "00000000-0000-4000-8000-000000000001";
/// `analytics`, the Cloud service the saved queries belong to.
pub const SERVICE: &str = "00000000-0000-4000-8000-000000000002";

/// The scenes' "now": 2026-11-06 12:00 UTC.
pub fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_793_966_400)
}

/// `scenario` primed, the active target set, one query tab on `target` (by display name)
/// holding `sql`, its side pane on `pane`.
pub fn tab_on(s: &mut AppState, scenario: &str, target: &str, sql: &str, pane: &str) -> TabId {
    if let Err(e) = crate::services::prime(s, scenario, PROJECT) {
        s.services.error = Some(e.to_string());
    }
    let target = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == target)
        .map(|t| t.id.clone());
    s.query.active_target = target;
    let id = crate::features::query::new_tab(s);
    let t = s.query.tab_mut(id);
    t.set_text(sql);
    t.database = Some("analytics".into());
    t.edit.focused = false;
    side_pane::show(s, id, pane);
    s.history.clock = Some(now());
    id
}

pub fn local() -> TargetId {
    TargetId::LocalClickHouse {
        project: PROJECT.into(),
        name: "default".into(),
    }
}

pub fn analytics() -> TargetId {
    TargetId::CloudService {
        org: ORG.into(),
        id: SERVICE.into(),
    }
}

fn run(target: &TargetId, name: &str, mins_ago: u64, sql: &str) -> HistoryEntry {
    let ts = now() - Duration::from_secs(mins_ago * 60);
    let mut e = HistoryEntry::run(target.clone(), name, ts, sql);
    e.database = Some("analytics".into());
    e.kind = "select".into();
    e.stats = EntryStats {
        result_rows: Some(24 + mins_ago % 300),
        read_rows: Some(1_200_000),
        read_bytes: Some(38 << 20),
        written_rows: Some(0),
        elapsed_ms: Some(41 + (mins_ago * 7) % 900),
    };
    e
}

/// Two pinned runs and twenty others across `default` and `analytics`, with an error, a
/// cancelled run and three identical runs in a row.
pub fn entries() -> Vec<HistoryEntry> {
    let l = local();
    let a = analytics();
    let mut out = Vec::new();
    let mut p1 = run(
        &l,
        "default",
        60 * 24 * 6,
        "SELECT count() FROM analytics.orders",
    );
    p1.pinned = true;
    let mut p2 = run(
        &l,
        "default",
        60 * 24 * 3,
        "SELECT toStartOfHour(ts) AS h, count() FROM analytics.events GROUP BY h ORDER BY h",
    );
    p2.pinned = true;
    out.push(p1);
    out.push(p2);
    let sqls = [
        "SELECT * FROM analytics.orders WHERE status = 'paid' LIMIT 100",
        "SHOW TABLES FROM analytics",
        "SELECT user_id, sum(total) FROM analytics.orders GROUP BY user_id ORDER BY 2 DESC LIMIT 10",
        "INSERT INTO analytics.events SELECT * FROM analytics.events_staging",
        "SELECT count() FROM analytics.events WHERE ts > now() - INTERVAL 1 DAY",
        "DESCRIBE TABLE analytics.orders",
        "SELECT * FROM analytics.order_items WHERE order_id = 1042",
        "SELECT name, engine FROM system.tables WHERE database = 'analytics'",
        "OPTIMIZE TABLE analytics.events FINAL",
        "SELECT quantile(0.95)(elapsed) FROM analytics.requests",
        "SELECT uniq(user_id) FROM analytics.events",
        "SELECT * FROM system.parts WHERE table = 'events' AND active",
        "SELECT count() FROM analytics.sessions",
        "SELECT max(ts) FROM analytics.events",
        "SELECT * FROM analytics.orders ORDER BY created_at DESC LIMIT 20",
        "SELECT country, count() FROM analytics.sessions GROUP BY country",
        "SELECT 1",
    ];
    for (i, sql) in sqls.iter().enumerate() {
        let mins = (sqls.len() - i) as u64 * 37 + 12;
        let (t, n) = if i % 3 == 1 {
            (&a, "analytics")
        } else {
            (&l, "default")
        };
        let mut e = run(t, n, mins, sql);
        if i == 3 {
            e.kind = "insert".into();
            e.stats.result_rows = None;
            e.stats.written_rows = Some(51_204);
        }
        if i == 6 {
            e.outcome = Outcome::Error;
            e.error = Some((60, Some("UNKNOWN_TABLE".into())));
            e.stats.result_rows = None;
        }
        if i == 9 {
            e.outcome = Outcome::Cancelled;
            e.stats.result_rows = None;
        }
        if n == "analytics" {
            e.route = Route::QueryApi;
        } else {
            e.query_id = Some(format!("00000000-0000-4000-8000-{:012}", 200 + i));
        }
        out.push(e);
    }
    // Three identical runs in a row: one row `×3`.
    for m in [4, 3, 2] {
        out.push(run(
            &l,
            "default",
            m,
            "SELECT count() FROM analytics.orders WHERE status = 'paid'",
        ));
    }
    // Fixed ids (UUIDv7 from the start time and the index), so every run's tree is the same.
    for (i, e) in out.iter_mut().enumerate() {
        let ms =
            e.ts.duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
        e.id = uuid::Builder::from_unix_timestamp_millis(ms, &[i as u8; 10]).into_uuid();
    }
    out
}

fn seeded(s: &mut AppState, entries: Vec<HistoryEntry>) {
    s.history.entries = Arc::new(entries);
    s.history.load = Load::Ready;
    s.history.version += 1;
}

pub fn pane(s: &mut AppState) {
    tab_on(s, "saved-queries.toml", "default", "", PANE_ID);
    seeded(s, entries());
    let first = s.history.entries.iter().find(|e| e.pinned).map(|e| e.id);
    s.history.cursor = first;
}

pub fn search(s: &mut AppState) {
    tab_on(s, "saved-queries.toml", "default", "", PANE_ID);
    seeded(s, entries());
    s.history.scope = super::Scope::All;
    s.history.search.replace_text("orders");
    s.history.search.focused = true;
}

pub fn empty(s: &mut AppState) {
    tab_on(s, "saved-queries.toml", "default", "", PANE_ID);
    seeded(s, Vec::new());
}

pub fn loading(s: &mut AppState) {
    tab_on(s, "saved-queries.toml", "default", "", PANE_ID);
    // A load that never lands: its sender is kept alive for the scene's life.
    let (tx, rx) = std::sync::mpsc::channel();
    std::mem::forget(tx);
    s.history.load = Load::Loading(rx);
}

const SAVED_SQL: &str = "SELECT count()\nFROM shop.orders\nWHERE created_at >= {since:DateTime}\n  AND status = {status:String}\n";

pub fn saved(s: &mut AppState) {
    tab_on(
        s,
        "saved-queries.toml",
        "analytics",
        SAVED_SQL,
        SAVED_PANE_ID,
    );
    s.history.saved.cursor = Some("00000000-0000-4000-8000-000000000101".into());
}

fn flag(s: &AppState, f: &str) {
    if let Some(fake) = s.services.fake() {
        fake.set_flag(f);
    }
}

pub fn saved_oauth(s: &mut AppState) {
    tab_on(
        s,
        "saved-queries.toml",
        "analytics",
        SAVED_SQL,
        SAVED_PANE_ID,
    );
    flag(s, "oauth");
}

pub fn saved_empty(s: &mut AppState) {
    tab_on(
        s,
        "saved-queries.toml",
        "analytics",
        SAVED_SQL,
        SAVED_PANE_ID,
    );
    flag(s, "empty-saved");
}

pub fn saved_error(s: &mut AppState) {
    tab_on(
        s,
        "saved-queries.toml",
        "analytics",
        SAVED_SQL,
        SAVED_PANE_ID,
    );
    flag(s, "saved-error");
}

pub fn save_dialog(s: &mut AppState) {
    let tab = tab_on(
        s,
        "saved-queries.toml",
        "analytics",
        SAVED_SQL,
        SAVED_PANE_ID,
    );
    let defaults = [
        ("since".to_owned(), "2026-11-01 00:00:00".to_owned()),
        ("status".to_owned(), "paid".to_owned()),
    ]
    .into_iter()
    .collect();
    super::params::prefill(s, tab, &defaults);
    super::params::poll(s);
    super::saved::open_dialog(s);
    if let Some(d) = s.history.saved.dialog.as_mut() {
        d.name.replace_text("Order count");
        d.database.replace_text("shop");
    }
}

pub fn params(s: &mut AppState) {
    let tab = tab_on(s, "saved-queries.toml", "default", SAVED_SQL, PANE_ID);
    seeded(s, entries());
    let defaults = [
        ("since".to_owned(), "2026-11-01 00:00:00".to_owned()),
        ("status".to_owned(), "paid".to_owned()),
    ]
    .into_iter()
    .collect();
    super::params::prefill(s, tab, &defaults);
}
