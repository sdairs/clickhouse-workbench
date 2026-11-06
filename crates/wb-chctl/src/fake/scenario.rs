//! Scenario files: argv patterns mapped to fixture responses (WB-005).
//!
//! Paths inside a scenario are relative to `workbench/fixtures/`, the parent of the scenario's
//! own directory. Unknown top-level tables are ignored so other fakes can share the file;
//! unknown keys inside a `[[rule]]` are errors, so a typo never silently changes an answer.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use super::pattern::Pattern;

/// A loaded scenario: every fixture is read into memory, so answering never touches the disk.
#[derive(Clone, Debug)]
pub struct Scenario {
    pub name: String,
    /// What `FakeChctl::version()` reports.
    pub chctl_version: semver::Version,
    pub initial_flags: Vec<String>,
    /// First match wins, in file order.
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub argv: Vec<Pattern>,
    /// Glob on the invocation's cwd; a rule with one never matches an invocation without a cwd.
    pub cwd: Option<String>,
    /// `NAME = "glob"` on the invocation's own env (plain or secret); every entry must match.
    pub env: BTreeMap<String, String>,
    /// Only while this flag is set.
    pub when: Option<String>,
    /// Flags set when this rule answers.
    pub set: Vec<String>,
    /// Each step and how many calls it answers (`None` = 1). The last step repeats forever.
    pub responses: Vec<(Response, Option<u32>)>,
}

/// One answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub stdout: String,
    pub stderr: String,
    pub exit: i32,
    pub delay: Duration,
    /// Never answers: `run` waits out the invocation's timeout; `respond_now` gives `Timeout`.
    pub hang: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ScenarioError {
    #[error("could not read scenario: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid scenario TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("scenario references a missing fixture: {}", .0.display())]
    MissingFixture(PathBuf),
    #[error("bad argv pattern: {0}")]
    BadPattern(String),
    /// A rule that parses but cannot be answered (both `stdout` and `stdout_inline`, an empty
    /// `sequence`, `times = 0`, …).
    #[error("invalid rule: {0}")]
    Invalid(String),
}

impl Scenario {
    /// Loads `path`, reading fixtures relative to the parent of its directory.
    pub fn load(path: &Path) -> Result<Scenario, ScenarioError> {
        let text = std::fs::read_to_string(path)?;
        let dir = path.parent().unwrap_or(Path::new("."));
        Self::parse(&text, dir.parent().unwrap_or(dir))
    }

    /// Parses scenario text with fixture paths relative to `fixtures_root`.
    pub fn parse(text: &str, fixtures_root: &Path) -> Result<Scenario, ScenarioError> {
        let raw: RawScenario = toml::from_str(text)?;
        let rules = raw
            .rule
            .into_iter()
            .enumerate()
            .map(|(i, r)| r.build(i, fixtures_root))
            .collect::<Result<_, _>>()?;
        Ok(Scenario {
            name: raw.name,
            chctl_version: raw.chctl_version,
            initial_flags: raw.initial_flags,
            rules,
        })
    }
}

#[derive(Deserialize)]
struct RawScenario {
    name: String,
    chctl_version: semver::Version,
    #[serde(default)]
    initial_flags: Vec<String>,
    #[serde(default)]
    rule: Vec<RawRule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    argv: Vec<String>,
    cwd: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    when: Option<String>,
    #[serde(default)]
    set: Vec<String>,
    sequence: Option<Vec<RawStep>>,
    stdout: Option<String>,
    stdout_inline: Option<String>,
    stderr: Option<String>,
    stderr_inline: Option<String>,
    exit: Option<i32>,
    delay_ms: Option<u64>,
    hang: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    stdout: Option<String>,
    stdout_inline: Option<String>,
    stderr: Option<String>,
    stderr_inline: Option<String>,
    exit: Option<i32>,
    delay_ms: Option<u64>,
    hang: Option<bool>,
    times: Option<u32>,
}

