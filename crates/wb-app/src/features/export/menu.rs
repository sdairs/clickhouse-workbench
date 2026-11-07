//! The Export menu: its button in the results bar, the format list (a format the route can't
//! carry, or a statement that can't be exported, is disabled with its reason as the tooltip),
//! the Save dialog, and the Query API warning.

use std::path::PathBuf;
use std::time::SystemTime;

use rune::{Cx, El, FileDialogOptions, FileDialogResult, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Placement, popover};
use wb_query::export::ExportFormat;
use wb_query::split::split;
use wb_query::transport::Route;

use super::{Pending, Source};
use crate::feature::ViewCtx;
use crate::features::chart::ticks::Civil;
use crate::features::query::state::Readiness;
use crate::features::results::ResultEntry;
use crate::shell::TabId;
use crate::state::AppState;

/// The results bar's button.
pub const BUTTON_KEY: &str = "export/menu-button";

pub const NO_ROWS: &str = "This statement doesn't return rows";
pub const OWN_FORMAT: &str = "Remove the FORMAT clause to export";
pub const NEEDS_HTTP: &str = "Parquet export needs a direct connection; add the service password";
pub const NOT_READY: &str = "The target can't take queries right now";
pub const QUERY_API_WARNING: &str =
    "The Query API stops after about 30 s; large exports may be cut off.";

/// A disabled format's reason in a few words, for its one inline line.
pub fn short_reason(why: &str) -> &str {
    match why {
        NEEDS_HTTP => "Needs the service password",
        NOT_READY => "Target not ready",
        w => w,
    }
}

/// Why `e` can't be exported at all, if it can't.
pub fn statement_reason(e: &ResultEntry) -> Option<&'static str> {
    if !e.kind.returns_rows() {
        return Some(NO_ROWS);
    }
    if split(&e.sql).first().is_some_and(|st| st.format.is_some()) {
        return Some(OWN_FORMAT);
    }
    None
}

/// The route an export from `src` takes, from the inventory (and the tab's last resolve).
pub fn route(s: &AppState, src: &Source) -> Option<Route> {
    if let Some(tab) = src.tab {
        return match crate::features::query::run::readiness(s, tab) {
            Readiness::Ready { route, .. } => Some(route),
            _ => None,
        };
    }
    let t = s.inventory.store.get(&src.target)?;
    match crate::features::query::run::readiness_of(t) {
        Readiness::Ready { route, .. } => Some(route),
        _ => None,
    }
}

/// Why format `f` is disabled for `src`, if it is.
pub fn format_reason(s: &AppState, src: &Source, f: ExportFormat) -> Option<&'static str> {
    match route(s, src) {
        None => Some(NOT_READY),
        Some(Route::QueryApi) if f.needs_http() => Some(NEEDS_HTTP),
        Some(_) => None,
    }
}

/// The active query tab's entry as an export source, or why there is none.
pub fn active_source(s: &AppState) -> Result<Source, &'static str> {
    let id = crate::features::query::active(s).ok_or("no query tab is active")?;
    let t = s.query.tabs.get(&id).ok_or("no query tab is active")?;
    let e = t.results.active_entry().ok_or("no result to export")?;
    if let Some(why) = statement_reason(e) {
        return Err(why);
    }
    source_of(s, id, e).ok_or("the tab has no target")
}

/// Export source for entry `e` of tab `id`.
pub fn source_of(s: &AppState, id: TabId, e: &ResultEntry) -> Option<Source> {
    let t = s.query.tabs.get(&id)?;
    let target = t
        .run
        .as_ref()
        .map(|r| r.target.clone())
        .or_else(|| t.target.clone())?;
    Some(Source {
        tab: Some(id),
        sql: e.sql.to_string(),
        target,
        database: t.database.clone(),
        settings: super::session_settings(t.session.recorded()),
        title: super::slug(&t.name()),
    })
}

/// Opens the menu for `src`, hanging from `anchor`.
pub fn open(s: &mut AppState, src: Source, anchor: &'static str) {
    s.export.menu = Some((src, anchor));
}

/// Opens the menu for tab `id`'s active entry (the button and the cap notice).
pub fn open_for_tab(s: &mut AppState, id: TabId, anchor: &'static str) {
    let src = s
        .query
        .tabs
        .get(&id)
        .and_then(|t| t.results.active_entry())
        .filter(|e| statement_reason(e).is_none())
        .and_then(|e| source_of(s, id, e));
    if let Some(src) = src {
        open(s, src, anchor);
    }
}

/// The row-cap notice's Export: the menu for the active query tab, hanging from the notice's
/// button.
pub fn open_from_notice(s: &mut AppState) {
    if let Some(id) = crate::features::query::active(s) {
        open_for_tab(s, id, "results/export");
    }
}

/// The results bar's "Export ▾": disabled with its reason for a statement that can't be
/// exported.
pub fn button(id: TabId, e: &ResultEntry, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let why = statement_reason(e);
    let mut b = Button::new("Export ▾")
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Ghost)
        .disabled(why.is_some());
    if why.is_none() {
        b = b.on_press(move |s: &mut AppState| open_for_tab(s, id, BUTTON_KEY));
    }
    let mut el = b.build(k).key(BUTTON_KEY);
    if let Some(w) = why {
        el = el.help(w);
    }
    el
}

