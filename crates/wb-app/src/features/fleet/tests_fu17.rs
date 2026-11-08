//! FU-17's Fleet tests, each on the scene its item names: unknown jobs are `?` in the strip,
//! auth and refresh entries, rows that nest and carry suggestions as the sidebar's do, and the
//! Cloud card's states.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use rune::{Env, Runtime};

use super::attention::{self, AttentionAction};
use super::empty;
use super::scenes;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    scene(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    for _ in 0..40 {
        rt.frame(DT);
    }
    rt
}

fn keys(rt: &Runtime<AppState>) -> Vec<String> {
    rt.elements().into_iter().filter_map(|e| e.key).collect()
}

/// The key that starts with `prefix` and ends with `suffix`.
fn key_like(rt: &Runtime<AppState>, prefix: &str, suffix: &str) -> Option<String> {
    keys(rt)
        .into_iter()
        .find(|k| k.starts_with(prefix) && k.ends_with(suffix))
}

/// The glyph label ("unknown", "critical") of the strip item keyed `fleet/attention/<key>`.
fn glyph_of(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    let els = rt.elements();
    let full = format!("fleet/attention/{key}");
    let i = els
        .iter()
        .position(|e| e.key.as_deref() == Some(full.as_str()))?;
    els.iter()
        .find(|e| e.parent == Some(i) && e.role == "image")
        .and_then(|e| e.label.clone())
}

/// Item 8 on `jobs-toasts`, `jobs-finished` and `cloud-job-unknown`: a job that ended unknown is
/// the faint `?`, a failed one the ✕.
#[test]
fn unknown_jobs_are_a_question_mark_in_the_strip() {
    for scene in [
        crate::scenes::jobs::toasts as fn(&mut AppState),
        crate::scenes::jobs::finished,
        crate::features::cloud_lifecycle::scenes::job_unknown,
    ] {
        let mut rt = runtime(scene);
        rt.update(|s, _| {
            super::open(s);
        });
        for _ in 0..20 {
            rt.frame(DT);
        }
        let (items, _) = attention::current(&rt.state);
        let unknown: Vec<_> = items.iter().filter(|i| i.unknown).collect();
        assert!(!unknown.is_empty(), "{:?}", items);
        for it in unknown {
            assert_eq!(
                glyph_of(&rt, &it.key).as_deref(),
                Some("unknown"),
                "{}",
                it.key
            );
        }
        for it in items.iter().filter(|i| i.rule == 5 && !i.unknown) {
            assert_eq!(glyph_of(&rt, &it.key).as_deref(), Some("critical"));
        }
    }
}

fn sign_in_item(rt: &Runtime<AppState>) -> attention::AttentionItem {
    let (items, _) = attention::current(&rt.state);
    items
        .into_iter()
        .find(|i| i.key == "cloud-sign-in")
        .expect("the sign-in item")
}

/// Item 9 on `cloud-auth-login-required` and `cloud-auth-rejected`: whole lines, the right
/// action; on `cloud-services-stale` and `cloud-pg-stale`: a refresh entry naming the list.
#[test]
fn auth_and_refresh_entries_on_their_scenes() {
    let rt = runtime(crate::features::cloud_auth::scenes::login_required);
    let it = sign_in_item(&rt);
    assert_eq!(it.action, AttentionAction::SignIn);
    assert!(
        !it.text.contains('`') && !it.text.contains("clickhousectl"),
        "{}",
        it.text
    );

    let rt = runtime(crate::features::cloud_auth::scenes::rejected);
    let it = sign_in_item(&rt);
    let key = matches!(
        rt.state.cloud_auth.state(),
        Some(wb_chctl::models::cloud_auth::AuthState::NeedsSignIn {
            source: Some(src),
            ..
        }) if *src != wb_chctl::models::cloud_auth::AuthSource::OAuth
    );
    let want = if key {
        AttentionAction::UseApiKey
    } else {
        AttentionAction::SignIn
    };
    assert_eq!(it.action, want);

    for (scene, what) in [
        (
            crate::features::cloud_services::scenes::stale as fn(&mut AppState),
            "services",
        ),
        (crate::features::cloud_postgres::scenes::stale, "Postgres"),
    ] {
        let rt = runtime(scene);
        let (items, _) = attention::current(&rt.state);
        assert!(
            items
                .iter()
                .any(|i| i.key.starts_with("stale-cloud-") && i.text.ends_with(what)),
            "{what}: {:?}",
            items.iter().map(|i| &i.text).collect::<Vec<_>>()
        );
    }
}

fn presented_x(rt: &Runtime<AppState>, key: &str) -> f32 {
    rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0[0]
}

