//! The inspector for a selected event (`activity/inspector`): when, who (and how sure), where,
//! then every source record: chctl argv (redacted) with cwd, exit, error code and duration; the
//! journal line's fields; the Cloud activity fields with "Refresh record"; each DDL statement in a
//! selectable mono block with its query id, user and client, "Open in query tab" (on that target,
//! not run) and "Copy". The commands behind it close the panel, each with a copy button.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit};
use wb_core::activity::{
    ActivityEvent, Confidence, SourceRecord, local_day, local_hms, utc_micros,
};
use wb_core::command_log::shell_line;
use wb_core::projects::abbreviate_home;

use super::timeline::{actor_text, outcome_hue};
use super::{KIND, key_part, target_name};
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::state::AppState;

fn field(k: &Kit, name: &str, value: impl Into<String>) -> El {
    let value = value.into();
    let v = text(value.clone())
        .font(k.ty.small)
        .color(k.c.text_base)
        .selectable(true)
        .selection_color(k.selection())
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    // An id has nowhere to wrap: cut it with "…" and keep it whole in the tooltip.
    let v = if value.contains(char::is_whitespace) {
        v.wrap()
    } else {
        v.truncate().help_when_truncated(value)
    };
    row()
        .w_full()
        .gap(8.0)
        .child(
            text(name.to_owned())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w(88.0),
        )
        .child(v)
}

/// An id field (FU-17): the value cut with "…" as [`field`] does, and a copy button beside it
/// that copies the whole id. `key` keys the button.
fn id_field(k: &Kit, name: &str, value: impl Into<String>, key: String) -> El {
    let value = value.into();
    let copy = value.clone();
    field(k, name, value).center_y().child(
        IconButton::new(k.glyph.copy)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label(format!("Copy {name}"))
            .help(format!("Copy {name}"))
            .on_press_tx(move |_: &mut AppState, tx: &mut rune::Tx| tx.copy(copy.clone()))
            .build(k)
            .key(key),
    )
}

/// `activity/inspector/copy/<i>/<name>`, spaces as `-`.
fn copy_key(i: usize, name: &str) -> String {
    format!("activity/inspector/copy/{i}/{}", name.replace(' ', "-"))
}

fn section(k: &Kit, key: String, title: &str) -> El {
    col().key(key).w_full().gap(4.0).pt(8.0).child(
        text(title.to_owned())
            .font(k.ty.small_medium)
            .color(k.c.text_muted),
    )
}

fn sql_block(k: &Kit, sql: &str) -> El {
    col()
        .key("activity/inspector/sql")
        .w_full()
        .padding(8.0)
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text(sql.to_owned())
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .selection_color(k.selection())
                .wrap(),
        )
}

