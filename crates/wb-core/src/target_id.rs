//! `TargetId`: what identifies a target across refreshes, and its string key.
//!
//! `key()` is `"<kind>:<part>[:<part>]"` with each part percent-encoded for `%`, `:` and `/`, so it
//! is safe inside a Rune element key (Rune's `find` and scripts read `/` as a path separator) and
//! as a file or keychain name (WB-048, WB-022).

use std::fmt;
use std::path::PathBuf;

use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetId {
    LocalClickHouse {
        project: PathBuf,
        name: String,
    },
    /// `key` is chctl's on-disk key, `<name>-pg<major>` (`map::pg_key`).
    LocalPostgres {
        project: PathBuf,
        key: String,
    },
    CloudService {
        org: String,
        id: String,
    },
    CloudPostgres {
        org: String,
        id: String,
    },
    Remote {
        id: Uuid,
    },
}

const LOCAL_CLICKHOUSE: &str = "local-clickhouse";
const LOCAL_POSTGRES: &str = "local-postgres";
const CLOUD_SERVICE: &str = "cloud-service";
const CLOUD_POSTGRES: &str = "cloud-postgres";
const REMOTE: &str = "remote";

impl TargetId {
    /// The stable string form, e.g. `local-clickhouse:%2Fhome%2Fuser%2Facme:default`. Never
    /// contains `/`.
    pub fn key(&self) -> String {
        let (kind, parts): (&str, Vec<String>) = match self {
            Self::LocalClickHouse { project, name } => (
                LOCAL_CLICKHOUSE,
                vec![project.to_string_lossy().into_owned(), name.clone()],
            ),
            Self::LocalPostgres { project, key } => (
                LOCAL_POSTGRES,
                vec![project.to_string_lossy().into_owned(), key.clone()],
            ),
            Self::CloudService { org, id } => (CLOUD_SERVICE, vec![org.clone(), id.clone()]),
            Self::CloudPostgres { org, id } => (CLOUD_POSTGRES, vec![org.clone(), id.clone()]),
            Self::Remote { id } => (REMOTE, vec![id.to_string()]),
        };
        let mut out = kind.to_owned();
        for p in parts {
            out.push(':');
            out.push_str(&encode(&p));
        }
        out
    }

    /// Parses a [`key`](Self::key). `None` for an unknown kind, a wrong part count or a bad
    /// escape.
    pub fn from_key(s: &str) -> Option<TargetId> {
        let mut it = s.split(':');
        let kind = it.next()?;
        let parts = it.map(decode).collect::<Option<Vec<String>>>()?;
        let id = match (kind, parts.as_slice()) {
            (LOCAL_CLICKHOUSE, [p, n]) => Self::LocalClickHouse {
                project: PathBuf::from(p),
                name: n.clone(),
            },
            (LOCAL_POSTGRES, [p, k]) => Self::LocalPostgres {
                project: PathBuf::from(p),
                key: k.clone(),
            },
            (CLOUD_SERVICE, [o, i]) => Self::CloudService {
                org: o.clone(),
                id: i.clone(),
            },
            (CLOUD_POSTGRES, [o, i]) => Self::CloudPostgres {
                org: o.clone(),
                id: i.clone(),
            },
            (REMOTE, [i]) => Self::Remote {
                id: Uuid::parse_str(i).ok()?,
            },
            _ => return None,
        };
        Some(id)
    }
}

impl fmt::Display for TargetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.key())
    }
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' => out.push_str("%25"),
            ':' => out.push_str("%3A"),
            '/' => out.push_str("%2F"),
            c => out.push(c),
        }
    }
    out
}

fn decode(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let esc = rest.get(i + 1..i + 3)?;
        out.push(match esc {
            "25" => '%',
            "3A" | "3a" => ':',
            "2F" | "2f" => '/',
            _ => return None,
        });
        rest = &rest[i + 3..];
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn all() -> Vec<TargetId> {
        vec![
            TargetId::LocalClickHouse {
                project: "/home/user/acme".into(),
                name: "default".into(),
            },
            TargetId::LocalClickHouse {
                project: "/home/user/odd:dir/100%/x".into(),
                name: "a:b/c%d".into(),
            },
            TargetId::LocalPostgres {
                project: "/home/user/acme".into(),
                key: "default-pg17".into(),
            },
            TargetId::LocalPostgres {
                project: "C:\\work\\a:b".into(),
                key: "w%e/i:rd-pg18".into(),
            },
            TargetId::CloudService {
                org: "00000000-0000-4000-8000-000000000001".into(),
                id: "00000000-0000-4000-8000-000000000002".into(),
            },
            TargetId::CloudPostgres {
                org: "org:/%".into(),
                id: "id/:%".into(),
            },
            TargetId::Remote {
                id: Uuid::from_u128(7),
            },
        ]
    }

    #[test]
    fn keys_round_trip_and_never_contain_a_slash() {
        for id in all() {
            let k = id.key();
            assert!(!k.contains('/'), "{k}");
            assert_eq!(TargetId::from_key(&k), Some(id.clone()), "{k}");
        }
    }

    #[test]
    fn key_matches_the_documented_example() {
        let id = TargetId::LocalClickHouse {
            project: "/home/user/acme".into(),
            name: "default".into(),
        };
        assert_eq!(id.key(), "local-clickhouse:%2Fhome%2Fuser%2Facme:default");
        assert_eq!(
            TargetId::Remote {
                id: Uuid::from_u128(1)
            }
            .key(),
            "remote:00000000-0000-0000-0000-000000000001"
        );
    }

    #[test]
    fn keys_are_distinct_per_variant() {
        let keys: std::collections::BTreeSet<_> = all().iter().map(TargetId::key).collect();
        assert_eq!(keys.len(), all().len());
    }

    #[test]
    fn bad_keys_are_rejected() {
        for k in [
            "",
            "local-clickhouse",
            "local-clickhouse:a",
            "local-clickhouse:a:b:c",
            "nope:a:b",
            "cloud-service:a%zz:b",
            "cloud-service:a%2:b",
            "remote:not-a-uuid",
        ] {
            assert_eq!(TargetId::from_key(k), None, "{k}");
        }
    }
}
