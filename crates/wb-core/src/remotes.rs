//! Remote self-hosted targets (WB-021): the registry in `remotes.toml`, endpoint parsing, probe
//! health and the probe scheduler. Temporary home until clickhousectl holds remotes (CHG-03, D-08).
//!
//! ```toml
//! version = 1
//!
//! [[remote]]
//! id = "8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a10"
//! name = "ch-shard-a"
//! group = "k8s-onprem"
//! host = "ch-a.example.invalid"
//! http_port = 8443
//! tls = true
//! user = "default"
//! secret_ref = "password/remote:8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a10"
//! added_at = "2026-11-06T12:00:00Z"
//! ```
//!
//! - No secrets and no env tag in the file: passwords are WB-048's keychain entries (account
//!   `password/<TargetId::key()>`, which `secret_ref` names), tags are `env-tags.toml` (WB-022).
//! - The file is [`FileKind::Remotes`] on a [`RawStore`]: written atomically with mode 0600.
//!   Unknown keys (top level and per remote) are kept and written back. A file that doesn't parse
//!   leaves the registry as it was and blocks every save until it parses again: the app never
//!   overwrites a file it could not read.
//! - Health is probed with `SELECT version(), uptime()` every 30 s, backing off to 300 s on
//!   failure, at most four at once, paused while the window is hidden ([`ProbeScheduler`]).

use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use toml::{Table, Value};
use uuid::Uuid;

use crate::env_tags::EnvTags;
use crate::model::{Endpoint, Engine, Location, Protocol, Source, Target, TargetFacts};
use crate::persist::{FileKind, RawStore};
use crate::secrets::{CachedSecrets, Secret, SecretError, SecretKind, SecretStore, account};
use crate::target_id::TargetId;

/// The file's schema version.
pub const VERSION: i64 = 1;
/// The group a remote gets when none is given.
pub const DEFAULT_GROUP: &str = "remote";
/// The user a remote gets when none is given.
pub const DEFAULT_USER: &str = "default";
/// The health probe and the dialog's Test connection.
pub const PROBE_SQL: &str = "SELECT version(), uptime()";
/// Each probe (and Test connection) gives up after this long.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Probe interval while healthy, and the first step of the backoff.
pub const PROBE_INTERVAL: Duration = Duration::from_secs(30);
/// The backoff never waits longer than this.
pub const BACKOFF_CAP: Duration = Duration::from_secs(300);
/// Probes in flight at once.
pub const MAX_IN_FLIGHT: usize = 4;
/// `AUTHENTICATION_FAILED`.
pub const AUTH_FAILED_CODE: i32 = 516;

/// The HTTP(S) port for `tls` when none is given: 8443 with TLS, 8123 without.
pub fn default_port(tls: bool) -> u16 {
    if tls { 8443 } else { 8123 }
}

/// One registered self-hosted server. Field for field what CHG-03 will hold.
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteTarget {
    pub id: Uuid,
    pub name: String,
    pub group: String,
    pub host: String,
    pub http_port: u16,
    pub native_port: Option<u16>,
    pub tls: bool,
    pub ca_path: Option<PathBuf>,
    pub user: String,
    /// The keychain account holding the password (`password/remote:<id>`), never the password.
    pub secret_ref: Option<String>,
    pub database: Option<String>,
    /// RFC 3339 UTC, e.g. `2026-11-06T12:00:00Z`.
    pub added_at: String,
    /// Keys this build doesn't know, written back as read.
    extra: Table,
}

impl RemoteTarget {
    /// A new remote with a fresh id, added now. `group` and `user` fall back to their defaults
    /// when blank.
    pub fn new(name: &str, group: &str, host: &str, http_port: u16, tls: bool, user: &str) -> Self {
        let or = |v: &str, d: &str| {
            let v = v.trim();
            if v.is_empty() {
                d.to_owned()
            } else {
                v.to_owned()
            }
        };
        RemoteTarget {
            id: Uuid::new_v4(),
            name: name.trim().to_owned(),
            group: or(group, DEFAULT_GROUP),
            host: host.trim().to_owned(),
            http_port,
            native_port: None,
            tls,
            ca_path: None,
            user: or(user, DEFAULT_USER),
            secret_ref: None,
            database: None,
            added_at: crate::command_log::utc_iso(SystemTime::now()),
            extra: Table::new(),
        }
    }

