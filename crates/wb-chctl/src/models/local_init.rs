//! `local init --json` (cwd = the project): `{ "paths": [...] }`, only the paths this run created
//! (relative to the project, directories with a trailing `/`). Empty when the project was already
//! initialized: the command is idempotent. Errors come as the usual envelope (`io_error`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LocalInit {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl LocalInit {
    /// Nothing was created: the project was already initialized.
    pub fn already(&self) -> bool {
        self.paths.is_empty()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> LocalInit {
        let path = crate::fake::fixtures_dir().join("chctl").join(name);
        let src = std::fs::read_to_string(&path).expect("read fixture");
        crate::decode(&src).expect("decode")
    }

    #[test]
    fn decodes_a_fresh_init() {
        let l = fixture("local-init.created.json");
        assert_eq!(l.paths, [".clickhouse/", "clickhouse/", "postgres/"]);
        assert!(!l.already());
    }

    #[test]
    fn decodes_an_already_initialized_project() {
        let l = fixture("local-init.already.json");
        assert!(l.paths.is_empty());
        assert!(l.already());
    }

    #[test]
    fn tolerates_unknown_fields() {
        let l: LocalInit =
            crate::decode(r#"{"paths":["clickhouse/"],"warnings":[]}"#).expect("decode");
        assert_eq!(l.paths, ["clickhouse/"]);
        assert!(l.extra.contains_key("warnings"));
    }
}
