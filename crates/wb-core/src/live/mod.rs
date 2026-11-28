//! Live refresh from the clickhousectl journal and filesystem events (WB-047, D-20, D-22).
//!
//! Turns most polling into targeted, debounced refreshes:
//! - [`watch::LiveRefresh`] watches the journal file's parent directory, each open project's
//!   `.clickhouse/` and `.clickhouse/servers/` metadata directories (strictly ignoring server
//!   data directories, lockfiles, and logs), and `~/.clickhouse/` for global version/auth state,
//!   falling back to [`WatchMode::Polling`] on watcher errors or rescan events.
//! - [`journal::JournalTail`] incrementally tails append-only JSONL logs (both CHG-02 journal
//!   entries and `clickhousectl 0.6.1`'s `debug-log` format), starting at EOF and handling partial
//!   lines, truncation, and inode rotation.
//! - [`mapping::derive`] is a pure function turning each [`LiveEvent`] into the narrowest
//!   [`Derived`] refresh actions, ignoring `actor.id == "app:workbench"`.
//! - [`debounce::Debouncer`] coalesces bursts with a 250 ms trailing window and 1 s max wait
//!   using [`AppTime`], holding refreshes while hidden and flushing in one pass on focus.
//! - [`fingerprint`] computes bounded per-database schema fingerprints with strict D-20
//!   production safety (never automatically querying `prod`-tagged or non-running targets).

pub mod debounce;
pub mod fingerprint;
pub mod journal;
pub mod mapping;
pub mod watch;

use std::path::PathBuf;

use tokio::sync::broadcast;

use crate::activity::JournalEntry;
use crate::model::AppTime;
use crate::scheduler::RefreshKind;
use crate::target_id::TargetId;

pub use debounce::{DEBOUNCE_MAX_WAIT, DEBOUNCE_TRAILING, Debouncer};
pub use fingerprint::{
    COLUMN_FINGERPRINT_MAX_TABLES, COLUMNS_FINGERPRINT_SQL, ColumnFingerprintRow,
    FINGERPRINT_BACKOFF_MAX_SECS, FINGERPRINT_BACKOFF_MIN_SECS, FINGERPRINT_CLOUD_SECS,
    FINGERPRINT_LOCAL_SECS, FINGERPRINT_REMOTE_SECS, FingerprintTracker, SchemaFingerprint,
    TABLES_FINGERPRINT_SQL, TableFingerprintRow, diff, is_eligible_for_auto_fingerprint,
};
pub use journal::{JournalTail, parse_journal_line};
pub use mapping::{CLOUD_BOOST_SECS, QUERY_LOG_FLUSH_DELAY_SECS, derive};
pub use watch::{LiveRefresh, is_server_metadata_file};

/// Which file under `~/.clickhouse/` changed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GlobalChange {
    /// `~/.clickhouse/default` or `~/.clickhouse/versions` changed.
    Versions,
    /// `~/.clickhouse/tokens.json` or `~/.clickhouse/credentials.json` changed.
    Auth,
}

/// Raw live-refresh triggers emitted by [`LiveRefresh`] (or fed in from WB-046 DDL ingest).
#[derive(Clone, Debug, PartialEq)]
pub enum LiveEvent {
    /// New entries appended to the journal (CHG-02 or `debug-log`).
    Journal(Vec<JournalEntry>),
    /// `<project>/.clickhouse/servers/*.json` (or `servers/` dir) changed.
    ProjectMeta(PathBuf),
    /// `<project>/.clickhouse/context.json` (`cloud use` org pin) changed.
    ProjectContext(PathBuf),
    /// A global file under `~/.clickhouse/` changed.
    GlobalMeta(GlobalChange),
    /// Credentials or token files changed (`~/.clickhouse/tokens.json`, `credentials.json`,
    /// or `<project>/.clickhouse/credentials.json`).
    Auth,
    /// WB-046 ingested DDL touching `databases` on `target`.
    DdlIngested {
        target: TargetId,
        databases: Vec<String>,
    },
    /// Watcher reported an error or dropped events (rescan flag) for `path`.
    Rescan(PathBuf),
}

