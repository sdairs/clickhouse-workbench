//! `rune::Runtime` tests over the `cloud-auth-*` scenarios: the OAuth sign-in, a rejected API
//! key, a write refused under OAuth, a revoked key pausing Cloud until a login, where Cloud
//! commands run, and that the secret is never shown, logged or written.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_chctl::fake::{Call, FakeChctl, Scenario, scenarios_dir};
use wb_chctl::models::cloud_auth::{AuthScope, AuthSource, AuthState};
use wb_chctl::{CommandSink, VecSink};
use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::{JobSpec, Scope, ScopeHealth, Status};

use super::scenes::{KEY_ID, PROJECT};
use super::state::Check;
use crate::shell::{on_key, poll};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;
const SECRET: &str = "wb-sentinel-secret";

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

/// Lets `secs` of virtual time pass, a frame at a time.
fn wait(rt: &mut Runtime<AppState>, secs: f64) {
    let n = (secs / 0.1).ceil() as usize;
    for _ in 0..n {
        rt.frame(0.1);
    }
    settle(rt);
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

/// The app on `scenario` (project [`PROJECT`]), its fake recording into `sink`.
fn app(scenario: &str, sink: Arc<dyn CommandSink>) -> (AppState, Arc<FakeChctl>) {
    let sc = Scenario::load(&scenarios_dir().join(format!("{scenario}.toml"))).unwrap();
    let fake = Arc::new(FakeChctl::new(sc, sink));
    let mut s = AppState::default();
    s.env_tags.use_store(None);
    crate::services::start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, PROJECT);
    (s, fake)
}

fn calls(fake: &FakeChctl, prefix: &[&str]) -> Vec<Call> {
    fake.calls()
        .into_iter()
        .filter(|c| c.args.len() >= prefix.len() && c.args[..prefix.len()] == *prefix)
        .collect()
}