fn record_view(s: &AppState, e: &ActivityEvent, r: &SourceRecord, i: usize, k: &Kit) -> El {
    let off = s.activity.offset_secs;
    match r {
        SourceRecord::Command(c) => {
            let mut sec = section(
                k,
                format!("activity/inspector/source/{i}"),
                "chctl (command log)",
            )
            .child(crate::shell::command_card(
                k,
                &wb_core::command_log::command_text(c),
                format!("activity/inspector/copy-command/{i}"),
            ));
            if let Some(cwd) = &c.cwd {
                sec = sec.child(field(k, "cwd", abbreviate_home(cwd)));
            }
            let exit = match &c.outcome {
                wb_chctl::Outcome::Ok => "0".to_owned(),
                wb_chctl::Outcome::Failed { exit, code } => match code {
                    Some(code) => format!("{exit} · {code}"),
                    None => exit.to_string(),
                },
                other => format!("{other:?}").to_lowercase(),
            };
            sec = sec.child(field(k, "exit", exit));
            if let Some(ms) = c.duration_ms {
                sec = sec.child(field(k, "duration", format!("{ms} ms")));
            }
            sec.child(id_field(
                k,
                "invocation",
                c.invocation_id.to_string(),
                copy_key(i, "invocation"),
            ))
        }
        SourceRecord::Journal(j) => {
            let mut sec = section(k, format!("activity/inspector/source/{i}"), "chctl journal")
                .child(field(k, "command", format!("clickhousectl {}", j.command)))
                .child(field(k, "actor", j.actor.id.clone()));
            if let Some(sid) = &j.session {
                sec = sec.child(id_field(k, "session", sid.clone(), copy_key(i, "session")));
            }
            if let Some(o) = &j.outcome {
                let code = j
                    .error_code
                    .as_deref()
                    .map(|c| format!(" · {c}"))
                    .unwrap_or_default();
                sec = sec.child(field(k, "outcome", format!("{o}{code}")));
            }
            if let Some(ms) = j.duration_ms {
                sec = sec.child(field(k, "duration", format!("{ms} ms")));
            }
            if !j.flags.is_empty() {
                sec = sec.child(field(k, "flags", j.flags.join(", ")));
            }
            sec
        }
        SourceRecord::Cloud(c) => {
            let a = &c.activity;
            let mut sec = section(
                k,
                format!("activity/inspector/source/{i}"),
                "Cloud activity",
            )
            .child(field(k, "type", a.kind().to_owned()))
            .child(field(
                k,
                "created",
                a.created_at.clone().unwrap_or_default(),
            ));
            let pairs = [
                (
                    "actor type",
                    a.actor_type.as_ref().map(|t| t.as_str().to_owned()),
                ),
                ("actor id", a.actor_id.clone()),
                ("actor", a.actor_details.clone()),
                ("IP address", a.actor_ip_address.clone()),
                ("user agent", a.user_agent.clone()),
                ("service", a.service_id.clone()),
                ("key update", a.key_update_type.clone()),
                ("id", a.id.clone()),
            ];
            for (n, v) in pairs {
                if let Some(v) = v.filter(|v| !v.is_empty()) {
                    sec = sec.child(if matches!(n, "actor id" | "service" | "id") {
                        id_field(k, n, v, copy_key(i, n))
                    } else {
                        field(k, n, v)
                    });
                }
            }
            let ev = e.id.clone();
            let busy = s.activity.refresh_call.is_some();
            // A real button (FU-17), on its own line under the fields it refreshes.
            sec.child(
                row().w_full().pt(4.0).child(
                    Button::new(if busy {
                        "Refreshing…"
                    } else {
                        "Refresh record"
                    })
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(busy)
                    .help("Read this entry again with `cloud activity get`")
                    .on_press(move |s: &mut AppState| super::fetch::refresh_record(s, &ev))
                    .build(k)
                    .key("activity/inspector/refresh"),
                ),
            )
        }
        SourceRecord::Ddl(d) => ddl_view(s, d, i, k, off, true),
    }
}

fn ddl_view(
    s: &AppState,
    d: &wb_core::activity::DdlRow,
    i: usize,
    k: &Kit,
    off: i32,
    first: bool,
) -> El {
    let r = &d.row;
    let mut sec = section(
        k,
        format!("activity/inspector/source/{i}"),
        "DDL (system.query_log)",
    )
    .child(sql_block(k, &r.query))
    .child(field(
        k,
        "when",
        format!("{} {}", local_day(r.at(), off), local_hms(r.at(), off)),
    ))
    .child(id_field(
        k,
        "query_id",
        r.query_id.clone(),
        copy_key(i, "query_id"),
    ))
    .child(field(k, "user", r.user.clone()));
    let client = [r.client_name.as_str(), r.http_user_agent.as_str()]
        .into_iter()
        .filter(|c| !c.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    if !client.is_empty() {
        sec = sec.child(field(k, "client", client));
    }
    let address = r.address.strip_prefix("::ffff:").unwrap_or(&r.address);
    if !address.is_empty() {
        sec = sec.child(field(k, "address", address.to_owned()));
    }
    if !r.exception.is_empty() {
        sec = sec.child(field(k, "error", r.exception.clone()));
    }
    let (target, sql, db) = (
        d.target.clone(),
        r.query.clone(),
        Some(r.current_database.clone()).filter(|d| !d.is_empty()),
    );
    let copy = r.query.clone();
    let name = target_name(s, &d.target);
    sec.child(
        row()
            .gap(6.0)
            .flex_wrap()
            .child(
                Button::new("Open in query tab")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .help(format!(
                        "A new query tab on {name} with this statement (not run)"
                    ))
                    .on_press(move |s: &mut AppState| {
                        crate::features::history::open_sql(s, target.clone(), db.clone(), &sql);
                    })
                    .build(k)
                    .key(if first {
                        "activity/inspector/open-query".to_owned()
                    } else {
                        format!("activity/inspector/open-query/{i}")
                    }),
            )
            .child(
                Button::new("Copy")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |_: &mut AppState, tx| tx.copy(copy.clone()))
                    .build(k)
                    .key(format!("activity/inspector/copy-sql/{i}")),
            ),
    )
}