/// Narrow refresh actions derived from a [`LiveEvent`].
#[derive(Clone, Debug, PartialEq)]
pub enum Derived {
    /// Immediately mark `RefreshKind` due on the scheduler.
    Refresh(RefreshKind),
    /// Boost `RefreshKind` for this many seconds (`now + duration`, typically 10 min for Cloud).
    Boost(RefreshKind, AppTime),
    /// Refresh installed/default local ClickHouse versions (WB-014).
    Versions,
    /// Refresh Cloud authentication status and resume Cloud polling (WB-016).
    AuthStatus,
    /// Re-read the project's pinned Cloud org from `.clickhouse/context.json` (`cloud use`).
    ContextChanged { project: PathBuf },
    /// Run a schema fingerprint check on `TargetId` (subject to D-20 eligibility) now and again
    /// after [`QUERY_LOG_FLUSH_DELAY_SECS`].
    SchemaCheck(TargetId),
    /// Notify schema consumers that specific databases changed on `target`.
    SchemaChanged {
        target: TargetId,
        databases: Vec<String>,
    },
    /// Notify ClickPipes/lineage consumers that pipes changed on `target`.
    PipesChanged { target: TargetId },
}

impl Derived {
    /// Converts bus-routed derived actions into a [`LiveBusEvent`].
    pub fn to_bus_event(&self) -> Option<LiveBusEvent> {
        match self {
            Derived::SchemaChanged { target, databases } => Some(LiveBusEvent::SchemaChanged {
                target: target.clone(),
                databases: databases.clone(),
            }),
            Derived::PipesChanged { target } => Some(LiveBusEvent::PipesChanged {
                target: target.clone(),
            }),
            Derived::ContextChanged { project } => Some(LiveBusEvent::ContextChanged {
                project: project.clone(),
            }),
            Derived::AuthStatus => Some(LiveBusEvent::AuthChanged),
            Derived::Versions => Some(LiveBusEvent::VersionsChanged),
            Derived::Refresh(_) | Derived::Boost(_, _) | Derived::SchemaCheck(_) => None,
        }
    }
}

/// How one watched path is currently monitored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchMode {
    /// OS filesystem notifications are active.
    Events,
    /// Fell back to polling, with a human-readable reason.
    Polling(String),
    /// The watched resource does not exist (e.g. CHG-02 journal absent).
    NotAvailable,
}

/// Per-path status surfaced in `live/indicator` and Settings › Live refresh.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchStatus {
    pub path: PathBuf,
    pub mode: WatchMode,
}

/// Broadcast events published for downstream features (schema tree, table viewer, lineage,
/// autocomplete, auth, versions, project context).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveBusEvent {
    SchemaChanged {
        target: TargetId,
        databases: Vec<String>,
    },
    PipesChanged {
        target: TargetId,
    },
    ContextChanged {
        project: PathBuf,
    },
    AuthChanged,
    VersionsChanged,
}

/// Broadcast bus carrying [`LiveBusEvent`]s to any number of subscribers.
#[derive(Clone, Debug)]
pub struct LiveBus {
    tx: broadcast::Sender<LiveBusEvent>,
}

impl Default for LiveBus {
    fn default() -> Self {
        Self::new(256)
    }
}

impl LiveBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(1));
        Self { tx }
    }

    /// Publishes `event` to all current subscribers; returns how many received it.
    pub fn publish(&self, event: LiveBusEvent) -> usize {
        self.tx.send(event).unwrap_or(0)
    }

    /// Subscribes to future [`LiveBusEvent`]s.
    pub fn subscribe(&self) -> broadcast::Receiver<LiveBusEvent> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn live_bus_broadcasts_and_derived_maps_to_bus_events() {
        let bus = LiveBus::default();
        let mut rx1 = bus.subscribe();
        let mut rx2 = bus.subscribe();

        let target = TargetId::LocalClickHouse {
            project: PathBuf::from("/fixture/acme"),
            name: "default".into(),
        };
        let derived = Derived::SchemaChanged {
            target: target.clone(),
            databases: vec!["analytics".into()],
        };
        let event = derived.to_bus_event().unwrap();
        assert_eq!(bus.publish(event.clone()), 2);
        assert_eq!(rx1.try_recv().unwrap(), event);
        assert_eq!(rx2.try_recv().unwrap(), event);

        assert_eq!(
            Derived::ContextChanged {
                project: PathBuf::from("/fixture/acme")
            }
            .to_bus_event(),
            Some(LiveBusEvent::ContextChanged {
                project: PathBuf::from("/fixture/acme")
            })
        );
        assert_eq!(
            Derived::PipesChanged {
                target: target.clone()
            }
            .to_bus_event(),
            Some(LiveBusEvent::PipesChanged { target })
        );
        assert_eq!(
            Derived::AuthStatus.to_bus_event(),
            Some(LiveBusEvent::AuthChanged)
        );
        assert_eq!(
            Derived::Versions.to_bus_event(),
            Some(LiveBusEvent::VersionsChanged)
        );
        assert_eq!(
            Derived::Refresh(RefreshKind::LocalGlobal).to_bus_event(),
            None
        );
    }
}
