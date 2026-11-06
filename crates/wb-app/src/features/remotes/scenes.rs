//! Scenes over `fixtures/remotes/remotes.toml` (hosts under `example.invalid`) on an in-memory
//! store and keychain, with `/fixture/acme` open (`local-servers-mixed`) and a fixed wall clock.
//! Nothing is probed: health is set directly, as a probe would have left it.
//!
//! `remotes-empty` (the "Register a self-hosted server…" row), `remotes-two-groups` (`ch-shard-a`
//! up, `ch-shard-b` unreachable for 3 minutes and selected, `warehouse` not probed yet),
//! `remotes-auth-failed`, `remotes-dialog-new`, `remotes-testing` (Test connection in flight),
//! `remotes-test-ok` and `remotes-test-tls-error`.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use uuid::Uuid;
use wb_core::persist::{FileKind, MemoryStore};
use wb_core::remotes::{HealthState, ProbeFailure};
use wb_core::secrets::CachedSecrets;
use wb_core::{EnvTag, TargetId};

use super::dialog::{self, TestState};
use crate::state::AppState;

pub const PROJECT: &str = "/fixture/acme";
pub const FIXTURE: &str = include_str!("../../../../../fixtures/remotes/remotes.toml");
pub const SHARD_A: Uuid = Uuid::from_u128(0x8d6c3a52_1f0e_4a8e_9b51_0c2d6e5f7a10);
pub const SHARD_B: Uuid = Uuid::from_u128(0x8d6c3a52_1f0e_4a8e_9b51_0c2d6e5f7a11);
#[cfg_attr(not(test), allow(dead_code))]
pub const WAREHOUSE: Uuid = Uuid::from_u128(0x8d6c3a52_1f0e_4a8e_9b51_0c2d6e5f7a12);

/// The scenes' wall clock: 2026-11-06T12:30:00Z.
pub fn clock() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_793_968_200)
}

/// The project, an in-memory keychain, the fixed clock and `remotes` as `remotes.toml`.
pub fn with_file(s: &mut AppState, remotes: &str) {
    if let Err(e) = crate::services::prime(s, "local-servers-mixed.toml", PROJECT) {
        s.services.error = Some(e.to_string());
    }
    s.remotes.clock = Some(clock());
    s.env_tags.use_store(None);
    s.remotes.secrets = Some(Arc::new(CachedSecrets::new(Arc::new(
        wb_core::secrets::MemoryStore::new(),
    ))));
    let store = Arc::new(MemoryStore::with(FileKind::Remotes, remotes.as_bytes()));
    if let Some(e) = s.remotes.use_store(store) {
        s.services.error = Some(e);
    }
}

/// The fixture registry with health as probes left it: `ch-shard-a` up 3 d, `ch-shard-b`
/// unreachable for 3 minutes (TLS), `warehouse` not probed yet; `ch-shard-a` tagged prod.
pub fn populated(s: &mut AppState) {
    with_file(s, FIXTURE);
    let now = clock();
    let p = &mut s.remotes.probes;
    let up = HealthState::Ok {
        version: "24.12.3.47".into(),
        uptime: Duration::from_secs(273_000),
        at: now - Duration::from_secs(12),
    };
    p.set_health(SHARD_A, up, now - Duration::from_secs(12));
    let down = HealthState::Failing {
        class: ProbeFailure::Tls,
        message: "invalid peer certificate: UnknownIssuer".into(),
        consecutive: 4,
        last_seen: Some(now - Duration::from_secs(185)),
        version: Some("24.12.3.47".into()),
    };
    p.set_health(SHARD_B, down, now - Duration::from_secs(20));
    s.env_tags
        .tags
        .set(&TargetId::Remote { id: SHARD_A }, EnvTag::Prod);
}

pub fn empty(s: &mut AppState) {
    with_file(s, "version = 1\n");
}

pub fn two_groups(s: &mut AppState) {
    populated(s);
    super::sidebar::select(s, SHARD_B);
}

/// `warehouse` answered with exception 516.
pub fn auth_failed(s: &mut AppState) {
    populated(s);
    let now = clock();
    let h = HealthState::Failing {
        class: ProbeFailure::Auth,
        message: "analyst: Authentication failed: password is incorrect, or there is no user \
                  with such name."
            .into(),
        consecutive: 1,
        last_seen: None,
        version: None,
    };
    s.remotes
        .probes
        .set_health(WAREHOUSE, h, now - Duration::from_secs(8));
    super::sidebar::select(s, WAREHOUSE);
}

/// The Register dialog, partly filled, over the populated sidebar.
pub fn dialog_new(s: &mut AppState) {
    populated(s);
    dialog::open_new(s, Some("k8s-onprem"));
    fill(s);
}

fn fill(s: &mut AppState) {
    if let Some(f) = s.remotes.dialog.as_mut() {
        f.name.replace_text("ch-shard-c");
        f.host.replace_text("ch-c.db.example.invalid");
        f.ca.replace_text("/fixture/certs/onprem-ca.pem");
    }
}

pub fn testing(s: &mut AppState) {
    dialog_new(s);
    if let Some(f) = s.remotes.dialog.as_mut() {
        f.test = TestState::Running;
    }
}

pub fn test_ok(s: &mut AppState) {
    dialog_new(s);
    if let Some(f) = s.remotes.dialog.as_mut() {
        f.test = TestState::Done {
            ok: true,
            line: "Connected · ClickHouse 24.12.3.47 · up 3 d 3 h · 18 ms".into(),
        };
    }
}

pub fn test_tls_error(s: &mut AppState) {
    dialog_new(s);
    if let Some(f) = s.remotes.dialog.as_mut() {
        f.ca.replace_text("");
        f.test = TestState::Done {
            ok: false,
            line: "TLS handshake failed: invalid peer certificate: UnknownIssuer. Is the CA \
                   certificate right?"
                .into(),
        };
    }
}
