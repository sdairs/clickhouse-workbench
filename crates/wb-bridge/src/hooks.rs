//! Ephemeral per-session hook protocol (D-22).
//!
//! Harnesses that support session-scoped hooks (for example Claude Code via a temporary
//! `--settings` file) invoke `wb-bridge-hook`, which parses the hook's stdin JSON into a
//! redacted [`HookEvent`] and sends a one-shot `wb_hook` message over `bridge.sock`.
//!
//! Every string entering a [`HookEvent`] is redacted with `wb_core::secrets::Redactor` and
//! [`crate::policy::redact_sql`], secret CLI flags are stripped before storage, and summaries are
//! truncated safely on UTF-8 character boundaries.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wb_core::secrets::Redactor;
use wb_core::secrets::redact::REDACTED;

use crate::{SessionId, policy};

/// Maximum number of Unicode scalar values kept in summary fields (`tool_input_summary`,
/// `bash_command`, `message`, `tool_name`).
pub const MAX_SUMMARY_CHARS: usize = 240;
/// Maximum number of Unicode scalar values kept in `cwd`.
pub const MAX_CWD_CHARS: usize = 512;
/// Maximum number of redacted `chctl_args` entries captured from a command.
pub const MAX_CHCTL_ARGS: usize = 32;
/// Maximum length (in Unicode scalar values) of any single entry in `chctl_args`.
pub const MAX_ARG_CHARS: usize = 160;

/// The lifecycle event reported by an agent harness hook.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookKind {
    PreToolUse,
    PostToolUse,
    Notification,
    Stop,
    SubagentStop,
    Generic(String),
}

impl HookKind {
    /// Parses a hook event name (Claude Code PascalCase or snake_case) into a [`HookKind`].
    pub fn from_event_name(name: &str) -> Self {
        let trimmed = name.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "pretooluse" | "pre_tool_use" | "pre-tool-use" => Self::PreToolUse,
            "posttooluse" | "post_tool_use" | "post-tool-use" => Self::PostToolUse,
            "notification" => Self::Notification,
            "stop" => Self::Stop,
            "subagentstop" | "subagent_stop" | "subagent-stop" => Self::SubagentStop,
            "" => Self::Generic("unknown".to_owned()),
            _ => Self::Generic(truncate_chars(trimmed, 64)),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::PreToolUse => "pre_tool_use",
            Self::PostToolUse => "post_tool_use",
            Self::Notification => "notification",
            Self::Stop => "stop",
            Self::SubagentStop => "subagent_stop",
            Self::Generic(s) => s.as_str(),
        }
    }
}

impl fmt::Display for HookKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A structured, redacted hook event emitted by an agent harness.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookEvent {
    pub kind: HookKind,
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_input_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bash_command: Option<String>,
    #[serde(default)]
    pub is_chctl: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chctl_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_status: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub timestamp_ms: u64,
}

/// A verified hook event delivered to the application along with its owning terminal session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HookNotification {
    pub session: SessionId,
    pub label: String,
    pub event: HookEvent,
}

