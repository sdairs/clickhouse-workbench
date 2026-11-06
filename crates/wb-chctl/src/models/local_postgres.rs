//! The local Postgres lifecycle commands' JSON (WB-015), all run with cwd = the project. The list is
//! `local postgres list --json`, the same `ServerList` as ClickHouse's (`engine: "postgres"`).
//!
//! - `local postgres start [NAME] [-v TAG] [--port P] [--user U] [--database D] [-e K=V]…
//!   [--wait-timeout S] --json` → [`PostgresStart`] `{ name, container_id, image, port, user,
//!   password, database }`. The password is in plaintext on stdout (chctl generated it), so it
//!   decodes straight into a [`Secret`]; there is no `Serialize`.
//! - `local postgres dotenv NAME --version MAJOR [--local] --json` → [`PostgresDotenv`] `{ file,
//!   server, vars[]{ key, value } }`, with `POSTGRES_PASSWORD`'s value moved into a [`Secret`].
//! - `stop`, `stop-all` and `remove` answer as ClickHouse's do: `local_server_ops::{ServerStop,
//!   ServerStopAll, ServerRemove}`.

use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use crate::models::local_server_ops::DotenvVar;
use crate::secret::Secret;

/// The `vars[]` key that holds the password.
pub const PASSWORD_VAR: &str = "POSTGRES_PASSWORD";

/// `local postgres start … --json`: the instance that is now running.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct PostgresStart {
    pub name: String,
    #[serde(default)]
    pub container_id: String,
    /// `postgres:<tag>`.
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub user: String,
    /// Shown once; `Debug` prints `•••`.
    #[serde(default, deserialize_with = "secret_opt")]
    pub password: Option<Secret>,
    #[serde(default)]
    pub database: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl PostgresStart {
    /// The image tag's major (`postgres:18.1` → `18`), as chctl's `pg_major_from_tag`.
    pub fn major(&self) -> String {
        major(&self.image)
    }
}

fn secret_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Secret>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.map(Secret::new))
}

/// The leading digits of a Postgres image tag, with or without `postgres:`.
pub fn major(tag: &str) -> String {
    let t = tag.strip_prefix("postgres:").unwrap_or(tag);
    t.chars().take_while(char::is_ascii_digit).collect()
}

#[derive(Deserialize)]
struct RawDotenv {
    #[serde(default)]
    file: String,
    #[serde(default)]
    server: String,
    #[serde(default)]
    vars: Vec<DotenvVar>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

/// `local postgres dotenv … --json`: what was written. `vars` keep their order; the
/// `POSTGRES_PASSWORD` entry's value is blank there and held in [`PostgresDotenv::password`].
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "RawDotenv")]
pub struct PostgresDotenv {
    pub file: String,
    pub server: String,
    pub vars: Vec<DotenvVar>,
    pub password: Option<Secret>,
    pub extra: Map<String, Value>,
}

impl From<RawDotenv> for PostgresDotenv {
    fn from(mut r: RawDotenv) -> Self {
        let mut password = None;
        for v in &mut r.vars {
            if v.key == PASSWORD_VAR {
                password = Some(Secret::new(std::mem::take(&mut v.value)));
            }
        }
        Self {
            file: r.file,
            server: r.server,
            vars: r.vars,
            password,
            extra: r.extra,
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::models::local_server_ops::{ServerRemove, ServerStop, ServerStopAll};
    use crate::models::local_servers::ServerList;

    fn src(name: &str) -> String {
        let path = crate::fake::fixtures_dir().join("chctl").join(name);
        std::fs::read_to_string(&path).expect("read fixture")
    }

    #[test]
    fn decodes_a_fresh_start_with_the_password_as_a_secret() {
        let s: PostgresStart = crate::decode(&src("local-postgres-start.fresh.json")).unwrap();
        assert_eq!(s.name, "app");
        assert_eq!(s.image, "postgres:18");
        assert_eq!(s.major(), "18");
        assert_eq!(s.port, Some(5434));
        assert_eq!(
            (s.user.as_str(), s.database.as_str()),
            ("postgres", "postgres")
        );
        assert_eq!(s.password.as_ref().map(Secret::expose), Some("<redacted>"));
        assert!(!format!("{s:?}").contains("<redacted>"), "Debug masks it");
    }

    #[test]
    fn decodes_a_mixed_list_one_name_two_majors() {
        let l: ServerList = crate::decode(&src("local-postgres-list.mixed.json")).unwrap();
        let v: Vec<(&str, bool, Option<&str>)> = l
            .servers
            .iter()
            .map(|e| (e.name.as_str(), e.running, e.version.as_deref()))
            .collect();
        assert_eq!(
            v,
            [
                ("default", true, Some("postgres:18")),
                ("default", false, Some("postgres:17-alpine"))
            ]
        );
        assert!(l.servers.iter().all(|e| e.engine == "postgres"));
    }

    #[test]
    fn decodes_stop_remove_stop_all_and_dotenv() {
        let s: ServerStop = crate::decode(&src("local-postgres-stop.json")).unwrap();
        assert_eq!((s.name.as_str(), s.already_stopped), ("default", false));
        let r: ServerRemove = crate::decode(&src("local-postgres-remove.json")).unwrap();
        assert_eq!(r.name, "default");
        let a: ServerStopAll = crate::decode(&src("local-postgres-stop-all.json")).unwrap();
        assert_eq!(a.stopped(), 1);
        assert!(a.servers.iter().all(|e| e.engine == "postgres"));
        let d: PostgresDotenv = crate::decode(&src("local-postgres-dotenv.json")).unwrap();
        assert_eq!(d.file, ".env.local");
        let keys: Vec<&str> = d.vars.iter().map(|v| v.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "POSTGRES_HOST",
                "POSTGRES_PORT",
                "POSTGRES_USER",
                "POSTGRES_PASSWORD",
                "POSTGRES_DATABASE"
            ]
        );
        assert!(d.vars.iter().all(|v| v.value != "<redacted>"));
        assert_eq!(d.password.as_ref().map(Secret::expose), Some("<redacted>"));
    }

    #[test]
    fn majors_follow_chctl() {
        assert_eq!(major("postgres:17-alpine"), "17");
        assert_eq!(major("18.1"), "18");
        assert_eq!(major(""), "");
    }
}
