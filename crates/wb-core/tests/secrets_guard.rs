//! WB-048 guards: no sentinel secret in fixtures or saved `--tree` JSON, and a dropped `Secret` is
//! zeroized before its memory is freed.
//!
//! Scenes that show password fields fill them with [`SENTINEL`], so a clean scan proves the field is
//! masked. The scan covers every file under `workbench/fixtures/` and every `.json` under
//! `workbench/target/snaps/` (where `--tree` output is saved next to the `--snap` PNGs).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use wb_core::secrets::Secret;

const SENTINEL: &str = "wb-sentinel-secret";

/// Every file under `root` whose bytes contain [`SENTINEL`]. `only_json` limits the scan to
/// `.json` files (tree output). A missing `root` has nothing in it.
fn find_sentinel(root: &Path, only_json: bool) -> Vec<PathBuf> {
    let mut hits = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if only_json && path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let bytes = fs::read(&path).unwrap();
            if bytes
                .windows(SENTINEL.len())
                .any(|w| w == SENTINEL.as_bytes())
            {
                hits.push(path);
            }
        }
    }
    hits.sort();
    hits
}

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
}

#[test]
fn repo_fixtures_and_trees_hold_no_sentinel() {
    let fixtures = workbench().join("fixtures");
    assert!(fixtures.is_dir(), "{}", fixtures.display());
    assert_eq!(find_sentinel(&fixtures, false), Vec::<PathBuf>::new());
    let snaps = workbench().join("target/snaps");
    assert_eq!(find_sentinel(&snaps, true), Vec::<PathBuf>::new());
}

#[test]
fn guard_finds_a_planted_sentinel() {
    let tmp = tempfile::tempdir().unwrap();
    let copy = tmp.path().join("fixtures");
    copy_dir(&workbench().join("fixtures"), &copy);
    assert!(find_sentinel(&copy, false).is_empty());

    let planted = copy.join("chctl/cloud-service-get.running.json");
    let mut text = fs::read_to_string(&planted).unwrap();
    text.push_str(&format!("\n{{\"password\": \"{SENTINEL}\"}}\n"));
    fs::write(&planted, text).unwrap();
    let nested = copy.join("scenarios/deep/dir/x.bin");
    fs::create_dir_all(nested.parent().unwrap()).unwrap();
    fs::write(&nested, format!("\0\x01{SENTINEL}\x02")).unwrap();
    assert_eq!(find_sentinel(&copy, false), vec![planted, nested]);

    let snaps = tmp.path().join("snaps/WB-000");
    fs::create_dir_all(&snaps).unwrap();
    let tree = snaps.join("remote-form.tree.json");
    fs::write(
        &tree,
        format!(r#"{{"key":"remote/password","text":"{SENTINEL}"}}"#),
    )
    .unwrap();
    // A PNG is not tree output; only the JSON counts.
    fs::write(snaps.join("remote-form.png"), SENTINEL).unwrap();
    assert_eq!(
        find_sentinel(tmp.path().join("snaps").as_path(), true),
        vec![tree]
    );
}

#[test]
fn secret_debug_and_display_are_masked() {
    let s = Secret::from(SENTINEL);
    assert_eq!(format!("{s:?}"), "•••");
    assert_eq!(format!("{s}"), "•••");
    assert!(!format!("{:?}", vec![s.clone()]).contains(SENTINEL));
}

// The test hook for zeroize-on-drop: an allocator that, when the watched block is freed, checks
// whether its bytes were already zero. Reading a block inside `dealloc`, before handing it back,
// is sound; nothing reads freed memory.

static WATCH_PTR: AtomicUsize = AtomicUsize::new(0);
static WATCH_LEN: AtomicUsize = AtomicUsize::new(0);
/// 0 = not freed yet, 1 = freed zeroed, 2 = freed with data left in it.
static WATCH_RESULT: AtomicU8 = AtomicU8::new(0);

struct Watching;

unsafe impl GlobalAlloc for Watching {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ptr as usize == WATCH_PTR.load(Ordering::SeqCst) {
            let len = WATCH_LEN.load(Ordering::SeqCst).min(layout.size());
            // SAFETY: `ptr` is a live allocation of `layout.size()` bytes until the call below.
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
            let zeroed = bytes.iter().all(|b| *b == 0);
            WATCH_RESULT.store(if zeroed { 1 } else { 2 }, Ordering::SeqCst);
            WATCH_PTR.store(0, Ordering::SeqCst);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: Watching = Watching;

/// Watches the block at `ptr` and drops `value`; true when the block was zero when freed.
fn freed_zeroed<T>(value: T, ptr: *const u8, len: usize) -> bool {
    WATCH_LEN.store(len, Ordering::SeqCst);
    WATCH_RESULT.store(0, Ordering::SeqCst);
    WATCH_PTR.store(ptr as usize, Ordering::SeqCst);
    drop(value);
    let result = WATCH_RESULT.load(Ordering::SeqCst);
    assert_ne!(result, 0, "the watched block was not freed");
    result == 1
}

/// One test, so the two checks never race on the watch statics.
#[test]
fn dropped_secret_is_zeroized() {
    // The hook works: a plain `String` is freed with its bytes intact.
    let plain = format!("{SENTINEL}-plain");
    let (ptr, len) = (plain.as_ptr(), plain.len());
    assert!(!freed_zeroed(plain, ptr, len));

    let s = Secret::new(format!("{SENTINEL}-drop"));
    let (ptr, len) = (s.expose().as_ptr(), s.expose().len());
    assert!(
        freed_zeroed(s, ptr, len),
        "a Secret was freed with its bytes intact"
    );
}
