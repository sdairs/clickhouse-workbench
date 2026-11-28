//! WB-020's unit and `rune::Runtime` tests over the `cloud-pg-*` scenarios on the inline fake.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;

use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use wb_chctl::fake::{Call, FakeChctl, Scenario, scenarios_dir};
use wb_core::jobs::{NotFound, StepSpec};
use wb_core::secrets::{MemoryStore, Secret, SecretKind, SecretStore};
use wb_core::{JobState, Status};

use super::actions::{self, PgAction, RESTART_NOTE};
use super::create::{Access, Field, PgCreateForm, Provider, RuleRow, TagRow, create_args};
use super::scenes::{self, ORG, PG_NEW, PG_PROD, PG_REPLICA, PROJECT, SENTINEL, pg};
use super::*;
use crate::shell::{on_key, poll};

const DT: f64 = 1.0 / 60.0;

pub(super) fn runtime(s: AppState) -> Runtime<AppState> {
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

pub(super) fn run_for(rt: &mut Runtime<AppState>, secs: f64) {
    for _ in 0..(secs / 0.25) as usize {
        rt.frame(0.25);
    }
}

pub(super) fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

/// Types `name` into the typed confirmation (prod targets, FU-18 2).
fn type_name(rt: &mut Runtime<AppState>, name: &str) {
    click(rt, "env_tags/confirm/typed");
    type_text(rt, name);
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

pub(super) fn has(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements().iter().any(|e| e.key.as_deref() == Some(key))
}

pub(super) fn shown(rt: &Runtime<AppState>, key: &str) -> String {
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

fn help(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    rt.elements()
        .iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.help.clone())
}

/// `scenario` with the fixtures' `<redacted>` swapped for `password` (fixtures may not hold the
/// sentinel).
fn load(scenario: &str, password: &str) -> Scenario {
    let mut sc = Scenario::load(&scenarios_dir().join(format!("{scenario}.toml"))).unwrap();
    for r in &mut sc.rules {
        for (resp, _) in &mut r.responses {
            resp.stdout = resp.stdout.replace("<redacted>", password);
        }
    }
    sc
}

/// The app on `scenario`, recording into its command log, with an in-memory keychain.
pub(super) fn app(scenario: &str, password: &str) -> (AppState, Arc<FakeChctl>, Arc<MemoryStore>) {
    let mut s = AppState::default();
    s.env_tags.use_store(None);
    let fake = Arc::new(FakeChctl::new(
        load(scenario, password),
        crate::services::sink(&s),
    ));
    crate::services::start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, PROJECT);
    s.inventory.cloud_cwd = crate::features::cloud_auth::cloud_cwd(&s);
    let keychain = Arc::new(MemoryStore::new());
    s.cloud_postgres.secrets = Some(keychain.clone());
    // Lands the org list, then the Postgres lists, at time 0.
    crate::services::tick_now(&mut s, 0.0);
    source::sync(&mut s);
    crate::services::tick_now(&mut s, 0.0);
    (s, fake, keychain)
}

pub(super) fn calls(fake: &FakeChctl, prefix: &[&str]) -> Vec<Call> {
    fake.calls()
        .into_iter()
        .filter(|c| c.args.len() >= prefix.len() && c.args[..prefix.len()] == *prefix)
        .collect()
}

/// Steps a quarter second at a time until the last job has finished (at most `secs`).
fn until_done(rt: &mut Runtime<AppState>, secs: f64) {
    for _ in 0..(secs / 0.25) as usize {
        if job_state(rt).is_some_and(|s| s.is_finished()) {
            return;
        }
        rt.frame(0.25);
    }
}

fn job_state(rt: &Runtime<AppState>) -> Option<JobState> {
    rt.state.jobs.runner.jobs().last().map(|j| j.state.clone())
}

// --- pure -----------------------------------------------------------------------------------

#[test]
fn row_details_follow_the_table_and_replicas_say_so() {
    let list: Vec<wb_chctl::models::cloud_postgres::PostgresListItem> = {
        let p = wb_chctl::fake::fixtures_dir()
            .join("chctl")
            .join("cloud-postgres-list.mixed.json");
        wb_chctl::decode(&std::fs::read_to_string(p).unwrap()).unwrap()
    };
    let t: Vec<_> = list
        .iter()
        .filter_map(|p| wb_core::map::cloud_postgres(ORG, p, 0.0))
        .collect();
    let d: Vec<String> = t.iter().map(status::row_detail).collect();
    assert_eq!(d, ["pg17", "pg17", "provisioning", "hibernating"]);
    assert_eq!(status::replica_detail(&t[1], false), "pg17");
    assert_eq!(status::replica_detail(&t[1], true), "replica · pg17");
    let st = |s: &str| status::pg_status(s, Some("18")).0;
    assert_eq!(st("restarting"), Status::Starting);
    assert_eq!(st("unavailable"), Status::Failed);
    assert!(status::transitional(&t[2]) && !status::transitional(&t[0]));
}

#[test]
fn unlinked_replicas_go_last_and_linked_ones_under_their_primary() {
    let (mut s, _, _) = app("cloud-pg-mixed", "x");
    let order = |s: &AppState| -> Vec<(rows::Place, String)> {
        rows::ordered(s.inventory.store.iter(), ORG, &s.cloud_postgres.replica_of)
            .into_iter()
            .map(|(p, t)| (p, t.display_name.clone()))
            .collect()
    };
    use rows::Place::*;
    assert_eq!(
        order(&s),
        [
            (Primary, "pg-new".to_owned()),
            (Primary, "pg-odd".to_owned()),
            (Primary, "pg-prod".to_owned()),
            (Unlinked, "pg-prod-replica".to_owned()),
        ]
    );
    s.cloud_postgres
        .replica_of
        .insert(PG_REPLICA.into(), PG_PROD.into());
    assert_eq!(order(&s)[3], (Linked, "pg-prod-replica".to_owned()));
    assert_eq!(order(&s)[2].1, "pg-prod");
}

fn minimal() -> PgCreateForm {
    let mut f = PgCreateForm::for_org(Some("o".into()));
    f.name = TextEdit::new(" pg1 ");
    f.region = TextEdit::new("us-east-1");
    f.size = TextEdit::new("c6gd.large");
    f.access = Access::AllowAll;
    f.ack = true;
    f
}

#[test]
fn create_args_minimal_and_maximal() {
    let a = create_args(&minimal()).unwrap();
    assert_eq!(
        a,
        [
            "cloud",
            "postgres",
            "create",
            "--name",
            "pg1",
            "--region",
            "us-east-1",
            "--size",
            "c6gd.large",
            "--org-id",
            "o",
            "--json"
        ]
    );
    let mut f = minimal();
    f.provider = Provider::Gcp;
    f.version = Some("17");
    f.ha = Some("sync");
    f.access = Access::Only;
    f.rules = vec![
        RuleRow::new("203.0.113.0/24", "5432", "Office"),
        RuleRow::new("198.51.100.7", "5432..6432", ""),
        RuleRow::default(),
    ];
    f.tags = vec![TagRow::new("env", "prod"), TagRow::new("team", "")];
    let a = create_args(&f).unwrap();
    assert_eq!(
        a.join(" "),
        "cloud postgres create --name pg1 --region us-east-1 --size c6gd.large --provider gcp \
         --pg-version 17 --ha-type sync --ip-allow 203.0.113.0/24:5432=Office \
         --ip-allow 198.51.100.7:5432..6432 --tag env=prod --tag team --org-id o --json"
    );
}

#[test]
fn allow_all_needs_the_acknowledgement_and_access_flags_are_exclusive() {
    let mut f = minimal();
    f.ack = false;
    let errs = create_args(&f).unwrap_err();
    assert_eq!(errs[0].field, Field::Ack);
    // Block sends only --block-public-access, whatever rows are left from "Only".
    f.access = Access::Block;
    f.rules = vec![RuleRow::new("203.0.113.0/24", "5432", "")];
    let a = create_args(&f).unwrap();
    assert!(a.contains(&"--block-public-access".to_owned()));
    assert!(!a.contains(&"--ip-allow".to_owned()));
    // Only sends rules and never --block-public-access; no rules is an error.
    f.access = Access::Only;
    let a = create_args(&f).unwrap();
    assert!(a.contains(&"--ip-allow".to_owned()));
    assert!(!a.contains(&"--block-public-access".to_owned()));
    f.rules = vec![RuleRow::default()];
    assert_eq!(create_args(&f).unwrap_err()[0].field, Field::Rules);
    // Allow all sends neither.
    let a = create_args(&minimal()).unwrap();
    assert!(
        !a.iter()
            .any(|x| x == "--ip-allow" || x == "--block-public-access")
    );
}

#[test]
fn create_args_reports_every_bad_field() {
    let mut f = PgCreateForm::for_org(None);
    f.rules = vec![
        RuleRow::new("2001:db8::/32", "5432", ""),
        RuleRow::new("10.0.0.0/33", "70000", ""),
    ];
    f.tags = vec![TagRow::new("", "x")];
    let fields: Vec<Field> = create_args(&f)
        .unwrap_err()
        .into_iter()
        .map(|e| e.field)
        .collect();
    assert_eq!(
        fields,
        [
            Field::Name,
            Field::Region,
            Field::Size,
            Field::Source(0),
            Field::Source(1),
            Field::Ports(1),
            Field::Tag(0),
            Field::Org
        ]
    );
    assert!(create::valid_ports("6432") && !create::valid_ports("6432..5432"));
    assert!(create::valid_source("0.0.0.0/0") && !create::valid_source("host.example"));
}

#[test]
fn reset_password_always_generates_and_never_passes_a_password() {
    let a = actions::reset_args("o", "p1");
    assert_eq!(
        a,
        [
            "cloud",
            "postgres",
            "reset-password",
            "p1",
            "--generate",
            "--org-id",
            "o",
            "--json"
        ]
    );
    assert!(!a.iter().any(|x| x.contains("--password")));
}

#[test]
fn pg_job_for_builds_the_steps() {
    let id = pg(PG_PROD);
    let cwd = Some(std::path::PathBuf::from(PROJECT));
    let get = source::get_args(ORG, PG_PROD);
    let r = actions::pg_job_for(PgAction::Restart, &id, "pg-prod", cwd.clone()).unwrap();
    assert_eq!(r.title, "Restart pg-prod");
    assert_eq!(r.target.as_deref(), Some(id.key().as_str()));
    let StepSpec::Run { inv, .. } = &r.steps[0] else {
        panic!("run first")
    };
    assert!(inv.mutating);
    assert_eq!(inv.args, actions::restart_args(ORG, PG_PROD));
    assert_eq!(inv.cwd, cwd);
    let StepSpec::PollUntil {
        inv,
        check,
        timeout_secs,
        ..
    } = &r.steps[1]
    else {
        panic!("poll second")
    };
    assert!(!inv.mutating);
    assert_eq!(inv.args, get);
    assert_eq!(
        (
            check.pointer.as_str(),
            check.done.clone(),
            check.failed.clone()
        ),
        ("/state", vec!["running".into()], vec!["unavailable".into()])
    );
    assert_eq!(*timeout_secs, 900);

    let d = actions::pg_job_for(PgAction::Delete, &id, "pg-prod", None).unwrap();
    let StepSpec::Run { inv, .. } = &d.steps[0] else {
        panic!()
    };
    assert_eq!(inv.args, actions::delete_args(ORG, PG_PROD));
    let StepSpec::PollUntil {
        check,
        timeout_secs,
        ..
    } = &d.steps[1]
    else {
        panic!()
    };
    assert_eq!(check.not_found, NotFound::Done);
    assert!(check.done.is_empty() && check.failed.is_empty());
    assert_eq!(*timeout_secs, 1200);

    let c = actions::pg_job_for(PgAction::Create, &id, "pg-prod", None).unwrap();
    assert_eq!(c.title, "Create Postgres pg-prod");
    let [StepSpec::PollUntil { timeout_secs, .. }] = c.steps.as_slice() else {
        panic!("one poll")
    };
    assert_eq!(*timeout_secs, 1800);
    let ch = wb_core::TargetId::CloudService {
        org: ORG.into(),
        id: "x".into(),
    };
    assert!(actions::pg_job_for(PgAction::Create, &ch, "x", None).is_none());
}

// --- runtime --------------------------------------------------------------------------------

#[test]
fn postgres_rows_follow_the_clickhouse_rows_and_every_call_is_scoped() {
    let (s, fake, _) = app("cloud-pg-mixed", "x");
    let rt = runtime(s);
    let keys: Vec<String> = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.clone())
        .filter(|k| {
            (k.starts_with("cloud_services/row/") || k.starts_with("cloud_postgres/row/"))
                && !k.contains("/env")
                || k.starts_with("cloud_postgres/replicas/") && !k.ends_with("/group")
        })
        .collect();
    let first_pg = keys
        .iter()
        .position(|k| k.starts_with("cloud_postgres/"))
        .unwrap();
    assert!(first_pg > 0);
    assert!(
        keys[first_pg..]
            .iter()
            .all(|k| k.starts_with("cloud_postgres/"))
    );
    assert_eq!(
        keys.last().map(String::as_str),
        Some(rows::row_key(&pg(PG_REPLICA)).as_str())
    );
    assert!(has(&rt, &rows::replicas_key(ORG)));
    // The unlinked replica keeps its whole name and its version (FU-12).
    assert!(shown(&rt, &rows::row_key(&pg(PG_REPLICA))).contains("pg-prod-replica"));
    let cwd = crate::features::cloud_auth::cloud_cwd(&rt.state).unwrap();
    let pgs = calls(&fake, &["cloud", "postgres"]);
    assert!(!pgs.is_empty());
    for c in &pgs {
        let at = c.args.iter().position(|a| a == "--org-id").unwrap();
        assert_eq!(c.args[at + 1], ORG);
        assert_eq!(c.args.last().map(String::as_str), Some("--json"));
        assert_eq!(c.cwd.as_deref(), Some(cwd.as_path()));
    }
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
}

