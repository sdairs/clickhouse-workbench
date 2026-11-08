//! The toolbar's project picker: a `rune_kit::Select` field trigger (label = the active
//! project's display path, or "No project") whose list is built here from rune-kit's popover
//! blocks, because `Select`'s options can't carry the `projects/picker/…` keys, be disabled
//! ("missing" recents) or nest a "Remove from recents" item.
//!
//! The list: open projects (the active one checked), up to ten recents that aren't open, then
//! "Open folder…", "Initialize this project" (only while the active project has no
//! `.clickhouse/`) and "Close project". A folder that couldn't be opened shows its error at the
//! top (`projects/picker/error`).

use rune::{Cx, El, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::{Placement, Select, SelectAppearance, popover};
use wb_core::projects::{ProjectId, RecentProject};

use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::theme::Theme;

/// The trigger's key, and the element the list hangs from.
pub const KEY: &str = "projects/picker";
const WIDTH: f32 = 220.0;

/// The toolbar item: the field trigger.
pub fn build(s: &AppState, vcx: &mut ViewCtx<'_>) -> Option<El> {
    let k = vcx.th.kit;
    let current = s.projects.active().map(|p| p.display.clone());
    let trigger = Select::new(KEY, &[] as &[&str])
        .appearance(SelectAppearance::Field)
        .width(WIDTH)
        .label("Project")
        .placeholder("No project")
        .current(current.as_deref())
        .open(s.projects.picker_open)
        .on_toggle(|s: &mut AppState| toggle(s))
        .trigger(k)
        .key(KEY)
        .help("Switch project");
    Some(trigger)
}

/// Opens or closes the list; opening re-checks which recents are missing.
pub fn toggle(s: &mut AppState) {
    s.projects.picker_open = !s.projects.picker_open;
    if s.projects.picker_open {
        s.projects.projects.refresh_missing();
    } else {
        s.projects.error = None;
    }
}

fn close(s: &mut AppState) {
    s.projects.picker_open = false;
    s.projects.error = None;
}

/// The small "active" mark on the active project's sidebar section.
pub fn active_mark(th: &Theme, key: &str) -> El {
    let k = th.kit;
    let font = TextStyle {
        line_height: 12.0,
        ..k.ty.small_medium
    };
    row()
        .key(key.to_owned())
        .label("active project")
        .h(16.0)
        .px(5.0)
        .radius(4.0)
        .center()
        // An outline, not a fill: yellow is the primary action, focus and selection (WB-002).
        .border(1.0, k.c.border_base)
        .child(
            text("active")
                .font(font)
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
}

/// A group's faint heading.
fn heading(th: &Theme, label: &str) -> El {
    let k = th.kit;
    row().h(26.0).px(8.0).center_y().child(
        text(label.to_owned())
            .font(k.ty.small_medium)
            .color(k.c.text_faint),
    )
}

fn separator(th: &Theme) -> El {
    el().h(1.0).w_full().my(4.0).fill(th.kit.c.border_muted)
}

/// One row: a check slot, the label, then a trailing detail.
struct Item<'a> {
    key: String,
    label: &'a str,
    role: &'static str,
    checked: Option<bool>,
    detail: Option<&'a str>,
    disabled: bool,
}

impl Item<'_> {
    fn build(self, th: &Theme) -> El {
        let k = th.kit;
        let ink = if self.disabled {
            k.c.text_faint
        } else {
            k.c.text_base
        };
        let mut content = row().grow(1.0).gap(8.0).center_y().a11y_hidden();
        if let Some(checked) = self.checked {
            let mark = icon(k.glyph.check_small, 14.0)
                .color(k.c.icon_base)
                .opacity(if checked { 1.0 } else { 0.0 });
            content = content.child(el().size(16.0, 16.0).center().child(mark));
        }
        content = content.child(
            text(self.label.to_owned())
                .font(k.ty.ui_compact)
                .color(ink)
                .truncate()
                .shrink(),
        );
        if let Some(d) = self.detail {
            content = content
                .child(el().grow(1.0))
                // A missing recent is the red status treatment, never amber (FU-18 22).
                .child(text(d.to_owned()).font(k.ty.small).color(if self.disabled {
                    k.c.danger.fg
                } else {
                    k.c.text_faint
                }));
        }
        let mut r = row()
            .key(self.key)
            .role(self.role)
            .label(self.label.to_owned())
            .disabled(self.disabled)
            .focusable(!self.disabled)
            .h(28.0)
            .pl(if self.checked.is_some() { 6.0 } else { 8.0 })
            .pr(8.0)
            .radius(4.0)
            .center_y()
            .child(content);
        if let Some(c) = self.checked {
            r = r.checked(c).focus_selected(c);
        }
        if let Some(d) = self.detail {
            r = r.description(d.to_owned());
        }
        if !self.disabled {
            r = r.focus_highlight(k.c.hover).hover(k.c.hover);
        }
        r
    }
}