/// Item 10 on `fleet-attention`: a replica row sits to the right of its primary, as in the
/// sidebar, and an untagged prod-looking row carries the sidebar's suggestion chip.
#[test]
fn rows_nest_and_carry_suggestions_like_the_sidebar() {
    let rt = runtime(scenes::attention);
    let row = |name: &str| -> String {
        let t = rt
            .state
            .inventory
            .store
            .iter()
            .find(|t| t.display_name == name)
            .unwrap_or_else(|| panic!("no {name}"));
        key_like(&rt, "fleet/card/cloud-", &format!("/row/{}", t.id.key()))
            .unwrap_or_else(|| panic!("no Fleet row for {name}"))
    };
    let primary = row("prod-eu");
    let replica = row("prod-eu-reader");
    assert!(
        presented_x(&rt, &format!("{replica}/dot")) > presented_x(&rt, &format!("{primary}/dot")),
        "the replica isn't indented"
    );
    let pg_replica = row("pg-prod-replica");
    assert!(
        presented_x(&rt, &format!("{pg_replica}/dot"))
            > presented_x(&rt, &format!("{}/dot", row("pg-prod")))
    );
    assert!(key_like(&rt, "fleet/card/cloud-", "/group/read-replicas").is_some());
    // pg-prod's own Cloud env tag makes it confirmed prod (FU-18 item 2): no suggestion there.
    for name in ["prod-eu-reader", "pg-prod-replica"] {
        let chip = format!("{}/env-suggest", row(name));
        assert!(rt.find(&chip).is_some(), "no suggestion on {name}");
    }
    assert!(
        rt.find(&format!("{}/env-suggest", row("pg-prod")))
            .is_none()
    );
}

fn texts(rt: &Runtime<AppState>) -> Vec<String> {
    rt.elements().into_iter().filter_map(|e| e.text).collect()
}

/// Item 11, one state per scene.
#[test]
fn the_cloud_card_mirrors_the_sidebar_in_every_state() {
    // Organizations failed: the card stays, with the shared Couldn't refresh row and Retry.
    let rt = runtime(crate::features::cloud_auth::scenes::orgs_failed);
    assert!(rt.find("fleet/card/cloud").is_some(), "{:?}", keys(&rt));
    assert!(rt.find("fleet/card/cloud/stale/retry").is_some());

    // chctl couldn't run: no sign-in, no login commands; Retry and Locate…, in that order.
    let rt = runtime(crate::features::cloud_auth::scenes::spawn_failed);
    let retry = rt.find("fleet/card/cloud/empty/retry").expect("Retry");
    let locate = rt.find("fleet/card/cloud/empty/locate").expect("Locate…");
    assert!(retry.0 < locate.0 || retry.1 < locate.1);
    assert!(rt.find("fleet/card/cloud/empty/sign-in").is_none());
    assert!(rt.find("fleet/card/cloud/empty/api-key").is_none());
    assert!(
        texts(&rt)
            .iter()
            .any(|t| t == crate::features::cloud_auth::state::COULDNT_RUN)
    );

    // Rejected: its heading, and a rejected key's primary action is Use API key….
    let rt = runtime(crate::features::cloud_auth::scenes::rejected);
    assert!(texts(&rt).iter().any(|t| t == empty::REJECTED_TITLE));
    let (_, entries) = super::cards::signed_out(&rt.state);
    let key = matches!(
        rt.state.cloud_auth.state().and_then(|s| s.source()),
        Some(s) if *s != wb_chctl::models::cloud_auth::AuthSource::OAuth
    );
    assert_eq!(entries[0].slug, if key { "api-key" } else { "sign-in" });

    // Signed out and stale: one heading.
    for scene in [scenes::signed_out as fn(&mut AppState), scenes::stale] {
        let rt = runtime(scene);
        if rt.find("fleet/card/cloud").is_some() {
            assert!(texts(&rt).iter().any(|t| t == empty::SIGNED_OUT_TITLE));
            assert!(!texts(&rt).iter().any(|t| t == "Connect ClickHouse Cloud"));
        }
    }

    // Postgres stale: its own Couldn't refresh row with Retry.
    let rt = runtime(crate::features::cloud_postgres::scenes::stale);
    assert!(
        key_like(&rt, "fleet/card/cloud-", "/pg-stale/retry").is_some(),
        "{:?}",
        keys(&rt)
    );

    // No Postgres: Create Postgres… next to Create service.
    let rt = runtime(crate::features::cloud_postgres::scenes::empty);
    assert!(key_like(&rt, "fleet/card/cloud-", "/action/postgres").is_some());
}

/// Item 12 on `fleet-attention`: a hibernating row counts as "hibernating", not "unknown".
#[test]
fn hibernating_counts_as_hibernating() {
    let rt = runtime(scenes::attention);
    let counts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref() == Some("counts"))
        .filter_map(|e| e.label)
        .collect();
    let cloud = counts
        .iter()
        .find(|c| c.contains("hibernating"))
        .expect("a hibernating count");
    assert!(!cloud.contains("unknown"), "{cloud}");
}
