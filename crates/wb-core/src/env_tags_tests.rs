#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use uuid::Uuid;

use super::*;
use crate::inventory::InventoryStore;
use crate::model::{Endpoint, Engine, Protocol, Scope, Source, Status, TargetFacts, Update};
use crate::persist::{DiskStore, FileKind, MemoryStore, Paths, RawStore};

fn project() -> PathBuf {
    PathBuf::from("/fixture/acme")
}

fn target(id: TargetId, name: &str, location: Location) -> Target {
    Target {
        id,
        display_name: name.into(),
        kind: Engine::ClickHouse,
        location,
        env: None,
        status: Status::Running,
        version: None,
        endpoints: Vec::new(),
        facts: TargetFacts::default(),
        last_refreshed: 0.0,
        source: Source::CloudServiceList,
    }
}

fn cloud(id: &str, name: &str) -> Target {
    target(
        TargetId::CloudService {
            org: "00000000-0000-4000-8000-000000000001".into(),
            id: id.into(),
        },
        name,
        Location::Cloud {
            provider: "aws".into(),
            region: "eu-west-1".into(),
        },
    )
}

fn local(name: &str) -> Target {
    let mut t = target(
        TargetId::LocalClickHouse {
            project: project(),
            name: name.into(),
        },
        name,
        Location::Local { project: project() },
    );
    t.source = Source::LocalClickHouseList;
    t
}

fn all_ids() -> Vec<TargetId> {
    vec![
        TargetId::LocalClickHouse {
            project: "/fixture/odd:dir/100%".into(),
            name: "default".into(),
        },
        TargetId::LocalPostgres {
            project: project(),
            key: "default-pg17".into(),
        },
        TargetId::CloudService {
            org: "00000000-0000-4000-8000-000000000001".into(),
            id: "00000000-0000-4000-8000-000000000002".into(),
        },
        TargetId::CloudPostgres {
            org: "00000000-0000-4000-8000-000000000001".into(),
            id: "00000000-0000-4000-8000-000000000003".into(),
        },
        TargetId::Remote {
            id: Uuid::from_u128(7),
        },
    ]
}

const FIXTURE: &str = include_str!("../../../fixtures/env-tags/env-tags.toml");

#[test]
fn values_round_trip_and_custom_labels_are_validated() {
    for t in EnvTag::BUILT_IN {
        assert_eq!(EnvTag::parse_value(&t.as_value()), Some(t.clone()));
    }
    let perf = EnvTag::custom(" Perf-1 ").unwrap();
    assert_eq!(perf, EnvTag::Custom("perf-1".into()));
    assert_eq!(perf.as_value(), "custom:perf-1");
    assert_eq!(EnvTag::parse_value("custom:perf-1"), Some(perf));
    assert_eq!(EnvTag::custom("PROD"), Ok(EnvTag::Prod));
    assert_eq!(EnvTag::custom(""), Err(BadLabel::Length));
    assert_eq!(EnvTag::custom(&"a".repeat(25)), Err(BadLabel::Length));
    assert!(EnvTag::custom(&"a".repeat(24)).is_ok());
    for bad in ["a b", "a_b", "a/b", "é"] {
        assert_eq!(EnvTag::custom(bad), Err(BadLabel::Chars), "{bad}");
    }
    for bad in ["", "production", "custom:", "custom:A B", "Prod"] {
        assert_eq!(EnvTag::parse_value(bad), None, "{bad}");
    }
}

