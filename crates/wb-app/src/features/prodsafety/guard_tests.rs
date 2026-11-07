#![allow(clippy::expect_used, clippy::unwrap_used)]
//! The never-automatic guard (WB-049): every action in `ACTIONS` flagged `destructive`, run on a
//! prod target in a harness over the inline fake, opens a confirmation dialog and submits nothing
//! but reads to chctl; dismissing the dialog submits nothing either. Every destructive action
//! must be reached by some fixture, so a new one without a harness here fails loudly.

use std::collections::BTreeSet;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_core::{EnvTag, TargetId};

use crate::actions::ACTIONS;
use crate::feature::Selection;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;
const PROJECT: &str = "/fixture/acme";

/// The fixtures the harness walks: between them, a target every destructive action applies to.
fn setups() -> Vec<crate::scenes::Scene> {
    fn prime(s: &mut AppState, sc: &str) {
        crate::services::prime(s, sc, PROJECT).unwrap();
        s.env_tags.use_store(None);
    }
    vec![
        ("local-servers-mixed", |s| {
            prime(s, "local-servers-mixed.toml")
        }),
        ("local-servers-global", |s| {
            prime(s, "local-servers-global.toml")
        }),
        ("local-pg-mixed", |s| prime(s, "local-pg-mixed.toml")),
        ("cloud-services-mixed", |s| {
            prime(s, "cloud-services-mixed.toml")
        }),
        ("cloud-stop-prod", |s| prime(s, "cloud-stop-prod.toml")),
        ("cloud-pg-mixed", |s| prime(s, "cloud-pg-mixed.toml")),
        ("m0-demo", |s| prime(s, "m0-demo.toml")),
        ("remotes", crate::features::remotes::scenes::populated),
    ]
}

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt
}

fn frames(rt: &mut Runtime<AppState>, n: usize) {
    rt.invalidate();
    for _ in 0..n {
        rt.frame(DT);
    }
}

/// Read-only chctl verbs: anything else the fake answered counts as a submitted mutation.
const READS: &[&str] = &["list", "get", "status", "which", "whoami", "--version"];

/// Every invocation the fake answered that isn't a read (FakeChctl records each call, whichever
/// driver submitted it).
fn mutating(rt: &Runtime<AppState>) -> Vec<Vec<String>> {
    rt.state
        .services
        .fake()
        .expect("the inline fake")
        .calls()
        .into_iter()
        .map(|c| c.args)
        .filter(|a| !a.iter().take(4).any(|w| READS.contains(&w.as_str())))
        .collect()
}

/// An open modal dialog's key (rune-kit keys the panel `<key>-dialog`).
fn dialog(rt: &Runtime<AppState>) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| {
            e.role == "dialog"
                && !e.exiting
                && e.key.as_deref().is_some_and(|k| k.ends_with("-dialog"))
        })
        .and_then(|e| e.key)
}

fn tag_everything_prod(rt: &mut Runtime<AppState>) -> Vec<TargetId> {
    let ids: Vec<TargetId> = rt
        .state
        .inventory
        .store
        .iter()
        .map(|t| t.id.clone())
        .collect();
    for id in &ids {
        rt.state.env_tags.tags.set(id, EnvTag::Prod);
    }
    frames(rt, 3);
    ids
}

#[test]
fn every_destructive_action_asks_first_on_prod_and_submits_nothing() {
    let destructive: Vec<_> = ACTIONS.iter().copied().filter(|a| a.destructive).collect();
    assert!(destructive.len() >= 10, "{}", destructive.len());
    let mut reached = BTreeSet::new();
    for (name, setup) in setups() {
        let mut s = AppState::default();
        setup(&mut s);
        let mut rt = runtime(s);
        frames(&mut rt, 30);
        let ids = tag_everything_prod(&mut rt);
        let base = mutating(&rt);
        for a in &destructive {
            for id in &ids {
                rt.state.shell.selection = Selection::Item {
                    feature: "prodsafety",
                    id: id.key(),
                };
                frames(&mut rt, 1);
                if (a.enabled)(&rt.state).is_err() {
                    continue;
                }
                let at = format!("{} on {} ({name})", a.id, id.key());
                reached.insert(a.id);
                rt.update(|s, tx| (a.run)(s, tx));
                frames(&mut rt, 10);
                let open = dialog(&rt);
                assert!(open.is_some(), "{at}: no confirmation opened");
                if open.as_deref() == Some("env_tags/confirm-dialog") {
                    // WB-022's dialog: prod asks for the name.
                    let typed = rt
                        .elements()
                        .iter()
                        .any(|e| e.key.as_deref() == Some("env_tags/confirm/typed"));
                    assert!(typed, "{at}: not TypedName on prod");
                }
                assert_eq!(mutating(&rt), base, "{at}: submitted before an answer");
                // Dismiss: still nothing.
                rt.key(KeyEvent {
                    key: Key::Escape,
                    mods: Mods::default(),
                });
                frames(&mut rt, 10);
                crate::features::env_tags::confirm::resolve(&mut rt.state, false);
                rt.state.remotes.confirm_delete = None;
                frames(&mut rt, 10);
                assert_eq!(mutating(&rt), base, "{at}: submitted after a dismissal");
            }
        }
    }
    let missing: Vec<_> = destructive
        .iter()
        .map(|a| a.id)
        .filter(|id| !reached.contains(id))
        .collect();
    assert!(missing.is_empty(), "no fixture reaches {missing:?}");
}

/// The harness's detector works: confirming a prod remove does submit it.
#[test]
fn a_confirmed_prod_remove_is_submitted() {
    let mut s = AppState::default();
    crate::services::prime(&mut s, "local-servers-mixed.toml", PROJECT).unwrap();
    s.env_tags.use_store(None);
    let mut rt = runtime(s);
    frames(&mut rt, 30);
    let ids = tag_everything_prod(&mut rt);
    let remove = crate::actions::ACTIONS
        .iter()
        .find(|a| a.id == "local.remove")
        .unwrap();
    let id = ids
        .iter()
        .find(|id| {
            rt.state.shell.selection = Selection::Item {
                feature: "prodsafety",
                id: id.key(),
            };
            (remove.enabled)(&rt.state).is_ok()
        })
        .cloned()
        .expect("a stopped server");
    let name = rt
        .state
        .inventory
        .store
        .get(&id)
        .unwrap()
        .display_name
        .clone();
    rt.update(|s, tx| (remove.run)(s, tx));
    frames(&mut rt, 5);
    rt.state.env_tags.confirm.typed = rune::TextEdit::new(name);
    crate::features::env_tags::confirm::resolve(&mut rt.state, true);
    frames(&mut rt, 30);
    let m = mutating(&rt);
    assert!(m.iter().any(|a| a.iter().any(|w| w == "remove")), "{m:?}");
}
