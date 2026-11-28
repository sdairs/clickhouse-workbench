//! WB-018's `rune::Runtime` tests over the `cloud-create-*` scenarios on the inline fake: the
//! Network step's gate, the whole create (row at once, the password dialog, the job to running),
//! the keychain save and where the password never goes, an envelope, and a create that may have
//! gone through.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_chctl::fake::{Call, FakeChctl, Scenario, scenarios_dir};
use wb_core::secrets::{MemoryStore, SecretKind, SecretStore};
use wb_core::{JobState, Status};

use super::close as close_wizard;
use super::form::{Access, Step};
use super::scenes::{self, ORG, PROJECT, SENTINEL, new_service};
use super::*;
use crate::shell::{on_key, poll};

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

/// `scenario`, with the create's placeholder password swapped for `password` (fixtures may not
/// hold WB-048's sentinel). Tests that drop a dialog unsaved use their own value: the redactor
/// is global, and forgetting a shared value would race another test.
fn load(scenario: &str, password: &str) -> Scenario {
    let mut sc = Scenario::load(&scenarios_dir().join(format!("{scenario}.toml"))).unwrap();
    for r in &mut sc.rules {
        for (resp, _) in &mut r.responses {
            resp.stdout = resp.stdout.replace("<redacted>", password);
        }
    }
    sc
}

/// The app on `scenario`, recording into the app's command log, with an in-memory keychain.
fn app(scenario: &str) -> (AppState, Arc<FakeChctl>, Arc<MemoryStore>) {
    app_with(scenario, SENTINEL)
}

fn app_with(scenario: &str, password: &str) -> (AppState, Arc<FakeChctl>, Arc<MemoryStore>) {
    let mut s = AppState::default();
    s.env_tags.use_store(None);
    let fake = Arc::new(FakeChctl::new(
        load(scenario, password),
        crate::services::sink(&s),
    ));
    crate::services::start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, PROJECT);
    let pid = s.projects.active().unwrap().id.clone();
    let _ = s.projects.projects.attach_cloud_org(&pid, ORG);
    let keychain = Arc::new(MemoryStore::new());
    s.cloud_create.secrets = Some(keychain.clone());
    (s, fake, keychain)
}

/// The app on `scenario` with the wizard open on the story's form at `step`.
fn wizard_at(scenario: &str, step: Step) -> (Runtime<AppState>, Arc<FakeChctl>, Arc<MemoryStore>) {
    wizard_with(scenario, step, "wb-test-password-unsaved")
}

fn wizard_with(
    scenario: &str,
    step: Step,
    password: &str,
) -> (Runtime<AppState>, Arc<FakeChctl>, Arc<MemoryStore>) {
    let (s, fake, keychain) = app_with(scenario, password);
    let mut rt = runtime(s);
    scenes::wizard(&mut rt.state, scenes::staging_form(), step);
    settle(&mut rt);
    (rt, fake, keychain)
}

fn calls(fake: &FakeChctl, prefix: &[&str]) -> Vec<Call> {
    fake.calls()
        .into_iter()
        .filter(|c| c.args.len() >= prefix.len() && c.args[..prefix.len()] == *prefix)
        .collect()
}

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

