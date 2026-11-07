//! The Start dialog (`local_pg.start`): its form, the pure argv builder [`start_args`] and the job.
//!
//! Fields map one-to-one onto `local postgres start --help`: Name (`[NAME]`), Version (`-v,
//! --version`: 18 or 17, or an image tag such as `17-alpine`), Port (`--port`), User
//! (`--user`), Database (`--database`), extra env rows (`-e KEY=VALUE`, repeatable) and Wait
//! timeout (`--wait-timeout`). There is no password field and `--password` is never produced:
//! chctl generates one and prints it once, which [`super::password`] shows.
//!
//! `--version` is always passed, so a name with two majors never hits chctl's "pass --version".
//! When the chosen (name, major) is already in the list, chctl resumes it with its stored
//! settings and ignores port, user, database and env: the dialog says so, disables them and
//! leaves them out of the argv. A blank Name is `default`, unless a `default` instance of either
//! major is running: then chctl generates a fresh random name, so nothing is resumed. The job "Start Postgres <name>" gets the wait timeout plus 10 min
//! (an image pull may run first; CHG-06: no pull progress).

use std::path::{Path, PathBuf};

use rune::TextEdit;
use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::map::pg_key;
use wb_core::{JobId, JobSpec, Status, TargetId};

use super::{Op, Tracked};
use crate::state::AppState;

/// The dialog's key (rune-kit keys the panel `local_postgres/start-dialog`).
pub const KEY: &str = "local_postgres/start";
/// The Version segments, default first.
pub const MAJORS: [&str; 2] = ["18", "17"];
/// chctl's `--wait-timeout` default and maximum.
pub const DEFAULT_WAIT: u16 = 60;
pub const MAX_WAIT: u16 = 600;
/// What an image pull may add to the wait.
pub const PULL_SECS: u64 = 600;
/// The env keys chctl manages (it rejects them in `-e`).
pub const MANAGED_ENV: [&str; 3] = ["POSTGRES_USER", "POSTGRES_DB", "PGDATA"];
/// A secret in argv: the app never passes it.
pub const PASSWORD_ENV: &str = "POSTGRES_PASSWORD";
/// What a start shows for its name when chctl generates one.
pub const GENERATED_LABEL: &str = "new instance";

/// A Start field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Field {
    Name,
    Tag,
    Port,
    User,
    Database,
    /// One env row, by index.
    Env(usize),
    Wait,
}

impl Field {
    /// The key part under `local_postgres/start/`.
    pub fn part(self) -> String {
        match self {
            Self::Name => "name".into(),
            Self::Tag => "tag".into(),
            Self::Port => "port".into(),
            Self::User => "user".into(),
            Self::Database => "database".into(),
            Self::Env(i) => format!("env/{i}"),
            Self::Wait => "wait".into(),
        }
    }
}

/// A message on one field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: Field,
    pub message: String,
}

impl FieldError {
    pub fn new(field: Field, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

/// What the dialog holds, as text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartForm {
    pub name: String,
    /// `"18"` or `"17"`.
    pub major: String,
    /// An image tag that replaces the major (`17-alpine`, `18.1`); blank = the major.
    pub tag: String,
    pub port: String,
    pub user: String,
    pub database: String,
    /// `KEY=VALUE` rows; blank rows are ignored.
    pub env: Vec<String>,
    pub wait: String,
    /// The (name, major) exists: chctl resumes it and ignores port, user, database and env.
    pub resume: bool,
    /// Name is blank and a `default` is running: chctl generates a fresh name.
    pub generated: bool,
}

impl Default for StartForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            major: MAJORS[0].to_owned(),
            tag: String::new(),
            port: String::new(),
            user: String::new(),
            database: String::new(),
            env: Vec::new(),
            wait: String::new(),
            resume: false,
            generated: false,
        }
    }
}

impl StartForm {
    /// The name chctl will use (blank → `default`), or `None` when chctl generates one.
    pub fn effective_name(&self) -> Option<&str> {
        match self.name.trim() {
            "" if self.generated => None,
            "" => Some("default"),
            n => Some(n),
        }
    }

    /// The name the job and toasts show.
    pub fn label(&self) -> &str {
        self.effective_name().unwrap_or(GENERATED_LABEL)
    }

