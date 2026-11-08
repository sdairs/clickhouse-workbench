//! The Chart pane's scenes (WB-032), each a query tab on the `m0-demo` inventory's `default` server
//! (project `/fixture/acme`) with rows replayed as a transport would send them, on the Chart pane:
//! `chart-time-line` (hourly counts), `chart-category-bar` (two series per country),
//! `chart-area-multi` (three series as areas), `chart-long-format` (latency per region, pivoted),
//! `chart-gaps` (NULLs break the line), `chart-hover` (the card open at 06:00) and `chart-none`
//! (no numeric column).

use std::fmt::Write as _;
use std::time::Duration;

use crate::features::query::run::{plan, replay};
use crate::features::query::state::RunMode;
use crate::features::results::scenes::decode;
use crate::shell::TabId;
use crate::state::AppState;
use wb_query::transport::Route;

use super::{ChartKind, EntryChart, ident};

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
    // The chart gets the width the schema pane would take.
    if t.side.pane.is_open() {
        t.side.pane.toggle();
    }
    t.set_text(sql);
    t.database = Some("analytics".into());
    t.edit.focused = false;
    id
}

/// Runs the tab's one statement on `body` and opens its Chart pane.
pub fn show(s: &mut AppState, sql: &str, body: &str) -> TabId {
    let id = tab(s, sql);
    let planned = plan(&s.query.tabs[&id].edit.text, 0..0, 0, RunMode::All);
    replay(
        s,
        id,
        planned,
        Route::Http,
        vec![started_in(SERVER_TZ, decode(body, 100_000, None))],
    );
    for e in &mut s.query.tab_mut(id).results.entries {
        e.elapsed = Duration::from_millis(38);
        e.pane = Some(super::PANE.id);
    }
    // The plot's size at the snapshot size (1280×800), so a one-frame `--snap` draws the chart:
    // the plot only learns its size from its first layout, which then replaces this.
    if let Some(e) = s.query.tabs[&id].results.entries.first() {
        let mut c = EntryChart::new(ident(e));
        c.size = Some(SNAP_SIZE);
        s.chart.entries.insert((id, 0), c);
    }
    id
}

/// The scenes' server zone (`X-ClickHouse-Timezone`), as the demo rows are Berlin hours.
pub const SERVER_TZ: &str = "Europe/Berlin";

/// `events` as a transport sends them: the response headers first, with the server's zone.
fn started_in(
    tz: &str,
    mut events: Vec<wb_query::transport::QueryEvent>,
) -> Vec<wb_query::transport::QueryEvent> {
    let h = wb_query::transport::ServerHeaders {
        timezone: Some(tz.to_owned()),
        ..Default::default()
    };
    events.insert(0, wb_query::transport::QueryEvent::Started(h));
    events
}

/// The plot container's size in the scenes' 1280×800 window.
pub const SNAP_SIZE: [f32; 2] = [700.0, 199.0];

/// Sets the first entry's chart state (a picked kind, an open card) before the first frame.
fn with(s: &mut AppState, id: TabId, f: impl FnOnce(&mut EntryChart)) {
    if let Some(c) = s.chart.entries.get_mut(&(id, 0)) {
        f(c);
    }
}

/// 24 hourly counts on 2026-11-06 (Europe/Berlin).
pub fn hourly() -> String {
    let mut b = String::from("[\"h\",\"count()\"]\n[\"DateTime('Europe/Berlin')\",\"UInt64\"]\n");
    for h in 0..24u32 {
        let wave = ((f64::from(h) - 4.0) / 24.0 * std::f64::consts::TAU).sin();
        let n = 32_000.0 + 19_000.0 * wave + f64::from((h * 7919) % 4000);
        let _ = writeln!(b, "[\"2026-11-06 {h:02}:00:00\",{}]", n as u64);
    }
    b
}

pub const HOURLY_SQL: &str = "SELECT toStartOfHour(ts) AS h, count()\nFROM analytics.events\nWHERE ts >= '2026-11-06'\nGROUP BY h ORDER BY h;\n";

pub fn time_line(s: &mut AppState) {
    show(s, HOURLY_SQL, &hourly());
}

pub fn hover(s: &mut AppState) {
    let id = show(s, HOURLY_SQL, &hourly());
    with(s, id, |c| c.hover = Some(6));
}