impl RawRule {
    fn build(self, index: usize, root: &Path) -> Result<Rule, ScenarioError> {
        let argv = Pattern::parse_argv(&self.argv)
            .map_err(|e| ScenarioError::BadPattern(format!("rule {index}: {e}")))?;
        let inline = RawStep {
            stdout: self.stdout,
            stdout_inline: self.stdout_inline,
            stderr: self.stderr,
            stderr_inline: self.stderr_inline,
            exit: self.exit,
            delay_ms: self.delay_ms,
            hang: self.hang,
            times: None,
        };
        let has_inline = inline.stdout.is_some()
            || inline.stdout_inline.is_some()
            || inline.stderr.is_some()
            || inline.stderr_inline.is_some()
            || inline.exit.is_some()
            || inline.delay_ms.is_some()
            || inline.hang.is_some();
        let steps = match self.sequence {
            Some(_) if has_inline => {
                return Err(ScenarioError::Invalid(format!(
                    "rule {index}: give either `sequence` or a response, not both"
                )));
            }
            Some(seq) if seq.is_empty() => {
                return Err(ScenarioError::Invalid(format!(
                    "rule {index}: `sequence` is empty"
                )));
            }
            Some(seq) => seq,
            None => vec![inline],
        };
        let responses = steps
            .into_iter()
            .map(|s| s.build(index, root))
            .collect::<Result<_, _>>()?;
        Ok(Rule {
            argv,
            cwd: self.cwd,
            env: self.env,
            when: self.when,
            set: self.set,
            responses,
        })
    }
}

impl RawStep {
    fn build(self, index: usize, root: &Path) -> Result<(Response, Option<u32>), ScenarioError> {
        if self.times == Some(0) {
            return Err(ScenarioError::Invalid(format!(
                "rule {index}: `times` must be at least 1"
            )));
        }
        let stdout = text(index, "stdout", self.stdout, self.stdout_inline, root)?;
        let stderr = text(index, "stderr", self.stderr, self.stderr_inline, root)?;
        Ok((
            Response {
                stdout,
                stderr,
                exit: self.exit.unwrap_or(0),
                delay: Duration::from_millis(self.delay_ms.unwrap_or(0)),
                hang: self.hang.unwrap_or(false),
            },
            self.times,
        ))
    }
}

/// A fixture file's contents or the inline text; at most one of them.
fn text(
    index: usize,
    what: &str,
    file: Option<String>,
    inline: Option<String>,
    root: &Path,
) -> Result<String, ScenarioError> {
    match (file, inline) {
        (Some(_), Some(_)) => Err(ScenarioError::Invalid(format!(
            "rule {index}: give `{what}` or `{what}_inline`, not both"
        ))),
        (None, inline) => Ok(inline.unwrap_or_default()),
        (Some(f), None) => {
            let path = root.join(f);
            std::fs::read_to_string(&path).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => ScenarioError::MissingFixture(path),
                _ => ScenarioError::Io(e),
            })
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Scenario, ScenarioError> {
        Scenario::parse(text, Path::new("/nonexistent"))
    }

    #[test]
    fn parses_rules_and_ignores_unknown_tables() {
        let s = parse(
            r#"
            name = "t"
            chctl_version = "0.5.0"
            initial_flags = ["a"]
            [[rule]]
            argv = ["x", "*", "**"]
            stdout_inline = "out"
            exit = 1
            delay_ms = 5
            [[rule]]
            argv = ["y"]
            sequence = [ { stdout_inline = "1", times = 2 }, { hang = true } ]
            [[query]]
            sql = "SELECT 1"
            "#,
        )
        .unwrap();
        assert_eq!(s.chctl_version, semver::Version::new(0, 5, 0));
        assert_eq!(s.initial_flags, ["a"]);
        assert_eq!(s.rules.len(), 2);
        let (r, times) = &s.rules[0].responses[0];
        assert_eq!((r.stdout.as_str(), r.exit, times), ("out", 1, &None));
        assert_eq!(r.delay, Duration::from_millis(5));
        assert_eq!(s.rules[1].responses[0].1, Some(2));
        assert!(s.rules[1].responses[1].0.hang);
    }

    #[test]
    fn rejects_bad_rules() {
        let base = "name = \"t\"\nchctl_version = \"0.5.0\"\n[[rule]]\n";
        let bad = [
            "argv = [\"**\", \"x\"]",
            "argv = [\"x\"]\nstdout_inline = \"a\"\nsequence = [ {} ]",
            "argv = [\"x\"]\nsequence = []",
            "argv = [\"x\"]\nsequence = [ { times = 0 } ]",
            "argv = [\"x\"]\nstdout = \"a\"\nstdout_inline = \"a\"",
            "argv = [\"x\"]\nstdot = \"typo\"",
            "argv = [\"x\"]\nstdout = \"chctl/nope.json\"",
        ];
        for b in bad {
            assert!(parse(&format!("{base}{b}")).is_err(), "{b}");
        }
        assert!(matches!(
            parse(&format!("{base}{}", bad[6])),
            Err(ScenarioError::MissingFixture(_))
        ));
        assert!(matches!(
            parse(&format!("{base}{}", bad[0])),
            Err(ScenarioError::BadPattern(_))
        ));
    }
}
