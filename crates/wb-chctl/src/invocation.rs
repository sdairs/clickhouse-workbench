//! One clickhousectl call: argv, cwd, env, secrets, timeout and how it is labelled in the log.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use crate::redact;
use crate::secret::Secret;

/// A token from the app's Cloud request budget (`wb_core::budget`, D-18), stamped on a Cloud
/// invocation just before it is spawned. A runner built with `RunnerConfig::require_budget`
/// refuses any `cloud …` invocation without one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BudgetTicket {
    /// Unique per budget.
    pub id: u64,
    /// The budget clock's time (seconds) when the token was granted.
    pub granted_at: f64,
    /// Time spent waiting for the token or a rate-limit pause.
    pub queued_ms: u64,
}

/// Default timeout for a read.
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Default timeout for a `mutating` invocation.
pub const MUTATING_TIMEOUT: Duration = Duration::from_secs(120);
/// The env var pinning clickhousectl's project root (0.6+), skipping parent discovery.
pub const PROJECT_DIR_ENV: &str = "CLICKHOUSECTL_PROJECT_DIR";

/// Whether `token` names the ClickHouse Cloud service command group: canonical `clickhouse`,
/// visible alias `ch` (clickhousectl 0.6+), or compatibility alias `service`.
pub fn is_cloud_clickhouse_group(token: &str) -> bool {
    matches!(token, "clickhouse" | "ch" | "service")
}

/// The subcommand verb (e.g. `"list"`, `"get"`, `"query"`) when `args` is a
/// `cloud clickhouse|ch|service <verb> …` command.
pub fn cloud_clickhouse_verb<S: AsRef<str>>(args: &[S]) -> Option<&str> {
    let [first, group, verb, ..] = args else {
        return None;
    };
    if first.as_ref() == "cloud" && is_cloud_clickhouse_group(group.as_ref()) {
        Some(verb.as_ref())
    } else {
        None
    }
}

/// A clickhousectl invocation. Build with [`Invocation::new`] and the builder methods.
///
/// Secrets never go in `args`: use `secret_env` or `stdin_secret` (SQL too). `secret_args` exists
/// only for commands with no env or stdin alternative.
#[derive(Clone, Default)]
pub struct Invocation {
    /// Arguments after the binary name.
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub secret_env: Vec<(String, Secret)>,
    /// Written to the child's stdin, which is then closed. Without it stdin is null.
    pub stdin_secret: Option<Secret>,
    /// `None` uses [`READ_TIMEOUT`] or [`MUTATING_TIMEOUT`].
    pub timeout: Option<Duration>,
    pub mutating: bool,
    /// Indexes into `args` redacted in every record, log and error.
    pub secret_args: Vec<usize>,
    /// A human label for the command log ("Start server dev").
    pub label: Option<String>,
    /// The target this acts on, as a `TargetId::key()` string.
    pub target: Option<String>,
    /// A background read (a poll or prefetch): the Cloud budget serves person-initiated reads and
    /// writes first (D-18).
    pub background: bool,
    /// Set by the Cloud budget when this invocation got its token.
    pub budget: Option<BudgetTicket>,
}

