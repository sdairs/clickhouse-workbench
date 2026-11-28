//! `cloud auth status --json`, `cloud auth login [--interactive] --json` (WB-016), and the pure
//! mapping from status JSON to the app's auth state.
//!
//! `auth status` reports display strings (`"OAuth"`, `"read-only"`, `"yes"`), so the mapping lives
//! here, in one place, with an `Unknown(String)` arm for anything new (contract rule 5).
//! `auth login` prints human lines (the device `Code:`/`URL:` or the `API Key: ` prompts) before
//! its JSON report, so [`trailing_json`] finds the report at the end of stdout.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// `cloud auth status --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AuthStatus {
    #[serde(default)]
    pub sources: Vec<AuthSourceRow>,
    #[serde(default)]
    pub identity: Option<Whoami>,
    /// `verified`, `rejected`, `unavailable` or `skipped`.
    #[serde(default)]
    pub verification: String,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub oauth_warning: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One row of `sources[]`: display strings, as chctl's table prints them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AuthSourceRow {
    /// `"CLI flags"`, `"OAuth"`, `"API key"`, `"Env vars"`.
    #[serde(rename = "type", default)]
    pub kind: String,
    /// `"Active"`, `"Not configured"`, `"Active (from <path>)"`, `"Login required"`, …
    #[serde(default)]
    pub status: String,
    /// `"read-only"`, `"read/write"` or `"-"`.
    #[serde(default)]
    pub scope: String,
    /// `"yes"` or `"-"`.
    #[serde(default)]
    pub active: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `cloud auth whoami`'s object, chosen by `actorType`; anything else is kept raw.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Whoami {
    User(WhoamiUser),
    ApiKey(WhoamiApiKey),
    Other(Value),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoamiUser {
    /// Always `"user"` (the untagged decode checks it).
    pub actor_type: UserTag,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub organizations: Vec<WhoamiOrg>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoamiApiKey {
    /// Always `"apiKey"`.
    pub actor_type: ApiKeyTag,
    #[serde(default)]
    pub key_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub organization_id: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoamiOrg {
    #[serde(default)]
    pub organization_id: Option<String>,
    #[serde(default)]
    pub organization_name: Option<String>,
}

/// The `"user"` tag: decoding anything else fails, so the untagged enum tries the next arm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UserTag {
    #[default]
    #[serde(rename = "user")]
    User,
}

/// The `"apiKey"` tag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiKeyTag {
    #[default]
    #[serde(rename = "apiKey")]
    ApiKey,
}

/// `cloud auth login --json`'s report, after its human lines.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LoginReport {
    /// Where chctl saved the credentials (a path).
    #[serde(default)]
    pub saved: String,
    #[serde(default)]
    pub identity: Option<Whoami>,
    /// `verified` or `unverified`.
    #[serde(default)]
    pub verification: String,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl LoginReport {
    pub fn verified(&self) -> bool {
        self.verification == "verified"
    }
}

/// Which credentials chctl uses, from the active row's `type`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthSource {
    /// Global `~/.clickhouse/tokens.json`.
    OAuth,
    /// `<cwd>/.clickhouse/credentials.json`: this project only.
    ApiKey,
    /// `CLICKHOUSE_CLOUD_API_KEY`/`_SECRET` in the environment.
    EnvVars,
    /// The same variables, read from this `.env` file.
    EnvFile(PathBuf),
    CliFlags,
    Unknown(String),
}

/// What the credentials can do, from the active row's `scope`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthScope {
    ReadOnly,
    ReadWrite,
    Unknown(String),
}

/// Whether whoami confirmed an active source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verification {
    Verified,
    /// whoami could not be reached (offline, 5 s timeout): usable, unconfirmed.
    Unavailable,
    Unknown(String),
}

/// The active credentials.
#[derive(Clone, Debug, PartialEq)]
pub struct Active {
    pub source: AuthSource,
    pub scope: AuthScope,
    pub identity: Option<Whoami>,
    pub verification: Verification,
    /// chctl's warning (shown in the popover when unverified).
    pub warning: Option<String>,
}

/// `cloud auth status` mapped (WB-016, "Status").
#[derive(Clone, Debug, PartialEq)]
pub enum AuthState {
    /// No source configured.
    SignedOut,
    /// No active source, and the saved OAuth login can't be used (old or unreadable file).
    LoginRequired {
        message: String,
    },
    /// A source is active but the API rejected it (`verification: rejected`), or a Cloud command
    /// exited 4.
    NeedsSignIn {
        message: String,
        source: Option<AuthSource>,
    },
    Active(Active),
}

impl AuthState {
    /// The active (or rejected) source.
    pub fn source(&self) -> Option<&AuthSource> {
        match self {
            AuthState::Active(a) => Some(&a.source),
            AuthState::NeedsSignIn { source, .. } => source.as_ref(),
            _ => None,
        }
    }
}

