#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keyring_core::mock;

use super::*;
use crate::env_tags::EnvTags;
use crate::model::EnvTag;
use crate::model::Status;
use crate::persist::{DiskStore, MemoryStore, Paths};
use crate::scheduler::Visibility;
use crate::secrets::{KeyringStore, SERVICE};

fn fixture(name: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/remotes")
        .join(name);
    std::fs::read_to_string(p).unwrap()
}

fn disk() -> (tempfile::TempDir, DiskStore) {
    let d = tempfile::tempdir().unwrap();
    let store = DiskStore::open(Paths {
        root: d.path().join("wb"),
    });
    (d, store)
}

fn file(d: &tempfile::TempDir) -> PathBuf {
    d.path().join("wb").join("remotes.toml")
}

/// WB-048's keychain store on `keyring_core`'s mock backend: never the real keychain.
fn keychain() -> KeyringStore {
    let backend: Arc<mock::Store> = mock::Store::new().unwrap();
    KeyringStore::with_backend(SERVICE, backend)
}

fn t0() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

#[test]
fn the_fixture_round_trips_and_keeps_unknown_keys() {
    let reg = RemoteRegistry::from_toml(&fixture("remotes.toml")).unwrap();
    assert_eq!(reg.len(), 3);
    assert_eq!(reg.groups(), ["dc-east", "k8s-onprem"]);
    let a = &reg.in_group("k8s-onprem")[0];
    assert_eq!(a.name, "ch-shard-a");
    assert_eq!(
        (a.http_port, a.native_port, a.tls),
        (8443, Some(9440), true)
    );
    assert_eq!(
        a.ca_path.as_deref(),
        Some(Path::new("/fixture/certs/onprem-ca.pem"))
    );
    assert_eq!(a.secret_ref.as_deref(), Some(a.password_account().as_str()));
    assert_eq!(
        a.extra().get("owner").and_then(Value::as_str),
        Some("platform-team")
    );
    assert_eq!(
        reg.extra().get("note").and_then(Value::as_str),
        Some("kept by Workbench")
    );

    let again = RemoteRegistry::from_toml(&reg.to_toml()).unwrap();
    assert_eq!(
        again.iter().collect::<Vec<_>>(),
        reg.iter().collect::<Vec<_>>()
    );
    assert_eq!(again.extra(), reg.extra());
    assert!(reg.to_toml().starts_with("version = 1\n"));
}

#[test]
fn saving_writes_mode_0600_atomically_and_reads_back() {
    let (d, store) = disk();
    let mut reg = RemoteRegistry::from_toml(&fixture("remotes.toml")).unwrap();
    reg.save(&store).unwrap();
    store.flush();
    let path = file(&d);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    // No temp file is left beside it.
    let names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["remotes.toml"]);
    let mut back = RemoteRegistry::new();
    assert!(back.load(&store).unwrap());
    assert_eq!(
        back.iter().collect::<Vec<_>>(),
        reg.iter().collect::<Vec<_>>()
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("owner = \"platform-team\""));
    assert!(text.contains("note = \"kept by Workbench\""));
    // Reading it again with no edit changes nothing.
    assert!(!back.reload_if_changed(&store).unwrap());
}

#[test]
fn a_malformed_file_leaves_the_registry_and_is_never_overwritten() {
    let (d, store) = disk();
    let mut reg = RemoteRegistry::from_toml(&fixture("remotes.toml")).unwrap();
    reg.save(&store).unwrap();
    store.flush();
    let before: Vec<RemoteTarget> = reg.iter().cloned().collect();

    // A hand edit breaks it.
    let bad = fixture("remotes-bad.toml");
    std::fs::write(file(&d), &bad).unwrap();
    let err = reg.reload_if_changed(&store).unwrap_err();
    assert_eq!(err.line, Some(6), "{err}");
    assert!(err.col.is_some());
    assert!(err.to_string().contains("line 6"), "{err}");
    assert_eq!(reg.iter().cloned().collect::<Vec<_>>(), before);
    assert_eq!(reg.error(), Some(&err));

    // Saves are refused, and the bad file stays byte for byte.
    assert!(matches!(reg.save(&store), Err(SaveError::Blocked(_))));
    let r = RemoteTarget::new("new", "", "n.example.invalid", 8443, true, "");
    let mem = MemoryStore::default();
    let secrets = crate::secrets::MemoryStore::new();
    let blocked = save_remote(&mut reg, &mem, &secrets, r, PasswordChange::Keep);
    assert!(matches!(blocked, Err(SaveError::Blocked(_))));
    store.flush();
    assert_eq!(std::fs::read_to_string(file(&d)).unwrap(), bad);

    // Fixed by hand: it loads again and saves are allowed.
    std::fs::write(file(&d), fixture("remotes.toml")).unwrap();
    reg.reload_if_changed(&store).unwrap();
    assert!(reg.error().is_none());
    assert!(reg.save(&store).is_ok());
}

