#![allow(clippy::expect_used, clippy::unwrap_used)]
//! WB-019's `rune::Runtime` tests over the lifecycle scenarios on the inline fake: the prod stop's
//! typed confirmation, the delete of a running service, a start that timed out and its Re-check,
//! the reset's password and keychain, read-only credentials, one job per target and Stop
//! watching, the wake to running, and a scale end to end.

use std::sync::Arc;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_chctl::fake::{Call, FakeChctl, Scenario, scenarios_dir};
use wb_core::secrets::{MemoryStore, Secret, SecretKind, SecretStore};
use wb_core::{EnvTag, JobState, Status};

use super::actions::{self, NEEDS_KEY, ORDER};
use super::jobs::Lifecycle;
use super::scenes::{self, ANALYTICS, EVENTS, ORG, PROD_EU, PROJECT, SENTINEL, STAGING, service};
use crate::features::env_tags::confirm;
use crate::shell::{on_key, poll};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 1.0,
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

fn run_for(rt: &mut Runtime<AppState>, secs: f64) {
    for _ in 0..(secs / DT) as usize {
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

/// `scenario`, the reset's placeholder password swapped for the sentinel.
fn app(scenario: &str) -> (AppState, Arc<FakeChctl>, Arc<MemoryStore>) {
    let mut sc = Scenario::load(&scenarios_dir().join(format!("{scenario}.toml"))).unwrap();
    for r in &mut sc.rules {
        for (resp, _) in &mut r.responses {
            resp.stdout = resp.stdout.replace("<redacted>", SENTINEL);
        }
    }
    let mut s = AppState::default();
    s.env_tags.use_store(None);
    let fake = Arc::new(FakeChctl::new(sc, crate::services::sink(&s)));
    crate::services::start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, PROJECT);
    let keychain = Arc::new(MemoryStore::new());
    s.cloud_create.secrets = Some(keychain.clone());
    (s, fake, keychain)
}

fn on(scenario: &str, id: &str) -> (Runtime<AppState>, Arc<FakeChctl>, Arc<MemoryStore>) {
    let (s, fake, keychain) = app(scenario);
    let mut rt = runtime(s);
    let id = id.to_owned();
    rt.update(move |s, _| scenes::select(s, &id));
    settle(&mut rt);
    (rt, fake, keychain)
}

fn calls(fake: &FakeChctl, verb: &str) -> Vec<Call> {
    fake.calls()
        .into_iter()
        .filter(|c| c.args.len() > 2 && c.args[..3] == ["cloud", "service", verb])
        .collect()
}

fn mutating(fake: &FakeChctl) -> Vec<Vec<String>> {
    fake.calls()
        .into_iter()
        .filter(|c| c.args.len() > 2 && c.args[0] == "cloud" && c.args[1] == "service")
        .filter(|c| !matches!(c.args[2].as_str(), "get" | "list"))
        .map(|c| c.args)
        .collect()
}

fn act(rt: &mut Runtime<AppState>, op: Lifecycle) {
    rt.update(move |s, _| actions::run(s, op));
    settle(rt);
}

fn status(rt: &Runtime<AppState>, id: &str) -> Status {
    rt.state
        .inventory
        .store
        .get(&service(id))
        .expect("target")
        .status
}

fn label(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    let els = rt.elements();
    let e = els.iter().find(|e| e.key.as_deref() == Some(key))?;
    Some(
        e.label
            .clone()
            .or_else(|| e.text.clone())
            .unwrap_or_default(),
    )
}

fn args(verb: &str, id: &str) -> Vec<String> {
    super::jobs::args(verb, ORG, id, &[])
}

#[test]
fn stopping_prod_needs_its_name_typed() {
    // FU-18 2: prod-eu's Cloud tag `env=prod` alone makes it prod (no stored tag).
    let (mut rt, fake, _) = on("cloud-stop-prod", PROD_EU);
    assert!(rt.state.env_tags.tags.get(&service(PROD_EU)).is_none());
    assert_eq!(
        rt.state.inventory.store.get(&service(PROD_EU)).unwrap().env,
        Some(EnvTag::Prod)
    );
    assert_eq!(
        label(&rt, "cloud_lifecycle/inspector/stop").as_deref(),
        Some("Stop…")
    );
    click(&mut rt, "cloud_lifecycle/inspector/stop");
    assert!(
        rt.find("env_tags/confirm/typed").is_some(),
        "typed confirmation"
    );
    // Confirm stays disabled: pressing it does nothing.
    click(&mut rt, "env_tags/confirm/ok");
    assert!(rt.state.env_tags.confirm.is_open());
    click(&mut rt, "env_tags/confirm/typed");
    type_text(&mut rt, "prod-EU");
    assert!(!confirm::can_confirm(&rt.state));
    for _ in 0..7 {
        rt.key(KeyEvent {
            key: Key::Backspace,
            mods: Mods::default(),
        });
    }
    type_text(&mut rt, "prod-eu");
    assert!(confirm::can_confirm(&rt.state));
    assert!(calls(&fake, "stop").is_empty(), "nothing before Confirm");
    click(&mut rt, "env_tags/confirm/ok");
    let stops = calls(&fake, "stop");
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].args, args("stop", PROD_EU));
    assert_eq!(stops[0].cwd.as_deref(), Some(std::path::Path::new(PROJECT)));
    assert_eq!(
        status(&rt, PROD_EU),
        Status::Stopping,
        "stop's own JSON landed"
    );
}

