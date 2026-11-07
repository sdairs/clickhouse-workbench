//! What a local server row says and shows: its detail ([`row_detail`], WB-012's status table),
//! the job overlay (a WB-010 job starting or stopping it), its status dot, the order rows come in
//! ([`ordered`]), and the row builders by engine ([`BUILDERS`]).
//!
//! Registration point: an engine's row builder is one `&<path>::<BUILDER>,` line in
//! [`BUILDERS`] (WB-015 adds Postgres). A project section renders, in `BUILDERS` order, every
//! target of that project whose engine has a builder; targets of other engines are left out.

use std::path::Path;

use rune::El;
use wb_core::{Engine, JobState, Location, Protocol, Status, Target, TargetId};

use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::theme::StatusHue;

/// One engine's row builder: `build(s, t, ctx, vcx)` is the row of `t`.
pub struct RowBuilder {
    pub engine: Engine,
    pub build: fn(&AppState, &Target, &RowCtx, &mut ViewCtx<'_>) -> El,
}

/// Where a row is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowCtx {
    /// The row's element key.
    pub key: String,
    /// Its section's refresh failed: draw it dimmed.
    pub stale: bool,
}

#[rustfmt::skip]
pub static BUILDERS: &[&RowBuilder] = &[
    &super::sections::CLICKHOUSE_ROWS,
    &crate::features::local_postgres::rows::POSTGRES_ROWS,
];

/// The builder for `engine`, if one is registered.
pub fn builder(engine: Engine) -> Option<&'static RowBuilder> {
    BUILDERS.iter().copied().find(|b| b.engine == engine)
}

/// `local_servers/row/<target key>` (the key encodes `/`).
pub fn row_key(id: &TargetId) -> String {
    format!("local_servers/row/{}", id.key())
}

/// `local_servers/global/<target key>`.
pub fn global_key(id: &TargetId) -> String {
    format!("local_servers/global/{}", id.key())
}

/// `26.9.1.1312` → `26.9`.
pub fn short_version(v: &str) -> String {
    let mut parts = v.split('.');
    match (parts.next(), parts.next()) {
        (Some(a), Some(b)) => format!("{a}.{b}"),
        _ => v.to_owned(),
    }
}

/// The detail column of WB-012's status table, from the target alone: the version (shortened)
/// when chctl reported one, blank for `Unknown`. Never invents a version.
pub fn row_detail(t: &Target) -> String {
    match t.status {
        Status::Unknown => String::new(),
        _ => t.version.as_deref().map(short_version).unwrap_or_default(),
    }
}

/// A WB-010 job acting on a target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobOverlay {
    /// `Starting` or `Stopping`.
    pub status: Status,
    /// The step it is on, the row's detail.
    pub label: String,
}

/// What a local lifecycle job's argv does: `local clickhouse start …` (or the hidden `local
/// server …` alias) starts, `stop`/`stop-all`/`remove` stop.
fn lifecycle(args: &[String]) -> Option<Status> {
    let [local, group, verb, ..] = args else {
        return None;
    };
    if local != "local" || !matches!(group.as_str(), "clickhouse" | "server" | "postgres") {
        return None;
    }
    match verb.as_str() {
        "start" => Some(Status::Starting),
        "stop" | "stop-all" | "remove" => Some(Status::Stopping),
        _ => None,
    }
}

/// The unfinished job on `id` that starts or stops it (its first lifecycle step decides which).
pub fn job_overlay(s: &AppState, id: &TargetId) -> Option<JobOverlay> {
    let key = id.key();
    s.jobs
        .runner
        .jobs()
        .filter(|j| !j.state.is_finished() && j.spec.target.as_deref() == Some(key.as_str()))
        .find_map(|j| {
            let status = j
                .spec
                .steps
                .iter()
                .find_map(|st| lifecycle(&st.inv().args))?;
            let label = match j.state {
                JobState::Queued => j.spec.steps.first().map(|st| st.label().to_owned()),
                _ => j.step_label().map(str::to_owned),
            }
            .unwrap_or_default();
            Some(JobOverlay { status, label })
        })
}