/// The rect of `key`, or of the first element keyed `child` under it.
pub(super) fn rect(rt: &Runtime<AppState>, key: &str, child: Option<&str>) -> [f32; 4] {
    let els = rt.elements();
    let root = els
        .iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no {key}"));
    let Some(child) = child else {
        return root.rect;
    };
    let under = format!("{}/", root.path);
    els.iter()
        .find(|e| e.path.starts_with(&under) && e.key.as_deref() == Some(child))
        .unwrap_or_else(|| panic!("no {child} under {key}"))
        .rect
}

#[test]
fn a_read_replica_row_shows_its_whole_name_and_version_and_drops_a_detail_that_cannot_fit() {
    let (s, _fake, _) = app("cloud-pg-mixed", "x");
    let rt = runtime(s);
    let key = rows::row_key(&pg(PG_REPLICA));
    let row = rect(&rt, &key, None);
    let name = rect(&rt, &key, Some("label"));
    let k = crate::theme::kit();
    let whole = rune::text::measure("pg-prod-replica", &[], k.ty.ui, None).0;
    assert!(name[2] + 0.5 >= whole, "name {name:?} cut below {whole}");
    assert!(
        name[0] + name[2] <= row[0] + row[2] + 0.5,
        "{name:?} {row:?}"
    );
    // The PG badge on every Postgres row (FU-18 34): beside the replica's long name and its
    // suggestion the version gives way (names win, FU-08); the primary keeps "pg17".
    let text = shown(&rt, &key);
    assert!(text.contains("PG"), "{text}");
    let primary = shown(&rt, &rows::row_key(&pg(PG_PROD)));
    assert!(
        primary.contains("PG") && primary.contains("pg17"),
        "{primary}"
    );
    assert!(shown(&rt, &rows::row_key(&pg(PG_PROD))).contains("pg17"));
    let suggest = |rt: &Runtime<AppState>, k: &str| has(rt, &format!("{k}/env-suggest"));
    assert!(suggest(&rt, &key));
    // pg-prod's Cloud tag `env=prod` is a confirmed tag (FU-18 2): the solid badge.
    assert!(has(&rt, &format!("{}/env", rows::row_key(&pg(PG_PROD)))));
    // Narrower, "pg17" goes whole (never a cut "pg1…") and the PG badge stays as the marker;
    // the suggestion stays. (Near the narrowest widths the two chips alone can crowd the
    // name; that is the fixed chips', not the detail's.)
    let dropped = (180..260).rev().step_by(4).find_map(|w| {
        let (mut s, _fake, _) = app("cloud-pg-mixed", "x");
        s.shell.sidebar.set_width(w as f32);
        let rt = runtime(s);
        let text = shown(&rt, &key);
        (!text.contains("pg17")).then(|| (w, text, suggest(&rt, &key)))
    });
    let (w, text, suggested) = dropped.expect("some narrower width drops the detail");
    assert!(!text.contains("pg1"), "at {w}: {text}");
    assert!(text.contains("PG"), "at {w}: {text}");
    assert!(suggested, "at {w}");
}

