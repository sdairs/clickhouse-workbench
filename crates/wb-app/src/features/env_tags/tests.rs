//! `rune::Runtime` tests: the typed-name confirmation, prod → dev asking first, menu choices
//! tagging and saving, suggestions, and that loading targets tags nothing.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::cell::Cell;
use std::sync::Arc;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_core::persist::{DiskStore, FileKind, MemoryStore, Paths, RawStore};
use wb_core::{Confirmation, Engine, EnvTag, TargetId};

use super::confirm::{self, ConfirmRequest};
use super::scenes;
use crate::shell::{on_key, poll};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(on_key);
    rt.poll = Some(poll);
    rt.frame(0.0);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..30 {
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

fn type_text(rt: &mut Runtime<AppState>, s: &str) {
    for c in s.chars() {
        rt.key(KeyEvent {
            key: Key::Text(c.to_string()),
            mods: Mods::default(),
        });
    }
    settle(rt);
}

fn key(rt: &mut Runtime<AppState>, k: Key) {
    rt.key(KeyEvent {
        key: k,
        mods: Mods::default(),
    });
    settle(rt);
}

fn scene(f: fn(&mut AppState)) -> AppState {
    let mut s = AppState::default();
    f(&mut s);
    // Tests never touch the person's files.
    s.env_tags.use_store(None);
    s
}

fn id(s: &AppState, name: &str) -> TargetId {
    scenes::find(s, name, Engine::ClickHouse).unwrap_or_else(|| panic!("no {name}"))
}

thread_local! {
    static ANSWER: Cell<Option<bool>> = const { Cell::new(None) };
}

fn ask_typed(rt: &mut Runtime<AppState>, name: &str) {
    ANSWER.with(|a| a.set(None));
    let name = name.to_owned();
    rt.update(|s, _| {
        confirm::request(
            s,
            ConfirmRequest {
                title: format!("Stop {name}?"),
                ..ConfirmRequest::new(Confirmation::TypedName, name.clone(), |_, ok| {
                    ANSWER.with(|a| a.set(Some(ok)));
                })
            },
        );
    });
    settle(rt);
}

#[test]
fn typed_confirm_enables_only_on_the_exact_trimmed_name() {
    let mut rt = runtime(scene(scenes::badges));
    for (typed, ok) in [
        ("prod-EU", false),
        (" prod-eu x", false),
        ("prod-e", false),
        ("prod-eu", true),
        (" prod-eu ", true),
    ] {
        ask_typed(&mut rt, "prod-eu");
        assert!(rt.find("env_tags/confirm/typed").is_some());
        click(&mut rt, "env_tags/confirm/typed");
        type_text(&mut rt, typed);
        assert_eq!(rt.state.env_tags.confirm.typed.text, typed);
        assert_eq!(confirm::can_confirm(&rt.state), ok, "{typed:?}");
        click(&mut rt, "env_tags/confirm/ok");
        if ok {
            assert_eq!(ANSWER.with(Cell::get), Some(true), "{typed:?}");
            assert!(!rt.state.env_tags.confirm.is_open());
        } else {
            // A disabled Confirm does nothing; Escape cancels.
            assert_eq!(ANSWER.with(Cell::get), None, "{typed:?}");
            assert!(rt.state.env_tags.confirm.is_open());
            key(&mut rt, Key::Escape);
            assert_eq!(ANSWER.with(Cell::get), Some(false), "{typed:?}");
            assert!(!rt.state.env_tags.confirm.is_open());
            assert!(rt.find("env_tags/confirm").is_none());
        }
    }
}

#[test]
fn simple_confirm_has_no_field_cancel_resolves_false_and_none_needs_no_ui() {
    let mut rt = runtime(scene(scenes::badges));
    ANSWER.with(|a| a.set(None));
    rt.update(|s, _| {
        confirm::request(
            s,
            ConfirmRequest::new(Confirmation::Simple, "dev", |_, ok| {
                ANSWER.with(|a| a.set(Some(ok)))
            }),
        );
    });
    settle(&mut rt);
    assert!(rt.find("env_tags/confirm").is_some());
    assert!(rt.find("env_tags/confirm/typed").is_none());
    click(&mut rt, "env_tags/confirm/cancel");
    assert_eq!(ANSWER.with(Cell::get), Some(false));

    ANSWER.with(|a| a.set(None));
    rt.update(|s, _| {
        confirm::request(
            s,
            ConfirmRequest::new(Confirmation::None, "dev", |_, ok| {
                ANSWER.with(|a| a.set(Some(ok)))
            }),
        );
    });
    settle(&mut rt);
    assert_eq!(ANSWER.with(Cell::get), Some(true));
    assert!(rt.find("env_tags/confirm").is_none());
}

#[test]
fn prod_to_dev_asks_first_and_cancel_leaves_it_prod() {
    let mut rt = runtime(scene(scenes::badges));
    let prod = id(&rt.state, "prod-eu");
    let row = super::page::row_key(&prod);
    assert!(rt.find(&format!("{row}/env")).is_some());
    click(&mut rt, &format!("{row}/set-env"));
    click(&mut rt, "env_tags/menu/dev");
    let title = rt.state.env_tags.confirm.title().map(str::to_owned);
    assert_eq!(
        title.as_deref(),
        Some("Remove prod protections from prod-eu?")
    );
    assert!(
        rt.find("env_tags/confirm/typed").is_none(),
        "a simple confirm"
    );
    click(&mut rt, "env_tags/confirm/cancel");
    assert_eq!(rt.state.env_tags.tags.get(&prod), Some(&EnvTag::Prod));
    assert_eq!(
        rt.state.inventory.store.get(&prod).unwrap().env,
        Some(EnvTag::Prod)
    );
    // Confirming takes it.
    click(&mut rt, &format!("{row}/set-env"));
    click(&mut rt, "env_tags/menu/dev");
    click(&mut rt, "env_tags/confirm/ok");
    assert_eq!(rt.state.env_tags.tags.get(&prod), Some(&EnvTag::Dev));
    // Setting prod asks nothing.
    click(&mut rt, &format!("{row}/set-env"));
    click(&mut rt, "env_tags/menu/prod");
    assert!(!rt.state.env_tags.confirm.is_open());
    assert_eq!(rt.state.env_tags.tags.get(&prod), Some(&EnvTag::Prod));
}

#[test]
fn the_menu_tags_saves_and_the_row_shows_the_badge() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("env-tags.toml");
    let disk = Arc::new(DiskStore::open(Paths {
        root: dir.path().to_owned(),
    }));
    let mut s = scene(scenes::basic);
    s.env_tags.use_store(Some(disk.clone()));
    assert!(s.env_tags.persists());
    let mut rt = runtime(s);
    let orders = id(&rt.state, "orders-prod");
    let row = super::page::row_key(&orders);
    assert!(rt.find(&format!("{row}/env")).is_none());
    assert!(rt.find(&format!("{row}/env-suggest")).is_some());
    click(&mut rt, &format!("{row}/set-env"));
    assert!(rt.find("env_tags/menu").is_some());
    click(&mut rt, "env_tags/menu/prod");
    assert!(rt.find("env_tags/menu").is_none());
    assert!(rt.find(&format!("{row}/env")).is_some());
    assert!(rt.find(&format!("{row}/env-suggest")).is_none());
    assert_eq!(
        rt.state.inventory.store.get(&orders).unwrap().env,
        Some(EnvTag::Prod)
    );
    disk.flush();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains(&format!("\"{}\" = \"prod\"", orders.key())),
        "{text}"
    );

    // Custom…: an invalid label is refused, a valid one is set. (prod → custom would go through
    // the remove-prod confirm; start from untagged.)
    rt.update(|s, _| s.env_tags.tags.clear(&orders));
    settle(&mut rt);
    click(&mut rt, &format!("{row}/set-env"));
    click(&mut rt, "env_tags/menu/custom");
    click(&mut rt, "env_tags/custom-input");
    type_text(&mut rt, "bad label");
    key(&mut rt, Key::Enter);
    assert!(rt.find("env_tags/custom-input/error").is_some());
    rt.update(|s, _| {
        if let Some(m) = &mut s.env_tags.menu {
            m.custom = Some(rune::TextEdit::new(""));
        }
    });
    settle(&mut rt);
    click(&mut rt, "env_tags/custom-input");
    type_text(&mut rt, "Perf");
    key(&mut rt, Key::Enter);
    assert_eq!(
        rt.state.env_tags.tags.get(&orders),
        Some(&EnvTag::Custom("perf".into()))
    );
    disk.flush();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"custom:perf\""), "{text}");
}

