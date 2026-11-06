#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use uuid::Uuid;
use wb_chctl::{CommandRecord, CommandSink, CommandTracker, Invocation, Outcome, Secret};

use super::*;
use crate::persist::{DiskStore, MemoryStore, Paths, RawStore};

const SENTINEL: &str = "wb-sentinel-secret";

/// 2026-11-06T12:04:00Z.
fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_793_966_640 + secs)
}

fn rec(id: u64, args: &[&str]) -> CommandRecord {
    let inv = Invocation::new(args.iter().copied());
    CommandRecord::for_invocation(id, Uuid::from_u128(u128::from(id)), &inv, "app:workbench")
}

fn finished(id: u64, args: &[&str], outcome: Outcome, ms: u64) -> CommandRecord {
    CommandRecord {
        outcome,
        duration_ms: Some(ms),
        started_at: at(id),
        ..rec(id, args)
    }
}

#[test]
fn queued_running_ok_updates_one_entry() {
    let log = CommandLog::new(None, CAPACITY);
    let mut r = rec(7, &["local", "clickhouse", "list", "--json"]);
    let g0 = log.generation();
    log.record(&r);
    assert_eq!(log.records()[0].outcome, Outcome::Queued);
    r.outcome = Outcome::Running;
    log.record(&r);
    r.outcome = Outcome::Ok;
    r.duration_ms = Some(40);
    log.record(&r);
    let all = log.records();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].outcome, Outcome::Ok);
    assert_eq!(all[0].duration_ms, Some(40));
    assert!(log.generation() > g0);
    assert_eq!(log.get(all[0].id).map(|r| r.outcome), Some(Outcome::Ok));
}

#[test]
fn a_finished_id_seen_again_is_a_new_entry() {
    // Two fakes number from 1 with the same invocation ids; each run is its own entry.
    let log = CommandLog::new(None, CAPACITY);
    let a = finished(1, &["local", "list", "--json"], Outcome::Ok, 1);
    log.record(&a);
    log.record(&rec(1, &["local", "which", "--json"]));
    let all = log.records();
    assert_eq!(all.len(), 2);
    assert_ne!(all[0].id, all[1].id);
    assert_eq!(all[1].outcome, Outcome::Queued);
}

#[test]
fn the_ring_drops_the_oldest_past_capacity() {
    let log = CommandLog::new(None, 3);
    for i in 1..=5 {
        log.record(&finished(
            i,
            &["local", "list", &i.to_string()],
            Outcome::Ok,
            1,
        ));
    }
    let args: Vec<String> = log.records().iter().map(|r| r.args[2].clone()).collect();
    assert_eq!(args, ["3", "4", "5"]);
}

#[test]
fn snapshot_since_copies_nothing_when_nothing_changed() {
    let log = CommandLog::new(None, CAPACITY);
    let (g, all) = log.snapshot_since(u64::MAX).expect("first snapshot");
    assert!(all.is_empty());
    assert!(log.snapshot_since(g).is_none());
    log.record(&rec(1, &["local", "list"]));
    let (g2, all) = log.snapshot_since(g).expect("changed");
    assert!(g2 > g && all.len() == 1);
}

fn sample() -> Vec<CommandRecord> {
    vec![
        finished(
            1,
            &["local", "clickhouse", "list", "--json"],
            Outcome::Ok,
            40,
        ),
        CommandRecord {
            mutating: true,
            cwd: Some(PathBuf::from("/home/user/acme")),
            ..finished(
                2,
                &["local", "clickhouse", "start", "default", "--json"],
                Outcome::Ok,
                2_100,
            )
        },
        CommandRecord {
            mutating: true,
            label: Some("Start events".into()),
            ..finished(
                3,
                &[
                    "cloud", "service", "start", "4b1e", "--org-id", "o1", "--json",
                ],
                Outcome::Failed {
                    exit: 4,
                    code: Some("auth_required".into()),
                },
                310,
            )
        },
        CommandRecord {
            mutating: true,
            ..finished(
                4,
                &["local", "clickhouse", "stop", "dev", "--json"],
                Outcome::Cancelled,
                5,
            )
        },
        finished(
            5,
            &["cloud", "service", "get", "x", "--json"],
            Outcome::TimedOut,
            30_000,
        ),
        CommandRecord {
            outcome: Outcome::Running,
            duration_ms: None,
            ..rec(6, &["local", "list", "--remote", "--json"])
        },
    ]
}

