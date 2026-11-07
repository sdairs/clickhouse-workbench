//! Which harnesses are installed (WB-045): on the menu's first opening and on `agents.detect`,
//! each profile's binary is resolved on the login shell's PATH (`wb_term::shell_env::cached`)
//! and asked `--version` with a 2 s timeout, off the UI thread. Results are kept for the app
//! run. Tests and headless runs never run a harness: they use a [`Fixed`] prober, inline.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// `--version` gets this long.
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detection {
    Checking,
    /// Found at `path`; `version` from `--version` when it answered in time.
    Installed {
        path: PathBuf,
        version: Option<String>,
    },
    Missing,
}

impl Detection {
    /// The menu's detail: the version, "installed", "Not installed" or "Checking…".
    pub fn detail(&self) -> String {
        match self {
            Detection::Checking => "Checking…".to_owned(),
            Detection::Installed {
                version: Some(v), ..
            } => v.clone(),
            Detection::Installed { .. } => "installed".to_owned(),
            Detection::Missing => "Not installed".to_owned(),
        }
    }
}

/// Finds and asks one binary.
pub trait Prober: Send + Sync {
    fn probe(&self, binary: &str) -> Detection;
}

/// The real one: the login PATH, then `<bin> --version`.
pub struct LoginPath;

impl Prober for LoginPath {
    fn probe(&self, binary: &str) -> Detection {
        let path_var = wb_term::shell_env::cached()
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        match resolve(binary, &path_var, is_executable) {
            Some(path) => {
                let version = version_of(&path, VERSION_TIMEOUT);
                Detection::Installed { path, version }
            }
            None => Detection::Missing,
        }
    }
}

/// A table: tests and scenes. Anything not in it is missing.
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "tests and WB-051's fake agents probe a table")
)]
#[derive(Clone, Debug, Default)]
pub struct Fixed(pub BTreeMap<String, Detection>);

impl Prober for Fixed {
    fn probe(&self, binary: &str) -> Detection {
        self.0.get(binary).cloned().unwrap_or(Detection::Missing)
    }
}

/// The prober a window uses.
pub fn real() -> Arc<dyn Prober> {
    Arc::new(LoginPath)
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// `binary` as a path (absolute, or containing `/`), else the first `PATH` entry holding it.
pub fn resolve(binary: &str, path_var: &str, exec: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if binary.is_empty() {
        return None;
    }
    if binary.contains('/') {
        let p = PathBuf::from(binary);
        return exec(&p).then_some(p);
    }
    path_var
        .split(':')
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(d).join(binary))
        .find(|p| exec(p))
}

/// The first version-looking word of `--version`'s output (`2.0.14 (Claude Code)` → `2.0.14`,
/// `codex-cli 0.46.0` → `0.46.0`).
pub fn parse_version(out: &str) -> Option<String> {
    let line = out.lines().map(str::trim).find(|l| !l.is_empty())?;
    line.split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')')
        .map(|w| w.trim_start_matches('v'))
        .find(|w| {
            let mut parts = w.split('.');
            let first = parts.next().unwrap_or("");
            !first.is_empty()
                && first.chars().all(|c| c.is_ascii_digit())
                && parts
                    .next()
                    .is_some_and(|p| p.starts_with(|c: char| c.is_ascii_digit()))
        })
        .map(str::to_owned)
}

/// Runs `path --version`, killed after `timeout`.
pub fn version_of(path: &Path, timeout: Duration) -> Option<String> {
    let mut child = Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    parse_version(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_on_path_and_absolute() {
        let have = |p: &Path| p == Path::new("/opt/b/claude") || p == Path::new("/x/codex");
        assert_eq!(
            resolve("claude", "/usr/bin::/opt/b", have),
            Some(PathBuf::from("/opt/b/claude"))
        );
        assert_eq!(resolve("/x/codex", "", have), Some("/x/codex".into()));
        assert_eq!(resolve("opencode", "/usr/bin:/opt/b", have), None);
        assert_eq!(resolve("", "/opt/b", have), None);
    }

    #[test]
    fn parses_versions() {
        let cases = [
            ("2.0.14 (Claude Code)\n", Some("2.0.14")),
            ("codex-cli 0.46.0", Some("0.46.0")),
            ("\nopencode v0.15.3\n", Some("0.15.3")),
            ("1.2", Some("1.2")),
            ("no version here", None),
            ("", None),
        ];
        for (out, want) in cases {
            assert_eq!(parse_version(out).as_deref(), want, "{out:?}");
        }
    }

    #[test]
    fn fixed_prober_and_details() {
        let f = Fixed(BTreeMap::from([(
            "claude".to_owned(),
            Detection::Installed {
                path: "/b/claude".into(),
                version: Some("2.0.14".into()),
            },
        )]));
        assert_eq!(f.probe("claude").detail(), "2.0.14");
        assert_eq!(f.probe("codex"), Detection::Missing);
        assert_eq!(Detection::Missing.detail(), "Not installed");
    }
}
