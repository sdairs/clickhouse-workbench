//! Debouncing and coalescing of [`Derived`] refresh actions (WB-047).
//!
//! Each refresh key debounces with a 250 ms trailing window capped at a 1 s max wait using
//! [`AppTime`], so an agent's burst of commands produces a single refresh. While the window is
//! hidden, incoming items are still coalesced, nothing fires, and everything flushes in one pass
//! when visibility returns.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::Derived;
use crate::model::AppTime;
use crate::scheduler::{RefreshKind, Visibility};
use crate::target_id::TargetId;

/// Trailing debounce delay in seconds (250 ms).
pub const DEBOUNCE_TRAILING: f64 = 0.25;
/// Maximum wait before a sustained burst flushes in seconds (1 s).
pub const DEBOUNCE_MAX_WAIT: f64 = 1.0;

/// Coalescing key for a [`Derived`] action.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum DebounceKey {
    Refresh(RefreshKind),
    Boost(RefreshKind),
    Versions,
    AuthStatus,
    ContextChanged(PathBuf),
    SchemaCheck(TargetId),
    SchemaChanged(TargetId),
    PipesChanged(TargetId),
}

impl DebounceKey {
    fn of(d: &Derived) -> Self {
        match d {
            Derived::Refresh(k) => Self::Refresh(k.clone()),
            Derived::Boost(k, _) => Self::Boost(k.clone()),
            Derived::Versions => Self::Versions,
            Derived::AuthStatus => Self::AuthStatus,
            Derived::ContextChanged { project } => Self::ContextChanged(project.clone()),
            Derived::SchemaCheck(t) => Self::SchemaCheck(t.clone()),
            Derived::SchemaChanged { target, .. } => Self::SchemaChanged(target.clone()),
            Derived::PipesChanged { target } => Self::PipesChanged(target.clone()),
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    derived: Derived,
    due: AppTime,
    max_due: AppTime,
}

/// Trailing + max-wait debouncer over [`AppTime`].
#[derive(Clone, Debug)]
pub struct Debouncer {
    trailing: f64,
    max_wait: f64,
    hidden: bool,
    pending: BTreeMap<DebounceKey, Entry>,
}

impl Default for Debouncer {
    fn default() -> Self {
        Self::new()
    }
}

impl Debouncer {
    pub fn new() -> Self {
        Self::with_timings(DEBOUNCE_TRAILING, DEBOUNCE_MAX_WAIT)
    }

    pub fn with_timings(trailing: f64, max_wait: f64) -> Self {
        let trailing = trailing.max(0.0);
        let max_wait = max_wait.max(trailing);
        Self {
            trailing,
            max_wait,
            hidden: false,
            pending: BTreeMap::new(),
        }
    }

    /// Updates hidden state. While hidden, refreshes are held and coalesced; returning to visible
    /// makes every held entry due at `now` so they flush in one pass.
    pub fn set_hidden(&mut self, hidden: bool, now: AppTime) {
        if self.hidden && !hidden {
            for entry in self.pending.values_mut() {
                entry.due = now;
            }
        }
        self.hidden = hidden;
    }

    /// Convenience wrapper over [`Self::set_hidden`] taking WB-006's [`Visibility`].
    pub fn set_visibility(&mut self, visibility: Visibility, now: AppTime) {
        self.set_hidden(visibility == Visibility::Hidden, now);
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Pushes `d` at `now`, extending the trailing deadline up to the key's `max_due`.
    pub fn push(&mut self, d: Derived, now: AppTime) {
        let key = DebounceKey::of(&d);
        match self.pending.get_mut(&key) {
            Some(entry) => {
                entry.due = (now + self.trailing).min(entry.max_due);
                merge_derived(&mut entry.derived, d);
            }
            None => {
                let max_due = now + self.max_wait;
                let due = (now + self.trailing).min(max_due);
                self.pending.insert(
                    key,
                    Entry {
                        derived: d,
                        due,
                        max_due,
                    },
                );
            }
        }
    }

    /// Drains and returns all coalesced items due at or before `now`. Always empty while hidden.
    pub fn due(&mut self, now: AppTime) -> Vec<Derived> {
        if self.hidden {
            return Vec::new();
        }
        let ready: Vec<DebounceKey> = self
            .pending
            .iter()
            .filter(|(_, e)| e.due <= now)
            .map(|(k, _)| k.clone())
            .collect();
        let mut out = Vec::with_capacity(ready.len());
        for k in ready {
            if let Some(entry) = self.pending.remove(&k) {
                out.push(entry.derived);
            }
        }
        out
    }

    /// Earliest deadline across pending entries (for `tx.wake_after`). `None` when empty or hidden.
    pub fn next_wake(&self) -> Option<AppTime> {
        if self.hidden {
            return None;
        }
        self.pending.values().map(|e| e.due).reduce(f64::min)
    }
}

fn merge_derived(existing: &mut Derived, incoming: Derived) {
    match (existing, incoming) {
        (Derived::Boost(_, cur), Derived::Boost(_, next)) => {
            *cur = cur.max(next);
        }
        (
            Derived::SchemaChanged { databases: cur, .. },
            Derived::SchemaChanged {
                databases: next, ..
            },
        ) => {
            cur.extend(next);
            cur.sort();
            cur.dedup();
        }
        _ => {}
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn local_refresh() -> Derived {
        Derived::Refresh(RefreshKind::LocalProject(PathBuf::from("/fixture/acme")))
    }

    #[test]
    fn five_triggers_100ms_apart_produce_one_refresh_within_one_second() {
        let mut d = Debouncer::new();
        for i in 0..5 {
            let t = f64::from(i) * 0.1;
            d.push(local_refresh(), t);
            assert!(d.due(t).is_empty(), "held during burst at {t}");
        }
        // Last trigger was at 0.4 s -> due at 0.65 s (<= 1.0 s).
        let wake = d.next_wake().unwrap();
        assert!((wake - 0.65).abs() < 1e-9, "wake={wake}");
        assert!(d.due(0.64).is_empty());
        let fired = d.due(0.65);
        assert_eq!(fired, vec![local_refresh()]);
        assert_eq!(d.next_wake(), None);
    }

    #[test]
    fn sustained_burst_caps_at_one_second_max_wait() {
        let mut d = Debouncer::new();
        for i in 0..10 {
            let t = f64::from(i) * 0.1;
            d.push(local_refresh(), t);
            assert!(d.due(t).is_empty(), "not yet due at {t}");
        }
        // 10 triggers from 0.0 to 0.9 s: trailing would be 1.15 s, capped at 1.0 s!
        assert!((d.next_wake().unwrap() - 1.0).abs() < 1e-9);
        assert!(d.due(0.99).is_empty());
        assert_eq!(d.due(1.0), vec![local_refresh()]);
    }

    #[test]
    fn hidden_window_holds_refreshes_and_flushes_coalesced_on_focus() {
        let mut d = Debouncer::new();
        d.set_visibility(Visibility::Hidden, 0.0);
        let target = TargetId::LocalClickHouse {
            project: PathBuf::from("/fixture/acme"),
            name: "default".into(),
        };
        d.push(local_refresh(), 0.0);
        d.push(local_refresh(), 0.5);
        d.push(
            Derived::SchemaChanged {
                target: target.clone(),
                databases: vec!["analytics".into()],
            },
            1.0,
        );
        d.push(
            Derived::SchemaChanged {
                target: target.clone(),
                databases: vec!["staging".into(), "analytics".into()],
            },
            2.0,
        );
        // Even 100 s later while hidden, nothing wakes or fires.
        assert_eq!(d.next_wake(), None);
        assert!(d.due(100.0).is_empty());
        assert_eq!(d.len(), 2);

        // Returning to focus makes everything due immediately in one pass.
        d.set_visibility(Visibility::Focused, 101.0);
        assert_eq!(d.next_wake(), Some(101.0));
        let fired = d.due(101.0);
        assert_eq!(fired.len(), 2);
        assert!(fired.contains(&local_refresh()));
        assert!(fired.contains(&Derived::SchemaChanged {
            target,
            databases: vec!["analytics".into(), "staging".into()],
        }));
        assert!(d.is_empty());
    }
}
