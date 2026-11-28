//! Argv patterns and the glob used for `cwd` and `env` in scenario rules.

/// One argv token pattern. `*` is one token, `**` any tail (zero or more tokens, last only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pattern {
    Exact(String),
    /// `*`: exactly one token.
    One,
    /// `**`: any number of remaining tokens.
    Tail,
}

impl Pattern {
    /// Parses a rule's `argv`. `**` anywhere but last is an error, as is an empty pattern.
    pub fn parse_argv(tokens: &[String]) -> Result<Vec<Pattern>, String> {
        if tokens.is_empty() {
            return Err("argv is empty".to_owned());
        }
        let last = tokens.len() - 1;
        tokens
            .iter()
            .enumerate()
            .map(|(i, t)| match t.as_str() {
                "*" => Ok(Pattern::One),
                "**" if i == last => Ok(Pattern::Tail),
                "**" => Err(format!("`**` must be the last token in {tokens:?}")),
                _ => Ok(Pattern::Exact(t.clone())),
            })
            .collect()
    }

    /// The pattern as written in a scenario.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Exact(s) => s,
            Self::One => "*",
            Self::Tail => "**",
        }
    }
}

/// Whether `args` match `pattern`. Tokens compare exactly; `--json` is a normal token.
///
/// For `cloud <group> …`, `clickhouse`, `ch` and `service` match each other (matching
/// clickhousectl 0.6+'s canonical name, visible alias and hidden compatibility alias).
pub fn argv_matches(pattern: &[Pattern], args: &[String]) -> bool {
    let is_cloud = matches!(pattern.first(), Some(Pattern::Exact(t)) if t == "cloud")
        && args.first().map(String::as_str) == Some("cloud");
    let mut i = 0;
    for p in pattern {
        match p {
            Pattern::Tail => return true,
            Pattern::One if i < args.len() => i += 1,
            Pattern::Exact(t) if token_matches(is_cloud, i, t, args.get(i)) => i += 1,
            _ => return false,
        }
    }
    i == args.len()
}

fn token_matches(is_cloud: bool, index: usize, expected: &str, actual: Option<&String>) -> bool {
    let Some(actual) = actual else {
        return false;
    };
    if actual == expected {
        return true;
    }
    index == 1
        && is_cloud
        && crate::invocation::is_cloud_clickhouse_group(expected)
        && crate::invocation::is_cloud_clickhouse_group(actual)
}

/// Shell-style glob over a whole string: `*` matches any run of characters (`/` included), `?`
/// one character, everything else itself.
pub fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    // The last `*` seen and the text position it was tried at, for backtracking.
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(&c) if c == '?' || c == t[ti] => {
                pi += 1;
                ti += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    pi = sp + 1;
                    ti = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    fn pat(v: &[&str]) -> Vec<Pattern> {
        Pattern::parse_argv(&s(v)).unwrap()
    }

    #[test]
    fn argv_patterns() {
        let p = pat(&["cloud", "service", "get", "*", "**"]);
        assert!(argv_matches(&p, &s(&["cloud", "service", "get", "id"])));
        assert!(argv_matches(
            &p,
            &s(&["cloud", "service", "get", "id", "--org-id", "o", "--json"])
        ));
        assert!(!argv_matches(&p, &s(&["cloud", "service", "get"])));
        let exact = pat(&["local", "list", "--json"]);
        assert!(argv_matches(&exact, &s(&["local", "list", "--json"])));
        assert!(!argv_matches(&exact, &s(&["local", "list"])));
        assert!(!argv_matches(&exact, &s(&["local", "list", "--json", "x"])));
        assert!(Pattern::parse_argv(&s(&["**", "x"])).is_err());
        assert!(Pattern::parse_argv(&[]).is_err());
    }

    #[test]
    fn cloud_clickhouse_aliases_match_each_other_only_in_cloud_group_position() {
        for rule_group in ["service", "clickhouse", "ch"] {
            let p = pat(&["cloud", rule_group, "get", "*", "**"]);
            for call_group in ["service", "clickhouse", "ch"] {
                assert!(
                    argv_matches(&p, &s(&["cloud", call_group, "get", "svc-1", "--json"])),
                    "rule {rule_group} vs call {call_group}"
                );
            }
            assert!(!argv_matches(
                &p,
                &s(&["cloud", "postgres", "get", "svc-1", "--json"])
            ));
        }

        // Local clickhouse does not alias `service`, and later positional tokens stay exact.
        let local = pat(&["local", "clickhouse", "list"]);
        assert!(!argv_matches(&local, &s(&["local", "service", "list"])));
        let named = pat(&["cloud", "service", "get", "service"]);
        assert!(argv_matches(
            &named,
            &s(&["cloud", "clickhouse", "get", "service"])
        ));
        assert!(!argv_matches(
            &named,
            &s(&["cloud", "clickhouse", "get", "clickhouse"])
        ));
    }

    #[test]
    fn globs() {
        assert!(glob("*/acme", "/home/user/acme"));
        assert!(!glob("*/acme", "/home/user/acme/sub"));
        assert!(glob("*", ""));
        assert!(glob("a?c*", "abcdef"));
        assert!(glob("a*b*c", "axxbyyc"));
        assert!(!glob("a*b*c", "axxbyy"));
        assert!(glob("exact", "exact"));
        assert!(!glob("exact", "exactly"));
    }
}
