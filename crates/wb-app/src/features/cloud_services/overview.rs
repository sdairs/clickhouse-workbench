//! The Service page's Overview: every value from `cloud service get --json`, in cards (status,
//! location, endpoints, scaling, idle, network, warehouse, security and tags), the full response
//! as collapsed JSON, and the command behind it. The line builders are pure, for unit tests.

use rune::{El, Tx, col, row, text};
use rune_kit::{Collapsible, ControlSize, IconButton, IconButtonVariant, Spinner};
use wb_chctl::models::cloud_services::{Service, ServiceEndpoint};
use wb_core::TargetId;

use crate::feature::ViewCtx;
use crate::shell::TabId;
use crate::state::AppState;

use super::page::{self, Page, ServicePageTab};

pub static TAB: ServicePageTab = ServicePageTab {
    id: "overview",
    title: "Overview",
    applies: |id| matches!(id, TargetId::CloudService { .. }),
    view,
    polls: true,
};

/// The IP access entry that opens a service to every address.
pub const OPEN_TO_ALL: &str = "0.0.0.0/0";

/// `16.0` → `16`, `0.5` → `0.5`.
pub fn num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e12 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn range<T: PartialEq + Copy>(lo: T, hi: T, f: impl Fn(T) -> String) -> String {
    if lo == hi {
        f(lo)
    } else {
        format!("{}–{}", f(lo), f(hi))
    }
}

fn replicas(n: String, one: bool) -> String {
    format!("{n} {}", if one { "replica" } else { "replicas" })
}

/// The Scaling card's lines: mode, size, profile, "Now:" and the schedule.
pub fn scaling_lines(s: &Service) -> Vec<String> {
    let mut out = Vec::new();
    let mode = s.autoscaling_mode.as_deref();
    if let Some(m) = mode {
        out.push(format!("Autoscaling: {m}"));
    }
    let gib = |v: f64| num(v);
    let size = match mode {
        Some("horizontal") => match (s.min_replicas, s.max_replicas, s.replica_memory_gb) {
            (Some(lo), Some(hi), Some(mem)) => Some(format!(
                "{} × {} GiB",
                replicas(range(lo, hi, |n| n.to_string()), lo == hi && lo == 1),
                gib(mem)
            )),
            _ => None,
        },
        _ => match (
            s.num_replicas,
            s.min_replica_memory_gb,
            s.max_replica_memory_gb,
        ) {
            (Some(n), Some(lo), Some(hi)) => Some(format!(
                "{} × {} GiB",
                replicas(n.to_string(), n == 1),
                range(lo, hi, gib)
            )),
            (Some(n), _, _) => Some(replicas(n.to_string(), n == 1)),
            _ => None,
        },
    };
    out.extend(size);
    if let Some(p) = &s.profile {
        out.push(format!("Profile: {p}"));
    }
    if let Some(c) = &s.current_scaling {
        let reps = match (c.effective_min_replicas, c.effective_max_replicas) {
            (Some(lo), Some(hi)) => Some(replicas(
                range(lo, hi, |n| n.to_string()),
                lo == hi && lo == 1,
            )),
            _ => None,
        };
        let mem = match (
            c.effective_min_replica_memory_gb,
            c.effective_max_replica_memory_gb,
        ) {
            (Some(lo), Some(hi)) => Some(format!("{} GiB", range(lo, hi, gib))),
            _ => None,
        };
        let now: Vec<String> = [reps, mem].into_iter().flatten().collect();
        if !now.is_empty() {
            out.push(format!("Now: {}", now.join(" × ")));
        }
    }
    if s.scaling_schedule.as_ref().is_some_and(|v| !v.is_null()) {
        out.push("Scaling schedule set".to_owned());
    }
    out
}

/// The Idle card's line.
pub fn idle_line(s: &Service) -> String {
    match (s.idle_scaling, s.idle_timeout_minutes) {
        (Some(true), Some(m)) => format!("Idle scaling on · idles after {} min", num(m)),
        (Some(true), None) => "Idle scaling on".to_owned(),
        (Some(false), _) => "Idle scaling off · never idles".to_owned(),
        (None, _) => "Idle scaling not reported".to_owned(),
    }
}

/// `2026-03-04T09:30:00Z` → `2026-03-04 09:30 UTC`; anything else as given.
pub fn created_line(at: &str) -> String {
    let b = at.as_bytes();
    let utc = at.ends_with('Z') || at.ends_with("+00:00");
    if at.len() >= 16 && b.get(10) == Some(&b'T') && utc {
        format!("{} {} UTC", &at[..10], &at[11..16])
    } else {
        at.to_owned()
    }
}

