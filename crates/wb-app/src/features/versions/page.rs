//! The Versions tab: the default in the header, Installed on the left (exact builds, the default
//! badge, the servers running each, Use / Reinstall / Remove), and on the right the three
//! channels, an exact-version field and the downloadable minors (`local list --remote`). The Use
//! popover hangs from whichever Use button opened it.

use std::borrow::Cow;

use rune::{Align, Cx, El, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Cell, ControlSize, Spinner, Table, TableColumn,
    TableStyle, TextInput,
};
use wb_chctl::models::local_versions::short_version;

use super::reads::Read;
use super::{UsePopover, in_use_by, jobs, no_default, remove, server_label, short_binary_path};
use crate::feature::ViewCtx;
use crate::shell::{self, TabId};
use crate::state::AppState;
use crate::theme::{self, StatusHue};

/// The channels chctl resolves remotely, with what each one is.
pub const CHANNELS: [(&str, &str); 3] = [
    (
        "latest",
        "Rolling master build, checked again on each install, use and start",
    ),
    ("stable", "The newest stable release"),
    ("lts", "The newest long-term support release"),
];

const ROW_H: f32 = 34.0;

/// `versions/installed/<version>`: an Installed row's id and key.
pub fn installed_row_id(v: &str) -> String {
    format!("versions/installed/{v}")
}

/// `versions/available/<minor>`.
pub fn available_row_id(v: &str) -> String {
    format!("versions/available/{v}")
}

pub(super) fn small(label: &str, variant: ButtonVariant) -> Button {
    Button::new(label)
        .variant(variant)
        .control_size(ControlSize::Small)
}

/// A small button; disabled (and without a handler) while `busy`.
fn action(label: &str, key: String, busy: bool, f: impl Fn(&mut AppState) + 'static) -> El {
    let k = theme::kit();
    let b = small(label, ButtonVariant::Outline).disabled(busy);
    let b = if busy { b } else { b.on_press(f) };
    b.build(k).key(key)
}

fn spinner(key: String) -> El {
    let th = theme::theme();
    el().key(key)
        .role("progressbar")
        .label("Running")
        .size(14.0, 14.0)
        .center()
        .child(
            Spinner::new()
                .size(14.0)
                .color(th.t.status(StatusHue::Transition))
                .build(th.kit)
                .a11y_hidden(),
        )
}

/// A running job's spinner and elapsed time (CHG-06: chctl reports no progress in JSON mode).
fn running(s: &AppState, key: &str, version: &str) -> El {
    let k = theme::kit();
    let secs = jobs::running_on(s, version)
        .and_then(|id| s.jobs.runner.job(id))
        .map_or(0.0, |j| j.elapsed(s.jobs.now));
    row()
        .gap(6.0)
        .center_y()
        .child(spinner(format!("{key}/spinner")))
        .child(
            text(crate::features::jobs::elapsed(secs))
                .key(format!("{key}/elapsed"))
                .font(k.ty.mono)
                .color(k.c.text_faint),
        )
}

fn open_use(s: &mut AppState, version: &str, anchor: String) {
    s.versions.use_popover = Some(UsePopover {
        version: version.to_owned(),
        anchor,
    });
}

pub fn view(s: &AppState, _: TabId, _: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    col()
        .key("versions/tab")
        .w_full()
        .h_full()
        .min_h(0.0)
        .padding(20.0)
        .gap(16.0)
        .child(header(s, vcx))
        .child(installed_panel(s, vcx))
        .child(available_panel(s, vcx))
}