impl Invocation {
    pub fn new<I: IntoIterator<Item = S>, S: Into<String>>(args: I) -> Self {
        Self {
            args: args.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// Appends `--json`. The runner never relies on chctl's agent detection.
    pub fn json(mut self) -> Self {
        self.args.push("--json".to_owned());
        self
    }

    pub fn cwd(mut self, p: impl Into<PathBuf>) -> Self {
        self.cwd = Some(p.into());
        self
    }

    /// Sets [`PROJECT_DIR_ENV`] (`CLICKHOUSECTL_PROJECT_DIR`) for this invocation, cleanly
    /// alongside or independent of [`Self::cwd`]. Calling it again replaces the previous value.
    pub fn project_dir(mut self, p: impl Into<PathBuf>) -> Self {
        let dir: PathBuf = p.into();
        let value = dir.to_string_lossy().into_owned();
        self.env.retain(|(k, _)| k != PROJECT_DIR_ENV);
        self.env.push((PROJECT_DIR_ENV.to_owned(), value));
        self
    }

    pub fn env(mut self, k: &str, v: &str) -> Self {
        self.env.push((k.to_owned(), v.to_owned()));
        self
    }

    pub fn secret_env(mut self, k: &str, v: Secret) -> Self {
        self.secret_env.push((k.to_owned(), v));
        self
    }

    pub fn stdin_secret(mut self, v: Secret) -> Self {
        self.stdin_secret = Some(v);
        self
    }

    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = Some(d);
        self
    }

    pub fn mutating(mut self) -> Self {
        self.mutating = true;
        self
    }

    /// Marks `args[index]` as secret.
    pub fn secret_arg(mut self, index: usize) -> Self {
        self.secret_args.push(index);
        self
    }

    pub fn label(mut self, l: impl Into<String>) -> Self {
        self.label = Some(l.into());
        self
    }

    pub fn target(mut self, key: impl Into<String>) -> Self {
        self.target = Some(key.into());
        self
    }

    /// Marks a background read ([`Invocation::background`]).
    pub fn background(mut self) -> Self {
        self.background = true;
        self
    }

    /// Stamps the budget's token.
    pub fn with_ticket(mut self, t: BudgetTicket) -> Self {
        self.budget = Some(t);
        self
    }

    /// A `cloud …` command: it talks to the ClickHouse Cloud API and is budgeted (D-18).
    pub fn is_cloud(&self) -> bool {
        self.args.first().is_some_and(|a| a == "cloud")
    }

    /// A `cloud clickhouse …`, `cloud ch …`, or `cloud service …` command.
    pub fn is_cloud_clickhouse(&self) -> bool {
        let Some(group) = self.args.get(1) else {
            return false;
        };
        self.is_cloud() && is_cloud_clickhouse_group(group)
    }

    /// The subcommand verb of a `cloud clickhouse|ch|service <verb> …` invocation.
    pub fn cloud_clickhouse_subcommand(&self) -> Option<&str> {
        cloud_clickhouse_verb(&self.args)
    }

    /// The timeout that applies: the explicit one, else the read or mutating default.
    pub fn effective_timeout(&self) -> Duration {
        self.timeout.unwrap_or(if self.mutating {
            MUTATING_TIMEOUT
        } else {
            READ_TIMEOUT
        })
    }

    /// `args` with secrets redacted ([`redact::args`]).
    pub fn redacted_args(&self) -> Vec<String> {
        redact::args(&self.args, &self.secret_args)
    }

    /// Names of the invocation's own env entries, plain and secret.
    pub fn env_names(&self) -> Vec<String> {
        self.env
            .iter()
            .map(|(k, _)| k.clone())
            .chain(self.secret_env.iter().map(|(k, _)| k.clone()))
            .collect()
    }

    /// `NAME=value` for plain env and `NAME=<redacted>` for secret env.
    pub fn env_display(&self) -> Vec<String> {
        self.env
            .iter()
            .map(|(k, v)| redact::env_entry(k, Some(v)))
            .chain(
                self.secret_env
                    .iter()
                    .map(|(k, _)| redact::env_entry(k, None)),
            )
            .collect()
    }

    /// The command as a shell line: redacted, shell-quoted, starting with `clickhousectl`.
    pub fn display(&self) -> String {
        std::iter::once("clickhousectl".to_owned())
            .chain(self.redacted_args().iter().map(|a| shell_quote(a)))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl fmt::Debug for Invocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Invocation")
            .field("args", &self.redacted_args())
            .field("cwd", &self.cwd)
            .field("env", &self.env_display())
            .field("stdin_secret", &self.stdin_secret)
            .field("timeout", &self.timeout)
            .field("mutating", &self.mutating)
            .field("label", &self.label)
            .field("target", &self.target)
            .field("background", &self.background)
            .field("budget", &self.budget)
            .finish()
    }
}

/// POSIX single-quoting where needed.
pub fn shell_quote(s: &str) -> String {
    let safe = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,@%+".contains(c));
    if safe {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    const SENTINEL: &str = "wb-sentinel-secret";

    #[test]
    fn display_redacts_and_quotes() {
        let inv = Invocation::new([
            "cloud",
            "auth",
            "login",
            "--api-key",
            "kid",
            "--api-secret",
            SENTINEL,
        ])
        .json();
        assert_eq!(
            inv.display(),
            "clickhousectl cloud auth login --api-key '<redacted>' --api-secret '<redacted>' --json"
        );
    }

    #[test]
    fn display_and_debug_never_hold_secrets() {
        let inv = Invocation::new(["x", SENTINEL, "it's"])
            .secret_arg(1)
            .secret_env("CLICKHOUSE_CLOUD_API_SECRET", Secret::from(SENTINEL))
            .stdin_secret(Secret::from(SENTINEL))
            .env("PLAIN", "v");
        let shown = format!("{} {:?} {:?}", inv.display(), inv, inv.env_display());
        assert!(!shown.contains(SENTINEL), "{shown}");
        assert!(inv.display().ends_with(r"'<redacted>' 'it'\''s'"));
        assert_eq!(
            inv.env_display(),
            ["PLAIN=v", "CLICKHOUSE_CLOUD_API_SECRET=<redacted>"]
        );
        assert_eq!(inv.env_names(), ["PLAIN", "CLICKHOUSE_CLOUD_API_SECRET"]);
    }

    #[test]
    fn timeouts_default_by_kind() {
        assert_eq!(Invocation::new(["a"]).effective_timeout(), READ_TIMEOUT);
        assert_eq!(
            Invocation::new(["a"]).mutating().effective_timeout(),
            MUTATING_TIMEOUT
        );
        assert_eq!(
            Invocation::new(["a"])
                .timeout(Duration::from_millis(5))
                .effective_timeout(),
            Duration::from_millis(5)
        );
    }

    #[test]
    fn project_dir_sets_env_cleanly_with_or_without_cwd() {
        let without_cwd = Invocation::new(["local", "clickhouse", "list"])
            .project_dir(PathBuf::from("/fixture/acme"));
        assert_eq!(without_cwd.cwd, None);
        assert_eq!(
            without_cwd.env,
            [(PROJECT_DIR_ENV.to_owned(), "/fixture/acme".to_owned())]
        );
        assert_eq!(without_cwd.env_names(), [PROJECT_DIR_ENV]);
        assert_eq!(
            without_cwd.env_display(),
            ["CLICKHOUSECTL_PROJECT_DIR=/fixture/acme"]
        );

        let with_cwd = Invocation::new(["cloud", "use"])
            .cwd("/other/dir")
            .project_dir(PathBuf::from("/fixture/first"))
            .project_dir(PathBuf::from("/fixture/second"));
        assert_eq!(with_cwd.cwd, Some(PathBuf::from("/other/dir")));
        assert_eq!(
            with_cwd.env,
            [(PROJECT_DIR_ENV.to_owned(), "/fixture/second".to_owned())]
        );
    }

    #[test]
    fn cloud_clickhouse_classification_recognizes_all_spellings() {
        for group in ["clickhouse", "ch", "service"] {
            assert!(is_cloud_clickhouse_group(group), "{group}");
            let inv = Invocation::new(["cloud", group, "list", "--json"]);
            assert!(inv.is_cloud(), "{group}");
            assert!(inv.is_cloud_clickhouse(), "{group}");
            assert_eq!(inv.cloud_clickhouse_subcommand(), Some("list"), "{group}");
            let args = ["cloud", group, "get"];
            let verb = cloud_clickhouse_verb(&args);
            assert_eq!(verb, Some("get"));
        }

        let no_verb = Invocation::new(["cloud", "clickhouse"]);
        assert!(no_verb.is_cloud_clickhouse());
        assert_eq!(no_verb.cloud_clickhouse_subcommand(), None);

        for non_match in [
            &["cloud", "postgres", "list"][..],
            &["cloud", "org", "list"],
            &["cloud", "use"],
            &["local", "clickhouse", "list"],
            &["local", "ch", "list"],
            &["cloud"],
        ] {
            let inv = Invocation::new(non_match.iter().copied());
            assert!(!inv.is_cloud_clickhouse(), "{non_match:?}");
            assert_eq!(inv.cloud_clickhouse_subcommand(), None, "{non_match:?}");
            assert_eq!(cloud_clickhouse_verb(non_match), None, "{non_match:?}");
        }
    }
}