    pub fn target_id(&self) -> TargetId {
        TargetId::Remote { id: self.id }
    }

    /// The keychain account of its password.
    pub fn password_account(&self) -> String {
        account(&self.target_id(), SecretKind::Password)
    }

    /// The keys this build doesn't know.
    pub fn extra(&self) -> &Table {
        &self.extra
    }

    /// `host:port`, with an IPv6 host in brackets.
    pub fn authority(&self) -> String {
        format!("{}:{}", url_host(&self.host), self.http_port)
    }

    /// The inventory's view of it: its HTTP(S) endpoint and the probe's status and version.
    pub fn to_target(&self, health: &HealthState, at: f64) -> Target {
        let version = match health {
            HealthState::Ok { version, .. } => Some(version.clone()),
            HealthState::Failing { version, .. } => version.clone(),
            HealthState::Unknown => None,
        };
        Target {
            id: self.target_id(),
            display_name: self.name.clone(),
            kind: Engine::ClickHouse,
            location: Location::Remote {
                group: self.group.clone(),
            },
            env: None,
            status: status_for(health),
            version,
            endpoints: vec![Endpoint {
                protocol: if self.tls {
                    Protocol::Https
                } else {
                    Protocol::Http
                },
                host: url_host(&self.host),
                port: self.http_port,
                tls: self.tls,
                username: Some(self.user.clone()),
            }],
            facts: TargetFacts::default(),
            last_refreshed: at,
            source: Source::Remote,
        }
    }

    fn from_table(mut t: Table) -> Result<Self, String> {
        let mut text = |k: &str| match t.remove(k) {
            Some(Value::String(s)) => Ok(Some(s)),
            None => Ok(None),
            Some(_) => Err(format!("`{k}` must be a string")),
        };
        let id = text("id")?.ok_or("missing `id`")?;
        let id = Uuid::parse_str(&id).map_err(|_| format!("`id` is not a UUID: {id}"))?;
        let name = text("name")?.ok_or("missing `name`")?;
        let group = text("group")?.unwrap_or_else(|| DEFAULT_GROUP.to_owned());
        let host = text("host")?.ok_or("missing `host`")?;
        let user = text("user")?.unwrap_or_else(|| DEFAULT_USER.to_owned());
        let ca_path = text("ca_path")?.map(PathBuf::from);
        let secret_ref = text("secret_ref")?;
        let database = text("database")?;
        let added_at = text("added_at")?.unwrap_or_default();
        let tls = match t.remove("tls") {
            Some(Value::Boolean(b)) => b,
            None => true,
            Some(_) => return Err("`tls` must be true or false".into()),
        };
        let mut port = |k: &str| match t.remove(k) {
            Some(Value::Integer(n)) => u16::try_from(n)
                .ok()
                .filter(|p| *p > 0)
                .map(Some)
                .ok_or(format!("`{k}` must be 1–65535")),
            None => Ok(None),
            Some(_) => Err(format!("`{k}` must be a number")),
        };
        let http_port = port("http_port")?.unwrap_or(default_port(tls));
        let native_port = port("native_port")?;
        Ok(RemoteTarget {
            id,
            name,
            group,
            host,
            http_port,
            native_port,
            tls,
            ca_path,
            user,
            secret_ref,
            database,
            added_at,
            extra: t,
        })
    }

