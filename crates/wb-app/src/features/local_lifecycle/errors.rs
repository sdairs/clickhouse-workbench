//! Where a chctl error envelope lands (WB-013's table), by `error.code` only, never by message
//! text, and which recovery commands are safe enough to be buttons.
//!
//! | Code | Where |
//! | --- | --- |
//! | `port_in_use` | the port field that was set (both if both), plus "Use automatic port" |
//! | `server_running` | Start: a toast with "Show it"; Remove: "Stop it first" |
//! | `invalid_server_name` | the Name field |
//! | `config_not_found`, `invalid_config_name` | the Config field |
//! | `unsupported_argument` | the extra args field (a port field when a port was `0`) |
//! | `invalid_version` … `network_error` | the Version field, with `command` as copyable text |
//! | `server_not_found` | a toast, and a forced refresh |
//! | `server_not_running` | Dotenv: "Start <name> first" |
//! | anything else | the job fails: its toast and the Jobs inspector |

/// A Start dialog field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FieldKey {
    Name,
    Version,
    HttpPort,
    TcpPort,
    Config,
    Args,
}

impl FieldKey {
    /// The key part under `local_lifecycle/start/`.
    pub fn part(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Version => "version",
            Self::HttpPort => "http-port",
            Self::TcpPort => "tcp-port",
            Self::Config => "config",
            Self::Args => "args",
        }
    }
}

/// A message on one field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: FieldKey,
    pub message: String,
}

impl FieldError {
    pub fn new(field: FieldKey, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

pub const PORT_IN_USE: &str = "port_in_use";
pub const SERVER_RUNNING: &str = "server_running";
pub const INVALID_SERVER_NAME: &str = "invalid_server_name";
pub const CONFIG_NOT_FOUND: &str = "config_not_found";
pub const INVALID_CONFIG_NAME: &str = "invalid_config_name";
pub const UNSUPPORTED_ARGUMENT: &str = "unsupported_argument";
pub const SERVER_NOT_FOUND: &str = "server_not_found";
pub const SERVER_NOT_RUNNING: &str = "server_not_running";
/// The codes that land on the Version field.
pub const VERSION_CODES: &[&str] = &[
    "invalid_version",
    "version_unavailable",
    "version_not_installed",
    "download_failed",
    "network_error",
];

/// Which command failed, for the codes whose meaning depends on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Start,
    Stop,
    StopAll,
    Remove,
    Dotenv,
}

/// What the Start form had set, for the port and argument codes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Set {
    pub http_port: bool,
    pub tcp_port: bool,
    /// A port field held `0` (chctl answers `unsupported_argument`).
    pub http_zero: bool,
    pub tcp_zero: bool,
}

/// Where an envelope shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    /// On these Start fields; `auto_port` offers "Use automatic port".
    Fields {
        fields: Vec<FieldKey>,
        auto_port: bool,
    },
    /// Start of a running server: a toast with "Show it".
    AlreadyRunning,
    /// Remove of a running server: "Stop it first".
    StopFirst,
    /// The server is gone: a toast and a forced refresh.
    NotFound,
    /// Dotenv of a stopped server: "Start <name> first".
    NotRunning,
    /// The job failed: its toast and the Jobs inspector show it.
    Job,
}

/// Where `code`, from `verb`, lands.
pub fn place(code: &str, verb: Verb, set: Set) -> Placement {
    let fields = |fields: Vec<FieldKey>, auto_port: bool| Placement::Fields { fields, auto_port };
    match (verb, code) {
        (_, SERVER_NOT_FOUND) => Placement::NotFound,
        (Verb::Start, PORT_IN_USE) => {
            let mut f = Vec::new();
            if set.http_port {
                f.push(FieldKey::HttpPort);
            }
            if set.tcp_port {
                f.push(FieldKey::TcpPort);
            }
            if f.is_empty() {
                Placement::Job
            } else {
                fields(f, true)
            }
        }
        (Verb::Start, SERVER_RUNNING) => Placement::AlreadyRunning,
        (Verb::Remove, SERVER_RUNNING) => Placement::StopFirst,
        (Verb::Start, INVALID_SERVER_NAME) => fields(vec![FieldKey::Name], false),
        (Verb::Start, CONFIG_NOT_FOUND | INVALID_CONFIG_NAME) => {
            fields(vec![FieldKey::Config], false)
        }
        (Verb::Start, UNSUPPORTED_ARGUMENT) => {
            let mut f = Vec::new();
            if set.http_zero {
                f.push(FieldKey::HttpPort);
            }
            if set.tcp_zero {
                f.push(FieldKey::TcpPort);
            }
            if f.is_empty() {
                f.push(FieldKey::Args);
            }
            fields(f, false)
        }
        (Verb::Start, c) if VERSION_CODES.contains(&c) => fields(vec![FieldKey::Version], false),
        (Verb::Dotenv, SERVER_NOT_RUNNING) => Placement::NotRunning,
        _ => Placement::Job,
    }
}

/// What a safe recovery command does when pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafeRead {
    /// `local clickhouse list` (or `local server list`), optionally `--global`: refresh.
    ServerList { global: bool },
    /// `local clickhouse configs`: read the configs again.
    Configs,
    /// `local list` or `local list --remote`: the Versions page.
    Versions,
}

