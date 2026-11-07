//! The Fleet's filters: Location, Environment and Search. They narrow the cards' rows (and hide
//! cards left with none), never the attention strip. Kept in `workspace.json`'s `extra.fleet`
//! ([`save_to`], [`restore`]; `persist.rs` calls both), saved as soon as one changes.

use rune::{El, Tx, el, row};
use rune_kit::{Button, ButtonVariant, ControlSize, Select, TextInput};
use serde::{Deserialize, Serialize};
use wb_core::persist::WorkspaceFile;
use wb_core::{EnvTag, EnvTags, Location, Target};

use crate::feature::ViewCtx;
use crate::state::AppState;

/// `workspace.json`'s `extra` key.
pub const EXTRA_KEY: &str = "fleet";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocationFilter {
    #[default]
    All,
    Local,
    Cloud,
    Remote,
}

impl LocationFilter {
    pub const ALL: [LocationFilter; 4] = [Self::All, Self::Local, Self::Cloud, Self::Remote];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Local => "Local",
            Self::Cloud => "Cloud",
            Self::Remote => "Remote",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvFilter {
    #[default]
    Any,
    Prod,
    Staging,
    Test,
    Dev,
    Untagged,
    /// Untagged targets WB-022 suggests `prod` for (attention item 11's "show them").
    SuggestedProd,
}

impl EnvFilter {
    pub const ALL: [EnvFilter; 7] = [
        Self::Any,
        Self::Prod,
        Self::Staging,
        Self::Test,
        Self::Dev,
        Self::Untagged,
        Self::SuggestedProd,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Any env",
            Self::Prod => "prod",
            Self::Staging => "staging",
            Self::Test => "test",
            Self::Dev => "dev",
            Self::Untagged => "untagged",
            Self::SuggestedProd => "prod? (untagged)",
        }
    }

    /// Whether `t` passes (`tags` for the suggestion filter).
    pub fn matches(self, t: &Target, tags: &EnvTags) -> bool {
        match self {
            Self::Any => true,
            Self::Prod => t.env == Some(EnvTag::Prod),
            Self::Staging => t.env == Some(EnvTag::Staging),
            Self::Test => t.env == Some(EnvTag::Test),
            Self::Dev => t.env == Some(EnvTag::Dev),
            Self::Untagged => t.env.is_none(),
            Self::SuggestedProd => {
                t.env.is_none() && tags.suggestion(t).is_some_and(|sg| sg.tag == EnvTag::Prod)
            }
        }
    }
}

/// The three filters, as `workspace.json` keeps them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filters {
    #[serde(default)]
    pub location: LocationFilter,
    #[serde(default)]
    pub env: EnvFilter,
    #[serde(default)]
    pub search: String,
}

impl Filters {
    /// No filter narrows anything.
    pub fn is_clear(&self) -> bool {
        self.location == LocationFilter::All
            && self.env == EnvFilter::Any
            && self.search.trim().is_empty()
    }

    /// Whether a card of this location is shown at all.
    pub fn shows_location(&self, l: LocationFilter) -> bool {
        self.location == LocationFilter::All || self.location == l
    }

    /// Whether the env or search filter narrows rows (a card left with none is hidden).
    pub fn narrows_rows(&self) -> bool {
        self.env != EnvFilter::Any || !self.search.trim().is_empty()
    }

    /// Whether `t` passes Environment and Search. `place` is its card's project display, org
    /// name or group: Search matches it as well as the name, case-insensitively.
    pub fn matches(&self, t: &Target, place: &str, tags: &EnvTags) -> bool {
        if !self.env.matches(t, tags) {
            return false;
        }
        let q = self.search.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        let group = match &t.location {
            Location::Remote { group } => group.as_str(),
            _ => "",
        };
        [t.display_name.as_str(), place, group]
            .iter()
            .any(|h| h.to_lowercase().contains(&q))
    }
}