#[test]
fn the_fixture_round_trips_and_keeps_what_it_does_not_understand() {
    let tags = EnvTags::from_toml(FIXTURE).unwrap();
    let ids = all_ids();
    let keys: Vec<String> = ids.iter().map(TargetId::key).collect();
    assert!(
        FIXTURE.contains(&keys[2]),
        "the fixture is keyed by TargetId::key()"
    );
    let again = EnvTags::from_toml(&tags.to_toml()).unwrap();
    assert_eq!(again, tags);
    let text = tags.to_toml();
    // An unknown top-level key, an unknown value and a key that is not a TargetId survive.
    assert!(text.contains("theme_hint = \"keep me\""), "{text}");
    assert!(text.contains("\"qa-eu\""), "{text}");
    assert!(text.contains("\"future-kind:abc\" = \"prod\""), "{text}");
    assert!(text.starts_with("version = 1"), "{text}");

    // Through the store: what it read is what it writes back.
    let store = MemoryStore::with(FileKind::EnvTags, FIXTURE);
    let mut back = EnvTags::load_from(&store).unwrap();
    assert_eq!(back, tags);
    back.set(&ids[0], EnvTag::Staging);
    back.save_to(&store);
    let written = String::from_utf8(store.read(FileKind::EnvTags).unwrap().unwrap()).unwrap();
    assert!(written.contains("theme_hint = \"keep me\""), "{written}");
    assert!(
        written.contains("\"future-kind:abc\" = \"prod\""),
        "{written}"
    );
}

#[test]
fn an_unknown_value_reads_as_untagged_and_is_reported() {
    let tags = EnvTags::from_toml(
        "version = 1\n[tags]\n\"remote:00000000-0000-0000-0000-000000000007\" = \"qa-eu\"\n\
         \"remote:00000000-0000-0000-0000-000000000008\" = 3\n",
    )
    .unwrap();
    let a = TargetId::Remote {
        id: Uuid::from_u128(7),
    };
    let b = TargetId::Remote {
        id: Uuid::from_u128(8),
    };
    assert_eq!(tags.get(&a), None);
    assert_eq!(tags.unrecognised(&a).as_deref(), Some("qa-eu"));
    assert_eq!(tags.unrecognised(&b).as_deref(), Some("3"));
    assert!(tags.resolved().is_empty());
    // Untagged for suggestions too? No: a stored value, even unknown, is the person's choice.
    let t = target(
        a.clone(),
        "orders-prod",
        Location::Remote { group: "k".into() },
    );
    assert_eq!(tags.suggestion(&t), None);
    let text = tags.to_toml();
    assert!(text.contains("= 3"), "{text}");
}

#[test]
fn tags_survive_a_restart_for_every_target_id_variant() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("nested");
    let path = root.join(FILE);
    let disk = || DiskStore::open(Paths { root: root.clone() });
    let mut tags = EnvTags::new();
    let values = [
        EnvTag::Dev,
        EnvTag::Test,
        EnvTag::Staging,
        EnvTag::Prod,
        EnvTag::Custom("perf".into()),
    ];
    for (id, v) in all_ids().iter().zip(values.iter()) {
        tags.set(id, v.clone());
    }
    tags.dismiss(&all_ids()[0], &EnvTag::Prod);
    let store = disk();
    tags.save_to(&store);
    store.flush();
    drop(store);
    let back = EnvTags::load_from(&disk()).unwrap();
    for (id, v) in all_ids().iter().zip(values.iter()) {
        assert_eq!(back.get(id), Some(v), "{id}");
    }
    assert!(back.is_dismissed(&all_ids()[0], &EnvTag::Prod));
    assert_eq!(back.resolved().len(), 5);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let mode = std::fs::metadata(&root).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
    // No temp file is left behind.
    let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, [std::ffi::OsString::from(FILE)]);
}

#[test]
fn a_missing_file_is_empty_and_a_corrupt_one_is_an_error() {
    let store = MemoryStore::default();
    assert!(EnvTags::load_from(&store).unwrap().is_empty());
    let store = MemoryStore::with(FileKind::EnvTags, "version = 1\n[tags\n");
    assert!(matches!(
        EnvTags::load_from(&store),
        Err(LoadError::Parse(_))
    ));
    assert!(store.corrupt(FileKind::EnvTags).is_empty(), "left in place");
}

#[test]
fn set_clear_and_dismiss_move_the_generation_only_on_change() {
    let mut tags = EnvTags::new();
    let id = &all_ids()[2];
    tags.set(id, EnvTag::Prod);
    let g = tags.generation();
    tags.set(id, EnvTag::Prod);
    assert_eq!(tags.generation(), g);
    tags.clear(id);
    assert_eq!(tags.get(id), None);
    tags.clear(id);
    tags.dismiss(id, &EnvTag::Prod);
    tags.dismiss(id, &EnvTag::Prod);
    assert_eq!(tags.generation(), g + 2);
}