#[test]
fn bad_entries_are_parse_errors_too() {
    let e = RemoteRegistry::from_toml("version = 1\n[[remote]]\nname = \"x\"\n").unwrap_err();
    assert!(e.message.contains("missing `id`"), "{e}");
    let text = "[[remote]]\nid = \"8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a10\"\nname = \"x\"\nhost = \"h\"\nhttp_port = 70000\n";
    let e = RemoteRegistry::from_toml(text).unwrap_err();
    assert!(e.message.contains("http_port"), "{e}");
    // A missing file is an empty registry.
    let mut reg = RemoteRegistry::new();
    assert!(!reg.load(&MemoryStore::default()).unwrap());
    assert!(reg.is_empty());
}

#[test]
fn defaults_fill_blank_group_user_and_port() {
    let text = "[[remote]]\nid = \"8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a10\"\nname = \"x\"\nhost = \"h.example.invalid\"\n";
    let reg = RemoteRegistry::from_toml(text).unwrap();
    let r = reg
        .by_id(Uuid::parse_str("8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a10").unwrap())
        .unwrap();
    assert_eq!(
        (r.group.as_str(), r.user.as_str()),
        (DEFAULT_GROUP, DEFAULT_USER)
    );
    assert_eq!((r.tls, r.http_port), (true, 8443));
    let n = RemoteTarget::new(" a ", " ", "h", 8123, false, "");
    assert_eq!(
        (n.name.as_str(), n.group.as_str(), n.user.as_str()),
        ("a", "remote", "default")
    );
    assert!(
        n.added_at.ends_with('Z') && n.added_at.len() == 20,
        "{}",
        n.added_at
    );
    assert_eq!(default_port(false), 8123);
}

#[test]
fn names_are_unique_within_a_group() {
    let mut reg = RemoteRegistry::new();
    let a = RemoteTarget::new("a", "g1", "h", 8443, true, "");
    reg.add(a.clone()).unwrap();
    assert_eq!(
        reg.add(RemoteTarget::new("a", "g1", "h2", 8443, true, "")),
        Err(Invalid::Duplicate)
    );
    reg.add(RemoteTarget::new("a", "g2", "h2", 8443, true, ""))
        .unwrap();
    assert_eq!(
        reg.add(RemoteTarget::new("", "g1", "h", 1, true, "")),
        Err(Invalid::NameRequired)
    );
    assert_eq!(
        reg.add(RemoteTarget::new("b", "g1", " ", 1, true, "")),
        Err(Invalid::HostRequired)
    );
    // Updating keeps its own name, and unknown keys survive an update.
    let mut edited = a.clone();
    edited.host = "h3".into();
    reg.update(edited).unwrap();
    assert_eq!(reg.by_id(a.id).unwrap().host, "h3");
    assert_eq!(reg.in_group("g1").len(), 1);
    assert!(reg.remove(a.id).is_some());
    assert_eq!(reg.update(a), Err(Invalid::NotFound));
}