    fn to_table(&self) -> Table {
        let mut t = Table::new();
        let s = |v: &str| Value::String(v.to_owned());
        t.insert("id".into(), s(&self.id.to_string()));
        t.insert("name".into(), s(&self.name));
        t.insert("group".into(), s(&self.group));
        t.insert("host".into(), s(&self.host));
        t.insert("http_port".into(), Value::Integer(self.http_port.into()));
        if let Some(p) = self.native_port {
            t.insert("native_port".into(), Value::Integer(p.into()));
        }
        t.insert("tls".into(), Value::Boolean(self.tls));
        if let Some(p) = &self.ca_path {
            t.insert("ca_path".into(), s(&p.to_string_lossy()));
        }
        t.insert("user".into(), s(&self.user));
        if let Some(r) = &self.secret_ref {
            t.insert("secret_ref".into(), s(r));
        }
        if let Some(d) = &self.database {
            t.insert("database".into(), s(d));
        }
        t.insert("added_at".into(), s(&self.added_at));
        for (k, v) in &self.extra {
            t.entry(k.clone()).or_insert_with(|| v.clone());
        }
        t
    }
}

/// An IPv6 literal in brackets, for URLs; anything else as is.
pub fn url_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

/// Why `remotes.toml` could not be used. The registry in memory is unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
    /// 1-based, when the TOML parser located it.
    pub line: Option<usize>,
    pub col: Option<usize>,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.line, self.col) {
            (Some(l), Some(c)) => write!(f, "remotes.toml line {l}, column {c}: {}", self.message),
            _ => write!(f, "remotes.toml: {}", self.message),
        }
    }
}

impl std::error::Error for ParseError {}

/// Why a remote was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invalid {
    NameRequired,
    HostRequired,
    /// Another remote in the group has this name.
    Duplicate,
    NotFound,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Invalid::NameRequired => "Enter a name.",
            Invalid::HostRequired => "Enter a host.",
            Invalid::Duplicate => "Another remote in this group has this name.",
            Invalid::NotFound => "This remote is no longer registered.",
        })
    }
}

/// Why a save did nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveError {
    /// The file on disk doesn't parse; it is never overwritten.
    Blocked(ParseError),
    Invalid(Invalid),
    Secret(SecretError),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveError::Blocked(e) => write!(f, "Not saved: fix {e} first."),
            SaveError::Invalid(e) => write!(f, "{e}"),
            SaveError::Secret(e) => write!(f, "The password was not saved: {e}"),
        }
    }
}

/// Every registered remote, plus what the file held that this build doesn't understand.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RemoteRegistry {
    remotes: Vec<RemoteTarget>,
    extra: Table,
    /// The file's bytes as last read or written, to tell a hand edit.
    bytes: Option<Vec<u8>>,
    /// The file doesn't parse: saves are refused.
    error: Option<ParseError>,
    generation: u64,
}

