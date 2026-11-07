//! The inspector for a selected record: its label, the full command, cwd, env names (never
//! values), when it started, how long it took, its outcome with exit and error code, its target,
//! actor and invocation id. The shell's Commands section carries the runnable line with a copy
//! button.

use rune::{El, col, row, text};
use wb_chctl::{CommandRecord, Outcome};
use wb_core::command_log;
use wb_core::secrets::Redactor;

use super::view::{outcome, place};
use super::{DOCK_ID, selected_record};
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::shell;
use crate::state::AppState;

/// The inspector shows a record's budget wait only past this.
pub const QUEUED_SHOWN_MS: u64 = 100;

pub fn inspector(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, .. } = sel else {
        return None;
    };
    if *feature != DOCK_ID {
        return None;
    }
    let r = selected_record(s)?;
    let title = r.label.clone().unwrap_or_else(|| {
        let words: Vec<&str> = r
            .args
            .iter()
            .take_while(|a| !a.starts_with('-'))
            .take(3)
            .map(String::as_str)
            .collect();
        format!("clickhousectl {}", words.join(" "))
    });
    Some(Inspector {
        title: Redactor::global().redact(&title).into_owned(),
        body: body(s, r, vcx),
        commands: vec![command_log::shell_line(r)],
    })
}

fn body(s: &AppState, r: &CommandRecord, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let label = |t: &str| text(t.to_owned()).font(k.ty.small).color(k.c.text_faint);
    // Everything shown passes WB-048's value redaction, previous-session records included.
    let red = |t: String| Redactor::global().redact(&t).into_owned();
    let value = |t: String| {
        text(red(t))
            .font(k.ty.ui)
            .color(k.c.text_base)
            .wrap()
            .w_full()
    };
    let mono = |t: String| {
        text(red(t))
            .font(k.ty.mono)
            .color(k.c.text_base)
            .selectable(true)
            .selection_color(k.selection())
            .wrap()
            .w_full()
    };
    let field = |name: &str, v: El| col().w_full().gap(2.0).child(label(name)).child(v);

    let mut status = row().gap(6.0).center_y().child(outcome(th, &r.outcome));
    if let Outcome::Failed { exit, .. } = &r.outcome {
        status = status.child(
            text(format!("exit {exit}"))
                .font(k.ty.mono)
                .color(k.c.text_muted),
        );
    }
    let mut out = col()
        .key("commandlog/inspector")
        .w_full()
        .gap(12.0)
        .child(field("Outcome", status))
        .child(field(
            "Command",
            shell::command_card(
                k,
                &red(command_log::command_text(r)),
                "commandlog/inspector/copy-command",
            ),
        ));
    let cwd = r.cwd.as_ref().map_or_else(
        || "— (the app's working directory)".to_owned(),
        |d| d.display().to_string(),
    );
    out = out
        .child(field("Working directory", mono(cwd)))
        .child(field("Where", value(place(s, r))));
    if !r.env_names.is_empty() {
        out = out.child(field(
            "Environment (names only)",
            mono(r.env_names.join(" ")),
        ));
    }
    let took = r
        .duration_ms
        .map_or_else(|| "—".to_owned(), command_log::duration);
    out = out
        .child(field("Started", mono(command_log::utc_iso(r.started_at))))
        .child(field("Duration", value(took)));
    // FU-20: time waiting for the Cloud request budget (a token or a rate-limit pause).
    if let Some(q) = r.queued_ms.filter(|q| *q > QUEUED_SHOWN_MS) {
        out = out.child(
            field(
                "Queued for the Cloud budget",
                value(command_log::duration(q)),
            )
            .key("commandlog/inspector/queued"),
        );
    }
    if let Some(t) = &r.target {
        out = out.child(field("Target", mono(t.clone())));
    }
    let kind = if r.mutating { "mutating" } else { "read" };
    out.child(field("Run", value(format!("{kind} · {}", r.actor))))
        .child(field(
            "Invocation id",
            text(r.invocation_id.to_string())
                .font(k.ty.mono)
                .color(k.c.text_muted)
                .selectable(true)
                .truncate()
                .w_full(),
        ))
}