#[test]
fn every_inspector_action_stays_inside_the_inspector() {
    for id in [PG_PROD, PG_REPLICA] {
        let (mut s, _fake, _) = app("cloud-pg-mixed", "x");
        select(&mut s, &pg(id));
        let rt = runtime(s);
        let body = rect(&rt, "cloud_postgres/inspector", None);
        let right = body[0] + body[2];
        for b in ["open", "restart", "reset-password", "delete"] {
            let Some(e) = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(&format!("cloud_postgres/inspector/{b}")))
            else {
                continue;
            };
            assert!(
                e.rect[0] + e.rect[2] <= right + 0.5,
                "{b} {:?} past {right}",
                e.rect
            );
        }
        assert!(has(&rt, "cloud_postgres/inspector/delete"), "{id}");
    }
}

#[test]
fn a_scenario_without_postgres_lists_none() {
    let (s, fake, _) = app("cloud-services-mixed", "x");
    let _rt = runtime(s);
    assert!(calls(&fake, &["cloud", "postgres"]).is_empty());
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
}

#[test]
fn the_overview_shows_the_connection_rules_and_command() {
    let (mut s, fake, _) = app("cloud-pg-mixed", "x");
    page::open(&mut s, &pg(PG_PROD));
    let rt = runtime(s);
    assert!(has(&rt, &page::page_key(&pg(PG_PROD))));
    let conn = shown(&rt, "cloud_postgres/page/connection");
    for want in [
        "pg-prod.us-east-1.aws.example.invalid",
        "5432",
        "postgres",
        "required",
    ] {
        assert!(conn.contains(want), "{want}: {conn}");
    }
    // No saved password: the page offers Reset password.
    assert!(has(&rt, "cloud_postgres/page/reset-link"));
    assert!(shown(&rt, "cloud_postgres/page/rule/1").contains("5432..6432"));
    let cmd = source::command(&source::get_args(ORG, PG_PROD));
    assert!(shown(&rt, "cloud_postgres/page/command").starts_with(&format!("$ {cmd}")));
    assert_eq!(calls(&fake, &["cloud", "postgres", "get"]).len(), 1);
}

