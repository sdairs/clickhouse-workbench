//! The Map tab's scenes (WB-036), facts primed from fixtures (scenes cannot await, so `frozen`
//! keeps fetches from starting), the wall clock fixed at 2026-11-06T12:30:00Z:
//!
//! - `map-empty`: nothing set up: three empty bands and their hints.
//! - `map-local-only`: `/fixture/acme` (`default` running with WB-034's Kafka → MV chain, `test`
//!   stopped), Cloud signed out, no remotes.
//! - `map-fleet`: `map-fleet.toml` (`fleet-mixed` and `clickpipe list`) plus WB-021's remotes: `default` (Kafka, Postgres and S3 sources),
//!   `prod-eu` with two ClickPipes (one on the same Kafka brokers as `default`) and two pinned
//!   consumers, `ch-shard-a` routing a Distributed table to `ch-shard-b` and the unregistered
//!   `ch-shard-c:9000`, and the remembered `default ⇢ prod-eu` compare pair.
//! - `map-loading`: the fleet with `prod-eu` and `ch-shard-a` still fetching.
//! - `map-stale`: the fleet with `ch-shard-b` unreachable (its `remote()` edge from the 12:04
//!   fetch, at 40%), signed in with OAuth so `clickpipe list` exits 4: "ClickPipes need an API
//!   key", and `prod-eu`'s 12:04 pipe edges drawn stale (FU-19).
//! - `map-mermaid`: the fleet in the view-only Mermaid renderer.
//! - `map-one-org`, `map-load-more`: `cloud-nine-orgs` with one organization's lane (FU-21).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use uuid::Uuid;
use wb_core::compare_pairs::{ComparePair, ComparePairStore};
use wb_core::consumers::{ConsumerPin, ConsumerStore};
use wb_core::persist::{FileKind, MemoryStore};
use wb_core::remotes::{HealthState, ProbeFailure};
use wb_core::secrets::CachedSecrets;
use wb_core::{EnvTag, TargetId};
use wb_lineage::infra::ClusterRow;
use wb_lineage::{ClickPipeRow, ExtractOptions, Graph, Inputs, extract};

use super::facts;
use crate::features::remotes::scenes::{FIXTURE, SHARD_A, SHARD_B, clock};
use crate::state::AppState;

pub const PROJECT: &str = "/fixture/acme";
pub const ORG: &str = "00000000-0000-4000-8000-000000000001";
/// `prod-eu` in `fleet-mixed`.
pub const PROD_EU: &str = "00000000-0000-4000-8000-000000000005";
/// The "as of" time stale facts carry.
pub const AS_OF: &str = "12:04";

/// The canvas viewport at the snapshot size (1280×800, sidebar and inspector open), so a
/// one-frame `--snap` draws the map fitted; the fit stays pending for a live run.
const SNAP_VIEWPORT: [f32; 2] = [720.0, 650.0];

pub fn local() -> TargetId {
    TargetId::LocalClickHouse {
        project: PROJECT.into(),
        name: "default".into(),
    }
}

pub fn prod_eu() -> TargetId {
    TargetId::CloudService {
        org: ORG.into(),
        id: PROD_EU.into(),
    }
}

pub fn shard(id: Uuid) -> TargetId {
    TargetId::Remote { id }
}