#[test]
fn deleting_a_running_service_stops_it_then_deletes_it_and_it_is_gone() {
    let (mut rt, fake, keychain) = on("cloud-delete-running", ANALYTICS);
    keychain
        .set(
            &service(ANALYTICS),
            SecretKind::Password,
            &Secret::from("wb-test-old-password"),
        )
        .unwrap();
    act(&mut rt, Lifecycle::Delete);
    assert!(rt.find("env_tags/confirm/typed").is_some(), "always typed");
    let body = format!("{:?}", rt.state.env_tags.confirm.title());
    assert!(body.contains("analytics"), "{body}");
    click(&mut rt, "env_tags/confirm/typed");
    type_text(&mut rt, "analytics");
    click(&mut rt, "env_tags/confirm/ok");
    run_for(&mut rt, 30.0);
    let seen: Vec<Vec<String>> = fake
        .calls()
        .into_iter()
        .map(|c| c.args)
        .filter(|a| a.len() > 3 && a[3] == ANALYTICS)
        .collect();
    let verbs: Vec<&str> = seen.iter().map(|a| a[2].as_str()).collect();
    let first_delete = verbs.iter().position(|v| *v == "delete").expect("a delete");
    assert_eq!(verbs[0], "stop", "{verbs:?}");
    assert!(
        verbs[1..first_delete].iter().all(|v| *v == "get") && first_delete >= 3,
        "{verbs:?}"
    );
    assert_eq!(verbs.iter().filter(|v| **v == "delete").count(), 1);
    assert_eq!(verbs.last(), Some(&"get"), "polls until gone");
    assert!(
        seen.iter().flatten().all(|a| a != "--force"),
        "never --force"
    );
    assert_eq!(seen[first_delete], args("delete", ANALYTICS));
    assert!(
        rt.state.inventory.store.get(&service(ANALYTICS)).is_none(),
        "the row is gone"
    );
    assert!(
        rt.find(&crate::features::cloud_services::rows::row_key(&service(
            ANALYTICS
        )))
        .is_none()
    );
    let job = rt.state.jobs.runner.jobs().last().unwrap();
    assert_eq!(job.state, JobState::Succeeded);
    assert!(
        keychain
            .get(&service(ANALYTICS), SecretKind::Password)
            .unwrap()
            .is_none(),
        "its keychain entry is deleted"
    );
}

