//! Incremental journal tailing for live refresh (WB-047).
//!
//! [`JournalTail`] opens a journal file at EOF (so only newly appended entries trigger live
//! refreshes; WB-046 reads history itself), reads complete newline-terminated lines, holds back
//! partial trailing lines until the next write, and resets to offset 0 on truncation or inode
//! rotation.
//!
//! [`parse_journal_line`] decodes both:
//! 1. CHG-02 [`JournalEntry`] JSON lines (`~/.clickhouse/journal/journal.jsonl`), and
//! 2. `clickhousectl 0.6.1`'s `debug-log` JSONL lines (`CLICKHOUSECTL_DEBUG_LOG`), normalizing
//!    their `argv`, `cwd`, `env`, `agent`, `outcome`, and `exit_code` into [`JournalEntry`].

use std::collections::BTreeMap;
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use wb_chctl::invocation::{PROJECT_DIR_ENV, is_cloud_clickhouse_group};

use crate::TargetId;
use crate::activity::sources::journal::{JournalActor, JournalEntry, JournalTarget, READ_LIMIT};
use crate::activity::sources::{command_target, flag_value};

/// Incremental tail reader over a CHG-02 journal or `clickhousectl` `debug-log` JSONL file.
#[derive(Clone, Debug)]
pub struct JournalTail {
    path: PathBuf,
    offset: u64,
    #[cfg(unix)]
    identity: Option<(u64, u64)>,
}

impl JournalTail {
    /// Starts tailing `path` at its current EOF so historical entries are skipped.
    /// If `path` does not exist yet, starts at offset 0 so the first write is captured.
    pub fn open_at_eof(path: PathBuf) -> Self {
        match std::fs::metadata(&path) {
            Ok(meta) => Self {
                path,
                offset: meta.len(),
                #[cfg(unix)]
                identity: Some(file_identity(&meta)),
            },
            Err(_) => Self {
                path,
                offset: 0,
                #[cfg(unix)]
                identity: None,
            },
        }
    }

