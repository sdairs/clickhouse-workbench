//! `rune::Runtime` tests of WB-021: Test connection against WB-024-b's `FakeClickHouse` (a
//! 24.12 answer, exception 516) and a fake TLS failure; the two-groups sidebar; save and delete
//! through the dialog (the password only in the in-memory keychain); and the probe landing in
//! the inventory.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_core::persist::FileKind;
use wb_core::remotes::{HealthState, ProbeFailure};
use wb_core::secrets::{CachedSecrets, MemoryStore, Redactor, SecretKind, SecretStore};
use wb_core::{EnvTag, Status, TargetId};
use wb_query::error::{ConnectHint, QueryError};
use wb_query::fake::FakeClickHouse;
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::transport::QueryTransport;

use super::dialog::TestState;
use super::probe::{Connector, ProbeSpec};
use super::scenes::{self, SHARD_A, SHARD_B, WAREHOUSE};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

struct Rig {
    rt: Runtime<AppState>,
    t: f64,
    keychain: Arc<MemoryStore>,
    _tokio: tokio::runtime::Runtime,
}

fn tokio_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// A connector to `fake`'s plain-HTTP port, whatever the form says (recording the spec).
fn to_fake(fake: &FakeClickHouse, seen: Arc<std::sync::Mutex<Vec<ProbeSpec>>>) -> Connector {
    let port = fake.port();
    Arc::new(move |spec: &ProbeSpec| {
        seen.lock().unwrap().push(spec.clone());
        let ep = HttpEndpoint::local(port).password(spec.password.clone());
        let t: Arc<dyn QueryTransport> = Arc::new(HttpDirect::new(ep)?);
        Ok(t)
    })
}

/// The app on `remotes` (a `remotes.toml`), a worker runtime, an in-memory keychain and
/// `connector`.
fn rig(remotes: &str, tokio: tokio::runtime::Runtime, connector: Connector) -> Rig {
    let mut s = AppState::default();
    scenes::with_file(&mut s, remotes);
    let keychain = Arc::new(MemoryStore::new());
    let red: &'static Redactor = Box::leak(Box::new(Redactor::new()));
    s.remotes.secrets = Some(Arc::new(CachedSecrets::with_redactor(
        keychain.clone(),
        red,
    )));
    s.remotes.exec = Some(tokio.handle().clone());
    s.remotes.connector = connector;
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    let mut r = Rig {
        rt,
        t: 0.0,
        keychain,
        _tokio: tokio,
    };
    r.settle();
    r
}

impl Rig {
    fn frame(&mut self) {
        self.t += DT;
        self.rt.frame(self.t);
    }

    fn settle(&mut self) {
        for _ in 0..20 {
            self.frame();
        }
    }

