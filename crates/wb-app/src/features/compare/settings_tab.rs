//! The Settings page (WB-039 "Settings tab"): three groups, each the names present on either side
//! whose values differ: session settings with `changed` (`system.settings`), server settings with
//! `changed` (`system.server_settings`) and, for Cloud targets, the service's configured settings
//! (`cloud service settings list`). Settings Cloud always changes are tagged "Cloud default" from
//! [`cloud_defaults.toml`](cloud_defaults.toml), not hidden. Settings the app's own request set
//! (`readonly`, `log_comment`, the pinned output settings) are left out.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use rune::{El, col, row, text};
use rune_kit::{Badge, BadgeVariant};

use super::compare::NameValue;
use super::{CloudSettings, Run, target_name};
use crate::feature::ViewCtx;
use crate::state::AppState;

/// The built-in Cloud defaults.
#[derive(Debug, Default, serde::Deserialize)]
pub struct CloudDefaults {
    #[serde(default)]
    pub session: BTreeSet<String>,
    #[serde(default)]
    pub server: BTreeSet<String>,
    #[serde(default)]
    pub service: BTreeSet<String>,
}

pub fn cloud_defaults() -> &'static CloudDefaults {
    static D: OnceLock<CloudDefaults> = OnceLock::new();
    D.get_or_init(|| toml::from_str(include_str!("cloud_defaults.toml")).unwrap_or_default())
}

/// Session settings every compare request changes itself.
const OWN: &[&str] = &[
    "readonly",
    "log_comment",
    "default_format",
    "cancel_http_readonly_queries_on_client_close",
    "enable_http_compression",
    "wait_end_of_query",
    "output_format_json_quote_denormals",
    "output_format_json_validate_utf8",
    "output_format_json_named_tuples_as_objects",
    "output_format_decimal_trailing_zeros",
    "date_time_output_format",
];

/// A settings group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Session,
    Server,
    Service,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Group::Session => "Session settings (system.settings, changed)",
            Group::Server => "Server settings (system.server_settings, changed)",
            Group::Service => "Cloud service settings (service-level values)",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Group::Session => "session",
            Group::Server => "server",
            Group::Service => "service",
        }
    }

    fn defaults(self) -> &'static BTreeSet<String> {
        let d = cloud_defaults();
        match self {
            Group::Session => &d.session,
            Group::Server => &d.server,
            Group::Service => &d.service,
        }
    }
}

/// One differing name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingDiff {
    pub name: String,
    pub left: Option<String>,
    pub right: Option<String>,
    pub cloud_default: bool,
}

/// The names in `left` or `right` whose values differ (absent counts as a value), sorted;
/// `cloud` says a side is a Cloud service, which turns the Cloud-default tag on.
pub fn differing(
    group: Group,
    left: &[(String, String)],
    right: &[(String, String)],
    cloud: bool,
) -> Vec<SettingDiff> {
    let own = |n: &str| group == Group::Session && OWN.contains(&n);
    let l: BTreeMap<&str, &str> = left
        .iter()
        .filter(|(n, _)| !own(n))
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect();
    let r: BTreeMap<&str, &str> = right
        .iter()
        .filter(|(n, _)| !own(n))
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect();
    let names: BTreeSet<&str> = l.keys().chain(r.keys()).copied().collect();
    names
        .into_iter()
        .filter(|n| l.get(n) != r.get(n))
        .map(|n| SettingDiff {
            name: n.to_owned(),
            left: l.get(n).map(|v| (*v).to_owned()),
            right: r.get(n).map(|v| (*v).to_owned()),
            cloud_default: cloud && group.defaults().contains(n),
        })
        .collect()
}

fn pairs(v: &[NameValue]) -> Vec<(String, String)> {
    v.iter()
        .map(|r| (r.name.clone(), r.value.clone()))
        .collect()
}

/// The groups for a run: `(group, rows)` or why the group is missing.
pub fn groups(run: &Run) -> Vec<(Group, Result<Vec<SettingDiff>, String>)> {
    let cloud = run.pair.left.key().starts_with("cloud-service")
        || run.pair.right.key().starts_with("cloud-service");
    let (l, r) = (run.sides[0].data(), run.sides[1].data());
    let mut out = Vec::new();
    match (l, r) {
        (Some(l), Some(r)) => {
            out.push((
                Group::Session,
                Ok(differing(
                    Group::Session,
                    &pairs(&l.session),
                    &pairs(&r.session),
                    cloud,
                )),
            ));
            out.push((
                Group::Server,
                Ok(differing(
                    Group::Server,
                    &pairs(&l.server),
                    &pairs(&r.server),
                    cloud,
                )),
            ));
        }
        _ => {
            let why = "Both sides must load first.".to_owned();
            out.push((Group::Session, Err(why.clone())));
            out.push((Group::Server, Err(why)));
        }
    }
    if cloud {
        let side = |c: &CloudSettings| match c {
            CloudSettings::NotCloud => Ok(Vec::new()),
            CloudSettings::Ready(v) => Ok(v.clone()),
            CloudSettings::Loading => Err("Reading the service's settings…".to_owned()),
            CloudSettings::Failed(e) => Err(e.clone()),
        };
        // A service-level value the session already shows with the same values is said once,
        // under Session (FU-19: `async_insert` was listed twice).
        let session: Vec<SettingDiff> = out
            .iter()
            .filter(|(g, _)| *g == Group::Session)
            .filter_map(|(_, r)| r.as_ref().ok())
            .flatten()
            .cloned()
            .collect();
        let rows = match (side(&run.cloud[0]), side(&run.cloud[1])) {
            (Ok(a), Ok(b)) => Ok(differing(Group::Service, &a, &b, true)
                .into_iter()
                .filter(|d| {
                    !session
                        .iter()
                        .any(|x| x.name == d.name && x.left == d.left && x.right == d.right)
                })
                .collect()),
            (Err(e), _) | (_, Err(e)) => Err(e),
        };
        out.push((Group::Service, rows));
    }
    out
}

