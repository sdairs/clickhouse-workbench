//! What is due (WB-046 "Sources"): the journal every 10 s, each org's Cloud activity every 60 s
//! while the window is visible (and at once when the Activity tab opens), and each *running*
//! ClickHouse target's DDL every 15 s. The first read of a source goes back
//! [`Poller::days`] days; later reads start at its watermark.
//!
//! - DDL is read only from running, non-prod ClickHouse targets (D-20): `prod`-tagged targets
//!   and idle, stopped, or awaking Cloud services are never background-polled for
//!   `system.query_log` DDL (a query would load production or wake an idle service).
//! - A failed read backs off to 5 min; a good one returns to the normal cadence.
//! - A Cloud org that answered exit 4 is held until [`Poller::auth_changed`]: a background poll
//!   never starts the auth flow.

use std::collections::BTreeMap;

use super::{DAY, FIRST_LOAD_DAYS, SECOND, Ts, Watermark};
use crate::{Engine, Location, Status, TargetId};

pub const JOURNAL_EVERY: Ts = 10 * SECOND;
pub const CLOUD_EVERY: Ts = 60 * SECOND;
pub const DDL_EVERY: Ts = 15 * SECOND;
pub const BACKOFF: Ts = 300 * SECOND;

/// One source instance's schedule.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Slot {
    /// The newest time read so far.
    pub watermark: Option<Watermark>,
    /// When it is next due (`None`: now).
    pub next: Option<Ts>,
    pub busy: bool,
    pub failures: u32,
    /// Exit 4: not polled until auth changes.
    pub held: bool,
}

impl Slot {
    fn due(&self, now: Ts) -> bool {
        !self.busy && !self.held && self.next.is_none_or(|n| now >= n)
    }

    fn since(&self, now: Ts, days: u32) -> Ts {
        self.watermark.unwrap_or(now - i64::from(days) * DAY)
    }

    fn landed(&mut self, now: Ts, every: Ts, result: Result<Option<Ts>, bool>) {
        self.busy = false;
        match result {
            Ok(newest) => {
                self.failures = 0;
                if let Some(t) = newest {
                    self.watermark = Some(self.watermark.map_or(t, |w| w.max(t)));
                }
                self.next = Some(now + every);
            }
            Err(auth) => {
                self.failures += 1;
                self.held = auth;
                self.next = Some(now + BACKOFF);
            }
        }
    }
}

/// A target as the DDL schedule sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetView {
    pub id: TargetId,
    pub kind: Engine,
    pub status: Status,
    pub location: Location,
    pub is_prod: bool,
}

impl TargetView {
    /// Running, non-prod ClickHouse only (D-20): never a `prod`-tagged target and never an idle,
    /// stopped, starting, or awaking service.
    pub fn eligible_for_background_ddl(&self) -> bool {
        self.kind == Engine::ClickHouse && self.status == Status::Running && !self.is_prod
    }

    /// Alias for [`Self::eligible_for_background_ddl`].
    pub fn eligible(&self) -> bool {
        self.eligible_for_background_ddl()
    }
}

#[derive(Clone, Debug)]
pub struct Poller {
    pub journal: Slot,
    pub cloud: BTreeMap<String, Slot>,
    pub ddl: BTreeMap<TargetId, Slot>,
    /// How far back a first read goes.
    pub days: u32,
}

impl Default for Poller {
    fn default() -> Self {
        Poller {
            journal: Slot::default(),
            cloud: BTreeMap::new(),
            ddl: BTreeMap::new(),
            days: FIRST_LOAD_DAYS,
        }
    }
}

impl Poller {
    /// Whether the journal is due; marks it busy.
    pub fn due_journal(&mut self, now: Ts) -> bool {
        let due = self.journal.due(now);
        if due {
            self.journal.busy = true;
        }
        due
    }

    pub fn landed_journal(&mut self, now: Ts) {
        self.journal.landed(now, JOURNAL_EVERY, Ok(None));
    }