#[test]
fn a_start_that_timed_out_is_unknown_and_recheck_reads_never_starts_again() {
    let (mut rt, fake, _) = on("cloud-start-timeout", EVENTS);
    act(&mut rt, Lifecycle::Start);
    let key = format!("cloud_lifecycle/job/{}", service(EVENTS).key());
    assert_eq!(
        label(&rt, &format!("{key}/status")).as_deref(),
        Some("Unknown — re-check")
    );
    assert!(rt.find(&format!("{key}/recheck")).is_some());
    assert_eq!(calls(&fake, "start").len(), 1);
    assert_eq!(
        (super::START.enabled)(&rt.state),
        Err(actions::RECHECK_FIRST),
        "no second start before a re-check"
    );
    let before = fake.calls().len();
    click(&mut rt, &format!("{key}/recheck"));
    let after: Vec<Call> = fake.calls().into_iter().skip(before).collect();
    assert!(!after.is_empty(), "Re-check runs a get");
    let ours: Vec<&Call> = after
        .iter()
        .filter(|c| c.args.get(3).map(String::as_str) == Some(EVENTS))
        .collect();
    assert!(
        ours.iter().all(|c| c.args == args("get", EVENTS)),
        "{ours:?}"
    );
    assert_eq!(calls(&fake, "start").len(), 1, "never a second start");
    // The get said `starting`: the change was accepted, so it keeps watching to running.
    run_for(&mut rt, 10.0);
    assert_eq!(calls(&fake, "start").len(), 1);
    assert_eq!(status(&rt, EVENTS), Status::Running);
    let last = rt.state.jobs.runner.jobs().last().unwrap();
    assert_eq!(last.state, JobState::Succeeded);
    assert!(
        last.spec.steps.iter().all(|s| !s.inv().mutating),
        "the resumed job only reads"
    );
}

/// FU-07: the timed-out start is `Unknown` in the Jobs dock too (not ✕), and its toast's
/// Re-check runs `jobs.recheck`: one `get`, never a second start.
#[test]
fn a_timed_out_start_is_unknown_in_the_dock_and_its_toast_rechecks() {
    let (mut rt, fake, _) = on("cloud-start-timeout", EVENTS);
    act(&mut rt, Lifecycle::Start);
    let job = rt.state.jobs.runner.jobs().last().unwrap();
    assert!(
        matches!(job.state, JobState::Unknown { .. }),
        "{:?}",
        job.state
    );
    let id = job.id;
    rt.update(|s, _| crate::features::jobs::open_dock(s));
    settle(&mut rt);
    let row = format!("jobs/row/{}", id.0);
    let state_word = label(&rt, &row).unwrap_or_default();
    assert!(state_word.ends_with(": unknown"), "{state_word}");
    let els = rt.elements();
    let row_path = els
        .iter()
        .find(|e| e.key.as_deref() == Some(row.as_str()))
        .map(|e| e.path.clone())
        .expect("the row");
    let glyphs: Vec<String> = els
        .iter()
        .filter(|e| !e.exiting && e.path.starts_with(&row_path) && e.role == "image")
        .filter_map(|e| e.label.clone())
        .collect();
    assert_eq!(glyphs, ["unknown"], "the row's status glyph");
    assert!(rt.find(&format!("{row}/recheck")).is_some());
    let recheck = &crate::features::jobs::RECHECK;
    assert!((recheck.enabled)(&rt.state).is_err(), "nothing selected");
    rt.update(move |s, _| crate::features::jobs::select(s, id));
    assert!(
        (recheck.enabled)(&rt.state).is_ok(),
        "the selected unknown job"
    );
    rt.update(|s, _| scenes::select(s, EVENTS));
    settle(&mut rt);

    let toast = format!("toast/{}", super::job_toast_key(id));
    assert!(rt.find(&toast).is_some(), "an unknown toast");
    let before = fake.calls().len();
    click(&mut rt, &format!("{toast}/action"));
    let after: Vec<Call> = fake.calls().into_iter().skip(before).collect();
    let ours: Vec<&Call> = after
        .iter()
        .filter(|c| c.args.get(3).map(String::as_str) == Some(EVENTS))
        .collect();
    assert!(!ours.is_empty(), "the toast's Re-check runs a get");
    assert!(
        ours.iter().all(|c| c.args == args("get", EVENTS)),
        "{ours:?}"
    );
    assert_eq!(calls(&fake, "start").len(), 1, "never a second start");
}