    /// The tag `--version` gets: the typed tag, else the major.
    pub fn version(&self) -> String {
        match self.tag.trim() {
            "" => self.major.clone(),
            t => t.to_owned(),
        }
    }

    /// The major the version names (the tag's leading digits).
    pub fn chosen_major(&self) -> String {
        wb_chctl::models::local_postgres::major(&self.version())
    }

    /// Whether a port was typed (for `port_in_use`).
    pub fn port_set(&self) -> bool {
        !self.port.trim().is_empty()
    }
}

/// Why `name` can't be a Postgres instance name: Docker container-name characters only.
pub fn name_error(name: &str) -> Option<&'static str> {
    if name.contains("..") {
        return Some("A name can't contain ..");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Some("Use only letters, digits, _, . and -");
    }
    None
}

/// Why `tag` isn't a Postgres 17 or 18 image tag (`17`, `17.0`, `17-alpine`, `18.1-alpine3.20`).
pub fn tag_error(tag: &str) -> Option<&'static str> {
    const BAD: &str = "A tag starts with 17 or 18 (17-alpine, 18.1)";
    let (version, variant) = match tag.split_once('-') {
        Some((v, rest)) => (v, Some(rest)),
        None => (tag, None),
    };
    let (major, minor) = match version.split_once('.') {
        Some((m, n)) => (m, Some(n)),
        None => (version, None),
    };
    let ok_minor = minor.is_none_or(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    let ok_variant = variant.is_none_or(|v| {
        let mut cs = v.chars();
        cs.next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            && cs.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    });
    (!(matches!(major, "17" | "18") && ok_minor && ok_variant && tag.len() <= 128)).then_some(BAD)
}

fn env_error(row: &str, seen: &mut Vec<String>) -> Option<String> {
    let Some((key, _)) = row.split_once('=') else {
        return Some("Use KEY=VALUE".to_owned());
    };
    let mut cs = key.chars();
    let ok = cs
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && cs.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !ok {
        return Some("A key is letters, digits and _, not starting with a digit".to_owned());
    }
    if key == PASSWORD_ENV {
        return Some(
            "Not here: it would put the password in the command line. chctl generates one".into(),
        );
    }
    if MANAGED_ENV.contains(&key) {
        return Some(format!(
            "{key} is managed by clickhousectl; use User or Database"
        ));
    }
    if seen.iter().any(|k| k == key) {
        return Some(format!("{key} is set twice"));
    }
    seen.push(key.to_owned());
    None
}

/// The exact argv the form runs (after the binary name), or every field's error.
///
/// `local postgres start [NAME] --version TAG [--port P] [--user U] [--database D] [-e K=V]…
/// [--wait-timeout S] --json`; on a resume only the name, version and wait timeout.
pub fn start_args(form: &StartForm) -> Result<Vec<String>, Vec<FieldError>> {
    let mut errors = Vec::new();
    let mut argv: Vec<String> = ["local", "postgres", "start"].map(String::from).into();
    let name = form.name.trim();
    if let Some(why) = name_error(name) {
        errors.push(FieldError::new(Field::Name, why));
    } else if !name.is_empty() {
        argv.push(name.to_owned());
    }
    let version = form.version();
    if let Some(why) = tag_error(&version) {
        errors.push(FieldError::new(Field::Tag, why));
    }
    argv.extend(["--version".to_owned(), version]);
    if !form.resume {
        let port = form.port.trim();
        if !port.is_empty() {
            match port.parse::<u16>() {
                Ok(p) if p > 0 => argv.extend(["--port".to_owned(), p.to_string()]),
                _ => errors.push(FieldError::new(Field::Port, "A port is 1–65535")),
            }
        }
        for (field, text, flag) in [
            (Field::User, &form.user, "--user"),
            (Field::Database, &form.database, "--database"),
        ] {
            let t = text.trim();
            if t.chars().any(char::is_whitespace) {
                errors.push(FieldError::new(field, "No spaces"));
            } else if !t.is_empty() {
                argv.extend([flag.to_owned(), t.to_owned()]);
            }
        }
        let mut seen = Vec::new();
        for (i, row) in form.env.iter().enumerate() {
            let row = row.trim();
            if row.is_empty() {
                continue;
            }
            match env_error(row, &mut seen) {
                Some(why) => errors.push(FieldError::new(Field::Env(i), why)),
                None => argv.extend(["-e".to_owned(), row.to_owned()]),
            }
        }
    }
    let wait = form.wait.trim();
    if !wait.is_empty() {
        match wait.parse::<u16>() {
            Ok(w) if (1..=MAX_WAIT).contains(&w) => {
                if w != DEFAULT_WAIT {
                    argv.extend(["--wait-timeout".to_owned(), w.to_string()]);
                }
            }
            _ => errors.push(FieldError::new(Field::Wait, "1–600 seconds")),
        }
    }
    argv.push("--json".to_owned());
    if errors.is_empty() {
        Ok(argv)
    } else {
        Err(errors)
    }
}

