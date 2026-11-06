//! `settings.toml`: preferences (WB-007). Unknown keys are kept and written back.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::paths::FileKind;
use super::versioned::Versioned;
use crate::Cadence;

/// `settings.toml`, version 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    /// The clickhousectl binary the person picked (WB-050); `None` searches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chctl_path: Option<PathBuf>,
    /// Result row cap (01-architecture "Query transport").
    pub default_row_limit: usize,
    pub polling: PollingSettings,
    /// Keys this build doesn't know, kept as they were.
    #[serde(flatten)]
    pub extra: toml::Table,
}

/// Refresh intervals while the window is focused, in seconds; unfocused ones are three times
/// longer (WB-006's cadence table).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PollingSettings {
    pub local_secs: f64,
    pub cloud_secs: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            version: Settings::CURRENT,
            chctl_path: None,
            default_row_limit: 100_000,
            polling: PollingSettings::default(),
            extra: toml::Table::new(),
        }
    }
}

impl Default for PollingSettings {
    fn default() -> Self {
        let c = Cadence::default();
        PollingSettings {
            local_secs: c.local,
            cloud_secs: c.cloud,
        }
    }
}

/// The least interval a setting may ask for; anything shorter (or not a number) is ignored.
pub const MIN_POLL_SECS: f64 = 1.0;

impl PollingSettings {
    /// The scheduler cadence these settings give: the defaults with the local and Cloud
    /// intervals (and their unfocused ones, ×3) replaced by valid settings.
    pub fn cadence(&self) -> Cadence {
        let mut c = Cadence::default();
        let ok = |v: f64| v.is_finite() && v >= MIN_POLL_SECS;
        if ok(self.local_secs) {
            c.local = self.local_secs;
            c.local_unfocused = self.local_secs * 3.0;
        }
        if ok(self.cloud_secs) {
            c.cloud = self.cloud_secs;
            c.cloud_unfocused = self.cloud_secs * 3.0;
        }
        c
    }
}

impl Versioned for Settings {
    const CURRENT: u32 = 1;
    const KIND: FileKind = FileKind::Settings;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polling_settings_become_the_cadence() {
        let c = PollingSettings {
            local_secs: 2.0,
            cloud_secs: 60.0,
        }
        .cadence();
        assert_eq!((c.local, c.local_unfocused), (2.0, 6.0));
        assert_eq!((c.cloud, c.cloud_unfocused), (60.0, 180.0));
        let bad = PollingSettings {
            local_secs: 0.0,
            cloud_secs: f64::NAN,
        };
        assert_eq!(bad.cadence(), Cadence::default());
        assert_eq!(PollingSettings::default().cadence(), Cadence::default());
    }
}