#[test]
fn reset_password_reveals_it_and_save_replaces_the_keychain_entry() {
    let (mut rt, fake, keychain) = on("cloud-reset-password", STAGING);
    keychain
        .set(
            &service(STAGING),
            SecretKind::Password,
            &Secret::from("wb-test-old-password"),
        )
        .unwrap();
    act(&mut rt, Lifecycle::ResetPassword);
    let body = rt
        .state
        .env_tags
        .confirm
        .title()
        .unwrap_or_default()
        .to_owned();
    assert!(body.contains("staging"), "{body}");
    assert!(
        rt.find("env_tags/confirm/typed").is_none(),
        "simple for an untagged service"
    );
    click(&mut rt, "env_tags/confirm/ok");
    assert_eq!(calls(&fake, "reset-password").len(), 1);
    assert_eq!(
        calls(&fake, "reset-password")[0].args,
        args("reset-password", STAGING)
    );
    assert!(rt.find("secret_reveal").is_some(), "the reveal dialog");
    assert_eq!(
        label(&rt, "secret_reveal/value").as_deref(),
        Some("Password hidden")
    );
    assert_eq!(
        label(&rt, "secret_reveal/keychain").as_deref(),
        Some("Replace keychain entry")
    );
    let tree: String = rt
        .elements()
        .iter()
        .flat_map(|e| [e.label.clone(), e.text.clone(), e.help.clone()])
        .flatten()
        .collect();
    assert!(!tree.contains(SENTINEL), "masked until Reveal");
    click(&mut rt, "secret_reveal/keychain");
    let saved = keychain
        .get(&service(STAGING), SecretKind::Password)
        .unwrap()
        .unwrap();
    assert_eq!(saved.expose(), SENTINEL, "replaced");
    let log = serde_json::to_string(&rt.state.commandlog.log.records()).unwrap();
    assert!(!log.contains(SENTINEL));
}

#[test]
fn read_only_credentials_disable_every_action_with_the_key_tooltip() {
    let (mut rt, fake, _) = on("cloud-lifecycle-readonly", PROD_EU);
    for (a, op) in ORDER {
        assert_eq!((a.enabled)(&rt.state), Err(NEEDS_KEY), "{op:?}");
    }
    // The inspector lists them disabled with the reason, and offers the key.
    for verb in ["stop", "scale", "update", "reset-password", "delete"] {
        let key = format!("cloud_lifecycle/inspector/{verb}");
        let e = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()));
        assert_eq!(e.and_then(|e| e.help).as_deref(), Some(NEEDS_KEY), "{verb}");
    }
    assert!(rt.find("cloud_lifecycle/inspector/use-key").is_some());
    act(&mut rt, Lifecycle::Stop);
    assert!(!rt.state.env_tags.confirm.is_open());
    assert!(mutating(&fake).is_empty());
}

#[test]
fn a_running_job_disables_the_others_and_stop_watching_calls_nothing() {
    let (mut rt, fake, _) = on("cloud-wake-ok", STAGING);
    act(&mut rt, Lifecycle::Wake);
    assert_eq!(
        status(&rt, STAGING),
        Status::Awaking,
        "wake's own JSON landed"
    );
    for (a, op) in ORDER {
        assert_eq!((a.enabled)(&rt.state), Err(actions::BUSY), "{op:?}");
    }
    let key = format!("cloud_lifecycle/job/{}", service(STAGING).key());
    let word = label(&rt, &format!("{key}/status")).unwrap_or_default();
    assert!(word == "In progress", "{word}");
    let before = fake.calls().len();
    let gets = calls(&fake, "get").len();
    click(&mut rt, &format!("{key}/cancel"));
    assert_eq!(fake.calls().len(), before, "Stop watching runs nothing");
    run_for(&mut rt, 20.0);
    assert_eq!(calls(&fake, "get").len(), gets, "and polls no more");
    assert_eq!(
        rt.state.jobs.runner.jobs().last().unwrap().state,
        JobState::Cancelled
    );
    assert!((super::WAKE.enabled)(&rt.state).is_ok() || status(&rt, STAGING) != Status::Idle);
}