impl HookEvent {
    /// Parses Claude Code's standard hook stdin JSON into a structured, redacted [`HookEvent`].
    ///
    /// When `hook_event_name` is empty, falls back to `raw["hook_event_name"]`.
    /// Recognizes `tool_name`, `tool_input` (including `command` for Bash/shell tools),
    /// `tool_response`, `message`, `notification_type`, `cwd`, and `timestamp_ms`.
    pub fn from_claude_hook_json(hook_event_name: &str, raw: &Value, harness: &str) -> Self {
        let effective_event = if hook_event_name.trim().is_empty() {
            raw.get("hook_event_name")
                .and_then(Value::as_str)
                .unwrap_or("")
        } else {
            hook_event_name
        };
        let kind = HookKind::from_event_name(effective_event);
        let harness = if harness.trim().is_empty() {
            "unknown".to_owned()
        } else {
            truncate_chars(&redact_text(harness.trim()), 64)
        };

        let tool_name = raw
            .get("tool_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(&redact_text(s), MAX_SUMMARY_CHARS));

        let raw_bash_cmd = extract_bash_command(tool_name.as_deref(), raw.get("tool_input"));
        let (is_chctl, chctl_args) = match raw_bash_cmd {
            Some(cmd) => match extract_chctl_args(cmd) {
                Some(args) => (true, args),
                None => (false, Vec::new()),
            },
            None => (false, Vec::new()),
        };

        let bash_command = raw_bash_cmd
            .map(redact_command_text)
            .map(|s| truncate_chars(&s, MAX_SUMMARY_CHARS));

        let tool_input_summary =
            summarize_tool_input(raw.get("tool_input"), bash_command.as_deref());
        let exit_status = extract_exit_status(raw);
        let message =
            extract_message(raw).map(|s| truncate_chars(&redact_text(&s), MAX_SUMMARY_CHARS));
        let cwd = raw
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(&redact_text(s), MAX_CWD_CHARS));
        let timestamp_ms = raw
            .get("timestamp_ms")
            .and_then(Value::as_u64)
            .unwrap_or_else(now_unix_ms);

        HookEvent {
            kind,
            harness,
            tool_name,
            tool_input_summary,
            bash_command,
            is_chctl,
            chctl_args,
            exit_status,
            message,
            cwd,
            timestamp_ms,
        }
    }

    /// Re-applies redaction and length bounds in place as defense-in-depth on the bridge server.
    pub fn sanitize(&mut self) {
        self.harness = truncate_chars(&redact_text(&self.harness), 64);
        if let Some(name) = &mut self.tool_name {
            *name = truncate_chars(&redact_text(name), MAX_SUMMARY_CHARS);
        }
        if let Some(summary) = &mut self.tool_input_summary {
            *summary = truncate_chars(&redact_command_text(summary), MAX_SUMMARY_CHARS);
        }
        if let Some(cmd) = &mut self.bash_command {
            *cmd = truncate_chars(&redact_command_text(cmd), MAX_SUMMARY_CHARS);
        }
        if !self.chctl_args.is_empty() {
            self.chctl_args = redact_args(&self.chctl_args);
        }
        if let Some(msg) = &mut self.message {
            *msg = truncate_chars(&redact_text(msg), MAX_SUMMARY_CHARS);
        }
        if let Some(cwd) = &mut self.cwd {
            *cwd = truncate_chars(&redact_text(cwd), MAX_CWD_CHARS);
        }
        if self.timestamp_ms == 0 {
            self.timestamp_ms = now_unix_ms();
        }
    }
}

fn now_unix_ms() -> u64 {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(ms).unwrap_or(u64::MAX)
}

/// Truncates `s` to at most `max_chars` Unicode scalar values, always on a UTF-8 char boundary.
pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    match s.char_indices().nth(keep) {
        Some((idx, _)) => {
            let mut out = String::with_capacity(idx + '…'.len_utf8());
            out.push_str(&s[..idx]);
            out.push('…');
            out
        }
        None => s.to_owned(),
    }
}

fn redact_text(s: &str) -> String {
    Redactor::global().redact(s).into_owned()
}

/// Redacts secrets from a shell command string: SQL credential literals (both bare and inside
/// shell double-quoted arguments such as `--query "SELECT ... s3(...)"`), long secret flags,
/// Bearer/Basic auth headers, URL userinfo, `key=value` pairs, and registered secrets.
pub(crate) fn redact_command_text(cmd: &str) -> String {
    let sql_safe = redact_sql_in_shell(cmd);
    let flag_safe = redact_long_secret_flags(&sql_safe);
    let bearer_safe = redact_auth_schemes(&flag_safe);
    Redactor::global().redact(&bearer_safe).into_owned()
}