/// Reads the filters from `workspace.json` (`persist::start`).
pub fn restore(s: &mut AppState, ws: &WorkspaceFile) {
    if let Some(f) = ws
        .extra
        .get(EXTRA_KEY)
        .and_then(|v| serde_json::from_value::<Filters>(v.clone()).ok())
    {
        s.fleet.search.replace_text(&f.search);
        s.fleet.filters = f;
    }
}

/// Writes the filters into `ws.extra` (`persist::save_workspace`).
pub fn save_to(st: &super::State, ws: &mut WorkspaceFile) {
    if let Ok(v) = serde_json::to_value(&st.filters) {
        ws.extra.insert(EXTRA_KEY.to_owned(), v);
    }
}

/// Changes the filters with `f`, closes any open select and saves.
pub fn set(s: &mut AppState, f: impl FnOnce(&mut Filters)) {
    f(&mut s.fleet.filters);
    s.fleet.open_select = None;
    crate::persist::save_workspace(s);
}

/// Clears every filter (the "filters match nothing" state's button).
pub fn clear(s: &mut AppState) {
    s.fleet.search.replace_text("");
    set(s, |f| *f = Filters::default());
}

fn toggle(s: &mut AppState, which: &'static str) {
    s.fleet.open_select = if s.fleet.open_select == Some(which) {
        None
    } else {
        Some(which)
    };
}

/// The filter row: Location, Environment, Search and "Refresh all", wrapping when narrow.
pub fn bar(s: &AppState, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let st = &s.fleet;
    let f = &st.filters;
    let loc_labels: Vec<&str> = LocationFilter::ALL.iter().map(|l| l.label()).collect();
    let location = Select::new("fleet/filter/location", &loc_labels)
        .label("Location")
        .width(120.0)
        .current(Some(f.location.label()))
        .open(st.open_select == Some("location"))
        .on_toggle(|s: &mut AppState| toggle(s, "location"))
        .on_close(|s: &mut AppState| s.fleet.open_select = None)
        .on_choose(|s: &mut AppState, v: &str, _: &mut Tx| {
            if let Some(l) = LocationFilter::ALL.into_iter().find(|l| l.label() == v) {
                set(s, |f| f.location = l);
            }
        })
        .build(k, vcx.layer);
    let env_labels: Vec<&str> = EnvFilter::ALL.iter().map(|e| e.label()).collect();
    let env = Select::new("fleet/filter/env", &env_labels)
        .label("Environment")
        .width(150.0)
        .current(Some(f.env.label()))
        .open(st.open_select == Some("env"))
        .on_toggle(|s: &mut AppState| toggle(s, "env"))
        .on_close(|s: &mut AppState| s.fleet.open_select = None)
        .on_choose(|s: &mut AppState, v: &str, _: &mut Tx| {
            if let Some(e) = EnvFilter::ALL.into_iter().find(|e| e.label() == v) {
                set(s, |f| f.env = e);
            }
        })
        .build(k, vcx.layer);
    let search = TextInput::new(&st.search)
        .leading_icon(k.glyph.search)
        .width(Some(200.0))
        .label("Search targets")
        .placeholder("Search…")
        .on_edit(|s: &mut AppState| &mut s.fleet.search)
        .on_change(|s: &mut AppState, _: &mut Tx| {
            let text = s.fleet.search.text.clone();
            if text != s.fleet.filters.search {
                set(s, |f| f.search = text);
            }
        })
        .build(k)
        .key("fleet/search");
    let refresh = Button::new("Refresh all")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .help("Refresh every local, Cloud and remote source now")
        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
            super::refresh_all(s);
            tx.wake_after(std::time::Duration::ZERO);
        })
        .build(k)
        .key("fleet/refresh-all");
    row()
        .key("fleet/filters")
        .grow(1.0)
        .shrink()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .justify_end()
        .child(row().key("fleet/filter/location").child(location))
        .child(row().key("fleet/filter/env").child(env))
        .child(search)
        .child(el().w(4.0))
        .child(refresh)
}