/// Every label, text and help in the tree, as `--tree` would write them.
fn tree_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .iter()
        .flat_map(|e| [e.label.clone(), e.text.clone(), e.help.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}

/// The element keyed `key`, or whose path ends with it (a rune-kit part such as
/// `cloud_create/steps/segment5`).
fn element(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
    let tail = format!("/{key}");
    let escaped_tail = key
        .rsplit_once('/')
        .map(|(parent, child)| format!("/{}/{child}", rune::path_segment(parent)));
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .find(|e| {
            e.key.as_deref() == Some(key)
                || e.path.ends_with(&tail)
                || escaped_tail.as_deref().is_some_and(|t| e.path.ends_with(t))
        })
        .unwrap_or_else(|| panic!("no {key}"))
}

fn step(rt: &Runtime<AppState>) -> Option<Step> {
    rt.state.cloud_create.wizard.as_ref().map(|w| w.step)
}

#[test]
fn anywhere_needs_the_acknowledgement_and_only_needs_an_address() {
    let (mut rt, _, _) = wizard_at("cloud-create-ok", Step::Basics);
    for _ in 0..3 {
        click(&mut rt, "cloud_create/next");
    }
    assert_eq!(step(&rt), Some(Step::Network));
    click(&mut rt, "cloud_create/ip-anywhere");
    assert_eq!(
        rt.state.cloud_create.wizard.as_ref().unwrap().form.access,
        Access::Anywhere
    );
    // FU-18 4: Next is disabled, saying why, and the red hint waits for a Next attempt.
    let next = element(&rt, "cloud_create/next");
    assert!(!next.focusable, "Next disabled without the box ticked");
    assert_eq!(next.help.as_deref(), Some(super::form::TICK_FIRST));
    assert!(rt.find("cloud_create/ip-anywhere-ack/error").is_none());
    click(&mut rt, "cloud_create/next");
    assert_eq!(step(&rt), Some(Step::Network));
    // The step strip's Options and Review are disabled too.
    for seg in ["cloud_create/steps/segment4", "cloud_create/steps/segment5"] {
        assert!(!element(&rt, seg).focusable, "{seg} disabled");
    }
    click(&mut rt, "cloud_create/steps/segment5");
    assert_eq!(step(&rt), Some(Step::Network));
    click(&mut rt, "cloud_create/ip-anywhere-ack");
    assert!(element(&rt, "cloud_create/next").focusable);
    assert!(rt.find("cloud_create/ip-anywhere-ack/error").is_none());
    click(&mut rt, "cloud_create/steps/segment5");
    assert_eq!(step(&rt), Some(Step::Review));
    let cmd = shown(&rt, "cloud_create/preview");
    assert!(
        !cmd.contains("--ip-allow"),
        "Anywhere sends no --ip-allow: {cmd}"
    );

    // "Only these addresses" with its one row removed: an error, and no way on.
    click(&mut rt, "cloud_create/steps/segment3");
    click(&mut rt, "cloud_create/ip-only");
    click(&mut rt, "cloud_create/ip/0/remove");
    click(&mut rt, "cloud_create/next");
    assert_eq!(step(&rt), Some(Step::Network));
    assert!(shown(&rt, "cloud_create/ip/error").contains("at least one address"));
    click(&mut rt, "cloud_create/ip/add");
    click(&mut rt, "cloud_create/ip/0");
    type_text(&mut rt, "198.51.100.4");
    click(&mut rt, "cloud_create/next");
    assert_eq!(step(&rt), Some(Step::Options));
}

#[test]
fn create_shows_the_row_at_once_reveals_the_password_and_follows_to_running() {
    let (mut rt, fake, _) = wizard_at("cloud-create-ok", Step::Review);
    let cmd = shown(&rt, "cloud_create/preview");
    assert!(
        cmd.contains(&format!(
            "clickhousectl cloud service create --name analytics-staging --region eu-west-1 \
             --num-replicas 2 --idle-timeout-minutes 15 --ip-allow 203.0.113.0/24=office \
             --tag team=data --org-id {ORG} --json"
        )),
        "{cmd}"
    );
    click(&mut rt, "cloud_create/create");
    let creates = calls(&fake, &["cloud", "service", "create"]);
    assert_eq!(creates.len(), 1);
    let want = format!("clickhousectl {}", creates[0].args.join(" "));
    assert!(cmd.contains(&want), "{cmd}");
    // The wizard closed; the row is there, selected, provisioning; the dialog asks to save.
    assert!(rt.state.cloud_create.wizard.is_none());
    let id = new_service();
    let t = rt.state.inventory.store.get(&id).expect("the new row");
    assert_eq!(t.status, Status::Provisioning);
    assert!(
        rt.find(&crate::features::sidebar_v2::projects_section::cloud_row_key(&id))
            .is_some()
    );
    assert!(rt.find("secret_reveal").is_some());
    assert!(shown(&rt, "secret_reveal-dialog").contains("Save the password for analytics-staging"));
    assert_eq!(shown(&rt, "secret_reveal/user"), "default");
    let job = rt.state.jobs.runner.jobs().next().expect("a job").id;
    assert_eq!(
        rt.state
            .jobs
            .runner
            .job(job)
            .unwrap()
            .spec
            .target
            .as_deref(),
        Some(id.key().as_str())
    );

    // Done without saving asks; "Close without saving" closes.
    click(&mut rt, "secret_reveal/done");
    assert!(shown(&rt, "secret_reveal/confirm").contains("won't see this password again"));
    click(&mut rt, "secret_reveal/confirm/discard");
    assert!(rt.find("secret_reveal").is_none());

    // provisioning, provisioning, running: the job ends done and the row turns green.
    for _ in 0..200 {
        if rt.state.jobs.runner.job(job).unwrap().state.is_finished() {
            break;
        }
        rt.frame(0.1);
    }
    settle(&mut rt);
    let j = rt.state.jobs.runner.job(job).unwrap();
    assert_eq!(j.state, JobState::Succeeded, "{:?}", j.state);
    assert_eq!(
        rt.state.inventory.store.get(&id).unwrap().status,
        Status::Running
    );
    let gets = calls(&fake, &["cloud", "service", "get", super::scenes::NEW]);
    assert_eq!(gets.len(), 3, "{gets:?}");
    assert!(shown(&rt, &format!("toast/job-{}", job.0)).contains("analytics-staging is running"));
    assert_eq!(calls(&fake, &["cloud", "service", "create"]).len(), 1);
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
    // "Open service" opens its page.
    click(&mut rt, &format!("toast/job-{}/action", job.0));
    assert!(
        rt.find(&crate::features::cloud_services::page::page_key(&id))
            .is_some()
    );
}

#[test]
fn save_to_keychain_stores_it_under_the_new_target_and_it_never_leaks() {
    let (mut rt, _, keychain) = wizard_with("cloud-create-ok", Step::Review, SENTINEL);
    click(&mut rt, "cloud_create/create");
    assert!(rt.find("secret_reveal").is_some());
    // Masked: not in the tree before Reveal.
    let leaks: Vec<String> = rt
        .elements()
        .iter()
        .filter(|e| format!("{:?}{:?}{:?}", e.label, e.text, e.help).contains(SENTINEL))
        .map(|e| e.path.clone())
        .collect();
    assert!(leaks.is_empty(), "{leaks:?}");
    assert_eq!(
        rt.state
            .cloud_create
            .reveal
            .as_ref()
            .unwrap()
            .secret()
            .expose(),
        SENTINEL
    );
    click(&mut rt, "secret_reveal/keychain");
    let id = new_service();
    let saved = keychain
        .get(&id, SecretKind::Password)
        .unwrap()
        .expect("saved");
    assert_eq!(saved.expose(), SENTINEL);
    assert!(shown(&rt, "secret_reveal/saved").contains("Saved"));
    // Reveal shows it; nothing else ever did.
    click(&mut rt, "secret_reveal/reveal");
    assert!(shown(&rt, "secret_reveal/value").contains(SENTINEL));
    click(&mut rt, "secret_reveal/reveal");
    assert!(!tree_text(&rt).contains(SENTINEL));
    // Saved: Done closes at once.
    click(&mut rt, "secret_reveal/done");
    assert!(rt.find("secret_reveal").is_none());
    // Not in the command log, the inventory or the job.
    let log = serde_json::to_string(&rt.state.commandlog.log.records()).unwrap();
    assert!(log.contains("cloud") && !log.contains(SENTINEL));
    assert!(!format!("{:?}", rt.state.inventory.store.get(&id)).contains(SENTINEL));
    let spec = serde_json::to_string(&rt.state.jobs.runner.jobs().next().unwrap().spec).unwrap();
    assert!(!spec.contains(SENTINEL));
    // Still redacted after the dialog closed: the keychain holds it.
    let line = format!("x {SENTINEL} y");
    let red = wb_core::secrets::Redactor::global().redact(&line);
    assert!(!red.contains(SENTINEL), "{red}");
}

#[test]
fn copy_counts_as_kept_and_closing_unsaved_forgets_it() {
    let (mut rt, _, keychain) = wizard_at("cloud-create-ok", Step::Review);
    click(&mut rt, "cloud_create/create");
    click(&mut rt, "secret_reveal/copy");
    click(&mut rt, "secret_reveal/done");
    assert!(rt.find("secret_reveal").is_none(), "copied: no question");
    assert!(
        keychain
            .get(&new_service(), SecretKind::Password)
            .unwrap()
            .is_none()
    );
}

#[test]
fn an_envelope_returns_to_review_with_its_message_and_the_form() {
    let (mut rt, fake, _) = wizard_at("cloud-create-4xx", Step::Review);
    click(&mut rt, "cloud_create/create");
    let w = rt.state.cloud_create.wizard.as_ref().expect("still open");
    assert_eq!(w.step, Step::Review);
    assert_eq!(w.form.name(), "analytics-staging");
    assert_eq!(w.form.region, "eu-west-1");
    assert_eq!(w.form.ip_rows[0].description.text, "office");
    // FU-18 8: the shared envelope: the short reason, the raw text behind Details, the
    // command to copy, and "Edit name" back to Basics with the Name field marked.
    let env = shown(&rt, "cloud_create/error");
    assert!(env.contains("already exists"), "{env}");
    assert!(
        !env.contains("API error (400"),
        "the raw text waits behind Details: {env}"
    );
    assert!(rt.find("cloud_create/error/copy").is_some());
    click(&mut rt, "cloud_create/error/edit-name");
    assert_eq!(step(&rt), Some(Step::Basics));
    assert!(shown(&rt, "cloud_create/name/error").contains("already exists"));
    // The person edits and creates again: a second create, with the new name.
    click(&mut rt, "cloud_create/name");
    type_text(&mut rt, "-2");
    click(&mut rt, "cloud_create/steps/segment5");
    click(&mut rt, "cloud_create/create");
    let creates = calls(&fake, &["cloud", "service", "create"]);
    assert_eq!(creates.len(), 2);
    assert!(
        creates[1].args.iter().any(|a| a == "analytics-staging-2"),
        "{:?}",
        creates[1]
    );
}

#[test]
fn a_timeout_hides_create_until_the_list_is_refreshed() {
    let (mut rt, fake, _) = wizard_at("cloud-create-timeout", Step::Review);
    click(&mut rt, "cloud_create/create");
    assert!(shown(&rt, "cloud_create/error").contains("may have been accepted"));
    assert!(rt.find("cloud_create/create").is_none(), "no Create");
    assert!(rt.find("cloud_create/refresh").is_some());
    // Create can't be reached another way either.
    assert!(!job::start_create(&mut rt.state));
    let lists = calls(&fake, &["cloud", "service", "list"]).len();
    click(&mut rt, "cloud_create/refresh");
    assert_eq!(calls(&fake, &["cloud", "service", "list"]).len(), lists + 1);
    // Not in the list: Create is back.
    assert!(rt.find("cloud_create/error").is_none());
    assert!(rt.find("cloud_create/create").is_some());
    assert_eq!(calls(&fake, &["cloud", "service", "create"]).len(), 1);
}

#[test]
fn signed_in_with_oauth_create_is_disabled_under_a_banner() {
    let (mut rt, fake, _) = wizard_at("cloud-create-readonly", Step::Review);
    assert!(shown(&rt, "cloud_create/readonly-banner").contains(NEEDS_KEY));
    click(&mut rt, "cloud_create/create");
    assert!(calls(&fake, &["cloud", "service", "create"]).is_empty());
    // "Use API key…" opens WB-016's dialog over the waiting wizard.
    click(&mut rt, "cloud_create/readonly-banner/use-key");
    assert!(rt.find("cloud_auth/key").is_some());
    assert!(rt.find("cloud_create/wizard").is_none());
    assert!(rt.state.cloud_create.wizard.is_some());
}

#[test]
fn profiles_are_listed_per_region_and_hidden_without_any() {
    let (mut rt, fake, _) = wizard_at("cloud-create-profiles", Step::Size);
    assert!(rt.find("cloud_create/profile").is_some());
    let got = calls(&fake, &["cloud", "service", "profile", "list"]);
    assert_eq!(got[0].args, profile_args(ORG, "eu-west-1"),);
    // Another region asks again; the same one doesn't.
    rt.state.cloud_create.wizard.as_mut().unwrap().form.region = "us-east-2".into();
    settle(&mut rt);
    rt.state.cloud_create.wizard.as_mut().unwrap().form.region = "eu-west-1".into();
    settle(&mut rt);
    assert_eq!(
        calls(&fake, &["cloud", "service", "profile", "list"]).len(),
        2
    );

    let (rt, _, _) = wizard_at("cloud-create-ok", Step::Size);
    assert!(rt.find("cloud_create/mode").is_some());
    assert!(rt.find("cloud_create/profile").is_none());
}

#[test]
fn the_job_spec_polls_get_until_running() {
    let spec = job::job_spec("x", &new_service(), Some("/fixture/acme".into())).unwrap();
    assert_eq!(spec.title, "Create x");
    let [
        wb_core::jobs::StepSpec::PollUntil {
            inv,
            check,
            timeout_secs,
            ..
        },
    ] = spec.steps.as_slice()
    else {
        panic!("{spec:?}");
    };
    assert_eq!(*timeout_secs, 20 * 60);
    assert!(!inv.mutating);
    assert_eq!(
        inv.args,
        [
            "cloud",
            "service",
            "get",
            scenes::NEW,
            "--org-id",
            ORG,
            "--json"
        ]
    );
    assert_eq!(check.pointer, "/state");
    assert_eq!(check.done, ["running"]);
    assert_eq!(check.failed, ["failed", "terminated"]);
    assert_eq!(check.not_found, wb_core::jobs::NotFound::Failed);
}

#[test]
fn failures_are_classified_by_code_and_exit() {
    use wb_chctl::ChctlError;
    let rt_err = |code: &str| ChctlError::Runtime {
        code: code.into(),
        message: "m".into(),
        details: None,
        raw: serde_json::Value::Null,
    };
    for code in ["http_4xx", "http_5xx", "other", "rate_limited"] {
        assert_eq!(job::classify(&rt_err(code)).0, ErrorKind::Refused, "{code}");
    }
    for code in ["timeout", "transport"] {
        assert_eq!(
            job::classify(&rt_err(code)).0,
            ErrorKind::Uncertain,
            "{code}"
        );
    }
    assert_eq!(job::classify(&ChctlError::Timeout).0, ErrorKind::Uncertain);
    assert_eq!(
        job::classify(&ChctlError::Usage {
            stderr: String::new()
        })
        .0,
        ErrorKind::Bug
    );
    assert_eq!(
        job::classify(&ChctlError::AuthRequired {
            code: "auth_required".into(),
            message: "m".into()
        })
        .0,
        ErrorKind::Auth
    );
}

#[test]
fn the_action_preselects_the_selected_services_org() {
    let (s, _, _) = app("cloud-create-ok");
    let mut rt = runtime(s);
    let other = wb_core::TargetId::CloudService {
        org: "00000000-0000-4000-8000-00000000000c".into(),
        id: "x".into(),
    };
    rt.state.shell.selection = crate::feature::Selection::Item {
        feature: "cloud_services",
        id: other.key(),
    };
    let mut tx_state = std::mem::take(&mut rt.state);
    open(&mut tx_state, None);
    assert_eq!(
        tx_state
            .cloud_create
            .wizard
            .as_ref()
            .unwrap()
            .form
            .org
            .as_deref(),
        Some("00000000-0000-4000-8000-00000000000c")
    );
    tx_state.cloud_create.wizard = None;
    tx_state.shell.selection = crate::feature::Selection::None;
    open(&mut tx_state, None);
    assert_eq!(
        tx_state
            .cloud_create
            .wizard
            .as_ref()
            .unwrap()
            .form
            .org
            .as_deref(),
        Some(ORG)
    );
}

/// FU-18 9: while the create is in flight, Back, the step tabs and ✕ are disabled, and nothing
/// closes or moves the wizard.
#[test]
fn the_wizard_is_locked_while_creating() {
    let mut s = AppState::default();
    scenes::creating(&mut s);
    let mut rt = runtime(s);
    for key in [
        "cloud_create/back",
        "cloud_create/cancel",
        "cloud_create/create",
        "cloud_create/steps/segment0",
        "cloud_create/steps/segment3",
    ] {
        assert!(!element(&rt, key).focusable, "{key} disabled");
    }
    let close = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("close") && e.path.contains("cloud_create-dialog"))
        .expect("the ✕");
    assert!(!close.focusable, "✕ disabled");
    click(&mut rt, "cloud_create/steps/segment0");
    super::steps::goto(&mut rt.state, Step::Basics);
    close_wizard(&mut rt.state);
    let w = rt.state.cloud_create.wizard.as_ref().expect("still open");
    assert_eq!(w.step, Step::Review);
}

