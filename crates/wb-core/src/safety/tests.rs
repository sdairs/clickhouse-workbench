#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use super::*;
use crate::model::{Engine, Source, Status, TargetFacts};

use ActionKind::*;
use Confirmation::{None as Free, Simple, TypedName as Typed};

fn target(n: u128, local: bool) -> Target {
    let (id, location) = if local {
        (
            TargetId::LocalClickHouse {
                project: PathBuf::from("/fixture/acme"),
                name: format!("s{n}"),
            },
            Location::Local {
                project: PathBuf::from("/fixture/acme"),
            },
        )
    } else {
        (
            TargetId::CloudService {
                org: "org".into(),
                id: format!("s{n}"),
            },
            Location::Cloud {
                provider: "aws".into(),
                region: "eu-west-1".into(),
            },
        )
    };
    Target {
        id,
        display_name: format!("s{n}"),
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

/// The tag columns: untagged, dev, test, custom, staging, prod.
fn columns() -> [Option<EnvTag>; 6] {
    [
        None,
        Some(EnvTag::Dev),
        Some(EnvTag::Test),
        Some(EnvTag::Custom("perf".into())),
        Some(EnvTag::Staging),
        Some(EnvTag::Prod),
    ]
}

/// The issue's table, one row per (action, local), across `columns()`.
fn expected(action: ActionKind, local: bool) -> [Confirmation; 6] {
    let row = |other, staging, prod| [other, other, other, other, staging, prod];
    match (action, local) {
        (Start | Wake, _) => row(Free, Free, Free),
        (Stop | StopAll, true) => row(Free, Simple, Typed),
        (Stop | StopAll, false) => row(Simple, Simple, Typed),
        (Scale | Update | ResetPassword, _) => row(Simple, Simple, Typed),
        (Remove, _) => row(Simple, Typed, Typed),
        (Delete, _) => row(Typed, Typed, Typed),
    }
}

#[test]
fn confirmation_for_implements_every_cell() {
    for local in [true, false] {
        for action in ActionKind::ALL {
            let want = expected(action, local);
            for (i, tag) in columns().into_iter().enumerate() {
                let t = target(i as u128, local);
                let mut tags = EnvTags::new();
                if let Some(tag) = tag.clone() {
                    tags.set(&t.id, tag);
                }
                let p = SafetyPolicy::new(&tags);
                assert_eq!(
                    p.confirmation_for(action, &t),
                    want[i],
                    "{action:?} local={local} tag={tag:?}"
                );
            }
        }
    }
}

#[test]
fn stop_all_uses_the_strictest_level() {
    let ts: Vec<Target> = (0..3).map(|n| target(n, true)).collect();
    let mut tags = EnvTags::new();
    let p = SafetyPolicy::new(&tags);
    assert_eq!(p.confirmation_for_all(StopAll, &ts), Free);
    assert_eq!(p.confirmation_for_all(StopAll, &[]), Free);
    tags.set(&ts[1].id, EnvTag::Staging);
    assert_eq!(
        SafetyPolicy::new(&tags).confirmation_for_all(StopAll, &ts),
        Simple
    );
    tags.set(&ts[2].id, EnvTag::Prod);
    assert_eq!(
        SafetyPolicy::new(&tags).confirmation_for_all(StopAll, &ts),
        Typed
    );
}

#[test]
fn prod_is_read_only_by_default_and_env_reads_the_tags() {
    let t = target(1, false);
    let mut tags = EnvTags::new();
    assert!(!SafetyPolicy::new(&tags).query_readonly_default(&t));
    assert!(!SafetyPolicy::new(&tags).is_prod(&t.id));
    tags.set(&t.id, EnvTag::Staging);
    assert!(!SafetyPolicy::new(&tags).query_readonly_default(&t));
    tags.set(&t.id, EnvTag::Prod);
    let p = SafetyPolicy::new(&tags);
    assert!(p.query_readonly_default(&t));
    assert!(p.is_prod(&t.id));
    assert_eq!(p.env(&t.id), Some(&EnvTag::Prod));
    // A target that carries the tag (from the inventory) counts too.
    let mut u = target(2, false);
    u.env = Some(EnvTag::Prod);
    assert!(SafetyPolicy::new(&EnvTags::new()).query_readonly_default(&u));
}