/// The ClickHouse servers in `project` an unfinished Start job is creating that no list has
/// yet (FU-12 13), by name, each with its job overlay.
pub fn pending_starts(s: &AppState, project: &Path) -> Vec<(TargetId, JobOverlay)> {
    let mut out: Vec<(TargetId, JobOverlay)> = s
        .jobs
        .runner
        .jobs()
        .filter(|j| !j.state.is_finished())
        .filter_map(|j| TargetId::from_key(j.spec.target.as_deref()?))
        .filter(|id| {
            matches!(id, TargetId::LocalClickHouse { project: p, .. } if p == project)
                && s.inventory.store.get(id).is_none()
        })
        .filter_map(|id| {
            let ov = job_overlay(s, &id).filter(|o| o.status == Status::Starting)?;
            Some((id, ov))
        })
        .collect();
    out.sort_by_key(|a| a.0.key());
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

/// The status a row shows: the job's, else the target's.
pub fn row_status(t: &Target, overlay: Option<&JobOverlay>) -> Status {
    overlay.map_or(t.status, |o| o.status)
}

/// The detail a row shows: the job's step, else [`row_detail`].
pub fn row_detail_at(t: &Target, overlay: Option<&JobOverlay>) -> String {
    overlay.map_or_else(|| row_detail(t), |o| o.label.clone())
}

/// The status dot's hue, and whether it pulses (02-ux status vocabulary).
pub fn status_hue(status: Status) -> (StatusHue, bool) {
    match status {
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

/// The status as a word ("running", "stopped").
pub fn status_word(status: Status) -> &'static str {
    match status {
        Status::Running => "running",
        Status::Stopped => "stopped",
        Status::Starting => "starting",
        Status::Stopping => "stopping",
        Status::Idle => "idle",
        Status::Awaking => "waking",
        Status::Provisioning => "provisioning",
        Status::Degraded => "degraded",
        Status::Failed => "failed",
        Status::Unknown => "unknown",
        Status::Unreachable => "unreachable",
    }
}

/// The project a local target is in.
pub fn project_of(t: &Target) -> Option<&Path> {
    match &t.location {
        Location::Local { project } => Some(project),
        _ => None,
    }
}

/// `default` first, then names ascending (then keys, for ties). Never by status: rows would jump
/// on refresh.
pub fn sort(list: &mut [&Target]) {
    list.sort_by(|a, b| {
        let rank = |t: &Target| {
            (
                t.display_name != "default",
                t.display_name.clone(),
                t.id.key(),
            )
        };
        rank(a).cmp(&rank(b))
    });
}

/// The targets a project section shows: every engine with a builder, in [`BUILDERS`] order,
/// each engine's rows by [`sort`].
pub fn ordered<'a>(targets: impl Iterator<Item = &'a Target>, project: &Path) -> Vec<&'a Target> {
    let here: Vec<&Target> = targets.filter(|t| project_of(t) == Some(project)).collect();
    let mut out = Vec::new();
    for b in BUILDERS {
        let mut mine: Vec<&Target> = here
            .iter()
            .copied()
            .filter(|t| t.kind == b.engine)
            .collect();
        sort(&mut mine);
        out.extend(mine);
    }
    out
}

/// The HTTP URL of a server, `http://localhost:<http_port>`, when chctl reported the port.
pub fn http_url(t: &Target) -> Option<String> {
    t.endpoints
        .iter()
        .find(|e| e.protocol == Protocol::Http)
        .map(|e| format!("http://{}:{}", e.host, e.port))
}

