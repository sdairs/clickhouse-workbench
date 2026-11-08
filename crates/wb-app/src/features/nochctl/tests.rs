#![allow(clippy::expect_used, clippy::unwrap_used)]
//! The no-chctl page: `rune::Runtime` tests over landed search results and stub binaries.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rune::{Env, FileDialogKind, Runtime};

use super::scenes::{HOME, finder_search};
use super::*;

const DT: f64 = 1.0 / 60.0;

fn worker() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime")
}

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
}

/// Frames until `done` (real time: the work runs on the worker runtime), at most 10 s.
fn frames_until(rt: &mut Runtime<AppState>, done: impl Fn(&AppState) -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !done(&rt.state) {
        assert!(Instant::now() < until, "timed out");
        std::thread::sleep(Duration::from_millis(10));
        rt.frame(DT);
    }
    rt.frame(DT);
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

/// An executable `/bin/sh` script at `dir/name`.
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).expect("write");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    p
}

/// A state with a worker runtime and the search result `outcome` landed.
fn landed(outcome: Outcome) -> AppState {
    let mut s = AppState::default();
    s.services.set_runtime(worker());
    let (resolved, searched) = finder_search(None);
    s.nochctl.home = Some(PathBuf::from(HOME));
    land(
        &mut s,
        Msg::Located {
            resolved,
            searched,
            outcome,
        },
    );
    s
}

#[test]
fn not_found_shows_the_page_and_a_picked_binary_dismisses_it() {
    let mut rt = runtime(landed(Outcome::Missing));
    for key in [
        "nochctl/page",
        "nochctl/searched",
        "nochctl/install-command",
        "nochctl/copy",
        "nochctl/locate",
        "nochctl/retry",
    ] {
        assert!(rt.find(key).is_some(), "no {key}");
    }
    assert!(rt.find("nochctl/update").is_none(), "update is for too old");
    assert!(
        rt.find("shell/sidebar").is_none(),
        "the page replaces the window"
    );
    assert_eq!(
        label(&rt, "nochctl/install-command").as_deref(),
        Some(INSTALL)
    );
    let searched = label(&rt, "nochctl/searched").unwrap();
    assert!(searched.contains("~/.local/bin"), "{searched}");
    assert!(searched.contains("/opt/homebrew/bin"), "{searched}");
    assert!(searched.contains("/usr/bin"), "{searched}");

    let dir = tempfile::tempdir().expect("tempdir");
    let stub = script(dir.path(), "clickhousectl", "echo 'clickhousectl 0.5.0'");
    click(&mut rt, "nochctl/locate");
    let (kind, opts) = rt.file_dialog().expect("a file dialog");
    assert_eq!(kind, FileDialogKind::Open);
    assert_eq!(opts.title, "Locate clickhousectl");
    rt.resolve_file_dialog(Some(stub.clone())).unwrap();
    frames_until(&mut rt, |s| s.nochctl.phase == Phase::Ready);

    assert!(rt.find("nochctl/page").is_none(), "the page stayed");
    assert!(rt.find("shell/sidebar").is_some());
    assert_eq!(rt.state.store.settings.chctl_path.as_deref(), Some(&*stub));
    assert_eq!(rt.state.services.chctl_bin.as_deref(), Some(&*stub));
    assert!(rt.state.services.chctl.is_some(), "no runner attached");
    assert!(rt.state.services.error.is_none());
}

#[test]
fn a_too_old_pick_is_refused_and_not_saved() {
    let mut rt = runtime(landed(Outcome::Missing));
    let dir = tempfile::tempdir().expect("tempdir");
    let stub = script(dir.path(), "clickhousectl", "echo 'clickhousectl 0.4.2'");
    click(&mut rt, "nochctl/locate");
    rt.resolve_file_dialog(Some(stub)).unwrap();
    frames_until(&mut rt, |s| matches!(s.nochctl.pick, Pick::Refused(_)));
    let why = label(&rt, "nochctl/locate-error").expect("an inline error");
    assert!(why.contains("0.4.2") && why.contains("0.5.0"), "{why}");
    assert!(rt.find("nochctl/page").is_some());
    assert_eq!(rt.state.store.settings.chctl_path, None);
}