/// Every label, text and description on screen, joined.
fn screen(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .iter()
        .flat_map(|e| [e.label.clone(), e.text.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}

/// The text shown under `key` (its own label or text, else its descendants').
fn shown(rt: &Runtime<AppState>, key: &str) -> String {
    let els = rt.elements();
    let Some(root) = els.iter().find(|e| e.key.as_deref() == Some(key)) else {
        panic!("no {key}");
    };
    let path = root.path.clone();
    els.iter()
        .filter(|e| e.path == path || e.path.starts_with(&format!("{path}/")))
        .flat_map(|e| [e.label.clone(), e.text.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

fn chip(rt: &Runtime<AppState>) -> String {
    shown(rt, "cloud_auth/chip")
}

fn active_source(s: &AppState) -> Option<(AuthSource, AuthScope)> {
    match s.cloud_auth.state() {
        Some(AuthState::Active(a)) => Some((a.source.clone(), a.scope.clone())),
        _ => None,
    }
}

#[test]
fn oauth_sign_in_shows_the_code_then_reads_read_only() {
    let (s, fake) = app("cloud-auth-oauth-login", VecSink::new());
    let mut rt = runtime(s);
    assert!(chip(&rt).contains("Cloud · signed out"), "{}", chip(&rt));
    // Signed out: top-right Cloud popover, no sidebar box and no modal.
    assert!(rt.find("cloud_auth/section").is_none());
    assert!(rt.find("cloud_auth/oauth").is_none());
    click(&mut rt, "cloud_auth/chip");
    assert!(rt.find("cloud_auth/popover/use-key").is_some());
    click(&mut rt, "cloud_auth/popover/signin");
    assert!(shown(&rt, "cloud_auth/oauth/code").contains("WBFX-7Q2K"));
    assert!(rt.find("cloud_auth/oauth/cancel").is_some());
    let status_before = calls(&fake, &["cloud", "auth", "status"]).len();
    wait(&mut rt, super::oauth::INLINE_APPROVAL_SECS + 0.5);
    assert!(rt.find("cloud_auth/oauth").is_none(), "dialog closed");
    assert!(chip(&rt).contains("Cloud · read-only"), "{}", chip(&rt));
    assert_eq!(
        calls(&fake, &["cloud", "auth", "status"]).len(),
        status_before + 1
    );
    assert_eq!(
        active_source(&rt.state),
        Some((AuthSource::OAuth, AuthScope::ReadOnly))
    );
    assert_eq!(
        rt.state.cloud_auth.write_ability(),
        super::WriteAbility::NeedsApiKey
    );
    // No sidebar sign-in box; the Cloud lists run again.
    assert!(rt.find("cloud_auth/section").is_none());
    assert!(!rt.state.inventory.scheduler.cloud_paused());
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
}

#[test]
fn cancelling_the_oauth_dialog_saves_nothing() {
    let (s, _) = app("cloud-auth-oauth-login", VecSink::new());
    let mut rt = runtime(s);
    click(&mut rt, "cloud_auth/chip");
    click(&mut rt, "cloud_auth/popover/signin");
    click(&mut rt, "cloud_auth/oauth/cancel");
    wait(&mut rt, super::oauth::INLINE_APPROVAL_SECS + 0.5);
    assert!(rt.find("cloud_auth/oauth").is_none());
    assert!(chip(&rt).contains("signed out"));
}

fn type_key(rt: &mut Runtime<AppState>) {
    rt.update(|s, _| super::key_dialog::open(s));
    settle(rt);
    click(rt, "cloud_auth/key/id");
    type_text(rt, KEY_ID);
    click(rt, "cloud_auth/key/secret");
    type_text(rt, SECRET);
    // A secure field: the runtime says so, and nothing shows the value.
    let secret_path = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("cloud_auth/key/secret"))
        .map(|e| e.path)
        .unwrap();
    let secure = rt
        .elements()
        .iter()
        .any(|e| e.path.starts_with(&secret_path) && rt.element_is_secure(&e.path));
    assert!(secure, "the secret field is secure");
    assert!(!screen(rt).contains(SECRET));
}

#[test]
fn a_rejected_key_shows_the_error_and_leaves_oauth_in_place() {
    let sink = VecSink::new();
    let (s, fake) = app("cloud-auth-oauth", sink.clone());
    let mut rt = runtime(s);
    assert!(chip(&rt).contains("Cloud · read-only"));
    let before = rt.state.cloud_auth.check.clone();
    let status_before = calls(&fake, &["cloud", "auth", "status"]).len();
    type_key(&mut rt);
    click(&mut rt, "cloud_auth/key/submit");
    wait(&mut rt, 0.5);
    let err = shown(&rt, "cloud_auth/key/error");
    assert!(err.contains("The API rejected this key."), "{err}");
    // chctl's message already says nothing was saved: the dialog says it once.
    assert!(
        err.contains("not saved") && !err.contains("Nothing was saved"),
        "{err}"
    );
    // Unchanged: same state, no re-check, still read-only; the secret field is empty again.
    assert_eq!(rt.state.cloud_auth.check, before);
    assert_eq!(
        calls(&fake, &["cloud", "auth", "status"]).len(),
        status_before
    );
    assert!(chip(&rt).contains("Cloud · read-only"));
    assert!(rt.state.cloud_auth.key.secret.text.is_empty());
    // The login ran once, with no secret in its argv or the log.
    let logins = calls(&fake, &["cloud", "auth", "login"]);
    assert_eq!(logins.len(), 1);
    assert_eq!(logins[0].args, super::api_key::ARGS);
    let log = format!("{:?}", sink.records());
    assert!(!log.contains(SECRET) && !screen(&rt).contains(SECRET));
}

#[test]
fn a_write_refused_under_oauth_offers_an_api_key_and_keeps_rows() {
    let (s, fake) = app("cloud-auth-exit4-write", VecSink::new());
    let mut rt = runtime(s);
    let org = "00000000-0000-4000-8000-000000000001";
    let statuses = |s: &AppState| -> Vec<Status> {
        s.inventory
            .store
            .iter()
            .filter(|t| t.id.key().starts_with("cloud-service:"))
            .map(|t| t.status)
            .collect()
    };
    let rows = statuses(&rt.state);
    assert!(!rows.is_empty());
    let id = rt
        .state
        .inventory
        .store
        .iter()
        .find(|t| t.id.key().starts_with("cloud-service:"))
        .map(|t| t.id.key().rsplit(':').next().unwrap_or_default().to_owned())
        .unwrap();
    rt.update(|s, _| {
        s.jobs.runner.start(JobSpec {
            title: "Start service".into(),
            target: None,
            steps: vec![StepSpec::Run {
                label: "Start".into(),
                inv: InvocationSpec::mutating(["cloud", "service", "start", id.as_str(), "--json"])
                    .cwd(super::cloud_cwd(s)),
            }],
        });
    });
    settle(&mut rt);
    assert_eq!(calls(&fake, &["cloud", "service", "start"]).len(), 1);
    assert!(rt.find("toast/cloud_auth-needs-key").is_some());
    let toast = shown(&rt, "toast/cloud_auth-needs-key");
    assert!(toast.contains("needs an API key"), "{toast}");
    // Rows keep their status; the scope stays healthy; still signed in read-only.
    assert_eq!(statuses(&rt.state), rows);
    assert_ne!(
        rt.state
            .inventory
            .store
            .health(&Scope::CloudOrg(org.into())),
        ScopeHealth::AuthRequired
    );
    assert!(rt.find("cloud_auth/banner").is_none());
    assert!(chip(&rt).contains("read-only"));
    // "Use API key…" opens the key dialog.
    click(&mut rt, "toast/cloud_auth-needs-key/action");
    assert!(rt.find("cloud_auth/key").is_some());
}

#[test]
fn a_revoked_key_pauses_cloud_with_one_banner_until_a_login() {
    let (s, fake) = app("cloud-auth-revoked", VecSink::new());
    let mut rt = runtime(s);
    let lists = |f: &FakeChctl| calls(f, &["cloud", "service", "list"]).len();
    assert_eq!(lists(&fake), 1);
    assert!(rt.find("cloud_auth/banner").is_none());
    let running: Vec<String> = rt
        .state
        .inventory
        .store
        .iter()
        .filter(|t| t.id.key().starts_with("cloud-service:"))
        .map(|t| t.id.key())
        .collect();
    assert!(!running.is_empty());
    // The next Cloud refresh is refused.
    wait(&mut rt, 31.0);
    assert_eq!(lists(&fake), 2);
    assert!(rt.state.inventory.scheduler.cloud_paused());
    // Top-right chip highlights sign-in-again (no duplicate sidebar banner).
    assert!(rt.find("cloud_auth/banner").is_none());
    assert!(chip(&rt).contains("sign in again"));
    for key in &running {
        let t = rt
            .state
            .inventory
            .store
            .iter()
            .find(|t| &t.id.key() == key)
            .unwrap();
        assert_eq!(t.status, Status::Unknown, "{key}");
    }
    // The re-check said rejected; no toasts; nothing more runs while paused.
    assert!(matches!(
        rt.state.cloud_auth.check,
        Check::Known(AuthState::NeedsSignIn { .. })
    ));
    assert!(rt.find("toast/cloud_auth-needs-key").is_none());
    wait(&mut rt, 95.0);
    assert_eq!(lists(&fake), 2, "no Cloud refresh while paused");
    // A key login from the top-right popover brings it back: status usable, resume_cloud, the lists run again.
    click(&mut rt, "cloud_auth/chip");
    click(&mut rt, "cloud_auth/popover/use-key");
    click(&mut rt, "cloud_auth/key/id");
    type_text(&mut rt, KEY_ID);
    click(&mut rt, "cloud_auth/key/secret");
    type_text(&mut rt, SECRET);
    click(&mut rt, "cloud_auth/key/submit");
    wait(&mut rt, 1.0);
    assert!(rt.find("cloud_auth/key").is_none(), "dialog closed");
    assert!(!rt.state.inventory.scheduler.cloud_paused());
    assert!(lists(&fake) >= 3, "resume_cloud restarted the lists");
    assert!(rt.find("cloud_auth/banner").is_none());
    assert!(chip(&rt).contains("read/write"), "{}", chip(&rt));
    for key in &running {
        let t = rt
            .state
            .inventory
            .store
            .iter()
            .find(|t| &t.id.key() == key)
            .unwrap();
        assert_ne!(t.status, Status::Unknown, "{key}");
    }
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
}

#[test]
fn every_cloud_invocation_runs_in_the_project_or_the_workbench_home() {
    let (s, fake) = app("cloud-auth-api-key", VecSink::new());
    let rt = runtime(s);
    let cloud = calls(&fake, &["cloud"]);
    assert!(cloud.len() >= 3, "{cloud:?}");
    for c in &cloud {
        assert_eq!(c.cwd.as_deref(), Some(Path::new(PROJECT)), "{:?}", c.args);
    }
    drop(rt);

    // No project: `<workbench root>/home`.
    let sc = Scenario::load(&scenarios_dir().join("cloud-auth-api-key.toml")).unwrap();
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
    let mut s = AppState::default();
    s.env_tags.use_store(None);
    crate::services::start_inline(&mut s, fake.clone());
    let rt = runtime(s);
    let root = wb_core::persist::Paths::from_env().map(|p| p.root);
    let home = super::status::cloud_cwd(None, root.as_deref());
    assert!(home.as_ref().is_some_and(|h| h.ends_with("home")));
    let cloud = calls(&fake, &["cloud"]);
    assert!(!cloud.is_empty());
    for c in &cloud {
        assert_eq!(c.cwd, home, "{:?}", c.args);
    }
    assert_eq!(rt.state.inventory.cloud_cwd, home);
}

#[test]
fn the_secret_is_never_logged_shown_or_written() {
    let root = tempfile::tempdir().unwrap();
    let sink = VecSink::new();
    let (mut s, fake) = app("cloud-auth-revoked", sink.clone());
    crate::persist::start(
        &mut s,
        wb_core::persist::open_store_from(Some(root.path().into()), None, true),
    );
    let mut rt = runtime(s);
    type_key(&mut rt);
    click(&mut rt, "cloud_auth/key/submit");
    wait(&mut rt, 1.0);
    // Signed in: the key worked.
    assert!(chip(&rt).contains("read/write"), "{}", chip(&rt));
    rt.update(|s, _| crate::persist::save_workspace(s));
    rt.state.store.flush();
    assert!(!screen(&rt).contains(SECRET));
    let log = format!("{:?}", sink.records());
    assert!(!log.contains(SECRET), "command log");
    assert!(
        fake.calls()
            .iter()
            .all(|c| !c.args.iter().any(|a| a.contains(SECRET)))
    );
    let mut files = 0;
    let mut stack = vec![root.path().to_owned()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                files += 1;
                let bytes = std::fs::read(&p).unwrap();
                assert!(
                    !String::from_utf8_lossy(&bytes).contains(SECRET),
                    "{}",
                    p.display()
                );
            }
        }
    }
    assert!(files > 0, "the workspace was written");
}

#[test]
fn write_ability_follows_the_scope() {
    use super::WriteAbility;
    for (scenario, want) in [
        ("cloud-auth-oauth", WriteAbility::NeedsApiKey),
        ("cloud-auth-api-key", WriteAbility::Yes),
        ("cloud-auth-env", WriteAbility::Yes),
        ("cloud-auth-signed-out", WriteAbility::SignedOut),
        ("cloud-auth-rejected", WriteAbility::SignedOut),
        ("cloud-auth-login-required", WriteAbility::SignedOut),
    ] {
        let (s, _) = app(scenario, VecSink::new());
        let rt = runtime(s);
        assert_eq!(rt.state.cloud_auth.write_ability(), want, "{scenario}");
    }
    assert_eq!(
        AppState::default().cloud_auth.write_ability(),
        WriteAbility::Unknown
    );
}

/// FU-15: a status check that ran and failed (exit 2) is the ✕ error chip, matching the
/// sidebar's red "Couldn't check" card, in the `cloud-auth-status-error` scene.
#[test]
fn a_status_check_that_fails_is_the_error_chip_and_card() {
    let mut s = AppState::default();
    s.env_tags.use_store(None);
    super::scenes::status_error(&mut s);
    let mut rt = runtime(s);
    assert_eq!(
        rt.state.cloud_auth.failure().map(|f| f.title.as_str()),
        Some(super::state::COULDNT_CHECK)
    );
    let chip = chip(&rt);
    assert!(chip.contains("Cloud · couldn't check"), "{chip}");
    // The status dot's label is its hue: ✕, not ?.
    assert!(
        chip.contains("failed") && !chip.contains("unknown"),
        "{chip}"
    );
    assert!(rt.find("cloud_auth/section").is_none());
    click(&mut rt, "cloud_auth/chip");
    let pop = shown(&rt, "cloud_auth/popover");
    assert!(pop.contains(super::state::COULDNT_CHECK), "{pop}");
    let details = shown(&rt, "cloud_auth/popover/details");
    assert!(details.contains("unexpected argument"), "{details}");
    assert!(!screen(&rt).contains("fake-chctl:"), "no fixture text");
    assert!(rt.find("cloud_auth/popover/refresh").is_some());
}

#[test]
fn signup_invocation_and_start_signup_toast_follow_chctl_contract() {
    let inv = super::signup_invocation();
    assert_eq!(inv.args, ["cloud", "auth", "signup", "--json"]);
    assert!(!inv.mutating);
    assert_eq!(inv.display(), "clickhousectl cloud auth signup --json");
    assert_eq!(super::SIGNUP.id, "cloud-auth.signup");
    assert_eq!(super::SIGNUP.title, "Create ClickHouse Cloud account");

    let toml = r#"
name = "signup-test"
chctl_version = "0.6.1"

[[rule]]
argv = ["--version"]
stdout = "chctl/version.stdout"

[[rule]]
argv = ["local", "clickhouse", "list", "**"]
stdout = "chctl/local-clickhouse-list.empty.json"

[[rule]]
argv = ["local", "postgres", "list", "**"]
stdout = "chctl/local-postgres-list.empty.json"

[[rule]]
argv = ["cloud", "auth", "status", "--json"]
stdout = "chctl/cloud-auth-status.signed-out.json"

[[rule]]
argv = ["cloud", "auth", "signup", "--json"]
stdout_inline = '{"url":"https://console.clickhouse.cloud/signUp?utm_source=clickhousectl","browser_opened":true}'
"#;
    let sc = Scenario::parse(toml, &wb_chctl::fake::fixtures_dir()).unwrap();
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
    let mut s = AppState::default();
    s.env_tags.use_store(None);
    crate::services::start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, PROJECT);
    let mut rt = runtime(s);

    click(&mut rt, "cloud_auth/chip");
    assert!(rt.find("cloud_auth/popover/signup").is_some());
    click(&mut rt, "cloud_auth/popover/signup");
    assert_eq!(calls(&fake, &["cloud", "auth", "signup"]).len(), 1);
    assert!(rt.find("toast/cloud_auth-signup").is_some());
    let toast = shown(&rt, "toast/cloud_auth-signup");
    assert!(toast.contains("sign-up"), "{toast}");
    assert!(toast.contains("OAuth"), "{toast}");
}

#[test]
fn pasting_dotenv_block_in_key_dialog_populates_both_key_and_secret() {
    let (s, _) = app("cloud-auth-oauth", VecSink::new());
    let mut rt = runtime(s);
    rt.update(|s, _| {
        super::key_dialog::open(s);
        s.cloud_auth.key.key_id = rune::TextEdit::new(format!(
            "export CLICKHOUSE_CLOUD_API_KEY=\"{KEY_ID}\"\n\
             export CLICKHOUSE_CLOUD_API_SECRET=\"{SECRET}\"\n"
        ));
        assert!(super::key_dialog::apply_paste(s));
    });
    settle(&mut rt);
    assert_eq!(rt.state.cloud_auth.key.key_id.text, KEY_ID);
    assert_eq!(rt.state.cloud_auth.key.secret.text, SECRET);
    assert!(
        !screen(&rt).contains(SECRET),
        "pasted secret must stay masked on screen"
    );
}
