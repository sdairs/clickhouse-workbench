//! The login shell's environment (WB-042): a Finder-launched app inherits launchd's bare
//! environment, so tools the person installed (Homebrew, `~/.local/bin`) aren't on its PATH.
//! [`login_env`] asks the person's login shell once, the way Zed does: `$SHELL -l -i -c` printing
//! a sentinel line and then `env -0`. Banners and rc-file noise before the sentinel are ignored.
//! On a timeout or a failure it falls back to the app's own environment with
//! `/opt/homebrew/bin` and `/usr/local/bin` appended to PATH.
//!
//! Dock sessions don't need it (each one starts through the login shell itself); WB-045's agent
//! detection and WB-050's chctl lookup do.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// The line printed before the environment, so anything an rc file prints is skipped.
pub const SENTINEL: &str = "__CHWB_LOGIN_ENV__";

/// Directories appended to the fallback PATH when missing.
pub const FALLBACK_PATH: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];

/// The login shell: `$SHELL`, else `/bin/zsh`.
pub fn login_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/bin/zsh"))
}

/// The login shell's environment, or the fallback after `timeout`.
pub fn login_env(timeout: Duration) -> Vec<(String, String)> {
    login_env_with(&login_shell(), timeout).unwrap_or_else(|| fallback(std::env::vars()))
}

/// [`login_env`] with a 2 s timeout, captured once per process.
pub fn cached() -> &'static [(String, String)] {
    static ENV: OnceLock<Vec<(String, String)>> = OnceLock::new();
    ENV.get_or_init(|| login_env(Duration::from_secs(2)))
}

/// Runs `shell -l -i -c` and parses its environment; `None` if it fails, prints no sentinel or
/// takes longer than `timeout` (it is killed then).
pub fn login_env_with(shell: &Path, timeout: Duration) -> Option<Vec<(String, String)>> {
    let script = format!("printf '%s\\n' {SENTINEL}; exec env -0");
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("wb-term-login-env".into())
        .spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            let _ = tx.send(buf);
        })
        .ok()?;
    match rx.recv_timeout(timeout) {
        Ok(out) => {
            let _ = child.wait();
            parse(&out)
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

/// The `env -0` records after the sentinel line; `None` without a sentinel.
pub fn parse(out: &[u8]) -> Option<Vec<(String, String)>> {
    let marker = format!("{SENTINEL}\n");
    let at = out
        .windows(marker.len())
        .position(|w| w == marker.as_bytes())?;
    let body = &out[at + marker.len()..];
    let env = body
        .split(|&b| b == 0)
        .filter(|r| !r.is_empty())
        .filter_map(|r| {
            let r = String::from_utf8_lossy(r);
            let (k, v) = r.split_once('=')?;
            (!k.is_empty()).then(|| (k.to_owned(), v.to_owned()))
        })
        .collect();
    Some(env)
}

/// `inherited` with [`FALLBACK_PATH`] appended to PATH where missing.
pub fn fallback(inherited: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = inherited.into_iter().collect();
    let path = env
        .iter()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let mut parts: Vec<&str> = path.split(':').filter(|p| !p.is_empty()).collect();
    for extra in FALLBACK_PATH {
        if !parts.contains(extra) {
            parts.push(extra);
        }
    }
    let joined = parts.join(":");
    env.retain(|(k, _)| k != "PATH");
    env.push(("PATH".to_owned(), joined));
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(env: &'a [(String, String)], k: &str) -> Option<&'a str> {
        env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn parses_after_the_sentinel_only() {
        let out =
            format!("Welcome!\nPATH=/banner\n{SENTINEL}\nPATH=/a:/b\0HOME=/h\0EMPTY=\0X=1=2\0");
        let env = parse(out.as_bytes()).unwrap_or_default();
        assert_eq!(get(&env, "PATH"), Some("/a:/b"));
        assert_eq!(get(&env, "HOME"), Some("/h"));
        assert_eq!(get(&env, "EMPTY"), Some(""));
        assert_eq!(get(&env, "X"), Some("1=2"));
        assert_eq!(env.len(), 4);
        assert!(parse(b"no marker\0PATH=/x\0").is_none());
    }

    #[test]
    fn fallback_appends_the_usual_dirs_once() {
        let env = fallback([("PATH".to_owned(), "/usr/bin:/usr/local/bin".to_owned())]);
        assert_eq!(
            get(&env, "PATH"),
            Some("/usr/bin:/usr/local/bin:/opt/homebrew/bin")
        );
        let env = fallback(Vec::new());
        assert_eq!(get(&env, "PATH"), Some("/opt/homebrew/bin:/usr/local/bin"));
    }

    #[cfg(unix)]
    #[test]
    fn a_real_sh_reports_its_environment() {
        let env = login_env_with(Path::new("/bin/sh"), Duration::from_secs(10))
            .unwrap_or_else(|| panic!("/bin/sh printed no environment"));
        assert!(get(&env, "PATH").is_some_and(|p| !p.is_empty()), "{env:?}");
    }

    #[test]
    fn a_missing_shell_gives_none_and_login_env_falls_back() {
        assert!(login_env_with(Path::new("/nonexistent/shell"), Duration::from_secs(1)).is_none());
    }
}