/// `https://<host>:<port>` for an https endpoint.
pub fn https_url(e: &ServiceEndpoint) -> Option<String> {
    (e.protocol == "https").then(|| format!("https://{}:{}", e.host, e.port))
}

/// "just now", "12 s ago", "3 min ago", "2 h ago".
pub fn age(secs: f64) -> String {
    let s = secs.max(0.0);
    if s < 1.0 {
        "just now".into()
    } else if s < 60.0 {
        format!("{} s ago", s.floor() as i64)
    } else if s < 3600.0 {
        format!("{} min ago", (s / 60.0).floor() as i64)
    } else {
        format!("{} h ago", (s / 3600.0).floor() as i64)
    }
}

fn card(vcx: &ViewCtx<'_>, key: &str, title: &str, body: Vec<El>) -> El {
    let k = vcx.th.kit;
    col()
        .key(key)
        .role("group")
        .label(title.to_owned())
        .padding(12.0)
        .gap(6.0)
        .radius(8.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .child(
            text(title.to_owned())
                .role("heading")
                .font(k.ty.ui_medium)
                .color(k.c.text_strong),
        )
        .children(body)
}

/// Two cards side by side, sharing the width.
fn pair(a: El, b: El) -> El {
    let half = |e: El| e.grow(1.0).shrink().min_w(0.0).w(10.0);
    row().w_full().gap(12.0).child(half(a)).child(half(b))
}

fn wide(vcx: &ViewCtx<'_>, key: &str, title: &str, body: Vec<El>) -> El {
    card(vcx, key, title, body).w_full()
}

fn line(vcx: &ViewCtx<'_>, s: impl Into<String>) -> El {
    let k = vcx.th.kit;
    text(s.into()).font(k.ty.ui).color(k.c.text_base).wrap()
}

fn kv(vcx: &ViewCtx<'_>, key: &str, value: impl Into<String>) -> El {
    let k = vcx.th.kit;
    let value = value.into();
    row()
        .label(format!("{key}: {value}"))
        .w_full()
        .gap(8.0)
        .child(
            text(key.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .w(110.0)
                .a11y_hidden(),
        )
        .child(
            text(value.clone())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate()
                .help_when_truncated(value)
                .a11y_hidden(),
        )
}

fn copy_button(vcx: &ViewCtx<'_>, key: String, what: &str, value: String) -> El {
    let k = vcx.th.kit;
    IconButton::new(k.glyph.copy)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(format!("Copy {what}"))
        .help(format!("Copy {what}"))
        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(value.clone()))
        .build(k)
        .key(key)
}

fn mono(vcx: &ViewCtx<'_>, s: impl Into<String>) -> El {
    let k = vcx.th.kit;
    text(s.into())
        .font(k.ty.mono)
        .color(k.c.text_base)
        .selectable(true)
        .selection_color(k.selection())
}

pub fn view(s: &AppState, tab: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(p) = s.cloud_services.pages.get(&tab) else {
        return col();
    };
    let TargetId::CloudService { org, id } = &p.target else {
        return col();
    };
    let mut out = col().key("cloud_services/page/overview").w_full().gap(12.0);
    if let Some((code, message)) = &p.error {
        out = out.child(
            col()
                .key("cloud_services/page/error")
                .role("alert")
                .label(format!("Couldn't refresh: {code}"))
                .description(message.clone())
                .w_full()
                .padding(10.0)
                .gap(4.0)
                .radius(8.0)
                .fill(k.c.danger.bg)
                .border(1.0, k.c.danger.border)
                .child(
                    text(format!("Couldn't refresh · {code}"))
                        .font(k.ty.ui_medium)
                        .color(k.c.danger.fg),
                )
                .child(
                    text(message.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap(),
                ),
        );
    }
    let Some(svc) = &p.service else {
        return out
            .child(
                row()
                    .key("cloud_services/page/loading")
                    .role("status")
                    .label("Loading the service")
                    .gap(8.0)
                    .center_y()
                    .child(Spinner::new().size(14.0).build(k))
                    .child(
                        text("Loading…")
                            .font(k.ty.ui)
                            .color(k.c.text_muted)
                            .a11y_hidden(),
                    ),
            )
            .child(command(vcx, org, id));
    };
    let status = status_card(s, p, svc, vcx);
    let mut loc = vec![
        kv(vcx, "Provider", svc.provider.clone()),
        kv(vcx, "Region", svc.region.clone()),
    ];
    if let Some(b) = &svc.byoc_id {
        loc.push(kv(vcx, "BYOC", b.clone()));
    }
    let location = card(vcx, "cloud_services/page/location", "Location", loc);
    let scaling: Vec<El> = scaling_lines(svc)
        .into_iter()
        .map(|l| line(vcx, l))
        .collect();
    let scaling = card(vcx, "cloud_services/page/scaling", "Scaling", scaling);
    let idle = card(
        vcx,
        "cloud_services/page/idle",
        "Idle",
        vec![line(vcx, idle_line(svc))],
    );
    out.child(pair(status, location))
        .child(pair(scaling, idle))
        .child(pair(warehouse_card(svc, vcx), security_card(svc, vcx)))
        .child(endpoints(svc, vcx))
        .child(network(svc, vcx))
        .child(raw(p, tab, vcx))
        .child(command(vcx, org, id))
}

fn status_card(s: &AppState, p: &Page, svc: &Service, vcx: &ViewCtx<'_>) -> El {
    let mut lines = vec![kv(vcx, "State", svc.state.as_str())];
    if let Some(v) = &svc.clickhouse_version {
        lines.push(kv(vcx, "Version", v.clone()));
    }
    if let Some(c) = &svc.release_channel {
        lines.push(kv(vcx, "Release channel", c.clone()));
    }
    if let Some(at) = &svc.created_at {
        lines.push(kv(vcx, "Created", created_line(at)));
    }
    if let Some(at) = p.last_ok {
        lines.push(kv(vcx, "Refreshed", age(s.cloud_services.now - at)));
    }
    card(vcx, "cloud_services/page/status", "Status", lines)
}

fn yes_no(b: Option<bool>) -> &'static str {
    match b {
        Some(true) => "yes",
        Some(false) => "no",
        None => "not reported",
    }
}

fn warehouse_card(svc: &Service, vcx: &ViewCtx<'_>) -> El {
    let mut lines = Vec::new();
    match &svc.data_warehouse_id {
        Some(w) => {
            lines.push(kv(vcx, "Warehouse", w.clone()));
            let role = match svc.is_primary {
                Some(true) => "primary",
                Some(false) => "secondary",
                None => "not reported",
            };
            lines.push(kv(vcx, "Role", role));
        }
        None => lines.push(line(vcx, "Not in a warehouse")),
    }
    lines.push(kv(vcx, "Read-only", yes_no(svc.is_readonly)));
    card(vcx, "cloud_services/page/warehouse", "Warehouse", lines)
}

fn security_card(svc: &Service, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut lines = vec![
        kv(
            vcx,
            "Encryption",
            match svc.has_transparent_data_encryption {
                Some(true) => "transparent data encryption",
                Some(false) => "standard",
                None => "not reported",
            },
        ),
        kv(
            vcx,
            "Compliance",
            svc.compliance_type
                .clone()
                .unwrap_or_else(|| "none".to_owned()),
        ),
    ];
    if svc.tags.is_empty() {
        lines.push(kv(vcx, "Tags", "none"));
    } else {
        let mut tags = row().key("cloud_services/page/tags").gap(6.0).wrap();
        for t in &svc.tags {
            let label = if t.value.is_empty() {
                t.key.clone()
            } else {
                format!("{}={}", t.key, t.value)
            };
            tags = tags.child(
                row()
                    .label(label.clone())
                    .h(20.0)
                    .px(6.0)
                    .center()
                    .radius(4.0)
                    .fill(k.c.layer_03)
                    .child(
                        text(label)
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted)
                            .a11y_hidden(),
                    ),
            );
        }
        lines.push(tags);
    }
    card(
        vcx,
        "cloud_services/page/security",
        "Security and tags",
        lines,
    )
}

