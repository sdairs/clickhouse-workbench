//! The palette's own providers: actions (`>`), open tabs (`:`) and targets (`@`). Tables (`#`,
//! WB-029) and recent queries (`?`, WB-028) register theirs in `actions::PROVIDERS`.

use rune::Tx;
use wb_core::{Engine, Location, Status};

use super::fuzzy::score;
use super::{PaletteItem, PaletteProvider, ProviderQuery};
use crate::action;
use crate::actions::ACTIONS as REGISTERED;
use crate::feature::tab_spec;
use crate::state::AppState;
use crate::theme::StatusHue;

/// A keyword match ranks below the same match in the title.
const KEYWORD_PENALTY: i32 = 12;

pub static ACTIONS: PaletteProvider = PaletteProvider {
    id: "actions",
    prefix: Some('>'),
    title: "Actions",
    query: ProviderQuery::Sync(actions),
    choose: run_action,
};

pub static TABS: PaletteProvider = PaletteProvider {
    id: "tabs",
    prefix: Some(':'),
    title: "Open tabs",
    query: ProviderQuery::Sync(tabs),
    choose: activate_tab,
};

pub static TARGETS: PaletteProvider = PaletteProvider {
    id: "targets",
    prefix: Some('@'),
    title: "Targets",
    query: ProviderQuery::Sync(targets),
    choose: select_target,
};

/// Every action, scored on its title then its keywords. An empty query lists them all.
fn actions(s: &AppState, q: &str) -> Vec<PaletteItem> {
    REGISTERED
        .iter()
        .filter_map(|a| {
            let title = score(q, a.title);
            let kw = a
                .keywords
                .iter()
                .filter_map(|k| score(q, k))
                .max()
                .map(|v| v - KEYWORD_PENALTY);
            let best = title.max(kw)?;
            let (name, key) = key_hint(a.title);
            Some(PaletteItem {
                id: a.id.to_owned(),
                title: name.to_owned(),
                subtitle: Some(a.section.to_owned()),
                command: a.command_preview.and_then(|f| f(s)),
                shortcut: a.shortcut.or(key),
                disabled: (a.enabled)(s).err(),
                score: best,
                provider: ACTIONS.id,
                status: None,
            })
        })
        .collect()
}

/// A title's trailing in-tab key, "Toggle lineage metrics (M)" → ("Toggle lineage metrics",
/// "m"), so the key shows in the shortcut column, not the label (FU-19). The key is a hint only:
/// it isn't an app-wide shortcut (the tab handles it).
pub fn key_hint(title: &'static str) -> (&'static str, Option<&'static str>) {
    let Some(rest) = title.strip_suffix(')') else {
        return (title, None);
    };
    match rest.rsplit_once(" (") {
        Some((name, key))
            if key.chars().count() == 1 && key.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            (name, Some(key))
        }
        _ => (title, None),
    }
}

fn run_action(s: &mut AppState, id: &str, tx: &mut Tx) {
    if let Some(a) = action::find(id)
        && (a.enabled)(s).is_ok()
    {
        (a.run)(s, tx);
    }
}

/// The open tabs, by their strip titles.
fn tabs(s: &AppState, q: &str) -> Vec<PaletteItem> {
    s.shell
        .tabs
        .iter()
        .filter_map(|t| {
            let title =
                tab_spec(t.kind).map_or_else(|| t.kind.to_owned(), |sp| (sp.title)(s, t.id).text);
            let score = score(q, &title)?;
            let active = s.shell.tabs.active() == Some(t.id);
            Some(PaletteItem {
                id: t.id.key(),
                subtitle: Some(
                    if active {
                        "Open tab · active"
                    } else {
                        "Open tab"
                    }
                    .to_owned(),
                ),
                title,
                score,
                provider: TABS.id,
                ..PaletteItem::default()
            })
        })
        .collect()
}

