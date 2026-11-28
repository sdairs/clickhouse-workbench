//! Session tokens and the hello line.
//!
//! Each terminal session gets 32 random bytes (WB-045 mints them and hands them to the shim in
//! `WB_BRIDGE_TOKEN`). A connection's first line must be
//! `{"wb_hello":{"v":1,"session":"<uuid>","token":"<hex>"}}`, compared in constant time.
//! The token doesn't defend against same-user processes (0600 and the uid check do what can be
//! done); it ties every call to a session for attribution, per-session policy (the prod-rows
//! toggle), rate limits and revocation: [`SessionTokens::revoke`] drops the session's
//! connections.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime};

use serde::Deserialize;
use tokio::sync::watch;

use crate::SessionId;
use crate::hooks::HookEvent;
use crate::policy::{ACTION_WINDOW, ACTIONS_PER_WINDOW};

/// A session's token: 32 random bytes, as 64 lowercase hex characters. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    /// The hex form, for the shim's environment.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

/// What the UI shows for a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: SessionId,
    pub label: String,
    pub connections: u32,
    pub calls: u64,
    pub last_call: Option<SystemTime>,
    /// "Share prod result rows" (off by default).
    pub prod_rows: bool,
}

struct Entry {
    token: [u8; 32],
    label: String,
    revoked: watch::Sender<bool>,
    connections: u32,
    calls: u64,
    last_call: Option<SystemTime>,
    prod_rows: bool,
    actions: VecDeque<Instant>,
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<SessionId, Entry>,
    generation: u64,
}

/// The live sessions and their tokens. Cheap to clone; every clone is the same set.
#[derive(Clone, Default)]
pub struct SessionTokens {
    inner: Arc<Mutex<Inner>>,
}

/// A verified hello: the session, and a receiver that turns `true` when it is revoked.
pub struct Admitted {
    pub session: SessionId,
    pub revoked: watch::Receiver<bool>,
}

impl SessionTokens {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A fresh token for `s` (replacing any earlier one, whose connections drop).
    pub fn mint(&self, s: SessionId) -> Token {
        let mut bytes = [0u8; 32];
        // The OS RNG failing leaves no safe token; an all-zero one would be guessable.
        if getrandom::fill(&mut bytes).is_err() {
            let a = uuid_like();
            bytes.copy_from_slice(&a);
        }
        let mut g = self.lock();
        if let Some(old) = g.sessions.remove(&s) {
            let _ = old.revoked.send(true);
        }
        let (tx, _) = watch::channel(false);
        g.sessions.insert(
            s.clone(),
            Entry {
                token: bytes,
                label: s.0.clone(),
                revoked: tx,
                connections: 0,
                calls: 0,
                last_call: None,
                prod_rows: false,
                actions: VecDeque::new(),
            },
        );
        g.generation += 1;
        Token(hex(&bytes))
    }

    /// The name toasts and the settings list use ("claude · acme").
    pub fn set_label(&self, s: &SessionId, label: impl Into<String>) {
        let mut g = self.lock();
        if let Some(e) = g.sessions.get_mut(s) {
            e.label = label.into();
            g.generation += 1;
        }
    }

    /// Forgets `s`: its token stops working and its connections close.
    pub fn revoke(&self, s: &SessionId) {
        let mut g = self.lock();
        if let Some(e) = g.sessions.remove(s) {
            let _ = e.revoked.send(true);
            g.generation += 1;
        }
    }

    /// Checks a hello's session and token, in constant time over the token bytes.
    pub fn verify(&self, session: &str, token: &str) -> Option<Admitted> {
        let given = unhex(token);
        let mut g = self.lock();
        let id = SessionId(session.to_owned());
        let e = g.sessions.get_mut(&id)?;
        let ok = given.as_ref().is_some_and(|b| ct_eq(b, &e.token));
        if !ok {
            return None;
        }
        e.connections += 1;
        let revoked = e.revoked.subscribe();
        g.generation += 1;
        Some(Admitted {
            session: id,
            revoked,
        })
    }

    /// Checks a one-shot hook's session and token in constant time without counting a persistent
    /// connection. Returns the verified session id and its current label.
    pub fn verify_hook(&self, session: &str, token: &str) -> Option<(SessionId, String)> {
        let given = unhex(token);
        let g = self.lock();
        let id = SessionId(session.to_owned());
        let e = g.sessions.get(&id)?;
        let ok = given.as_ref().is_some_and(|b| ct_eq(b, &e.token));
        ok.then(|| (id, e.label.clone()))
    }

    pub(crate) fn disconnected(&self, s: &SessionId) {
        let mut g = self.lock();
        if let Some(e) = g.sessions.get_mut(s) {
            e.connections = e.connections.saturating_sub(1);
            g.generation += 1;
        }
    }

    /// Counts a call on `s`.
    pub(crate) fn record_call(&self, s: &SessionId) {
        self.record_call_at(s, SystemTime::now());
    }