pub fn category_bar(s: &mut AppState) {
    let mut b = String::from(
        "[\"country\",\"orders\",\"returns\"]\n[\"LowCardinality(String)\",\"UInt64\",\"UInt64\"]\n",
    );
    for (c, o, r) in [
        ("DE", 48_210, 3_120),
        ("US", 61_870, 5_410),
        ("FR", 29_450, 2_210),
        ("GB", 33_920, 1_980),
        ("NL", 12_330, 640),
        ("ES", 18_760, 1_420),
        ("IT", 21_040, 1_870),
        ("SE", 9_870, 410),
    ] {
        let _ = writeln!(b, "[\"{c}\",{o},{r}]");
    }
    show(
        s,
        "SELECT country, count() AS orders, countIf(returned) AS returns\nFROM analytics.orders GROUP BY country;\n",
        &b,
    );
}

pub fn area_multi(s: &mut AppState) {
    let mut b = String::from(
        "[\"day\",\"inserted\",\"merged\",\"mutated\"]\n[\"Date\",\"UInt64\",\"UInt64\",\"UInt64\"]\n",
    );
    for d in 1..=30u32 {
        let t = f64::from(d);
        let ins = 900.0 + 300.0 * (t / 4.0).sin() + t * 12.0;
        let mer = 520.0 + 180.0 * (t / 3.0 + 1.0).cos();
        let mu = 120.0 + 60.0 * (t / 5.0).sin().abs();
        let _ = writeln!(
            b,
            "[\"2026-10-{d:02}\",{},{},{}]",
            ins as u64, mer as u64, mu as u64
        );
    }
    let id = show(
        s,
        "SELECT event_date AS day, sum(inserted), sum(merged), sum(mutated)\nFROM system.part_log GROUP BY day ORDER BY day;\n",
        &b,
    );
    let spec = s.query.tabs[&id]
        .results
        .entries
        .first()
        .and_then(|e| super::detect(e.rows.schema(), &e.rows));
    with(s, id, |c| {
        c.spec = spec.map(|sp| super::ChartSpec {
            kind: ChartKind::Area,
            ..sp
        });
    });
}

pub fn long_format(s: &mut AppState) {
    let mut b = String::from(
        "[\"t\",\"region\",\"p95_ms\"]\n[\"DateTime\",\"LowCardinality(String)\",\"Float64\"]\n",
    );
    let regions = [
        ("eu-west-1", 42.0),
        ("us-east-1", 55.0),
        ("ap-south-1", 88.0),
        ("sa-east-1", 71.0),
    ];
    for m in 0..48u32 {
        for (i, (r, base)) in regions.iter().enumerate() {
            let v = base + 9.0 * ((f64::from(m) + i as f64 * 7.0) / 6.0).sin();
            let _ = writeln!(
                b,
                "[\"2026-11-06 {:02}:{:02}:00\",\"{r}\",{v:.1}]",
                10 + m / 4,
                (m % 4) * 15
            );
        }
    }
    show(
        s,
        "SELECT toStartOfFifteenMinutes(ts) AS t, region, quantile(0.95)(ms) AS p95_ms\nFROM analytics.requests GROUP BY t, region ORDER BY t;\n",
        &b,
    );
}

pub fn gaps(s: &mut AppState) {
    let mut b = String::from("[\"h\",\"avg_cpu\"]\n[\"DateTime\",\"Nullable(Float64)\"]\n");
    for h in 0..24u32 {
        let v = if (7..10).contains(&h) || h == 15 {
            "null".to_owned()
        } else {
            format!("{:.2}", 40.0 + 25.0 * (f64::from(h) / 3.0).sin())
        };
        let _ = writeln!(b, "[\"2026-11-06 {h:02}:00:00\",{v}]");
    }
    show(
        s,
        "SELECT toStartOfHour(ts) AS h, avg(cpu) AS avg_cpu\nFROM system.metric_log GROUP BY h ORDER BY h;\n",
        &b,
    );
}

pub fn none(s: &mut AppState) {
    let b = "[\"user\",\"last_seen\"]\n[\"String\",\"DateTime\"]\n[\"ada\",\"2026-11-06 09:12:00\"]\n[\"grace\",\"2026-11-06 10:40:00\"]\n[\"linus\",\"2026-11-06 11:05:00\"]\n";
    show(
        s,
        "SELECT user, max(ts) AS last_seen FROM analytics.events GROUP BY user;\n",
        b,
    );
}