fn activate_tab(s: &mut AppState, id: &str, _: &mut Tx) {
    let found = s.shell.tabs.iter().find(|t| t.id.key() == id).map(|t| t.id);
    if let Some(t) = found {
        s.shell.tabs.activate(t);
    }
}

/// Every target in the inventory (WB-006), scored on its name then its location.
fn targets(s: &AppState, q: &str) -> Vec<PaletteItem> {
    s.inventory
        .store
        .iter()
        // The active organization's Cloud targets only (FU-21).
        .filter(|t| s.inventory.in_active_scope(t))
        .filter_map(|t| {
            let title = match t.kind {
                Engine::ClickHouse => t.display_name.clone(),
                Engine::Postgres => format!("{} (Postgres)", t.display_name),
            };
            let location = location(&t.location);
            let score =
                score(q, &title).or_else(|| score(q, &location).map(|v| v - KEYWORD_PENALTY))?;
            let mut subtitle = location;
            if let Some(v) = &t.version {
                subtitle.push_str(&format!(" · {}", version(t.kind, v)));
            }
            subtitle.push_str(&format!(" · {}", status_word(t.status)));
            Some(PaletteItem {
                id: t.id.key(),
                title,
                subtitle: Some(subtitle),
                score,
                provider: TARGETS.id,
                status: Some(hue(t.status)),
                ..PaletteItem::default()
            })
        })
        .collect()
}

/// "local · acme", "Cloud · aws eu-west-1".
fn location(l: &Location) -> String {
    match l {
        Location::Local { project } => format!(
            "local · {}",
            project
                .file_name()
                .map_or_else(|| project.to_string_lossy(), |n| n.to_string_lossy())
        ),
        Location::Cloud { provider, region } => format!("Cloud · {provider} {region}"),
        Location::Remote { group } => format!("remote · {group}"),
    }
}

/// "26.9.1.1312" → "26.9"; Postgres "17.4" → "pg17.4".
fn version(kind: Engine, v: &str) -> String {
    match kind {
        Engine::Postgres => format!("pg{}", v.trim_start_matches("postgres:")),
        Engine::ClickHouse => v.split('.').take(2).collect::<Vec<_>>().join("."),
    }
}

/// The design/02-ux.md status word.
fn status_word(st: Status) -> &'static str {
    match st {
        Status::Running => "running",
        Status::Stopped => "stopped",
        Status::Starting => "starting",
        Status::Stopping => "stopping",
        Status::Idle => "idle",
        Status::Awaking => "awaking",
        Status::Provisioning => "provisioning",
        Status::Degraded => "degraded",
        Status::Failed => "failed",
        Status::Unknown => "unknown",
        Status::Unreachable => "unreachable",
    }
}

fn hue(st: Status) -> StatusHue {
    match st {
        Status::Running => StatusHue::Running,
        Status::Stopped => StatusHue::Stopped,
        Status::Starting
        | Status::Stopping
        | Status::Idle
        | Status::Awaking
        | Status::Provisioning => StatusHue::Transition,
        Status::Degraded | Status::Failed | Status::Unreachable => StatusHue::Failed,
        Status::Unknown => StatusHue::Unknown,
    }
}

/// Selects the target, so the inspector shows it (WB-012/WB-017 open its detail).
fn select_target(s: &mut AppState, id: &str, _: &mut Tx) {
    s.shell.selection = crate::feature::Selection::Item {
        feature: "palette",
        id: id.to_owned(),
    };
}

#[cfg(test)]
mod key_hint_tests {
    use super::key_hint;

    /// FU-19 item 21: an in-tab key leaves the label for the shortcut column, and it draws.
    #[test]
    fn a_trailing_key_moves_to_the_shortcut_column() {
        assert_eq!(
            key_hint("Toggle lineage metrics (M)"),
            ("Toggle lineage metrics", Some("M"))
        );
        assert_eq!(
            key_hint("Stop all Postgres in project…"),
            ("Stop all Postgres in project…", None)
        );
        assert_eq!(
            key_hint("Use an API key (write access)"),
            ("Use an API key (write access)", None)
        );
    }
}