#[test]
fn restart_ends_with_the_note_that_running_proves_nothing() {
    let (mut s, fake, _) = app("cloud-pg-restart", "x");
    select(&mut s, &pg(PG_PROD));
    page::open(&mut s, &pg(PG_PROD));
    let mut rt = runtime(s);
    click(&mut rt, "cloud_postgres/restart");
    assert!(rt.state.env_tags.confirm.is_open());
    assert!(calls(&fake, &["cloud", "postgres", "restart"]).is_empty());
    // pg-prod is prod by its Cloud tag (FU-18 2): its name typed first.
    type_name(&mut rt, "pg-prod");
    click(&mut rt, "env_tags/confirm/ok");
    assert!(actions::job_running(&rt.state, &pg(PG_PROD)));
    assert!(
        help(&rt, "cloud_postgres/restart").is_some(),
        "disabled while the job runs"
    );
    until_done(&mut rt, 30.0);
    settle(&mut rt);
    assert_eq!(job_state(&rt), Some(JobState::Succeeded));
    assert_eq!(calls(&fake, &["cloud", "postgres", "restart"]).len(), 1);
    let id = rt.state.jobs.runner.jobs().last().unwrap().id;
    assert!(!shown(&rt, &format!("toast/job-{}", id.0)).contains(RESTART_NOTE));
    assert!(shown(&rt, "cloud_postgres/page/note").contains("does not prove"));
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
}