/// The commands behind an event: each chctl record's command line, `cloud activity get` for a
/// Cloud entry.
fn commands(e: &ActivityEvent) -> Vec<String> {
    e.sources
        .iter()
        .filter_map(|r| match r {
            SourceRecord::Command(c) => Some(shell_line(c)),
            SourceRecord::Cloud(c) => c.activity.id.as_ref().map(|id| {
                format!(
                    "clickhousectl cloud activity get {id} --org-id {} --json",
                    c.org
                )
            }),
            _ => None,
        })
        .collect()
}

/// `Feature::inspector`.
pub fn inspect(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != KIND {
        return None;
    }
    let e = s.activity.store.get(id)?;
    let k = vcx.th.kit;
    let off = s.activity.offset_secs;
    let (hue, word) = outcome_hue(&e.outcome);
    let mut who = actor_text(s, e);
    if e.confidence == Confidence::Inferred {
        who = format!("{who} · inferred");
    }
    let mut body = col()
        .key("activity/inspector")
        .w_full()
        .gap(6.0)
        .child(
            text(e.summary.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .wrap(),
        )
        .child(field(
            k,
            "when",
            format!(
                "{} {} (UTC {})",
                local_day(e.at, off),
                local_hms(e.at, off),
                &utc_micros(e.at)[..19]
            ),
        ))
        .child(field(k, "actor", who));
    if let Some(why) = &e.why {
        body = body.child(field(k, "why", why.clone()));
    }
    if let Some(t) = &e.target {
        body = body.child(field(k, "target", target_name(s, t)));
    }
    let code = match &e.outcome {
        wb_core::activity::Outcome::Failed { code: Some(c) } => format!(" · {c}"),
        _ => String::new(),
    };
    body = body.child(field(k, "kind", e.kind.label())).child(
        row()
            .gap(8.0)
            .center_y()
            .child(
                text("outcome")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .w(88.0),
            )
            .child(super::timeline::outcome_glyph(&e.outcome, hue, *vcx.th))
            .child(
                text(format!("{word}{code}"))
                    .font(k.ty.small)
                    .color(k.c.text_base),
            ),
    );
    for (i, r) in e.sources.iter().enumerate() {
        body = body.child(record_view(s, e, r, i, k));
    }
    let children = s.activity.store.children(e);
    for (j, c) in children.iter().enumerate() {
        for r in &c.sources {
            if let SourceRecord::Ddl(d) = r {
                body = body.child(
                    col()
                        .key(format!("activity/inspector/child/{}", key_part(&c.id)))
                        .w_full()
                        .child(ddl_view(
                            s,
                            d,
                            e.sources.len() + j,
                            k,
                            off,
                            j == 0 && e.sql().is_none(),
                        )),
                );
            }
        }
    }
    let mut cmds = commands(e);
    for c in &children {
        cmds.extend(commands(c));
    }
    Some(Inspector {
        title: "Activity".to_owned(),
        body,
        commands: cmds,
    })
}
