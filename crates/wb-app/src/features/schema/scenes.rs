//! The schema browser's scenes (WB-029), over the `m0-demo` inventory with a query tab on the
//! local `default` server and the catalog from the captured `catalog-*` cassettes (decoded here,
//! with no server: scenes cannot await): `schema-loading`, `schema-databases`,
//! `schema-expanded` (a database with all four groups, a table with columns), `schema-filter`
//! (a server hit under an unexpanded database), `schema-error` (a database load failed),
//! `schema-error-notice` (FU-14: the load failed with chctl's update notice after the 497; the
//! inspector shows the real error with Details and Retry), `schema-inspector` (DDL shown) and
//! `schema-50k` (generated).

use std::collections::HashMap;

use serde_json::Value;
use wb_core::TargetId;
use wb_query::catalog::{
    ColumnInfo, DatabaseInfo, DbObjects, ObjectKind, PartsAgg, SearchHit, TableInfo, decode,
};
use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::result::ResultSet;
use wb_query::transport::QueryEvent;

use super::load::land;
use super::state::{Job, Payload};
use super::tree::{self, LoadMark, NodeId};
use crate::feature::Selection;
use crate::state::AppState;

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../fixtures/http/26.9/",
            $name,
            ".json"
        ))
    };
}

/// The decoded body of a captured cassette.
fn rows(cassette: &str) -> ResultSet {
    let v: Value = serde_json::from_str(cassette).unwrap_or(Value::Null);
    let body = v["response"]["chunks"][0]["body"]
        .as_str()
        .unwrap_or_default();
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100_000);
    let mut evs = d.feed(body.as_bytes());
    evs.extend(d.finish());
    let mut rs = ResultSet::default();
    for ev in evs {
        match ev {
            QueryEvent::Schema(s) => rs = ResultSet::new(s),
            QueryEvent::Rows(c) => rs.push(c),
            _ => {}
        }
    }
    rs
}

/// The captured database list with counts and sizes.
pub fn databases() -> Vec<DatabaseInfo> {
    let mut dbs = decode::databases(&rows(fixture!("catalog-databases")));
    decode::merge_database_stats(
        &mut dbs,
        &rows(fixture!("catalog-db-tables")),
        &rows(fixture!("catalog-db-sizes")),
    );
    dbs
}

/// The captured objects of `analytics`.
pub fn analytics() -> DbObjects {
    DbObjects::new(
        decode::tables("analytics", &rows(fixture!("catalog-tables"))),
        decode::parts(&rows(fixture!("catalog-parts"))),
        decode::dictionaries(&rows(fixture!("catalog-dictionaries"))),
    )
}

/// The captured columns of `analytics.events`.
pub fn events_columns() -> Vec<ColumnInfo> {
    decode::columns(&rows(fixture!("catalog-columns")))
}

/// The captured object search for `req`.
pub fn search_req() -> Vec<SearchHit> {
    decode::object_hits(&rows(fixture!("catalog-search-req")))
}

/// The captured `SHOW CREATE` of `analytics.events`.
pub fn ddl_events() -> String {
    decode::first_text(&rows(fixture!("catalog-show-create-events"))).unwrap_or_default()
}

/// The `m0-demo` shell with a query tab on `default` (database `analytics`), its side pane on
/// Schema. Returns the target.
pub fn behind(s: &mut AppState) -> TargetId {
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", "/fixture/acme") {
        s.services.error = Some(format!("m0-demo: {e}"));
    }
    let target = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == "default")
        .map(|t| t.id.clone());
    s.query.active_target = target.clone();
    let id = crate::features::query::new_tab(s);
    let t = s.query.tab_mut(id);
    t.set_text("SELECT count()\nFROM analytics.events\nWHERE ts > now() - INTERVAL 1 DAY\n");
    t.database = Some("analytics".into());
    t.side.selected = Some(super::ID.into());
    let target = target.unwrap_or(TargetId::Remote {
        id: uuid::Uuid::nil(),
    });
    s.schema.current = Some(target.clone());
    target
}

