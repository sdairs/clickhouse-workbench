//! Platform hooks (WB-050). D-09: macOS first, and no `cfg(target_os)` outside this module.
//!
//! - [`mac`]: `rune_mac`'s launch, window frame memory and relaunch hold (no-ops elsewhere).
//! - [`resolve_path`]: the `PATH` a Finder-, Dock- or Spotlight-launched app should give
//!   clickhousectl. launchd hands such an app only `/usr/bin:/bin:/usr/sbin:/sbin`, so the
//!   installer's `~/.local/bin` and Homebrew are missing, and chctl can't find `docker` for local
//!   Postgres. The person's login shell knows the real `PATH`; well-known install dirs cover a
//!   shell that fails or hangs.
//!
//! The child `PATH` is the login shell's (if it answered), then [`well_known_dirs`], then the
//! inherited `PATH`, de-duplicated in that order ([`child_path`]). `features::nochctl` searches
//! [`ResolvedPath::searched`] for chctl (WB-004's `extra_dirs`) and sets `path_var` as `PATH` on
//! every chctl child (`RunnerConfig::base_env`).

pub mod mac;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// How long the login shell may take to print its `PATH`.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(3);
/// The shell asked when `$SHELL` is unset (macOS's default since 10.15).
pub const DEFAULT_SHELL: &str = "/bin/zsh";
/// The markers around the login shell's `PATH`: anything an rc file prints outside them is
/// ignored.
pub const START: &str = "__WB_PATH__";
pub const END: &str = "__WB_END__";
/// What the login shell runs.
const SCRIPT: &str = r#"printf "\n__WB_PATH__%s__WB_END__\n" "$PATH""#;

/// The `PATH` for chctl children, and where to look for chctl beyond the inherited `PATH`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedPath {
    /// `PATH` for every chctl child ([`child_path`]).
    pub path_var: String,
    /// The login shell's `PATH`, when it answered within [`LOGIN_TIMEOUT`].
    pub login_shell: Option<String>,
    /// The directories searched after the inherited `PATH`: the login shell's entries, then
    /// [`well_known_dirs`], de-duplicated (WB-004's `extra_dirs`).
    pub searched: Vec<PathBuf>,
}

/// Asks the login shell (`shell`, else [`DEFAULT_SHELL`]) for its `PATH` and builds the
/// child `PATH` from it, [`well_known_dirs`] under `home`, and `inherited`. Never fails: a shell
/// that errors, prints no markers or takes longer than [`LOGIN_TIMEOUT`] is skipped (and logged).
pub async fn resolve_path(inherited: &str, home: &Path, shell: Option<&str>) -> ResolvedPath {
    let shell = shell.filter(|s| !s.is_empty()).unwrap_or(DEFAULT_SHELL);
    let login_shell = login_shell_path(shell).await;
    let well_known = well_known_dirs(home);
    let path_var = child_path(login_shell.as_deref(), &well_known, inherited);
    let mut searched: Vec<PathBuf> = Vec::new();
    let login_dirs = login_shell.as_deref().map(split).unwrap_or_default();
    for d in login_dirs.into_iter().map(PathBuf::from).chain(well_known) {
        if !searched.contains(&d) {
            searched.push(d);
        }
    }
    ResolvedPath {
        path_var,
        login_shell,
        searched,
    }
}

/// Where chctl and Docker usually live: the installer's `~/.local/bin`, Homebrew on Apple
/// silicon and Intel, and Cargo.
pub fn well_known_dirs(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join(".local/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        home.join(".cargo/bin"),
    ]
}

/// The text between [`START`] and the next [`END`]: the login shell's `PATH`. `None` without
/// both markers, or when that `PATH` is empty.
pub fn parse_marked_path(output: &str) -> Option<String> {
    let (_, rest) = output.split_once(START)?;
    let (path, _) = rest.split_once(END)?;
    let path = path.trim();
    (!path.is_empty()).then(|| path.to_owned())
}

/// The child `PATH`: `login` (if any), then `well_known`, then `inherited`, each entry once, in
/// that order; empty entries dropped.
pub fn child_path(login: Option<&str>, well_known: &[PathBuf], inherited: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut add = |d: &str| {
        if !d.is_empty() && !out.iter().any(|o| o == d) {
            out.push(d.to_owned());
        }
    };
    login
        .map(split)
        .unwrap_or_default()
        .into_iter()
        .for_each(&mut add);
    for d in well_known {
        add(&d.to_string_lossy());
    }
    split(inherited).into_iter().for_each(&mut add);
    out.join(":")
}

fn split(path: &str) -> Vec<&str> {
    path.split(':').filter(|d| !d.is_empty()).collect()
}

/// `$SHELL -l -i -c 'printf …'` with stdin null and `TERM=dumb`, killed after
/// [`LOGIN_TIMEOUT`].
async fn login_shell_path(shell: &str) -> Option<String> {
    let child = tokio::process::Command::new(shell)
        .args(["-l", "-i", "-c", SCRIPT])
        .env("TERM", "dumb")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(LOGIN_TIMEOUT, child).await {
        Ok(Ok(out)) => {
            let path = parse_marked_path(&String::from_utf8_lossy(&out.stdout));
            if path.is_none() {
                log::warn!("platform: {shell} printed no PATH (exit {:?})", out.status);
            }
            path
        }
        Ok(Err(e)) => {
            log::warn!("platform: couldn't run {shell} for its PATH: {e}");
            None
        }
        Err(_) => {
            log::warn!("platform: {shell} took over {LOGIN_TIMEOUT:?} to print its PATH");
            None
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
