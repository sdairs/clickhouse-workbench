//! Terminal profiles (WB-042): what a new session runs. Built-ins are *Login shell* (`$SHELL -l`,
//! the default) and, on a real machine, *zsh* / *bash* / *fish* when `/etc/shells` lists them and
//! they exist; people add their own in `settings.toml`; WB-045 registers agent harnesses into the
//! same [`ProfileRegistry`].
//!
//! ```toml
//! [[terminal.profiles]]
//! id = "psql"            # no "/"
//! name = "psql (local)"
//! program = "psql"       # empty or absent: the login shell itself
//! args = ["-h", "localhost"]
//! env = { PGUSER = "dev" }
//! cwd = "project"        # "project" (default), "home", or an absolute path
//! kind = "shell"         # or "agent"
//! ```
//!
//! Every session starts through the login shell ([`spawn_spec`]): `$SHELL -l` for the login
//! profile, `$SHELL -l -c 'exec <program> <args>'` for the rest, so a Finder-launched app's
//! sessions still get the person's PATH.

use std::path::{Path, PathBuf};

use wb_chctl::invocation::shell_quote;
use wb_term::SpawnSpec;

/// A profile's id: unique, never containing `/` (it is part of `terminal/profile/<id>`).
#[derive(
    Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct ProfileId(pub String);

