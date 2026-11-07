#![allow(clippy::expect_used, clippy::unwrap_used)]
//! `parse_marked_path`, the child `PATH`, and `resolve_path` against fake login shells.

use std::os::unix::fs::PermissionsExt;
use std::time::Instant;

use super::*;

const HOME: &str = "/Users/you";

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

/// A fake `$SHELL`: a `/bin/sh` script with `body`, which ignores `-l -i -c …`.
fn fake_shell(dir: &Path, body: &str) -> PathBuf {
    let p = dir.join("fake-shell");
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).expect("write");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    p
}

#[test]
fn marked_path_ignores_rc_noise_around_the_markers() {
    let out = "Last login: Fri\nwelcome to zsh!\n\n__WB_PATH__/opt/homebrew/bin:/usr/bin__WB_END__\n\
               bye from .zlogout\n";
    assert_eq!(
        parse_marked_path(out).as_deref(),
        Some("/opt/homebrew/bin:/usr/bin")
    );
    // Noise on the same line as the markers.
    assert_eq!(
        parse_marked_path("motd __WB_PATH__/a:/b__WB_END__ trailing").as_deref(),
        Some("/a:/b")
    );
}

#[test]
fn marked_path_needs_both_markers_and_a_value() {
    assert_eq!(parse_marked_path(""), None);
    assert_eq!(parse_marked_path("just an rc banner\n"), None);
    assert_eq!(
        parse_marked_path("__WB_PATH__/a:/b\n"),
        None,
        "no end marker"
    );
    assert_eq!(
        parse_marked_path("/a:/b__WB_END__\n"),
        None,
        "no start marker"
    );
    assert_eq!(
        parse_marked_path("\n__WB_PATH____WB_END__\n"),
        None,
        "empty PATH"
    );
    assert_eq!(
        parse_marked_path("__WB_PATH__  __WB_END__"),
        None,
        "blank PATH"
    );
}

#[test]
fn well_known_dirs_are_the_install_locations() {
    let d = well_known_dirs(Path::new(HOME));
    assert_eq!(
        d,
        [
            PathBuf::from("/Users/you/.local/bin"),
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/Users/you/.cargo/bin"),
        ]
    );
}

#[test]
fn child_path_orders_login_then_well_known_then_inherited_once_each() {
    let wk = well_known_dirs(Path::new(HOME));
    let p = child_path(
        Some("/Users/you/.local/bin:/opt/homebrew/bin:/custom/bin:/usr/bin"),
        &wk,
        "/usr/bin:/bin:/usr/sbin:/sbin:/custom/bin",
    );
    assert_eq!(
        p,
        "/Users/you/.local/bin:/opt/homebrew/bin:/custom/bin:/usr/bin:/usr/local/bin:\
         /Users/you/.cargo/bin:/bin:/usr/sbin:/sbin"
    );
    // Empty entries never make it in.
    assert_eq!(child_path(Some("::/a::"), &[], ":/b:"), "/a:/b");
}

#[test]
fn local_bin_is_on_the_child_path_when_the_login_shell_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let shell = fake_shell(dir.path(), "echo 'rc broke' >&2; exit 1");
    let r = rt().block_on(resolve_path(
        "/usr/bin:/bin:/usr/sbin:/sbin",
        Path::new(HOME),
        Some(shell.to_str().unwrap()),
    ));
    assert_eq!(r.login_shell, None);
    let parts: Vec<&str> = r.path_var.split(':').collect();
    assert_eq!(parts[0], "/Users/you/.local/bin");
    assert!(parts.ends_with(&["/usr/bin", "/bin", "/usr/sbin", "/sbin"]));
    assert_eq!(r.searched, well_known_dirs(Path::new(HOME)));
}

#[test]
fn a_missing_shell_is_skipped() {
    let r = rt().block_on(resolve_path(
        "/usr/bin",
        Path::new(HOME),
        Some("/nonexistent/wb-shell"),
    ));
    assert_eq!(r.login_shell, None);
    assert!(r.path_var.starts_with("/Users/you/.local/bin:"));
}

#[test]
fn the_login_shell_path_leads_and_is_searched_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let shell = fake_shell(
        dir.path(),
        "echo 'Welcome!'\nprintf '\\n__WB_PATH__/fake/npm/bin:/usr/local/bin:/usr/bin__WB_END__\\n'\necho bye",
    );
    let r = rt().block_on(resolve_path(
        "/usr/bin:/bin",
        Path::new(HOME),
        Some(shell.to_str().unwrap()),
    ));
    assert_eq!(
        r.login_shell.as_deref(),
        Some("/fake/npm/bin:/usr/local/bin:/usr/bin")
    );
    assert_eq!(
        r.path_var,
        "/fake/npm/bin:/usr/local/bin:/usr/bin:/Users/you/.local/bin:/opt/homebrew/bin:\
         /Users/you/.cargo/bin:/bin"
    );
    let searched: Vec<String> = r
        .searched
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        searched,
        [
            "/fake/npm/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/Users/you/.local/bin",
            "/opt/homebrew/bin",
            "/Users/you/.cargo/bin",
        ]
    );
}

#[test]
fn a_hanging_login_shell_is_cut_off_after_the_timeout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let shell = fake_shell(dir.path(), "sleep 10");
    let t = Instant::now();
    let r = rt().block_on(resolve_path(
        "/usr/bin",
        Path::new(HOME),
        Some(shell.to_str().unwrap()),
    ));
    let took = t.elapsed();
    assert!(took < Duration::from_millis(3500), "took {took:?}");
    assert!(
        took >= LOGIN_TIMEOUT,
        "returned before the timeout: {took:?}"
    );
    assert_eq!(r.login_shell, None);
    assert!(r.path_var.starts_with("/Users/you/.local/bin:"));
}