fn source_of(kind: &str, status: &str) -> AuthSource {
    match kind {
        "OAuth" => AuthSource::OAuth,
        "API key" => AuthSource::ApiKey,
        "CLI flags" => AuthSource::CliFlags,
        "Env vars" => match env_file(status) {
            Some(p) => AuthSource::EnvFile(p),
            None => AuthSource::EnvVars,
        },
        other => AuthSource::Unknown(other.to_owned()),
    }
}

/// `"Active (from /p/.env)"` → `/p/.env`.
fn env_file(status: &str) -> Option<PathBuf> {
    let rest = &status[status.find("(from ")? + "(from ".len()..];
    let end = rest.find(')')?;
    let p = rest[..end].trim();
    (!p.is_empty()).then(|| PathBuf::from(p))
}

fn scope_of(s: &str) -> AuthScope {
    match s {
        "read-only" => AuthScope::ReadOnly,
        "read/write" => AuthScope::ReadWrite,
        other => AuthScope::Unknown(other.to_owned()),
    }
}

/// Maps `auth status` to [`AuthState`]: the `sources[]` row with `active == "yes"` is the source;
/// `rejected` → `NeedsSignIn`, `unavailable` → active but unverified; no active row → `SignedOut`,
/// or `LoginRequired` when `oauth_warning` says the saved OAuth login is unusable.
pub fn parse_auth_status(st: &AuthStatus) -> AuthState {
    let active = st.sources.iter().find(|r| r.active.trim() == "yes");
    let Some(row) = active else {
        return match &st.oauth_warning {
            Some(m) => AuthState::LoginRequired { message: m.clone() },
            None => AuthState::SignedOut,
        };
    };
    let source = source_of(&row.kind, &row.status);
    let verification = match st.verification.as_str() {
        "rejected" => {
            return AuthState::NeedsSignIn {
                message: st
                    .warning
                    .clone()
                    .unwrap_or_else(|| "The API rejected these credentials.".to_owned()),
                source: Some(source),
            };
        }
        "verified" => Verification::Verified,
        "unavailable" => Verification::Unavailable,
        other => Verification::Unknown(other.to_owned()),
    };
    AuthState::Active(Active {
        source,
        scope: scope_of(&row.scope),
        identity: st.identity.clone(),
        verification,
        warning: st.warning.clone(),
    })
}

/// The device code and URL from `cloud auth login`'s `  Code: <code>` and `  URL:  <url>` lines.
pub fn parse_device_prompt(lines: &[String]) -> Option<(String, String)> {
    let field = |name: &str| {
        lines.iter().find_map(|l| {
            let v = l.trim().strip_prefix(name)?.trim();
            (!v.is_empty()).then(|| v.to_owned())
        })
    };
    Some((field("Code:")?, field("URL:")?))
}