#[test]
fn delete_needs_the_typed_name_and_ends_when_the_service_is_gone() {
    let (mut s, fake, keychain) = app("cloud-pg-delete", "x");
    select(&mut s, &pg(PG_PROD));
    keychain
        .set(
            &pg(PG_PROD),
            SecretKind::Password,
            &Secret::from("wb-old-pw"),
        )
        .unwrap();
    let mut rt = runtime(s);
    click(&mut rt, "cloud_postgres/inspector/delete");
    assert!(has(&rt, "env_tags/confirm/typed"));
    // Not yet: Confirm refuses without the exact name.
    click(&mut rt, "env_tags/confirm/typed");
    type_text(&mut rt, "pg-pro");
    click(&mut rt, "env_tags/confirm/ok");
    assert!(rt.state.env_tags.confirm.is_open());
    assert!(calls(&fake, &["cloud", "postgres", "delete"]).is_empty());
    click(&mut rt, "env_tags/confirm/typed");
    type_text(&mut rt, "d");
    click(&mut rt, "env_tags/confirm/ok");
    assert!(!rt.state.env_tags.confirm.is_open());
    run_for(&mut rt, 20.0);
    assert_eq!(job_state(&rt), Some(JobState::Succeeded));
    assert_eq!(calls(&fake, &["cloud", "postgres", "delete"]).len(), 1);
    assert!(rt.state.inventory.store.get(&pg(PG_PROD)).is_none());
    assert!(!has(&rt, &rows::row_key(&pg(PG_PROD))));
    assert!(
        keychain
            .get(&pg(PG_PROD), SecretKind::Password)
            .unwrap()
            .is_none(),
        "the keychain entry went with it"
    );
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
}

