//! Lineage metrics scenes (WB-038), on the WB-035 seed with the cache primed from
//! `fixtures/lineage/metrics/`: `lineage-metrics` (seed with traffic), `lineage-metrics-errors` (a
//! failing MV, its edge picked), `lineage-metrics-logs-off` (no part_log, no query_views_log),
//! `lineage-metrics-kafka` (two samples, so the Kafka edge has a rate) and
//! `lineage-metrics-loading` (on, nothing read yet). Each fits the whole graph on its first layout,
//! as turning metrics on does (FU-10), so no node, chip or lane header is cut.

use wb_lineage::{EdgeId, MetricRows};

use super::metrics;
use super::scenes::{local, prime, seed_tab};
use super::source::{FixtureLineageSource, fixtures_dir};
use crate::shell::TabId;
use crate::state::AppState;

/// `fixtures/lineage/metrics/<name>`.
pub fn rows(name: &str) -> MetricRows {
    let path = fixtures_dir().join("metrics").join(name);
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The Kafka fixture's samples, in order.
pub fn kafka_samples() -> Vec<MetricRows> {
    let path = fixtures_dir().join("metrics/kafka-samples.json");
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| serde_json::from_value(v["samples"].clone()).ok())
        .unwrap_or_default()
}

/// Metrics on for tab `id`.
pub fn turn_on(s: &mut AppState, id: TabId) {
    if !metrics::is_on(s, id) {
        metrics::toggle(s, id);
    }
}

/// The canvas size at the 1280×800 snapshot with the legend row (a one-frame `--snap` never sees
/// a layout, so the fit uses it).
const SNAP_VIEWPORT: [f32; 2] = [720.0, 600.0];

/// The whole graph fitted as metrics fit it (down to the chips' zoom), at the snapshot's canvas
/// size now and on the first live layout.
fn fit_whole(s: &mut AppState, id: TabId) {
    if let Some(tab) = s.lineage.tabs.get_mut(&id) {
        tab.fit_whole = true;
        tab.viewport = Some(SNAP_VIEWPORT);
        tab.fit_pending = true;
        super::canvas::fit_if_pending(tab);
        tab.viewport = None;
        tab.fit_pending = true;
    }
}

fn seed_with(s: &mut AppState, samples: &[MetricRows]) -> TabId {
    let id = seed_tab(s);
    turn_on(s, id);
    for m in samples {
        metrics::prime(s, &local(), m.clone());
    }
    id
}

pub fn traffic(s: &mut AppState) {
    let id = seed_with(s, &[rows("seed-traffic.json")]);
    fit_whole(s, id);
}

pub fn errors(s: &mut AppState) {
    let id = seed_with(s, &[rows("seed-errors.json")]);
    metrics::select_edge(
        s,
        id,
        EdgeId("t:raw.mv_geo->t:mart.events_geo:WritesTo".into()),
    );
    fit_whole(s, id);
}

pub fn logs_off(s: &mut AppState) {
    let id = seed_with(s, &[rows("logs-off.json")]);
    fit_whole(s, id);
}

pub fn loading(s: &mut AppState) {
    let id = seed_tab(s);
    turn_on(s, id);
    fit_whole(s, id);
}

pub fn kafka(s: &mut AppState) {
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", "/fixture/acme") {
        s.services.error = Some(format!("m0-demo: {e}"));
    }
    prime(
        s,
        &local(),
        FixtureLineageSource::named("kafka-mv-chain.json").load_now(),
    );
    let id = super::open_at(s, local(), None, None);
    turn_on(s, id);
    for m in kafka_samples().into_iter().take(2) {
        metrics::prime(s, &local(), m);
    }
    fit_whole(s, id);
}