fn redact_sql_in_shell(cmd: &str) -> String {
    let pass1 = policy::redact_sql(cmd);
    let mut out = String::with_capacity(pass1.len());
    let chars: Vec<char> = pass1.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '"' {
            let start = i;
            i += 1;
            let mut inner = String::new();
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    inner.push(chars[i]);
                    inner.push(chars[i + 1]);
                    i += 2;
                } else if chars[i] == '"' {
                    break;
                } else {
                    inner.push(chars[i]);
                    i += 1;
                }
            }
            if i < chars.len() && chars[i] == '"' {
                out.push('"');
                if inner.contains('(') {
                    out.push_str(&policy::redact_sql(&inner));
                } else {
                    out.push_str(&inner);
                }
                out.push('"');
                i += 1;
            } else {
                for c in &chars[start..] {
                    out.push(*c);
                }
                break;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn is_bash_tool(tool_name: Option<&str>) -> bool {
    match tool_name {
        Some(n) => matches!(
            n.to_ascii_lowercase().as_str(),
            "bash" | "shell" | "terminal" | "execute_command" | "run_shell_command"
        ),
        None => false,
    }
}

fn extract_bash_command<'a>(
    tool_name: Option<&str>,
    tool_input: Option<&'a Value>,
) -> Option<&'a str> {
    let obj = tool_input?.as_object()?;
    if is_bash_tool(tool_name) || tool_name.is_none() {
        obj.get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    } else {
        None
    }
}

fn summarize_tool_input(tool_input: Option<&Value>, bash_command: Option<&str>) -> Option<String> {
    if let Some(cmd) = bash_command {
        return Some(cmd.to_owned());
    }
    let val = tool_input?;
    if val.is_null() {
        return None;
    }
    match val {
        Value::String(s) if !s.trim().is_empty() => Some(truncate_chars(
            &redact_command_text(s.trim()),
            MAX_SUMMARY_CHARS,
        )),
        Value::Object(map) => {
            for key in [
                "command",
                "file_path",
                "path",
                "pattern",
                "url",
                "query",
                "description",
            ] {
                if let Some(s) = map.get(key).and_then(Value::as_str)
                    && !s.trim().is_empty()
                {
                    return Some(truncate_chars(
                        &redact_command_text(s.trim()),
                        MAX_SUMMARY_CHARS,
                    ));
                }
            }
            if map.is_empty() {
                return None;
            }
            let mut cloned = Value::Object(map.clone());
            Redactor::global().redact_json(&mut cloned);
            let compact = serde_json::to_string(&cloned).ok()?;
            Some(truncate_chars(
                &redact_command_text(&compact),
                MAX_SUMMARY_CHARS,
            ))
        }
        _ => {
            let mut cloned = val.clone();
            Redactor::global().redact_json(&mut cloned);
            let compact = serde_json::to_string(&cloned).ok()?;
            Some(truncate_chars(&redact_text(&compact), MAX_SUMMARY_CHARS))
        }
    }
}

fn extract_exit_status(raw: &Value) -> Option<i32> {
    const KEYS: &[&str] = &["exitCode", "exit_code", "exitStatus", "exit_status"];
    if let Some(resp) = raw.get("tool_response").and_then(Value::as_object) {
        for k in KEYS {
            if let Some(n) = resp.get(*k).and_then(Value::as_i64) {
                return i32::try_from(n).ok();
            }
        }
    }
    for k in KEYS {
        if let Some(n) = raw.get(*k).and_then(Value::as_i64) {
            return i32::try_from(n).ok();
        }
    }
    None
}

fn extract_message(raw: &Value) -> Option<String> {
    for key in ["message", "reason", "notification_type", "title"] {
        if let Some(s) = raw.get(key).and_then(Value::as_str)
            && !s.trim().is_empty()
        {
            return Some(s.trim().to_owned());
        }
    }
    None
}