#[test]
fn suggestions_accept_and_dismiss_by_click_only() {
    let mut rt = runtime(scene(scenes::basic));
    // Nothing is tagged by loading prod-looking targets: only prod-eu, whose Cloud tag
    // `env=prod` is a confirmed tag (FU-18 2), carries one, with nothing stored or suggested.
    assert!(rt.state.env_tags.tags.is_empty());
    let orders = id(&rt.state, "orders-prod");
    let prod_eu = id(&rt.state, "prod-eu");
    for t in rt.state.inventory.store.iter() {
        let want = (t.id == prod_eu).then_some(EnvTag::Prod);
        assert_eq!(t.env, want, "{}", t.display_name);
    }
    let staging = id(&rt.state, "staging-eu");
    let analytics = id(&rt.state, "product-analytics");
    let key_of = |i: &TargetId| format!("{}/env-suggest", super::page::row_key(i));
    assert!(
        rt.find(&key_of(&analytics)).is_none(),
        "product-analytics is not prod"
    );
    click(&mut rt, &key_of(&orders));
    click(&mut rt, "env_tags/suggest-menu/accept");
    assert_eq!(rt.state.env_tags.tags.get(&orders), Some(&EnvTag::Prod));
    assert!(
        rt.find(&key_of(&prod_eu)).is_none(),
        "confirmed, not suggested"
    );
    click(&mut rt, &key_of(&staging));
    click(&mut rt, "env_tags/suggest-menu/dismiss");
    assert_eq!(rt.state.env_tags.tags.get(&staging), None);
    assert!(
        rt.state
            .env_tags
            .tags
            .is_dismissed(&staging, &EnvTag::Staging)
    );
    assert!(rt.find(&key_of(&staging)).is_none());
}

