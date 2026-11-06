//! Probe health (WB-021): failure classes, [`HealthState`], WB-021's status table, the backoff,
//! the [`ProbeScheduler`] and the texts rows and the inspector show.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use uuid::Uuid;

use crate::model::Status;
use crate::scheduler::Visibility;

use super::{BACKOFF_CAP, MAX_IN_FLIGHT, PROBE_INTERVAL};

/// Why a probe failed, from WB-024's `QueryError` variant (never from message text).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeFailure {
    /// The connection could not be made (DNS, refused, network).
    Connect,
    /// The TLS handshake failed on an untrusted certificate.
    Tls,
    Timeout,
    /// Code 516, or HTTP 401/403.
    Auth,
    /// Any other server exception.
    Server {
        code: i32,
    },
    /// A bad CA file, an undecodable answer, or anything else.
    Other,
}

impl ProbeFailure {
    /// The class as the UI names it.
    pub fn label(&self) -> String {
        match self {
            ProbeFailure::Connect => "connection failed".into(),
            ProbeFailure::Tls => "TLS handshake failed".into(),
            ProbeFailure::Timeout => "timed out".into(),
            ProbeFailure::Auth => "authentication failed".into(),
            ProbeFailure::Server { code } => format!("server error {code}"),
            ProbeFailure::Other => "probe failed".into(),
        }
    }
}

/// What the last probes found.
#[derive(Clone, Debug, PartialEq)]
pub enum HealthState {
    Unknown,
    Ok {
        version: String,
        uptime: Duration,
        at: SystemTime,
    },
    Failing {
        class: ProbeFailure,
        message: String,
        consecutive: u32,
        last_seen: Option<SystemTime>,
        /// The version the last good probe found, kept while one failure is forgiven.
        version: Option<String>,
    },
}

impl HealthState {
    /// The state after one more probe.
    pub fn after(
        &self,
        result: Result<(String, Duration), (ProbeFailure, String)>,
        now: SystemTime,
    ) -> HealthState {
        match result {
            Ok((version, uptime)) => HealthState::Ok {
                version,
                uptime,
                at: now,
            },
            Err((class, message)) => {
                let (consecutive, last_seen, version) = match self {
                    HealthState::Unknown => (1, None, None),
                    HealthState::Ok { version, at, .. } => (1, Some(*at), Some(version.clone())),
                    HealthState::Failing {
                        consecutive,
                        last_seen,
                        version,
                        ..
                    } => (consecutive.saturating_add(1), *last_seen, version.clone()),
                };
                HealthState::Failing {
                    class,
                    message,
                    consecutive,
                    last_seen,
                    version,
                }
            }
        }
    }

    /// One failure after a success: still shown running, with a faint "retrying".
    pub fn retrying(&self) -> bool {
        matches!(
            self,
            HealthState::Failing {
                consecutive: 1,
                last_seen: Some(_),
                class,
                ..
            } if *class != ProbeFailure::Auth
        )
    }
}

/// The status a remote shows (WB-021's table): not probed → Unknown; ok → Running; one failure
/// after a success → Running; authentication failed → Failed; two failures in a row, or never
/// reached → Unreachable.
pub fn status_for(h: &HealthState) -> Status {
    match h {
        HealthState::Unknown => Status::Unknown,
        HealthState::Ok { .. } => Status::Running,
        HealthState::Failing {
            class: ProbeFailure::Auth,
            ..
        } => Status::Failed,
        HealthState::Failing {
            consecutive: 1,
            last_seen: Some(_),
            ..
        } => Status::Running,
        HealthState::Failing { .. } => Status::Unreachable,
    }
}

/// How long until the next probe: 30 s while healthy (or not probed), then 30, 60, 120, 240 s
/// after 1, 2, 3, 4 failures in a row, capped at 300 s.
pub fn next_probe_delay(h: &HealthState) -> Duration {
    match h {
        HealthState::Failing { consecutive, .. } if *consecutive > 1 => {
            let exp = (consecutive - 1).min(16);
            PROBE_INTERVAL.saturating_mul(1 << exp).min(BACKOFF_CAP)
        }
        _ => PROBE_INTERVAL,
    }
}

#[derive(Clone, Debug)]
struct ProbeEntry {
    health: HealthState,
    /// `None`: due now.
    due: Option<SystemTime>,
    in_flight: bool,
    last_probe: Option<SystemTime>,
}

/// When each remote is probed: sans-IO, stepped with an explicit clock. At most
/// [`MAX_IN_FLIGHT`] probes run at once; nothing is due while the window is hidden; coming back
/// from hidden, focusing the window and Retry make probes due at once.
#[derive(Clone, Debug)]
pub struct ProbeScheduler {
    entries: BTreeMap<Uuid, ProbeEntry>,
    visibility: Visibility,
    max_in_flight: usize,
}

impl Default for ProbeScheduler {
    fn default() -> Self {
        ProbeScheduler {
            entries: BTreeMap::new(),
            visibility: Visibility::Focused,
            max_in_flight: MAX_IN_FLIGHT,
        }
    }
}

