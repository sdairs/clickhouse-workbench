//! `summarize(&CommandRecord)`: one lowercase phrase for a lifecycle command, from its argv
//! alone ("started test", "created analytics", "signed in to Cloud"). Anything it doesn't know
//! is the command itself (`clickhousectl …`, value-redacted as the command log shows it).
//!
//! Flags and their values are skipped when looking for the command's object, so `local clickhouse
//! start test --version latest --json` is "started test". A Cloud id is the service's name when
//! the caller's lookup knows it (the inventory, [`summarize_named`]), else its first eight
//! characters ("deleted 4b1e0c2d…"): the argv has no name for them.

use wb_chctl::CommandRecord;
use wb_core::command_log::command_text;

/// Flags that take a value (`--flag VALUE`), so the value isn't read as the object.
const VALUED: &[&str] = &[
    "--version",
    "--name",
    "--org-id",
    "--org-name",
    "--http-port",
    "--tcp-port",
    "--port",
    "--config",
    "--project",
    "--provider",
    "--region",
    "--profile",
    "--min-replica-memory-gb",
    "--max-replica-memory-gb",
    "--num-replicas",
    "--min-replicas",
    "--max-replicas",
    "--idle-timeout-minutes",
    "--ip-allow",
    "--remove-ip-allow",
    "--release-channel",
    "--tag",
    "--size",
    "--postgres-version",
    "--queries-file",
    "--format",
    "--output",
    "--api-key",
    "--api-secret",
];

/// The words of `args` that aren't flags or flag values.
fn positional(args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
            continue;
        }
        if let Some(flag) = a.strip_prefix("--") {
            // `--name=x` carries its value; `--name x` takes the next word.
            if !flag.contains('=') && VALUED.contains(&a.as_str()) {
                skip = true;
            }
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            continue;
        }
        out.push(a.as_str());
    }
    out
}

/// The value of `--flag VALUE` or `--flag=VALUE`.
fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let eq = format!("{name}=");
    args.iter().enumerate().find_map(|(i, a)| {
        if a == name {
            args.get(i + 1).map(String::as_str)
        } else {
            a.strip_prefix(&eq)
        }
    })
}

/// A Cloud id as shown: its first eight characters and "…" when longer.
fn short_id(id: &str) -> String {
    if id.chars().count() > 12 {
        let head: String = id.chars().take(8).collect();
        format!("{head}…")
    } else {
        id.to_owned()
    }
}

/// `verb object`, or `verb fallback` without an object.
fn with(verb: &str, object: Option<&str>, fallback: &str) -> String {
    match object {
        Some(o) => format!("{verb} {o}"),
        None => format!("{verb} {fallback}"),
    }
}

/// The phrase for `r` (see the module docs), Cloud ids shortened.
#[cfg(test)]
pub fn summarize(r: &CommandRecord) -> String {
    summarize_named(r, &|_| None)
}

/// The phrase for `r`, Cloud ids named by `name` (the short id when it returns `None`).
pub fn summarize_named(r: &CommandRecord, name: &dyn Fn(&str) -> Option<String>) -> String {
    known_named(&r.args, name).unwrap_or_else(|| command_text(r))
}

/// The phrase for a known command's argv, `None` for anything else.
pub fn known(args: &[String]) -> Option<String> {
    known_named(args, &|_| None)
}

/// [`known`], Cloud ids named by `name`.
pub fn known_named(args: &[String], name: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let words = positional(args);
    match words.as_slice() {
        // `local clickhouse …` (and its hidden `local server` alias), `local postgres …`.
        ["local", group, verb, rest @ ..]
            if matches!(*group, "clickhouse" | "server" | "postgres") =>
        {
            let engine = if *group == "postgres" {
                "Postgres"
            } else {
                "server"
            };
            let name = rest.first().copied();
            let a = if *group == "postgres" {
                "a Postgres server"
            } else {
                "a server"
            };
            Some(match *verb {
                "start" => with("started", name, a),
                "stop" => with("stopped", name, a),
                "stop-all" => format!("stopped all {engine}s"),
                "remove" => with("removed", name, a),
                "dotenv" => match name {
                    Some(n) => format!("wrote .env for {n}"),
                    None => "wrote .env".to_owned(),
                },
                _ => return None,
            })
        }
        ["local", "install", rest @ ..] => Some(with("installed", rest.first().copied(), "")),
        ["local", "use", rest @ ..] => Some(with("switched to", rest.first().copied(), "")),
        ["local", "remove", rest @ ..] => Some(
            with("removed version", rest.first().copied(), "")
                .trim_end()
                .to_owned(),
        ),
        ["cloud", "auth", "login", ..] => Some("signed in to Cloud".to_owned()),
        ["cloud", "auth", "logout", ..] => Some("signed out of Cloud".to_owned()),
        ["cloud", group, verb, rest @ ..] if matches!(*group, "service" | "postgres") => {
            let id = rest
                .first()
                .map(|id| name(id).unwrap_or_else(|| short_id(id)));
            let id = id.as_deref();
            let kind = if *group == "postgres" {
                "a Postgres service"
            } else {
                "a service"
            };
            Some(match *verb {
                "create" => with("created", flag(args, "--name"), kind),
                "delete" => with("deleted", id, kind),
                "start" => with("started", id, kind),
                "stop" => with("stopped", id, kind),
                "wake" => with("woke", id, kind),
                "scale" => with("scaled", id, kind),
                "update" => with("updated", id, kind),
                "restart" => with("restarted", id, kind),
                "reset-password" => match id {
                    Some(i) => format!("reset the password of {i}"),
                    None => format!("reset the password of {kind}"),
                },
                _ => return None,
            })
        }
        _ => None,
    }
    .map(|s| s.trim_end().to_owned())
}
