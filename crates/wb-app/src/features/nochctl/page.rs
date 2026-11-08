//! The no-chctl page (`nochctl/page`): replaces the whole window while chctl is missing, too
//! old or unusable (02-ux "Empty, error and auth states").
//!
//! ```text
//!   [icon]  clickhousectl not found
//!           Workbench runs every server, service and sign-in through clickhousectl…
//!   Install         $ curl -fsSL https://clickhouse.com/cli | sh                ⧉
//!                   Or: npm install -g clickhousectl · pip install clickhousectl
//!   [Locate…] [Try again]
//!   Searched        ~/.local/bin · /opt/homebrew/bin · /usr/local/bin · …
//! ```
//!
//! Too old leads with the version found and **Update clickhousectl**, and shows the update's
//! output under it.

use rune::{Cx, El, ScrollSpec, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};
use wb_chctl::MIN_VERSION;

use super::{ALTERNATIVES, INSTALL, Phase, Pick, locate_pick, retry, searched_dirs, tilde, update};
use crate::scenes::app_icon;
use crate::shell::command_card;
use crate::state::AppState;
use crate::theme;

/// Headlines, per phase.
pub const MISSING: &str = "clickhousectl not found";
pub const TOO_OLD: &str = "clickhousectl needs an update";
/// FU-13's wording for a binary that can't run.
pub const BROKEN: &str = crate::features::cloud_auth::state::COULDNT_RUN;
/// The line under the headline.
pub const LEAD: &str = "ClickHouse Workbench runs every local server, Cloud service and sign-in \
                        through clickhousectl. Install it, or point Workbench at a copy you \
                        already have.";
/// Lines of update output shown (the last ones).
pub(super) const UPDATE_LINES: usize = 8;

/// The page, while chctl can't be used; `None` otherwise.
pub fn page(s: &AppState, cx: &mut Cx<AppState>) -> Option<El> {
    if !s.nochctl.shown() {
        return None;
    }
    let k = theme::kit();
    let n = &s.nochctl;
    let home = n.home.as_deref();
    let (title, line) = match &n.phase {
        Phase::TooOld { bin, found } => (
            TOO_OLD,
            format!(
                "Found clickhousectl {found} at {}. Workbench needs {MIN_VERSION} or later.",
                tilde(bin, home)
            ),
        ),
        // "/usr/local/bin/clickhousectl ran but didn't print a version" (FU-18 26).
        Phase::Broken { bin, reason, .. } => (
            BROKEN,
            match bin {
                Some(b) if reason == super::BAD_VERSION => format!("{} {reason}", tilde(b, home)),
                Some(b) => format!("{}: {reason}", tilde(b, home)),
                None => reason.clone(),
            },
        ),
        _ => (MISSING, LEAD.to_owned()),
    };
    let too_old = matches!(n.phase, Phase::TooOld { .. });
    let mut body = col()
        .w_full()
        .max_w(640.0)
        .gap(24.0)
        .child(header(k, title, &line, too_old));
    // Too old leads with the update; otherwise installing comes first.
    if too_old {
        body = body
            .child(actions(s, k, true))
            .child(update_block(s, k))
            .child(field(k, "Install", install(k)));
    } else {
        body = body
            .child(field(k, "Install", install(k)))
            .child(actions(s, k, false));
    }
    if let Some(why) = refused(s, k) {
        body = body.child(why);
    }
    if let Phase::Broken {
        output: Some(out), ..
    } = &n.phase
    {
        body = body.child(field(
            k,
            "Details",
            details(
                k,
                "nochctl/broken-details",
                "Output of --version",
                out,
                n.details_open,
            ),
        ));
    }
    // Once a binary was found, the search list is history: collapsed (FU-18 26).
    let found = matches!(
        n.phase,
        Phase::TooOld { .. } | Phase::Broken { bin: Some(_), .. }
    );
    if found {
        body = body.child(field(
            k,
            "Searched",
            rune_kit::Collapsible::new("Where Workbench looked", n.searched_open)
                .child(searched(s, k))
                .on_toggle(|s: &mut AppState| s.nochctl.searched_open ^= true)
                .build(k)
                .key("nochctl/searched-toggle"),
        ));
    } else {
        body = body.child(field(k, "Searched", searched(s, k)));
    }
    let inset = cx.titlebar_inset().max(28.0);
    Some(rune_kit::root(
        col()
            .key("nochctl/page")
            .role("main")
            .label(title)
            .w_full()
            .h_full()
            .fill(k.c.page)
            .child(el().key("nochctl/titlebar").w_full().h(inset).window_drag())
            .child(
                col()
                    .key("nochctl/scroll")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(col().w_full().px(16.0).py(32.0).items_center().child(body)),
            ),
        Vec::new(),
    ))
}

