//! Query-side prod safety (WB-049, D-12): what a statement is ([`StatementClass`], from
//! `wb_query::sql_class`), a query tab's per-tab unlock ([`Unlock`]), and what a run may do
//! ([`check_run`]).
//!
//! | prod | tab | class | HTTP (settings) | Query API (no settings) |
//! | --- | --- | --- | --- | --- |
//! | no | — | `Destructive` | confirm (`Simple`) | confirm (`Simple`) |
//! | no | — | anything else | run | run |
//! | yes | any | `Read` | run, `readonly` while locked | run |
//! | yes | locked | not `Read` | warn, runs `readonly` (the server refuses) | needs unlock (blocked) |
//! | yes | unlocked | `Destructive` | confirm (`TypedName`) | confirm (`TypedName`) |
//! | yes | unlocked | other non-`Read` | warn, runs writable | warn, runs writable |
//!
//! The classifier is a warning aid, not a security boundary: `readonly=2` on the server is.

use crate::model::AppTime;

use super::Confirmation;

/// Which kind of write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WriteKind {
    /// Rows change: `INSERT`, `UPDATE`, `DELETE … WHERE`, `ALTER … UPDATE`, `OPTIMIZE`.
    Data,
    /// The catalog changes: `CREATE`, `ALTER` (other), `RENAME`, `EXCHANGE`, `ATTACH`, `MOVE`.
    Ddl,
}

/// What a statement does, by its first significant keyword (`wb_query::sql_class::classify`).
/// `Unknown` is treated as a write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StatementClass {
    Read,
    Write(WriteKind),
    /// Loses data or objects; the label names it (`"DROP TABLE"`, `"ALTER … DELETE"`).
    Destructive(&'static str),
    /// Server or session administration (`"SYSTEM"`, `"GRANT"`, `"SET"`).
    Admin(&'static str),
    Unknown,
}

impl StatementClass {
    /// Least to most severe: `Read`, data write, DDL, admin, unknown, destructive.
    pub fn severity(&self) -> u8 {
        match self {
            StatementClass::Read => 0,
            StatementClass::Write(WriteKind::Data) => 1,
            StatementClass::Write(WriteKind::Ddl) => 2,
            StatementClass::Admin(_) => 3,
            StatementClass::Unknown => 4,
            StatementClass::Destructive(_) => 5,
        }
    }

    /// The more severe of the two (the first on a tie).
    pub fn max(self, other: StatementClass) -> StatementClass {
        if other.severity() > self.severity() {
            other
        } else {
            self
        }
    }

    pub fn is_read(&self) -> bool {
        *self == StatementClass::Read
    }

    pub fn is_destructive(&self) -> bool {
        matches!(self, StatementClass::Destructive(_))
    }

    /// A short name for messages: the destructive or admin label, else the class.
    pub fn label(&self) -> &'static str {
        match self {
            StatementClass::Read => "read",
            StatementClass::Write(WriteKind::Data) => "data write",
            StatementClass::Write(WriteKind::Ddl) => "schema change",
            StatementClass::Destructive(l) | StatementClass::Admin(l) => l,
            StatementClass::Unknown => "unrecognised statement",
        }
    }
}

/// A query editor's frame: prod editors draw a red top edge and the lock chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    Normal,
    Danger,
}

/// The frame for a tab whose target is (or isn't) prod.
pub fn frame(prod: bool) -> Frame {
    if prod { Frame::Danger } else { Frame::Normal }
}

/// A query tab's write lock on a prod target. Never persisted: it ends when the tab closes, its
/// target changes, its target stops being prod, or the app quits.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Unlock {
    #[default]
    Locked,
    /// Writes allowed in this tab since `at`.
    Unlocked { at: AppTime },
}

impl Unlock {
    pub fn is_unlocked(&self) -> bool {
        matches!(self, Unlock::Unlocked { .. })
    }
}

/// What a run may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunVerdict {
    /// Run, with `readonly` on the request.
    Run { readonly: bool },
    /// Show the write warning first; "Run anyway" sends it with `readonly`.
    Warn {
        class: StatementClass,
        readonly: bool,
    },
    /// Blocked until the tab is unlocked (no transport setting can make it read-only).
    NeedsUnlock { class: StatementClass },
    /// WB-022's confirmation at `level` first; then it runs writable.
    NeedsConfirm {
        class: StatementClass,
        level: Confirmation,
    },
}

/// What a run of statements of (most severe) `class` may do on a target that is `prod` (from
/// `SafetyPolicy::is_prod`), in a tab with `unlock`, over a transport that can carry settings
/// (`HttpDirect`) or not (`ChctlQueryApi`, until CHG-07).
pub fn check_run(
    prod: bool,
    unlock: &Unlock,
    class: &StatementClass,
    transport_has_settings: bool,
) -> RunVerdict {
    let class = *class;
    if !prod {
        return match class {
            StatementClass::Destructive(_) => RunVerdict::NeedsConfirm {
                class,
                level: Confirmation::Simple,
            },
            _ => RunVerdict::Run { readonly: false },
        };
    }
    match (unlock.is_unlocked(), class) {
        (unlocked, StatementClass::Read) => RunVerdict::Run {
            readonly: !unlocked,
        },
        (true, StatementClass::Destructive(_)) => RunVerdict::NeedsConfirm {
            class,
            level: Confirmation::TypedName,
        },
        (true, _) => RunVerdict::Warn {
            class,
            readonly: false,
        },
        (false, _) if transport_has_settings => RunVerdict::Warn {
            class,
            readonly: true,
        },
        (false, _) => RunVerdict::NeedsUnlock { class },
    }
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