/// The last top-level JSON object in `text` (human lines, then pretty JSON), if it parses.
pub fn trailing_json(text: &str) -> Option<Value> {
    let bytes = text.as_bytes();
    let end = text.rfind('}')?;
    // Walk back to the `{` that balances the final `}`, skipping braces inside strings.
    let mut starts: Vec<usize> = bytes[..end]
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'{')
        .map(|(i, _)| i)
        .collect();
    // Prefer the earliest start that parses to the end: the outermost object.
    starts.sort_unstable();
    starts.into_iter().find_map(|s| {
        let v: Value = serde_json::from_str(&text[s..=end]).ok()?;
        v.is_object().then_some(v)
    })
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!("../../../../fixtures/chctl/", $name))
        };
    }

    fn status(text: &str) -> AuthState {
        parse_auth_status(&crate::decode::<AuthStatus>(text).expect("decode"))
    }

    fn active(text: &str) -> Active {
        match status(text) {
            AuthState::Active(a) => a,
            other => panic!("not active: {other:?}"),
        }
    }

    #[test]
    fn signed_out() {
        assert_eq!(
            status(fixture!("cloud-auth-status.signed-out.json")),
            AuthState::SignedOut
        );
    }

    #[test]
    fn oauth_is_read_only_with_a_user_identity() {
        let a = active(fixture!("cloud-auth-status.oauth.json"));
        assert_eq!(a.source, AuthSource::OAuth);
        assert_eq!(a.scope, AuthScope::ReadOnly);
        assert_eq!(a.verification, Verification::Verified);
        let Some(Whoami::User(u)) = a.identity else {
            panic!("no user identity");
        };
        assert_eq!(u.email.as_deref(), Some("analyst@example.com"));
        assert_eq!(u.organizations.len(), 1);
        assert_eq!(
            u.organizations[0].organization_name.as_deref(),
            Some("Acme Example")
        );
    }

    #[test]
    fn api_key_is_read_write_with_a_key_identity() {
        let a = active(fixture!("cloud-auth-status.api-key.json"));
        assert_eq!(a.source, AuthSource::ApiKey);
        assert_eq!(a.scope, AuthScope::ReadWrite);
        let Some(Whoami::ApiKey(k)) = a.identity else {
            panic!("no key identity");
        };
        assert_eq!(
            k.key_id.as_deref(),
            Some("00000000-0000-4000-8000-000000000009")
        );
        assert_eq!(k.name.as_deref(), Some("acme-example-key"));
    }

    #[test]
    fn env_vars_from_a_dotenv_file() {
        let a = active(fixture!("cloud-auth-status.env.json"));
        assert_eq!(
            a.source,
            AuthSource::EnvFile(PathBuf::from("/fixture/acme/.env"))
        );
        assert_eq!(a.scope, AuthScope::ReadWrite);
    }

    #[test]
    fn rejected_needs_sign_in_with_the_warning() {
        let AuthState::NeedsSignIn { message, source } =
            status(fixture!("cloud-auth-status.rejected.json"))
        else {
            panic!("not NeedsSignIn");
        };
        assert!(message.contains("401"), "{message}");
        assert_eq!(source, Some(AuthSource::ApiKey));
    }

    #[test]
    fn unusable_oauth_file_is_login_required() {
        let AuthState::LoginRequired { message } =
            status(fixture!("cloud-auth-status.login-required.json"))
        else {
            panic!("not LoginRequired");
        };
        assert!(message.contains("cloud auth login"), "{message}");
    }

    #[test]
    fn unavailable_is_active_but_unverified() {
        let a = active(fixture!("cloud-auth-status.offline.json"));
        assert_eq!(a.verification, Verification::Unavailable);
        assert!(a.warning.is_some());
        assert!(a.identity.is_none());
    }

    #[test]
    fn unknown_strings_are_kept_verbatim() {
        let st = AuthStatus {
            sources: vec![AuthSourceRow {
                kind: "Keychain".into(),
                status: "Active".into(),
                scope: "admin".into(),
                active: "yes".into(),
                ..AuthSourceRow::default()
            }],
            identity: Some(Whoami::Other(serde_json::json!({"actorType": "robot"}))),
            verification: "pending".into(),
            ..AuthStatus::default()
        };
        let AuthState::Active(a) = parse_auth_status(&st) else {
            panic!("not active");
        };
        assert_eq!(a.source, AuthSource::Unknown("Keychain".into()));
        assert_eq!(a.scope, AuthScope::Unknown("admin".into()));
        assert_eq!(a.verification, Verification::Unknown("pending".into()));
        assert!(matches!(a.identity, Some(Whoami::Other(_))));
    }

    #[test]
    fn whoami_decodes_by_actor_type() {
        let u: Whoami =
            serde_json::from_str(r#"{"actorType":"user","email":"a@example.com"}"#).expect("user");
        assert!(matches!(u, Whoami::User(_)));
        let k: Whoami = serde_json::from_str(r#"{"actorType":"apiKey","keyId":"k"}"#).expect("key");
        assert!(matches!(k, Whoami::ApiKey(_)));
        let o: Whoami = serde_json::from_str(r#"{"actorType":"robot"}"#).expect("other");
        assert!(matches!(o, Whoami::Other(_)));
    }

    #[test]
    fn oauth_login_stdout_gives_the_code_url_and_report() {
        let out = fixture!("cloud-auth-login.oauth.txt");
        let lines: Vec<String> = out.lines().map(str::to_owned).collect();
        let (code, url) = parse_device_prompt(&lines).expect("prompt");
        assert_eq!(code, "WBFX-7Q2K");
        assert_eq!(url, "https://auth.example.com/activate?user_code=WBFX-7Q2K");
        let report: LoginReport =
            serde_json::from_value(trailing_json(out).expect("json")).expect("report");
        assert!(report.verified());
        assert!(matches!(report.identity, Some(Whoami::User(_))));
        assert!(report.saved.ends_with("tokens.json"));
    }

    #[test]
    fn device_prompt_needs_both_lines() {
        let only_code = vec!["  Code: ABCD".to_owned()];
        assert_eq!(parse_device_prompt(&only_code), None);
        assert_eq!(parse_device_prompt(&[]), None);
    }

    #[test]
    fn trailing_json_takes_the_last_object_whole() {
        let text = "noise {not json}\n{\"a\": {\"b\": \"}\"}}\ntrailing\n";
        assert_eq!(
            trailing_json(text),
            Some(serde_json::json!({"a": {"b": "}"}}))
        );
        assert_eq!(trailing_json("no json here"), None);
        let two = "{\"first\": 1}\n{\"second\": 2}\n";
        assert_eq!(trailing_json(two), Some(serde_json::json!({"second": 2})));
    }

    #[test]
    fn key_login_transcripts_carry_a_report_or_an_envelope() {
        let ok = fixture!("cloud-auth-login.key.txt");
        let report: LoginReport =
            serde_json::from_value(trailing_json(ok).expect("json")).expect("report");
        assert!(report.verified());
        assert!(matches!(report.identity, Some(Whoami::ApiKey(_))));
        let rejected = fixture!("cloud-auth-login.key-rejected.txt");
        let (env, _) = crate::ErrorEnvelope::parse_stderr(rejected).expect("envelope");
        assert_eq!(env.code, "auth_required");
        assert!(env.message.contains("not saved"), "{}", env.message);
    }
}
