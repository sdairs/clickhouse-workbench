//! Agent sessions started from the dock (WB-045), published for readers outside `wb-app`
//! (WB-046's activity timeline attributes chctl runs to them by `session`).
//!
//! The app upserts a session when its harness starts and stamps `ended` when it exits or its
//! tab closes; ended sessions stay listed so a timeline can still name them.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use uuid::Uuid;

/// One agent session: which harness, as which actor, where, and when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSessionInfo {
    /// The terminal session's id: `WB_SESSION_ID` and `CLICKHOUSECTL_SESSION` in its env.
    pub session: Uuid,
    /// The profile id (`claude-code`, `codex`, …).
    pub profile: String,
    /// `CLICKHOUSECTL_ACTOR` (`agent:claude-code`); empty for a shell, which sets none.
    pub actor: String,
    /// The session's cwd (the project it started in).
    pub project: PathBuf,
    /// The harness's pid while it runs.
    pub pid: Option<u32>,
    pub started: SystemTime,
    pub ended: Option<SystemTime>,
}

/// The shared registry. Cloning shares it.
#[derive(Clone, Debug, Default)]
pub struct AgentSessions {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Debug, Default)]
struct Inner {
    sessions: BTreeMap<Uuid, AgentSessionInfo>,
    generation: u64,
}

impl AgentSessions {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds `info`, or replaces the session with its id (a restart, a pid that landed).
    pub fn upsert(&self, info: AgentSessionInfo) {
        let mut g = self.lock();
        if g.sessions.get(&info.session) != Some(&info) {
            g.sessions.insert(info.session, info);
            g.generation += 1;
        }
    }

    /// Stamps `session` ended at `at` (once; later calls keep the first time).
    pub fn end(&self, session: Uuid, at: SystemTime) {
        let mut g = self.lock();
        if let Some(s) = g.sessions.get_mut(&session)
            && s.ended.is_none()
        {
            s.ended = Some(at);
            s.pid = None;
            g.generation += 1;
        }
    }

    pub fn get(&self, session: Uuid) -> Option<AgentSessionInfo> {
        self.lock().sessions.get(&session).cloned()
    }

    /// Every session, ordered by start time.
    pub fn list(&self) -> Vec<AgentSessionInfo> {
        let mut v: Vec<_> = self.lock().sessions.values().cloned().collect();
        v.sort_by_key(|s| (s.started, s.session));
        v
    }

    /// The sessions still running.
    pub fn live(&self) -> Vec<AgentSessionInfo> {
        self.list()
            .into_iter()
            .filter(|s| s.ended.is_none())
            .collect()
    }

    /// Moves on every change: readers re-read when it differs from what they saw.
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn info(n: u128, at: u64) -> AgentSessionInfo {
        AgentSessionInfo {
            session: Uuid::from_u128(n),
            profile: "claude-code".into(),
            actor: "agent:claude-code".into(),
            project: "/w/acme".into(),
            pid: Some(42),
            started: SystemTime::UNIX_EPOCH + Duration::from_secs(at),
            ended: None,
        }
    }

    #[test]
    fn upsert_end_and_list() {
        let r = AgentSessions::new();
        let g0 = r.generation();
        r.upsert(info(2, 20));
        r.upsert(info(1, 10));
        assert!(r.generation() > g0);
        let g1 = r.generation();
        // The same info again changes nothing.
        r.upsert(info(1, 10));
        assert_eq!(r.generation(), g1);
        let ids: Vec<u128> = r.list().iter().map(|s| s.session.as_u128()).collect();
        assert_eq!(ids, [1, 2]);
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(99);
        r.end(Uuid::from_u128(1), at);
        r.end(Uuid::from_u128(1), at + Duration::from_secs(1));
        let one = r.get(Uuid::from_u128(1)).map(|s| (s.ended, s.pid));
        assert_eq!(one, Some((Some(at), None)));
        assert_eq!(r.live().len(), 1);
        // Clones share the registry.
        let c = r.clone();
        c.upsert(info(3, 30));
        assert_eq!(r.list().len(), 3);
    }
}