#[test]
fn create_reveals_the_password_offers_the_uri_and_follows_to_running() {
    let (mut s, fake, keychain) = app("cloud-pg-create-ok", SENTINEL);
    scenes::dialog(&mut s, scenes::analytics_form());
    let mut rt = runtime(s);
    click(&mut rt, "cloud_postgres/create/submit");
    let creates = calls(&fake, &["cloud", "postgres", "create"]);
    assert_eq!(creates.len(), 1);
    assert_eq!(
        creates[0].args,
        create_args(&scenes::analytics_form()).unwrap()
    );
    assert!(
        rt.state.cloud_postgres.create.is_none(),
        "the dialog closed"
    );
    assert!(rt.state.inventory.store.get(&pg(PG_NEW)).is_some());
    assert!(has(&rt, "secret_reveal"));
    // FU-18 1: the new row is in the sidebar behind the dialog, provisioning, and its job runs.
    assert!(
        has(&rt, &rows::row_key(&pg(PG_NEW))),
        "the row behind the dialog"
    );
    assert_eq!(
        rt.state.inventory.store.get(&pg(PG_NEW)).unwrap().status,
        wb_core::Status::Provisioning
    );
    assert!(
        rt.state
            .jobs
            .runner
            .jobs()
            .any(|j| !j.state.is_finished() && j.spec.title.contains("pg-analytics")),
        "the wait job runs"
    );
    assert!(has(&rt, "secret_reveal/copy-also"));
    let r = rt.state.cloud_postgres.reveal.as_ref().unwrap();
    assert_eq!(r.secret().expose(), SENTINEL);
    assert!(
        r.also
            .as_ref()
            .is_some_and(|(_, v)| v.expose().starts_with("postgresql://"))
    );
    click(&mut rt, "secret_reveal/keychain");
    let saved = keychain.get(&pg(PG_NEW), SecretKind::Password).unwrap();
    assert_eq!(
        saved.map(|s| s.expose().to_owned()).as_deref(),
        Some(SENTINEL)
    );
    click(&mut rt, "secret_reveal/done");
    run_for(&mut rt, 20.0);
    assert_eq!(job_state(&rt), Some(JobState::Succeeded));
    // The connection string is in no log, record, tree or job.
    let log = serde_json::to_string(&rt.state.commandlog.log.records()).unwrap();
    assert!(log.contains("\"create\""), "{log}");
    assert!(!log.contains("postgresql://") && !log.contains(SENTINEL));
    let tree: String = rt
        .elements()
        .iter()
        .flat_map(|e| [e.label.clone(), e.text.clone(), e.help.clone()])
        .flatten()
        .collect();
    assert!(!tree.contains("postgresql://") && !tree.contains(SENTINEL));
    let spec = serde_json::to_string(&rt.state.jobs.runner.jobs().last().unwrap().spec).unwrap();
    assert!(!spec.contains("postgresql://"));
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
}