    /// Starts tailing `path` from a specific byte offset.
    pub fn from_offset(path: PathBuf, offset: u64) -> Self {
        #[cfg(unix)]
        let identity = std::fs::metadata(&path).ok().map(|m| file_identity(&m));
        Self {
            path,
            offset,
            #[cfg(unix)]
            identity,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Reads newly appended complete lines since the last poll (up to [`READ_LIMIT`] bytes).
    ///
    /// - A partial trailing line without `\n` is left unread for the next poll.
    /// - A truncated or inode-replaced file resets the cursor to byte 0 and reads from the start.
    /// - A missing file (`NotFound`) resets the cursor so a newly created file will be read from 0.
    pub fn poll(&mut self) -> io::Result<Vec<JournalEntry>> {
        let mut f = match File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.offset = 0;
                #[cfg(unix)]
                {
                    self.identity = None;
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        let meta = f.metadata()?;
        let rotated = meta.len() < self.offset || self.identity_changed(&meta);
        if rotated {
            self.offset = 0;
        }
        #[cfg(unix)]
        {
            self.identity = Some(file_identity(&meta));
        }
        if meta.len() == self.offset {
            return Ok(Vec::new());
        }
        f.seek(SeekFrom::Start(self.offset))?;
        let mut buf = Vec::new();
        f.take(READ_LIMIT).read_to_end(&mut buf)?;
        let Some(last_nl) = buf.iter().rposition(|b| *b == b'\n') else {
            return Ok(Vec::new());
        };
        let entries = buf[..last_nl]
            .split(|b| *b == b'\n')
            .filter(|l| !l.iter().all(u8::is_ascii_whitespace))
            .filter_map(parse_journal_line)
            .collect();
        self.offset += last_nl as u64 + 1;
        Ok(entries)
    }

    #[cfg(unix)]
    fn identity_changed(&self, meta: &Metadata) -> bool {
        self.identity
            .is_some_and(|prev| prev != file_identity(meta))
    }

    #[cfg(not(unix))]
    fn identity_changed(&self, _meta: &Metadata) -> bool {
        false
    }
}

#[cfg(unix)]
fn file_identity(meta: &Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

/// Parses one JSONL line from either CHG-02's journal format or `clickhousectl 0.6.1`'s
/// `debug-log` format into a [`JournalEntry`]. Returns `None` for non-JSON or unrecognized lines.
pub fn parse_journal_line(line: &[u8]) -> Option<JournalEntry> {
    let trimmed = trim_ascii_whitespace(line);
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(entry) = serde_json::from_slice::<JournalEntry>(trimmed)
        && !entry.id.is_empty()
    {
        return Some(entry);
    }
    let debug = serde_json::from_slice::<DebugLogLine>(trimmed).ok()?;
    debug.into_journal_entry()
}

fn trim_ascii_whitespace(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |i| i + 1);
    &bytes[start..end]
}

/// `clickhousectl 0.6.1` `--features debug-log` JSONL record (`src/debug_log.rs`).
#[derive(Debug, Deserialize)]
struct DebugLogLine {
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    pid: Option<u64>,
    #[serde(default)]
    argv: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    agent: Option<DebugLogAgent>,
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    exit_code: Option<i32>,
    #[serde(default)]
    duration_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct DebugLogAgent {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
}

impl DebugLogLine {
    fn into_journal_entry(self) -> Option<JournalEntry> {
        if self.argv.len() < 2 {
            return None;
        }
        let args = &self.argv[1..];
        let (command, positionals) = parse_debug_command(args);
        if command.is_empty() {
            return None;
        }
        let project = self
            .env
            .get(PROJECT_DIR_ENV)
            .filter(|p| !p.is_empty())
            .cloned()
            .or_else(|| flag_value(args, "--project").map(str::to_owned))
            .or_else(|| self.cwd.clone());

        let actor = extract_debug_actor(&self.env, self.agent.as_ref());
        let invocation_id = self
            .env
            .get("CLICKHOUSECTL_INVOCATION_ID")
            .filter(|s| !s.is_empty())
            .cloned();
        let session = self
            .env
            .get("CLICKHOUSECTL_SESSION")
            .filter(|s| !s.is_empty())
            .cloned()
            .or_else(|| {
                self.agent
                    .as_ref()
                    .and_then(|a| a.session_id.clone())
                    .filter(|s| !s.is_empty())
            });
        let id = invocation_id.clone().unwrap_or_else(|| {
            format!(
                "debug:{}:{}",
                self.timestamp.as_deref().unwrap_or(""),
                self.pid.unwrap_or(0)
            )
        });
        let targets = extract_debug_targets(&command, args, &positionals, project.as_deref());
        let outcome = match (self.outcome.as_deref(), self.exit_code) {
            (Some("exit"), Some(0)) | (Some("exec"), _) => Some("ok".to_owned()),
            (Some("exit"), Some(3)) => Some("cancelled".to_owned()),
            (Some("exit"), Some(_)) => Some("error".to_owned()),
            _ => None,
        };
        let mutating = is_mutating_command(&command);

        Some(JournalEntry {
            v: 1,
            id,
            invocation_id,
            session,
            phase: Some("end".to_owned()),
            ts: self.timestamp,
            duration_ms: self.duration_ms,
            actor,
            command,
            flags: extract_flag_names(args),
            positionals,
            mutating,
            targets,
            project,
            outcome,
            exit_code: self.exit_code,
            error_code: None,
            extra: serde_json::Map::new(),
        })
    }
}

/// Flags that take a following value token in `debug-log` argv (superset of `summary::VALUED`).
const EXTRA_VALUED_FLAGS: &[&str] = &[
    "--org",
    "--service",
    "--service-id",
    "--database",
    "--user",
    "--password",
    "--host",
    "--file",
    "--query",
    "--new-name",
    "--standby-count",
    "--wait-timeout",
    "--api-url",
];

fn flag_takes_value(flag: &str) -> bool {
    if flag.contains('=') {
        return false;
    }
    matches!(
        flag,
        "--version"
            | "--name"
            | "--org-id"
            | "--org-name"
            | "--http-port"
            | "--tcp-port"
            | "--port"
            | "--config"
            | "--project"
            | "--provider"
            | "--region"
            | "--profile"
            | "--min-replica-memory-gb"
            | "--max-replica-memory-gb"
            | "--num-replicas"
            | "--min-replicas"
            | "--max-replicas"
            | "--idle-timeout-minutes"
            | "--ip-allow"
            | "--remove-ip-allow"
            | "--release-channel"
            | "--tag"
            | "--size"
            | "--postgres-version"
            | "--queries-file"
            | "--format"
            | "--output"
            | "--api-key"
            | "--api-secret"
            | "-v"
            | "-C"
            | "-e"
    ) || EXTRA_VALUED_FLAGS.contains(&flag)
}

/// Extracts `(command_path, trailing_positionals)` from a `debug-log` argv slice (excluding argv[0]).
fn parse_debug_command(args: &[String]) -> (String, Vec<String>) {
    let mut non_flags: Vec<&str> = Vec::new();
    let mut skip_next = false;
    for a in args {
        if a == "--" {
            break;
        }
        if skip_next {
            skip_next = false;
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            if flag_takes_value(a) {
                skip_next = true;
            }
            continue;
        }
        non_flags.push(a.as_str());
    }

    let path_len = match non_flags.as_slice() {
        [] => 0,
        ["cloud", "use", ..] => 2,
        [
            "local",
            "client" | "init" | "install" | "use" | "remove" | "list" | "which" | "status",
            ..,
        ] => 2,
        [_, _, _, ..] => 3,
        _ => non_flags.len(),
    };
    let command = non_flags[..path_len].join(" ");
    let positionals = non_flags[path_len..]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    (command, positionals)
}

fn extract_flag_names(args: &[String]) -> Vec<String> {
    args.iter()
        .take_while(|a| a.as_str() != "--")
        .filter_map(|a| {
            let stripped = a.strip_prefix("--")?;
            let name = stripped.split('=').next()?;
            (!name.is_empty()).then(|| name.to_owned())
        })
        .collect()
}

fn extract_debug_actor(
    env: &BTreeMap<String, String>,
    agent: Option<&DebugLogAgent>,
) -> JournalActor {
    if let Some(actor_id) = env.get("CLICKHOUSECTL_ACTOR").filter(|s| !s.is_empty()) {
        let kind = actor_id.split(':').next().map(str::to_owned);
        let name = actor_id.split_once(':').map(|(_, n)| n.to_owned());
        return JournalActor {
            id: actor_id.clone(),
            kind,
            name,
            source: Some("env".to_owned()),
            extra: serde_json::Map::new(),
        };
    }
    if let Some(a) = agent {
        let raw_id =
            a.id.as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("unknown");
        let id = if raw_id.starts_with("agent:") {
            raw_id.to_owned()
        } else {
            format!("agent:{raw_id}")
        };
        return JournalActor {
            id,
            kind: Some("agent".to_owned()),
            name: a.name.clone(),
            source: Some("debug-log".to_owned()),
            extra: serde_json::Map::new(),
        };
    }
    if env
        .get("CI")
        .is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
    {
        return JournalActor {
            id: "ci".to_owned(),
            kind: Some("ci".to_owned()),
            name: None,
            source: Some("env".to_owned()),
            extra: serde_json::Map::new(),
        };
    }
    JournalActor {
        id: "human".to_owned(),
        kind: Some("human".to_owned()),
        name: None,
        source: Some("default".to_owned()),
        extra: serde_json::Map::new(),
    }
}

fn extract_debug_targets(
    command: &str,
    args: &[String],
    positionals: &[String],
    project: Option<&str>,
) -> Vec<JournalTarget> {
    if let Some(target_id) = command_target(args, project.map(Path::new)) {
        return vec![journal_target_from_id(&target_id)];
    }
    let words: Vec<&str> = command.split_whitespace().collect();
    let org_id = flag_value(args, "--org-id").map(str::to_owned);
    let first_pos = positionals.first().cloned();
    match words.as_slice() {
        ["local", "client"] => {
            if let Some(p) = project {
                vec![JournalTarget {
                    kind: "local_clickhouse".to_owned(),
                    name: Some(first_pos.unwrap_or_else(|| "default".to_owned())),
                    project: Some(p.to_owned()),
                    ..JournalTarget::default()
                }]
            } else {
                Vec::new()
            }
        }
        ["local", "postgres" | "pg", ..] => {
            if let Some(p) = project {
                vec![JournalTarget {
                    kind: "local_postgres".to_owned(),
                    name: first_pos,
                    project: Some(p.to_owned()),
                    ..JournalTarget::default()
                }]
            } else {
                Vec::new()
            }
        }
        ["cloud", group, verb] if is_cloud_clickhouse_group(group) => {
            let service_id = if matches!(*verb, "create" | "list") {
                None
            } else {
                first_pos
            };
            if org_id.is_some() || service_id.is_some() {
                vec![JournalTarget {
                    kind: "cloud_service".to_owned(),
                    org_id,
                    service_id,
                    ..JournalTarget::default()
                }]
            } else {
                Vec::new()
            }
        }
        ["cloud", "postgres" | "pg", verb] => {
            let postgres_id = if matches!(*verb, "create" | "list") {
                None
            } else {
                first_pos
            };
            if org_id.is_some() || postgres_id.is_some() {
                vec![JournalTarget {
                    kind: "cloud_postgres".to_owned(),
                    org_id,
                    postgres_id,
                    ..JournalTarget::default()
                }]
            } else {
                Vec::new()
            }
        }
        ["cloud", "clickpipe", ..] => {
            let service_id = first_pos;
            if org_id.is_some() || service_id.is_some() {
                vec![JournalTarget {
                    kind: "cloud_service".to_owned(),
                    org_id,
                    service_id,
                    ..JournalTarget::default()
                }]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

fn journal_target_from_id(id: &TargetId) -> JournalTarget {
    match id {
        TargetId::LocalClickHouse { project, name } => JournalTarget {
            kind: "local_clickhouse".to_owned(),
            name: Some(name.clone()),
            project: Some(project.to_string_lossy().into_owned()),
            ..JournalTarget::default()
        },
        TargetId::LocalPostgres { project, key } => JournalTarget {
            kind: "local_postgres".to_owned(),
            name: Some(key.clone()),
            project: Some(project.to_string_lossy().into_owned()),
            ..JournalTarget::default()
        },
        TargetId::CloudService { org, id } => JournalTarget {
            kind: "cloud_service".to_owned(),
            org_id: Some(org.clone()),
            service_id: Some(id.clone()),
            ..JournalTarget::default()
        },
        TargetId::CloudPostgres { org, id } => JournalTarget {
            kind: "cloud_postgres".to_owned(),
            org_id: Some(org.clone()),
            postgres_id: Some(id.clone()),
            ..JournalTarget::default()
        },
        TargetId::Remote { id } => JournalTarget {
            kind: "remote".to_owned(),
            name: Some(id.to_string()),
            ..JournalTarget::default()
        },
    }
}

fn is_mutating_command(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    match words.as_slice() {
        ["local", "clickhouse" | "server" | "postgres" | "pg", verb] => {
            matches!(*verb, "start" | "stop" | "stop-all" | "remove" | "dotenv")
        }
        ["local", "install" | "use" | "remove" | "init"] => true,
        ["cloud", "use"] => true,
        ["cloud", "auth", "login" | "logout"] => true,
        ["cloud", group, verb]
            if is_cloud_clickhouse_group(group) || matches!(*group, "postgres" | "pg") =>
        {
            matches!(
                *verb,
                "create"
                    | "delete"
                    | "start"
                    | "stop"
                    | "wake"
                    | "scale"
                    | "update"
                    | "restart"
                    | "reset-password"
            )
        }
        ["cloud", "clickpipe", verb] => !matches!(*verb, "list" | "get"),
        _ => false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::io::Write;

    use super::*;

    const CHG02_LINE_1: &str = r#"{"v":1,"id":"e001","phase":"end","ts":"2026-11-06T11:40:03.000Z","duration_ms":3000,"actor":{"id":"agent:claude-code"},"command":"local clickhouse start","mutating":true,"targets":[{"kind":"local_clickhouse","name":"test","project":"/fixture/acme"}],"project":"/fixture/acme","outcome":"ok","exit_code":0}"#;
    const CHG02_LINE_2: &str = r#"{"v":1,"id":"e002","phase":"end","ts":"2026-11-06T11:41:00.000Z","duration_ms":100,"actor":{"id":"human"},"command":"local clickhouse stop","mutating":true,"targets":[{"kind":"local_clickhouse","name":"test","project":"/fixture/acme"}],"project":"/fixture/acme","outcome":"ok","exit_code":0}"#;

    #[test]
    fn starts_at_eof_and_reads_appended_and_partial_lines_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.jsonl");
        std::fs::write(&path, format!("{CHG02_LINE_1}\n")).unwrap();

        let mut tail = JournalTail::open_at_eof(path.clone());
        assert!(tail.poll().unwrap().is_empty(), "historical line skipped");

        // Append a complete line plus a torn trailing line.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(f, "{CHG02_LINE_2}").unwrap();
        write!(f, r#"{{"v":1,"id":"e003","command":"local "#).unwrap();
        f.flush().unwrap();

        let batch1 = tail.poll().unwrap();
        assert_eq!(batch1.len(), 1);
        assert_eq!(batch1[0].id, "e002");

        // Re-polling before the newline arrives yields nothing.
        assert!(tail.poll().unwrap().is_empty());

        // Complete the torn line.
        writeln!(f, r#"install","actor":{{"id":"human"}}}}"#).unwrap();
        f.flush().unwrap();

        let batch2 = tail.poll().unwrap();
        assert_eq!(batch2.len(), 1);
        assert_eq!(batch2[0].id, "e003");
        assert_eq!(batch2[0].command, "local install");

        // Already at EOF: reading again yields nothing.
        assert!(tail.poll().unwrap().is_empty());
    }

    #[test]
    fn handles_truncation_and_inode_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.jsonl");
        std::fs::write(&path, format!("{CHG02_LINE_1}\n{CHG02_LINE_2}\n")).unwrap();

        let mut tail = JournalTail::open_at_eof(path.clone());
        assert!(tail.poll().unwrap().is_empty());

        // Truncate in place with a shorter file.
        std::fs::write(&path, format!("{CHG02_LINE_1}\n")).unwrap();
        let after_truncate = tail.poll().unwrap();
        assert_eq!(after_truncate.len(), 1);
        assert_eq!(after_truncate[0].id, "e001");

        // Rotate by renaming away and creating a brand-new (even LARGER) file on a new inode.
        let rotated_away = dir.path().join("journal.1.jsonl");
        std::fs::rename(&path, &rotated_away).unwrap();
        std::fs::write(&path, format!("{CHG02_LINE_1}\n{CHG02_LINE_2}\n")).unwrap();
        let after_rotate = tail.poll().unwrap();
        assert_eq!(after_rotate.len(), 2, "new inode read from byte 0");
        assert_eq!(after_rotate[0].id, "e001");
        assert_eq!(after_rotate[1].id, "e002");

        // Reading again yields nothing.
        assert!(tail.poll().unwrap().is_empty());
    }

    #[test]
    fn missing_file_is_read_from_zero_once_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.jsonl");
        let mut tail = JournalTail::open_at_eof(path.clone());
        assert_eq!(tail.poll().unwrap_err().kind(), io::ErrorKind::NotFound);

        std::fs::write(&path, format!("{CHG02_LINE_1}\n")).unwrap();
        let entries = tail.poll().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "e001");
    }

    #[test]
    fn parses_clickhousectl_061_debug_log_jsonl() {
        let line = serde_json::json!({
            "timestamp": "2026-11-28T12:00:00.123Z",
            "pid": 4242,
            "version": "0.6.1",
            "argv": ["clickhousectl", "cloud", "clickhouse", "scale", "svc-1", "--org-id", "org-1", "--json"],
            "cwd": "/work/acme",
            "env": {
                "CLICKHOUSECTL_PROJECT_DIR": "/fixture/acme",
                "CLICKHOUSECTL_SESSION": "00000000-0000-4000-8000-00000000a5e1"
            },
            "dotenv": { "path": null, "vars": {} },
            "agent": { "id": "claude-code", "name": "Claude Code", "session_id": "ignored-when-env-set" },
            "json_output": true,
            "outcome": "exit",
            "exit_code": 0,
            "duration_ms": 812
        });
        let raw = serde_json::to_vec(&line).unwrap();
        let entry = parse_journal_line(&raw).unwrap();
        assert_eq!(entry.command, "cloud clickhouse scale");
        assert_eq!(entry.actor.id, "agent:claude-code");
        assert_eq!(entry.project.as_deref(), Some("/fixture/acme"));
        assert_eq!(
            entry.session.as_deref(),
            Some("00000000-0000-4000-8000-00000000a5e1")
        );
        assert_eq!(
            entry.target(),
            Some(TargetId::CloudService {
                org: "org-1".into(),
                id: "svc-1".into(),
            })
        );
        assert!(entry.mutating);
        assert_eq!(entry.outcome.as_deref(), Some("ok"));

        // `cloud use --org "Acme"` with `app:workbench` actor from env.
        let cloud_use = serde_json::json!({
            "timestamp": "2026-11-28T12:01:00.000Z",
            "pid": 4243,
            "version": "0.6.1",
            "argv": ["clickhousectl", "cloud", "use", "--org", "Acme", "--json"],
            "cwd": "/fixture/acme",
            "env": { "CLICKHOUSECTL_ACTOR": "app:workbench" },
            "agent": null,
            "outcome": "exit",
            "exit_code": 0,
            "duration_ms": 50
        });
        let use_entry = parse_journal_line(&serde_json::to_vec(&cloud_use).unwrap()).unwrap();
        assert_eq!(use_entry.command, "cloud use");
        assert_eq!(use_entry.actor.id, "app:workbench");
        assert_eq!(use_entry.project.as_deref(), Some("/fixture/acme"));

        // `local client` with exec outcome.
        let local_client = serde_json::json!({
            "timestamp": "2026-11-28T12:02:00.000Z",
            "pid": 4244,
            "version": "0.6.1",
            "argv": ["clickhousectl", "local", "client", "dev"],
            "cwd": "/fixture/acme",
            "env": {},
            "agent": { "id": "codex", "name": "Codex", "session_id": "sess-9" },
            "outcome": "exec",
            "exit_code": null,
            "duration_ms": 12
        });
        let client_entry = parse_journal_line(&serde_json::to_vec(&local_client).unwrap()).unwrap();
        assert_eq!(client_entry.command, "local client");
        assert_eq!(client_entry.actor.id, "agent:codex");
        assert_eq!(client_entry.session.as_deref(), Some("sess-9"));
        assert_eq!(
            client_entry.target(),
            Some(TargetId::LocalClickHouse {
                project: PathBuf::from("/fixture/acme"),
                name: "dev".into(),
            })
        );
    }
}