/// The wait the job allows for: the form's (default 60 s) plus [`PULL_SECS`].
pub fn timeout_secs(form: &StartForm) -> u64 {
    let w = form
        .wait
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|w| (1..=MAX_WAIT).contains(w))
        .unwrap_or(DEFAULT_WAIT);
    u64::from(w) + PULL_SECS
}

/// The target a start acts on: `<name>-pg<major>` in `project` (none when chctl picks the name).
pub fn target_of(project: &Path, form: &StartForm) -> Option<TargetId> {
    Some(TargetId::LocalPostgres {
        project: project.to_owned(),
        key: pg_key(form.effective_name()?, &form.chosen_major()),
    })
}

/// The job for `argv` in `project`.
pub fn plan(form: &StartForm, argv: Vec<String>, project: &Path) -> JobSpec {
    let mut inv = InvocationSpec::mutating(argv).cwd(Some(project.to_owned()));
    inv.timeout_secs = Some(timeout_secs(form));
    JobSpec {
        title: format!("Start Postgres {}", form.label()),
        target: target_of(project, form).map(|t| t.key()),
        steps: vec![StepSpec::Run {
            label: "Start".to_owned(),
            inv,
        }],
    }
}

/// The dialog's state (`State::start`).
#[derive(Clone, Debug)]
pub struct Dialog {
    pub project: PathBuf,
    pub name: TextEdit,
    /// Index into [`MAJORS`].
    pub major: usize,
    pub tag: TextEdit,
    pub port: TextEdit,
    pub user: TextEdit,
    pub database: TextEdit,
    pub env: Vec<TextEdit>,
    pub wait: TextEdit,
    /// chctl's errors, each with the field's text when it landed: shown while it is unchanged.
    pub server: Vec<(FieldError, String)>,
    /// A failure that belongs to no field (Docker, say).
    pub error: Option<String>,
    pub job: Option<JobId>,
}

impl Dialog {
    pub fn new(project: PathBuf) -> Self {
        Self {
            project,
            name: TextEdit::new(""),
            major: 0,
            tag: TextEdit::new(""),
            port: TextEdit::new(""),
            user: TextEdit::new(""),
            database: TextEdit::new(""),
            env: vec![TextEdit::new("")],
            wait: TextEdit::new(""),
            server: Vec::new(),
            error: None,
            job: None,
        }
    }

    /// The form, `resume` and `generated` from what the project lists.
    pub fn form(&self, listing: &Listing) -> StartForm {
        let mut f = StartForm {
            name: self.name.text.clone(),
            major: MAJORS.get(self.major).unwrap_or(&MAJORS[0]).to_string(),
            tag: self.tag.text.clone(),
            port: self.port.text.clone(),
            user: self.user.text.clone(),
            database: self.database.text.clone(),
            env: self.env.iter().map(|e| e.text.clone()).collect(),
            wait: self.wait.text.clone(),
            resume: false,
            generated: false,
        };
        f.generated = f.name.trim().is_empty() && listing.default_running;
        f.resume = target_of(&self.project, &f).is_some_and(|t| match t {
            TargetId::LocalPostgres { key, .. } => listing.keys.contains(&key),
            _ => false,
        });
        f
    }

