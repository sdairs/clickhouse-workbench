//! WB-040's scenes, on WB-039's `connections-cloud` scenario (local `default`, Cloud `prod-eu`),
//! sides landed from fixtures (scenes can't await), compared at a fixed time:
//!
//! - `migration-preview`: `prod-eu` LEFT (`fixtures/compare/migrations/drift-left.json`) against
//!   local `default` RIGHT (`drift-right.json`): the preview over the Compare tab.
//! - `migration-preview-nothing`: only expected differences: "Left already matches right".
//! - `migration-query-tab`: local `default` LEFT against `prod-eu`: the saved script opened.
//! - `migration-query-tab-prod`: `prod-eu` LEFT, tagged prod: the opened tab is read-only.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wb_core::compare_pairs::ComparePair;
use wb_core::{EnvTag, TargetId};

use super::{Preview, open_saved, preview_for};
use crate::features::compare::load::{SideData, SideRows};
use crate::features::compare::scenes::{self as cs, find, fixtures_dir};
use crate::features::compare::{Draft, Side, land_side, open, start};
use crate::state::AppState;

/// When the scenes compared: 2026-11-06T12:04:51Z.
pub fn compared_at() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_793_966_691)
}

/// The drift pair's database.
pub const DRIFT_DB: &str = "shop";

/// `fixtures/compare/<rel>` as a side of `target` on `db`.
pub fn side(rel: &str, target: TargetId, db: &str) -> Box<SideData> {
    let rows: SideRows = std::fs::read_to_string(fixtures_dir().join(rel))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    Box::new(rows.into_data(target, db))
}

/// The Compare tab on `left` ⇄ `right` (display names) over `db`, both sides landed.
fn compared(
    s: &mut AppState,
    (left, lrel): (&str, &str),
    (right, rrel): (&str, &str),
    db: &str,
) -> Option<(TargetId, TargetId)> {
    cs::prime(s);
    let (l, r) = (find(s, left)?, find(s, right)?);
    open(s);
    s.compare.draft = Draft {
        left: Some(l.clone()),
        right: Some(r.clone()),
        left_db: db.into(),
        right_db: None,
    };
    start(s, ComparePair::new(l.clone(), r.clone(), db, compared_at()));
    land_side(s, Side::Left, Ok(side(lrel, l.clone(), db)));
    land_side(s, Side::Right, Ok(side(rrel, r.clone(), db)));
    Some((l, r))
}

/// The Compare tab on `prod-eu` LEFT ⇄ local `default` RIGHT over the drift pair, `prod-eu`
/// tagged prod when `prod`: the LEFT target.
pub fn drift_pair(s: &mut AppState, prod: bool) -> Option<TargetId> {
    let (l, _) = compared(
        s,
        ("prod-eu", "migrations/drift-left.json"),
        ("default", "migrations/drift-right.json"),
        DRIFT_DB,
    )?;
    if prod {
        s.env_tags.use_store(None);
        s.env_tags.tags.set(&l, EnvTag::Prod);
    }
    Some(l)
}

fn drift(s: &mut AppState, prod: bool) -> Option<Preview> {
    drift_pair(s, prod)?;
    preview_for(s, compared_at())
}

/// Opens `p` as if saved into the scene project, its Schema pane primed from the LEFT side.
fn opened(s: &mut AppState, p: &Preview) {
    let path = PathBuf::from(cs::PROJECT).join(&p.file_name);
    open_saved(s, p, &path, compared_at());
    prime_schema(s);
}

/// The LEFT side's database and objects as the Schema pane would load them (FU-19): the tab's
/// bound database, opened, instead of the generic catalog fixture. Scenes can't await a load.
pub fn prime_schema(s: &mut AppState) {
    use crate::features::schema::load::land;
    use crate::features::schema::state::{Job, Payload};
    use wb_query::catalog::{DatabaseInfo, DbObjects, TableInfo, engine::classify_engine};
    let Some(c) = s.compare.comparison() else {
        return;
    };
    let inv = c.left.clone();
    let db = inv.database.clone();
    let tables: Vec<TableInfo> = inv
        .objects
        .values()
        .map(|o| {
            let (kind, badge) = classify_engine(&o.engine, Some(&o.raw));
            TableInfo {
                database: db.clone(),
                name: o.name.clone(),
                engine: o.engine.clone(),
                engine_full: o.engine.clone(),
                kind,
                badge,
                uuid: String::new(),
                total_rows: o.total_rows,
                total_bytes: None,
                comment: String::new(),
                partition_key: String::new(),
                sorting_key: String::new(),
                primary_key: String::new(),
                sampling_key: String::new(),
                refreshable: o.raw.contains(" REFRESH "),
                mv_target: None,
                modified: String::new(),
            }
        })
        .collect();
    let info = DatabaseInfo {
        name: db.clone(),
        engine: inv.db_engine.clone(),
        comment: String::new(),
        tables: tables.len() as u64,
        bytes: 0,
        rows: tables.iter().filter_map(|t| t.total_rows).sum(),
    };
    let target = inv.target.clone();
    s.schema.current = Some(target.clone());
    land(
        s,
        &target,
        Job::Databases,
        Ok(Payload::Databases(vec![info])),
    );
    land(
        s,
        &target,
        Job::Objects(db.clone()),
        Ok(Payload::Objects(DbObjects::new(
            tables,
            Default::default(),
            Vec::new(),
        ))),
    );
    let show_system = s.schema.show_system;
    let t = s.schema.target_mut(&target);
    let mut input = t.build_input(show_system);
    use crate::features::schema::tree::{Group, NodeId};
    input.open = std::iter::once(NodeId::Database(db.clone()).id())
        .chain(
            Group::ALL
                .iter()
                .map(|g| NodeId::Group(db.clone(), *g).id()),
        )
        .collect();
    t.tree = crate::features::schema::tree::build(&input);
    t.dirty = false;
    t.next_fingerprint = f64::MAX;
}

pub fn preview(s: &mut AppState) {
    s.migration.preview = drift(s, false);
}

pub fn preview_nothing(s: &mut AppState) {
    let Some((_, r)) = compared(
        s,
        ("default", "local-seed.json"),
        ("prod-eu", "cloud-seed.json"),
        cs::DB,
    ) else {
        return;
    };
    // Without the one real change: only expected differences remain.
    let mut cloud = side("cloud-seed.json", r, cs::DB);
    if let Some(o) = cloud.inv.objects.get_mut("events") {
        o.ddl = o.ddl.replace("LowCardinality(String)", "String");
    }
    for c in cloud.inv.columns.values_mut().flatten() {
        c.ty = c.ty.replace("LowCardinality(String)", "String");
    }
    land_side(s, Side::Right, Ok(cloud));
    s.migration.preview = preview_for(s, compared_at());
}

pub fn query_tab(s: &mut AppState) {
    if compared(
        s,
        ("default", "local-seed.json"),
        ("prod-eu", "cloud-seed.json"),
        cs::DB,
    )
    .is_none()
    {
        return;
    }
    if let Some(p) = preview_for(s, compared_at()) {
        opened(s, &p);
    }
}

pub fn query_tab_prod(s: &mut AppState) {
    if let Some(p) = drift(s, true) {
        opened(s, &p);
    }
}