impl RemoteRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses the file's text. Unknown keys are kept.
    pub fn from_toml(text: &str) -> Result<RemoteRegistry, ParseError> {
        let mut doc: Table = text.parse().map_err(|e: toml::de::Error| {
            let (line, col) = e
                .span()
                .map(|s| line_col(text, s.start))
                .map_or((None, None), |(l, c)| (Some(l), Some(c)));
            ParseError {
                message: e.message().to_owned(),
                line,
                col,
            }
        })?;
        doc.remove("version");
        let mut out = RemoteRegistry::default();
        match doc.remove("remote") {
            Some(Value::Array(items)) => {
                for (i, v) in items.into_iter().enumerate() {
                    let Value::Table(t) = v else {
                        return Err(entry_error(i, "is not a table".into()));
                    };
                    let r = RemoteTarget::from_table(t).map_err(|m| entry_error(i, m))?;
                    out.remotes.push(r);
                }
            }
            Some(_) => return Err(entry_error(0, "`remote` must be [[remote]] tables".into())),
            None => {}
        }
        out.extra = doc;
        Ok(out)
    }

    /// The file's text: `version`, unknown keys, then one `[[remote]]` per remote.
    pub fn to_toml(&self) -> String {
        let mut head = Table::new();
        head.insert("version".into(), Value::Integer(VERSION));
        let mut out = toml::to_string(&head).unwrap_or_default();
        let mut rest = self.extra.clone();
        let remotes: Vec<Value> = self
            .remotes
            .iter()
            .map(|r| Value::Table(r.to_table()))
            .collect();
        if !remotes.is_empty() {
            rest.insert("remote".into(), Value::Array(remotes));
        }
        out.push_str(&toml::to_string(&rest).unwrap_or_default());
        out
    }

    /// Reads the file. A missing file is an empty registry. On a parse error the registry keeps
    /// what it had, remembers the error (saves are refused) and returns it. True when anything
    /// changed.
    pub fn load(&mut self, store: &dyn RawStore) -> Result<bool, ParseError> {
        let bytes = store.read(FileKind::Remotes).map_err(|e| ParseError {
            message: format!("could not be read: {e}"),
            line: None,
            col: None,
        });
        let bytes = match bytes {
            Ok(b) => b,
            Err(e) => {
                self.error = Some(e.clone());
                return Err(e);
            }
        };
        let parsed = match &bytes {
            None => Ok(RemoteRegistry::default()),
            Some(b) => match std::str::from_utf8(b) {
                Ok(text) => RemoteRegistry::from_toml(text),
                Err(_) => Err(ParseError {
                    message: "is not UTF-8".into(),
                    line: None,
                    col: None,
                }),
            },
        };
        self.bytes = bytes;
        match parsed {
            Ok(new) => {
                let changed = new.remotes != self.remotes || self.error.is_some();
                self.remotes = new.remotes;
                self.extra = new.extra;
                self.error = None;
                if changed {
                    self.generation += 1;
                }
                Ok(changed)
            }
            Err(e) => {
                let changed = self.error.as_ref() != Some(&e);
                self.error = Some(e.clone());
                if changed {
                    self.generation += 1;
                }
                Err(e)
            }
        }
    }

    /// Re-reads the file only when its bytes differ from what was last read or written (a hand
    /// edit). `Ok(false)` when nothing changed.
    pub fn reload_if_changed(&mut self, store: &dyn RawStore) -> Result<bool, ParseError> {
        let now = store.read(FileKind::Remotes).ok().flatten();
        if now == self.bytes {
            return Ok(false);
        }
        self.load(store)
    }

    /// Queues the file on `store`. Refused while the file on disk doesn't parse.
    pub fn save(&mut self, store: &dyn RawStore) -> Result<(), SaveError> {
        if let Some(e) = &self.error {
            return Err(SaveError::Blocked(e.clone()));
        }
        let bytes = self.to_toml().into_bytes();
        store.write(FileKind::Remotes, bytes.clone());
        self.bytes = Some(bytes);
        Ok(())
    }

    /// The parse error that blocks saving, if any.
    pub fn error(&self) -> Option<&ParseError> {
        self.error.as_ref()
    }

    fn check(&self, r: &RemoteTarget) -> Result<(), Invalid> {
        if r.name.trim().is_empty() {
            return Err(Invalid::NameRequired);
        }
        if r.host.trim().is_empty() {
            return Err(Invalid::HostRequired);
        }
        let dup = self
            .remotes
            .iter()
            .any(|o| o.id != r.id && o.group == r.group && o.name == r.name);
        if dup {
            return Err(Invalid::Duplicate);
        }
        Ok(())
    }

    pub fn add(&mut self, r: RemoteTarget) -> Result<(), Invalid> {
        self.check(&r)?;
        if self.by_id(r.id).is_some() {
            return Err(Invalid::Duplicate);
        }
        self.remotes.push(r);
        self.generation += 1;
        Ok(())
    }

    /// Replaces the remote with `r.id`, keeping its unknown keys.
    pub fn update(&mut self, mut r: RemoteTarget) -> Result<(), Invalid> {
        self.check(&r)?;
        let slot = self
            .remotes
            .iter_mut()
            .find(|o| o.id == r.id)
            .ok_or(Invalid::NotFound)?;
        for (k, v) in &slot.extra {
            r.extra.entry(k.clone()).or_insert_with(|| v.clone());
        }
        if *slot != r {
            *slot = r;
            self.generation += 1;
        }
        Ok(())
    }

    pub fn remove(&mut self, id: Uuid) -> Option<RemoteTarget> {
        let i = self.remotes.iter().position(|r| r.id == id)?;
        self.generation += 1;
        Some(self.remotes.remove(i))
    }

    pub fn by_id(&self, id: Uuid) -> Option<&RemoteTarget> {
        self.remotes.iter().find(|r| r.id == id)
    }

    /// Every group, sorted.
    pub fn groups(&self) -> Vec<String> {
        let mut g: Vec<String> = self.remotes.iter().map(|r| r.group.clone()).collect();
        g.sort();
        g.dedup();
        g
    }

    /// The remotes of `group`, by name.
    pub fn in_group(&self, group: &str) -> Vec<&RemoteTarget> {
        let mut v: Vec<&RemoteTarget> = self.remotes.iter().filter(|r| r.group == group).collect();
        v.sort_by(|a, b| (&a.name, a.id).cmp(&(&b.name, b.id)));
        v
    }

    pub fn iter(&self) -> impl Iterator<Item = &RemoteTarget> {
        self.remotes.iter()
    }

    pub fn len(&self) -> usize {
        self.remotes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.remotes.is_empty()
    }

    /// Increments on every change, including a new parse error.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The top-level keys this build doesn't know.
    pub fn extra(&self) -> &Table {
        &self.extra
    }
}

