//! Environment tags (WB-022): `dev`, `test`, `staging`, `prod` or a custom label per target,
//! kept in `env-tags.toml`, and the suggestions the app offers (never applies) from a target's
//! name or Cloud resource tags.
//!
//! ```toml
//! version = 1
//!
//! [tags]
//! "local-clickhouse:%2Ffixture%2Facme:default" = "dev"
//! "remote:8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a10" = "custom:perf"
//!
//! [dismissed]
//! "cloud-service:org:svc" = ["prod"]
//! ```
//!
//! Keys are [`TargetId::key`]. Unknown top-level keys, unknown tag values and keys that are not a
//! `TargetId` are kept and written back; an unknown value reads as untagged. File I/O here is a
//! small local helper (atomic write: temp file, fsync, rename) until WB-007's store takes over.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::model::{EnvTag, Location, Target};
use crate::target_id::TargetId;

/// The file's schema version.
pub const VERSION: i64 = 1;
/// The file name under the workbench root.
pub const FILE: &str = "env-tags.toml";
/// The longest custom label.
pub const CUSTOM_MAX: usize = 24;

impl EnvTag {
    /// The four built-in tags, least to most protected.
    pub const BUILT_IN: [EnvTag; 4] = [EnvTag::Dev, EnvTag::Test, EnvTag::Staging, EnvTag::Prod];

    /// A custom label: 1–24 chars of `[a-z0-9-]` once trimmed and lowercased. A label that names a
    /// built-in tag is that tag.
    pub fn custom(label: &str) -> Result<EnvTag, BadLabel> {
        let l = label.trim().to_lowercase();
        if l.is_empty() || l.chars().count() > CUSTOM_MAX {
            return Err(BadLabel::Length);
        }
        if !l
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(BadLabel::Chars);
        }
        Ok(match l.as_str() {
            "dev" => EnvTag::Dev,
            "test" => EnvTag::Test,
            "staging" => EnvTag::Staging,
            "prod" => EnvTag::Prod,
            _ => EnvTag::Custom(l),
        })
    }

    /// What the badge says: `dev`, `prod`, or the custom label.
    pub fn label(&self) -> &str {
        match self {
            EnvTag::Dev => "dev",
            EnvTag::Test => "test",
            EnvTag::Staging => "staging",
            EnvTag::Prod => "prod",
            EnvTag::Custom(l) => l,
        }
    }

    /// The stored form: `dev`, `test`, `staging`, `prod`, `custom:<label>`.
    pub fn as_value(&self) -> String {
        match self {
            EnvTag::Custom(l) => format!("custom:{l}"),
            t => t.label().to_owned(),
        }
    }

    /// Parses [`as_value`](Self::as_value); `None` for anything else.
    pub fn parse_value(s: &str) -> Option<EnvTag> {
        match s {
            "dev" => Some(EnvTag::Dev),
            "test" => Some(EnvTag::Test),
            "staging" => Some(EnvTag::Staging),
            "prod" => Some(EnvTag::Prod),
            _ => match EnvTag::custom(s.strip_prefix("custom:")?) {
                Ok(EnvTag::Custom(l)) => Some(EnvTag::Custom(l)),
                _ => None,
            },
        }
    }

    pub fn is_prod(&self) -> bool {
        *self == EnvTag::Prod
    }
}

/// Why a custom label was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadLabel {
    Length,
    Chars,
}

impl fmt::Display for BadLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BadLabel::Length => "use 1 to 24 characters",
            BadLabel::Chars => "use lowercase letters, digits and -",
        })
    }
}

/// A tag value from the file: one the app knows, or one it keeps but does not understand.
#[derive(Clone, Debug, PartialEq)]
enum Stored {
    Known(EnvTag),
    Unknown(Value),
}

/// Why `env-tags.toml` could not be read. The caller keeps the file untouched.
#[derive(Debug)]
pub enum LoadError {
    Io(std::io::Error),
    Parse(toml::de::Error),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Io(e) => write!(f, "{FILE} could not be read: {e}"),
            LoadError::Parse(e) => write!(f, "{FILE} is not valid TOML: {}", e.message()),
        }
    }
}

impl std::error::Error for LoadError {}

/// Every tag and dismissal, plus what the file held that the app doesn't understand.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EnvTags {
    tags: BTreeMap<String, Stored>,
    /// `[dismissed]`, raw: arrays of tag values per key.
    dismissed: Table,
    /// Unknown top-level keys (and a non-table `tags`/`dismissed`), written back as read.
    extra: Table,
    /// Increments on every change (views and the inventory re-apply on it).
    generation: u64,
}

