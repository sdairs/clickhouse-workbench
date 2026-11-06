//! The inspector for a selected remote: status, host and ports, TLS and CA, user, password
//! (saved in the keychain / none), version, uptime, last seen and last probe, the failure class
//! and message, Retry and Edit, the probe SQL, and where Workbench keeps it. There is no
//! clickhousectl command behind a remote yet (CHG-03).

use std::path::Path;
use std::time::{Duration, SystemTime};

use rune::{Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_core::TargetId;
use wb_core::command_log::utc_hms;
use wb_core::remotes::{HealthState, PROBE_SQL, age_text, status_for, uptime_text};
use wb_core::secrets::Backend;

use crate::feature::{Inspector, Selection, ViewCtx};
use crate::features::env_tags::badge;
use crate::state::AppState;
use crate::theme;

use super::sidebar;

/// Where the registry lives, until clickhousectl holds remotes.
pub const STORED: &str = "Stored by Workbench in ~/.clickhouse/workbench/remotes.toml (until \
                          clickhousectl supports remotes, CHG-03).";

/// A CA path, shortened: `…/<parent>/<file>`.
pub fn short_path(p: &Path) -> String {
    let parts: Vec<String> = p
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .filter(|c| c != "/")
        .collect();
    match parts.len() {
        0..=2 => p.display().to_string(),
        n => format!("…/{}/{}", parts[n - 2], parts[n - 1]),
    }
}

fn when(t: SystemTime, now: SystemTime) -> String {
    let ago = age_text(now.duration_since(t).unwrap_or(Duration::ZERO));
    format!("{} UTC · {ago} ago", utc_hms(t))
}

pub fn inspect(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { id, .. } = sel else {
        return None;
    };
    let TargetId::Remote { id } = TargetId::from_key(id)? else {
        return None;
    };
    let r = s.remotes.registry.by_id(id)?;
    let h = s.remotes.probes.health(id);
    let now = super::now(s);
    let k = vcx.th.kit;
    let c = &k.c;
    let line = |t: String| text(t).font(k.ty.ui).color(c.text_base).wrap();
    let faint = |t: String| text(t).font(k.ty.small).color(c.text_faint).wrap();
    let kv = |key: &str, label: &str, value: String| {
        row()
            .key(format!("remotes/inspector/{key}"))
            .w_full()
            .gap(8.0)
            .child(
                text(label.to_owned())
                    .font(k.ty.small_medium)
                    .color(c.text_muted)
                    .w(80.0),
            )
            .child(
                text(value.clone())
                    .font(k.ty.ui)
                    .color(c.text_base)
                    .grow(1.0)
                    .shrink()
                    .truncate()
                    .help_when_truncated(value),
            )
    };
    let status = match status_for(h) {
        wb_core::Status::Running => "running",
        wb_core::Status::Failed => "authentication failed",
        wb_core::Status::Unknown => "not probed yet",
        _ => "unreachable",
    };
    let mut status_line = status.to_owned();
    if let HealthState::Ok { version, .. } = h {
        status_line = format!("{status} · {version}");
    }
    let mut status_row = row()
        .gap(6.0)
        .center_y()
        .child(theme::status_dot(vcx.th.t, sidebar::status_hue(h), false))
        .child(line(status_line));
    let env = s
        .inventory
        .store
        .get(&r.target_id())
        .and_then(|t| t.env.as_ref());
    if let Some(b) = badge::env_badge(env, vcx.th) {
        status_row = status_row.child(b);
    }
    let mut body = col()
        .key("remotes/inspector")
        .w_full()
        .gap(8.0)
        .child(status_row)
        .child(line(format!("Remote · {}", r.group)));
    if let HealthState::Failing { class, message, .. } = h {
        body = body.child(
            col()
                .key("remotes/inspector/failure")
                .role("alert")
                .label(format!("{}: {message}", class.label()))
                .w_full()
                .padding(10.0)
                .gap(4.0)
                .radius(6.0)
                .fill(c.danger.bg)
                .border(1.0, c.danger.border)
                .child(
                    text(class.label())
                        .font(k.ty.ui_medium)
                        .color(c.danger.fg)
                        .a11y_hidden(),
                )
                .child(
                    text(message.clone())
                        .font(k.ty.small)
                        .color(c.danger.fg)
                        .wrap()
                        .a11y_hidden(),
                ),
        );
    }
    let (retry_id, edit_id) = (id, id);
    body = body.child(
        row()
            .key("remotes/inspector/actions")
            .gap(6.0)
            .wrap()
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                        super::retry(s, retry_id);
                        tx.wake_after(Duration::ZERO);
                    })
                    .build(k)
                    .key("remotes/retry"),
            )
            .child(
                Button::new("Edit…")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| super::dialog::open_edit(s, edit_id))
                    .build(k)
                    .key("remotes/inspector/edit"),
            ),
    );
    body = body.child(kv("host", "Host", wb_core::remotes::url_host(&r.host)));
    let ports = match r.native_port {
        Some(n) => format!("{} {} · native {n}", proto(r.tls), r.http_port),
        None => format!("{} {}", proto(r.tls), r.http_port),
    };
    body = body.child(kv("ports", "Ports", ports));
    let tls = match (&r.tls, &r.ca_path) {
        (false, _) => "off".to_owned(),
        (true, None) => "on · system roots".to_owned(),
        (true, Some(p)) => format!("on · CA {}", short_path(p)),
    };
    body = body.child(kv("tls", "TLS", tls));
    body = body.child(kv("user", "User", r.user.clone()));
    let keychain = s
        .remotes
        .secrets
        .as_ref()
        .is_none_or(|c| c.store().backend() == Backend::Keychain);
    let password = match (&r.secret_ref, keychain) {
        (None, _) => "none".to_owned(),
        (Some(_), true) => "saved in keychain".to_owned(),
        (Some(_), false) => "saved for this session (memory store)".to_owned(),
    };
    body = body.child(kv("password", "Password", password));
    if let Some(db) = &r.database {
        body = body.child(kv("database", "Database", db.clone()));
    }
    match h {
        HealthState::Ok {
            version,
            uptime,
            at,
        } => {
            body = body
                .child(kv("version", "Version", version.clone()))
                .child(kv("uptime", "Uptime", uptime_text(*uptime)))
                .child(kv("last-seen", "Last seen", when(*at, now)));
        }
        HealthState::Failing {
            last_seen, version, ..
        } => {
            if let Some(v) = version {
                body = body.child(kv("version", "Version", v.clone()));
            }
            let seen = last_seen.map_or_else(|| "never".to_owned(), |t| when(t, now));
            body = body.child(kv("last-seen", "Last seen", seen));
        }
        HealthState::Unknown => {}
    }
    if let Some(t) = s.remotes.probes.last_probe(id) {
        body = body.child(kv("last-probe", "Last probe", when(t, now)));
    }
    body = body
        .child(
            text("Health probe, every 30 s")
                .font(k.ty.small_medium)
                .color(c.text_muted),
        )
        .child(
            col()
                .key("remotes/inspector/sql")
                .w_full()
                .padding(8.0)
                .radius(6.0)
                .fill(c.layer_01)
                .border(1.0, c.border_muted)
                .child(
                    text(PROBE_SQL)
                        .font(k.ty.mono)
                        .color(c.text_base)
                        .selectable(true)
                        .selection_color(k.selection()),
                ),
        )
        .child(faint(STORED.to_owned()).key("remotes/inspector/stored"));
    Some(Inspector {
        title: r.name.clone(),
        body,
        commands: Vec::new(),
    })
}

fn proto(tls: bool) -> &'static str {
    if tls { "HTTPS" } else { "HTTP" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_shorten_to_the_last_two_parts() {
        assert_eq!(
            short_path(Path::new("/fixture/certs/onprem-ca.pem")),
            "…/certs/onprem-ca.pem"
        );
        assert_eq!(short_path(Path::new("/ca.pem")), "/ca.pem");
    }
}