fn panel(key: &str, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    col()
        .key(key)
        .h_full()
        .min_h(0.0)
        .padding(12.0)
        .gap(10.0)
        .radius(8.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
}

fn section_title(vcx: &ViewCtx<'_>, t: &str, detail: Option<String>) -> El {
    let k = vcx.th.kit;
    let mut r = row().gap(8.0).center_y().child(
        text(t.to_owned())
            .role("heading")
            .font(k.ty.ui_medium)
            .color(k.c.text_strong),
    );
    if let Some(d) = detail {
        r = r.child(text(d).font(k.ty.small).color(k.c.text_faint));
    }
    r
}

fn header(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let st = &s.versions;
    let mut line = row().key("versions/default").gap(10.0).center_y();
    match (&st.which.data, &st.which.error) {
        (Some(w), _) => {
            line = line
                .role("status")
                .label(format!(
                    "Default: {} ({})",
                    short_version(&w.version),
                    w.version
                ))
                .child(
                    text(format!(
                        "Default: {} ({})",
                        short_version(&w.version),
                        w.version
                    ))
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .a11y_hidden(),
                )
                .child(
                    text(short_binary_path(&w.binary_path))
                        .font(k.ty.mono)
                        .color(k.c.text_faint),
                );
        }
        (None, Some(e)) if no_default(e) => {
            // `latest`, the project's convention for local versions (FU-18 22).
            let busy = jobs::running_on(s, "latest").is_some();
            line = line
                .role("status")
                .label("No default version")
                .child(
                    text("No default version")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .a11y_hidden(),
                )
                .child(action(
                    "Use latest",
                    "versions/default/use-latest".into(),
                    busy,
                    |s| {
                        s.versions.use_global = true;
                        jobs::use_version(s, "latest");
                    },
                ));
            if busy {
                line = line.child(spinner("versions/default/spinner".into()));
            }
        }
        (None, Some(e)) => {
            line = line.role("status").label(e.message.clone()).child(
                text(format!("Couldn't read the default: {}", e.message))
                    .font(k.ty.ui)
                    .color(k.c.danger.fg)
                    .a11y_hidden(),
            );
        }
        (None, None) => {
            line = line
                .role("status")
                .label("Reading the default version")
                .child(spinner("versions/default/spinner".into()));
        }
    }
    let busy = st.which.loading || st.installed.loading || st.available.loading;
    let refresh = small("Refresh", ButtonVariant::Ghost)
        .disabled(busy)
        .help("Read installed and available versions again")
        .on_press(|s: &mut AppState| {
            s.versions.want_local();
            s.versions.want(Read::Remote);
        })
        .build(k)
        .key("versions/refresh");
    row()
        .w_full()
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .gap(4.0)
                .child(
                    text("ClickHouse versions")
                        .role("heading")
                        .font(k.ty.body_medium)
                        .color(k.c.text_strong),
                )
                .child(line),
        )
        .child(refresh)
}

fn installed_len(s: &AppState) -> usize {
    s.versions
        .installed
        .data
        .as_ref()
        .map_or(0, |l| l.versions.len())
}

fn installed_id<'a>(s: &'a AppState, i: usize) -> Cow<'a, str> {
    let v = s
        .versions
        .installed
        .data
        .as_ref()
        .and_then(|l| l.versions.get(i))
        .map_or("", |v| v.version.as_str());
    Cow::Owned(installed_row_id(v))
}