/// Whether `command` (as chctl spells it, `clickhousectl …`) is on the allowlist of safe reads,
/// and what its button does. `local server …` is the hidden alias of `local clickhouse …`;
/// `--json` and `--global` may appear anywhere after the subcommand.
pub fn safe_read(command: &str) -> Option<SafeRead> {
    let mut words = command.split_whitespace().peekable();
    if words
        .peek()
        .is_some_and(|w| *w == "clickhousectl" || *w == "chctl")
    {
        words.next();
    }
    let mut global = false;
    let mut remote = false;
    let mut rest = Vec::new();
    for w in words {
        match w {
            "--global" => global = true,
            "--json" => {}
            "--remote" => remote = true,
            other => rest.push(other),
        }
    }
    match rest.as_slice() {
        ["local", "clickhouse" | "server", "list"] if !remote => {
            Some(SafeRead::ServerList { global })
        }
        ["local", "clickhouse" | "server", "configs"] if !remote && !global => {
            Some(SafeRead::Configs)
        }
        ["local", "list"] if !global => Some(SafeRead::Versions),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_in_use_lands_on_the_ports_that_were_set() {
        let http = Set {
            http_port: true,
            ..Set::default()
        };
        assert_eq!(
            place(PORT_IN_USE, Verb::Start, http),
            Placement::Fields {
                fields: vec![FieldKey::HttpPort],
                auto_port: true
            }
        );
        let both = Set {
            http_port: true,
            tcp_port: true,
            ..Set::default()
        };
        assert_eq!(
            place(PORT_IN_USE, Verb::Start, both),
            Placement::Fields {
                fields: vec![FieldKey::HttpPort, FieldKey::TcpPort],
                auto_port: true
            }
        );
        // No port was asked for: chctl chose one and lost a race; the job says so.
        assert_eq!(
            place(PORT_IN_USE, Verb::Start, Set::default()),
            Placement::Job
        );
    }

    #[test]
    fn every_row_of_the_table() {
        let s = Set::default();
        assert_eq!(
            place(SERVER_RUNNING, Verb::Start, s),
            Placement::AlreadyRunning
        );
        assert_eq!(place(SERVER_RUNNING, Verb::Remove, s), Placement::StopFirst);
        assert_eq!(
            place(INVALID_SERVER_NAME, Verb::Start, s),
            Placement::Fields {
                fields: vec![FieldKey::Name],
                auto_port: false
            }
        );
        for c in [CONFIG_NOT_FOUND, INVALID_CONFIG_NAME] {
            assert_eq!(
                place(c, Verb::Start, s),
                Placement::Fields {
                    fields: vec![FieldKey::Config],
                    auto_port: false
                }
            );
        }
        assert_eq!(
            place(UNSUPPORTED_ARGUMENT, Verb::Start, s),
            Placement::Fields {
                fields: vec![FieldKey::Args],
                auto_port: false
            }
        );
        let zero = Set {
            tcp_zero: true,
            ..Set::default()
        };
        assert_eq!(
            place(UNSUPPORTED_ARGUMENT, Verb::Start, zero),
            Placement::Fields {
                fields: vec![FieldKey::TcpPort],
                auto_port: false
            }
        );
        for c in VERSION_CODES {
            assert_eq!(
                place(c, Verb::Start, s),
                Placement::Fields {
                    fields: vec![FieldKey::Version],
                    auto_port: false
                }
            );
        }
        for v in [Verb::Start, Verb::Stop, Verb::Remove, Verb::Dotenv] {
            assert_eq!(place(SERVER_NOT_FOUND, v, s), Placement::NotFound);
        }
        assert_eq!(
            place(SERVER_NOT_RUNNING, Verb::Dotenv, s),
            Placement::NotRunning
        );
        for c in [
            "startup_exit",
            "startup_timeout",
            "unsupported_platform",
            "binary_not_launchable",
            "io_error",
        ] {
            assert_eq!(place(c, Verb::Start, s), Placement::Job);
        }
    }

    #[test]
    fn only_listed_reads_are_buttons() {
        let list = |global| Some(SafeRead::ServerList { global });
        assert_eq!(
            safe_read("clickhousectl local clickhouse list"),
            list(false)
        );
        assert_eq!(safe_read("clickhousectl local server list"), list(false));
        assert_eq!(
            safe_read("clickhousectl local server list --global"),
            list(true)
        );
        assert_eq!(
            safe_read("clickhousectl local clickhouse configs --json"),
            Some(SafeRead::Configs)
        );
        assert_eq!(
            safe_read("clickhousectl local list --remote"),
            Some(SafeRead::Versions)
        );
        assert_eq!(
            safe_read("clickhousectl local list"),
            Some(SafeRead::Versions)
        );
        for unsafe_cmd in [
            "clickhousectl local clickhouse start --help",
            "clickhousectl local server stop --global dev",
            "clickhousectl local remove 26.8",
            "clickhousectl local install 26.10",
            "rm -rf /",
        ] {
            assert_eq!(safe_read(unsafe_cmd), None, "{unsafe_cmd}");
        }
    }
}