    /// Orgs whose Cloud activity is due, with the time to read from; marks them busy. Nothing
    /// while the window is hidden.
    pub fn due_cloud(&mut self, now: Ts, orgs: &[String], visible: bool) -> Vec<(String, Ts)> {
        self.cloud.retain(|o, _| orgs.contains(o));
        if !visible {
            return Vec::new();
        }
        let days = self.days;
        orgs.iter()
            .filter_map(|o| {
                let slot = self.cloud.entry(o.clone()).or_default();
                slot.due(now).then(|| {
                    slot.busy = true;
                    (o.clone(), slot.since(now, days))
                })
            })
            .collect()
    }

    /// A Cloud read landed: `Ok(newest createdAt)` or `Err(exit 4?)`.
    pub fn landed_cloud(&mut self, org: &str, now: Ts, result: Result<Option<Ts>, bool>) {
        self.cloud
            .entry(org.to_owned())
            .or_default()
            .landed(now, CLOUD_EVERY, result);
        // The first read covered the whole window even when it was empty.
        if let Some(s) = self.cloud.get_mut(org)
            && s.watermark.is_none()
            && s.failures == 0
        {
            s.watermark = Some(now - i64::from(self.days) * DAY);
        }
    }

    /// Makes every org due now (the Activity tab opened).
    pub fn cloud_now(&mut self) {
        for s in self.cloud.values_mut() {
            if s.failures == 0 {
                s.next = None;
            }
        }
    }

    /// Releases orgs held by exit 4 (a login, a key, a check that came back usable).
    pub fn auth_changed(&mut self) {
        for s in self.cloud.values_mut() {
            if s.held {
                s.held = false;
                s.next = None;
            }
        }
    }

    /// Targets whose DDL read is due, with the time to read from; marks them busy. Only running,
    /// non-prod ClickHouse targets are ever returned (D-20).
    pub fn due_ddl(&mut self, now: Ts, targets: &[TargetView]) -> Vec<(TargetId, Ts)> {
        self.ddl.retain(|t, _| targets.iter().any(|v| &v.id == t));
        let days = self.days;
        targets
            .iter()
            .filter(|v| v.eligible_for_background_ddl())
            .filter_map(|v| {
                let slot = self.ddl.entry(v.id.clone()).or_default();
                slot.due(now).then(|| {
                    slot.busy = true;
                    (v.id.clone(), slot.since(now, days))
                })
            })
            .collect()
    }

    /// A DDL read landed: `Ok(newest event time)` or `Err(())`.
    pub fn landed_ddl(&mut self, t: &TargetId, now: Ts, result: Result<Option<Ts>, ()>) {
        let days = self.days;
        let slot = self.ddl.entry(t.clone()).or_default();
        let ok = result.is_ok();
        slot.landed(now, DDL_EVERY, result.map_err(|()| false));
        if ok && slot.watermark.is_none() {
            slot.watermark = Some(now - i64::from(days) * DAY);
        }
    }

    /// A DDL read that was due but not sent (no direct connection): back off, no failure.
    pub fn skipped_ddl(&mut self, t: &TargetId, now: Ts) {
        let slot = self.ddl.entry(t.clone()).or_default();
        slot.busy = false;
        slot.next = Some(now + BACKOFF);
    }

    /// Forgets every watermark (a wider first load, or "Include failed" turned on): everything
    /// is read again from `days` back.
    pub fn reset(&mut self, days: u32) {
        self.days = days;
        self.journal = Slot::default();
        for s in self.cloud.values_mut() {
            *s = Slot {
                held: s.held,
                ..Slot::default()
            };
        }
        for s in self.ddl.values_mut() {
            *s = Slot::default();
        }
    }

    /// Only the DDL watermarks (the failed-statement filter changed).
    pub fn reset_ddl(&mut self) {
        for s in self.ddl.values_mut() {
            *s = Slot {
                busy: s.busy,
                ..Slot::default()
            };
        }
    }

    /// The earliest time something becomes due, for the next wake.
    pub fn next_due(&self) -> Option<Ts> {
        std::iter::once(&self.journal)
            .chain(self.cloud.values())
            .chain(self.ddl.values())
            .filter(|s| !s.busy && !s.held)
            .filter_map(|s| s.next)
            .min()
    }
}
