//! The Start dialog (`local.start-with-options`, and `local.start` when no stopped server is
//! selected) and one-click Start.
//!
//! Fields map one-to-one onto `local clickhouse start --help`: Name (`[NAME]`), Version (`-v,
//! --version`), HTTP and TCP port, Config (`--config <NAME>`) and, under Advanced, extra server
//! args (`-- <ARG>...`). `--foreground` and `--no-wait` are never passed: the app never owns the
//! server process and wants readiness. [`start_args`] is the pure argv builder; [`plan`] turns
//! it into a WB-010 job, with an "Install <v>" step first only for an exact or minor version not
//! in `local list` (CHG-06: chctl reports no install progress, so the step is an indeterminate
//! spinner). A background start already waits for HTTP and TCP, so there is no poll step.
//!
//! The dialog stays open while its job runs: a field error lands back on its field (WB-013's
//! table, [`super::errors`]), success closes it.

use std::path::{Path, PathBuf};

use rune::TextEdit;
use rune_kit::ComboboxState;
use serde::{Deserialize, Serialize};
use wb_chctl::models::local_versions::InstalledVersions;
use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::projects::abbreviate_home;
use wb_core::{JobId, JobSpec, TargetId};

use super::errors::{FieldError, FieldKey, Set};
use super::{Op, Tracked};
use crate::features::versions::{self, reads::Read};
use crate::state::AppState;

/// The dialog's key (rune-kit keys the panel `local_lifecycle/start-dialog`).
pub const KEY: &str = "local_lifecycle/start";
/// A step that may download a build (any channel, or a version not installed).
pub const DOWNLOAD_TIMEOUT_SECS: u64 = 900;
/// A start of an installed build.
pub const START_TIMEOUT_SECS: u64 = 90;
/// The Config select's "no config" option.
pub const NO_CONFIG: &str = "None";
/// The release channels `--version` takes.
pub const CHANNELS: [&str; 3] = ["latest", "stable", "lts"];

/// What the dialog holds, as text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartForm {
    pub name: String,
    /// `None`: no `--version` (chctl's default version, or `latest` when none is set).
    pub version: Option<String>,
    pub http_port: String,
    pub tcp_port: String,
    pub config: Option<String>,
    /// Extra server args, split with shell-word rules.
    pub args: String,
}

impl StartForm {
    /// Which port fields were set (or `0`), for the `port_in_use` and `unsupported_argument`
    /// placements.
    pub fn set(&self) -> Set {
        let (h, t) = (self.http_port.trim(), self.tcp_port.trim());
        Set {
            http_port: !h.is_empty(),
            tcp_port: !t.is_empty(),
            http_zero: h == "0",
            tcp_zero: t == "0",
        }
    }
}

/// The options the app last started a target with (`workspace.json` `local_lifecycle.last_start`),
/// reused by one-click Start because chctl drops a previous `--config` when a later start omits it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastStart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tcp_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

impl LastStart {
    /// The form these options fill for `name`.
    pub fn form(&self, name: &str) -> StartForm {
        StartForm {
            name: name.to_owned(),
            version: self.version.clone(),
            http_port: self.http_port.map(|p| p.to_string()).unwrap_or_default(),
            tcp_port: self.tcp_port.map(|p| p.to_string()).unwrap_or_default(),
            config: self.config.clone(),
            args: self
                .args
                .iter()
                .map(|a| wb_chctl::invocation::shell_quote(a))
                .collect::<Vec<_>>()
                .join(" "),
        }
    }
}