#[test]
fn a_file_that_is_not_chctl_is_refused() {
    let mut rt = runtime(landed(Outcome::Missing));
    let dir = tempfile::tempdir().expect("tempdir");
    let stub = script(dir.path(), "notchctl", "echo 'hello'");
    click(&mut rt, "nochctl/locate");
    rt.resolve_file_dialog(Some(stub)).unwrap();
    frames_until(&mut rt, |s| matches!(s.nochctl.pick, Pick::Refused(_)));
    assert!(rt.find("nochctl/locate-error").is_some());
    assert_eq!(rt.state.store.settings.chctl_path, None);
}

#[test]
fn a_cancelled_dialog_changes_nothing() {
    let mut rt = runtime(landed(Outcome::Missing));
    click(&mut rt, "nochctl/locate");
    rt.resolve_file_dialog(None).unwrap();
    rt.frame(DT);
    rt.frame(DT);
    assert!(rt.find("nochctl/page").is_some());
    assert_eq!(rt.state.nochctl.pick, Pick::None);
}

#[test]
fn too_old_offers_the_update_which_streams_and_searches_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("updated");
    let bin = script(
        dir.path(),
        "clickhousectl",
        &format!(
            "if [ \"$1\" = update ]; then\n  touch '{m}'\n  echo '{{'\n  \
             echo '\"current_version\": \"0.4.2\", \"latest_version\": \"0.5.1\", \"action\": \"updated\"'\n  \
             echo '}}'\n  exit 0\nfi\n\
             if [ -f '{m}' ]; then echo 'clickhousectl 0.5.1'; else echo 'clickhousectl 0.4.2'; fi",
            m = marker.display()
        ),
    );
    let mut s = landed(Outcome::TooOld {
        bin: bin.clone(),
        found: semver::Version::new(0, 4, 2),
    });
    // The re-search after the update finds the same binary through the setting.
    s.store.settings.chctl_path = Some(bin.clone());
    let mut rt = runtime(s);
    assert!(rt.find("nochctl/page").is_some());
    let msg = label(&rt, "nochctl/message").unwrap();
    assert!(msg.contains("0.4.2") && msg.contains("0.5.0"), "{msg}");

    click(&mut rt, "nochctl/update");
    frames_until(&mut rt, |s| s.nochctl.phase == Phase::Ready);
    assert!(rt.find("nochctl/page").is_none());
    assert_eq!(rt.state.services.chctl_bin.as_deref(), Some(&*bin));
    let record = rt
        .state
        .commandlog
        .log
        .records()
        .into_iter()
        .find(|r| r.args.first().map(String::as_str) == Some("update"))
        .expect("the update is in the command log");
    assert_eq!(record.args, ["update", "--json"]);
    assert!(record.mutating);
}

#[test]
fn a_failed_update_keeps_the_page_with_chctls_message() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin = script(
        dir.path(),
        "clickhousectl",
        "if [ \"$1\" = update ]; then\n  \
         echo '{\"error\":{\"code\":\"update_failed\",\"message\":\"no network\"}}' >&2\n  exit 1\nfi\n\
         echo 'clickhousectl 0.4.2'",
    );
    let mut rt = runtime(landed(Outcome::TooOld {
        bin,
        found: semver::Version::new(0, 4, 2),
    }));
    click(&mut rt, "nochctl/update");
    frames_until(&mut rt, |s| {
        s.nochctl.update.as_ref().is_some_and(|u| !u.running)
    });
    // FU-18 26: the shared envelope, chctl's message behind Details, and Retry.
    assert!(rt.find("nochctl/update-error").is_some(), "the envelope");
    assert!(rt.find("nochctl/update-retry").is_some(), "Retry");
    let e = rt
        .state
        .nochctl
        .update
        .as_ref()
        .and_then(|u| u.error.clone());
    assert!(e.is_some_and(|e| e.contains("no network")));
    assert!(rt.find("nochctl/page").is_some());
    assert!(rt.find("nochctl/retry").is_some());
}