#[test]
fn filter_by_text_and_by_kind() {
    let rs = sample();
    let ids = |v: Vec<&CommandRecord>| v.iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(ids(filter(&rs, "", LogFilter::All)), [1, 2, 3, 4, 5, 6]);
    assert_eq!(ids(filter(&rs, "", LogFilter::Mutating)), [2, 3, 4]);
    assert_eq!(ids(filter(&rs, "", LogFilter::Failed)), [3, 5]);
    // Case-insensitive over the command, the label and the error code.
    assert_eq!(ids(filter(&rs, "CLICKHOUSE START", LogFilter::All)), [2]);
    assert_eq!(ids(filter(&rs, "start events", LogFilter::All)), [3]);
    assert_eq!(ids(filter(&rs, "AUTH_req", LogFilter::Failed)), [3]);
    assert_eq!(ids(filter(&rs, "timeout", LogFilter::All)), [5]);
    assert_eq!(ids(filter(&rs, "  ", LogFilter::Mutating)), [2, 3, 4]);
    assert!(filter(&rs, "nothing like it", LogFilter::All).is_empty());
}

#[test]
fn shell_line_cds_into_the_cwd() {
    let rs = sample();
    assert_eq!(
        shell_line(&rs[0]),
        "clickhousectl local clickhouse list --json"
    );
    assert_eq!(
        shell_line(&rs[1]),
        "cd /home/user/acme && clickhousectl local clickhouse start default --json"
    );
    let spaced = CommandRecord {
        cwd: Some(PathBuf::from("/home/user/my project")),
        ..rec(9, &["local", "init", "--json"])
    };
    assert_eq!(
        shell_line(&spaced),
        "cd '/home/user/my project' && clickhousectl local init --json"
    );
}

#[test]
fn export_script_golden() {
    let rs = sample();
    let refs: Vec<&CommandRecord> = rs.iter().collect();
    let got = export_script(&refs, at(0));
    let want = "\
#!/usr/bin/env bash
# ClickHouse Workbench command log, 5 commands, exported 2026-11-06T12:04:00Z
# Secrets are shown as <redacted>; supply them (e.g. CLICKHOUSE_CLOUD_API_SECRET) before running.
set -euo pipefail
(clickhousectl local clickhouse list --json)   # ok, 0.04 s
(cd /home/user/acme && clickhousectl local clickhouse start default --json)   # ok, 2.10 s
# clickhousectl cloud service start 4b1e --org-id o1 --json   # failed: auth_required
# clickhousectl local clickhouse stop dev --json   # cancelled
# clickhousectl cloud service get x --json   # timed out, 30.0 s
";
    assert_eq!(got, want);
    bash_n(&got);
}

#[test]
fn quotes_survive_bash() {
    let r = finished(
        1,
        &[
            "cloud",
            "service",
            "create",
            "--name",
            "it's a 'test'",
            "--json",
        ],
        Outcome::Ok,
        10,
    );
    let r = CommandRecord {
        cwd: Some(PathBuf::from("/tmp/o'neil dir")),
        ..r
    };
    let line = shell_line(&r);
    assert!(line.contains(r"'it'\''s a '\''test'\'''"), "{line}");
    assert_eq!(shell_quote("plain-arg"), "plain-arg");
    assert_eq!(shell_quote(""), "''");
    assert_eq!(shell_quote("a b"), "'a b'");
    let script = export_script(&[&r], at(0));
    bash_n(&script);
    // The quoted argument comes back whole through a real shell.
    let echo = line.replace("clickhousectl", "printf '%s\\n'");
    let out = std::process::Command::new("bash")
        .arg("-c")
        .arg(format!(
            "cd / && {}",
            echo.split_once(" && ").map_or(echo.as_str(), |x| x.1)
        ))
        .output()
        .expect("bash");
    let printed = String::from_utf8_lossy(&out.stdout);
    assert!(printed.lines().any(|l| l == "it's a 'test'"), "{printed}");
}