/// The port of the first endpoint speaking `p`.
pub fn port(t: &Target, p: Protocol) -> Option<u16> {
    t.endpoints.iter().find(|e| e.protocol == p).map(|e| e.port)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use std::path::PathBuf;

    use wb_chctl::models::local_servers::ServerList;
    use wb_core::{Source, TargetFacts, map};

    use super::*;

    fn acme() -> PathBuf {
        PathBuf::from("/fixture/acme")
    }

    fn fixture(name: &str) -> ServerList {
        let p = wb_chctl::fake::fixtures_dir().join("chctl").join(name);
        let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p:?}: {e}"));
        wb_chctl::decode(&text).unwrap_or_else(|e| panic!("{p:?}: {e}"))
    }

    fn target(name: &str, status: Status, version: Option<&str>) -> Target {
        Target {
            id: TargetId::LocalClickHouse {
                project: acme(),
                name: name.into(),
            },
            display_name: name.into(),
            kind: Engine::ClickHouse,
            location: Location::Local { project: acme() },
            env: None,
            status,
            version: version.map(str::to_owned),
            endpoints: Vec::new(),
            facts: TargetFacts::default(),
            last_refreshed: 0.0,
            source: Source::LocalClickHouseList,
        }
    }

    #[test]
    fn project_list_running_shows_the_short_version() {
        let t = target("default", Status::Running, Some("26.9.1.1312"));
        assert_eq!(row_detail(&t), "26.9");
    }

    #[test]
    fn project_list_stopped_shows_a_version_only_when_present() {
        // chctl 0.5.0 omits it for a stopped server; newer builds report the last-run one.
        assert_eq!(row_detail(&target("test", Status::Stopped, None)), "");
        let newer = target("test", Status::Stopped, Some("26.8.2.7"));
        assert_eq!(row_detail(&newer), "26.8");
    }

    #[test]
    fn global_list_is_running_with_its_version() {
        let l = fixture("local-clickhouse-list-global.projects.json");
        let ts = map::local_global(&l, 0.0);
        assert!(ts.iter().all(|t| t.status == Status::Running));
        let billing = ts.iter().find(|t| t.display_name == "billing").unwrap();
        assert_eq!(row_detail(billing), "26.9");
    }

    #[test]
    fn a_job_overlays_starting_or_stopping_with_its_step() {
        let t = target("test", Status::Stopped, None);
        let ov = JobOverlay {
            status: Status::Starting,
            label: "Start test".into(),
        };
        assert_eq!(row_status(&t, Some(&ov)), Status::Starting);
        assert_eq!(row_detail_at(&t, Some(&ov)), "Start test");
        assert_eq!(status_hue(Status::Starting), (StatusHue::Transition, true));
        assert_eq!(status_hue(Status::Stopping), (StatusHue::Transition, true));
        assert_eq!(row_status(&t, None), Status::Stopped);
        assert_eq!(row_detail_at(&t, None), "");
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            lifecycle(&args(&["local", "clickhouse", "start", "test", "--json"])),
            Some(Status::Starting)
        );
        assert_eq!(
            lifecycle(&args(&["local", "server", "stop", "test", "--json"])),
            Some(Status::Stopping)
        );
        assert_eq!(
            lifecycle(&args(&["local", "clickhouse", "list", "--json"])),
            None
        );
        assert_eq!(lifecycle(&args(&["cloud", "service", "start"])), None);
    }

    #[test]
    fn unknown_shows_no_detail_and_a_question_dot() {
        let t = target("default", Status::Unknown, Some("26.9.1.1312"));
        assert_eq!(row_detail(&t), "");
        assert_eq!(status_hue(Status::Unknown), (StatusHue::Unknown, false));
    }

    #[test]
    fn default_first_then_names_whatever_the_status() {
        let l = fixture("local-clickhouse-list.mixed.json");
        let ts = map::local(&acme(), &l, 0.0);
        assert_eq!(ts[0].display_name, "test", "chctl lists test first");
        let order: Vec<&str> = ordered(ts.iter(), &acme())
            .iter()
            .map(|t| t.display_name.as_str())
            .collect();
        assert_eq!(order, ["default", "test"]);
        let mut more = [
            target("zeta", Status::Running, None),
            target("alpha", Status::Stopped, None),
            target("default", Status::Stopped, None),
        ];
        more.reverse();
        let names: Vec<String> = ordered(more.iter(), &acme())
            .iter()
            .map(|t| t.display_name.clone())
            .collect();
        assert_eq!(names, ["default", "alpha", "zeta"]);
    }

    #[test]
    fn running_test_fixture_decodes_with_ports_and_url() {
        let l = fixture("local-clickhouse-list.running-test.json");
        let ts = map::local(&acme(), &l, 0.0);
        let test = ts.iter().find(|t| t.display_name == "test").unwrap();
        assert_eq!(test.status, Status::Running);
        assert_eq!(test.facts.pid, Some(4343));
        assert_eq!(http_url(test).as_deref(), Some("http://localhost:8124"));
        assert_eq!(port(test, Protocol::Native), Some(9001));
        let mixed = map::local(&acme(), &fixture("local-clickhouse-list.mixed.json"), 0.0);
        let stopped = mixed.iter().find(|t| t.display_name == "test").unwrap();
        assert_eq!(http_url(stopped), None);
    }
}