    /// Counts a call on `s` made at `at` (scenes give a fixed time).
    pub fn record_call_at(&self, s: &SessionId, at: SystemTime) {
        let mut g = self.lock();
        if let Some(e) = g.sessions.get_mut(s) {
            e.calls += 1;
            e.last_call = Some(at);
            g.generation += 1;
        }
    }

    /// Whether `s` may run another action tool at `now` (10 per 10 s), counting it if so.
    pub fn allow_action(&self, s: &SessionId, now: Instant) -> bool {
        let mut g = self.lock();
        let Some(e) = g.sessions.get_mut(s) else {
            return false;
        };
        while e
            .actions
            .front()
            .is_some_and(|t| now.duration_since(*t) >= ACTION_WINDOW)
        {
            e.actions.pop_front();
        }
        if e.actions.len() >= ACTIONS_PER_WINDOW {
            return false;
        }
        e.actions.push_back(now);
        true
    }

    /// The session inspector's "Share prod result rows" toggle.
    pub fn set_prod_rows(&self, s: &SessionId, on: bool) {
        let mut g = self.lock();
        if let Some(e) = g.sessions.get_mut(s) {
            e.prod_rows = on;
            g.generation += 1;
        }
    }

    pub fn prod_rows(&self, s: &SessionId) -> bool {
        self.lock().sessions.get(s).is_some_and(|e| e.prod_rows)
    }

    pub fn label(&self, s: &SessionId) -> String {
        self.lock()
            .sessions
            .get(s)
            .map_or_else(|| s.0.clone(), |e| e.label.clone())
    }

    /// Every session, sorted by id.
    pub fn list(&self) -> Vec<SessionInfo> {
        let g = self.lock();
        let mut out: Vec<SessionInfo> = g
            .sessions
            .iter()
            .map(|(id, e)| SessionInfo {
                id: id.clone(),
                label: e.label.clone(),
                connections: e.connections,
                calls: e.calls,
                last_call: e.last_call,
                prod_rows: e.prod_rows,
            })
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// Bumps on every change, so the UI redraws only when something moved.
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }
}

/// Constant time in the length of `b` (always 32 here): no early exit on the first mismatch.
fn ct_eq(a: &[u8], b: &[u8; 32]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn hex(b: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(char::from(DIGITS[usize::from(x >> 4)]));
        s.push(char::from(DIGITS[usize::from(x & 0xf)]));
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let b = s.as_bytes();
    (0..b.len())
        .step_by(2)
        .map(|i| {
            let hi = char::from(b[i]).to_digit(16)?;
            let lo = char::from(b[i + 1]).to_digit(16)?;
            u8::try_from(hi * 16 + lo).ok()
        })
        .collect()
}

/// A last-resort token source when the OS RNG fails: two clock- and address-seeded mixes.
/// Never expected to run; kept so `mint` never hands out a constant.
fn uuid_like() -> [u8; 32] {
    let t = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut out = [0u8; 32];
    let mut x = t ^ (std::ptr::from_ref(&out) as usize as u128);
    for b in &mut out {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = (x & 0xff) as u8;
    }
    out
}

/// The server's acknowledgement line for a valid `wb_hook` message.
pub const HOOK_OK_REPLY: &str = "{\"wb_hook_ok\": true}";

/// A parsed first line on `bridge.sock`: either a persistent MCP session hello or a one-shot
/// ephemeral hook notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Handshake {
    Mcp {
        session: String,
        token: String,
    },
    Hook {
        session: String,
        token: String,
        event: Box<HookEvent>,
    },
}

/// The nested hello line's shape (`{"wb_hello":{"v":1,"session":…,"token":…}}`).
#[derive(Deserialize)]
struct HelloLine {
    wb_hello: Hello,
}

#[derive(Deserialize)]
struct Hello {
    v: u32,
    session: String,
    token: String,
}

/// Flat hello line shape (`{"wb_hello":1,"session":…,"token":…}`).
#[derive(Deserialize)]
struct HelloLineFlat {
    wb_hello: u32,
    session: String,
    token: String,
}

/// Flat one-shot hook line shape (`{"wb_hook":1,"session":…,"token":…,"event":…}`).
#[derive(Deserialize)]
struct HookLineFlat {
    wb_hook: u32,
    session: String,
    token: String,
    event: HookEvent,
}

/// Nested one-shot hook line shape (`{"wb_hook":{"v":1,"session":…,"token":…,"event":…}}`).
#[derive(Deserialize)]
struct HookLineNested {
    wb_hook: HookBody,
}

#[derive(Deserialize)]
struct HookBody {
    v: u32,
    session: String,
    token: String,
    event: HookEvent,
}

/// The session and token of an MCP hello line, or `None` when it isn't one (or not version 1).
pub fn parse(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    if let Ok(h) = serde_json::from_str::<HelloLine>(trimmed) {
        return (h.wb_hello.v == 1).then_some((h.wb_hello.session, h.wb_hello.token));
    }
    if let Ok(h) = serde_json::from_str::<HelloLineFlat>(trimmed) {
        return (h.wb_hello == 1).then_some((h.session, h.token));
    }
    None
}

