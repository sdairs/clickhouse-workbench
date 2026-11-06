//! `demo`: a stand-in feature for the shell's scenes and tests (WB-003). It registers one of
//! everything — a tab kind, a dock item, a sidebar section of three rows and an inspector —
//! and shows none of it until `State::on` is set, so the real app is unchanged by it.

use std::collections::BTreeMap;

use rune::{Cx, El, col, row, text};
use rune_kit::{SidebarRow, SidebarSection};

use crate::feature::{
    CloseVerdict, DockItem, DockSpec, Feature, Inspector, Selection, SidebarSpec, TabSpec,
    TabTitle, ViewCtx,
};
use crate::shell::{self, TabId};
use crate::state::AppState;
use crate::theme::{self, StatusHue, TagHue};

pub static FEATURE: Feature = Feature {
    id: "demo",
    tabs: &[TabSpec {
        kind: "demo",
        singleton: false,
        title,
        view,
        save,
        restore,
        close,
    }],
    dock: Some(DockSpec {
        items: dock_items,
        view: dock_view,
    }),
    sidebar: Some(SidebarSpec {
        order: 900,
        sections,
    }),
    inspector: Some(inspector),
    ..Feature::NONE
};

/// `AppState::demo`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// Shows the sidebar section and dock item (scenes and tests only).
    pub on: bool,
    pub tabs: BTreeMap<TabId, DemoTab>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DemoTab {
    pub title: String,
    pub dirty: bool,
    pub tag: Option<TagHue>,
}

/// The sidebar rows: id, status, env tag, version.
pub const ROWS: [(&str, StatusHue, Option<TagHue>, &str); 3] = [
    ("local-dev", StatusHue::Running, Some(TagHue::Dev), "25.10"),
    ("prod-eu", StatusHue::Running, Some(TagHue::Prod), "25.8"),
    (
        "staging",
        StatusHue::Transition,
        Some(TagHue::Staging),
        "25.8",
    ),
];

/// Opens a demo tab titled `title` and activates it.
pub fn open(s: &mut AppState, title: &str, dirty: bool, tag: Option<TagHue>) -> TabId {
    let id = s.shell.tabs.open("demo");
    s.demo.tabs.insert(
        id,
        DemoTab {
            title: title.to_owned(),
            dirty,
            tag,
        },
    );
    id
}

/// A demo tab's title, empty if unknown.
pub fn title_of(s: &AppState, id: TabId) -> String {
    s.demo
        .tabs
        .get(&id)
        .map(|t| t.title.clone())
        .unwrap_or_default()
}

fn title(s: &AppState, id: TabId) -> TabTitle {
    let Some(t) = s.demo.tabs.get(&id) else {
        return TabTitle::new("Demo");
    };
    TabTitle {
        text: t.title.clone(),
        dirty: t.dirty,
        tag: t.tag.map(|h| (h, h.key().to_owned())),
        busy: false,
    }
}

fn view(s: &AppState, id: TabId, _: &mut Cx<AppState>, cx: &mut ViewCtx<'_>) -> El {
    let k = cx.th.kit;
    let t = title_of(s, id);
    let line = |s: &str| text(s.to_owned()).font(k.ty.mono).color(k.c.text_base);
    col()
        .key(format!("demo/tab/{}", id.key()))
        .w_full()
        .h_full()
        .padding(20.0)
        .gap(12.0)
        .child(text(t).font(k.ty.body_medium).color(k.c.text_strong))
        .child(
            col()
                .gap(2.0)
                .padding(12.0)
                .radius(6.0)
                .fill(k.c.bg_deep)
                .border(1.0, k.c.border_muted)
                .child(line("1  SELECT toStartOfHour(ts) AS h, count()"))
                .child(line("2  FROM events"))
                .child(line("3  WHERE ts > now() - INTERVAL 1 DAY"))
                .child(line("4  GROUP BY h ORDER BY h")),
        )
}

fn save(s: &AppState, id: TabId) -> Option<serde_json::Value> {
    let t = s.demo.tabs.get(&id)?;
    Some(serde_json::json!({ "title": t.title, "dirty": t.dirty }))
}

fn restore(s: &mut AppState, id: TabId, v: &serde_json::Value) -> bool {
    let Some(title) = v.get("title").and_then(|t| t.as_str()) else {
        return false;
    };
    let dirty = v.get("dirty").and_then(|d| d.as_bool()).unwrap_or(false);
    s.demo.tabs.insert(
        id,
        DemoTab {
            title: title.to_owned(),
            dirty,
            tag: None,
        },
    );
    true
}