#[test]
fn an_envelope_keeps_the_dialog_with_its_message() {
    let (mut s, fake, _) = app("cloud-pg-create-4xx", "x");
    scenes::dialog(&mut s, scenes::analytics_form());
    let mut rt = runtime(s);
    click(&mut rt, "cloud_postgres/create/submit");
    assert!(shown(&rt, "cloud_postgres/create/error").contains("Invalid size"));
    assert!(
        has(&rt, "cloud_postgres/create/submit"),
        "edit and try again"
    );
    assert_eq!(calls(&fake, &["cloud", "postgres", "create"]).len(), 1);
    assert!(rt.state.jobs.runner.jobs().next().is_none());
}

#[test]
fn reset_password_confirms_then_reveals_with_replace() {
    let (mut s, fake, _) = app("cloud-pg-mixed", SENTINEL);
    select(&mut s, &pg(PG_PROD));
    let mut rt = runtime(s);
    click(&mut rt, "cloud_postgres/inspector/reset-password");
    assert!(calls(&fake, &["cloud", "postgres", "reset-password"]).is_empty());
    type_name(&mut rt, "pg-prod");
    click(&mut rt, "env_tags/confirm/ok");
    let c = calls(&fake, &["cloud", "postgres", "reset-password"]);
    assert_eq!(c.len(), 1);
    assert!(c[0].args.contains(&"--generate".to_owned()));
    assert!(!c[0].args.iter().any(|a| a == "--password"));
    assert!(shown(&rt, "secret_reveal/keychain").contains("Replace keychain entry"));
    assert_eq!(
        rt.state
            .cloud_postgres
            .reveal
            .as_ref()
            .unwrap()
            .secret()
            .expose(),
        SENTINEL
    );
}

#[test]
fn oauth_disables_every_write_with_the_api_key_tooltip() {
    let (mut s, fake, _) = app("cloud-pg-readonly", "x");
    select(&mut s, &pg(PG_PROD));
    page::open(&mut s, &pg(PG_PROD));
    // UX v2: the right-edge detail overlay stays closed on the service's own page until opened.
    s.shell.inspector.set_open(true);
    let mut rt = runtime(s);
    for k in [
        "cloud_postgres/restart",
        "cloud_postgres/delete",
        "cloud_postgres/reset-password",
        "cloud_postgres/inspector/restart",
        "cloud_postgres/inspector/delete",
        "cloud_postgres/inspector/reset-password",
    ] {
        assert_eq!(help(&rt, k).as_deref(), Some(NEEDS_KEY), "{k}");
    }
    click(&mut rt, "cloud_postgres/delete");
    assert!(!rt.state.env_tags.confirm.is_open());
    assert!(can_write(&rt.state).is_err());
    assert!((CREATE.enabled)(&rt.state).is_err());
    assert!(calls(&fake, &["cloud", "postgres", "delete"]).is_empty());
}

#[test]
fn a_gone_service_shows_the_shell_notice() {
    let (mut s, _, _) = app("cloud-pg-delete", "x");
    s.services.fake().unwrap().set_flag("deleted");
    page::open(&mut s, &pg(PG_PROD));
    let rt = runtime(s);
    assert!(has(&rt, "cloud_services/page/gone"));
    assert!(rt.state.inventory.store.get(&pg(PG_PROD)).is_none());
}

#[test]
fn create_waits_for_the_allow_all_acknowledgement() {
    let mut s = AppState::default();
    scenes::on(&mut s, "cloud-pg-create-ok");
    let mut f = scenes::analytics_form();
    f.access = Access::AllowAll;
    scenes::dialog(&mut s, f);
    let mut rt = runtime(s);
    let pressable = |rt: &Runtime<AppState>| {
        rt.elements()
            .iter()
            .find(|e| e.key.as_deref() == Some("cloud_postgres/create/submit"))
            .map(|e| e.focusable)
            .expect("Create")
    };
    assert!(!pressable(&rt), "Create is disabled until it's ticked");
    assert!(has(&rt, "cloud_postgres/create/preview/missing"));
    assert!(shown(&rt, "cloud_postgres/create/preview").contains("acknowledgement"));
    click(&mut rt, "cloud_postgres/create/access/ack");
    assert!(pressable(&rt), "ticked: Create is enabled");
    assert!(!has(&rt, "cloud_postgres/create/preview/missing"));
    assert!(
        shown(&rt, "cloud_postgres/create/preview").contains("clickhousectl cloud postgres create")
    );
}