fn endpoints(svc: &Service, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let head = |t: &str, w: Option<f32>| {
        let e = text(t.to_owned())
            .font(k.ty.small_medium)
            .color(k.c.text_muted);
        match w {
            Some(w) => e.w(w),
            None => e.grow(1.0).shrink(),
        }
    };
    let mut rows_el = vec![
        row()
            .w_full()
            .gap(8.0)
            .a11y_hidden()
            .child(head("Protocol", Some(100.0)))
            .child(head("Host", None))
            .child(head("Port", Some(50.0)))
            .child(head("Username", Some(110.0)))
            .child(head("", Some(96.0))),
    ];
    if svc.endpoints.is_empty() {
        rows_el.push(line(vcx, "No endpoints reported"));
    }
    for e in &svc.endpoints {
        let base = format!(
            "cloud_services/page/endpoint/{}",
            super::rows::org_key(&e.protocol)
        );
        let user = e.username.clone().unwrap_or_default();
        let mut copies = row().w(96.0).gap(2.0).child(copy_button(
            vcx,
            format!("{base}/copy-host"),
            "host",
            e.host.clone(),
        ));
        if !user.is_empty() {
            copies = copies.child(copy_button(
                vcx,
                format!("{base}/copy-user"),
                "username",
                user.clone(),
            ));
        }
        if let Some(url) = https_url(e) {
            copies = copies.child(copy_button(vcx, format!("{base}/copy-url"), "URL", url));
        }
        rows_el.push(
            row()
                .key(base)
                .role("row")
                .label(format!(
                    "{} {}:{} {}",
                    e.protocol,
                    e.host,
                    e.port,
                    if user.is_empty() { "-" } else { &user }
                ))
                .w_full()
                .gap(8.0)
                .center_y()
                .child(mono(vcx, e.protocol.clone()).w(100.0).a11y_hidden())
                .child(
                    mono(vcx, e.host.clone())
                        .truncate()
                        .help_when_truncated(e.host.clone())
                        .grow(1.0)
                        .shrink()
                        .a11y_hidden(),
                )
                .child(mono(vcx, e.port.to_string()).w(50.0).a11y_hidden())
                .child(mono(vcx, user).w(110.0).truncate().a11y_hidden())
                .child(copies),
        );
    }
    wide(vcx, "cloud_services/page/endpoints", "Endpoints", rows_el)
}