fn close(s: &mut AppState, id: TabId) -> CloseVerdict {
    match s.demo.tabs.get(&id) {
        Some(t) if t.dirty => CloseVerdict::Confirm(format!(
            "“{}” has unsaved changes. Close it anyway?",
            t.title
        )),
        _ => {
            s.demo.tabs.remove(&id);
            CloseVerdict::Close
        }
    }
}

fn dock_items(s: &AppState) -> Vec<DockItem> {
    if !s.demo.on {
        return Vec::new();
    }
    vec![DockItem {
        id: "demo".into(),
        title: "Demo log".into(),
        badge: Some("3".into()),
    }]
}

fn dock_view(_: &AppState, _: &str, _: &mut Cx<AppState>, cx: &mut ViewCtx<'_>) -> El {
    let k = cx.th.kit;
    let line = |s: &str, c| text(s.to_owned()).font(k.ty.mono).color(c);
    col()
        .key("demo/dock")
        .w_full()
        .padding(12.0)
        .gap(2.0)
        .child(line(
            "$ clickhousectl local clickhouse list --json",
            k.c.text_muted,
        ))
        .child(line("> 1 server: local-dev (running)", k.c.text_base))
}

fn sections(s: &AppState, cx: &mut ViewCtx<'_>) -> Vec<SidebarSection> {
    if !s.demo.on {
        return Vec::new();
    }
    let th = cx.th;
    let k = th.kit;
    let selected = match &s.shell.selection {
        Selection::Item {
            feature: "demo",
            id,
        } => Some(id.as_str()),
        _ => None,
    };
    let rows = ROWS.iter().map(|&(id, hue, tag, version)| {
        let mut r = SidebarRow::new(id)
            .avatar(theme::status_dot(th.t, hue, hue == StatusHue::Transition))
            .detail(version)
            .selected(selected == Some(id))
            .on_select(move |s: &mut AppState, _| {
                s.shell.selection = Selection::Item {
                    feature: "demo",
                    id: id.to_owned(),
                };
            });
        if let Some(tag) = tag {
            r = r.trailing(row().child(theme::tag_badge(th, tag, tag.key())));
        }
        shell::sidebar_row(th, r.build(k), selected == Some(id)).key(format!("demo/row/{id}"))
    });
    vec![
        SidebarSection::new("Demo · acme")
            .key("demo/section")
            .count(ROWS.len())
            .rows(rows),
    ]
}

fn inspector(_: &AppState, sel: &Selection, cx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item {
        feature: "demo",
        id,
    } = sel
    else {
        return None;
    };
    let &(name, hue, tag, version) = ROWS.iter().find(|r| r.0 == id)?;
    let th = cx.th;
    let k = th.kit;
    let field = |label: &str, value: El| {
        col()
            .gap(2.0)
            .child(
                text(label.to_owned())
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            )
            .child(value)
    };
    let status = row()
        .gap(6.0)
        .center_y()
        .child(theme::status_dot(th.t, hue, false))
        .child(
            text(format!("{} · {version}", hue.key()))
                .font(k.ty.ui)
                .color(k.c.text_base),
        );
    let mut env = row().gap(6.0);
    if let Some(tag) = tag {
        env = env.child(theme::tag_badge(th, tag, tag.key()));
    }
    let cloud = is_cloud(name);
    let body = col()
        .key("demo/inspector")
        .gap(12.0)
        .child(field(
            "Kind",
            text(if cloud {
                "ClickHouse Cloud"
            } else {
                "ClickHouse · local"
            })
            .font(k.ty.ui)
            .color(k.c.text_base),
        ))
        .child(field("Status", status))
        .child(field("Environment", env));
    Some(Inspector {
        title: name.to_owned(),
        body,
        commands: commands(name),
    })
}

/// The demo rows that stand for Cloud services (the rest are local servers).
fn is_cloud(id: &str) -> bool {
    matches!(id, "prod-eu" | "staging")
}

/// The commands behind a demo row, agreeing with its kind and status: a Cloud service is read
/// with `cloud service get`, a running local server is offered `stop`.
fn commands(id: &str) -> Vec<String> {
    if is_cloud(id) {
        vec![
            "clickhousectl cloud service list --json".to_owned(),
            format!("clickhousectl cloud service get --name {id} --json"),
        ]
    } else {
        vec![
            "clickhousectl local clickhouse list --json".to_owned(),
            format!("clickhousectl local clickhouse stop {id}"),
        ]
    }
}
