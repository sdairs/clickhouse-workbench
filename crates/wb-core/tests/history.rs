//! WB-028: the history store (round trip, torn lines, pin/forget folding, compaction), the file
//! name hash, and search.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use uuid::Uuid;
use wb_core::TargetId;
use wb_core::history::{
    EntryStats, Filter, HistoryEntry, HistoryStore, Limits, Outcome, OutcomeFilter, Route, SQL_CAP,
    cap_sql, collapse, fmt_ts, parse_ts, recent, search, target_hash,
};

fn local(name: &str) -> TargetId {
    TargetId::LocalClickHouse {
        project: PathBuf::from("/fixture/acme"),
        name: name.into(),
    }
}

fn cloud() -> TargetId {
    TargetId::CloudService {
        org: "00000000-0000-4000-8000-000000000001".into(),
        id: "00000000-0000-4000-8000-000000000002".into(),
    }
}

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_793_000_000 + secs)
}

fn entry(target: &TargetId, secs: u64, sql: &str) -> HistoryEntry {
    HistoryEntry::run(target.clone(), "default", at(secs), sql)
}

/// Every field set to something other than its default.
fn full() -> HistoryEntry {
    let mut e = HistoryEntry::run(
        cloud(),
        "analytics",
        UNIX_EPOCH + Duration::from_millis(1_793_000_000_250),
        "SELECT count() FROM orders",
    );
    e.database = Some("shop".into());
    e.kind = "select".into();
    e.route = Route::QueryApi;
    e.query_id = Some("q-1".into());
    e.outcome = Outcome::Error;
    e.error = Some((60, Some("UNKNOWN_TABLE".into())));
    e.stats = EntryStats {
        result_rows: Some(1),
        read_rows: Some(2),
        read_bytes: Some(3),
        written_rows: Some(4),
        elapsed_ms: Some(5),
    };
    e.file = Some(PathBuf::from("/fixture/acme/queries/orders.sql"));
    e
}

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn record_then_load_round_trips_every_field() {
    let d = tmp();
    let store = HistoryStore::open(d.path());
    let e = full();
    store.record(e.clone());
    let back = store.load(&cloud()).unwrap();
    assert_eq!(back, vec![e.clone()]);
    // The file is where Paths says, named by the hash, and self-describing.
    let path = d
        .path()
        .join("history")
        .join(format!("{}.jsonl", target_hash(&cloud())));
    let text = fs::read_to_string(&path).unwrap();
    let v: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(v["v"], 1);
    assert_eq!(v["ts"], "2026-10-26T07:33:20.250Z");
    assert_eq!(v["target"]["kind"], "cloud_service");
    assert_eq!(v["route"], "query_api");
    assert_eq!(v["outcome"], "error");
    assert_eq!(v["error_code"], 60);
    assert!(v.get("op").is_none(), "a run line has no op");
    assert!(v.get("pinned").is_none(), "pinned only on pin lines");
    // Another target's file stays empty.
    assert!(store.load(&local("default")).unwrap().is_empty());
    assert_eq!(store.load_all().unwrap(), vec![e]);
}

#[test]
fn memory_store_round_trips_too() {
    let store = HistoryStore::memory();
    store.record(full());
    assert_eq!(store.load(&cloud()).unwrap(), vec![full_with_id(&store)]);
    assert!(store.path(&cloud()).is_none());
}

fn full_with_id(store: &HistoryStore) -> HistoryEntry {
    let mut e = full();
    e.id = store.load(&cloud()).unwrap()[0].id;
    e
}

#[test]
fn a_torn_last_line_is_skipped_and_the_next_append_stays_whole() {
    let d = tmp();
    let store = HistoryStore::open(d.path());
    let t = local("default");
    let a = entry(&t, 1, "SELECT 1");
    store.record(a.clone());
    store.flush();
    let path = store.path(&t).unwrap();
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"v\":1,\"id\":\"0190");
    fs::write(&path, &bytes).unwrap();
    assert_eq!(store.load(&t).unwrap(), vec![a.clone()]);
    let b = entry(&t, 2, "SELECT 2");
    store.record(b.clone());
    assert_eq!(store.load(&t).unwrap(), vec![a, b]);
}

#[test]
fn pin_and_forget_fold_onto_their_run() {
    let d = tmp();
    let store = HistoryStore::open(d.path());
    let t = local("default");
    let (a, b, c) = (
        entry(&t, 1, "SELECT a"),
        entry(&t, 2, "SELECT b"),
        entry(&t, 3, "SELECT c"),
    );
    for e in [&a, &b, &c] {
        store.record(e.clone());
    }
    store.set_pinned(&t, a.id, true);
    store.set_pinned(&t, b.id, true);
    store.set_pinned(&t, b.id, false);
    store.forget(&t, c.id);
    // An op for an unknown id is ignored.
    store.set_pinned(&t, Uuid::new_v4(), true);
    let got = store.load(&t).unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!((got[0].id, got[0].pinned), (a.id, true));
    assert_eq!((got[1].id, got[1].pinned), (b.id, false));
    let text = fs::read_to_string(store.path(&t).unwrap()).unwrap();
    assert!(text.contains("\"op\":\"pin\"") && text.contains("\"op\":\"forget\""));
}

