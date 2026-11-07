//! The inspector for a selected job: status, target, its steps with timings, the error envelope
//! (message, expandable details, guidance as text) and, as the shell's Commands section, every
//! invocation it issued.

use rune::{El, Span, col, row, text};
use rune_kit::Collapsible;
use wb_core::{Job, JobState};

use super::{elapsed, status_icon, status_line, target_name};
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::shell;
use crate::state::AppState;

/// A step or job under way: 02-ux keeps "running" for the green ● of a running server, and
/// the job's spinner is amber.
const IN_PROGRESS: &str = "in progress";

/// The status word beside the job's icon: [`IN_PROGRESS`] while it runs, else its state key.
fn state_word(st: &JobState) -> &'static str {
    match st {
        JobState::Running { .. } => IN_PROGRESS,
        _ => st.key(),
    }
}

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

    let state = super::shown_state(s, j);
    let partly =
        matches!(&state, JobState::Failed { error, .. } if error.code == super::PARTLY_FAILED);
    let status = row()
        .gap(6.0)
        .center_y()
        .child(status_icon(th, &state))
        .child(
            text(format!(
                "{} · {}",
                if partly {
                    "partly failed"
                } else {
                    state_word(&state)
                },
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
    if !matches!(state, JobState::Failed { .. }) {
        out = out.child(field("Now", value(status_line(j))));
    }
    if let JobState::Failed {
        error,
        maybe_applied,
    } = &state
    {
        let mut e = col().w_full().gap(6.0).child(value(error.message.clone()));
        if !partly {
            e = e.child(
                text(format!("code: {}", error.code))
                    .font(k.ty.mono)
                    .color(k.c.text_muted),
            );
        }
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
            let (line, spans) = hint(g);
            e = e.child(
                text(line)
                    .spans(spans)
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
        let outcome = h.outcome.as_deref().unwrap_or(IN_PROGRESS);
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

/// A guidance line as `→ text`, with its commands (from `clickhousectl` to the end) and flags
/// (`--tcp-port`) in mono, neither breaking inside itself ([`shell::no_break`]).
fn hint(g: &str) -> (String, Vec<Span>) {
    let mut out = String::from("→ ");
    let mut spans = Vec::new();
    let mut in_command = false;
    for (i, word) in g.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        in_command |= word == "clickhousectl";
        let code = word.trim_end_matches(['.', ',', ':', ';', ')']);
        if in_command || code.starts_with("--") {
            let start = out.len();
            out.push_str(&shell::no_break(code));
            spans.push(Span::new(start, out.len()).mono());
            out.push_str(&word[code.len()..]);
        } else {
            out.push_str(word);
        }
    }
    (out, spans)
}

#[cfg(test)]
mod hint_tests {
    use super::hint;

    #[test]
    fn commands_and_flags_are_mono_and_unbroken() {
        let (line, spans) = hint("Start it on free ports with --http-port and --tcp-port.");
        let mono: Vec<&str> = spans
            .iter()
            .map(|s| &line[s.start as usize..s.end as usize])
            .collect();
        assert_eq!(
            mono,
            [
                "-\u{2060}-\u{2060}http-\u{2060}port",
                "-\u{2060}-\u{2060}tcp-\u{2060}port"
            ]
        );
        assert!(line.ends_with("port."));
        let (line, spans) =
            hint("See which servers hold their ports: clickhousectl local clickhouse list");
        assert_eq!(spans.len(), 4);
        assert!(line.starts_with("→ See"));
        assert!(spans.iter().all(|s| s.mono));
    }
}
