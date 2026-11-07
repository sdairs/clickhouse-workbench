//! What a Cloud service row says: its detail ([`row_detail`], WB-017's table), its status dot,
//! and the order rows come in ([`ordered`]): services of one warehouse group under the primary,
//! the rest by name.

use std::collections::BTreeMap;

use wb_core::{Scope, Status, Target, TargetId};

use crate::theme::StatusHue;

/// A row's key: `cloud_services/row/<target key>` (the key encodes `/`).
pub fn row_key(id: &TargetId) -> String {
    format!("cloud_services/row/{}", id.key())
}

/// An org id as an element-key part: `%` and `/` percent-encoded, like `TargetId::key()`.
pub fn org_key(org: &str) -> String {
    org.replace('%', "%25").replace('/', "%2F")
}

/// Cloud states that are on their way somewhere: the rows spin, the org's list is boosted and
/// an open page polls every 5 s.
pub const TRANSITIONAL: &[&str] = &[
    "starting",
    "stopping",
    "awaking",
    "provisioning",
    "terminating",
    "softdeleting",
];

/// Whether `t` is in a transitional state (by its Cloud `state`, else its status).
pub fn transitional(t: &Target) -> bool {
    match t.facts.cloud_state.as_deref() {
        Some(st) => TRANSITIONAL.contains(&st),
        None => matches!(
            t.status,
            Status::Starting | Status::Stopping | Status::Awaking | Status::Provisioning
        ),
    }
}

/// `25.8.1.8909` → `25.8`.
pub fn short_version(v: &str) -> String {
    let mut parts = v.split('.');
    match (parts.next(), parts.next()) {
        (Some(a), Some(b)) => format!("{a}.{b}"),
        _ => v.to_owned(),
    }
}

/// The detail column of WB-017's status table.
pub fn row_detail(t: &Target) -> String {
    let state = t.facts.cloud_state.as_deref().unwrap_or("");
    match t.status {
        Status::Running => t.version.as_deref().map(short_version).unwrap_or_default(),
        Status::Idle => "idle".to_owned(),
        // 02-ux's word (and chctl's state), everywhere: "awaking", never "waking".
        Status::Awaking => "awaking".to_owned(),
        Status::Stopping if t.facts.lifecycle.is_some() => "deleting".to_owned(),
        Status::Starting => "starting".to_owned(),
        Status::Stopping => "stopping".to_owned(),
        Status::Provisioning => "provisioning".to_owned(),
        Status::Stopped => "stopped".to_owned(),
        Status::Degraded if !state.is_empty() => state.to_owned(),
        Status::Degraded => "degraded".to_owned(),
        Status::Failed => "failed".to_owned(),
        Status::Unknown => t.facts.raw_state.clone().unwrap_or_default(),
        Status::Unreachable => "unreachable".to_owned(),
    }
}

/// [`row_detail`] with `· read-only` for a read-only secondary shown under its primary.
pub fn row_detail_at(t: &Target, depth: u8) -> String {
    let d = row_detail(t);
    if depth == 0 || t.facts.read_only != Some(true) {
        return d;
    }
    if d.is_empty() {
        "read-only".to_owned()
    } else {
        format!("{d} · read-only")
    }
}

/// The status dot's hue, and whether it pulses (02-ux status vocabulary).
pub fn status_hue(t: &Target) -> (StatusHue, bool) {
    match t.status {
        Status::Running => (StatusHue::Running, false),
        Status::Idle => (StatusHue::Transition, false),
        Status::Starting | Status::Stopping | Status::Awaking | Status::Provisioning => {
            (StatusHue::Transition, true)
        }
        Status::Stopped => (StatusHue::Stopped, false),
        Status::Failed | Status::Unreachable | Status::Degraded => (StatusHue::Failed, false),
        Status::Unknown => (StatusHue::Unknown, false),
    }
}