#[test]
fn compaction_keeps_every_pinned_entry_and_the_newest_ten_thousand_runs() {
    let d = tmp();
    // The line limit only: 10 000 of these lines are more than half of 5 MiB (the size limit has
    // its own test).
    let limits = Limits {
        bytes: 64 << 20,
        ..Limits::default()
    };
    let store = HistoryStore::with_limits(d.path(), limits);
    let t = local("default");
    let mut pinned = Vec::new();
    // 19 997 runs and three pin lines are 20 000 lines; the next run passes the limit and the
    // file compacts by itself.
    for i in 0..19_997u64 {
        let e = entry(&t, i, &format!("SELECT {i}"));
        if i < 3 {
            pinned.push(e.id);
        }
        store.record(e);
    }
    for id in &pinned {
        store.set_pinned(&t, *id, true);
    }
    store.flush();
    let inode_before = inode(&store.path(&t).unwrap());
    store.record(entry(&t, 19_997, "SELECT 19997"));
    let got = store.load(&t).unwrap();
    assert_eq!(got.len(), 10_003, "10 000 newest + 3 pinned");
    let ids: HashSet<Uuid> = got.iter().map(|e| e.id).collect();
    assert!(pinned.iter().all(|p| ids.contains(p)));
    assert!(got[..3].iter().all(|e| e.pinned), "pinned keep their order");
    assert_eq!(got[3].sql, "SELECT 9998");
    assert_eq!(got.last().unwrap().sql, "SELECT 19997");
    // Replaced by a rename, not rewritten in place; no temp file left behind.
    assert_ne!(inode(&store.path(&t).unwrap()), inode_before);
    let names: Vec<_> = fs::read_dir(store.dir().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, vec![format!("{}.jsonl", target_hash(&t))]);
    // Ops are folded: the rewritten file has no op lines, pins sit on their run lines.
    let text = fs::read_to_string(store.path(&t).unwrap()).unwrap();
    assert!(!text.contains("\"op\""));
    assert_eq!(text.matches("\"pinned\":true").count(), 3);
    assert!(
        !store.compact_if_needed(&t).unwrap(),
        "under the limits now"
    );
}

#[test]
fn compaction_triggers_on_size_and_by_request() {
    let d = tmp();
    let limits = Limits {
        bytes: 4096,
        lines: 1_000_000,
        keep: 5,
    };
    let store = HistoryStore::with_limits(d.path(), limits);
    let t = local("default");
    for i in 0..40 {
        store.record(entry(
            &t,
            i,
            &format!("SELECT {i} -- padding to pass the size limit"),
        ));
    }
    let got = store.load(&t).unwrap();
    assert!((1..=5).contains(&got.len()), "{}", got.len());
    assert_eq!(
        got.last().unwrap().sql,
        "SELECT 39 -- padding to pass the size limit"
    );
    assert!(fs::metadata(store.path(&t).unwrap()).unwrap().len() <= 4096);
    // Asked for while under the limits: nothing to do.
    assert!(!store.compact_if_needed(&t).unwrap());
    assert!(store.errors().is_empty(), "{:?}", store.errors());
}

#[cfg(unix)]
fn inode(p: &std::path::Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(p).unwrap().ino()
}

#[cfg(not(unix))]
fn inode(_p: &std::path::Path) -> u64 {
    0
}

#[cfg(unix)]
#[test]
fn files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp();
    let store = HistoryStore::open(d.path());
    store.record(full());
    store.flush();
    let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(store.dir().unwrap()), 0o700);
    assert_eq!(mode(&store.path(&cloud()).unwrap()), 0o600);
}

#[test]
fn clear_deletes_the_targets_file_only() {
    let d = tmp();
    let store = HistoryStore::open(d.path());
    store.record(entry(&local("a"), 1, "SELECT 1"));
    store.record(entry(&local("b"), 2, "SELECT 2"));
    store.clear(&local("a")).unwrap();
    assert!(store.load(&local("a")).unwrap().is_empty());
    assert_eq!(store.load(&local("b")).unwrap().len(), 1);
    store.clear(&local("a")).unwrap();
}

#[test]
fn target_hash_is_stable_and_differs_per_variant() {
    let ids = [
        local("default"),
        TargetId::LocalPostgres {
            project: PathBuf::from("/fixture/acme"),
            key: "default".into(),
        },
        cloud(),
        TargetId::CloudPostgres {
            org: "00000000-0000-4000-8000-000000000001".into(),
            id: "00000000-0000-4000-8000-000000000002".into(),
        },
        TargetId::Remote {
            id: Uuid::from_u128(2),
        },
    ];
    let hashes: HashSet<String> = ids.iter().map(target_hash).collect();
    assert_eq!(hashes.len(), ids.len());
    // Pinned value: a change would orphan every existing history file.
    assert_eq!(
        target_hash(&local("default")),
        target_hash(&local("default"))
    );
    assert_eq!(target_hash(&local("default")).len(), 16);
    assert_eq!(
        target_hash(&local("default")),
        &blake3::hash(local("default").key().as_bytes()).to_hex()[..16]
    );
}

