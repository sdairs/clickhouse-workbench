//! The timeline's filters: actor ∧ session ∧ target ∧ kind ∧ failed ∧ text. An empty set means
//! "any". Children (DDL under a `local client` run) are judged with their parent: a parent passes
//! when it or one of its children does.

use std::collections::BTreeSet;

use super::{ActivityEvent, ActivityKind, SessionId, SourceKind};
use crate::TargetId;

/// The actor chips.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ActorClass {
    You,
    Agent,
    Workbench,
    CloudConsole,
    CloudSystem,
    ApiKey,
    Unknown,
}

impl ActorClass {
    pub const ALL: [ActorClass; 7] = [
        ActorClass::You,
        ActorClass::Agent,
        ActorClass::Workbench,
        ActorClass::CloudConsole,
        ActorClass::CloudSystem,
        ActorClass::ApiKey,
        ActorClass::Unknown,
    ];

    /// The element-key part.
    pub fn key(self) -> &'static str {
        match self {
            ActorClass::You => "you",
            ActorClass::Agent => "agent",
            ActorClass::Workbench => "workbench",
            ActorClass::CloudConsole => "cloud-console",
            ActorClass::CloudSystem => "cloud-system",
            ActorClass::ApiKey => "api-key",
            ActorClass::Unknown => "unknown",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ActorClass::You => "You",
            ActorClass::Agent => "Agent",
            ActorClass::Workbench => "Workbench",
            ActorClass::CloudConsole => "Cloud console",
            ActorClass::CloudSystem => "Cloud system",
            ActorClass::ApiKey => "API key",
            ActorClass::Unknown => "Unknown",
        }
    }
}

/// What the timeline shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActivityFilter {
    pub actors: BTreeSet<ActorClass>,
    /// Agent sessions: when any is chosen, only their events.
    pub sessions: BTreeSet<SessionId>,
    pub target: Option<TargetId>,
    pub kinds: BTreeSet<ActivityKind>,
    /// Failed DDL statements (the DDL read also asks for them).
    pub include_failed: bool,
    /// Case-insensitive, over the summary, the SQL and the actor.
    pub text: String,
}

impl ActivityFilter {
    pub fn is_empty(&self) -> bool {
        self.actors.is_empty()
            && self.sessions.is_empty()
            && self.target.is_none()
            && self.kinds.is_empty()
            && self.text.trim().is_empty()
    }

    /// Whether `e` alone passes.
    pub fn matches_one(&self, e: &ActivityEvent) -> bool {
        if !self.actors.is_empty() && !self.actors.contains(&e.actor.class()) {
            return false;
        }
        if !self.sessions.is_empty() && !e.session.is_some_and(|s| self.sessions.contains(&s)) {
            return false;
        }
        if let Some(t) = &self.target
            && e.target.as_ref() != Some(t)
        {
            return false;
        }
        if !self.kinds.is_empty() && !self.kinds.contains(&e.kind) {
            return false;
        }
        let ddl_only = e.sources.iter().all(|r| r.kind() == SourceKind::QueryLog);
        if !self.include_failed && ddl_only && e.outcome.failed() {
            return false;
        }
        let needle = self.text.trim().to_lowercase();
        if !needle.is_empty() {
            let hay = format!(
                "{}\n{}\n{}",
                e.summary,
                e.sql().unwrap_or_default(),
                e.actor.label()
            )
            .to_lowercase();
            if !hay.contains(&needle) {
                return false;
            }
        }
        true
    }

    /// Whether `e` (with its `children`) passes.
    pub fn matches(&self, e: &ActivityEvent, children: &[&ActivityEvent]) -> bool {
        self.matches_one(e) || children.iter().any(|c| self.matches_one(c))
    }
}