/// Lands the captured database list for the active query tab's target (when it is a running
/// ClickHouse target), as `poll` would after the load: other features' scenes with a query tab
/// (`query-*`, `results-*`) show a real tree instead of "Loading…", since headless runs have no
/// runtime to load on (FU-06).
pub fn prime_catalog(s: &mut AppState) {
    let Some(tab) = crate::features::query::active(s) else {
        return;
    };
    let Some(target) = s.query.tabs.get(&tab).and_then(|t| t.target.clone()) else {
        return;
    };
    let ready = s.inventory.store.get(&target).is_some_and(|t| {
        t.kind == wb_core::Engine::ClickHouse
            && matches!(
                crate::features::query::run::readiness_of(t),
                crate::features::query::state::Readiness::Ready { .. }
            )
    });
    if !ready {
        return;
    }
    s.schema.current = Some(target.clone());
    land_ok(s, &target, Job::Databases, Payload::Databases(databases()));
    show(s, &target, &[], None);
}

/// Builds the tree now with `open` rows open and `selected` selected, as `poll` would after the
/// loads landed.
fn show(s: &mut AppState, target: &TargetId, open: &[&str], selected: Option<&str>) {
    let show_system = s.schema.show_system;
    let t = s.schema.target_mut(target);
    let mut input = t.build_input(show_system);
    input.open = open.iter().map(|o| (*o).to_owned()).collect();
    input.selected = selected.map(str::to_owned);
    t.tree = tree::build(&input);
    t.dirty = false;
    t.next_fingerprint = f64::MAX;
    if let Some(sel) = selected {
        s.shell.selection = Selection::Item {
            feature: super::ID,
            id: sel.to_owned(),
        };
    }
}

fn land_ok(s: &mut AppState, t: &TargetId, job: Job, p: Payload) {
    land(s, t, job, Ok(p));
}

fn with_analytics(s: &mut AppState) -> TargetId {
    let t = behind(s);
    land_ok(s, &t, Job::Databases, Payload::Databases(databases()));
    land_ok(
        s,
        &t,
        Job::Objects("analytics".into()),
        Payload::Objects(analytics()),
    );
    land_ok(
        s,
        &t,
        Job::Columns("analytics".into(), "events".into()),
        Payload::Columns(events_columns()),
    );
    t
}

const EXPANDED: &[&str] = &[
    "db/analytics",
    "grp/analytics/tables",
    "grp/analytics/views",
    "grp/analytics/mvs",
    "grp/analytics/dicts",
    "obj/analytics/events",
];

pub fn loading(s: &mut AppState) {
    let t = behind(s);
    show(s, &t, &[], None);
}

pub fn databases_scene(s: &mut AppState) {
    let t = behind(s);
    land_ok(s, &t, Job::Databases, Payload::Databases(databases()));
    show(s, &t, &[], None);
}

pub fn expanded(s: &mut AppState) {
    let t = with_analytics(s);
    show(s, &t, EXPANDED, Some("obj/analytics/events"));
}

pub fn filter(s: &mut AppState) {
    let t = with_analytics(s);
    s.schema.filter.replace_text("req");
    let ts = s.schema.target_mut(&t);
    ts.partial.insert("logs".into(), search_req());
    show(s, &t, &["db/analytics"], None);
}

pub fn error(s: &mut AppState) {
    let t = with_analytics(s);
    s.schema.target_mut(&t).db_marks.insert(
        "logs".into(),
        LoadMark::Failed(
            "ACCESS_DENIED: default: Not enough privileges. To execute this query, it's necessary to have the grant SHOW TABLES ON logs.*".into(),
        ),
    );
    show(s, &t, &["db/analytics", "db/logs"], None);
}

/// chctl's stderr for a refused Query API statement, ending with its update notice.
pub const ACCESS_DENIED_NOTICE: &str =
    include_str!("../../../../../fixtures/chctl/cloud-service-query-access-denied-notice.stderr");

/// The `logs` load failed as [`ACCESS_DENIED_NOTICE`] maps through `map_exit` and the Query
/// API's error mapping, selected with the inspector open on its Details.
pub fn error_notice(s: &mut AppState) {
    let t = with_analytics(s);
    let e = match wb_chctl::error::map_exit(Some(1), ACCESS_DENIED_NOTICE) {
        Err(e) => super::load::load_error(&wb_query::chctl::map_error(e, None, 0)),
        Ok(()) => "the fixture exited 0".into(),
    };
    s.schema
        .target_mut(&t)
        .db_marks
        .insert("logs".into(), LoadMark::Failed(e));
    s.schema.error_details_open = true;
    show(s, &t, &["db/logs"], Some("load/db/logs"));
    s.shell.inspector.set_open(true);
}

