//! The Compare scenes (WB-039), on the `connections-cloud` scenario (project `/fixture/acme`: local
//! `default` running, Cloud `prod-eu` running and `staging-eu` idle). Scenes can't await, so each
//! side is landed from `fixtures/compare/*-seed.json` (the WB-034 seed's `raw` database locally;
//! the same schema on SharedMergeTree, Cloud's storage policy and one real column change in
//! Cloud), and the Cloud side's service settings from `fixtures/chctl/cloud-service-settings-list.json`.
//!
//! - `compare-pairs`: no run yet, three remembered pairs.
//! - `compare-loading`: both sides reading.
//! - `compare-local-vs-cloud`: `events` selected: a real column change beside expected engine and
//!   setting differences.
//! - `compare-same`: the Cloud side without the column change: only expected differences.
//! - `compare-one-side-error`: the left is unreachable; the right's objects still show.
//! - `compare-version`, `compare-settings`, `compare-rows`: the other pages.
//! - `compare-wake`: `staging-eu` is idle and asks before waking.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wb_core::TargetId;
use wb_core::compare_pairs::ComparePair;

use super::load::{SideData, SideRows};
use super::{CloudSettings, Draft, Page, Side, SideState, land_side, open, start};
use crate::features::connections::ErrorView;
use crate::state::AppState;

pub const PROJECT: &str = "/fixture/acme";
pub const SCENARIO: &str = "connections-cloud.toml";
pub const DB: &str = "raw";
/// The diff pane's width at the 1280×800 snapshot, which a one-frame `--snap` never lays out:
/// it decides split or unified (`summary::fits_split`).
pub const SNAP_DIFF_W: f32 = 435.0;

/// `workbench/fixtures/compare/`.
pub fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/compare")
}

/// A seed file's rows.
pub fn rows(file: &str) -> SideRows {
    std::fs::read_to_string(fixtures_dir().join(file))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// A seed file as a side of `target`.
pub fn seed(file: &str, target: TargetId) -> Box<SideData> {
    Box::new(rows(file).into_data(target, DB))
}

/// The Cloud service settings fixture.
pub fn service_settings() -> Vec<(String, String)> {
    std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/chctl/cloud-service-settings-list.json"),
    )
    .ok()
    .and_then(|t| {
        wb_chctl::decode::<wb_chctl::models::cloud_service_settings::ServiceSettingsList>(&t).ok()
    })
    .map(|l| l.pairs())
    .unwrap_or_default()
}

pub fn prime(s: &mut AppState) {
    if let Err(e) = crate::services::prime(s, SCENARIO, PROJECT) {
        s.services.error = Some(format!("{SCENARIO}: {e}"));
    }
    // The pairs file is the scene's own (a memory store headless).
    s.compare.store_loaded = true;
    s.compare.diff_w = Some(SNAP_DIFF_W);
}

/// The ClickHouse target named `name`.
pub fn find(s: &AppState, name: &str) -> Option<TargetId> {
    s.inventory
        .store
        .iter()
        .find(|t| t.display_name == name && t.kind == wb_core::Engine::ClickHouse)
        .map(|t| t.id.clone())
}

fn at(mins_ago: u64) -> SystemTime {
    SystemTime::now()
        .checked_sub(Duration::from_secs(mins_ago * 60))
        .unwrap_or(UNIX_EPOCH)
}

/// Opens the tab and starts `left` ↔ `right` on [`DB`] (nothing loads headless).
fn begin(s: &mut AppState, left: &str, right: &str) -> Option<(TargetId, TargetId)> {
    prime(s);
    let (l, r) = (find(s, left)?, find(s, right)?);
    open(s);
    s.compare.draft = Draft {
        left: Some(l.clone()),
        right: Some(r.clone()),
        left_db: DB.into(),
        right_db: None,
    };
    start(s, ComparePair::new(l.clone(), r.clone(), DB, at(0)));
    Some((l, r))
}