#[test]
fn parse_endpoint_splits_host_tls_and_port() {
    let p = |host: &str, tls, port| ParsedEndpoint {
        host: host.into(),
        tls,
        port,
    };
    assert_eq!(parse_endpoint("h"), p("h", None, None));
    assert_eq!(parse_endpoint("h:8123"), p("h", None, Some(8123)));
    assert_eq!(parse_endpoint("https://h"), p("h", Some(true), None));
    assert_eq!(
        parse_endpoint("https://h:8443/"),
        p("h", Some(true), Some(8443))
    );
    assert_eq!(
        parse_endpoint("http://[::1]:8123"),
        p("::1", Some(false), Some(8123))
    );
    assert_eq!(
        parse_endpoint("  HTTPS://ch-a.example.invalid:8443/play?x=1 "),
        p("ch-a.example.invalid", Some(true), Some(8443))
    );
    assert_eq!(parse_endpoint("::1"), p("::1", None, None));
    assert_eq!(
        parse_endpoint("https://user@h:8443"),
        p("h", Some(true), Some(8443))
    );
    assert_eq!(parse_endpoint("h:notaport"), p("h", None, None));
    assert_eq!(url_host("::1"), "[::1]");
    assert_eq!(url_host("h"), "h");
}

fn ok(v: &str, secs: u64) -> Result<(String, Duration), (ProbeFailure, String)> {
    Ok((v.into(), Duration::from_secs(secs)))
}

fn fail(c: ProbeFailure) -> Result<(String, Duration), (ProbeFailure, String)> {
    Err((c, "boom".into()))
}

#[test]
fn status_for_follows_the_table() {
    let now = t0();
    let unknown = HealthState::Unknown;
    assert_eq!(status_for(&unknown), Status::Unknown);
    assert_eq!(row_detail(&unknown, now), "");

    let up = unknown.after(ok("24.12.3.47", 273_000), now);
    assert_eq!(status_for(&up), Status::Running);
    assert_eq!(row_detail(&up, now), "24.12");

    // One failure after a success: still running, retrying, version kept.
    let once = up.after(fail(ProbeFailure::Connect), now + Duration::from_secs(30));
    assert_eq!(status_for(&once), Status::Running);
    assert!(once.retrying());
    assert_eq!(row_detail(&once, now), "24.12");

    // Two in a row: unreachable, with the age since the last good probe.
    let twice = once.after(fail(ProbeFailure::Timeout), now + Duration::from_secs(60));
    assert_eq!(status_for(&twice), Status::Unreachable);
    assert!(!twice.retrying());
    assert_eq!(
        row_detail(&twice, now + Duration::from_secs(180)),
        "unreachable · 3m"
    );

    // Never reached.
    let never = HealthState::Unknown.after(fail(ProbeFailure::Tls), now);
    assert_eq!(status_for(&never), Status::Unreachable);
    assert_eq!(row_detail(&never, now), "never reached");

    // Authentication failed, even right after a success.
    let auth = up.after(fail(ProbeFailure::Auth), now);
    assert_eq!(status_for(&auth), Status::Failed);
    assert!(!auth.retrying());
    assert_eq!(row_detail(&auth, now), "auth failed");

    // A success resets everything.
    let back = twice.after(ok("24.12.3.47", 10), now);
    assert_eq!(status_for(&back), Status::Running);
}

#[test]
fn next_probe_delay_backs_off_to_the_cap() {
    let now = t0();
    assert_eq!(next_probe_delay(&HealthState::Unknown), PROBE_INTERVAL);
    let mut h = HealthState::Unknown.after(ok("24.12", 1), now);
    assert_eq!(next_probe_delay(&h), Duration::from_secs(30));
    let mut seen = Vec::new();
    for _ in 0..7 {
        h = h.after(fail(ProbeFailure::Connect), now);
        seen.push(next_probe_delay(&h).as_secs());
    }
    assert_eq!(seen, [30, 60, 120, 240, 300, 300, 300]);
    h = h.after(ok("24.12", 1), now);
    assert_eq!(next_probe_delay(&h).as_secs(), 30, "reset on success");
}