pub fn inspector(s: &mut AppState) {
    let t = with_analytics(s);
    let id = NodeId::Object("analytics".into(), "events".into()).id();
    s.schema
        .target_mut(&t)
        .ddl
        .insert(id.clone(), Ok(ddl_events()));
    show(s, &t, EXPANDED, Some(&id));
    s.shell.inspector.set_open(true);
}

/// 50 000 MergeTree tables in one database, its Tables group open.
pub fn big(s: &mut AppState) {
    let t = behind(s);
    let mut dbs = databases();
    dbs.push(DatabaseInfo {
        name: "warehouse".into(),
        engine: "Atomic".into(),
        comment: String::new(),
        tables: 50_000,
        bytes: 50_000 * 4096,
        rows: 50_000 * 100,
    });
    dbs.sort_by(|a, b| a.name.cmp(&b.name));
    land_ok(s, &t, Job::Databases, Payload::Databases(dbs));
    land_ok(
        s,
        &t,
        Job::Objects("warehouse".into()),
        Payload::Objects(fifty_thousand("warehouse")),
    );
    show(s, &t, &["db/warehouse", "grp/warehouse/tables"], None);
}

/// `n` generated tables in `db`, each with a few parts.
pub fn generated(db: &str, n: usize) -> DbObjects {
    let mut tables = Vec::with_capacity(n);
    let mut sizes = HashMap::with_capacity(n);
    for i in 0..n {
        let name = format!("t_{i:05}");
        tables.push(TableInfo {
            database: db.into(),
            name: name.clone(),
            engine: "MergeTree".into(),
            engine_full: "MergeTree ORDER BY id".into(),
            kind: ObjectKind::Table,
            badge: "MT",
            uuid: String::new(),
            total_rows: Some(100),
            total_bytes: Some(4096),
            comment: String::new(),
            partition_key: String::new(),
            sorting_key: "id".into(),
            primary_key: "id".into(),
            sampling_key: String::new(),
            refreshable: false,
            mv_target: None,
            modified: "2026-11-06 00:00:00".into(),
        });
        sizes.insert(
            name,
            PartsAgg {
                rows: 100,
                bytes_on_disk: 4096 + i as u64,
                compressed: 2048 + i as u64,
                uncompressed: 8192,
                parts: 1,
                last_modified: "2026-11-06 00:00:00".into(),
            },
        );
    }
    DbObjects::new(tables, sizes, Vec::new())
}

fn fifty_thousand(db: &str) -> DbObjects {
    generated(db, 50_000)
}

#[cfg(test)]
mod prime_tests {
    use rune::{Env, Runtime};

    use crate::state::AppState;

    /// FU-06, FU-12 17: no scene with a Schema pane leaves it on "Loading…" (only
    /// `schema-loading` shows that state). The wiring was right: a headless scene has no runtime
    /// to load on, so a scene that opens a query tab primes the catalog as `poll` would land it.
    #[test]
    fn every_scene_with_a_schema_pane_shows_a_tree() {
        let mut checked = 0;
        for (name, apply) in crate::scenes::SCENES {
            // `app-icon` and `theme-gallery` set a process-wide flag that replaces the app for
            // every runtime after them (and every test running alongside): never apply them here.
            if matches!(*name, "schema-loading" | "app-icon" | "theme-gallery") {
                continue;
            }
            let mut s = AppState::default();
            apply(&mut s);
            let env = Env {
                system_dark: true,
                scale: 1.0,
            };
            let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
            rt.poll = Some(crate::shell::poll);
            rt.frame(0.0);
            rt.frame(1.0 / 60.0);
            let els = rt.elements();
            let Some(pane) = els.iter().find(|e| e.key.as_deref() == Some("schema/pane")) else {
                continue;
            };
            let at = pane.path.clone();
            let loading = els.iter().filter(|e| e.path.starts_with(&at)).any(|e| {
                e.key.as_deref() == Some("load/root")
                    || e.text.as_deref() == Some("Loading…")
                    || e.label.as_deref() == Some("Loading…")
            });
            assert!(!loading, "{name}: the schema pane is still loading");
            checked += 1;
        }
        assert!(checked >= 20, "only {checked} scenes show a schema pane");
    }
}