    pub fn value(&self, f: Field) -> String {
        match f {
            Field::Name => self.name.text.clone(),
            Field::Tag => self.tag.text.clone(),
            Field::Port => self.port.text.clone(),
            Field::User => self.user.text.clone(),
            Field::Database => self.database.text.clone(),
            Field::Env(i) => self.env.get(i).map(|e| e.text.clone()).unwrap_or_default(),
            Field::Wait => self.wait.text.clone(),
        }
    }

    /// Puts chctl's `message` on `field`.
    pub fn land(&mut self, field: Field, message: &str) {
        let v = self.value(field);
        self.server.push((FieldError::new(field, message), v));
    }

    /// The message a field shows: its own validation first, then chctl's while unchanged.
    pub fn error_for(&self, f: Field, inline: &[FieldError]) -> Option<String> {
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
}

/// What the project's last Postgres list says, as a start needs it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    /// Every listed `<name>-pg<major>`.
    pub keys: Vec<String>,
    /// A `default` instance of either major is running: a blank Name gets a generated name.
    pub default_running: bool,
}

impl Listing {
    /// The inventory's Postgres targets in `project`.
    pub fn of(s: &AppState, project: &Path) -> Self {
        let mut l = Self::default();
        for t in super::rows::in_project(s, project) {
            if let TargetId::LocalPostgres { key, .. } = &t.id {
                l.keys.push(key.clone());
            }
            let is_default = super::rows::name_major(t).is_some_and(|(n, _)| n == "default");
            l.default_running |= is_default && t.status == Status::Running;
        }
        l
    }
}

/// The form the open dialog holds.
pub fn current_form(s: &AppState) -> Option<StartForm> {
    let d = s.local_postgres.start.as_ref()?;
    Some(d.form(&Listing::of(s, &d.project)))
}

/// Opens the dialog for `project`.
pub fn open(s: &mut AppState, project: PathBuf) {
    s.local_postgres.start = Some(Dialog::new(project));
}

pub fn close(s: &mut AppState) {
    // A running start goes on; its toast or the password dialog reports it.
    s.local_postgres.start = None;
}