#[test]
fn waking_goes_amber_then_green() {
    let (mut rt, fake, _) = on("cloud-wake-ok", STAGING);
    assert_eq!(status(&rt, STAGING), Status::Idle);
    act(&mut rt, Lifecycle::Wake);
    assert_eq!(calls(&fake, "wake")[0].args, args("wake", STAGING));
    assert_eq!(status(&rt, STAGING), Status::Awaking);
    run_for(&mut rt, 12.0);
    assert_eq!(status(&rt, STAGING), Status::Running);
    assert_eq!(
        rt.state.jobs.runner.jobs().last().unwrap().state,
        JobState::Succeeded
    );
    assert_eq!(calls(&fake, "wake").len(), 1);
}

#[test]
fn scaling_runs_only_the_changed_flags_and_ends_on_the_new_size() {
    let (mut rt, fake, _) = on("cloud-scale-ok", PROD_EU);
    act(&mut rt, Lifecycle::Scale);
    assert!(rt.find("cloud_lifecycle/scale-dialog/min-mem").is_some());
    // The form is primed from the `get` it read (8–16 GiB, 3 replicas, scale-to-zero off), and
    // Idle after is disabled while scale-to-zero is off.
    let f = rt
        .state
        .cloud_lifecycle
        .scale
        .as_ref()
        .and_then(|d| d.form.clone())
        .unwrap();
    assert_eq!(
        (
            f.min_mem.text.as_str(),
            f.max_mem.text.as_str(),
            f.replicas.text.as_str()
        ),
        ("8", "16", "3")
    );
    assert!(!f.idle);
    let editable = |rt: &Runtime<AppState>, key: &str| {
        let els = rt.elements();
        let path = els
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .map(|e| e.path.clone())
            .unwrap_or_else(|| panic!("no {key}"));
        els.iter().any(|e| e.path.starts_with(&path) && e.focusable)
    };
    assert!(!editable(&rt, "cloud_lifecycle/scale-dialog/idle-timeout"));
    assert!(editable(&rt, "cloud_lifecycle/scale-dialog/min-mem"));
    assert!(
        rt.find("cloud_lifecycle/scale-dialog/unchanged").is_some(),
        "Apply waits for a change"
    );
    rt.update(|s, _| {
        if let Some(f) = s
            .cloud_lifecycle
            .scale
            .as_mut()
            .and_then(|d| d.form.as_mut())
        {
            f.min_mem = rune::TextEdit::new("32");
            f.max_mem = rune::TextEdit::new("32");
        }
    });
    settle(&mut rt);
    click(&mut rt, "cloud_lifecycle/scale-dialog/apply");
    let body = rt
        .state
        .env_tags
        .confirm
        .title()
        .unwrap_or_default()
        .to_owned();
    assert!(body.starts_with("Scale prod-eu"), "{body}");
    // prod-eu is prod by its Cloud tag (FU-18 2): Scale needs its name typed.
    click(&mut rt, "env_tags/confirm/typed");
    type_text(&mut rt, "prod-eu");
    click(&mut rt, "env_tags/confirm/ok");
    run_for(&mut rt, 10.0);
    let scales = calls(&fake, "scale");
    assert_eq!(scales.len(), 1);
    let mut want = args("scale", PROD_EU);
    want.splice(
        4..4,
        [
            "--min-replica-memory-gb".to_owned(),
            "32".to_owned(),
            "--max-replica-memory-gb".to_owned(),
            "32".to_owned(),
        ],
    );
    assert_eq!(scales[0].args, want);
    let job = rt.state.jobs.runner.jobs().last().unwrap();
    assert_eq!(job.state, JobState::Succeeded);
    assert!(
        rt.state.cloud_lifecycle.warnings.is_empty(),
        "the get reports what was asked"
    );
    let t = rt.state.inventory.store.get(&service(PROD_EU)).unwrap();
    assert_eq!(t.facts.memory_gb, Some((32.0, 32.0)));
}

#[test]
fn update_runs_one_call_with_the_dialogs_flags() {
    let (mut rt, fake, _) = on("cloud-scale-ok", STAGING);
    act(&mut rt, Lifecycle::Update);
    rt.update(|s, _| {
        if let Some(f) = s
            .cloud_lifecycle
            .update
            .as_mut()
            .and_then(|d| d.form.as_mut())
        {
            f.ip_add = rune::TextEdit::new("198.51.100.0/24");
            f.ip_add_description = rune::TextEdit::new("VPN");
        }
    });
    settle(&mut rt);
    click(&mut rt, "cloud_lifecycle/update-dialog/apply");
    click(&mut rt, "env_tags/confirm/ok");
    settle(&mut rt);
    let ups = calls(&fake, "update");
    assert_eq!(ups.len(), 1);
    assert!(ups[0].args.contains(&"198.51.100.0/24=VPN".to_owned()));
    let t = rt.state.inventory.store.get(&service(STAGING)).unwrap();
    assert_eq!(t.status, Status::Idle);
}