/// Checks whether a long CLI flag name (such as `--api-secret` or `--password`) carries a secret.
fn is_secret_flag(flag: &str) -> bool {
    let Some(name) = flag.strip_prefix("--") else {
        return false;
    };
    if name.is_empty() {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split(['-', '_']).collect();
    if segments.iter().any(|s| {
        matches!(
            *s,
            "password" | "passwd" | "secret" | "token" | "bearer" | "credential" | "credentials"
        )
    }) {
        return true;
    }
    let joined: String = segments.concat();
    joined.contains("apikey")
        || joined.contains("clickhousekey")
        || joined.contains("privatekey")
        || joined.contains("accesskey")
}

/// Redacts `--<secret-flag> <value>` forms in a shell command line.
fn redact_long_secret_flags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut last = 0;
    while i < s.len() {
        let rest = &s[i..];
        let at_word_start = i == 0
            || s[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || c == '\'' || c == '"');
        if at_word_start && rest.starts_with("--") {
            let flag_len = rest
                .find(|c: char| c.is_whitespace() || c == '=' || c == '\'' || c == '"')
                .unwrap_or(rest.len());
            let flag = &rest[..flag_len];
            if is_secret_flag(flag) {
                let after = &rest[flag_len..];
                if let Some(eq_rest) = after.strip_prefix('=') {
                    let val_len = value_span(eq_rest);
                    if val_len > 0 {
                        let start = i + flag_len + 1;
                        out.push_str(&s[last..start]);
                        out.push_str(REDACTED);
                        i = start + val_len;
                        last = i;
                        continue;
                    }
                } else {
                    let gap = after.len() - after.trim_start_matches([' ', '\t']).len();
                    let value = &after[gap..];
                    let val_len = value_span(value);
                    if gap > 0 && val_len > 0 && !value.starts_with("--") {
                        let start = i + flag_len + gap;
                        out.push_str(&s[last..start]);
                        out.push_str(REDACTED);
                        i = start + val_len;
                        last = i;
                        continue;
                    }
                }
            }
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    out.push_str(&s[last..]);
    out
}

/// Redacts `Bearer <token>` and `Basic <credentials>` values in headers or CLI flags.
fn redact_auth_schemes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut last = 0;
    while i < s.len() {
        let rest = &s[i..];
        let at_boundary = i == 0
            || s[..i]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_');
        if at_boundary {
            let scheme_len = [
                "Bearer ", "bearer ", "BEARER ", "Basic ", "basic ", "BASIC ",
            ]
            .iter()
            .find_map(|p| rest.starts_with(p).then_some(p.len()));
            if let Some(slen) = scheme_len {
                let after = &rest[slen..];
                let val_len = after
                    .find(|c: char| {
                        c.is_whitespace() || c == '\'' || c == '"' || c == ',' || c == ';'
                    })
                    .unwrap_or(after.len());
                if val_len > 0 && !after.starts_with(REDACTED) {
                    let start = i + slen;
                    out.push_str(&s[last..start]);
                    out.push_str(REDACTED);
                    i = start + val_len;
                    last = i;
                    continue;
                }
            }
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    out.push_str(&s[last..]);
    out
}

fn value_span(value: &str) -> usize {
    match value.chars().next() {
        Some(q @ ('\'' | '"')) => value[1..].find(q).map_or(value.len(), |e| e + 2),
        _ => value
            .find(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&'))
            .unwrap_or(value.len()),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ShellTok {
    Word(String),
    Sep,
    /// A redirection operator; `takes_target` is true for `>`, `>>`, `<`, `2>`, etc.,
    /// and false for self-contained fd duplications like `2>&1`.
    Redirect {
        takes_target: bool,
    },
}

fn tokenize_shell(cmd: &str) -> Vec<ShellTok> {
    let mut out = Vec::new();
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            out.push(ShellTok::Sep);
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == ';' {
            out.push(ShellTok::Sep);
            i += 1;
            continue;
        }
        if c == '|' {
            out.push(ShellTok::Sep);
            i += if chars.get(i + 1) == Some(&'|') { 2 } else { 1 };
            continue;
        }
        if c == '&' {
            if chars.get(i + 1) == Some(&'>') {
                i += 2;
                if chars.get(i) == Some(&'>') {
                    i += 1;
                }
                out.push(ShellTok::Redirect { takes_target: true });
            } else {
                out.push(ShellTok::Sep);
                i += if chars.get(i + 1) == Some(&'&') { 2 } else { 1 };
            }
            continue;
        }
        if c == '>' || c == '<' {
            let (next_i, takes_target) = consume_redirect(&chars, i);
            out.push(ShellTok::Redirect { takes_target });
            i = next_i;
            continue;
        }
        // Check for fd-prefixed redirect like `2>&1`, `2>err.log`, `1>>out.log`.
        if c.is_ascii_digit() && matches!(chars.get(i + 1), Some('>' | '<')) {
            let (next_i, takes_target) = consume_redirect(&chars, i + 1);
            out.push(ShellTok::Redirect { takes_target });
            i = next_i;
            continue;
        }

        // Read a shell word (handling single/double quotes and backslash escapes).
        let mut word = String::new();
        while i < chars.len() {
            let ch = chars[i];
            if ch.is_whitespace() || matches!(ch, ';' | '|' | '&' | '>' | '<') {
                break;
            }
            match ch {
                '\'' => {
                    i += 1;
                    while i < chars.len() && chars[i] != '\'' {
                        word.push(chars[i]);
                        i += 1;
                    }
                    if i < chars.len() {
                        i += 1;
                    }
                }
                '"' => {
                    i += 1;
                    while i < chars.len() && chars[i] != '"' {
                        if chars[i] == '\\'
                            && let Some(&next) = chars.get(i + 1)
                            && matches!(next, '"' | '\\' | '$' | '`')
                        {
                            word.push(next);
                            i += 2;
                            continue;
                        }
                        word.push(chars[i]);
                        i += 1;
                    }
                    if i < chars.len() {
                        i += 1;
                    }
                }
                '\\' => {
                    if let Some(&next) = chars.get(i + 1) {
                        word.push(next);
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                _ => {
                    word.push(ch);
                    i += 1;
                }
            }
        }
        out.push(ShellTok::Word(word));
    }
    out
}

fn consume_redirect(chars: &[char], start: usize) -> (usize, bool) {
    let op = chars[start];
    let mut i = start + 1;
    if chars.get(i) == Some(&op) {
        i += 1;
        if op == '<' && chars.get(i) == Some(&'<') {
            i += 1;
        }
    }
    if chars.get(i) == Some(&'&') {
        i += 1;
        // `>&1`, `>&-`, `<&0`
        while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '-') {
            i += 1;
        }
        return (i, false);
    }
    // If attached directly to a target without whitespace (e.g. `>out.txt`), skip that attached target.
    if chars
        .get(i)
        .is_some_and(|c| !c.is_whitespace() && !matches!(c, ';' | '|' | '&'))
    {
        while i < chars.len() && !chars[i].is_whitespace() && !matches!(chars[i], ';' | '|' | '&') {
            i += 1;
        }
        return (i, false);
    }
    (i, true)
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_chctl_binary(word: &str) -> bool {
    let base = word.rsplit('/').next().unwrap_or(word);
    base == "clickhousectl" || base == "chctl"
}

/// Detects whether `cmd` executes `clickhousectl` or `chctl` in any command segment, returning
/// the redacted argument list when found.
pub fn extract_chctl_args(cmd: &str) -> Option<Vec<String>> {
    let tokens = tokenize_shell(cmd);
    let mut words: Vec<String> = Vec::new();
    let mut skip_next_word = false;

    for tok in tokens.into_iter().chain(std::iter::once(ShellTok::Sep)) {
        match tok {
            ShellTok::Sep => {
                if let Some(args) = check_segment(&words) {
                    return Some(args);
                }
                words.clear();
                skip_next_word = false;
            }
            ShellTok::Redirect { takes_target } => {
                skip_next_word = takes_target;
            }
            ShellTok::Word(w) => {
                if skip_next_word {
                    skip_next_word = false;
                } else {
                    words.push(w);
                }
            }
        }
    }
    None
}

fn check_segment(words: &[String]) -> Option<Vec<String>> {
    let mut i = 0;
    while i < words.len() {
        if is_env_assignment(&words[i]) {
            i += 1;
            continue;
        }
        match words[i].as_str() {
            "env" => {
                i += 1;
                while i < words.len() {
                    let w = words[i].as_str();
                    if w == "-u" || w == "-C" || w == "-S" {
                        i += 2;
                    } else if w.starts_with('-') || is_env_assignment(w) {
                        i += 1;
                    } else {
                        break;
                    }
                }
            }
            "command" | "time" | "exec" | "nohup" => {
                i += 1;
                while i < words.len() && words[i].starts_with('-') {
                    i += 1;
                }
            }
            _ => break,
        }
    }
    let cmd = words.get(i)?;
    if !is_chctl_binary(cmd) {
        return None;
    }
    Some(redact_args(&words[i + 1..]))
}

/// Redacts secret flags, secret `key=value` arguments, SQL credentials, and registered secret
/// values from an extracted argument slice, bounding both count and per-arg length.
fn redact_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len().min(MAX_CHCTL_ARGS));
    let mut redact_next = false;

    for arg in args.iter().take(MAX_CHCTL_ARGS) {
        if redact_next {
            out.push(REDACTED.to_owned());
            redact_next = false;
            continue;
        }
        if is_secret_flag(arg) {
            redact_next = true;
            out.push(arg.clone());
            continue;
        }
        if let Some((flag, _)) = arg.split_once('=')
            && is_secret_flag(flag)
        {
            out.push(format!("{flag}={REDACTED}"));
            continue;
        }
        let safe = redact_command_text(arg);
        out.push(truncate_chars(&safe, MAX_ARG_CHARS));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_claude_pre_tool_use_chctl_and_redacts_secrets() {
        let raw = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {
                "command": "CLICKHOUSE_CLOUD_API_SECRET=envSec99 /usr/local/bin/clickhousectl cloud auth login --api-key AK_LIVE_123 --api-secret 'super secret 456' --password=pw789 --token tok321 --org acme 2>&1"
            },
            "cwd": "/work/acme"
        });
        let ev = HookEvent::from_claude_hook_json("PreToolUse", &raw, "claude-code");
        assert_eq!(ev.kind, HookKind::PreToolUse);
        assert_eq!(ev.harness, "claude-code");
        assert_eq!(ev.tool_name.as_deref(), Some("Bash"));
        assert!(ev.is_chctl);
        assert_eq!(
            ev.chctl_args,
            vec![
                "cloud",
                "auth",
                "login",
                "--api-key",
                REDACTED,
                "--api-secret",
                REDACTED,
                "--password=<redacted>",
                "--token",
                REDACTED,
                "--org",
                "acme",
            ]
        );
        let joined = serde_json::to_string(&ev).unwrap();
        for secret in [
            "envSec99",
            "AK_LIVE_123",
            "super secret 456",
            "pw789",
            "tok321",
        ] {
            assert!(!joined.contains(secret), "{secret} leaked in {joined}");
        }
        assert_eq!(ev.cwd.as_deref(), Some("/work/acme"));
        assert!(ev.timestamp_ms > 0);
    }

    #[test]
    fn detects_chctl_in_compound_commands_and_ignores_mentions_in_other_commands() {
        let yes: &[(&str, &[&str])] = &[
            ("chctl local status", &["local", "status"]),
            (
                "cd /tmp/proj && clickhousectl local start default | tee out.log",
                &["local", "start", "default"],
            ),
            (
                "env FOO=1 chctl cloud service list --org acme > /tmp/s.json",
                &["cloud", "service", "list", "--org", "acme"],
            ),
        ];
        for (cmd, want) in yes {
            let raw = json!({"tool_name": "Bash", "tool_input": {"command": cmd}});
            let ev = HookEvent::from_claude_hook_json("PreToolUse", &raw, "claude-code");
            assert!(ev.is_chctl, "{cmd}");
            assert_eq!(ev.chctl_args, *want, "{cmd}");
        }

        let no = [
            "echo 'use clickhousectl local status'",
            "cat README.md | grep chctl",
            "ls -la /tmp",
        ];
        for cmd in no {
            let raw = json!({"tool_name": "Bash", "tool_input": {"command": cmd}});
            let ev = HookEvent::from_claude_hook_json("PreToolUse", &raw, "claude-code");
            assert!(!ev.is_chctl, "{cmd} should not be detected as chctl");
            assert!(ev.chctl_args.is_empty());
        }
    }

    #[test]
    fn parses_post_tool_use_exit_status_and_sql_secrets_in_query_arg() {
        let raw = json!({
            "tool_name": "Bash",
            "tool_input": {
                "command": "chctl local client default --query \"SELECT * FROM s3('https://b.example/a.parquet', 'AKIAHOOK1', 'hookSecretValue2', 'Parquet')\""
            },
            "tool_response": {
                "stdout": "10",
                "exitCode": 0
            }
        });
        let ev = HookEvent::from_claude_hook_json("PostToolUse", &raw, "claude-code");
        assert_eq!(ev.kind, HookKind::PostToolUse);
        assert_eq!(ev.exit_status, Some(0));
        assert!(ev.is_chctl);
        let serialized = serde_json::to_string(&ev).unwrap();
        assert!(!serialized.contains("AKIAHOOK1"), "{serialized}");
        assert!(!serialized.contains("hookSecretValue2"), "{serialized}");
        assert!(
            serialized.contains("https://b.example/a.parquet"),
            "{serialized}"
        );
    }

    #[test]
    fn parses_notification_stop_subagent_stop_and_generic_events() {
        let notif = HookEvent::from_claude_hook_json(
            "Notification",
            &json!({
                "notification_type": "permission_prompt",
                "message": "Claude needs permission",
                "cwd": "/work/acme"
            }),
            "claude-code",
        );
        assert_eq!(notif.kind, HookKind::Notification);
        assert_eq!(notif.message.as_deref(), Some("Claude needs permission"));

        let fallback = HookEvent::from_claude_hook_json(
            "",
            &json!({"hook_event_name": "SubagentStop", "notification_type": "done"}),
            "claude-code",
        );
        assert_eq!(fallback.kind, HookKind::SubagentStop);
        assert_eq!(fallback.message.as_deref(), Some("done"));

        let stop = HookEvent::from_claude_hook_json("Stop", &json!({}), "claude-code");
        assert_eq!(stop.kind, HookKind::Stop);

        let generic = HookEvent::from_claude_hook_json("SessionStart", &json!({}), "codex");
        assert_eq!(generic.kind, HookKind::Generic("SessionStart".into()));
    }

    #[test]
    fn truncates_multibyte_summaries_on_char_boundaries() {
        let long_cmd = "é🔥".repeat(300);
        let raw = json!({
            "tool_name": "Bash",
            "tool_input": { "command": long_cmd },
            "message": "ü".repeat(400)
        });
        let ev = HookEvent::from_claude_hook_json("PreToolUse", &raw, "claude-code");
        let cmd = ev.bash_command.unwrap();
        assert_eq!(cmd.chars().count(), MAX_SUMMARY_CHARS);
        assert!(cmd.ends_with('…'));
        let msg = ev.message.unwrap();
        assert_eq!(msg.chars().count(), MAX_SUMMARY_CHARS);
        assert!(msg.ends_with('…'));
    }

    #[test]
    fn non_bash_tool_summarizes_path_or_redacted_json() {
        let read_ev = HookEvent::from_claude_hook_json(
            "PreToolUse",
            &json!({
                "tool_name": "Read",
                "tool_input": {"file_path": "/work/acme/schema.sql"}
            }),
            "claude-code",
        );
        assert!(!read_ev.is_chctl);
        assert!(read_ev.bash_command.is_none());
        assert_eq!(
            read_ev.tool_input_summary.as_deref(),
            Some("/work/acme/schema.sql")
        );

        let custom_ev = HookEvent::from_claude_hook_json(
            "PreToolUse",
            &json!({
                "tool_name": "CustomTool",
                "tool_input": {"host": "db.example", "password": "secretValue99"}
            }),
            "claude-code",
        );
        let summary = custom_ev.tool_input_summary.unwrap();
        assert!(!summary.contains("secretValue99"), "{summary}");
        assert!(summary.contains("db.example"), "{summary}");
    }
}