/// Starts the dialog's form, unless a field is invalid or a start already runs.
pub fn submit(s: &mut AppState) {
    let Some(form) = current_form(s) else {
        return;
    };
    if s.local_postgres.start.as_ref().is_some_and(Dialog::busy) {
        return;
    }
    let Ok(argv) = start_args(&form) else {
        return;
    };
    let Some(project) = s.local_postgres.start.as_ref().map(|d| d.project.clone()) else {
        return;
    };
    let spec = plan(&form, argv.clone(), &project);
    let tracked = Tracked {
        op: Op::Start {
            listed: Listing::of(s, &project).keys,
            port_set: form.port_set() && !form.resume,
        },
        target: target_of(&project, &form),
        name: form.label().to_owned(),
        cwd: project.clone(),
        args: argv,
    };
    let id = super::run(s, spec, tracked);
    if let Some(d) = s.local_postgres.start.as_mut() {
        d.server.clear();
        d.error = None;
        d.job = Some(id);
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    fn maximal() -> StartForm {
        StartForm {
            name: "app".into(),
            major: "17".into(),
            tag: "17-alpine".into(),
            port: "5440".into(),
            user: "svc".into(),
            database: "orders".into(),
            env: vec!["TZ=UTC".into(), String::new(), "LANG=C.UTF-8".into()],
            wait: "120".into(),
            resume: false,
            generated: false,
        }
    }

    #[test]
    fn minimal_start_passes_only_the_default_major() {
        assert_eq!(
            start_args(&StartForm::default()).unwrap(),
            args(&["local", "postgres", "start", "--version", "18", "--json"])
        );
        let f = StartForm {
            wait: "60".into(),
            ..StartForm::default()
        };
        assert_eq!(start_args(&f).unwrap().len(), 6, "60 s is chctl's default");
    }

    #[test]
    fn maximal_start_maps_every_field_and_never_a_password() {
        let a = start_args(&maximal()).unwrap();
        assert_eq!(
            a,
            args(&[
                "local",
                "postgres",
                "start",
                "app",
                "--version",
                "17-alpine",
                "--port",
                "5440",
                "--user",
                "svc",
                "--database",
                "orders",
                "-e",
                "TZ=UTC",
                "-e",
                "LANG=C.UTF-8",
                "--wait-timeout",
                "120",
                "--json"
            ])
        );
        assert!(!a.iter().any(|x| x == "--password"));
        assert_eq!(timeout_secs(&maximal()), 120 + PULL_SECS);
        assert_eq!(timeout_secs(&StartForm::default()), 60 + PULL_SECS);
    }

    #[test]
    fn env_rows_reject_the_password_and_managed_keys() {
        for (row, what) in [
            ("POSTGRES_PASSWORD=hunter2", "password"),
            ("POSTGRES_USER=x", "managed"),
            ("POSTGRES_DB=x", "managed"),
            ("PGDATA=/x", "managed"),
            ("1X=y", "key"),
            ("NOEQUALS", "KEY=VALUE"),
        ] {
            let f = StartForm {
                env: vec![row.into()],
                ..StartForm::default()
            };
            let e = start_args(&f).unwrap_err();
            assert_eq!(e.len(), 1, "{what}");
            assert_eq!(e[0].field, Field::Env(0));
        }
        let twice = StartForm {
            env: vec!["A=1".into(), "A=2".into()],
            ..StartForm::default()
        };
        assert_eq!(start_args(&twice).unwrap_err()[0].field, Field::Env(1));
    }

    #[test]
    fn a_resume_drops_what_chctl_would_ignore() {
        let f = StartForm {
            resume: true,
            ..maximal()
        };
        assert_eq!(
            start_args(&f).unwrap(),
            args(&[
                "local",
                "postgres",
                "start",
                "app",
                "--version",
                "17-alpine",
                "--wait-timeout",
                "120",
                "--json"
            ])
        );
    }

    #[test]
    fn tags_names_ports_and_waits_are_checked() {
        for good in ["17", "18", "17.0", "17-alpine", "18.1-alpine3.20"] {
            assert_eq!(tag_error(good), None, "{good}");
        }
        for bad in ["16", "19-alpine", "17.", "latest", "18-", "17.x"] {
            assert!(tag_error(bad).is_some(), "{bad}");
        }
        let bad = StartForm {
            name: "a b".into(),
            tag: "16".into(),
            port: "0".into(),
            wait: "601".into(),
            ..StartForm::default()
        };
        let fields: Vec<Field> = start_args(&bad)
            .unwrap_err()
            .into_iter()
            .map(|e| e.field)
            .collect();
        assert_eq!(fields, [Field::Name, Field::Tag, Field::Port, Field::Wait]);
    }

    #[test]
    fn the_target_is_chctls_key() {
        let p = Path::new("/fixture/acme");
        assert_eq!(
            target_of(p, &maximal()).unwrap().key(),
            TargetId::LocalPostgres {
                project: p.into(),
                key: "app-pg17".into()
            }
            .key()
        );
        let spec = plan(&StartForm::default(), vec![], p);
        assert_eq!(spec.title, "Start Postgres default");
        let generated = StartForm {
            generated: true,
            ..StartForm::default()
        };
        assert_eq!(target_of(p, &generated), None, "chctl picks the name");
        assert_eq!(plan(&generated, vec![], p).target, None);
    }

    #[test]
    fn a_blank_name_resumes_default_only_while_no_default_runs() {
        let p = PathBuf::from("/fixture/acme");
        let mut d = Dialog::new(p.clone());
        d.major = 1;
        d.port = TextEdit::new("5440");
        let stopped17 = Listing {
            keys: vec!["default-pg17".into()],
            default_running: false,
        };
        let f = d.form(&stopped17);
        assert!(f.resume && !f.generated, "default on 17 is resumed");
        assert!(!start_args(&f).unwrap().contains(&"--port".to_owned()));
        let mixed = Listing {
            keys: vec!["default-pg18".into(), "default-pg17".into()],
            default_running: true,
        };
        for major in [0, 1] {
            d.major = major;
            let f = d.form(&mixed);
            assert!(f.generated && !f.resume, "{major}: chctl generates a name");
            assert_eq!(target_of(&p, &f), None);
            let a = start_args(&f).unwrap();
            assert!(a.windows(2).any(|w| w == ["--port", "5440"]), "{a:?}");
        }
        d.name = TextEdit::new("default");
        assert!(d.form(&mixed).resume, "a typed default is resumed as typed");
    }
}
