//! The four sources, each turning its raw output into [`super::SourceRecord`]s, plus what they
//! share: the kind of a chctl command path, a command's target from its argv, and which Cloud
//! activity types a chctl mutation produces (dedup rule b).

pub mod cloud;
pub mod command_log;
pub mod journal;
pub mod query_log;

use std::path::Path;

use wb_chctl::invocation::{cloud_clickhouse_verb, is_cloud_clickhouse_group};

use super::ActivityKind;
use crate::TargetId;

/// A chctl command path's kind: `cloud clickhouse start` / `cloud service start` → lifecycle,
/// `cloud auth login` → auth.
pub fn command_kind(path: &str) -> ActivityKind {
    let words: Vec<&str> = path.split_whitespace().collect();
    match words.as_slice() {
        ["cloud", "auth", ..] => ActivityKind::Auth,
        ["cloud", group, "reset-password", ..]
            if is_cloud_clickhouse_group(group) || matches!(*group, "postgres" | "pg") =>
        {
            ActivityKind::Auth
        }
        ["cloud", group, ..]
            if is_cloud_clickhouse_group(group) || matches!(*group, "postgres" | "pg") =>
        {
            ActivityKind::Lifecycle
        }
        ["local", "clickhouse" | "postgres" | "server", ..] => ActivityKind::Lifecycle,
        ["local", "install" | "use" | "remove" | "init", ..] => ActivityKind::Lifecycle,
        ["local", "client", ..] => ActivityKind::Ddl,
        _ => ActivityKind::Other,
    }
}

/// The command path of an argv: its leading words up to the first flag or value
/// (`cloud service start ID --json` → `cloud service start`). At most three words.
pub fn command_path(args: &[String]) -> String {
    let mut words: Vec<&str> = Vec::new();
    for a in args {
        if a.starts_with('-') || words.len() == 3 {
            break;
        }
        words.push(a);
        // `local client`, `local init`, `cloud activity list`: two or three words.
        if matches!(
            words.as_slice(),
            [
                "local",
                "client" | "init" | "install" | "use" | "remove" | "list" | "which"
            ]
        ) {
            break;
        }
    }
    words.join(" ")
}

/// The value after `flag` in `args` (`--org-id O`, or `--org-id=O`).
pub fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let eq = format!("{flag}=");
    args.iter().enumerate().find_map(|(i, a)| {
        if a == flag {
            args.get(i + 1).map(String::as_str)
        } else {
            a.strip_prefix(&eq)
        }
    })
}

/// The first positional after the command path.
fn object(args: &[String], path_len: usize) -> Option<&str> {
    args.get(path_len)
        .map(String::as_str)
        .filter(|a| !a.starts_with('-'))
}

/// The target a chctl argv acts on, when it names one: `cloud service <verb> ID --org-id O`,
/// `cloud postgres <verb> ID --org-id O`, `local clickhouse <verb> [NAME]` in `cwd` (the default
/// server is `default`).
pub fn command_target(args: &[String], cwd: Option<&Path>) -> Option<TargetId> {
    let path = command_path(args);
    let n = path.split_whitespace().count();
    let words: Vec<&str> = path.split_whitespace().collect();
    match words.as_slice() {
        ["cloud", group, verb]
            if is_cloud_clickhouse_group(group) && *verb != "create" && *verb != "list" =>
        {
            let id = object(args, n)?;
            Some(TargetId::CloudService {
                org: flag_value(args, "--org-id")?.to_owned(),
                id: id.to_owned(),
            })
        }
        ["cloud", group, verb]
            if matches!(*group, "postgres" | "pg") && *verb != "create" && *verb != "list" =>
        {
            let id = object(args, n)?;
            Some(TargetId::CloudPostgres {
                org: flag_value(args, "--org-id")?.to_owned(),
                id: id.to_owned(),
            })
        }
        [
            "local",
            "clickhouse" | "server",
            "start" | "stop" | "remove" | "dotenv",
        ] => {
            let project = flag_value(args, "--project")
                .map(Path::new)
                .or(cwd)?
                .to_path_buf();
            Some(TargetId::LocalClickHouse {
                project,
                name: object(args, n).unwrap_or("default").to_owned(),
            })
        }
        _ => None,
    }
}

/// Whether Cloud activity of `kind` is what `path` (a `cloud clickhouse|ch|service|postgres <verb>`
/// mutation) produces server-side.
pub fn produces(path: &str, kind: &str) -> bool {
    let words: Vec<&str> = path.split_whitespace().collect();
    if let Some(verb) = cloud_clickhouse_verb(&words) {
        return match verb {
            "start" => kind == "service_start",
            "stop" => kind == "service_stop",
            "wake" => kind == "service_awaken",
            "delete" => kind == "service_delete",
            "create" => kind == "service_create",
            "reset-password" => kind == "service_update_password",
            "scale" => {
                kind.starts_with("service_update_autoscaling")
                    || kind == "service_update_max_allowable_replicas"
            }
            "update" => kind.starts_with("service_update_"),
            _ => false,
        };
    }
    matches!(words.as_slice(), ["cloud", "postgres" | "pg", ..]) && kind == "postgres_action"
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn paths_targets_and_kinds() {
        assert_eq!(
            command_path(&v("cloud service start S --org-id O --json")),
            "cloud service start"
        );
        assert_eq!(
            command_path(&v("local client --queries-file -")),
            "local client"
        );
        assert_eq!(
            command_path(&v("local install 25.8 --json")),
            "local install"
        );
        assert_eq!(
            command_target(&v("cloud service start S --org-id O --json"), None),
            Some(TargetId::CloudService {
                org: "O".into(),
                id: "S".into()
            })
        );
        assert_eq!(
            command_target(
                &v("local clickhouse start --json"),
                Some(Path::new("/fixture/acme"))
            ),
            Some(TargetId::LocalClickHouse {
                project: "/fixture/acme".into(),
                name: "default".into()
            })
        );
        assert_eq!(
            command_target(&v("cloud service create --name x"), None),
            None
        );
        assert_eq!(command_kind("cloud auth login"), ActivityKind::Auth);
        assert_eq!(command_kind("cloud service scale"), ActivityKind::Lifecycle);
        assert_eq!(
            command_kind("cloud saved-query create"),
            ActivityKind::Other
        );
        assert!(produces("cloud service start", "service_start"));
        assert!(produces("cloud clickhouse start", "service_start"));
        assert!(produces("cloud ch start", "service_start"));
        assert!(produces(
            "cloud service scale",
            "service_update_autoscaling_replicas"
        ));
        assert!(produces(
            "cloud clickhouse scale",
            "service_update_autoscaling_replicas"
        ));
        assert!(!produces("cloud service start", "service_stop"));
        assert!(produces("cloud postgres restart", "postgres_action"));
        assert!(produces("cloud pg restart", "postgres_action"));
        assert_eq!(
            command_kind("cloud clickhouse scale"),
            ActivityKind::Lifecycle
        );
        assert_eq!(command_kind("cloud ch reset-password"), ActivityKind::Auth);
        assert_eq!(
            command_target(&v("cloud clickhouse start S --org-id O --json"), None),
            Some(TargetId::CloudService {
                org: "O".into(),
                id: "S".into()
            })
        );
        assert_eq!(
            command_target(&v("cloud ch stop S --org-id O --json"), None),
            Some(TargetId::CloudService {
                org: "O".into(),
                id: "S".into()
            })
        );
    }
}
