#![allow(clippy::expect_used, clippy::unwrap_used)]
//! FU-21's `rune::Runtime` tests on `cloud-nine-orgs` (9 organizations, 124 services): lazy
//! organizations, the active organization as context, and dormancy while unfocused.

use rune::{Env, Runtime};
use wb_core::TargetId;

use super::sidebar::org_row_key;
use crate::features::query::state::Readiness;
use crate::features::query::target_chip::picker_targets;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;
pub use super::org_scenes::{ALPHA, BETA};

/// The app on `cloud-nine-orgs`, a few frames in.
pub fn nine_orgs() -> Runtime<AppState> {
    let mut s = AppState::default();
    crate::services::prime(&mut s, "cloud-nine-orgs.toml", "/fixture/acme").expect("scenario");
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 4400.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    for _ in 0..10 {
        rt.frame(DT);
    }
    rt
}

/// Cloud calls the fake saw whose argv starts with `prefix`.
pub fn cloud_calls(rt: &Runtime<AppState>, prefix: &[&str]) -> Vec<Vec<String>> {
    rt.state
        .services
        .fake()
        .expect("the fake")
        .calls()
        .into_iter()
        .map(|c| c.args)
        .filter(|a| a.len() >= prefix.len() && a[..prefix.len()] == *prefix)
        .collect()
}

/// The `--org-id` of every `cloud service list` and `cloud postgres list` so far.
fn list_orgs(rt: &Runtime<AppState>) -> Vec<(String, String)> {
    let mut v = Vec::new();
    for kind in ["service", "postgres"] {
        for a in cloud_calls(rt, &["cloud", kind, "list"]) {
            let org = a
                .iter()
                .position(|x| x == "--org-id")
                .and_then(|i| a.get(i + 1))
                .cloned()
                .unwrap_or_default();
            v.push((kind.to_owned(), org));
        }
    }
    v.sort();
    v
}

fn press(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
    rt.frame(DT);
}

fn run_for(rt: &mut Runtime<AppState>, secs: usize) {
    for _ in 0..secs {
        rt.frame(1.0);
    }
}

fn org_of(t: &TargetId) -> Option<&str> {
    match t {
        TargetId::CloudService { org, .. } | TargetId::CloudPostgres { org, .. } => Some(org),
        _ => None,
    }
}

#[test]
fn startup_lists_one_organization_and_expanding_another_adds_its_two_lists() {
    let mut rt = nine_orgs();
    let s = &rt.state;
    assert_eq!(s.inventory.orgs.len(), 9);
    assert!(
        s.inventory.store.len() >= 100,
        "{}",
        s.inventory.store.len()
    );
    assert_eq!(s.inventory.active_org(), Some(ALPHA), "first by name");
    assert_eq!(cloud_calls(&rt, &["cloud", "org", "list"]).len(), 1);
    assert_eq!(
        list_orgs(&rt),
        [
            ("postgres".to_owned(), ALPHA.to_owned()),
            ("service".to_owned(), ALPHA.to_owned())
        ],
        "one organization's lists only"
    );
    assert!(cloud_calls(&rt, &["cloud", "clickpipe"]).is_empty());
    // Every org has a row; only the active one is expanded and marked.
    for o in &rt.state.inventory.orgs {
        assert!(
            rt.find(&org_row_key(&o.id)).is_some(),
            "no row for {}",
            o.name
        );
    }
    assert!(rt.find(&format!("{}/active", org_row_key(ALPHA))).is_some());
    assert!(rt.find(&format!("{}/active", org_row_key(BETA))).is_none());

    press(&mut rt, &format!("{}/toggle", org_row_key(BETA)));
    assert!(rt.state.inventory.is_expanded(BETA));
    assert_eq!(
        rt.state.inventory.active_org(),
        Some(ALPHA),
        "toggling doesn't activate"
    );
    let after = list_orgs(&rt);
    assert_eq!(after.len(), 4, "{after:?}");
    assert!(after.contains(&("service".to_owned(), BETA.to_owned())));
    assert!(after.contains(&("postgres".to_owned(), BETA.to_owned())));

    // Collapsing Beta stops its polling; Alpha keeps its 30 s.
    press(&mut rt, &format!("{}/toggle", org_row_key(BETA)));
    assert!(!rt.state.inventory.is_expanded(BETA));
    run_for(&mut rt, 65);
    let beta = |rt: &Runtime<AppState>| list_orgs(rt).iter().filter(|(_, o)| o == BETA).count();
    let alpha = |rt: &Runtime<AppState>| list_orgs(rt).iter().filter(|(_, o)| o == ALPHA).count();
    assert_eq!(beta(&rt), 2, "collapsed: not polled");
    assert!(
        alpha(&rt) >= 6,
        "expanded: polled every 30 s ({})",
        alpha(&rt)
    );
    // Its rows stay in the store for open tabs.
    assert!(
        rt.state
            .inventory
            .store
            .iter()
            .any(|t| org_of(&t.id) == Some(BETA))
    );
}