fn suggested(t: &Target) -> Option<EnvTag> {
    suggest(t).map(|s| s.tag)
}

#[test]
fn names_suggest_by_whole_token() {
    assert_eq!(suggested(&cloud("a", "orders-prod")), Some(EnvTag::Prod));
    assert_eq!(suggested(&cloud("a", "PROD_eu")), Some(EnvTag::Prod));
    assert_eq!(suggested(&cloud("a", "product-analytics")), None);
    assert_eq!(suggested(&cloud("a", "analytics")), None);
    assert_eq!(suggested(&cloud("a", "uat.orders")), Some(EnvTag::Staging));
    assert_eq!(suggested(&cloud("a", "ci runner")), Some(EnvTag::Test));
    assert_eq!(suggested(&cloud("a", "sandbox")), Some(EnvTag::Dev));
    // Highest wins: prod > staging > test > dev.
    assert_eq!(suggested(&cloud("a", "dev-test-live")), Some(EnvTag::Prod));
    assert_eq!(suggested(&cloud("a", "qa-stg")), Some(EnvTag::Staging));
    assert_eq!(
        suggest(&cloud("a", "orders-prod")).unwrap().reason,
        "name has “prod”"
    );
}

#[test]
fn cloud_tags_win_over_the_name() {
    let mut t = cloud("a", "orders-dev");
    t.facts.cloud_tags = vec![
        ("team".into(), "prod".into()),
        ("Environment".into(), "production".into()),
    ];
    let s = suggest(&t).unwrap();
    assert_eq!(s.tag, EnvTag::Prod);
    assert_eq!(s.reason, "Cloud tag Environment=production");
    t.facts.cloud_tags = vec![("STAGE".into(), "uat".into())];
    assert_eq!(suggested(&t), Some(EnvTag::Staging));
    // A tag value that maps to nothing falls back to the name.
    t.facts.cloud_tags = vec![("env".into(), "blue".into())];
    assert_eq!(suggested(&t), Some(EnvTag::Dev));
}

#[test]
fn remotes_also_read_their_group_and_host_and_locals_default_to_dev() {
    let mut r = target(
        TargetId::Remote {
            id: Uuid::from_u128(1),
        },
        "ch-shard-a",
        Location::Remote {
            group: "k8s-onprem".into(),
        },
    );
    assert_eq!(suggested(&r), None);
    r.endpoints.push(Endpoint {
        protocol: Protocol::Http,
        host: "ch-live.example.internal".into(),
        port: 8123,
        tls: false,
        username: None,
    });
    assert_eq!(suggested(&r), Some(EnvTag::Prod));
    r.location = Location::Remote {
        group: "staging".into(),
    };
    r.endpoints.clear();
    assert_eq!(suggested(&r), Some(EnvTag::Staging));

    let l = local("default");
    let s = suggest(&l).unwrap();
    assert_eq!((s.tag, s.reason.as_str()), (EnvTag::Dev, "local server"));
    // A local server with a prod-looking name still suggests prod.
    assert_eq!(suggested(&local("orders-prod")), Some(EnvTag::Prod));
}

#[test]
fn suggestions_respect_dismissals_and_existing_tags() {
    let mut tags = EnvTags::new();
    let t = cloud("a", "orders-prod");
    assert_eq!(tags.suggestion(&t).map(|s| s.tag), Some(EnvTag::Prod));
    tags.dismiss(&t.id, &EnvTag::Prod);
    assert_eq!(tags.suggestion(&t), None);
    let u = cloud("b", "orders-prod");
    tags.set(&u.id, EnvTag::Staging);
    assert_eq!(tags.suggestion(&u), None);
}