impl EnvTags {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses the file's text. Unknown keys and values are kept.
    pub fn from_toml(text: &str) -> Result<EnvTags, toml::de::Error> {
        let mut doc: Table = text.parse()?;
        doc.remove("version");
        let mut out = EnvTags::default();
        if let Some(Value::Table(tags)) = doc.remove("tags") {
            for (k, v) in tags {
                let stored = match v.as_str().and_then(EnvTag::parse_value) {
                    Some(t) => Stored::Known(t),
                    None => Stored::Unknown(v),
                };
                out.tags.insert(k, stored);
            }
        } else if let Some(v) = doc.get("tags").cloned() {
            out.extra.insert("tags".into(), v);
        }
        match doc.remove("dismissed") {
            Some(Value::Table(d)) => out.dismissed = d,
            Some(v) => {
                out.extra.insert("dismissed".into(), v);
            }
            None => {}
        }
        for (k, v) in doc {
            out.extra.entry(k).or_insert(v);
        }
        Ok(out)
    }

    /// The file's text: `version`, unknown keys, `[tags]`, `[dismissed]`.
    pub fn to_toml(&self) -> String {
        let mut head = Table::new();
        head.insert("version".into(), Value::Integer(VERSION));
        let mut out = toml::to_string(&head).unwrap_or_default();
        if !self.extra.is_empty() {
            out.push_str(&toml::to_string(&self.extra).unwrap_or_default());
        }
        let tags: Table = self
            .tags
            .iter()
            .map(|(k, v)| {
                let v = match v {
                    Stored::Known(t) => Value::String(t.as_value()),
                    Stored::Unknown(v) => v.clone(),
                };
                (k.clone(), v)
            })
            .collect();
        out.push_str("\n[tags]\n");
        out.push_str(&toml::to_string(&tags).unwrap_or_default());
        out.push_str("\n[dismissed]\n");
        out.push_str(&toml::to_string(&self.dismissed).unwrap_or_default());
        out
    }

    /// Reads `path`; a missing file is an empty set.
    pub fn load(path: &Path) -> Result<EnvTags, LoadError> {
        match std::fs::read_to_string(path) {
            Ok(text) => EnvTags::from_toml(&text).map_err(LoadError::Parse),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(EnvTags::default()),
            Err(e) => Err(LoadError::Io(e)),
        }
    }

    /// Writes `path` atomically: a temp file in the same directory, fsync, rename. Creates the
    /// directory (0700) and the file (0600) on unix.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        write_atomic(path, self.to_toml().as_bytes())
    }

    /// The tag on `id`; `None` when untagged or when its stored value is unrecognised.
    pub fn get(&self, id: &TargetId) -> Option<&EnvTag> {
        match self.tags.get(&id.key())? {
            Stored::Known(t) => Some(t),
            Stored::Unknown(_) => None,
        }
    }

    /// A stored value the app doesn't understand ("unrecognised tag <value>").
    pub fn unrecognised(&self, id: &TargetId) -> Option<String> {
        match self.tags.get(&id.key())? {
            Stored::Unknown(Value::String(s)) => Some(s.clone()),
            Stored::Unknown(v) => Some(v.to_string()),
            Stored::Known(_) => None,
        }
    }

    pub fn set(&mut self, id: &TargetId, tag: EnvTag) {
        let new = Stored::Known(tag);
        if self.tags.get(&id.key()) != Some(&new) {
            self.tags.insert(id.key(), new);
            self.generation += 1;
        }
    }

    /// Untags `id` (also dropping an unrecognised value).
    pub fn clear(&mut self, id: &TargetId) {
        if self.tags.remove(&id.key()).is_some() {
            self.generation += 1;
        }
    }

    /// Records that the suggestion `tag` for `id` was dismissed, so it doesn't return.
    pub fn dismiss(&mut self, id: &TargetId, tag: &EnvTag) {
        if self.is_dismissed(id, tag) {
            return;
        }
        let v = Value::String(tag.as_value());
        match self.dismissed.get_mut(&id.key()) {
            Some(Value::Array(a)) => a.push(v),
            _ => {
                self.dismissed.insert(id.key(), Value::Array(vec![v]));
            }
        }
        self.generation += 1;
    }

    pub fn is_dismissed(&self, id: &TargetId, tag: &EnvTag) -> bool {
        let want = tag.as_value();
        match self.dismissed.get(&id.key()) {
            Some(Value::Array(a)) => a.iter().any(|v| v.as_str() == Some(want.as_str())),
            _ => false,
        }
    }

    /// Every recognised tag whose key parses as a `TargetId`.
    pub fn resolved(&self) -> BTreeMap<TargetId, EnvTag> {
        self.tags
            .iter()
            .filter_map(|(k, v)| match v {
                Stored::Known(t) => Some((TargetId::from_key(k)?, t.clone())),
                Stored::Unknown(_) => None,
            })
            .collect()
    }

    /// The suggestion to show for `t`: [`suggest`], unless `t` is tagged already or that value
    /// was dismissed for it.
    pub fn suggestion(&self, t: &Target) -> Option<Suggestion> {
        if self.tags.contains_key(&t.id.key()) {
            return None;
        }
        suggest(t).filter(|s| !self.is_dismissed(&t.id, &s.tag))
    }

    /// Increments on every change.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// How many tags are stored (recognised or not).
    pub fn len(&self) -> usize {
        self.tags.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }
}