/// Local `default` against `prod-eu`, both loaded (the right from `right_seed`).
fn loaded(s: &mut AppState, right_seed: &str) -> Option<(TargetId, TargetId)> {
    let (l, r) = begin(s, "default", "prod-eu")?;
    land_side(s, Side::Left, Ok(seed("local-seed.json", l.clone())));
    land_side(s, Side::Right, Ok(seed(right_seed, r.clone())));
    if let Some(run) = s.compare.run.as_mut() {
        run.cloud[Side::Right.i()] = CloudSettings::Ready(service_settings());
    }
    Some((l, r))
}

pub fn pairs(s: &mut AppState) {
    prime(s);
    let (Some(l), Some(p), Some(st)) = (
        find(s, "default"),
        find(s, "prod-eu"),
        find(s, "staging-eu"),
    ) else {
        return;
    };
    s.compare
        .store
        .touch(ComparePair::new(l.clone(), p.clone(), DB, at(5)));
    let mut mapped = ComparePair::new(l.clone(), st.clone(), "analytics", at(180));
    mapped.right_db = "analytics_prod".into();
    s.compare.store.touch(mapped);
    let mut named = ComparePair::new(st, p, DB, at(60 * 24 * 3));
    named.name = Some("staging ⇄ prod".into());
    s.compare.store.touch(named);
    open(s);
    s.compare.draft.left = Some(l);
}

pub fn loading(s: &mut AppState) {
    if begin(s, "default", "prod-eu").is_none() {
        return;
    }
    if let Some(r) = s.compare.run.as_mut() {
        r.sides = [
            SideState::Loading {
                step: 3,
                what: "database",
            },
            SideState::Loading {
                step: 1,
                what: "tables",
            },
        ];
    }
}

pub fn local_vs_cloud(s: &mut AppState) {
    if loaded(s, "cloud-seed.json").is_some() {
        super::select(s, "events", None);
    }
}

pub fn same(s: &mut AppState) {
    let Some((l, r)) = begin(s, "default", "prod-eu") else {
        return;
    };
    land_side(s, Side::Left, Ok(seed("local-seed.json", l)));
    let mut cloud = seed("cloud-seed.json", r);
    // Without the real change: what an operator sees between staging and prod.
    if let Some(o) = cloud.inv.objects.get_mut("events") {
        o.ddl = o.ddl.replace("LowCardinality(String)", "String");
    }
    if let Some(c) = cloud.inv.columns.get_mut("events") {
        for col in c.iter_mut() {
            col.ty = col.ty.replace("LowCardinality(String)", "String");
        }
    }
    land_side(s, Side::Right, Ok(cloud));
    super::select(s, "geo", None);
}

pub fn one_side_error(s: &mut AppState) {
    let Some((_, r)) = begin(s, "default", "prod-eu") else {
        return;
    };
    land_side(
        s,
        Side::Left,
        Err(ErrorView {
            message: "default: connection refused on 127.0.0.1:8123 (is the server running?)"
                .into(),
            details: Some(
                "error trying to connect: tcp connect error: Connection refused (os error 61)"
                    .into(),
            ),
        }),
    );
    land_side(s, Side::Right, Ok(seed("cloud-seed.json", r)));
}

pub fn version(s: &mut AppState) {
    if loaded(s, "cloud-seed.json").is_some() {
        s.compare.page = Page::Version;
    }
}

pub fn settings(s: &mut AppState) {
    if loaded(s, "cloud-seed.json").is_some() {
        s.compare.page = Page::Settings;
    }
}

pub fn rows_page(s: &mut AppState) {
    if loaded(s, "cloud-seed.json").is_none() {
        return;
    }
    s.compare.page = Page::Rows;
    if let Some(r) = s.compare.run.as_mut() {
        for (side, n) in [(0, 1_200_311u64), (1, 48_000_912u64)] {
            r.counts.exact[side].insert("events".into(), Ok(n));
            r.counts.exact[side].insert("geo".into(), Ok(250));
        }
        r.counts.exact[1].insert(
            "pg_users".into(),
            Err("Code 1001: connection refused".into()),
        );
        // Mid-count: the progress line and "counting…" cells (FU-19).
        r.counts.running = true;
    }
}

pub fn wake(s: &mut AppState) {
    let Some((l, _)) = begin(s, "default", "staging-eu") else {
        return;
    };
    land_side(s, Side::Left, Ok(seed("local-seed.json", l)));
}