#[test]
fn the_inventory_applies_tags_on_insert_refresh_and_change() {
    let mut store = InventoryStore::new();
    let mut tags = EnvTags::new();
    let a = cloud("a", "orders-prod");
    tags.set(&a.id, EnvTag::Prod);
    assert!(store.set_env_tags(&tags).is_empty());
    let scope = Scope::CloudOrg("00000000-0000-4000-8000-000000000001".into());
    let update = |ts: Vec<Target>| Update {
        scope: scope.clone(),
        targets: ts,
        at: 1.0,
    };
    store.apply(update(vec![a.clone(), cloud("b", "staging-eu")]));
    assert_eq!(store.get(&a.id).unwrap().env, Some(EnvTag::Prod));
    // A refresh (mapping leaves env None) keeps the tag and is not a change.
    let g = store.generation();
    assert!(
        store
            .apply(update(vec![a.clone(), cloud("b", "staging-eu")]))
            .is_empty()
    );
    assert_eq!(store.generation(), g);
    assert_eq!(store.get(&a.id).unwrap().env, Some(EnvTag::Prod));
    // A tag change re-applies at once.
    tags.set(&a.id, EnvTag::Dev);
    let c = store.set_env_tags(&tags);
    assert_eq!(c.changed, std::slice::from_ref(&a.id));
    assert_eq!(store.get(&a.id).unwrap().env, Some(EnvTag::Dev));
    // A tag for a target not in the inventory is kept for when it comes back.
    let gone = cloud("z", "x");
    tags.set(&gone.id, EnvTag::Test);
    store.set_env_tags(&tags);
    store.apply(update(vec![gone.clone()]));
    assert_eq!(store.get(&gone.id).unwrap().env, Some(EnvTag::Test));
}

#[test]
fn loading_prod_looking_targets_tags_nothing() {
    let file = MemoryStore::default();
    let tags = EnvTags::load_from(&file).unwrap();
    let mut store = InventoryStore::new();
    store.set_env_tags(&tags);
    let ts = vec![
        cloud("a", "orders-prod"),
        cloud("b", "PROD_eu"),
        local("production"),
    ];
    store.apply(Update {
        scope: Scope::CloudOrg("00000000-0000-4000-8000-000000000001".into()),
        targets: ts.clone(),
        at: 0.0,
    });
    for t in store.iter() {
        assert_eq!(t.env, None, "{}", t.display_name);
        assert!(tags.suggestion(t).is_some());
    }
    assert!(tags.is_empty());
    assert_eq!(tags.generation(), 0);
    assert_eq!(file.writes(), 0, "nothing was written");
}

#[test]
fn a_cloud_env_tag_is_a_confirmed_tag_and_prod_for_the_policy() {
    use crate::safety::{ActionKind, Confirmation, SafetyPolicy};
    // FU-18 item 2: prod-eu carries `env=prod team=data` in Cloud.
    let mut t = cloud("a", "prod-eu");
    t.facts.cloud_tags = vec![
        ("env".into(), "prod".into()),
        ("team".into(), "data".into()),
    ];
    assert_eq!(cloud_tag(&t), Some(EnvTag::Prod));
    let mut tags = EnvTags::new();
    assert_eq!(tags.suggestion(&t), None, "confirmed, not suggested");
    let mut store = InventoryStore::new();
    store.apply(Update {
        scope: Scope::CloudOrg("00000000-0000-4000-8000-000000000001".into()),
        targets: vec![t.clone()],
        at: 1.0,
    });
    let landed = store.get(&t.id).unwrap().clone();
    assert_eq!(landed.env, Some(EnvTag::Prod));
    let policy = SafetyPolicy::new(&tags);
    assert_eq!(
        policy.confirmation_for(ActionKind::Stop, &landed),
        Confirmation::TypedName
    );
    assert!(policy.query_readonly_default(&landed));
    // Re-applying tags keeps it; a stored tag (the user's choice) wins.
    store.set_env_tags(&tags);
    assert_eq!(store.get(&t.id).unwrap().env, Some(EnvTag::Prod));
    tags.set(&t.id, EnvTag::Staging);
    store.set_env_tags(&tags);
    assert_eq!(store.get(&t.id).unwrap().env, Some(EnvTag::Staging));
    // Keys other than env/environment/stage stay out of it.
    let mut u = cloud("b", "analytics");
    u.facts.cloud_tags = vec![("team".into(), "prod".into())];
    assert_eq!(cloud_tag(&u), None);
}