fn installed_cell(s: &AppState, i: usize, column: &str) -> Cell {
    let th = theme::theme();
    let k = th.kit;
    let Some(v) = s
        .versions
        .installed
        .data
        .as_ref()
        .and_then(|l| l.versions.get(i))
    else {
        return Cell::text("");
    };
    let id = installed_row_id(&v.version);
    let busy = jobs::running_on(s, &v.version).is_some();
    match column {
        "version" => {
            let mut r = row().gap(8.0).center_y().child(
                text(v.version.clone())
                    .key(format!("{id}/version"))
                    .font(k.ty.mono)
                    .color(k.c.text_base),
            );
            if busy {
                r = r.child(running(s, &id, &v.version));
            }
            Cell::el(r)
        }
        "default" if v.default => Cell::el(
            // Neutral: yellow is the primary action, focus and selection, never a status.
            Badge::new("default")
                .variant(BadgeVariant::Neutral)
                .build(k)
                .key(format!("{id}/default-badge")),
        ),
        "default" => Cell::text(""),
        "in_use" => {
            let users = in_use_by(&v.version, &s.inventory.store);
            let names: Vec<String> = users
                .iter()
                .map(|t| server_label(t, &s.inventory.store))
                .collect();
            let (t, c) = if names.is_empty() {
                ("—".to_owned(), k.c.text_faint)
            } else {
                (names.join(", "), k.c.text_base)
            };
            Cell::el(
                text(t.clone())
                    .key(format!("{id}/in-use"))
                    .font(k.ty.ui)
                    .color(c)
                    .truncate()
                    .shrink()
                    .min_w(0.0)
                    .help_when_truncated(t),
            )
        }
        "actions" => {
            let ver = v.version.clone();
            let anchor = format!("{id}/use");
            let use_btn = {
                let (ver, anchor) = (ver.clone(), anchor.clone());
                action("Use", anchor.clone(), busy, move |s| {
                    open_use(s, &ver, anchor.clone())
                })
            };
            let (v1, v2) = (ver.clone(), ver);
            Cell::el(
                row()
                    .gap(4.0)
                    .center_y()
                    .child(use_btn)
                    .child(action(
                        "Reinstall",
                        format!("{id}/reinstall"),
                        busy,
                        move |s| {
                            jobs::install(s, &v1, true, false);
                        },
                    ))
                    .child(action("Remove", format!("{id}/remove"), busy, move |s| {
                        remove::open(s, &v2)
                    })),
            )
        }
        _ => Cell::text(""),
    }
}

fn table_style(vcx: &ViewCtx<'_>) -> TableStyle {
    TableStyle {
        row_height: ROW_H,
        ..TableStyle::from_kit(vcx.th.kit)
    }
}

fn installed_panel(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let st = &s.versions.installed;
    let n = installed_len(s);
    let count = st
        .data
        .as_ref()
        .map(|_| format!("{n} build{}", if n == 1 { "" } else { "s" }));
    let mut p = panel("versions/installed-panel", vcx)
        .w_full()
        .h(0.0)
        .grow(1.0)
        .min_h(140.0)
        .child(section_title(vcx, "Installed", count));
    let body = match (&st.data, &st.error) {
        (Some(_), _) if n > 0 => Table::new(
            |s: &AppState| &s.versions.installed_table,
            |s: &mut AppState| &mut s.versions.installed_table,
            installed_len,
            installed_id,
        )
        .name("Installed versions")
        .column(TableColumn::new("version", "Version").flex(1.0).min(130.0))
        .column(TableColumn::new("default", "Default").width(80.0))
        .column(TableColumn::new("in_use", "In use by").flex(1.4).min(120.0))
        .column(
            TableColumn::new("actions", "")
                .width(232.0)
                .align(Align::End),
        )
        .cell(installed_cell)
        .style(table_style(vcx))
        .build(s, k)
        .grow(1.0)
        .min_h(0.0),
        (Some(_), _) => empty(
            vcx,
            "versions/installed/empty",
            "No ClickHouse versions installed",
            "Install a channel or a minor from Available. The first one becomes the default.",
        ),
        (None, Some(e)) => message(vcx, "versions/installed/error", &e.message, true),
        (None, None) => loading(
            vcx,
            "versions/installed/loading",
            "Reading installed versions…",
        ),
    };
    p = p.child(body);
    p
}

/// The shell's shared empty state, inside the Installed panel.
fn empty(vcx: &ViewCtx<'_>, key: &str, title: &str, hint: &str) -> El {
    let k = vcx.th.kit;
    shell::empty_state(k, key, title, shell::empty_detail(k, hint))
}

fn message(vcx: &ViewCtx<'_>, key: &str, msg: &str, danger: bool) -> El {
    let k = vcx.th.kit;
    text(msg.to_owned())
        .key(key)
        .role("status")
        .font(k.ty.ui)
        .color(if danger {
            k.c.danger.fg
        } else {
            k.c.text_muted
        })
        .wrap()
}