/// `<title>-<YYYYMMDD-HHMMSS>.<ext>` (UTC).
pub fn file_name(title: &str, f: ExportFormat, now: SystemTime) -> String {
    let secs = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let c = Civil::from_secs(secs);
    format!(
        "{title}-{:04}{:02}{:02}-{:02}{:02}{:02}.{}",
        c.year,
        c.month,
        c.day,
        c.hour,
        c.min,
        c.sec,
        f.ext()
    )
}

/// A format was picked: the Save dialog, then the export (or the Query API warning first).
pub fn choose(s: &mut AppState, src: Source, f: ExportFormat, tx: &mut Tx) {
    s.export.menu = None;
    if format_reason(s, &src, f).is_some() {
        return;
    }
    let directory = s.projects.active_path().map(std::path::Path::to_path_buf);
    let options = FileDialogOptions {
        title: "Export results".into(),
        directory,
        file_name: Some(file_name(&src.title, f, SystemTime::now())),
        ..Default::default()
    }
    .filter(f.label(), &[f.ext()]);
    tx.save_file(
        options,
        move |s: &mut AppState, result: FileDialogResult, _tx| {
            let Ok(Some(path)) = result else {
                return;
            };
            let path = with_ext(path, f);
            if route(s, &src) == Some(Route::QueryApi) {
                s.export.warning = Some(Pending {
                    source: src.clone(),
                    format: f,
                    path,
                });
            } else {
                super::job::start(s, src.clone(), f, path);
            }
        },
    );
}

fn with_ext(p: PathBuf, f: ExportFormat) -> PathBuf {
    if p.extension().is_some() {
        p
    } else {
        p.with_extension(f.ext())
    }
}

/// The menu and the warning.
pub fn overlay(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    if let Some((src, anchor)) = &s.export.menu {
        menu(s, src, anchor, vcx);
    }
    if let Some(p) = &s.export.warning {
        warning(p, vcx);
    }
}

fn menu(s: &AppState, src: &Source, anchor: &str, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let mut body = col()
        .key("export/menu")
        .role("menu")
        .label("Export")
        .w(240.0)
        .padding(4.0)
        .gap(2.0);
    for f in ExportFormat::ALL {
        let why = format_reason(s, src, f);
        let mut label = col().grow(1.0).shrink().gap(2.0).child(
            text(f.label())
                .font(k.ty.ui)
                .color(if why.is_some() {
                    k.c.text_faint
                } else {
                    k.c.text_strong
                })
                .a11y_hidden(),
        );
        if let Some(w) = why {
            // A one-line reason inline; the whole one is the tooltip (FU-11 item 14).
            label = label.child(
                text(short_reason(w))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .truncate()
                    .w_full()
                    .a11y_hidden(),
            );
        }
        let mut item = row()
            .key(format!("export/format/{}", f.ext()))
            .role("menuitem")
            .label(f.label())
            .w_full()
            .min_h(30.0)
            .py(5.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.sm)
            .child(label)
            .child(
                text(format!(".{}", f.ext()))
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .a11y_hidden(),
            );
        match why {
            Some(w) => item = item.help(w).disabled(true),
            None => {
                let src = src.clone();
                item = k.interactive(item.on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    choose(s, src.clone(), f, tx);
                }));
            }
        }
        body = body.child(item);
    }
    vcx.layer.push(
        el().key("export/menu-scrim")
            .role("none")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(|s: &mut AppState| s.export.menu = None),
    );
    vcx.layer.push(popover::anchored(
        k,
        popover::raised(k, body, k.radius.md),
        anchor,
        Placement::BottomEnd,
        4.0,
    ));
}

fn warning(p: &Pending, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let name = p
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let body = col()
        .key("export/warning")
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(
            text(QUERY_API_WARNING)
                .key("export/warning/text")
                .font(k.ty.ui)
                .color(k.c.text_base)
                .wrap()
                .w_full(),
        )
        .child(
            text(format!(
                "A gateway timeout fails the job and leaves no file. Exporting to {name}."
            ))
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap()
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.export.warning = None)
                        .build(k)
                        .key("export/warning/cancel"),
                )
                .child(
                    Button::new("Export")
                        .variant(ButtonVariant::Contrast)
                        .on_press(|s: &mut AppState| {
                            if let Some(p) = s.export.warning.take() {
                                super::job::start(s, p.source, p.format, p.path);
                            }
                        })
                        .build(k)
                        .key("export/warning/ok"),
                ),
        );
    Dialog::new("export/warning-dialog", "Export through the Query API")
        .open(true)
        .fit()
        .width(440.0)
        .click_outside(false)
        .on_close(|s: &mut AppState| s.export.warning = None)
        .child(body)
        .build(k, vcx.layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_carry_the_title_time_and_extension() {
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_793_923_200 + 3_725);
        assert_eq!(
            file_name("orders", ExportFormat::Parquet, t),
            "orders-20261106-010205.parquet"
        );
    }
}
