//! WB-023: `rune::Runtime` tests on the fleet scenes (the strip, dismissing, activity, the
//! empty states' entry points, filters, no chctl calls).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use rune::{Env, Runtime};
use wb_core::TargetId;

use super::filters::{EnvFilter, LocationFilter};
use super::{rows, scenes};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn acme() -> PathBuf {
    PathBuf::from("/fixture/acme")
}

fn runtime(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    scene(&mut s);
    assert!(s.services.error.is_none(), "{:?}", s.services.error);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..40 {
        rt.frame(DT);
    }
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn strip(rt: &Runtime<AppState>) -> Vec<String> {
    let mut items: Vec<(f32, String)> = rt
        .elements()
        .iter()
        .filter(|e| {
            e.key.as_deref().is_some_and(|k| {
                k.starts_with("fleet/attention/")
                    && k.matches('/').count() == 2
                    && k != "fleet/attention/more"
            })
        })
        .map(|e| (e.rect[1], e.label.clone().unwrap_or_default()))
        .collect();
    items.sort_by(|a, b| a.0.total_cmp(&b.0));
    items.into_iter().map(|i| i.1).collect()
}

fn local_card() -> String {
    format!(
        "local-{}",
        wb_core::projects::project_id(std::path::Path::new(scenes::PROJECT))
    )
}

#[test]
fn the_attention_scene_orders_its_items_and_dismissing_the_job_hides_it() {
    let mut rt = runtime(scenes::attention);
    let items = strip(&rt);
    assert_eq!(
        &items[..4],
        [
            "events-ingest failed",
            "ch-shard-b unreachable for 3 min",
            "Start dev failed",
            "prod-eu (prod) is stopped",
        ]
    );
    let job = rt
        .state
        .fleet
        .seen_attention
        .iter()
        .find(|(_, t)| t == "Start dev failed")
        .map(|(k, _)| k.clone())
        .unwrap();
    click(&mut rt, &format!("fleet/attention/{job}/dismiss"));
    let items = strip(&rt);
    assert!(!items.iter().any(|t| t == "Start dev failed"), "{items:?}");
    assert!(items.iter().any(|t| t == "prod-eu (prod) is stopped"));
    assert!(rt.state.fleet.dismissed.contains(&job));
}

#[test]
fn the_mixed_scene_has_cards_in_order_with_their_rows() {
    let rt = runtime(scenes::populated);
    let y = |k: &str| rt.find(k).unwrap_or_else(|| panic!("no {k}")).1;
    let x = |k: &str| rt.find(k).unwrap_or_else(|| panic!("no {k}")).0;
    let (l, c, r) = (
        format!("fleet/card/{}", local_card()),
        format!("fleet/card/cloud-{}", scenes::ORG),
        "fleet/card/remote-k8s-onprem".to_owned(),
    );
    assert!((y(&l), x(&l)) < (y(&c), x(&c)) || y(&l) < y(&c) || x(&l) < x(&c));
    assert!(y(&c) < y(&r), "cloud before remote");
    let def = TargetId::LocalClickHouse {
        project: acme(),
        name: "default".into(),
    };
    assert!(rt.find(&rows::row_key(&local_card(), &def)).is_some());
    assert!(
        rt.find(&rows::row_key(
            &format!("cloud-{}", scenes::ORG),
            &scenes::prod_eu()
        ))
        .is_some()
    );
    let shard_b = TargetId::Remote {
        id: crate::features::remotes::scenes::SHARD_B,
    };
    assert!(
        rt.find(&rows::row_key("remote-k8s-onprem", &shard_b))
            .is_some()
    );
}

#[test]
fn a_row_press_selects_the_target_for_the_sidebar_and_inspector() {
    let mut rt = runtime(scenes::populated);
    click(
        &mut rt,
        &rows::row_key(&format!("cloud-{}", scenes::ORG), &scenes::prod_eu()),
    );
    assert_eq!(
        rt.state.shell.selection,
        crate::feature::Selection::Item {
            feature: crate::features::cloud_services::FEATURE_ID,
            id: scenes::prod_eu().key(),
        }
    );
}

#[test]
fn without_wb_046_the_activity_list_is_mutating_records_newest_first() {
    let mut rt = runtime(scenes::populated);
    let lines = &rt.state.fleet.activity;
    assert_eq!(lines.len(), super::activity::SHOWN);
    let label = |rt: &Runtime<AppState>, i: usize| {
        rt.elements()
            .iter()
            .find(|e| e.key.as_deref() == Some(format!("fleet/activity/{i}").as_str()))
            .and_then(|e| e.label.clone())
    };
    assert_eq!(
        label(&rt, 0).as_deref(),
        Some("12:24 · Workbench · clickhousectl local init --json")
    );
    // A press opens that record in the Command log dock.
    rt.state.shell.dock.open = false;
    rt.update(|_, tx| tx.scroll_into_view("fleet/activity/1"));
    settle(&mut rt);
    let key = "fleet/activity/1";
    let (x, y) = rt.find(key).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert!(crate::features::commandlog::showing(&rt.state));
    let second = rt.state.fleet.activity[1].record;
    assert_eq!(crate::features::commandlog::selected(&rt.state), second);
}

#[test]
fn first_run_shows_three_ways_in_and_the_project_empty_state_opens_start() {
    let rt = runtime(scenes::first_run);
    for slug in ["open-project", "sign-in", "register"] {
        assert!(
            rt.find(&format!("fleet/empty/{slug}")).is_some(),
            "no {slug}"
        );
    }
    let texts: Vec<String> = rt
        .elements()
        .iter()
        .filter_map(|e| e.text.clone())
        .collect();
    assert!(texts.iter().any(|t| t.contains("cloud auth login")));

    // A project with no servers: its empty state's button opens WB-013's Start dialog.
    let mut rt = runtime(|s| {
        if let Err(e) = crate::services::prime(s, "local-servers-empty.toml", scenes::PROJECT) {
            s.services.error = Some(e.to_string());
        }
    });
    let key = format!("fleet/card/{}/empty/start", local_card());
    assert!(rt.find(&key).is_some(), "no {key}");
    click(&mut rt, &format!("{key}/button"));
    assert!(
        rt.state.local_lifecycle.start.is_some(),
        "the Start dialog is open"
    );
}

#[test]
fn filtering_by_prod_hides_rows_not_attention_and_persists() {
    let mut rt = runtime(scenes::attention);
    let before = strip(&rt);
    let staging = TargetId::CloudService {
        org: scenes::ORG.into(),
        id: "00000000-0000-4000-8000-000000000007".into(),
    };
    let cloud_card = format!("cloud-{}", scenes::ORG);
    assert!(rt.find(&rows::row_key(&cloud_card, &staging)).is_some());
    let calls = rt.state.services.fake().unwrap().calls().len();
    click(&mut rt, "fleet/filter/env");
    let (x, y) = rt
        .elements()
        .iter()
        .find(|e| e.role == "option" && e.label.as_deref() == Some("prod"))
        .map(|e| (e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0))
        .expect("the prod option");
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert_eq!(rt.state.fleet.filters.env, EnvFilter::Prod);
    assert!(
        rt.find(&rows::row_key(&cloud_card, &scenes::prod_eu()))
            .is_some()
    );
    assert!(rt.find(&rows::row_key(&cloud_card, &staging)).is_none());
    assert!(
        rt.find(&format!("fleet/card/{}", local_card())).is_none(),
        "no prod local rows: the card hides"
    );
    assert_eq!(strip(&rt), before, "attention ignores filters");
    // Changing filters ran no chctl command of its own (refreshes keep their cadence).
    let new: Vec<_> = rt.state.services.fake().unwrap().calls()[calls..]
        .iter()
        .filter(|c| {
            !c.args
                .iter()
                .any(|a| a == "list" || a == "status" || a == "get")
        })
        .cloned()
        .collect();
    assert!(new.is_empty(), "{new:?}");
}

#[test]
fn filters_survive_a_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("wb");
    let store = || wb_core::persist::open_store_from(Some(home.as_os_str().to_owned()), None, true);
    let mut s = AppState::default();
    crate::persist::start(&mut s, store());
    super::filters::set(&mut s, |f| {
        f.env = EnvFilter::Prod;
        f.location = LocationFilter::Cloud;
    });
    s.store.flush();
    drop(s);
    let mut s = AppState::default();
    crate::persist::start(&mut s, store());
    assert_eq!(s.fleet.filters.env, EnvFilter::Prod);
    assert_eq!(s.fleet.filters.location, LocationFilter::Cloud);
}