impl ProbeScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts probing `id`; a new remote is due at once.
    pub fn watch(&mut self, id: Uuid) {
        self.entries.entry(id).or_insert(ProbeEntry {
            health: HealthState::Unknown,
            due: None,
            in_flight: false,
            last_probe: None,
        });
    }

    pub fn unwatch(&mut self, id: Uuid) {
        self.entries.remove(&id);
    }

    pub fn is_watched(&self, id: Uuid) -> bool {
        self.entries.contains_key(&id)
    }

    pub fn watched(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.entries.keys().copied()
    }

    pub fn health(&self, id: Uuid) -> &HealthState {
        self.entries
            .get(&id)
            .map_or(&HealthState::Unknown, |e| &e.health)
    }

    /// Sets a health directly (scenes, and restoring state).
    pub fn set_health(&mut self, id: Uuid, h: HealthState, now: SystemTime) {
        self.watch(id);
        if let Some(e) = self.entries.get_mut(&id) {
            e.due = Some(now + next_probe_delay(&h));
            e.health = h;
            e.last_probe = Some(now);
        }
    }

    pub fn last_probe(&self, id: Uuid) -> Option<SystemTime> {
        self.entries.get(&id).and_then(|e| e.last_probe)
    }

    pub fn is_in_flight(&self, id: Uuid) -> bool {
        self.entries.get(&id).is_some_and(|e| e.in_flight)
    }

    pub fn in_flight(&self) -> usize {
        self.entries.values().filter(|e| e.in_flight).count()
    }

    pub fn visibility(&self) -> Visibility {
        self.visibility
    }

    /// Hidden pauses probing; coming back makes every remote due at once.
    pub fn set_visibility(&mut self, v: Visibility) {
        if self.visibility == Visibility::Hidden && v != Visibility::Hidden {
            self.all_due();
        }
        self.visibility = v;
    }

    /// The window gained focus: every remote probes.
    pub fn focused(&mut self) {
        self.all_due();
    }

    fn all_due(&mut self) {
        for e in self.entries.values_mut() {
            e.due = None;
        }
    }

    /// Retry: probe `id` now, whatever its backoff.
    pub fn retry(&mut self, id: Uuid) {
        if let Some(e) = self.entries.get_mut(&id) {
            e.due = None;
        }
    }

    /// The remotes to probe now, most overdue first, up to the free in-flight slots. They are now
    /// in flight.
    pub fn due(&mut self, now: SystemTime) -> Vec<Uuid> {
        if self.visibility == Visibility::Hidden {
            return Vec::new();
        }
        let free = self.max_in_flight.saturating_sub(self.in_flight());
        let mut due: Vec<(Option<SystemTime>, Uuid)> = self
            .entries
            .iter()
            .filter(|(_, e)| !e.in_flight && e.due.is_none_or(|d| d <= now))
            .map(|(id, e)| (e.due, *id))
            .collect();
        due.sort();
        due.truncate(free);
        let ids: Vec<Uuid> = due.into_iter().map(|(_, id)| id).collect();
        for id in &ids {
            if let Some(e) = self.entries.get_mut(id) {
                e.in_flight = true;
            }
        }
        ids
    }

    /// A probe of `id` finished. Returns whether its health changed.
    pub fn completed(
        &mut self,
        id: Uuid,
        result: Result<(String, Duration), (ProbeFailure, String)>,
        now: SystemTime,
    ) -> bool {
        let Some(e) = self.entries.get_mut(&id) else {
            return false; // deleted while in flight
        };
        let next = e.health.after(result, now);
        let changed = next != e.health;
        e.in_flight = false;
        e.last_probe = Some(now);
        e.due = Some(now + next_probe_delay(&next));
        e.health = next;
        changed
    }

    /// How long until a probe is due (zero when one is due now); `None` when hidden or idle.
    pub fn next_wake(&self, now: SystemTime) -> Option<Duration> {
        // Hidden, or every slot taken: a landing probe wakes the app instead.
        if self.visibility == Visibility::Hidden || self.in_flight() >= self.max_in_flight {
            return None;
        }
        self.entries
            .values()
            .filter(|e| !e.in_flight)
            .map(|e| {
                e.due.map_or(Duration::ZERO, |d| {
                    d.duration_since(now).unwrap_or_default()
                })
            })
            .min()
    }
}

/// "3 d 3 h", "4 h 12 min", "12 min", "40 s".
pub fn uptime_text(d: Duration) -> String {
    let s = d.as_secs();
    let (days, hours, mins) = (s / 86_400, (s / 3600) % 24, (s / 60) % 60);
    match s {
        86_400.. => format!("{days} d {hours} h"),
        3600.. => format!("{hours} h {mins} min"),
        60.. => format!("{mins} min"),
        _ => format!("{s} s"),
    }
}

/// "40s", "3m", "2h", "5d": how long ago, for row details.
pub fn age_text(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        86_400.. => format!("{}d", s / 86_400),
        3600.. => format!("{}h", s / 3600),
        60.. => format!("{}m", s / 60),
        _ => format!("{s}s"),
    }
}

/// `24.12.3.47` → `24.12`.
pub fn short_version(v: &str) -> String {
    let mut parts = v.split('.');
    match (parts.next(), parts.next()) {
        (Some(a), Some(b)) => format!("{a}.{b}"),
        _ => v.to_owned(),
    }
}

/// The row detail of WB-021's table, as of `now`.
pub fn row_detail(h: &HealthState, now: SystemTime) -> String {
    let ago = |t: SystemTime| age_text(now.duration_since(t).unwrap_or_default());
    match h {
        HealthState::Unknown => String::new(),
        HealthState::Ok { version, .. } => short_version(version),
        HealthState::Failing {
            class: ProbeFailure::Auth,
            ..
        } => "auth failed".into(),
        h @ HealthState::Failing { version, .. } if h.retrying() => {
            version.as_deref().map(short_version).unwrap_or_default()
        }
        HealthState::Failing {
            last_seen: Some(t), ..
        } => format!("unreachable · {}", ago(*t)),
        HealthState::Failing { .. } => "never reached".into(),
    }
}