/// Splits `s` with shell-word rules: whitespace separates, `'…'` is literal, `"…"` honours `\"`
/// and `\\`, and a backslash outside quotes escapes the next character.
pub fn split_args(s: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut word = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if word {
                    out.push(std::mem::take(&mut cur));
                    word = false;
                }
            }
            '\'' => {
                word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => cur.push(c),
                        None => return Err("A ' quote is not closed".to_owned()),
                    }
                }
            }
            '"' => {
                word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\' | '$' | '`')) => cur.push(c),
                            Some(c) => {
                                cur.push('\\');
                                cur.push(c);
                            }
                            None => return Err("A \" quote is not closed".to_owned()),
                        },
                        Some(c) => cur.push(c),
                        None => return Err("A \" quote is not closed".to_owned()),
                    }
                }
            }
            '\\' => {
                word = true;
                match chars.next() {
                    Some(c) => cur.push(c),
                    None => return Err("A trailing \\ escapes nothing".to_owned()),
                }
            }
            c => {
                word = true;
                cur.push(c);
            }
        }
    }
    if word {
        out.push(cur);
    }
    Ok(out)
}

/// Why `name` can't be a server name, if it can't: no `/`, `\` or `..`.
pub fn name_error(name: &str) -> Option<&'static str> {
    if name.contains('/') || name.contains('\\') {
        Some("A server name can't contain / or \\")
    } else if name.contains("..") {
        Some("A server name can't contain ..")
    } else {
        None
    }
}

fn port(field: FieldKey, text: &str) -> Result<Option<u16>, FieldError> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    match t.parse::<u32>() {
        Ok(0) => Err(FieldError::new(
            field,
            "Port 0 isn't allowed; leave it blank for an automatic port",
        )),
        Ok(p) => u16::try_from(p)
            .map(Some)
            .map_err(|_| FieldError::new(field, "A port is 1–65535")),
        Err(_) => Err(FieldError::new(field, "A port is a number, 1–65535")),
    }
}

/// The extra args chctl rejects after `--` (`--config <NAME>` replaces them).
fn config_arg(a: &str) -> bool {
    a == "--config"
        || a == "--config-file"
        || a.starts_with("--config=")
        || a.starts_with("--config-file=")
        || a.starts_with("-C")
}

/// The exact argv the form runs (after the binary name), or every field's error.
///
/// `local clickhouse start [NAME] [--version V] [--http-port P] [--tcp-port P] [--config N]
/// --json [-- ARGS]`. Blank fields add nothing.
pub fn start_args(form: &StartForm) -> Result<Vec<String>, Vec<FieldError>> {
    let mut errors = Vec::new();
    let mut argv: Vec<String> = ["local", "clickhouse", "start"].map(String::from).into();
    let name = form.name.trim();
    if let Some(why) = name_error(name) {
        errors.push(FieldError::new(FieldKey::Name, why));
    } else if !name.is_empty() {
        argv.push(name.to_owned());
    }
    if let Some(v) = form
        .version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        argv.extend(["--version".to_owned(), v.to_owned()]);
    }
    for (field, text, flag) in [
        (FieldKey::HttpPort, &form.http_port, "--http-port"),
        (FieldKey::TcpPort, &form.tcp_port, "--tcp-port"),
    ] {
        match port(field, text) {
            Ok(Some(p)) => argv.extend([flag.to_owned(), p.to_string()]),
            Ok(None) => {}
            Err(e) => errors.push(e),
        }
    }
    if let Some(c) = form
        .config
        .as_deref()
        .filter(|c| !c.is_empty() && *c != NO_CONFIG)
    {
        argv.extend(["--config".to_owned(), c.to_owned()]);
    }
    argv.push("--json".to_owned());
    match split_args(&form.args) {
        Ok(extra) => {
            if let Some(bad) = extra.iter().find(|a| config_arg(a)) {
                errors.push(FieldError::new(
                    FieldKey::Args,
                    format!("{bad} isn't allowed here; choose a Config instead"),
                ));
            } else if !extra.is_empty() {
                argv.push("--".to_owned());
                argv.extend(extra);
            }
        }
        Err(e) => errors.push(FieldError::new(FieldKey::Args, e)),
    }
    if errors.is_empty() {
        Ok(argv)
    } else {
        Err(errors)
    }
}

/// What `--version` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionKind {
    /// No flag: chctl's default version.
    Default,
    /// `latest`, `stable`, `lts`: always resolves (and may download) a build.
    Channel,
    /// An exact build or a minor (`26.9.1.1312`, `25.12`).
    Numbered,
    /// Anything else typed: chctl decides.
    Other,
}

pub fn version_kind(v: Option<&str>) -> VersionKind {
    match v.map(str::trim).filter(|v| !v.is_empty()) {
        None => VersionKind::Default,
        Some(v) if CHANNELS.contains(&v) => VersionKind::Channel,
        Some(v) if v.split('.').count() >= 2 && v.split('.').all(|p| p.parse::<u32>().is_ok()) => {
            VersionKind::Numbered
        }
        Some(_) => VersionKind::Other,
    }
}

/// What the app knows about installed versions when it plans (WB-014's reads).
#[derive(Clone, Copy, Debug, Default)]
pub struct Known<'a> {
    /// `local list --json`, once read.
    pub installed: Option<&'a InstalledVersions>,
    /// Whether `local which` named a default (`None`: not read yet).
    pub has_default: Option<bool>,
}

impl Known<'_> {
    pub fn from(s: &AppState) -> Known<'_> {
        let w = &s.versions.which;
        let has_default = match (&w.data, &w.error) {
            (Some(_), _) => Some(true),
            (None, Some(e)) if versions::no_default(e) => Some(false),
            _ => None,
        };
        Known {
            installed: s.versions.installed.data.as_ref(),
            has_default,
        }
    }
}

/// `Start dev in ~/acme`, or `Start a server in ~/acme` for a blank name.
pub fn title(name: &str, project: &Path) -> String {
    let at = abbreviate_home(project);
    if name.is_empty() {
        format!("Start a server in {at}")
    } else {
        format!("Start {name} in {at}")
    }
}