fn entry_error(i: usize, m: String) -> ParseError {
    ParseError {
        message: format!("remote {}: {m}", i + 1),
        line: None,
        col: None,
    }
}

/// 1-based line and column (in characters) of byte `at` in `text`.
fn line_col(text: &str, at: usize) -> (usize, usize) {
    let head = &text[..at.min(text.len())];
    let line = head.matches('\n').count() + 1;
    let col = head.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line, col)
}

/// What happens to a remote's saved password on save.
#[derive(Debug)]
pub enum PasswordChange {
    /// Edit with a blank field: keep the saved one (or none), as `secret_ref` says.
    Keep,
    Set(Secret),
    /// "No password": delete the saved one.
    Clear,
}

/// Where remote passwords go: any [`SecretStore`], or WB-048's `CachedSecrets` (which also
/// registers them with the redactor). Calls block: run them off the UI thread.
pub trait Passwords {
    fn set_password(&self, id: &TargetId, p: Secret) -> Result<(), SecretError>;
    fn delete_password(&self, id: &TargetId) -> Result<(), SecretError>;
    /// Every keychain entry of a removed target.
    fn forget(&self, id: &TargetId) -> Result<(), SecretError>;
}

impl<T: SecretStore + ?Sized> Passwords for T {
    fn set_password(&self, id: &TargetId, p: Secret) -> Result<(), SecretError> {
        self.set(id, SecretKind::Password, &p)
    }
    fn delete_password(&self, id: &TargetId) -> Result<(), SecretError> {
        self.delete(id, SecretKind::Password)
    }
    fn forget(&self, id: &TargetId) -> Result<(), SecretError> {
        SecretKind::ALL.iter().try_for_each(|k| self.delete(id, *k))
    }
}

impl Passwords for CachedSecrets {
    fn set_password(&self, id: &TargetId, p: Secret) -> Result<(), SecretError> {
        self.set(id, SecretKind::Password, p)
    }
    fn delete_password(&self, id: &TargetId) -> Result<(), SecretError> {
        self.delete(id, SecretKind::Password)
    }
    fn forget(&self, id: &TargetId) -> Result<(), SecretError> {
        self.delete_target(id)
    }
}

/// The keychain half of a save (blocking): stores or deletes `r`'s password and sets
/// `secret_ref` to match. `Keep` leaves both as they are.
pub fn apply_password<P: Passwords + ?Sized>(
    secrets: &P,
    r: &mut RemoteTarget,
    change: PasswordChange,
) -> Result<(), SecretError> {
    let id = r.target_id();
    match change {
        PasswordChange::Set(p) => {
            secrets.set_password(&id, p)?;
            r.secret_ref = Some(r.password_account());
        }
        PasswordChange::Clear => {
            secrets.delete_password(&id)?;
            r.secret_ref = None;
        }
        PasswordChange::Keep => {}
    }
    Ok(())
}

impl RemoteRegistry {
    /// Whether `r` could be saved: the file parses and `r` is valid and unique in its group.
    pub fn validate(&self, r: &RemoteTarget) -> Result<(), SaveError> {
        if let Some(e) = &self.error {
            return Err(SaveError::Blocked(e.clone()));
        }
        self.check(r).map_err(SaveError::Invalid)
    }