fn item(key: String, label: &str) -> Item<'_> {
    Item {
        key,
        label,
        role: "menuitem",
        checked: None,
        detail: None,
        disabled: false,
    }
}

/// A recent that isn't open: opens it; a missing one is disabled with "Remove from recents".
fn recent(th: &Theme, r: &RecentProject) -> El {
    let id = r.id();
    let display = r.display();
    let key = format!("{KEY}/recent/{id}");
    if !r.missing {
        let path = r.path.clone();
        return Item {
            role: "menuitem",
            ..item(key, &display)
        }
        .build(th)
        .on_press(move |s: &mut AppState| {
            if let Err(e) = super::open(s, &path) {
                s.projects.error = Some(e.to_string());
            }
        });
    }
    let remove_id: ProjectId = id.clone();
    let remove = Item {
        detail: None,
        ..item(format!("{key}/remove"), "Remove from recents")
    }
    .build(th)
    .pl(24.0)
    .on_press(move |s: &mut AppState| super::remove_recent(s, &remove_id));
    col()
        .items_stretch()
        .child(
            Item {
                detail: Some("missing"),
                disabled: true,
                ..item(key, &display)
            }
            .build(th),
        )
        .child(remove)
}

/// The list, while open.
pub fn overlay(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    if !s.projects.picker_open {
        return;
    }
    let th = *vcx.th;
    let k = th.kit;
    let ps = &s.projects.projects;
    let mut rows = col().items_stretch();
    if let Some(e) = &s.projects.error {
        rows = rows.child(
            text(e.clone())
                .key(format!("{KEY}/error"))
                .role("alert")
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap()
                .px(8.0)
                .py(6.0),
        );
    }
    let active = s.projects.active().map(|p| p.id.clone());
    if !ps.is_empty() {
        rows = rows.child(heading(&th, "Open projects"));
        for p in ps.open_projects() {
            let id = p.id.clone();
            rows = rows.child(
                Item {
                    role: "menuitemradio",
                    checked: Some(active.as_ref() == Some(&p.id)),
                    ..item(format!("{KEY}/item/{}", p.id), &p.display)
                }
                .build(&th)
                .on_press(move |s: &mut AppState| super::activate(s, &id)),
            );
        }
    }
    let recents: Vec<&RecentProject> = ps.closed_recents().collect();
    let above = !ps.is_empty() || !recents.is_empty() || s.projects.error.is_some();
    if !recents.is_empty() {
        rows = rows.child(heading(&th, "Recent"));
        for r in recents {
            rows = rows.child(recent(&th, r));
        }
    }
    if above {
        rows = rows.child(separator(&th));
    }
    rows = rows.child(
        Item {
            detail: Some("⇧⌘O"),
            ..item(format!("{KEY}/open-folder"), "Open folder…")
        }
        .build(&th)
        .on_press_tx(|s: &mut AppState, tx: &mut Tx| super::open_folder(s, tx)),
    );
    if let Some(p) = s.projects.active() {
        if !p.initialized {
            rows = rows.child(
                item(format!("{KEY}/init"), "Initialize this project")
                    .build(&th)
                    .help(
                        "Runs clickhousectl local init: creates .clickhouse/ and the SQL scaffolds",
                    )
                    .on_press(|s: &mut AppState| super::init(s)),
            );
        }
        let id = p.id.clone();
        rows = rows.child(
            item(format!("{KEY}/close"), "Close project")
                .build(&th)
                .help("Its servers keep running")
                .on_press(move |s: &mut AppState| super::close(s, &id)),
        );
    }
    vcx.layer
        .push(rune_kit::scrim(format!("{KEY}-scrim"), close));
    let surface = popover::raised(
        k,
        col()
            .key(format!("{KEY}/list"))
            .role("menu")
            .label("Projects")
            .focus_group()
            .w(280.0)
            .padding(4.0)
            .items_stretch()
            .child(rows)
            .modal(true, close),
        k.radius.md,
    );
    vcx.layer.push(popover::anchored(
        k,
        surface,
        KEY,
        Placement::BottomStart,
        4.0,
    ));
}