/// `local install <v> --json`.
pub fn install_args(v: &str) -> Vec<String> {
    ["local", "install", v, "--json"].map(String::from).into()
}

/// The job for `argv` (from [`start_args`] on `form`) in `project`: an "Install <v>" step when
/// `form`'s version is exact or minor and not in `local list`, then "Start".
pub fn plan(form: &StartForm, argv: Vec<String>, project: &Path, known: Known<'_>) -> JobSpec {
    let name = form.name.trim();
    let v = form.version.as_deref().map(str::trim).unwrap_or_default();
    let kind = version_kind(form.version.as_deref());
    let installed = known.installed.map(|l| l.has(v));
    let mut steps = Vec::new();
    if kind == VersionKind::Numbered && installed == Some(false) {
        let mut inv = InvocationSpec::mutating(install_args(v)).cwd(Some(project.to_owned()));
        inv.timeout_secs = Some(DOWNLOAD_TIMEOUT_SECS);
        steps.push(StepSpec::Run {
            label: format!("Install {v}"),
            inv,
        });
    }
    let may_download = match kind {
        VersionKind::Default => known.has_default != Some(true),
        VersionKind::Channel | VersionKind::Other => true,
        // With the install step first, the start itself runs an installed build.
        VersionKind::Numbered => installed.is_none(),
    };
    let mut inv = InvocationSpec::mutating(argv).cwd(Some(project.to_owned()));
    inv.timeout_secs = Some(if may_download {
        DOWNLOAD_TIMEOUT_SECS
    } else {
        START_TIMEOUT_SECS
    });
    steps.push(StepSpec::Run {
        label: "Start".to_owned(),
        inv,
    });
    JobSpec {
        title: title(name, project),
        target: (!name.is_empty()).then(|| {
            TargetId::LocalClickHouse {
                project: project.to_owned(),
                name: name.to_owned(),
            }
            .key()
        }),
        steps,
    }
}

/// One-click Start's argv: `local clickhouse start <name> --json` with the options the app last
/// started it with (its `--config` above all).
pub fn one_click_args(name: &str, last: Option<&LastStart>) -> Vec<String> {
    let form = last.map_or_else(
        || StartForm {
            name: name.to_owned(),
            ..StartForm::default()
        },
        |l| l.form(name),
    );
    start_args(&form).unwrap_or_else(|_| {
        ["local", "clickhouse", "start", name, "--json"]
            .map(String::from)
            .into()
    })
}

/// The options `form` (already valid) passes, to remember after a successful start.
pub fn last_of(form: &StartForm) -> LastStart {
    let p = |t: &str| t.trim().parse::<u16>().ok().filter(|p| *p > 0);
    LastStart {
        version: form
            .version
            .clone()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty()),
        http_port: p(&form.http_port),
        tcp_port: p(&form.tcp_port),
        config: form.config.clone().filter(|c| c != NO_CONFIG),
        args: split_args(&form.args).unwrap_or_default(),
    }
}

/// The dialog's state (`State::start`).
#[derive(Clone, Debug)]
pub struct Dialog {
    pub project: PathBuf,
    pub name: TextEdit,
    pub version: Option<String>,
    pub version_combo: ComboboxState,
    pub http: TextEdit,
    pub tcp: TextEdit,
    pub config: Option<String>,
    pub config_open: bool,
    pub advanced: bool,
    pub args: TextEdit,
    /// chctl's errors, each with the field's text when it landed: shown while it is unchanged.
    pub server: Vec<(FieldError, String)>,
    /// `port_in_use`: offer "Use automatic port".
    pub auto_port: bool,
    /// The envelope's `command` under a Version error.
    pub version_command: Option<String>,
    /// The remote list was asked for (when the version combobox first opened).
    pub remote_asked: bool,
    /// The running job.
    pub job: Option<JobId>,
}

impl Dialog {
    pub fn new(project: PathBuf) -> Self {
        Self {
            project,
            name: TextEdit::new(""),
            version: None,
            version_combo: ComboboxState::default(),
            http: TextEdit::new(""),
            tcp: TextEdit::new(""),
            config: None,
            config_open: false,
            advanced: false,
            args: TextEdit::new(""),
            server: Vec::new(),
            auto_port: false,
            version_command: None,
            remote_asked: false,
            job: None,
        }
    }

    pub fn form(&self) -> StartForm {
        StartForm {
            name: self.name.text.clone(),
            version: self.version.clone(),
            http_port: self.http.text.clone(),
            tcp_port: self.tcp.text.clone(),
            config: self.config.clone(),
            args: self.args.text.clone(),
        }
    }