#[test]
fn headless_and_tests_never_write_without_a_file() {
    let mut rt = runtime(scene(scenes::badges));
    let dev = id(&rt.state, "staging-eu");
    rt.update(|s, _| super::set(s, &dev, Some(EnvTag::Test)));
    settle(&mut rt);
    assert!(!rt.state.env_tags.persists());
}

#[test]
fn without_a_store_of_its_own_tags_go_to_the_apps_store() {
    let app = Arc::new(MemoryStore::default());
    let mut s = AppState::default();
    crate::persist::start(&mut s, app.clone());
    scenes::basic(&mut s);
    let mut rt = runtime(s);
    assert!(
        !rt.state.env_tags.persists(),
        "a memory store is this run only"
    );
    let dev = id(&rt.state, "dev");
    rt.update(|s, _| super::set(s, &dev, Some(EnvTag::Test)));
    settle(&mut rt);
    let text = String::from_utf8(app.read(FileKind::EnvTags).unwrap().unwrap()).unwrap();
    assert!(
        text.contains(&format!("\"{}\" = \"test\"", dev.key())),
        "{text}"
    );
}

#[test]
fn the_palette_actions_set_and_clear_the_selected_target() {
    let set = crate::action::find("env.set").unwrap();
    let clear = crate::action::find("env.clear").unwrap();
    let mut rt = runtime(scene(scenes::basic));
    assert!((set.enabled)(&rt.state).is_err(), "nothing is selected");
    let dev = id(&rt.state, "dev");
    rt.update(|s, _| {
        s.shell.selection = crate::feature::Selection::Item {
            feature: "palette",
            id: dev.key(),
        };
    });
    assert!((set.enabled)(&rt.state).is_ok());
    assert!((clear.enabled)(&rt.state).is_err(), "dev has no tag yet");
    rt.update(|s, tx| (set.run)(s, tx));
    settle(&mut rt);
    let anchor = format!("{}/set-env", super::page::row_key(&dev));
    assert_eq!(
        rt.state.env_tags.menu.as_ref().map(|m| m.anchor.as_str()),
        Some(anchor.as_str())
    );
    click(&mut rt, "env_tags/menu/staging");
    assert_eq!(rt.state.env_tags.tags.get(&dev), Some(&EnvTag::Staging));
    assert!((clear.enabled)(&rt.state).is_ok());
    rt.update(|s, tx| (clear.run)(s, tx));
    settle(&mut rt);
    assert_eq!(rt.state.env_tags.tags.get(&dev), None);
}