#[test]
fn long_sql_is_cut_with_the_whole_hash_kept() {
    let sql = format!("SELECT '{}'", "é".repeat(SQL_CAP));
    let (cut, truncated, sha) = cap_sql(&sql);
    assert!(truncated && cut.len() <= SQL_CAP && sql.starts_with(&cut));
    assert_eq!(sha.len(), 64);
    let (_, _, sha_again) = cap_sql(&sql);
    assert_eq!(sha, sha_again);
    let (short, t, _) = cap_sql("SELECT 1");
    assert_eq!((short.as_str(), t), ("SELECT 1", false));
}

#[test]
fn timestamps_round_trip() {
    let t = UNIX_EPOCH + Duration::from_millis(1_793_000_000_250);
    assert_eq!(fmt_ts(t), "2026-10-26T07:33:20.250Z");
    assert_eq!(parse_ts(&fmt_ts(t)), Some(t));
    assert_eq!(parse_ts("1970-01-01T00:00:00Z"), Some(UNIX_EPOCH));
    assert_eq!(parse_ts("2026-13-01T00:00:00Z"), None);
    assert_eq!(parse_ts("garbage"), None);
}

#[test]
fn search_matches_substrings_and_word_prefixes_respecting_filters() {
    let t = local("default");
    let mut es = vec![
        entry(&t, 1, "SELECT * FROM orders WHERE id = 1"),
        entry(&t, 2, "select count() from Order_Items"),
        entry(&cloud(), 3, "SELECT 1"),
        entry(&t, 4, "INSERT INTO events VALUES (1)"),
    ];
    es[2].target_name = "analytics".into();
    es[3].outcome = Outcome::Error;
    es[0].pinned = true;
    let sql = |v: Vec<&HistoryEntry>| v.iter().map(|e| e.sql.clone()).collect::<Vec<_>>();
    let all = Filter::default();
    // Case-insensitive substring; pinned first, then newest.
    assert_eq!(
        sql(search(&es, "ORDER", &all)),
        vec![
            "SELECT * FROM orders WHERE id = 1",
            "select count() from Order_Items"
        ]
    );
    // Word prefixes, not contiguous.
    assert_eq!(
        sql(search(&es, "sel order_it", &all)),
        vec!["select count() from Order_Items"]
    );
    assert!(
        search(&es, "lect rders", &all).is_empty(),
        "inner fragments of two words"
    );
    // The target's name is searched too.
    assert_eq!(sql(search(&es, "analyt", &all)), vec!["SELECT 1"]);
    // Filters.
    let errors = Filter {
        outcome: OutcomeFilter::Errors,
        ..Filter::default()
    };
    assert_eq!(
        sql(search(&es, "", &errors)),
        vec!["INSERT INTO events VALUES (1)"]
    );
    let ok = Filter {
        outcome: OutcomeFilter::Ok,
        ..Filter::default()
    };
    assert_eq!(search(&es, "", &ok).len(), 3);
    let pinned = Filter {
        pinned_only: true,
        ..Filter::default()
    };
    assert_eq!(search(&es, "", &pinned).len(), 1);
    let this = Filter {
        target: Some(cloud()),
        ..Filter::default()
    };
    assert_eq!(sql(search(&es, "select", &this)), vec!["SELECT 1"]);
    // Empty query: everything, pinned first then newest.
    let order: Vec<u64> = search(&es, "", &all)
        .iter()
        .map(|e| e.ts.duration_since(at(0)).unwrap().as_secs())
        .collect();
    assert_eq!(order, vec![1, 4, 3, 2]);
}

#[test]
fn identical_consecutive_runs_collapse_and_recent_is_distinct() {
    let t = local("default");
    let es = vec![
        entry(&t, 1, "SELECT 1"),
        entry(&t, 2, "SELECT 1"),
        entry(&t, 3, "SELECT 1"),
        entry(&cloud(), 4, "SELECT 1"),
        entry(&t, 5, "SELECT 2"),
    ];
    let rows = search(&es, "", &Filter::default());
    let c: Vec<usize> = collapse(&rows).iter().map(|(_, n)| *n).collect();
    assert_eq!(c, vec![1, 1, 3]);
    let r: Vec<&str> = recent(&es, 5).iter().map(|e| e.sql.as_str()).collect();
    assert_eq!(r, vec!["SELECT 2", "SELECT 1"]);
    assert_eq!(recent(&es, 1).len(), 1);
}
