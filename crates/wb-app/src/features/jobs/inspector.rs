//! The inspector for a selected job: status, target, its steps with timings, the error envelope
//! (message, expandable details, guidance as text) and, as the shell's Commands section, every
//! invocation it issued.

use rune::{El, col, row, text};
use rune_kit::Collapsible;
use wb_core::{Job, JobState};

use super::{elapsed, status_icon, status_line, target_name};
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::state::AppState;

pub fn inspector(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != super::DOCK_ID {
        return None;
    }
    let j = s.jobs.runner.job(wb_core::JobId(id.parse().ok()?))?;
    Some(Inspector {
        title: j.spec.title.clone(),
        body: body(s, j, vcx),
        commands: j.commands.clone(),
    })
}

fn body(s: &AppState, j: &Job, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let label = |t: &str| text(t.to_owned()).font(k.ty.small).color(k.c.text_faint);
    let value = |t: String| text(t).font(k.ty.ui).color(k.c.text_base).wrap().w_full();
    let field = |name: &str, v: El| col().w_full().gap(2.0).child(label(name)).child(v);

    let status = row()
        .gap(6.0)
        .center_y()
        .child(status_icon(th, &j.state))
        .child(
            text(format!(
                "{} · {}",
                j.state.key(),
                elapsed(j.elapsed(s.jobs.now))
            ))
            .font(k.ty.ui)
            .color(k.c.text_base),
        );
    let mut out = col()
        .key("jobs/inspector")
        .w_full()
        .gap(12.0)
        .child(field("Status", status));
    if let Some(t) = &j.spec.target {
        out = out.child(field("Target", value(target_name(s, t))));
    }
    if !matches!(j.state, JobState::Failed { .. }) {
        out = out.child(field("Now", value(status_line(j))));
    }
    if let JobState::Failed {
        error,
        maybe_applied,
    } = &j.state
    {
        let mut e = col()
            .w_full()
            .gap(6.0)
            .child(value(error.message.clone()))
            .child(
                text(format!("code: {}", error.code))
                    .font(k.ty.mono)
                    .color(k.c.text_muted),
            );
        if *maybe_applied {
            e = e.child(value(
                "It may have partly applied: Re-check reads the state; nothing is retried."
                    .to_owned(),
            ));
        }
        if error.is_auth() {
            e = e.child(value(
                "Sign in to ClickHouse Cloud with an API key, then start it again.".to_owned(),
            ));
        }
        if let Some(d) = &error.details {
            let id = j.id;
            let open = s.jobs.details_open.contains(&id);
            e = e.child(
                Collapsible::new("Details", open)
                    .ghost()
                    .child(
                        text(d.clone())
                            .font(k.ty.mono)
                            .color(k.c.text_base)
                            .selectable(true)
                            .wrap()
                            .w_full(),
                    )
                    .on_toggle(move |s: &mut AppState| {
                        let o = &mut s.jobs.details_open;
                        match o.iter().position(|x| *x == id) {
                            Some(i) => {
                                o.remove(i);
                            }
                            None => o.push(id),
                        }
                    })
                    .build(k)
                    .key("jobs/inspector/details"),
            );
        }
        for g in &error.guidance {
            e = e.child(
                text(format!("→ {g}"))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .wrap()
                    .w_full(),
            );
        }
        out = out.child(field("Error", e));
    }
    if let Some(n) = &j.note {
        out = out.child(field("Note", value(n.clone())));
    }
    let mut steps = col().w_full().gap(4.0);
    for h in &j.history {
        let secs = h
            .secs
            .map(elapsed)
            .unwrap_or_else(|| elapsed((s.jobs.now - h.started_at).max(0.0)));
        let tries = match h.attempts {
            0 | 1 => String::new(),
            n => format!(" · {n} reads"),
        };
        let outcome = h.outcome.as_deref().unwrap_or("running");
        steps = steps.child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    text(format!("{}. {}", h.step + 1, h.label))
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .shrink()
                        .truncate(),
                )
                .child(
                    text(format!("{outcome} · {secs}{tries}"))
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        );
    }
    out.child(field("Steps", steps))
}