#[test]
fn the_scheduler_pauses_while_hidden_and_runs_at_most_four() {
    let mut s = ProbeScheduler::new();
    for n in 1..=6 {
        s.watch(id(n));
    }
    let now = t0();
    // Hidden: nothing is due, and there is nothing to wake for.
    s.set_visibility(Visibility::Hidden);
    assert!(s.due(now).is_empty());
    assert_eq!(s.next_wake(now), None);

    // Visible again: everything is due, four at once.
    s.set_visibility(Visibility::Visible);
    let first = s.due(now);
    assert_eq!(first, [id(1), id(2), id(3), id(4)]);
    assert_eq!(s.in_flight(), 4);
    assert!(s.due(now).is_empty(), "no free slot");
    assert_eq!(s.next_wake(now), None, "a landing probe wakes the app");

    // One lands: one more starts.
    assert!(s.completed(id(1), ok("24.12.3.47", 5), now));
    assert_eq!(s.due(now), [id(5)]);
    for n in [2, 3, 4, 5] {
        s.completed(id(n), ok("24.12.3.47", 5), now);
    }
    assert_eq!(s.due(now), [id(6)]);
    s.completed(id(6), fail(ProbeFailure::Connect), now);

    // Healthy remotes wait 30 s; the failing one too (first failure).
    assert_eq!(s.next_wake(now), Some(Duration::from_secs(30)));
    assert!(s.due(now + Duration::from_secs(29)).is_empty());
    let later = now + Duration::from_secs(30);
    assert_eq!(s.due(later).len(), 4);

    // Hidden while probes are in flight: they land, nothing new starts.
    s.set_visibility(Visibility::Hidden);
    let much_later = later + Duration::from_secs(600);
    assert!(s.due(much_later).is_empty());
    for n in 1..=4 {
        s.completed(id(n), ok("24.12.3.47", 5), much_later);
    }
    assert!(s.due(much_later).is_empty());
}

#[test]
fn backoff_focus_and_retry() {
    let mut s = ProbeScheduler::new();
    s.watch(id(1));
    let mut now = t0();
    for want in [30, 60, 120, 240, 300, 300] {
        assert_eq!(s.due(now), [id(1)]);
        s.completed(id(1), fail(ProbeFailure::Timeout), now);
        assert_eq!(s.next_wake(now), Some(Duration::from_secs(want)));
        now += Duration::from_secs(want);
    }
    assert_eq!(status_for(s.health(id(1))), Status::Unreachable);
    // Retry probes now, whatever the backoff.
    s.retry(id(1));
    assert_eq!(s.next_wake(now), Some(Duration::ZERO));
    assert_eq!(s.due(now), [id(1)]);
    s.completed(id(1), ok("24.12.3.47", 1), now);
    assert_eq!(s.next_wake(now), Some(Duration::from_secs(30)));
    // Window focus probes everything.
    s.focused();
    assert_eq!(s.due(now), [id(1)]);
    // An unwatched remote's late answer is dropped.
    s.unwatch(id(1));
    assert!(!s.completed(id(1), ok("x", 1), now));
    assert_eq!(s.health(id(1)), &HealthState::Unknown);
}

#[test]
fn saving_puts_the_password_only_in_the_keychain() {
    let (d, store) = disk();
    let secrets = keychain();
    let mut reg = RemoteRegistry::new();
    let r = RemoteTarget::new(
        "ch-shard-a",
        "k8s-onprem",
        "ch-a.example.invalid",
        8443,
        true,
        "default",
    );
    let rid = r.target_id();
    let sentinel = "wb-remote-sentinel-pass";
    save_remote(
        &mut reg,
        &store,
        &secrets,
        r.clone(),
        PasswordChange::Set(Secret::from(sentinel)),
    )
    .unwrap();
    store.flush();
    let text = std::fs::read_to_string(file(&d)).unwrap();
    assert!(!text.contains(sentinel), "{text}");
    assert!(text.contains(&format!("secret_ref = \"password/{}\"", rid.key())));
    assert_eq!(
        secrets
            .get(&rid, SecretKind::Password)
            .unwrap()
            .unwrap()
            .expose(),
        sentinel
    );
    // The user stays in the file, never in the keychain account name.
    assert!(text.contains("user = \"default\""));

    // Edit with a blank password keeps the saved one.
    let mut edited = reg.by_id(r.id).unwrap().clone();
    edited.http_port = 9443;
    save_remote(
        &mut reg,
        &store,
        &secrets,
        edited.clone(),
        PasswordChange::Keep,
    )
    .unwrap();
    assert!(reg.by_id(r.id).unwrap().secret_ref.is_some());
    assert!(secrets.get(&rid, SecretKind::Password).unwrap().is_some());

    // "No password" clears it.
    save_remote(&mut reg, &store, &secrets, edited, PasswordChange::Clear).unwrap();
    store.flush();
    assert!(reg.by_id(r.id).unwrap().secret_ref.is_none());
    assert_eq!(secrets.get(&rid, SecretKind::Password).unwrap(), None);
    assert!(
        !std::fs::read_to_string(file(&d))
            .unwrap()
            .contains("secret_ref")
    );
}