fn loading(vcx: &ViewCtx<'_>, key: &str, label: &str) -> El {
    let k = vcx.th.kit;
    row()
        .key(key)
        .role("status")
        .label(label.to_owned())
        .gap(8.0)
        .center_y()
        .child(spinner(format!("{key}/spinner")))
        .child(
            text(label.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
}

/// Whether minor `v` is installed: from the Installed list when there is one (fresher than the
/// remote list's flag), else the flag.
fn minor_installed(s: &AppState, v: &str, flag: bool) -> bool {
    match &s.versions.installed.data {
        Some(l) => l.has(v),
        None => flag,
    }
}

fn channel_row(s: &AppState, vcx: &ViewCtx<'_>, (name, what): (&str, &str)) -> El {
    let k = vcx.th.kit;
    let key = format!("versions/channel/{name}");
    let busy = jobs::running_on(s, name).is_some();
    let anchor = format!("{key}/use");
    let mut r = row()
        .key(key.clone())
        .role("row")
        .label(format!("{name}: {what}"))
        .w_full()
        .h(ROW_H)
        .gap(8.0)
        .center_y()
        .child(
            el().w(64.0).child(
                Badge::new(name)
                    .variant(BadgeVariant::Neutral)
                    .build(k)
                    .a11y_hidden(),
            ),
        )
        .child(
            text(what.to_owned())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .help_when_truncated(what.to_owned())
                .a11y_hidden(),
        );
    if busy {
        r = r.child(running(s, &key, name));
    }
    let n = name.to_owned();
    let (n2, a2) = (name.to_owned(), anchor.clone());
    r.child(action(
        "Install",
        format!("{key}/install"),
        busy,
        move |s| {
            jobs::install(s, &n, false, false);
        },
    ))
    .child(action("Use", anchor, busy, move |s| {
        open_use(s, &n2, a2.clone())
    }))
}

fn exact_field(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let st = &s.versions;
    let typed = st.exact.text.trim().to_owned();
    let busy = !typed.is_empty() && jobs::running_on(s, &typed).is_some();
    let input = TextInput::new(&st.exact)
        .label("Install exact version")
        .placeholder("Install exact version… (25.12.9.61)")
        .invalid(st.exact_error.is_some())
        .on_edit(|s: &mut AppState| &mut s.versions.exact)
        .on_change(|s: &mut AppState, _| s.versions.exact_error = None)
        .on_submit(|s: &mut AppState, _| install_exact(s))
        .build(k)
        .key("versions/install-exact");
    let btn = small("Install", ButtonVariant::Outline)
        .disabled(typed.is_empty() || busy)
        .on_press(install_exact)
        .build(k)
        .key("versions/install-exact/install");
    let mut c = col().w_full().gap(4.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(el().grow(1.0).min_w(0.0).child(input))
            .child(btn),
    );
    if let Some(e) = &st.exact_error {
        c = c.child(
            text(e.clone())
                .key("versions/install-exact/error")
                .role("alert")
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    c
}

/// Installs what the exact-version field holds; chctl validates it (`invalid_version` comes
/// back inline).
pub fn install_exact(s: &mut AppState) {
    let v = s.versions.exact.text.trim().to_owned();
    if v.is_empty() || jobs::running_on(s, &v).is_some() {
        return;
    }
    jobs::install(s, &v, false, true);
}

fn available_len(s: &AppState) -> usize {
    s.versions
        .available
        .data
        .as_ref()
        .map_or(0, |l| l.versions.len())
}

fn available_id<'a>(s: &'a AppState, i: usize) -> Cow<'a, str> {
    let v = s
        .versions
        .available
        .data
        .as_ref()
        .and_then(|l| l.versions.get(i))
        .map_or("", |v| v.version.as_str());
    Cow::Owned(available_row_id(v))
}

fn available_cell(s: &AppState, i: usize, column: &str) -> Cell {
    let th = theme::theme();
    let k = th.kit;
    let Some(v) = s
        .versions
        .available
        .data
        .as_ref()
        .and_then(|l| l.versions.get(i))
    else {
        return Cell::text("");
    };
    let id = available_row_id(&v.version);
    let installed = minor_installed(s, &v.version, v.installed);
    let busy = jobs::running_on(s, &v.version).is_some();
    match column {
        "version" => {
            let mut r = row()
                .gap(8.0)
                .center_y()
                .child(text(v.version.clone()).font(k.ty.mono).color(k.c.text_base));
            if busy {
                r = r.child(running(s, &id, &v.version));
            }
            Cell::el(r)
        }
        "state" if installed => Cell::text("installed").muted(),
        "state" => Cell::text(""),
        "actions" => {
            let ver = v.version.clone();
            let b = if installed {
                let anchor = format!("{id}/use");
                let a = anchor.clone();
                action("Use", anchor, busy, move |s| open_use(s, &ver, a.clone()))
            } else {
                action("Install", format!("{id}/install"), busy, move |s| {
                    jobs::install(s, &ver, false, false);
                })
            };
            Cell::el(b)
        }
        _ => Cell::text(""),
    }
}

fn available_panel(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let st = &s.versions.available;
    let channels = col()
        .key("versions/channels")
        .w(360.0)
        .h_full()
        .gap(6.0)
        .child(section_title(vcx, "Channels", None))
        .children(CHANNELS.into_iter().map(|c| channel_row(s, vcx, c)))
        .child(el().h(4.0))
        .child(exact_field(s, vcx));
    let body = match (&st.data, &st.error, st.loading) {
        (_, _, true) if st.data.is_none() => loading(
            vcx,
            "versions/available/loading",
            "Checking builds.clickhouse.com…",
        ),
        (Some(_), _, _) => Table::new(
            |s: &AppState| &s.versions.available_table,
            |s: &mut AppState| &mut s.versions.available_table,
            available_len,
            available_id,
        )
        .name("Available versions")
        .column(TableColumn::new("version", "Minor").flex(1.0))
        .column(TableColumn::new("state", "").width(80.0))
        .column(
            TableColumn::new("actions", "")
                .width(96.0)
                .align(Align::End),
        )
        .cell(available_cell)
        .style(table_style(vcx))
        .build(s, k)
        .grow(1.0)
        .min_h(0.0),
        (None, Some(e), _) => remote_error(vcx, &e.message),
        (None, None, _) => loading(
            vcx,
            "versions/available/loading",
            "Checking builds.clickhouse.com…",
        ),
    };
    let minors = col()
        .key("versions/minors")
        .h_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(6.0)
        .child(section_title(
            vcx,
            "Available",
            Some("minor versions on builds.clickhouse.com".into()),
        ))
        .child(body);
    // Tall enough for five whole Available rows under the header (the list scrolls by rows).
    let p = panel("versions/available-panel", vcx).w_full().h(250.0);
    p.child(
        row()
            .w_full()
            .h_full()
            .min_h(0.0)
            .gap(20.0)
            .child(channels)
            .child(minors),
    )
}

fn remote_error(vcx: &ViewCtx<'_>, msg: &str) -> El {
    let k = vcx.th.kit;
    col()
        .key("versions/remote-error")
        .role("alert")
        .label(format!("Couldn't list downloadable versions: {msg}"))
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(6.0)
        .fill(k.c.bg_deep)
        .border(1.0, k.c.border_muted)
        .child(
            text("Couldn't list downloadable versions")
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .a11y_hidden(),
        )
        .child(
            text(msg.to_owned())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap()
                .a11y_hidden(),
        )
        .child(
            text("Installed versions still work offline.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .a11y_hidden(),
        )
        .child(
            row().child(
                small("Retry", ButtonVariant::Outline)
                    .on_press(|s: &mut AppState| s.versions.want(Read::Remote))
                    .build(k)
                    .key("versions/remote-error/retry"),
            ),
        )
}