#[test]
fn switching_the_active_org_retargets_pickers_and_the_map_but_not_open_tabs() {
    let mut rt = nine_orgs();
    let alpha_svc = rt
        .state
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == "alpha-001")
        .map(|t| t.id.clone())
        .expect("alpha-001");
    let tab = crate::features::query::new_tab(&mut rt.state);
    crate::features::query::target_chip::set_target(&mut rt.state, tab, alpha_svc.clone());
    rt.frame(DT);
    let orgs = |rt: &Runtime<AppState>, cur: Option<&TargetId>| -> Vec<Option<String>> {
        let mut v: Vec<Option<String>> = picker_targets(&rt.state, cur)
            .iter()
            .map(|t| org_of(&t.id).map(str::to_owned))
            .collect();
        v.dedup();
        v
    };
    assert_eq!(orgs(&rt, None), [Some(ALPHA.to_owned())]);
    crate::features::map::open(&mut rt.state);
    rt.state.map.frozen = true;
    rt.frame(DT);
    let lane = |rt: &Runtime<AppState>| {
        let mut v: Vec<String> = crate::features::map::facts::shown_targets(&rt.state)
            .iter()
            .filter_map(|t| org_of(&t.id).map(str::to_owned))
            .collect();
        v.dedup();
        v
    };
    assert_eq!(lane(&rt), [ALPHA.to_owned()]);
    let title = rt.state.map.shown.as_ref().unwrap().cloud_title.clone();
    assert_eq!(title, "Cloud · Alpha Analytics");

    // Pressing Beta's name makes it active and expands it.
    press(&mut rt, &org_row_key(BETA));
    for _ in 0..5 {
        rt.frame(DT);
    }
    let s = &rt.state;
    assert_eq!(s.inventory.active_org(), Some(BETA));
    assert!(s.inventory.is_expanded(BETA) && s.inventory.is_expanded(ALPHA));
    assert_eq!(orgs(&rt, None), [Some(BETA.to_owned())]);
    assert_eq!(lane(&rt), [BETA.to_owned()]);
    assert_eq!(
        rt.state.map.shown.as_ref().unwrap().cloud_title,
        "Cloud · Beta Labs"
    );

    // The open tab keeps its Alpha target, still listed in its own picker, and still runs.
    let q = &rt.state.query.tabs[&tab];
    assert_eq!(q.target.as_ref(), Some(&alpha_svc));
    assert!(
        picker_targets(&rt.state, Some(&alpha_svc))
            .iter()
            .any(|t| t.id == alpha_svc)
    );
    assert!(matches!(
        crate::features::query::run::readiness(&rt.state, tab),
        Readiness::Ready { .. }
    ));
    rt.state.shell.tabs.activate(tab);
    rt.frame(DT);
    rt.frame(DT);
    assert!(
        rt.find("query/target-org").is_some(),
        "the chip names its org"
    );
}

#[test]
fn five_unfocused_minutes_spawn_no_cloud_call_and_focus_refreshes_the_expanded_orgs() {
    let mut rt = nine_orgs();
    press(&mut rt, &format!("{}/toggle", org_row_key(BETA)));
    run_for(&mut rt, 2);
    let n = rt.state.services.fake().unwrap().calls().len();
    let cloud = |rt: &Runtime<AppState>| {
        rt.state
            .services
            .fake()
            .unwrap()
            .calls()
            .into_iter()
            .filter(|c| c.args.first().is_some_and(|a| a == "cloud"))
            .count()
    };
    let before = cloud(&rt);
    rt.state.services.set_unfocused(true);
    run_for(&mut rt, 300);
    assert!(rt.state.inventory.scheduler.background_paused());
    assert_eq!(cloud(&rt), before, "no Cloud call while unfocused");
    assert!(rt.state.services.fake().unwrap().calls().len() >= n);
    rt.state.services.set_unfocused(false);
    rt.frame(DT);
    rt.frame(DT);
    let new: Vec<Vec<String>> = rt.state.services.fake().unwrap().calls()[..]
        .iter()
        .filter(|c| c.args.first().is_some_and(|a| a == "cloud"))
        .skip(before)
        .map(|c| c.args.clone())
        .collect();
    let mut orgs: Vec<String> = new
        .iter()
        .filter_map(|a| {
            a.iter()
                .position(|x| x == "--org-id")
                .and_then(|i| a.get(i + 1))
                .cloned()
        })
        .collect();
    orgs.sort();
    assert_eq!(
        orgs,
        [ALPHA, ALPHA, BETA, BETA],
        "one refresh (services + Postgres) of each expanded org: {new:?}"
    );
}