/// `bash -n` accepts `script`.
fn bash_n(script: &str) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("log.sh");
    std::fs::write(&path, script).expect("write");
    let out = std::process::Command::new("bash")
        .arg("-n")
        .arg(&path)
        .output()
        .expect("bash");
    assert!(
        out.status.success(),
        "bash -n: {}\n{script}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Invocations with the sentinel in every slot a secret can take.
fn secret_invocations() -> Vec<Invocation> {
    vec![
        Invocation::new([
            "cloud",
            "auth",
            "login",
            "--api-key",
            SENTINEL,
            "--api-secret",
            SENTINEL,
        ])
        .json(),
        Invocation::new([
            "cloud",
            "auth",
            "login",
            &format!("--api-secret={SENTINEL}"),
        ]),
        Invocation::new(["local", "postgres", "start", "--password", SENTINEL]).mutating(),
        {
            let mut inv = Invocation::new(["remote", "add", "x", SENTINEL]);
            inv.secret_args = vec![3];
            inv
        },
        Invocation::new(["cloud", "service", "query", "x", "--queries-file", "-"])
            .stdin_secret(Secret::new(format!("SELECT '{SENTINEL}'")))
            .secret_env("CLICKHOUSE_PASSWORD", Secret::new(SENTINEL.into()))
            .env("PLAIN", SENTINEL),
        // Places only value redaction (WB-048) can reach.
        Invocation::new([
            "cloud",
            "service",
            "get",
            &format!("https://u:{SENTINEL}@h"),
        ])
        .label(format!("Label {SENTINEL}"))
        .target(format!("remote:{SENTINEL}"))
        .cwd(format!("/tmp/{SENTINEL}")),
        Invocation::new(["local", "dotenv", SENTINEL]),
    ]
}

#[test]
fn the_sentinel_secret_appears_nowhere() {
    Redactor::global().register(&Secret::new(SENTINEL.into()));
    let dir = tempfile::tempdir().expect("tempdir");
    let store: Arc<dyn RawStore> = Arc::new(DiskStore::open(Paths {
        root: dir.path().to_path_buf(),
    }));
    let log = CommandLog::new(Some(store.clone()), CAPACITY);
    let sink: Arc<dyn CommandSink> = log.clone();
    for (i, inv) in secret_invocations().iter().enumerate() {
        let id = i as u64 + 1;
        let r = CommandRecord::for_invocation(id, Uuid::new_v4(), inv, "app:workbench");
        let mut t = CommandTracker::queued(sink.clone(), r);
        t.running();
        let outcome = if i % 2 == 0 {
            Outcome::Ok
        } else {
            Outcome::Failed {
                exit: 1,
                code: Some(format!("bad_{SENTINEL}")),
            }
        };
        t.finish(outcome);
    }
    store.flush();
    let records = log.records();
    assert_eq!(records.len(), secret_invocations().len());
    let json = serde_json::to_string(&records).expect("json");
    assert!(!json.contains(SENTINEL), "records: {json}");
    let file = std::fs::read_to_string(dir.path().join("commands.jsonl")).expect("commands.jsonl");
    assert_eq!(file.lines().count(), records.len());
    assert!(!file.contains(SENTINEL), "commands.jsonl: {file}");
    let refs: Vec<&CommandRecord> = records.iter().collect();
    let script = export_script(&refs, at(0));
    assert!(!script.contains(SENTINEL), "script: {script}");
    for r in &records {
        assert!(!shell_line(r).contains(SENTINEL));
        assert!(!command_text(r).contains(SENTINEL));
    }
    assert!(script.contains("'<redacted>'"));
    for l in script.lines().filter(|l| l.starts_with('(')) {
        assert!(
            !l.contains(" <redacted>"),
            "a redacted word is always quoted: {l}"
        );
    }
    bash_n(&script);
}

#[test]
fn finished_records_are_mirrored_with_a_version() {
    let store = Arc::new(MemoryStore::default());
    let log = CommandLog::new(Some(store.clone()), CAPACITY);
    let mut r = rec(1, &["local", "list", "--json"]);
    log.record(&r);
    r.outcome = Outcome::Running;
    log.record(&r);
    assert!(
        store.read_lines(&JsonlFile::Commands, 10).is_empty(),
        "only finished records"
    );
    r.outcome = Outcome::Ok;
    log.record(&r);
    let lines = store.read_lines(&JsonlFile::Commands, 10);
    assert_eq!(lines.len(), 1);
    let v: serde_json::Value = serde_json::from_slice(&lines[0]).expect("json");
    assert_eq!(v["v"], 1);
    assert_eq!(v["outcome"]["kind"], "ok");
    assert_eq!(v["actor"], "app:workbench");
}

#[test]
fn restart_loads_the_previous_500_before_this_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = || Paths {
        root: dir.path().to_path_buf(),
    };
    {
        let store: Arc<dyn RawStore> = Arc::new(DiskStore::open(paths()));
        let log = CommandLog::new(Some(store.clone()), CAPACITY);
        for i in 1..=600 {
            log.record(&finished(
                i,
                &["local", "list", &i.to_string()],
                Outcome::Ok,
                1,
            ));
        }
        store.flush();
    }
    let store: Arc<dyn RawStore> = Arc::new(DiskStore::open(paths()));
    let log = CommandLog::new(None, CAPACITY);
    // A run that lands before the store is attached stays after the previous session.
    log.record(&finished(1, &["local", "which", "--json"], Outcome::Ok, 1));
    log.attach_store(store);
    log.load_previous(PREVIOUS);
    log.load_previous(PREVIOUS);
    assert_eq!(log.previous_len(), 500);
    let all = log.records();
    assert_eq!(all.len(), 501);
    assert_eq!(all[0].args[2], "101", "the newest 500, oldest first");
    assert_eq!(all[499].args[2], "600");
    assert_eq!(all[500].args[1], "which");
    let mut ids: Vec<u64> = all.iter().map(|r| r.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 501, "ids are unique across sessions");
    // A new run with a source id the previous session used is still a new entry.
    log.record(&rec(600, &["local", "list", "--json"]));
    assert_eq!(log.records().len(), 502);
    assert_eq!(log.previous_len(), 500);
}