fn cell(v: &Option<String>, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    match v {
        Some(v) => text(v.clone())
            .font(k.ty.mono)
            .color(k.c.text_base)
            .truncate()
            .shrink()
            .min_w(0.0)
            .help(v.clone()),
        None => text("not changed").font(k.ty.small).color(k.c.text_faint),
    }
}

fn group_view(
    g: Group,
    rows: &Result<Vec<SettingDiff>, String>,
    s: &AppState,
    vcx: &ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let mut c = col()
        .key(format!("compare/settings/{}", g.id()))
        .w_full()
        .gap(4.0)
        .child(
            text(g.title())
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_muted),
        );
    let run = s.compare.run.as_ref();
    let names = run.map(|r| (target_name(s, &r.pair.left), target_name(s, &r.pair.right)));
    match rows {
        Err(e) => c = c.child(text(e.clone()).font(k.ty.ui).color(k.c.text_muted).wrap()),
        Ok(v) if v.is_empty() => {
            c = c.child(
                text("No differences")
                    .key(format!("compare/settings/{}/none", g.id()))
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
            );
        }
        Ok(v) => {
            let (ln, rn) = names.unwrap_or_default();
            let head = |t: String| {
                text(t)
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .w(0.0)
                    .grow(1.0)
            };
            c = c.child(
                row()
                    .w_full()
                    .gap(12.0)
                    .py(4.0)
                    .child(head("Setting".into()))
                    .child(head(ln))
                    .child(head(rn))
                    .child(row().w(96.0)),
            );
            for d in v {
                let tag = if d.cloud_default {
                    Badge::new("Cloud default")
                        .variant(BadgeVariant::Subtle)
                        .build(k)
                        .key(format!(
                            "compare/settings/{}/{}/cloud-default",
                            g.id(),
                            d.name
                        ))
                } else {
                    row()
                };
                c = c.child(
                    row()
                        .key(format!("compare/settings/{}/{}", g.id(), d.name))
                        .w_full()
                        .gap(12.0)
                        .py(3.0)
                        .center_y()
                        .child(
                            text(d.name.clone())
                                .font(k.ty.mono)
                                .color(k.c.text_strong)
                                .truncate()
                                .w(0.0)
                                .grow(1.0),
                        )
                        .child(row().w(0.0).grow(1.0).min_w(0.0).child(cell(&d.left, vcx)))
                        .child(row().w(0.0).grow(1.0).min_w(0.0).child(cell(&d.right, vcx)))
                        .child(row().w(96.0).child(tag)),
                );
            }
        }
    }
    c
}

/// The Settings page.
pub fn page(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(run) = s.compare.run.as_ref() else {
        return col();
    };
    let mut c = col().key("compare/settings").w_full().gap(18.0).child(
        text("Only names whose values differ. Settings this app's own requests set are left out.")
            .font(k.ty.small)
            .color(k.c.text_faint),
    );
    for (g, rows) in groups(run) {
        c = c.child(group_view(g, &rows, s, vcx));
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kv(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    fn seed(file: &str) -> Vec<(String, String)> {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/compare")
            .join(file);
        let rows: super::super::load::SideRows =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap_or_default())
                .unwrap_or_default();
        pairs(&rows.settings)
    }

    #[test]
    fn only_differing_names_and_cloud_defaults_tagged() {
        let d = differing(
            Group::Session,
            &seed("local-seed.json"),
            &seed("cloud-seed.json"),
            true,
        );
        let names: Vec<&str> = d.iter().map(|x| x.name.as_str()).collect();
        // `readonly` is the app's own; both sides set it.
        assert_eq!(
            names,
            [
                "async_insert",
                "cloud_mode",
                "cloud_mode_engine",
                "distributed_ddl_output_mode",
                "max_threads"
            ]
        );
        let tagged: Vec<&str> = d
            .iter()
            .filter(|x| x.cloud_default)
            .map(|x| x.name.as_str())
            .collect();
        assert_eq!(
            tagged,
            [
                "cloud_mode",
                "cloud_mode_engine",
                "distributed_ddl_output_mode",
                "max_threads"
            ]
        );
        assert_eq!(d[0].left, None);
        assert_eq!(d[0].right.as_deref(), Some("1"));
        assert_eq!(d[4].left.as_deref(), Some("8"));

        // Equal values are not listed; without a Cloud side nothing is tagged.
        let same = differing(
            Group::Server,
            &kv(&[("a", "1"), ("path", "/x")]),
            &kv(&[("a", "1"), ("path", "/y")]),
            false,
        );
        assert_eq!(same.len(), 1);
        assert!(!same[0].cloud_default);
        // Service settings: the chctl fixture against a side with none.
        let l: wb_chctl::models::cloud_service_settings::ServiceSettingsList = wb_chctl::decode(
            include_str!("../../../../../fixtures/chctl/cloud-service-settings-list.json"),
        )
        .unwrap_or_default();
        let svc = differing(Group::Service, &[], &l.pairs(), true);
        assert_eq!(svc.len(), 4);
        assert!(svc.iter().all(|x| !x.cloud_default));
        assert!(cloud_defaults().session.contains("cloud_mode"));
    }
}