/// FU-18 7: the size scene defaults inside what unpaid organizations allow, the hints say GiB,
/// and above 120 GiB the warning says it may be rejected.
#[test]
fn size_defaults_within_the_unpaid_limit() {
    let mut s = AppState::default();
    scenes::size_profiles(&mut s);
    let w = s.cloud_create.wizard.as_ref().unwrap();
    let max: u32 = w.form.max_mem.text.parse().unwrap();
    assert!(max <= args::UNPAID_MEMORY_GB, "{max}");
    let rt = runtime(s);
    let size = shown(&rt, "cloud_create/step/size");
    assert!(size.contains("GiB") && !size.contains(" GB"), "{size}");
    assert!(
        args::memory_hint("128")
            .is_some_and(|h| h.contains("May be rejected") && h.contains("GiB"))
    );
}

#[test]
fn quick_form_defaults_compact_with_collapsible_advanced_and_step_switch() {
    let (s, _, _) = app("cloud-create-ok");
    let mut rt = runtime(s);
    open(&mut rt.state, None);
    settle(&mut rt);

    // Defaults to UX v2 one-form Quick create with Advanced collapsed.
    assert!(rt.state.cloud_create.wizard.as_ref().unwrap().compact_form);
    assert!(!rt.state.cloud_create.wizard.as_ref().unwrap().advanced_open);
    assert!(rt.find("cloud_create/quick-form").is_some());
    assert!(rt.find("cloud_create/quick-size").is_some());
    assert!(rt.find("cloud_create/name").is_some());
    assert!(rt.find("cloud_create/org").is_some());
    assert!(rt.find("cloud_create/provider").is_some());
    assert!(rt.find("cloud_create/region").is_some());
    assert!(rt.find("cloud_create/advanced-toggle").is_some());
    assert!(rt.find("cloud_create/advanced").is_none());
    assert!(rt.find("cloud_create/steps").is_none());

    // Expanding Advanced reveals Scaling, Idle timeout, IP allowlist, and Tags.
    click(&mut rt, "cloud_create/advanced-toggle");
    assert!(rt.state.cloud_create.wizard.as_ref().unwrap().advanced_open);
    assert!(rt.find("cloud_create/advanced").is_some());
    assert!(rt.find("cloud_create/mode").is_some());
    assert!(rt.find("cloud_create/idle").is_some());
    assert!(rt.find("cloud_create/ip-only").is_some());
    assert!(rt.find("cloud_create/tag/add").is_some());

    // Toggling Advanced again collapses it cleanly.
    click(&mut rt, "cloud_create/advanced-toggle");
    assert!(!rt.state.cloud_create.wizard.as_ref().unwrap().advanced_open);
    assert!(rt.find("cloud_create/advanced").is_none());

    // "Step-by-step" switches to the wizard steps and back.
    click(&mut rt, "cloud_create/mode-toggle");
    assert!(!rt.state.cloud_create.wizard.as_ref().unwrap().compact_form);
    assert!(rt.find("cloud_create/steps").is_some());
    assert!(rt.find("cloud_create/quick-form").is_none());

    click(&mut rt, "cloud_create/mode-toggle");
    assert!(rt.state.cloud_create.wizard.as_ref().unwrap().compact_form);
    assert!(rt.find("cloud_create/quick-form").is_some());
}

#[test]
fn quick_form_create_validates_and_submits_with_defaults() {
    let (s, fake, _) = app_with("cloud-create-ok", "wb-quick-form-secret");
    let mut rt = runtime(s);
    open(&mut rt.state, None);
    settle(&mut rt);

    // Pressing Create with missing name & IP reveals errors and expands Advanced.
    click(&mut rt, "cloud_create/create");
    assert!(calls(&fake, &["cloud", "service", "create"]).is_empty());
    assert!(rt.find("cloud_create/name/error").is_some());
    assert!(
        rt.state.cloud_create.wizard.as_ref().unwrap().advanced_open,
        "Advanced auto-expands when Network validation fails"
    );

    // Filling a valid form in Quick create mode shows the preview and submits cleanly.
    scenes::quick_form(&mut rt.state, scenes::staging_form());
    settle(&mut rt);
    assert!(rt.find("cloud_create/quick-form").is_some());
    assert!(rt.find("cloud_create/preview").is_some());
    click(&mut rt, "cloud_create/create");
    assert_eq!(calls(&fake, &["cloud", "service", "create"]).len(), 1);
    assert!(rt.state.cloud_create.wizard.is_none());
}