#[test]
fn starting_a_stopped_service_follows_it_to_running() {
    let (mut rt, fake, _) = on("cloud-start-ok", EVENTS);
    assert_eq!(status(&rt, EVENTS), Status::Stopped);
    act(&mut rt, Lifecycle::Start);
    assert!(!rt.state.env_tags.confirm.is_open(), "Start asks nothing");
    assert_eq!(calls(&fake, "start")[0].args, args("start", EVENTS));
    assert_eq!(
        status(&rt, EVENTS),
        Status::Starting,
        "start's own JSON landed"
    );
    run_for(&mut rt, 10.0);
    assert_eq!(status(&rt, EVENTS), Status::Running);
    assert_eq!(
        rt.state.jobs.runner.jobs().last().unwrap().state,
        JobState::Succeeded
    );
}

#[test]
fn the_read_only_menu_lists_only_what_applies_and_gives_the_reason_once() {
    let (rt, _, _) = on("cloud-lifecycle-readonly", PROD_EU);
    let m = actions::menu_items(&rt.state, &service(PROD_EU));
    let titles: Vec<&str> = m.items.iter().map(|(a, _)| a.title).collect();
    // prod-eu is running: no Start, no Wake.
    assert_eq!(
        titles,
        [
            "Open service page",
            "Scale…",
            "Update…",
            "Stop…",
            "Reset password…",
            "Delete…"
        ]
    );
    // The inspector lists them in the same order (FU-12 11).
    let inspector: Vec<String> = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .filter_map(|k| {
            k.strip_prefix("cloud_lifecycle/inspector/")
                .map(str::to_owned)
        })
        .filter(|k| ["stop", "scale", "update", "reset-password", "delete"].contains(&k.as_str()))
        .collect();
    assert_eq!(
        inspector,
        ["scale", "update", "stop", "reset-password", "delete"]
    );
    assert_eq!(m.header, Some(NEEDS_KEY));
    for (a, e) in &m.items[1..] {
        assert_eq!(*e, Err(NEEDS_KEY), "{}", a.title);
    }
    assert!(m.items[0].1.is_ok(), "Open reads only");
}

#[test]
fn a_stopped_service_menu_offers_start_not_stop() {
    let (rt, _, _) = on("cloud-wake-ok", scenes::ARCHIVE);
    let m = actions::menu_items(&rt.state, &service(scenes::ARCHIVE));
    let titles: Vec<&str> = m.items.iter().map(|(a, _)| a.title).collect();
    assert!(
        titles.contains(&"Start") && !titles.contains(&"Stop…") && !titles.contains(&"Wake"),
        "{titles:?}"
    );
    assert_eq!(m.header, None);
}

/// FU-12 12: the `cloud-scale-dialog` scene opens as the service is: both memory bounds primed
/// from `get` (8–16 GiB), so Max memory never opens at 32.
#[test]
fn the_scale_scene_opens_primed_from_get() {
    let mut s = AppState::default();
    scenes::scale_dialog(&mut s);
    let f = s
        .cloud_lifecycle
        .scale
        .as_ref()
        .and_then(|d| d.form.clone())
        .expect("the form, primed");
    assert_eq!(
        (f.min_mem.text.as_str(), f.max_mem.text.as_str()),
        ("8", "16")
    );
    let rt = runtime(s);
    assert!(rt.find("cloud_lifecycle/scale-dialog/min-mem").is_some());
    // Nothing changed yet: Apply waits.
    let svc = rt
        .state
        .cloud_lifecycle
        .scale
        .as_ref()
        .and_then(|d| d.current.clone())
        .expect("the get it read");
    assert_eq!(
        super::scale::scale_flags(&svc, &f).map(|v| v.len()).ok(),
        Some(0)
    );
}