impl ProfileId {
    pub fn new(id: impl Into<String>) -> ProfileId {
        ProfileId(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The built-in login shell's id.
pub const LOGIN: &str = "login";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProfileKind {
    /// A shell: restored tabs start again when first shown; idle at its prompt it closes
    /// without asking.
    #[default]
    Shell,
    /// An agent harness (WB-045): never started by itself after a restart, and always
    /// "running" while its process lives.
    Agent,
}

/// Where a new session of the profile starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CwdRule {
    /// The selected local target's project, else the active project, else `$HOME`.
    #[default]
    Project,
    Home,
    Fixed(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalProfile {
    pub id: ProfileId,
    pub name: String,
    /// What to exec; empty runs the login shell itself (`$SHELL -l`).
    pub program: String,
    pub args: Vec<String>,
    /// Set in the session's environment.
    pub env: Vec<(String, String)>,
    pub cwd_rule: CwdRule,
    /// A short glyph name for menus (unused by the built-ins).
    pub icon: Option<String>,
    pub kind: ProfileKind,
}

impl TerminalProfile {
    /// The login shell profile.
    pub fn login() -> TerminalProfile {
        TerminalProfile {
            id: ProfileId::new(LOGIN),
            name: "Login shell".to_owned(),
            program: String::new(),
            args: Vec::new(),
            env: Vec::new(),
            cwd_rule: CwdRule::Project,
            icon: None,
            kind: ProfileKind::Shell,
        }
    }

    /// A shell found in `/etc/shells`: `zsh`, `bash` or `fish`.
    pub fn shell(name: &str, path: &Path) -> TerminalProfile {
        TerminalProfile {
            id: ProfileId::new(name),
            name: name.to_owned(),
            program: path.to_string_lossy().into_owned(),
            ..TerminalProfile::login()
        }
    }

    /// The program's file name (`claude`), or the login shell's for the login profile: what a
    /// close confirmation calls the process when it can't read the foreground one.
    pub fn program_name(&self, shell: &Path) -> String {
        let p = if self.program.is_empty() {
            shell.to_string_lossy().into_owned()
        } else {
            self.program.clone()
        };
        Path::new(&p)
            .file_name()
            .map_or(p.clone(), |n| n.to_string_lossy().into_owned())
    }
}

/// Built-ins, then settings, then registered profiles (WB-045). A later profile with an id
/// already listed replaces it in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileRegistry {
    profiles: Vec<TerminalProfile>,
}

impl Default for ProfileRegistry {
    /// The login shell only: deterministic for scenes and tests. [`ProfileRegistry::detect`]
    /// adds the machine's shells.
    fn default() -> Self {
        ProfileRegistry {
            profiles: vec![TerminalProfile::login()],
        }
    }
}

impl ProfileRegistry {
    /// The login shell plus `zsh`, `bash` and `fish` where `etc_shells` lists them and they
    /// exist.
    pub fn with_shells(etc_shells: &str, exists: impl Fn(&Path) -> bool) -> ProfileRegistry {
        let mut r = ProfileRegistry::default();
        for name in ["zsh", "bash", "fish"] {
            let found = etc_shells
                .lines()
                .map(str::trim)
                .filter(|l| !l.starts_with('#') && !l.is_empty())
                .map(Path::new)
                .find(|p| p.file_name().is_some_and(|n| n == name) && exists(p));
            if let Some(p) = found {
                r.register(TerminalProfile::shell(name, p));
            }
        }
        r
    }

    /// [`ProfileRegistry::with_shells`] over this machine's `/etc/shells`.
    pub fn detect() -> ProfileRegistry {
        let shells = std::fs::read_to_string("/etc/shells").unwrap_or_default();
        ProfileRegistry::with_shells(&shells, Path::exists)
    }

    /// Adds `p`, replacing a profile with the same id where it stands.
    pub fn register(&mut self, p: TerminalProfile) {
        match self.profiles.iter_mut().find(|q| q.id == p.id) {
            Some(q) => *q = p,
            None => self.profiles.push(p),
        }
    }

    pub fn list(&self) -> &[TerminalProfile] {
        &self.profiles
    }

    pub fn get(&self, id: &ProfileId) -> Option<&TerminalProfile> {
        self.profiles.iter().find(|p| &p.id == id)
    }

    /// The profile ⌃⇧\` and ⌘T start.
    pub fn default_id(&self) -> ProfileId {
        ProfileId::new(LOGIN)
    }

    /// Adds `[[terminal.profiles]]` from `settings.toml`'s `extra` table; returns why entries
    /// were skipped.
    pub fn add_settings(&mut self, extra: &toml::Table) -> Vec<String> {
        let mut skipped = Vec::new();
        let Some(list) = extra
            .get("terminal")
            .and_then(|t| t.get("profiles"))
            .and_then(|p| p.as_array())
        else {
            return skipped;
        };
        for (i, v) in list.iter().enumerate() {
            match from_toml(v) {
                Ok(p) => self.register(p),
                Err(e) => skipped.push(format!("terminal.profiles[{i}]: {e}")),
            }
        }
        skipped
    }
}

fn from_toml(v: &toml::Value) -> Result<TerminalProfile, String> {
    let t = v.as_table().ok_or("not a table")?;
    let s = |k: &str| t.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    let id = s("id").ok_or("no id")?;
    if id.is_empty() || id.contains('/') {
        return Err(format!("bad id {id:?}"));
    }
    let args = match t.get("args") {
        None => Vec::new(),
        Some(a) => a
            .as_array()
            .ok_or("args is not a list")?
            .iter()
            .map(|x| x.as_str().map(str::to_owned).ok_or("args must be strings"))
            .collect::<Result<_, _>>()?,
    };
    let env = match t.get("env") {
        None => Vec::new(),
        Some(e) => e
            .as_table()
            .ok_or("env is not a table")?
            .iter()
            .map(|(k, v)| {
                v.as_str()
                    .map(|v| (k.clone(), v.to_owned()))
                    .ok_or("env values must be strings")
            })
            .collect::<Result<_, _>>()?,
    };
    let cwd_rule = match s("cwd").as_deref() {
        None | Some("project") => CwdRule::Project,
        Some("home") => CwdRule::Home,
        Some(p) if Path::new(p).is_absolute() => CwdRule::Fixed(PathBuf::from(p)),
        Some(p) => {
            return Err(format!(
                "cwd {p:?} is not project, home or an absolute path"
            ));
        }
    };
    let kind = match s("kind").as_deref() {
        None | Some("shell") => ProfileKind::Shell,
        Some("agent") => ProfileKind::Agent,
        Some(k) => return Err(format!("unknown kind {k:?}")),
    };
    Ok(TerminalProfile {
        name: s("name").unwrap_or_else(|| id.clone()),
        id: ProfileId(id),
        program: s("program").unwrap_or_default(),
        args,
        env,
        cwd_rule,
        icon: s("icon"),
        kind,
    })
}

/// How `p` starts in `cwd` through the login shell `shell`, with `env` added (the session's
/// ids) after the profile's own.
pub fn spawn_spec(
    p: &TerminalProfile,
    shell: &Path,
    cwd: &Path,
    env: &[(String, String)],
) -> SpawnSpec {
    let args = if p.program.is_empty() {
        vec!["-l".to_owned()]
    } else {
        let mut cmd = format!("exec {}", shell_quote(&p.program));
        for a in &p.args {
            cmd.push(' ');
            cmd.push_str(&shell_quote(a));
        }
        vec!["-l".to_owned(), "-c".to_owned(), cmd]
    };
    let mut all = p.env.clone();
    all.extend(env.iter().cloned());
    SpawnSpec {
        program: shell.to_path_buf(),
        args,
        cwd: cwd.to_path_buf(),
        env: all,
        env_remove: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shells_come_from_etc_shells_when_present() {
        let etc = "# comment\n/bin/bash\n/bin/zsh\n/usr/local/bin/fish\n/bin/sh\n";
        let r = ProfileRegistry::with_shells(etc, |p| p != Path::new("/usr/local/bin/fish"));
        let ids: Vec<&str> = r.list().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["login", "zsh", "bash"]);
        assert_eq!(
            r.get(&ProfileId::new("zsh")).map(|p| p.program.as_str()),
            Some("/bin/zsh")
        );
        assert_eq!(r.default_id().as_str(), LOGIN);
    }

    #[test]
    fn settings_profiles_parse_and_bad_ones_are_skipped() {
        let extra: toml::Table = toml::from_str(
            r#"
            [[terminal.profiles]]
            id = "psql"
            name = "psql (local)"
            program = "psql"
            args = ["-h", "localhost"]
            env = { PGUSER = "dev" }
            cwd = "home"

            [[terminal.profiles]]
            id = "bad/id"

            [[terminal.profiles]]
            id = "agent-x"
            program = "agent-x"
            kind = "agent"
            cwd = "/srv"
            "#,
        )
        .unwrap_or_else(|e| panic!("toml: {e}"));
        let mut r = ProfileRegistry::default();
        let skipped = r.add_settings(&extra);
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        let psql = r
            .get(&ProfileId::new("psql"))
            .cloned()
            .unwrap_or_else(TerminalProfile::login);
        assert_eq!(psql.name, "psql (local)");
        assert_eq!(psql.args, ["-h", "localhost"]);
        assert_eq!(psql.env, [("PGUSER".to_owned(), "dev".to_owned())]);
        assert_eq!(psql.cwd_rule, CwdRule::Home);
        let agent = r
            .get(&ProfileId::new("agent-x"))
            .map(|p| (p.kind, p.cwd_rule.clone()));
        assert_eq!(
            agent,
            Some((ProfileKind::Agent, CwdRule::Fixed("/srv".into())))
        );
        // Registering again replaces in place.
        r.register(TerminalProfile {
            name: "renamed".into(),
            ..psql
        });
        assert_eq!(r.list().len(), 3);
        assert_eq!(r.list()[1].name, "renamed");
    }

    #[test]
    fn every_session_starts_through_the_login_shell() {
        let shell = Path::new("/bin/zsh");
        let env = [("CLICKHOUSECTL_SESSION".to_owned(), "s1".to_owned())];
        let login = spawn_spec(&TerminalProfile::login(), shell, Path::new("/w"), &env);
        assert_eq!(login.program, PathBuf::from("/bin/zsh"));
        assert_eq!(login.args, ["-l"]);
        assert_eq!(login.cwd, PathBuf::from("/w"));
        assert_eq!(login.env, env);
        let p = TerminalProfile {
            program: "claude".into(),
            args: vec!["--mcp-config".into(), "a b.json".into()],
            env: vec![("X".into(), "1".into())],
            ..TerminalProfile::login()
        };
        let spec = spawn_spec(&p, shell, Path::new("/w"), &env);
        assert_eq!(
            spec.args,
            ["-l", "-c", "exec claude --mcp-config 'a b.json'"]
        );
        assert_eq!(spec.env[0], ("X".to_owned(), "1".to_owned()));
        assert_eq!(p.program_name(shell), "claude");
        assert_eq!(TerminalProfile::login().program_name(shell), "zsh");
    }
}