fn header(k: &Kit, title: &str, line: &str, too_old: bool) -> El {
    let line = text(line.to_owned())
        .key("nochctl/message")
        .font(k.ty.body)
        .color(if too_old {
            k.c.text_base
        } else {
            k.c.text_muted
        })
        .wrap();
    row()
        .w_full()
        // The text lines up with the fields' content column (caption 84 + gap 16).
        .gap(36.0)
        .items_start()
        .child(app_icon::mark(64.0))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(8.0)
                .child(
                    text(title.to_owned())
                        .key("nochctl/title")
                        .role("heading")
                        .font(rune::TextStyle::new(22.0, 600.0).lh(28.0))
                        .color(k.c.text_strong)
                        .wrap(),
                )
                .child(line),
        )
}

/// A caption column, then the content.
fn field(k: &Kit, caption: &str, content: El) -> El {
    row()
        .w_full()
        .gap(16.0)
        .items_start()
        .child(
            text(caption.to_owned())
                .font(k.ty.ui_medium)
                .color(k.c.text_muted)
                .w(84.0)
                .pt(8.0),
        )
        .child(col().grow(1.0).shrink().min_w(0.0).gap(8.0).child(content))
}

fn install(k: &Kit) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(
            col()
                .key("nochctl/install-command")
                .label(INSTALL)
                .w_full()
                .child(command_card(k, INSTALL, "nochctl/copy")),
        )
        .child(
            text(format!(
                "Or: {}. Then press Try again.",
                ALTERNATIVES.join(" · ")
            ))
            .key("nochctl/alternatives")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .selectable(true)
            .wrap(),
        )
}

fn actions(s: &AppState, k: &Kit, too_old: bool) -> El {
    let n = &s.nochctl;
    let checking = matches!(n.pick, Pick::Checking(_));
    let updating = n.update.as_ref().is_some_and(|u| u.running);
    let busy = n.searching || checking || updating;
    let mut r = row().w_full().gap(8.0).flex_wrap().pl(100.0);
    if too_old {
        r = r.child(
            Button::new(if updating {
                "Updating…"
            } else {
                "Update clickhousectl"
            })
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Regular)
            .disabled(busy)
            .on_press_tx(update)
            .build(k)
            .key("nochctl/update"),
        );
    }
    r.child(
        Button::new(if checking { "Checking…" } else { "Locate…" })
            .variant(if too_old {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::Submit
            })
            .control_size(ControlSize::Regular)
            .disabled(busy)
            .on_press_tx(locate_pick)
            .build(k)
            .key("nochctl/locate"),
    )
    .child(
        Button::new(if n.searching {
            "Searching…"
        } else {
            "Try again"
        })
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .disabled(busy)
        .on_press_tx(retry)
        .build(k)
        .key("nochctl/retry"),
    )
}

/// Why the last pick was refused.
fn refused(s: &AppState, k: &Kit) -> Option<El> {
    let Pick::Refused(why) = &s.nochctl.pick else {
        return None;
    };
    Some(
        text(why.clone())
            .key("nochctl/locate-error")
            .role("alert")
            .font(k.ty.ui)
            .color(k.c.danger.fg)
            .wrap()
            .pl(100.0),
    )
}