    /// The file half of a save: adds `r` when new, else updates it, and queues the file.
    pub fn commit(&mut self, r: RemoteTarget, store: &dyn RawStore) -> Result<(), SaveError> {
        self.validate(&r)?;
        let result = if self.by_id(r.id).is_some() {
            self.update(r)
        } else {
            self.add(r)
        };
        result.map_err(SaveError::Invalid)?;
        self.save(store)
    }

    /// The file half of a delete: removes `id` and queues the file.
    pub fn delete(&mut self, id: Uuid, store: &dyn RawStore) -> Result<RemoteTarget, SaveError> {
        if let Some(e) = &self.error {
            return Err(SaveError::Blocked(e.clone()));
        }
        let r = self
            .remove(id)
            .ok_or(SaveError::Invalid(Invalid::NotFound))?;
        self.save(store)?;
        Ok(r)
    }
}

/// Saves `r` with its password: the password goes only to `secrets` (account
/// [`RemoteTarget::password_account`]), `secret_ref` names that account, and the file is queued on
/// `store`. Nothing changes when the file is blocked, `r` is invalid or the keychain refuses.
pub fn save_remote<P: Passwords + ?Sized>(
    reg: &mut RemoteRegistry,
    store: &dyn RawStore,
    secrets: &P,
    mut r: RemoteTarget,
    password: PasswordChange,
) -> Result<(), SaveError> {
    reg.validate(&r)?;
    apply_password(secrets, &mut r, password).map_err(SaveError::Secret)?;
    reg.commit(r, store)
}

/// Deletes the remote `id`: its file entry (the file is queued), its keychain entries and its env
/// tag (the caller saves `tags`). The server is not touched. Refused while the file is blocked.
pub fn delete_remote<P: Passwords + ?Sized>(
    reg: &mut RemoteRegistry,
    store: &dyn RawStore,
    secrets: &P,
    tags: &mut EnvTags,
    id: Uuid,
) -> Result<RemoteTarget, SaveError> {
    let r = reg.delete(id, store)?;
    secrets.forget(&r.target_id()).map_err(SaveError::Secret)?;
    tags.clear(&r.target_id());
    Ok(r)
}

/// What a pasted or typed host field holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedEndpoint {
    /// Without brackets for IPv6 (`::1`).
    pub host: String,
    /// From a scheme: `https` is `Some(true)`, `http` `Some(false)`.
    pub tls: Option<bool>,
    pub port: Option<u16>,
}

/// Splits `h`, `h:8123`, `https://h`, `https://h:8443/` or `http://[::1]:8123` into host, TLS
/// and port. A bare IPv6 literal (`::1`) is all host.
pub fn parse_endpoint(input: &str) -> ParsedEndpoint {
    let mut rest = input.trim();
    let mut tls = None;
    if let Some((scheme, after)) = rest.split_once("://") {
        tls = match scheme.to_ascii_lowercase().as_str() {
            "https" => Some(true),
            "http" => Some(false),
            _ => None,
        };
        rest = after;
    }
    let rest = rest.split(['/', '?', '#']).next().unwrap_or("");
    // `user@` in a pasted URL is not the host.
    let rest = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
    let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
        match inner.split_once(']') {
            Some((h, tail)) => (h.to_owned(), tail.strip_prefix(':').and_then(port_of)),
            None => (inner.to_owned(), None),
        }
    } else if rest.matches(':').count() == 1 {
        let (h, p) = rest.split_once(':').unwrap_or((rest, ""));
        match port_of(p) {
            Some(p) => (h.to_owned(), Some(p)),
            None => (h.to_owned(), None),
        }
    } else {
        (rest.to_owned(), None)
    };
    ParsedEndpoint { host, tls, port }
}

fn port_of(s: &str) -> Option<u16> {
    s.parse::<u16>().ok().filter(|p| *p > 0)
}

mod health;

pub use health::*;

#[cfg(test)]
#[path = "remotes_tests.rs"]
mod tests;