/// The services of `org`, in sidebar order, each with its depth: a warehouse's primary at 0
/// with the other members under it at 1; everything else at 0. Top-level rows sort by name
/// (then id), members under a primary too.
pub fn ordered<'a>(targets: impl Iterator<Item = &'a Target>, org: &str) -> Vec<(u8, &'a Target)> {
    let scope = Scope::CloudOrg(org.to_owned());
    let mut mine: Vec<&Target> = targets.filter(|t| scope.contains(t)).collect();
    mine.sort_by(|a, b| {
        (a.display_name.as_str(), a.id.key()).cmp(&(b.display_name.as_str(), b.id.key()))
    });
    // The primary of each warehouse with more than one member present.
    let mut members: BTreeMap<&str, usize> = BTreeMap::new();
    for t in &mine {
        if let Some(w) = t.facts.warehouse.as_deref() {
            *members.entry(w).or_default() += 1;
        }
    }
    let mut primaries: BTreeMap<&str, &TargetId> = BTreeMap::new();
    for t in &mine {
        if let Some(w) = t.facts.warehouse.as_deref()
            && members.get(w).copied().unwrap_or(0) > 1
            && t.facts.primary == Some(true)
        {
            primaries.entry(w).or_insert(&t.id);
        }
    }
    let under = |t: &Target| -> Option<&TargetId> {
        let w = t.facts.warehouse.as_deref()?;
        let p = primaries.get(w)?;
        (*p != &t.id).then_some(*p)
    };
    let mut out = Vec::with_capacity(mine.len());
    for t in &mine {
        if under(t).is_some() {
            continue;
        }
        out.push((0, *t));
        for m in &mine {
            if under(m) == Some(&t.id) {
                out.push((1, *m));
            }
        }
    }
    out
}

// ── names win in sidebar rows (FU-08) ────────────────────────────────────────

/// How a row's detail fits beside its name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DetailFit {
    /// Name and detail both fit.
    Full,
    /// Only the detail's first `n` ` · ` parts fit beside the whole name: they show whole, the
    /// rest go (FU-12: never a cut "25.8 ·…").
    Lead(usize),
    /// Not even the detail's first part fits beside the whole name: no detail.
    Drop,
}

/// The kit row's fixed horizontal parts: the list's 8 pt inset each side, the row's 8 pt
/// padding each side, the 16 pt avatar and its 6 pt gap.
const ROW_FIXED: f32 = 8.0 * 2.0 + 8.0 * 2.0 + 16.0 + 6.0;
/// The kit row's indent per depth level.
const ROW_INDENT: f32 = 16.0;
/// The gap between a row's children.
const ROW_GAP: f32 = 6.0;

/// The width of a tag chip (`prod`, `staging?`, `PG`): its text plus 6 pt each side, and the
/// row gap before it.
pub fn chip_w(k: &rune_kit::Kit, label: &str) -> f32 {
    let font = rune::TextStyle {
        line_height: 12.0,
        ..k.ty.small_medium
    };
    rune::text::measure(label, &[], font, None).0 + 12.0 + ROW_GAP
}

/// Whether `detail` fits beside `name` in a sidebar `sidebar_w` wide at `depth`, with
/// `extras` points of chips and marks after it. The name always shows whole when it can; the
/// detail gives way first, a ` · ` part at a time, and is never cut mid-part.
pub fn fit_detail(
    k: &rune_kit::Kit,
    sidebar_w: f32,
    depth: u8,
    name: &str,
    detail: &str,
    extras: f32,
) -> DetailFit {
    if detail.is_empty() {
        return DetailFit::Full;
    }
    let room = sidebar_w - ROW_FIXED - f32::from(depth) * ROW_INDENT - extras;
    let name_w = rune::text::measure(name, &[], k.ty.ui, None).0;
    let detail_w = rune::text::measure(detail, &[], k.ty.small, None).0;
    let left = room - name_w - ROW_GAP;
    if detail_w <= left {
        return DetailFit::Full;
    }
    let parts: Vec<&str> = detail.split(" · ").collect();
    for n in (1..parts.len()).rev() {
        let lead = parts[..n].join(" · ");
        if rune::text::measure(&lead, &[], k.ty.small, None).0 <= left {
            return DetailFit::Lead(n);
        }
    }
    DetailFit::Drop
}

/// The first `n` ` · ` parts of `detail`, for [`DetailFit::Lead`].
pub fn lead(detail: &str, n: usize) -> String {
    detail.split(" · ").take(n).collect::<Vec<_>>().join(" · ")
}

/// A shortened detail as a trailing text, for [`DetailFit::Lead`].
pub fn lead_detail(k: &rune_kit::Kit, detail: &str) -> rune::El {
    rune::text(detail.to_owned())
        .key("detail")
        .font(k.ty.small)
        .color(k.c.text_faint)
        .a11y_hidden()
}