#[test]
fn the_version_check_runs_with_the_child_path() {
    // An npm-style shim: it needs a helper found only on the resolved PATH.
    let dir = tempfile::tempdir().expect("tempdir");
    let tools = dir.path().join("tools");
    std::fs::create_dir(&tools).expect("mkdir");
    script(&tools, "wb-helper", "echo 'clickhousectl 0.5.0'");
    let shim = script(dir.path(), "clickhousectl", "exec wb-helper");
    let rt = worker();
    let with = format!("{}:/usr/bin:/bin", tools.display());
    assert_eq!(
        rt.block_on(check(&shim, Some(&with))).unwrap(),
        semver::Version::new(0, 5, 0)
    );
    assert!(rt.block_on(check(&shim, Some("/usr/bin:/bin"))).is_err());
}

#[test]
fn the_runner_gets_the_resolved_path() {
    let mut s = AppState::default();
    s.nochctl.resolved = Some(ResolvedPath {
        path_var: "/a:/b".into(),
        ..ResolvedPath::default()
    });
    assert_eq!(
        runner_config(&s).base_env,
        [("PATH".to_owned(), "/a:/b".to_owned())]
    );
    s.nochctl.resolved = None;
    assert!(runner_config(&s).base_env.is_empty());
}

#[test]
fn searched_lists_each_directory_once() {
    let (_, searched) = finder_search(Some(Path::new("/opt/tools/my-chctl")));
    let dirs: Vec<String> = searched_dirs(&searched)
        .iter()
        .map(|d| tilde(d, Some(Path::new(HOME))))
        .collect();
    assert_eq!(
        dirs,
        [
            "/opt/tools/my-chctl",
            "/usr/bin",
            "/bin",
            "/usr/sbin",
            "/sbin",
            "~/.local/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "~/.cargo/bin",
        ]
    );
}

#[test]
fn tilde_shortens_only_under_home() {
    let home = Some(Path::new(HOME));
    assert_eq!(
        tilde(Path::new("/Users/you/.local/bin"), home),
        "~/.local/bin"
    );
    assert_eq!(tilde(Path::new("/Users/you"), home), "~");
    assert_eq!(
        tilde(Path::new("/Users/yours/bin"), home),
        "/Users/yours/bin"
    );
    assert_eq!(tilde(Path::new("/x"), Some(Path::new("/"))), "/x");
    assert_eq!(tilde(Path::new("/x"), None), "/x");
}

#[test]
fn update_output_decodes_to_a_summary() {
    let lines = |s: &str| s.lines().map(str::to_owned).collect::<Vec<_>>();
    let up = include_str!("../../../../../fixtures/chctl/update.up-to-date.json");
    assert_eq!(
        update_summary(&lines(up)).as_deref(),
        Some("0.5.0 is the latest release.")
    );
    let done = r#"{"current_version":"0.4.2","latest_version":"0.5.1","action":"updated"}"#;
    assert_eq!(
        update_summary(&lines(done)).as_deref(),
        Some("Updated 0.4.2 → 0.5.1.")
    );
    assert_eq!(update_summary(&lines("not json")), None);
}

/// FU-18 26: a binary that ran but printed no version says so after its path, with the output
/// behind Details; once a binary was found, the Searched list is collapsed.
#[test]
fn broken_names_the_path_and_keeps_the_output_behind_details() {
    let mut s = AppState::default();
    super::scenes::broken(&mut s);
    let rt = runtime(s);
    let all: String = rt
        .elements()
        .iter()
        .flat_map(|e| [e.label.clone(), e.text.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all.contains("/usr/local/bin/clickhousectl ran but didn't print a version"),
        "{all}"
    );
    assert!(rt.find("nochctl/broken-details").is_some());
    assert!(rt.find("nochctl/searched-toggle").is_some());
    assert!(rt.find("nochctl/searched").is_none(), "collapsed");
}
