//! Scenes for the no-chctl page (WB-050): missing, too old, updating, update failed, and a
//! binary whose `--version` can't run. Paths are made up under `/Users/you`, shown as `~`.

use std::path::{Path, PathBuf};

use wb_chctl::locate::{self, LocateEnv};

use super::{Phase, UpdateRun};
use crate::platform::{self, ResolvedPath};
use crate::state::AppState;

/// The made-up home the scenes use.
pub const HOME: &str = "/Users/you";
/// launchd's `PATH` for a Finder-launched app.
pub const FINDER_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// A search from Finder with no login shell answer: what it tried, and the resolved `PATH`.
pub fn finder_search(setting: Option<&Path>) -> (ResolvedPath, Vec<PathBuf>) {
    let home = Path::new(HOME);
    let wk = platform::well_known_dirs(home);
    let resolved = ResolvedPath {
        path_var: platform::child_path(None, &wk, FINDER_PATH),
        login_shell: None,
        searched: wk,
    };
    let env = LocateEnv {
        clickhousectl: None,
        path: Some(FINDER_PATH.into()),
    };
    let searched = locate::candidates(setting, &env, &resolved.searched);
    (resolved, searched)
}

fn base(s: &mut AppState, phase: Phase) {
    let (resolved, searched) = finder_search(None);
    let n = &mut s.nochctl;
    n.home = Some(PathBuf::from(HOME));
    n.resolved = Some(resolved);
    n.searched = searched;
    n.phase = phase;
}

fn too_old_phase() -> Phase {
    Phase::TooOld {
        bin: PathBuf::from(HOME).join(".local/bin/clickhousectl"),
        found: semver::Version::new(0, 4, 2),
    }
}

/// `nochctl-missing`: no clickhousectl anywhere.
pub fn missing(s: &mut AppState) {
    base(s, Phase::Missing);
}

/// `nochctl-too-old`: 0.4.2 in `~/.local/bin`.
pub fn too_old(s: &mut AppState) {
    base(s, too_old_phase());
}

/// `nochctl-updating`: Update clickhousectl pressed, its output arriving.
pub fn updating(s: &mut AppState) {
    base(s, too_old_phase());
    s.nochctl.update = Some(UpdateRun {
        running: true,
        lines: Vec::new(),
        error: None,
    });
}

/// `nochctl-update-failed`: chctl's own message, Try again and Locate… still there.
pub fn update_failed(s: &mut AppState) {
    base(s, too_old_phase());
    s.nochctl.update = Some(UpdateRun {
        running: false,
        lines: Vec::new(),
        error: Some(
            "Could not download the latest release: the connection to the update server failed"
                .to_owned(),
        ),
    });
}

/// `nochctl-broken`: a `clickhousectl` that ran but printed no version; its output in Details.
pub fn broken(s: &mut AppState) {
    base(
        s,
        Phase::Broken {
            bin: Some(PathBuf::from("/usr/local/bin/clickhousectl")),
            reason: super::BAD_VERSION.to_owned(),
            output: Some("usage: clickhousectl [OPTIONS] <COMMAND>".to_owned()),
        },
    );
}
