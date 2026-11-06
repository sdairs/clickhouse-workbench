//! The dialog's form: its fields, a pasted URL split into host, TLS and port, and the remote it
//! describes.

use std::path::{Path, PathBuf};

use rune::TextEdit;
use rune_kit::ComboboxState;
use uuid::Uuid;
use wb_core::remotes::{
    DEFAULT_GROUP, DEFAULT_USER, PasswordChange, RemoteTarget, default_port, parse_endpoint,
};
use wb_core::secrets::Secret;

/// The Test connection line.
#[derive(Clone, Debug, PartialEq)]
pub enum TestState {
    Idle,
    Running,
    Done { ok: bool, line: String },
}

/// The open dialog's form.
pub struct Form {
    /// The remote being edited; `None` registers a new one.
    pub editing: Option<RemoteTarget>,
    /// The id the remote has (or will have): its env tag and keychain account use it.
    pub id: Uuid,
    pub name: TextEdit,
    pub group: String,
    pub group_combo: ComboboxState,
    pub host: TextEdit,
    pub http_port: TextEdit,
    pub native_port: TextEdit,
    pub tls: bool,
    pub ca: TextEdit,
    pub user: TextEdit,
    /// Secure: no undo, copy or accessibility value; wiped on drop.
    pub password: TextEdit,
    pub no_password: bool,
    pub database: TextEdit,
    pub test: TestState,
    /// Which Test connection the line belongs to.
    pub run_id: u64,
    pub error: Option<String>,
    pub saving: bool,
}

impl Form {
    pub(super) fn blank(group: Option<&str>) -> Form {
        Form {
            editing: None,
            id: Uuid::new_v4(),
            name: TextEdit::new(""),
            group: group.unwrap_or(DEFAULT_GROUP).to_owned(),
            group_combo: ComboboxState::default(),
            host: TextEdit::new(""),
            http_port: TextEdit::new(default_port(true).to_string()),
            native_port: TextEdit::new(""),
            tls: true,
            ca: TextEdit::new(""),
            user: TextEdit::new(DEFAULT_USER),
            password: TextEdit::new("").secure(),
            no_password: false,
            database: TextEdit::new(""),
            test: TestState::Idle,
            run_id: 0,
            error: None,
            saving: false,
        }
    }

    pub(super) fn of(r: &RemoteTarget) -> Form {
        let opt = |v: Option<String>| TextEdit::new(v.unwrap_or_default());
        Form {
            editing: Some(r.clone()),
            id: r.id,
            name: TextEdit::new(r.name.clone()),
            group: r.group.clone(),
            group_combo: ComboboxState::default(),
            host: TextEdit::new(r.host.clone()),
            http_port: TextEdit::new(r.http_port.to_string()),
            native_port: opt(r.native_port.map(|p| p.to_string())),
            tls: r.tls,
            ca: opt(r.ca_path.as_ref().map(|p| p.display().to_string())),
            user: TextEdit::new(r.user.clone()),
            password: TextEdit::new("").secure(),
            no_password: false,
            database: opt(r.database.clone()),
            test: TestState::Idle,
            run_id: 0,
            error: None,
            saving: false,
        }
    }

    /// The edited remote had a saved password.
    pub fn had_password(&self) -> bool {
        self.editing
            .as_ref()
            .is_some_and(|r| r.secret_ref.is_some())
    }

    /// Splits a pasted URL (or `host:port`, when `ports` too) in the host field into host, TLS
    /// and port.
    pub fn split_host(&mut self, ports: bool) -> bool {
        let raw = self.host.text.clone();
        let url = raw.contains("://");
        let bracket = raw.trim_start().starts_with('[');
        if !url && !bracket && !(ports && raw.matches(':').count() == 1) {
            return false;
        }
        let p = parse_endpoint(&raw);
        if let Some(tls) = p.tls {
            self.set_tls(tls);
        }
        if let Some(port) = p.port {
            self.http_port.replace_text(port.to_string());
        }
        if p.host != raw {
            self.host.replace_text(p.host);
        }
        true
    }

    /// Flips TLS; a port still at the other default follows it.
    pub fn set_tls(&mut self, tls: bool) {
        if self.http_port.text.trim() == default_port(self.tls).to_string() {
            self.http_port.replace_text(default_port(tls).to_string());
        }
        self.tls = tls;
    }

    /// The remote this form describes, or why it can't be one.
    pub fn remote(&self) -> Result<RemoteTarget, String> {
        let port = |t: &TextEdit, what: &str| -> Result<Option<u16>, String> {
            let v = t.text.trim();
            if v.is_empty() {
                return Ok(None);
            }
            v.parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .map(Some)
                .ok_or(format!("{what} must be 1–65535."))
        };
        let http_port = port(&self.http_port, "HTTP(S) port")?.unwrap_or(default_port(self.tls));
        let native_port = port(&self.native_port, "Native port")?;
        let mut r = match &self.editing {
            Some(r) => r.clone(),
            None => {
                let mut r = RemoteTarget::new("", "", "", http_port, self.tls, "");
                r.id = self.id;
                r
            }
        };
        let or = |v: &str, d: &str| {
            let v = v.trim();
            if v.is_empty() {
                d.to_owned()
            } else {
                v.to_owned()
            }
        };
        let opt = |v: &str| Some(v.trim().to_owned()).filter(|v| !v.is_empty());
        r.name = self.name.text.trim().to_owned();
        r.group = or(&self.group, DEFAULT_GROUP);
        r.host = self.host.text.trim().to_owned();
        r.http_port = http_port;
        r.native_port = native_port;
        r.tls = self.tls;
        r.user = or(&self.user.text, DEFAULT_USER);
        r.database = opt(&self.database.text);
        r.ca_path = opt(&self.ca.text).map(PathBuf::from);
        if let Some(ca) = &r.ca_path {
            check_ca(ca)?;
        }
        Ok(r)
    }

    /// What Save does to the password.
    pub(super) fn password_change(&self) -> PasswordChange {
        if self.no_password {
            PasswordChange::Clear
        } else if self.password.text.is_empty() {
            PasswordChange::Keep
        } else {
            PasswordChange::Set(Secret::new(self.password.text.clone()))
        }
    }
}

/// A CA certificate must be a readable PEM bundle.
pub fn check_ca(p: &Path) -> Result<(), String> {
    let text =
        std::fs::read_to_string(p).map_err(|e| format!("The CA certificate can't be read: {e}"))?;
    if text.contains("-----BEGIN CERTIFICATE-----") {
        Ok(())
    } else {
        Err("The CA certificate is not a PEM file (no BEGIN CERTIFICATE).".into())
    }
}
