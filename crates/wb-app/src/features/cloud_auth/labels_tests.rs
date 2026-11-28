//! FU-18 Part B + UX v2 auth consolidation over the `cloud-auth-*` scenes:
//! all Cloud auth controls live in the top-right `cloud_auth/chip` popover (no sidebar box),
//! a spawn failure offers Retry and Locate… only, one spinner line while checking, a refused
//! API key makes "Use API key…" primary, the credential source reads apart, and an org-list
//! failure renders the shared error envelope with Retry inside the top-right popover.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use rune::{ElementInfo, Env, Runtime};

use super::scenes;
use super::section::{CREATE_ACCOUNT, REJECTED, SIGN_IN, SIGNED_OUT, USE_KEY};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn scene(apply: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    apply(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    for _ in 0..40 {
        rt.frame(DT);
    }
    rt
}

fn el(rt: &Runtime<AppState>, key: &str) -> Option<ElementInfo> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn label(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    el(rt, key).and_then(|e| e.label.or(e.text))
}

/// Every label and text under `key`.
fn under(rt: &Runtime<AppState>, key: &str) -> String {
    let els = rt.elements();
    let Some(root) = els.iter().find(|e| e.key.as_deref() == Some(key)) else {
        return String::new();
    };
    let path = root.path.clone();
    els.iter()
        .filter(|e| e.path == path || e.path.starts_with(&format!("{path}/")))
        .flat_map(|e| [e.label.clone(), e.text.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn a_spawn_failure_offers_retry_and_locate_not_sign_in() {
    let rt = scene(scenes::spawn_failed_popover);
    assert!(el(&rt, "cloud_auth/section").is_none());
    let pop = under(&rt, "cloud_auth/popover");
    assert!(pop.contains("Couldn't run clickhousectl"), "{pop}");
    assert_eq!(
        label(&rt, "cloud_auth/popover/refresh").as_deref(),
        Some("Retry")
    );
    assert!(el(&rt, "cloud_auth/popover/locate").is_some());
    for gone in [
        "cloud_auth/signin",
        "cloud_auth/use-key",
        "cloud_auth/signup",
        "cloud_auth/popover/signin",
        "cloud_auth/popover/use-key",
        "cloud_auth/popover/signup",
    ] {
        assert!(el(&rt, gone).is_none(), "{gone}");
    }
}

#[test]
fn signed_out_popover_carries_the_auth_actions_without_sidebar_box() {
    let mut rt = scene(scenes::signed_out);
    assert!(el(&rt, "cloud_auth/section").is_none());
    rt.update(|s, _| s.cloud_auth.popover_open = true);
    for _ in 0..20 {
        rt.frame(DT);
    }
    assert_eq!(
        label(&rt, "cloud_auth/popover/signin").as_deref(),
        Some(SIGN_IN)
    );
    assert_eq!(
        label(&rt, "cloud_auth/popover/use-key").as_deref(),
        Some(USE_KEY)
    );
    assert_eq!(
        label(&rt, "cloud_auth/popover/signup").as_deref(),
        Some(CREATE_ACCOUNT)
    );
    assert!(under(&rt, "cloud_auth/popover").contains(SIGNED_OUT));
}

#[test]
fn checking_is_one_spinner_line_without_a_disabled_button() {
    let rt = scene(scenes::checking);
    assert!(under(&rt, "cloud_auth/popover/checking").contains("Checking credentials…"));
    assert!(el(&rt, "cloud_auth/popover/refresh").is_none());
    assert!(!under(&rt, "cloud_auth/popover").contains("Checking..."));
}

#[test]
fn a_rejected_api_key_makes_use_api_key_primary_with_the_raw_text_in_details() {
    let mut rt = scene(scenes::rejected);
    assert!(el(&rt, "cloud_auth/banner").is_none());
    rt.update(|s, _| s.cloud_auth.popover_open = true);
    for _ in 0..20 {
        rt.frame(DT);
    }
    let pop = under(&rt, "cloud_auth/popover");
    assert!(pop.contains(REJECTED), "{pop}");
    let key = el(&rt, "cloud_auth/popover/use-key").expect("Use API key…");
    let oauth = el(&rt, "cloud_auth/popover/signin").expect("Sign in to Cloud");
    assert_eq!(key.label.as_deref(), Some(USE_KEY));
    assert!(key.rect[0] < oauth.rect[0], "Use API key… first");
    // The raw 401 is behind Details, not visible while closed.
    assert!(
        el(&rt, "cloud_auth/popover/details").is_none(),
        "Details closed"
    );
}

#[test]
fn the_credential_source_reads_apart() {
    let saved = scene(scenes::api_key);
    let env = scene(scenes::env);
    let a = under(&saved, "cloud_auth/popover");
    let b = under(&env, "cloud_auth/popover");
    assert!(a.contains("API key (saved)"), "{a}");
    assert!(b.contains("API key (environment)"), "{b}");
}

#[test]
fn an_org_list_failure_is_the_shared_envelope_with_retry() {
    let mut rt = scene(scenes::orgs_failed);
    assert!(under(&rt, "cloud_auth/chip").contains("Cloud · orgs failed"));
    rt.update(|s, _| s.cloud_auth.popover_open = true);
    for _ in 0..20 {
        rt.frame(DT);
    }
    assert!(el(&rt, "cloud_auth/popover/orgs/error").is_some());
    assert!(el(&rt, "cloud_auth/popover/orgs-retry").is_some());
    let text = under(&rt, "cloud_auth/popover/orgs-error");
    assert!(text.contains("Couldn't load organizations"), "{text}");
    assert!(text.contains("Couldn't reach ClickHouse Cloud"), "{text}");
}