fn network(svc: &Service, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut lines = Vec::new();
    if svc.ip_access_list.iter().any(|e| e.source == OPEN_TO_ALL) {
        lines.push(
            text("Open to all IPs")
                .key("cloud_services/page/open-to-all")
                .role("alert")
                .font(k.ty.ui_medium)
                .color(k.c.warning.fg),
        );
    }
    if svc.ip_access_list.is_empty() {
        lines.push(line(vcx, "No IP access entries: no address can connect"));
    }
    for (i, e) in svc.ip_access_list.iter().enumerate() {
        let desc = e.description.clone().unwrap_or_default();
        lines.push(
            row()
                .key(format!("cloud_services/page/ip/{i}"))
                .label(format!("{} {}", e.source, desc))
                .w_full()
                .gap(8.0)
                .child(mono(vcx, e.source.clone()).w(160.0).a11y_hidden())
                .child(text(desc).font(k.ty.ui).color(k.c.text_muted).a11y_hidden()),
        );
    }
    let n = svc.private_endpoint_ids.len();
    lines.push(kv(
        vcx,
        "Private endpoints",
        if n == 0 {
            "none".to_owned()
        } else {
            n.to_string()
        },
    ));
    wide(vcx, "cloud_services/page/network", "Network", lines)
}

fn raw(p: &Page, tab: TabId, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut c = Collapsible::new("All fields", p.raw_open).on_toggle(move |s: &mut AppState| {
        if let Some(p) = s.cloud_services.pages.get_mut(&tab) {
            p.raw_open ^= true;
            s.cloud_services.changed();
        }
    });
    if p.raw_open {
        let json = p
            .raw
            .as_ref()
            .and_then(|v| serde_json::to_string_pretty(v).ok())
            .unwrap_or_default();
        c = c.child(
            col()
                .w_full()
                .padding(10.0)
                .radius(6.0)
                .fill(k.c.layer_01)
                .child(mono(vcx, json).wrap()),
        );
    }
    c.build(k).key("cloud_services/page/raw")
}

fn command(vcx: &ViewCtx<'_>, org: &str, id: &str) -> El {
    let k = vcx.th.kit;
    let cmd = page::get_command(org, id);
    row()
        .key("cloud_services/page/command")
        .role("group")
        .label(format!("$ {cmd}"))
        .w_full()
        .gap(6.0)
        .center_y()
        .padding(8.0)
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            mono(vcx, format!("$ {cmd}"))
                .truncate()
                .help_when_truncated(cmd.clone())
                .grow(1.0)
                .shrink()
                .a11y_hidden(),
        )
        .child(copy_button(
            vcx,
            "cloud_services/page/command/copy".to_owned(),
            "command",
            cmd,
        ))
}