#[test]
fn deleting_removes_the_entry_the_keychain_entry_and_the_tag() {
    let (d, store) = disk();
    let secrets = keychain();
    let mut reg = RemoteRegistry::new();
    let a = RemoteTarget::new("a", "g", "a.example.invalid", 8443, true, "");
    let b = RemoteTarget::new("b", "g", "b.example.invalid", 8443, true, "");
    for r in [&a, &b] {
        save_remote(
            &mut reg,
            &store,
            &secrets,
            r.clone(),
            PasswordChange::Set(Secret::from("pw-1")),
        )
        .unwrap();
    }
    let mut tags = EnvTags::new();
    tags.set(&a.target_id(), EnvTag::Prod);
    tags.set(&b.target_id(), EnvTag::Dev);

    let gone = delete_remote(&mut reg, &store, &secrets, &mut tags, a.id).unwrap();
    assert_eq!(gone.id, a.id);
    store.flush();
    let text = std::fs::read_to_string(file(&d)).unwrap();
    assert!(!text.contains(&a.id.to_string()) && text.contains(&b.id.to_string()));
    for kind in SecretKind::ALL {
        assert_eq!(secrets.get(&a.target_id(), kind).unwrap(), None);
    }
    assert!(
        secrets
            .get(&b.target_id(), SecretKind::Password)
            .unwrap()
            .is_some()
    );
    assert_eq!(tags.get(&a.target_id()), None);
    assert_eq!(tags.get(&b.target_id()), Some(&EnvTag::Dev));
    assert!(matches!(
        delete_remote(&mut reg, &store, &secrets, &mut tags, a.id),
        Err(SaveError::Invalid(Invalid::NotFound))
    ));
}

#[test]
fn to_target_carries_endpoint_status_and_group() {
    let mut r = RemoteTarget::new("v6", "lab", "::1", 8123, false, "reader");
    r.id = id(9);
    let t = r.to_target(&HealthState::Unknown, 1.0);
    assert_eq!(t.id, TargetId::Remote { id: id(9) });
    assert_eq!(
        t.location,
        Location::Remote {
            group: "lab".into()
        }
    );
    assert_eq!(t.status, Status::Unknown);
    let e = &t.endpoints[0];
    assert_eq!(
        (e.protocol, e.host.as_str(), e.port, e.tls),
        (Protocol::Http, "[::1]", 8123, false)
    );
    assert_eq!(e.username.as_deref(), Some("reader"));
    let up = HealthState::Unknown.after(ok("24.12.3.47", 1), t0());
    let t = r.to_target(&up, 2.0);
    assert_eq!(
        (t.status, t.version.as_deref()),
        (Status::Running, Some("24.12.3.47"))
    );
    assert_eq!(r.authority(), "[::1]:8123");
}

#[test]
fn texts() {
    assert_eq!(uptime_text(Duration::from_secs(273_000)), "3 d 3 h");
    assert_eq!(
        uptime_text(Duration::from_secs(4 * 3600 + 720)),
        "4 h 12 min"
    );
    assert_eq!(uptime_text(Duration::from_secs(720)), "12 min");
    assert_eq!(uptime_text(Duration::from_secs(40)), "40 s");
    assert_eq!(age_text(Duration::from_secs(185)), "3m");
    assert_eq!(age_text(Duration::from_secs(7200)), "2h");
    assert_eq!(short_version("24.12.3.47"), "24.12");
    assert_eq!(ProbeFailure::Auth.label(), "authentication failed");
}