#[test]
fn opening_the_fleet_and_changing_filters_runs_no_chctl() {
    let mut rt = runtime(scenes::populated);
    let fake = rt.state.services.fake().unwrap().clone();
    let before = fake.calls().len();
    rt.update(|s, _| {
        super::open(s);
    });
    settle(&mut rt);
    rt.update(|s, _| super::filters::set(s, |f| f.search = "prod".into()));
    settle(&mut rt);
    assert_eq!(fake.calls().len(), before, "{:?}", &fake.calls()[before..]);
    assert!(rt.find("fleet/tab").is_some());
}

#[test]
fn fleet_open_is_a_singleton_tab() {
    let mut s = AppState::default();
    let a = super::open(&mut s);
    let b = super::open(&mut s);
    assert_eq!(a, b);
    assert_eq!(s.shell.tabs.len(), 1);
    assert!(crate::action::find("fleet.open").is_some());
}

#[test]
fn the_home_is_the_fleet_when_no_tab_is_open() {
    let rt = runtime(scenes::signed_out);
    assert!(rt.find("shell/main/empty").is_some());
    assert!(rt.find("fleet/tab").is_some());
    assert!(rt.find("fleet/card/cloud/empty/sign-in").is_some());
    assert!(rt.find("fleet/card/remotes/empty/register").is_some());
}

#[test]
fn card_headers_show_their_status_counts_in_full() {
    let rt = runtime(scenes::populated);
    let counts: Vec<_> = rt
        .elements()
        .iter()
        .filter(|e| e.key.as_deref() == Some("counts"))
        .map(|e| (e.label.clone().unwrap_or_default(), e.text.clone()))
        .collect();
    assert!(
        counts.iter().any(|(l, _)| l == "2 running · 1 stopped"),
        "{counts:?}"
    );
    for (label, shown) in &counts {
        let shown = shown.clone().unwrap_or_default();
        assert!(!shown.contains('…'), "{label}: {shown}");
        assert_eq!(shown.replace('\u{a0}', " "), *label);
    }
}

#[test]
fn the_local_postgres_row_carries_the_pg_badge() {
    let rt = runtime(scenes::populated);
    let els = rt.elements();
    let prefix = format!("fleet/card/{}/row/", local_card());
    let badged: Vec<String> = els
        .iter()
        .filter(|e| e.key.as_deref() == Some("pg"))
        .filter_map(|e| els[e.parent?].key.clone())
        .filter(|k| k.starts_with(&prefix))
        .collect();
    assert_eq!(badged.len(), 1, "{badged:?}");
    let ch = rows::row_key(
        &local_card(),
        &TargetId::LocalClickHouse {
            project: acme(),
            name: "default".into(),
        },
    );
    assert_ne!(badged[0], ch, "the ClickHouse row has no PG badge");
}
