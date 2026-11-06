//! Finding clickhousectl and gating on its version.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// The release this design was checked against.
pub const MIN_VERSION: semver::Version = semver::Version::new(0, 5, 0);
/// How long `--version` may take.
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// Binary names tried in each directory list, in order.
pub const BINARY_NAMES: &[&str] = &["clickhousectl", "chctl"];

/// A usable clickhousectl.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Located {
    pub bin: PathBuf,
    pub version: semver::Version,
}

#[derive(Debug, thiserror::Error)]
pub enum LocateError {
    #[error("clickhousectl was not found")]
    NotFound { searched: Vec<PathBuf> },
    #[error("clickhousectl {found} is older than {min}")]
    TooOld {
        found: semver::Version,
        min: semver::Version,
    },
    #[error("could not read the clickhousectl version from {stdout:?}")]
    BadVersion { stdout: String },
    #[error("could not run clickhousectl --version: {0}")]
    Spawn(std::io::Error),
}

/// The environment `locate` reads, separated out so tests don't touch the process env.
#[derive(Clone, Debug, Default)]
pub struct LocateEnv {
    /// `$CLICKHOUSECTL`.
    pub clickhousectl: Option<PathBuf>,
    /// `$PATH`.
    pub path: Option<OsString>,
}

impl LocateEnv {
    pub fn from_process() -> Self {
        Self {
            clickhousectl: std::env::var_os("CLICKHOUSECTL")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            path: std::env::var_os("PATH"),
        }
    }
}

/// Finds clickhousectl and checks its version, reading `$CLICKHOUSECTL` and `$PATH`.
pub async fn locate(
    setting: Option<&Path>,
    extra_dirs: &[PathBuf],
) -> Result<Located, LocateError> {
    locate_with(setting, &LocateEnv::from_process(), extra_dirs).await
}

/// [`locate`] with an explicit environment.
pub async fn locate_with(
    setting: Option<&Path>,
    env: &LocateEnv,
    extra_dirs: &[PathBuf],
) -> Result<Located, LocateError> {
    let bin = find(setting, env, extra_dirs)?;
    let version = check_version(&bin).await?;
    Ok(Located { bin, version })
}

/// The candidate list, in order: the setting, `$CLICKHOUSECTL`, `PATH` for `clickhousectl`, then
/// `PATH` for `chctl`, then `extra_dirs` likewise.
pub fn candidates(setting: Option<&Path>, env: &LocateEnv, extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    out.extend(setting.map(Path::to_path_buf));
    out.extend(env.clickhousectl.clone());
    let path_dirs: Vec<PathBuf> = env
        .path
        .as_deref()
        .map(|p| {
            std::env::split_paths(p)
                .filter(|d| !d.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default();
    for dirs in [&path_dirs, &extra_dirs.to_vec()] {
        for name in BINARY_NAMES {
            out.extend(dirs.iter().map(|d| d.join(name)));
        }
    }
    out
}

/// The first existing executable candidate.
pub fn find(
    setting: Option<&Path>,
    env: &LocateEnv,
    extra_dirs: &[PathBuf],
) -> Result<PathBuf, LocateError> {
    let searched = candidates(setting, env, extra_dirs);
    match searched.iter().find(|p| is_executable(p)) {
        Some(p) => Ok(p.clone()),
        None => Err(LocateError::NotFound { searched }),
    }
}

fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Runs `<bin> --version` and gates on [`MIN_VERSION`].
pub async fn check_version(bin: &Path) -> Result<semver::Version, LocateError> {
    let child = tokio::process::Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = match tokio::time::timeout(VERSION_TIMEOUT, child).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(LocateError::Spawn(e)),
        Err(_) => {
            return Err(LocateError::Spawn(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "clickhousectl --version timed out",
            )));
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let found = parse_version(&stdout).ok_or_else(|| LocateError::BadVersion {
        stdout: stdout.clone(),
    })?;
    if found < MIN_VERSION {
        return Err(LocateError::TooOld {
            found,
            min: MIN_VERSION,
        });
    }
    Ok(found)
}

/// Reads `clickhousectl X.Y.Z` from `--version` output. Pre-releases sort below their release.
pub fn parse_version(stdout: &str) -> Option<semver::Version> {
    stdout.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("clickhousectl ")?;
        let token = rest.split_whitespace().next()?;
        semver::Version::parse(token.trim_start_matches('v')).ok()
    })
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_lines() {
        let fixture = include_str!("../../../fixtures/chctl/version.stdout");
        assert_eq!(parse_version(fixture), Some(MIN_VERSION));
        assert_eq!(
            parse_version("clickhousectl 0.6.0-rc.1 (abc)\n"),
            Some(semver::Version::parse("0.6.0-rc.1").expect("semver"))
        );
        assert_eq!(parse_version("chctl 0.5.0"), None);
        assert_eq!(parse_version("clickhousectl dev"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn candidate_order() {
        let env = LocateEnv {
            clickhousectl: Some("/env/clickhousectl".into()),
            path: Some(std::env::join_paths(["/a", "/b"]).expect("join")),
        };
        let c = candidates(Some(Path::new("/set/chctl")), &env, &["/x".into()]);
        let c: Vec<_> = c.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        assert_eq!(
            c,
            [
                "/set/chctl",
                "/env/clickhousectl",
                "/a/clickhousectl",
                "/b/clickhousectl",
                "/a/chctl",
                "/b/chctl",
                "/x/clickhousectl",
                "/x/chctl",
            ]
        );
    }
}