/// Parses either an MCP `wb_hello` or a one-shot `wb_hook` handshake line.
pub fn parse_handshake(line: &str) -> Option<Handshake> {
    if let Some((session, token)) = parse(line) {
        return Some(Handshake::Mcp { session, token });
    }
    let trimmed = line.trim();
    if let Ok(h) = serde_json::from_str::<HookLineFlat>(trimmed) {
        return (h.wb_hook == 1).then_some(Handshake::Hook {
            session: h.session,
            token: h.token,
            event: Box::new(h.event),
        });
    }
    if let Ok(h) = serde_json::from_str::<HookLineNested>(trimmed) {
        return (h.wb_hook.v == 1).then_some(Handshake::Hook {
            session: h.wb_hook.session,
            token: h.wb_hook.token,
            event: Box::new(h.wb_hook.event),
        });
    }
    None
}

/// The hello line for `session` and `token` (what `wb-bridge-stdio` sends).
pub fn line(session: &str, token: &str) -> String {
    serde_json::json!({ "wb_hello": { "v": 1, "session": session, "token": token } }).to_string()
}

/// The one-shot hook line for `session`, `token` and `event` (what `wb-bridge-hook` sends).
pub fn hook_line(session: &str, token: &str, event: &HookEvent) -> String {
    serde_json::json!({
        "wb_hook": 1,
        "session": session,
        "token": token,
        "event": event,
    })
    .to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn sid(s: &str) -> SessionId {
        SessionId(s.into())
    }

    #[test]
    fn minted_tokens_verify_and_are_distinct() {
        let t = SessionTokens::new();
        let a = t.mint(sid("a"));
        let b = t.mint(sid("b"));
        assert_eq!(a.expose().len(), 64);
        assert_ne!(a, b);
        assert!(t.verify("a", a.expose()).is_some());
        assert!(t.verify("a", b.expose()).is_none());
        assert!(t.verify("b", a.expose()).is_none());
        assert!(t.verify("c", a.expose()).is_none());
        assert!(t.verify("a", "zz").is_none());
        assert!(t.verify("a", &a.expose()[..62]).is_none());
        assert_eq!(format!("{a:?}"), "Token(<redacted>)");
    }

    #[test]
    fn revoking_fires_the_watch_and_stops_the_token() {
        let t = SessionTokens::new();
        let tok = t.mint(sid("a"));
        let adm = t.verify("a", tok.expose()).unwrap();
        assert!(!*adm.revoked.borrow());
        t.revoke(&sid("a"));
        assert!(*adm.revoked.borrow());
        assert!(t.verify("a", tok.expose()).is_none());
    }

    #[test]
    fn eleventh_action_in_ten_seconds_is_refused() {
        let t = SessionTokens::new();
        t.mint(sid("a"));
        let t0 = Instant::now();
        for i in 0..10 {
            assert!(t.allow_action(&sid("a"), t0 + Duration::from_millis(i * 100)));
        }
        assert!(!t.allow_action(&sid("a"), t0 + Duration::from_secs(5)));
        assert!(t.allow_action(&sid("a"), t0 + Duration::from_secs(10)));
    }

    #[test]
    fn hello_lines_round_trip() {
        let l = line("s1", "ab");
        assert_eq!(parse(&l), Some(("s1".into(), "ab".into())));
        assert_eq!(
            parse(r#"{"wb_hello":1,"session":"s1","token":"ab"}"#),
            Some(("s1".into(), "ab".into()))
        );
        assert_eq!(
            parse(r#"{"wb_hello":{"v":2,"session":"s","token":"t"}}"#),
            None
        );
        assert_eq!(parse(r#"{"wb_hello":2,"session":"s","token":"t"}"#), None);
        assert_eq!(parse(r#"{"jsonrpc":"2.0"}"#), None);
    }

    #[test]
    fn hook_lines_round_trip_and_reject_bad_version() {
        let ev = HookEvent::from_claude_hook_json(
            "PreToolUse",
            &serde_json::json!({
                "tool_name": "Bash",
                "tool_input": {"command": "chctl local status"},
                "timestamp_ms": 12345
            }),
            "claude-code",
        );
        let l = hook_line("s1", "ab", &ev);
        assert_eq!(
            parse_handshake(&l),
            Some(Handshake::Hook {
                session: "s1".into(),
                token: "ab".into(),
                event: Box::new(ev.clone()),
            })
        );
        assert_eq!(parse(&l), None);
        let bad = serde_json::json!({"wb_hook": 2, "session": "s1", "token": "ab", "event": ev})
            .to_string();
        assert_eq!(parse_handshake(&bad), None);
    }

    #[test]
    fn verify_hook_checks_token_without_bumping_connections() {
        let t = SessionTokens::new();
        let tok = t.mint(sid("a"));
        t.set_label(&sid("a"), "Claude Code · acme");
        let got = t.verify_hook("a", tok.expose());
        assert_eq!(got, Some((sid("a"), "Claude Code · acme".into())));
        assert_eq!(t.list()[0].connections, 0);
        assert_eq!(t.verify_hook("a", &"00".repeat(32)), None);
        t.revoke(&sid("a"));
        assert_eq!(t.verify_hook("a", tok.expose()), None);
    }
}