    fn click(&mut self, k: &str) {
        let (x, y) = self.rt.find(k).unwrap_or_else(|| panic!("no {k}"));
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.frame();
        self.rt.pointer_up(x, y);
        self.settle();
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.rt.key(KeyEvent {
                key: Key::Text(c.to_string()),
                mods: Mods::default(),
            });
        }
        self.settle();
    }

    /// Frames (and real time, for the workers) until `f` holds.
    fn until(&mut self, what: &str, f: impl Fn(&AppState) -> bool) {
        for _ in 0..600 {
            self.frame();
            if f(&self.rt.state) {
                self.settle();
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never reached: {what}");
    }

    /// Every label and text under the element keyed `key`.
    fn shown(&self, key: &str) -> String {
        let els = self.rt.elements();
        let Some(root) = els.iter().find(|e| e.key.as_deref() == Some(key)) else {
            panic!("no {key}");
        };
        let path = root.path.clone();
        els.iter()
            .filter(|e| e.path == path || e.path.starts_with(&format!("{path}/")))
            .flat_map(|e| [e.label.clone(), e.text.clone(), e.help.clone()])
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Opens the Register dialog and types a pasted URL into Host.
    fn register(&mut self, name: &str, url: &str) {
        super::dialog::open_new(&mut self.rt.state, None);
        self.settle();
        self.click("remotes/dialog/name/input");
        self.type_text(name);
        self.click("remotes/dialog/host/input");
        self.type_text(url);
    }
}

fn tested(s: &AppState) -> bool {
    matches!(
        s.remotes.dialog.as_ref().map(|f| &f.test),
        Some(TestState::Done { .. })
    )
}

#[test]
fn test_connection_shows_version_and_uptime_from_fake_clickhouse() {
    let tokio = tokio_rt();
    let fake = tokio.block_on(FakeClickHouse::start(
        &fixtures().join("remotes/http-version-uptime.json"),
    ));
    let seen = Arc::default();
    let mut r = rig("version = 1\n", tokio, to_fake(&fake, Arc::clone(&seen)));
    r.register("ch-shard-a", "https://ch-a.db.example.invalid:8443/");

    // The pasted URL was split into host, TLS and port.
    let f = r.rt.state.remotes.dialog.as_ref().unwrap();
    assert_eq!(f.host.text, "ch-a.db.example.invalid");
    assert!(f.tls);
    assert_eq!(f.http_port.text, "8443");

    r.click("remotes/dialog/test");
    r.until("the test lands", tested);
    let line = r.shown("remotes/dialog/test-result");
    assert!(
        line.contains("Connected · ClickHouse 24.12.3.47 · up 3 d 3 h"),
        "{line}"
    );
    // The unsaved form was probed: its host, port and TLS, sessionless, read-only, marked.
    let spec = seen.lock().unwrap()[0].clone();
    assert_eq!(
        (spec.host.as_str(), spec.port, spec.tls),
        ("ch-a.db.example.invalid", 8443, true)
    );
    let probe = fake
        .requests()
        .into_iter()
        .find(|q| q.body.contains("uptime()"))
        .unwrap();
    assert!(
        probe.body.starts_with("/* chwb:remotes */"),
        "{}",
        probe.body
    );
    assert_eq!(probe.param("readonly"), Some("2"));
    assert_eq!(probe.param("session_id"), None);
    // Nothing was saved by testing.
    assert!(r.rt.state.remotes.registry.is_empty());
}

#[test]
fn exception_516_shows_authentication_failed() {
    let tokio = tokio_rt();
    let fake = tokio.block_on(FakeClickHouse::start(
        &fixtures().join("http/handwritten/auth-failed.json"),
    ));
    let mut r = rig("version = 1\n", tokio, to_fake(&fake, Arc::default()));
    r.register("ch-shard-a", "ch-a.db.example.invalid");
    r.click("remotes/dialog/test");
    r.until("the test lands", tested);
    let line = r.shown("remotes/dialog/test-result");
    assert!(line.contains("Authentication failed"), "{line}");
    assert!(!line.contains("CA certificate"), "{line}");
}

#[test]
fn a_tls_failure_shows_the_tls_class_and_the_ca_hint() {
    let connector: Connector = Arc::new(|_: &ProbeSpec| {
        Err(QueryError::Connect {
            message: "connection failed: invalid peer certificate: UnknownIssuer".into(),
            hint: ConnectHint::TlsUntrusted,
        })
    });
    let mut r = rig("version = 1\n", tokio_rt(), connector);
    r.register("ch-shard-b", "https://ch-b.db.example.invalid:8443");
    r.click("remotes/dialog/test");
    r.until("the test lands", tested);
    let line = r.shown("remotes/dialog/test-result");
    assert!(line.contains("TLS handshake failed"), "{line}");
    assert!(line.contains("Is the CA certificate right?"), "{line}");
}

fn scene(f: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    f(&mut s);
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    for i in 1..20 {
        rt.frame(f64::from(i) * DT);
    }
    rt
}

fn texts_under(rt: &Runtime<AppState>, key: &str) -> String {
    let els = rt.elements();
    let root = els
        .iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no {key}"));
    let path = root.path.clone();
    els.iter()
        .filter(|e| e.path == path || e.path.starts_with(&format!("{path}/")))
        .flat_map(|e| [e.label.clone(), e.text.clone(), e.help.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn two_groups_scene_shows_a_green_and_a_red_row() {
    let rt = scene(scenes::two_groups);
    let a = super::sidebar::row_key(SHARD_A);
    let b = super::sidebar::row_key(SHARD_B);
    let section = texts_under(&rt, "remotes/section/k8s-onprem");
    assert!(section.contains("Remote · k8s-onprem"), "{section}");
    assert!(texts_under(&rt, "remotes/section/dc-east").contains("Remote · dc-east"));
    let row_a = texts_under(&rt, &a);
    assert!(
        row_a.contains("ch-shard-a") && row_a.contains("24.12"),
        "{row_a}"
    );
    assert!(
        row_a.contains("running") && row_a.contains("prod"),
        "{row_a}"
    );
    let row_b = texts_under(&rt, &b);
    assert!(row_b.contains("ch-shard-b"), "{row_b}");
    assert!(row_b.contains("unreachable · 3m"), "{row_b}");
    assert!(row_b.contains("failed"), "the red ✕ dot: {row_b}");
    // `ch-shard-a` sorts above `ch-shard-b`.
    assert!(rt.find(&a).unwrap().1 < rt.find(&b).unwrap().1);
    // The inspector shows the failure, the CA-less TLS line and where the registry lives.
    let insp = texts_under(&rt, "remotes/inspector");
    assert!(insp.contains("TLS handshake failed"), "{insp}");
    assert!(insp.contains("remotes.toml"), "{insp}");
    assert!(insp.contains("SELECT version(), uptime()"), "{insp}");
    // The inventory carries them, with the probe's statuses.
    let inv = &rt.state.inventory.store;
    let t = |id| inv.get(&TargetId::Remote { id }).unwrap();
    assert_eq!(t(SHARD_A).status, Status::Running);
    assert_eq!(t(SHARD_B).status, Status::Unreachable);
    assert_eq!(t(WAREHOUSE).status, Status::Unknown);
    assert_eq!(t(SHARD_A).env, Some(EnvTag::Prod));
}

#[test]
fn right_click_on_a_row_opens_its_menu_and_edit_opens_the_dialog() {
    let mut rt = scene(scenes::two_groups);
    let key = super::sidebar::row_key(SHARD_B);
    let (x, y) = rt.find(&key).unwrap_or_else(|| panic!("no {key}"));
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    for i in 20..26 {
        rt.frame(f64::from(i) * DT);
    }
    assert!(rt.find(super::sidebar::MENU).is_some(), "the menu opened");
    assert_eq!(
        super::selected(&rt.state),
        Some(SHARD_B),
        "right-click selects"
    );
    for want in ["Edit remote…", "Retry remote", "Delete remote…"] {
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(want)),
            "{want} not in the menu"
        );
    }
    let item = rt
        .elements()
        .iter()
        .find(|e| e.text.as_deref() == Some("Edit remote…"))
        .map(|e| (e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0))
        .expect("the Edit item");
    rt.pointer_down(item.0, item.1);
    rt.pointer_up(item.0, item.1);
    for i in 26..32 {
        rt.frame(f64::from(i) * DT);
    }
    assert!(rt.state.remotes.menu.is_none(), "choosing closes it");
    let f = rt.state.remotes.dialog.as_ref().expect("the Edit dialog");
    assert_eq!(f.editing.as_ref().map(|r| r.id), Some(SHARD_B));
    assert!(
        rt.find("remotes/dialog/delete").is_some(),
        "Edit, not Register"
    );
}

#[test]
fn the_empty_scene_has_one_register_row() {
    let mut rt = scene(scenes::empty);
    // Remote starts collapsed by default when empty; expanding it reveals the register row.
    assert!(rt.find("remotes/section").is_some());
    assert!(rt.find("remotes/empty").is_none());
    rt.update(|s, _| {
        s.remotes.empty_expanded = true;
        s.remotes.changed();
    });
    rt.frame(1.0);
    assert!(texts_under(&rt, "remotes/empty").contains("Register a self-hosted server"));
    let (x, y) = rt.find("remotes/empty").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    rt.frame(1.1);
    assert!(rt.state.remotes.dialog.is_some());
    assert!(rt.find("remotes/dialog/save").is_some());
}

#[test]
fn saving_keeps_the_password_in_the_keychain_and_delete_forgets_everything() {
    let tokio = tokio_rt();
    let fake = tokio.block_on(FakeClickHouse::start(
        &fixtures().join("remotes/http-version-uptime.json"),
    ));
    let mut r = rig("version = 1\n", tokio, to_fake(&fake, Arc::default()));
    r.register("ch-shard-a", "ch-a.db.example.invalid");
    let sentinel = "wb-remote-dialog-sentinel";
    r.click("remotes/dialog/password/input");
    r.type_text(sentinel);
    // WB-022's picker tags it before it is saved.
    let id = r.rt.state.remotes.dialog.as_ref().unwrap().id;
    let tid = TargetId::Remote { id };
    crate::features::env_tags::set(&mut r.rt.state, &tid, Some(EnvTag::Staging));
    r.click("remotes/dialog/save");
    r.until("saved", |s| s.remotes.dialog.is_none());

    let reg = &r.rt.state.remotes.registry;
    let saved = reg.by_id(id).unwrap();
    assert_eq!(saved.host, "ch-a.db.example.invalid");
    assert_eq!(
        saved.secret_ref.as_deref(),
        Some(saved.password_account().as_str())
    );
    let file =
        r.rt.state
            .remotes
            .store()
            .unwrap()
            .read(FileKind::Remotes)
            .unwrap()
            .unwrap();
    let file = String::from_utf8(file).unwrap();
    assert!(!file.contains(sentinel), "{file}");
    assert_eq!(
        r.keychain
            .get(&tid, SecretKind::Password)
            .unwrap()
            .unwrap()
            .expose(),
        sentinel
    );
    // Saved remotes are probed at once, with the keychain password.
    r.until("probed", |s| {
        matches!(s.remotes.probes.health(id), HealthState::Ok { .. })
    });
    let probe = fake
        .requests()
        .into_iter()
        .find(|q| q.body.contains("uptime()"))
        .unwrap();
    assert!(probe.has_key);
    assert_eq!(
        r.rt.state.inventory.store.get(&tid).unwrap().status,
        Status::Running
    );

    // Delete from the dialog: confirm, then the entry, keychain entry and tag are gone.
    super::dialog::open_edit(&mut r.rt.state, id);
    r.settle();
    r.click("remotes/dialog/delete");
    r.click("remotes/delete-confirm/ok");
    r.until("deleted", |s| s.remotes.registry.is_empty());
    r.until("keychain cleared", |_| true);
    for _ in 0..100 {
        if r.keychain
            .get(&tid, SecretKind::Password)
            .unwrap()
            .is_none()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(r.keychain.get(&tid, SecretKind::Password).unwrap(), None);
    assert_eq!(r.rt.state.env_tags.tags.get(&tid), None);
    assert!(r.rt.state.inventory.store.get(&tid).is_none());
    let file =
        r.rt.state
            .remotes
            .store()
            .unwrap()
            .read(FileKind::Remotes)
            .unwrap()
            .unwrap();
    assert!(!String::from_utf8(file).unwrap().contains(&id.to_string()));
}

#[test]
fn registered_remotes_are_probed_and_retry_probes_now() {
    let tokio = tokio_rt();
    let fake = tokio.block_on(FakeClickHouse::start(
        &fixtures().join("remotes/http-version-uptime.json"),
    ));
    let mut r = rig(scenes::FIXTURE, tokio, to_fake(&fake, Arc::default()));
    r.until("all three probed", |s| {
        [SHARD_A, SHARD_B, WAREHOUSE]
            .iter()
            .all(|id| matches!(s.remotes.probes.health(*id), HealthState::Ok { .. }))
    });
    let n = |f: &FakeClickHouse| {
        f.requests()
            .iter()
            .filter(|q| q.body.contains("uptime()"))
            .count()
    };
    assert_eq!(n(&fake), 3);
    // Within 30 s nothing probes again; Retry does at once.
    r.settle();
    assert_eq!(n(&fake), 3);
    r.click(&super::sidebar::row_key(SHARD_B));
    r.click("remotes/retry");
    r.until("retried", |_| true);
    for _ in 0..200 {
        r.frame();
        if n(&fake) == 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(n(&fake), 4);
    let row = r.shown(&super::sidebar::row_key(SHARD_A));
    assert!(row.contains("24.12"), "{row}");
}

#[test]
fn probe_failures_are_classed_by_variant() {
    let connector: Connector = Arc::new(|_: &ProbeSpec| Err(QueryError::Timeout));
    let mut r = rig(scenes::FIXTURE, tokio_rt(), connector);
    r.until("a failure lands", |s| {
        matches!(
            s.remotes.probes.health(SHARD_A),
            HealthState::Failing {
                class: ProbeFailure::Timeout,
                ..
            }
        )
    });
    // Never reached: unreachable at once.
    let row = r.shown(&super::sidebar::row_key(SHARD_A));
    assert!(row.contains("never reached"), "{row}");
}