/// Each searched directory once, in search order.
fn searched(s: &AppState, k: &Kit) -> El {
    let n = &s.nochctl;
    let dirs: Vec<String> = searched_dirs(&n.searched)
        .iter()
        .map(|d| tilde(d, n.home.as_deref()))
        .collect();
    let mut list = col()
        .key("nochctl/searched")
        .role("list")
        .label(format!("Searched: {}", dirs.join(", ")))
        .w_full()
        .gap(2.0)
        .padding(10.0)
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text("Looked for clickhousectl, then chctl, in:")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .pb(4.0)
                .a11y_hidden(),
        );
    if dirs.is_empty() {
        list = list.child(
            text("Nothing yet.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .a11y_hidden(),
        );
    }
    for d in dirs {
        list = list.child(
            text(d)
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .truncate()
                .a11y_hidden(),
        );
    }
    list
}

/// The update's output and outcome, once it started.
fn update_block(s: &AppState, k: &Kit) -> El {
    let Some(u) = &s.nochctl.update else {
        return text("Updating installs the latest release in place, then Workbench looks again.")
            .key("nochctl/update-note")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .wrap()
            .pl(100.0);
    };
    let from = u.lines.len().saturating_sub(UPDATE_LINES);
    let mut out = col()
        .key("nochctl/update-output")
        .role("log")
        .w_full()
        .gap(2.0)
        .padding(10.0)
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text("$ clickhousectl update --json")
                .font(k.ty.mono)
                .color(k.c.text_muted)
                .truncate(),
        );
    for l in &u.lines[from..] {
        out = out.child(
            text(l.clone())
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .truncate(),
        );
    }
    let status = if u.running {
        Some((
            "Running clickhousectl update…".to_owned(),
            k.c.text_muted,
            false,
        ))
    } else if let Some(e) = &u.error {
        // The shared envelope (FU-18 26): a message, Details with chctl's text, Retry.
        let retry = rune_kit::Button::new("Retry")
            .variant(rune_kit::ButtonVariant::Neutral)
            .control_size(rune_kit::ControlSize::Small)
            .on_press_tx(super::update)
            .build(k)
            .key("nochctl/update-retry");
        let env = crate::widgets::error_envelope::build(
            k,
            crate::widgets::error_envelope::Envelope {
                key: "nochctl/update-error",
                title: "Couldn't update clickhousectl",
                message: "clickhousectl update failed; the installed version is unchanged.",
                details: Some(e),
                guidance: &[],
                open: s.nochctl.details_open,
            },
            |s: &mut AppState| s.nochctl.details_open ^= true,
            vec![retry],
        );
        return col().w_full().pl(100.0).gap(8.0).child(out).child(env);
    } else {
        super::update_summary(&u.lines).map(|l| (l, k.c.text_muted, false))
    };
    if let Some((line, color, alert)) = status {
        let t = text(line)
            .key("nochctl/update-status")
            .font(k.ty.ui)
            .color(color)
            .wrap()
            .pt(4.0);
        out = out.child(if alert { t.role("alert") } else { t });
    }
    col().w_full().pl(100.0).child(out)
}

/// A Details disclosure over `body` in the mono face.
fn details(k: &Kit, key: &str, caption: &str, body: &str, open: bool) -> El {
    rune_kit::Collapsible::new(caption.to_owned(), open)
        .child(
            text(body.to_owned())
                .key(format!("{key}/text"))
                .font(k.ty.mono)
                .color(k.c.text_muted)
                .wrap()
                .selectable(true)
                .selection_color(k.selection()),
        )
        .on_toggle(|s: &mut AppState| s.nochctl.details_open ^= true)
        .build(k)
        .key(key.to_owned())
}