/// The workbench root: `$WB_HOME`, else `~/.clickhouse/workbench/` (WB-007's rule).
pub fn root_from_env() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("WB_HOME").filter(|h| !h.is_empty()) {
        return Some(PathBuf::from(h));
    }
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".clickhouse").join("workbench"))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    create_dir(dir)?;
    let name = path
        .file_name()
        .map_or_else(|| FILE.to_owned(), |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    {
        let mut f = open_private(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

#[cfg(unix)]
fn create_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(unix)]
fn open_private(p: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(p)
}

#[cfg(not(unix))]
fn open_private(p: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::create(p)
}

/// A tag the app offers for a target and why. Applied only by a click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub tag: EnvTag,
    pub reason: String,
}

/// Cloud resource tag keys that name an environment (case-insensitive).
const CLOUD_KEYS: [&str; 3] = ["env", "environment", "stage"];

/// Whole-token words per tag, most protected first.
const WORDS: [(EnvTag, &[&str]); 4] = [
    (EnvTag::Prod, &["prod", "production", "prd", "live"]),
    (
        EnvTag::Staging,
        &["staging", "stage", "stg", "preprod", "uat"],
    ),
    (EnvTag::Test, &["test", "testing", "qa", "ci"]),
    (
        EnvTag::Dev,
        &["dev", "develop", "development", "local", "sandbox"],
    ),
];

/// The tag a single word names, if any.
fn word_tag(token: &str) -> Option<EnvTag> {
    WORDS
        .iter()
        .find(|(_, words)| words.contains(&token))
        .map(|(t, _)| t.clone())
}

/// Lowercased runs of alphanumerics: `PROD_eu` → `prod`, `eu`.
fn tokens(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
}

/// What tag `t` looks like, from (in order) a Cloud resource tag `env`/`environment`/`stage`,
/// whole tokens of its name (and a remote's group and host's first label), or being local.
/// Pure: dismissals and existing tags are [`EnvTags::suggestion`]'s.
pub fn suggest(t: &Target) -> Option<Suggestion> {
    for (k, v) in &t.facts.cloud_tags {
        if !CLOUD_KEYS.iter().any(|c| k.eq_ignore_ascii_case(c)) {
            continue;
        }
        let value = v.trim().to_lowercase();
        if let Some(tag) = word_tag(&value).or_else(|| tokens(&value).find_map(|w| word_tag(&w))) {
            return Some(Suggestion {
                tag,
                reason: format!("Cloud tag {k}={v}"),
            });
        }
    }
    let mut sources: Vec<(&str, String)> = vec![("name", t.display_name.clone())];
    if let Location::Remote { group } = &t.location {
        sources.push(("group", group.clone()));
        if let Some(e) = t.endpoints.first() {
            let label = e.host.split('.').next().unwrap_or("").to_owned();
            sources.push(("host", label));
        }
    }
    let mut best: Option<(usize, Suggestion)> = None;
    for (what, s) in &sources {
        for w in tokens(s) {
            let Some(rank) = WORDS
                .iter()
                .position(|(_, words)| words.contains(&w.as_str()))
            else {
                continue;
            };
            if best.as_ref().is_none_or(|(r, _)| rank < *r) {
                let reason = format!("{what} has “{w}”");
                best = Some((
                    rank,
                    Suggestion {
                        tag: WORDS[rank].0.clone(),
                        reason,
                    },
                ));
            }
        }
    }
    if let Some((_, s)) = best {
        return Some(s);
    }
    match t.location {
        Location::Local { .. } => Some(Suggestion {
            tag: EnvTag::Dev,
            reason: "local server".into(),
        }),
        _ => None,
    }
}

#[cfg(test)]
#[path = "env_tags_tests.rs"]
mod tests;