/// `workbench/fixtures/`.
pub fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn json(path: &str) -> Value {
    std::fs::read_to_string(fixtures_dir().join(path))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

/// `fixtures/infra/fleet.json`.
pub fn fleet_fixture() -> Value {
    json("infra/fleet.json")
}

/// A lineage graph: a `fixtures/lineage/` file, or `fleet.json`'s inline rows for `key`.
pub fn graph(source: &str) -> Option<Graph> {
    let v = if source.ends_with(".json") {
        json(&format!("lineage/{source}"))
    } else {
        fleet_fixture()["lineage"][source].clone()
    };
    let inputs: Inputs = serde_json::from_value(v).ok()?;
    Some(extract(&inputs, &ExtractOptions::default()))
}

fn rows<T: serde::de::DeserializeOwned>(section: &str, key: &str) -> Vec<T> {
    serde_json::from_value(fleet_fixture()[section][key].clone()).unwrap_or_default()
}

fn fail(s: &mut AppState, e: impl ToString) {
    s.services.error = Some(e.to_string());
}

/// `scenario` with `/fixture/acme` open and the map's fixed clock, landed at time 0.
fn on(s: &mut AppState, scenario: &str) {
    if let Err(e) = crate::services::prime(s, &format!("{scenario}.toml"), PROJECT) {
        fail(s, e);
    }
    s.map.clock = Some(clock());
    s.map.frozen = true;
    s.env_tags.use_store(None);
    super::use_stores(s, ConsumerStore::new(), ComparePairStore::new());
}

/// WB-021's remotes on an in-memory store, health as probes left it: `ch-shard-a` up (prod),
/// `ch-shard-b` unreachable for 3 minutes.
fn remotes(s: &mut AppState) {
    s.remotes.clock = Some(clock());
    s.remotes.secrets = Some(Arc::new(CachedSecrets::new(Arc::new(
        wb_core::secrets::MemoryStore::new(),
    ))));
    let store = Arc::new(MemoryStore::with(FileKind::Remotes, FIXTURE.as_bytes()));
    if let Some(e) = s.remotes.use_store(store) {
        fail(s, e);
    }
    let now = clock();
    let p = &mut s.remotes.probes;
    let up = HealthState::Ok {
        version: "24.12.3.47".into(),
        uptime: Duration::from_secs(273_000),
        at: now - Duration::from_secs(12),
    };
    p.set_health(SHARD_A, up, now - Duration::from_secs(12));
    let down = HealthState::Failing {
        class: ProbeFailure::Tls,
        message: "invalid peer certificate: UnknownIssuer".into(),
        consecutive: 4,
        last_seen: Some(now - Duration::from_secs(185)),
        version: Some("24.12.3.47".into()),
    };
    p.set_health(SHARD_B, down, now - Duration::from_secs(20));
    s.env_tags.tags.set(&shard(SHARD_A), EnvTag::Prod);
    // The remotes feature puts them in the inventory on its poll, after the map's: do it now so a
    // one-frame snap has them.
    for r in s.remotes.registry.iter() {
        let t = r.to_target(s.remotes.probes.health(r.id), 0.0);
        s.inventory.store.apply(wb_core::Update {
            scope: wb_core::Scope::Remote(r.id),
            targets: vec![t],
            at: 0.0,
        });
    }
}

/// The local server's facts: the Kafka → MV chain, its cluster on its own TCP port.
fn local_facts(s: &mut AppState) {
    let own = ClusterRow {
        cluster: "wb_local".into(),
        shard_num: 1,
        replica_num: 1,
        host_name: "localhost".into(),
        port: 9000,
        is_local: false,
    };
    facts::prime(
        s,
        &local(),
        graph("kafka-mv-chain.json"),
        vec![own],
        None,
        AS_OF,
    );
}

/// The fleet's pins and pair.
fn stores(s: &mut AppState) {
    let mut consumers = ConsumerStore::new();
    for (i, (name, class, product)) in [
        ("orders-api", "Driver", "Python (clickhouse-connect)"),
        ("Grafana", "BI", "Grafana"),
    ]
    .into_iter()
    .enumerate()
    {
        consumers.add(ConsumerPin {
            id: Uuid::from_u128(0x36_0000 + i as u128),
            target: prod_eu(),
            name: name.into(),
            user: None,
            class: class.into(),
            product: product.into(),
            address: None,
        });
    }
    let mut pairs = ComparePairStore::new();
    pairs.touch(ComparePair::new(local(), prod_eu(), "default", clock()));
    super::use_stores(s, consumers, pairs);
}

/// `map-fleet`'s state, before the tab opens.
fn fleet(s: &mut AppState) {
    on(s, "map-fleet");
    remotes(s);
    s.env_tags.tags.set(&prod_eu(), EnvTag::Prod);
    s.env_tags.tags.set(&local(), EnvTag::Dev);
    local_facts(s);
    let prod = prod_eu().key();
    facts::prime(
        s,
        &prod_eu(),
        graph("clickpipes-cloud.json"),
        Vec::new(),
        Some(rows::<ClickPipeRow>("clickpipes", &prod)),
        AS_OF,
    );
    let a = shard(SHARD_A).key();
    facts::prime(
        s,
        &shard(SHARD_A),
        graph(&a),
        rows::<ClusterRow>("clusters", &a),
        None,
        AS_OF,
    );
    stores(s);
}

fn show(s: &mut AppState) {
    super::open(s);
    // Env tags reach the inventory on the next poll; apply them now for the one-frame snap.
    let tags = s.env_tags.tags.clone();
    s.inventory.store.set_env_tags(&tags);
    super::sync(s);
    if s.map.viewport.is_none() {
        s.map.viewport = Some(SNAP_VIEWPORT);
        s.map.fit_pending = true;
        super::view::fit_if_pending(s);
        s.map.viewport = None;
        s.map.fit_pending = true;
    }
}

pub fn empty(s: &mut AppState) {
    on(s, "fleet-first-run");
    show(s);
}

pub fn local_only(s: &mut AppState) {
    on(s, "local-servers-mixed");
    s.env_tags.tags.set(&local(), EnvTag::Dev);
    local_facts(s);
    show(s);
}

pub fn populated(s: &mut AppState) {
    fleet(s);
    show(s);
}

pub fn loading(s: &mut AppState) {
    fleet(s);
    for t in [prod_eu(), shard(SHARD_A)] {
        let e = s.map.facts.entries.entry(t).or_default();
        *e = facts::Entry {
            loading: true,
            ..facts::Entry::default()
        };
    }
    show(s);
}

pub fn stale(s: &mut AppState) {
    fleet(s);
    // Signed in with OAuth (read-only, as the toolbar says): `clickpipe list` exits 4 (FU-19).
    crate::features::lineage::pipes_auth::scene_auth(s, "oauth");
    let b = shard(SHARD_B);
    facts::prime(s, &b, graph(&b.key()), Vec::new(), None, AS_OF);
    // prod-eu keeps its 12:04 pipe rows, drawn stale; prod-eu-reader never had any.
    let reader = TargetId::CloudService {
        org: ORG.into(),
        id: "00000000-0000-4000-8000-000000000006".into(),
    };
    for t in [prod_eu(), reader] {
        let e = s.map.facts.entries.entry(t).or_default();
        e.pipes_need_sign_in = true;
        e.fetched_at = Some(0.0);
    }
    show(s);
}

pub fn mermaid(s: &mut AppState) {
    fleet(s);
    s.map.force_mermaid = true;
    show(s);
}

/// `cloud-nine-orgs` on the Map, `active` the active organization, the first `n` running Cloud
/// services' facts primed as a fetch would leave them (FU-21).
fn nine_orgs(s: &mut AppState, active: &str, n: usize) {
    crate::features::cloud_services::org_scenes::nine(s, active);
    s.map.clock = Some(clock());
    s.map.frozen = true;
    s.env_tags.use_store(None);
    super::use_stores(s, ConsumerStore::new(), ComparePairStore::new());
    let pipes: Vec<ClickPipeRow> =
        serde_json::from_value(json("chctl/cloud-clickpipe-list.json")).unwrap_or_default();
    let ids: Vec<TargetId> = facts::running_cloud(s)
        .iter()
        .take(n)
        .map(|t| t.id.clone())
        .collect();
    for id in ids {
        facts::prime(
            s,
            &id,
            graph("clickpipes-cloud.json"),
            Vec::new(),
            Some(pipes.clone()),
            AS_OF,
        );
    }
}

/// `map-one-org`: Beta Labs active (one running, one idle, one stopped); the Cloud lane is
/// "Cloud · Beta Labs", only `beta-prod` has facts, and the header says where to switch.
pub fn one_org(s: &mut AppState) {
    use crate::features::cloud_services::org_scenes::BETA;
    nine_orgs(s, BETA, facts::PAGE);
    show(s);
}

/// `map-load-more`: Alpha Analytics active with 100 running services: facts for the first 20,
/// "Facts for 20 of 100 running services" and "Load 20 more".
pub fn load_more(s: &mut AppState) {
    use crate::features::cloud_services::org_scenes::ALPHA;
    nine_orgs(s, ALPHA, facts::PAGE);
    show(s);
}