    /// A field's current text (what a server error is compared with).
    pub fn value(&self, f: FieldKey) -> String {
        match f {
            FieldKey::Name => self.name.text.clone(),
            FieldKey::Version => self.version.clone().unwrap_or_default(),
            FieldKey::HttpPort => self.http.text.clone(),
            FieldKey::TcpPort => self.tcp.text.clone(),
            FieldKey::Config => self.config.clone().unwrap_or_default(),
            FieldKey::Args => self.args.text.clone(),
        }
    }

    /// Puts chctl's `message` on `fields`.
    pub fn land(&mut self, fields: &[FieldKey], message: &str) {
        for f in fields {
            let v = self.value(*f);
            self.server
                .push((FieldError::new(*f, message.to_owned()), v));
        }
    }

    /// The message a field shows: its own validation first, then chctl's while unchanged.
    pub fn error_for(&self, f: FieldKey, inline: &[FieldError]) -> Option<String> {
        if let Some(e) = inline.iter().find(|e| e.field == f) {
            return Some(e.message.clone());
        }
        self.server
            .iter()
            .find(|(e, v)| e.field == f && *v == self.value(f))
            .map(|(e, _)| e.message.clone())
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// A chctl field error still stands (its field unchanged since it landed): starting again
    /// would fail the same way, so Start waits for a change (FU-12 15).
    pub fn blocked(&self) -> bool {
        self.server.iter().any(|(e, v)| *v == self.value(e.field))
    }
}

/// Opens the dialog for `project` (`name` prefilled) and asks for what it lists: the default
/// version and installed builds (WB-014's reads) and the configs.
pub fn open(s: &mut AppState, project: PathBuf, name: Option<&str>) {
    let mut d = Dialog::new(project.clone());
    if let Some(n) = name {
        d.name = TextEdit::new(n);
        let key = TargetId::LocalClickHouse {
            project,
            name: n.to_owned(),
        }
        .key();
        if let Some(last) = s.local_lifecycle.last_start.get(&key) {
            let f = last.form(n);
            d.version = f.version;
            d.http = TextEdit::new(&f.http_port);
            d.tcp = TextEdit::new(&f.tcp_port);
            d.config = f.config;
            d.advanced = !f.args.is_empty();
            d.args = TextEdit::new(&f.args);
        }
    }
    s.local_lifecycle.start = Some(d);
    s.versions.want_local();
    super::read_configs(s);
}

pub fn close(s: &mut AppState) {
    // A running start goes on; its toast reports it.
    s.local_lifecycle.start = None;
}

/// Starts the dialog's form, unless a field is invalid or a start already runs.
pub fn submit(s: &mut AppState) {
    let Some(d) = s.local_lifecycle.start.as_ref() else {
        return;
    };
    if d.busy() || d.blocked() {
        return;
    }
    let form = d.form();
    let Ok(argv) = start_args(&form) else {
        return;
    };
    let project = d.project.clone();
    let spec = plan(&form, argv.clone(), &project, Known::from(s));
    let name = form.name.trim().to_owned();
    let tracked = Tracked {
        op: Op::Start { dialog: true },
        project: project.clone(),
        cwd: Some(project),
        name: (!name.is_empty()).then_some(name),
        args: argv,
        set: form.set(),
        last: Some(last_of(&form)),
    };
    let id = super::run(s, spec, tracked);
    if let Some(d) = s.local_lifecycle.start.as_mut() {
        d.server.clear();
        d.auto_port = false;
        d.version_command = None;
        d.job = Some(id);
    }
}

/// One-click Start of the stopped server `id`, with the options the app last used for it.
pub fn one_click(s: &mut AppState, id: &TargetId) -> Option<JobId> {
    let TargetId::LocalClickHouse { project, name } = id else {
        return None;
    };
    let last = s.local_lifecycle.last_start.get(&id.key()).cloned();
    let argv = one_click_args(name, last.as_ref());
    let form = last.as_ref().map_or_else(
        || StartForm {
            name: name.clone(),
            ..StartForm::default()
        },
        |l| l.form(name),
    );
    let mut spec = plan(&form, argv.clone(), project, Known::from(s));
    spec.title = format!("Start {name}");
    let tracked = Tracked {
        op: Op::Start { dialog: false },
        project: project.clone(),
        cwd: Some(project.clone()),
        name: Some(name.clone()),
        args: argv,
        set: form.set(),
        last: Some(last.unwrap_or_default()),
    };
    Some(super::run(s, spec, tracked))
}

/// Asks for the downloadable minors the first time the version combobox opens.
pub fn poll_remote(s: &mut AppState) -> bool {
    let Some(d) = s.local_lifecycle.start.as_mut() else {
        return false;
    };
    if !d.version_combo.is_open() || d.remote_asked {
        return false;
    }
    d.remote_asked = true;
    let a = &s.versions.available;
    if a.data.is_none() && !a.loading {
        s.versions.want(Read::Remote);
    }
    true
}

#[cfg(test)]
#[path = "start_tests.rs"]
mod tests;