#[test]
fn eviction_shrinks_the_previous_session() {
    let store = Arc::new(MemoryStore::default());
    {
        let log = CommandLog::new(Some(store.clone()), CAPACITY);
        for i in 1..=3 {
            log.record(&finished(i, &["local", "list"], Outcome::Ok, 1));
        }
    }
    let log = CommandLog::new(Some(store), 4);
    log.load_previous(PREVIOUS);
    assert_eq!(log.previous_len(), 3);
    for i in 1..=3 {
        log.record(&finished(i, &["local", "which"], Outcome::Ok, 1));
    }
    assert_eq!(log.len(), 4);
    assert_eq!(log.previous_len(), 1);
}

#[test]
fn durations_and_times() {
    assert_eq!(duration(40), "0.04 s");
    assert_eq!(duration(2_100), "2.10 s");
    assert_eq!(duration(12_345), "12.3 s");
    assert_eq!(duration(125_000), "2m 05s");
    assert_eq!(utc_iso(at(0)), "2026-11-06T12:04:00Z");
    assert_eq!(utc_hms(at(3_661)), "13:05:01");
    assert_eq!(utc_iso(UNIX_EPOCH), "1970-01-01T00:00:00Z");
    assert_eq!(
        utc_iso(UNIX_EPOCH + Duration::from_secs(951_782_400)),
        "2000-02-29T00:00:00Z"
    );
}
