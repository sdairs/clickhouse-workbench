//! WB-023: one test per attention row and the ordering, `summarize` over the fixture records,
//! and filters (matching and persistence). The `rune::Runtime` scene tests are in
//! `tests_runtime.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use uuid::Uuid;
use wb_chctl::models::cloud_auth::{AuthSource, AuthState};
use wb_core::jobs::JobError;
use wb_core::persist::WorkspaceFile;
use wb_core::{
    Engine, EnvTag, EnvTags, JobId, JobState, Location, Scope, Source, Status, Target, TargetFacts,
    TargetId,
};

use super::attention::{
    AttentionAction, AttentionInputs, Dismissals, JobSummary, Severity, SourceHealth, attention,
    prune,
};
use super::filters::{EnvFilter, Filters, LocationFilter};
use super::scenes;
use super::summarize::summarize;
use crate::features::cloud_auth::CloudAuthState;
use crate::features::cloud_auth::state::Check;
use crate::state::AppState;

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_793_968_200)
}

fn acme() -> PathBuf {
    PathBuf::from("/fixture/acme")
}

fn target(id: TargetId, name: &str, status: Status) -> Target {
    let (kind, location, source) = match &id {
        TargetId::LocalClickHouse { project, .. } => (
            Engine::ClickHouse,
            Location::Local {
                project: project.clone(),
            },
            Source::LocalClickHouseList,
        ),
        TargetId::LocalPostgres { project, .. } => (
            Engine::Postgres,
            Location::Local {
                project: project.clone(),
            },
            Source::LocalPostgresList,
        ),
        TargetId::CloudService { .. } => (
            Engine::ClickHouse,
            Location::Cloud {
                provider: "aws".into(),
                region: "eu-west-1".into(),
            },
            Source::CloudServiceList,
        ),
        TargetId::CloudPostgres { .. } => (
            Engine::Postgres,
            Location::Cloud {
                provider: "aws".into(),
                region: "eu-west-1".into(),
            },
            Source::CloudPostgresList,
        ),
        TargetId::Remote { .. } => (
            Engine::ClickHouse,
            Location::Remote {
                group: "k8s-onprem".into(),
            },
            Source::Remote,
        ),
    };
    Target {
        id,
        display_name: name.into(),
        kind,
        location,
        env: None,
        status,
        version: None,
        endpoints: Vec::new(),
        facts: TargetFacts::default(),
        last_refreshed: 0.0,
        source,
    }
}

fn local(name: &str, status: Status) -> Target {
    target(
        TargetId::LocalClickHouse {
            project: acme(),
            name: name.into(),
        },
        name,
        status,
    )
}

fn cloud(name: &str, status: Status) -> Target {
    target(
        TargetId::CloudService {
            org: "o".into(),
            id: format!("id-{name}"),
        },
        name,
        status,
    )
}

fn remote(n: u128, name: &str, status: Status) -> Target {
    target(
        TargetId::Remote {
            id: Uuid::from_u128(n),
        },
        name,
        status,
    )
}

fn prod(mut t: Target) -> Target {
    t.env = Some(EnvTag::Prod);
    t
}

/// The inputs, owned, with everything empty but what a test sets.
#[derive(Default)]
struct In {
    targets: Vec<Target>,
    sources: Vec<SourceHealth>,
    jobs: Vec<JobSummary>,
    auth: CloudAuthState,
    tags: EnvTags,
    dismissed: Dismissals,
    last_seen: Vec<(TargetId, SystemTime)>,
    open: Vec<TargetId>,
}

impl In {
    fn run(&self) -> Vec<super::attention::AttentionItem> {
        attention(&AttentionInputs {
            targets: &self.targets,
            sources: &self.sources,
            jobs: &self.jobs,
            auth: &self.auth,
            tags: &self.tags,
            dismissed: &self.dismissed,
            now: now(),
            last_seen: &self.last_seen,
            open_to_any: &self.open,
        })
    }

    fn texts(&self) -> Vec<String> {
        self.run().into_iter().map(|i| i.text).collect()
    }
}

fn job(id: u64, title: &str, state: JobState, ended_ago: Option<u64>) -> JobSummary {
    JobSummary {
        id: JobId(id),
        title: title.into(),
        state,
        ended: ended_ago.map(|s| now() - Duration::from_secs(s)),
    }
}

fn failed_state() -> JobState {
    JobState::Failed {
        error: JobError::new("startup_exit", "the server exited"),
        maybe_applied: true,
    }
}

fn source(code: &str, scope: Scope, ago: u64) -> SourceHealth {
    SourceHealth {
        key: "local-p-x".into(),
        scope,
        section: "Local · ~/acme".into(),
        place: "~/acme".into(),
        since: now() - Duration::from_secs(ago),
        code: code.into(),
    }
}

#[test]
fn row_1_failed_targets_and_remote_auth() {
    let i = In {
        targets: vec![
            cloud("events-ingest", Status::Failed),
            remote(1, "warehouse", Status::Failed),
        ],
        ..In::default()
    };
    let items = i.run();
    assert_eq!(
        items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
        ["events-ingest failed", "warehouse: authentication failed"]
    );
    assert!(
        items
            .iter()
            .all(|i| i.severity == Severity::Critical && !i.dismissible)
    );
    assert!(matches!(items[0].action, AttentionAction::SelectTarget(_)));
}

#[test]
fn row_2_degraded_says_the_raw_state() {
    let mut t = cloud("core-eu", Status::Degraded);
    t.facts.cloud_state = Some("partially_running".into());
    let i = In {
        targets: vec![t],
        ..In::default()
    };
    assert_eq!(i.texts(), ["core-eu is partially_running"]);
}

#[test]
fn row_3_unreachable_remotes_with_their_age_or_never_reached() {
    let b = remote(2, "ch-shard-b", Status::Unreachable);
    let c = remote(3, "ch-shard-c", Status::Unreachable);
    let i = In {
        last_seen: vec![(b.id.clone(), now() - Duration::from_secs(185))],
        targets: vec![b, c, local("x", Status::Unreachable)],
        ..In::default()
    };
    // Oldest first: never reached has no age and leads.
    assert_eq!(
        i.texts(),
        [
            "ch-shard-c never reached",
            "ch-shard-b unreachable for 3 min"
        ]
    );
}

/// FU-17 item 9: whole lines, never chctl's message cut short; a rejected key's action is
/// "Use API key…".
#[test]
fn row_4_sign_in_needed_but_not_signed_out() {
    const CHCTL: &str = "Run `clickhousectl cloud auth login` to sign in again";
    let mut i = In::default();
    i.auth.check = Check::Known(AuthState::NeedsSignIn {
        message: CHCTL.into(),
        source: Some(AuthSource::ApiKey),
    });
    let items = i.run();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].action, AttentionAction::UseApiKey);
    assert!(!items[0].text.contains(CHCTL));
    i.auth.check = Check::Known(AuthState::NeedsSignIn {
        message: CHCTL.into(),
        source: Some(AuthSource::OAuth),
    });
    assert_eq!(i.run()[0].action, AttentionAction::SignIn);
    i.auth.check = Check::Known(AuthState::LoginRequired {
        message: CHCTL.into(),
    });
    let items = i.run();
    assert_eq!(items[0].action, AttentionAction::SignIn);
    assert_eq!(items[0].key, "cloud-sign-in");
    assert!(
        !items[0].text.contains("clickhousectl"),
        "{}",
        items[0].text
    );
    i.auth.check = Check::Known(AuthState::SignedOut);
    assert!(i.run().is_empty(), "signed out is a choice, not attention");
}

#[test]
fn row_5_jobs_failed_or_unknown_in_the_last_hour_and_dismissal() {
    let mut i = In {
        jobs: vec![
            job(1, "Start dev", failed_state(), Some(60)),
            job(
                2,
                "Stop etl",
                JobState::Unknown {
                    reason: "timed out".into(),
                },
                Some(120),
            ),
            job(3, "Start old", failed_state(), Some(2 * 3600)),
            job(4, "Start ok", JobState::Succeeded, Some(10)),
        ],
        ..In::default()
    };
    assert_eq!(i.texts(), ["Stop etl needs a re-check", "Start dev failed"]);
    let items = i.run();
    assert!(items.iter().all(|it| it.dismissible));
    // FU-17 item 8: an unknown ending is the faint `?`, a failure the ✕.
    assert!(items[0].unknown && !items[1].unknown);
    assert_eq!(items[1].action, AttentionAction::OpenJob(JobId(1)));
    i.dismissed.insert("job-1".into());
    assert_eq!(i.texts(), ["Stop etl needs a re-check"]);
}

#[test]
fn row_6_prod_stopped_but_not_idle_or_untagged() {
    let i = In {
        targets: vec![
            prod(cloud("prod-eu", Status::Stopped)),
            prod(cloud("prod-us", Status::Idle)),
            cloud("archive", Status::Stopped),
        ],
        ..In::default()
    };
    let items = i.run();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text, "prod-eu (prod) is stopped");
    assert_eq!(items[0].severity, Severity::Warning);
}

#[test]
fn row_7_docker_down_under_a_project_with_postgres() {
    let pg = target(
        TargetId::LocalPostgres {
            project: acme(),
            key: "default-pg18".into(),
        },
        "default",
        Status::Running,
    );
    let scope = Scope::LocalProject {
        project: acme(),
        engine: Engine::Postgres,
    };
    let mut i = In {
        targets: vec![pg],
        sources: vec![source("docker_unavailable", scope.clone(), 10)],
        ..In::default()
    };
    assert_eq!(i.texts(), ["Docker isn't running (Postgres in ~/acme)"]);
    assert_eq!(i.run()[0].action, AttentionAction::Retry(scope));
    // No Postgres targets: an ordinary failing source (row 8), once past two minutes.
    i.targets.clear();
    assert!(i.run().is_empty());
}

#[test]
fn row_8_sources_failing_for_more_than_two_minutes() {
    let scope = Scope::LocalProject {
        project: acme(),
        engine: Engine::ClickHouse,
    };
    let mut i = In {
        sources: vec![source("io_error", scope.clone(), 190)],
        ..In::default()
    };
    let items = i.run();
    assert_eq!(items[0].text, "Couldn't refresh Local · ~/acme for 3 min");
    assert!(items[0].dismissible);
    i.sources = vec![source("io_error", scope, 90)];
    assert!(i.run().is_empty(), "under two minutes");
}

/// FU-17 item 9: a failed Cloud services or Postgres list is an item at once, naming the org.
#[test]
fn row_8_a_failed_cloud_list_is_an_item_at_once() {
    let mut svc = source("http_5xx", Scope::CloudOrg("o1".into()), 10);
    svc.key = "cloud-o1".into();
    svc.place = "Acme".into();
    let mut pg = source("http_5xx", Scope::CloudPostgresOrg("o1".into()), 10);
    pg.key = "cloud-pg-o1".into();
    pg.place = "Acme".into();
    let i = In {
        sources: vec![svc, pg],
        ..In::default()
    };
    let items = i.run();
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|it| it.text.contains("Acme")));
    assert!(items.iter().any(|it| it.key == "stale-cloud-o1"));
    assert!(items.iter().any(|it| it.text.contains("Postgres")));
    assert!(
        items
            .iter()
            .all(|it| matches!(it.action, AttentionAction::Retry(_)))
    );
}

#[test]
fn row_9_prod_open_to_any_address() {
    let p = prod(cloud("prod-eu", Status::Running));
    let s = cloud("staging", Status::Running);
    let i = In {
        open: vec![p.id.clone(), s.id.clone()],
        targets: vec![p.clone(), s],
        ..In::default()
    };
    let items = i.run();
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].text,
        "prod-eu (prod) accepts connections from any IP"
    );
    assert_eq!(items[0].action, AttentionAction::OpenOverview(p.id));
}

#[test]
fn row_10_jobs_running() {
    let mut i = In {
        jobs: vec![job(
            1,
            "a",
            JobState::Running {
                step: 0,
                attempt: 1,
            },
            None,
        )],
        ..In::default()
    };
    assert_eq!(i.texts(), ["1 job in progress"]);
    i.jobs.push(job(2, "b", JobState::Queued, None));
    assert_eq!(i.texts(), ["2 jobs in progress"]);
    assert_eq!(i.run()[0].severity, Severity::Progress);
}

#[test]
fn row_11_untagged_targets_that_look_like_prod() {
    let mut i = In {
        targets: vec![
            cloud("prod-eu", Status::Running),
            cloud("pg-prod", Status::Stopped),
        ],
        ..In::default()
    };
    assert_eq!(i.texts(), ["2 targets look like prod but are untagged"]);
    assert_eq!(i.run()[0].action, AttentionAction::ShowSuggested);
    let first = i.targets[0].id.clone();
    i.tags.set(&first, EnvTag::Staging);
    assert_eq!(i.texts(), ["1 target looks like prod but is untagged"]);
    i.dismissed.insert("untagged-prod".into());
    assert!(i.run().is_empty());
}

#[test]
fn unknown_status_is_never_attention() {
    let i = In {
        targets: vec![
            local("default", Status::Unknown),
            prod(cloud("legacy", Status::Unknown)),
        ],
        ..In::default()
    };
    assert!(i.run().is_empty());
}

#[test]
fn severity_then_oldest_first() {
    let b = remote(2, "ch-shard-b", Status::Unreachable);
    let i = In {
        last_seen: vec![(b.id.clone(), now() - Duration::from_secs(185))],
        targets: vec![
            prod(cloud("prod-eu", Status::Stopped)),
            b,
            cloud("prod-eu-reader", Status::Running),
            cloud("events-ingest", Status::Failed),
        ],
        jobs: vec![
            job(1, "Start dev", failed_state(), Some(64)),
            job(
                2,
                "Wake staging",
                JobState::Running {
                    step: 0,
                    attempt: 1,
                },
                None,
            ),
        ],
        ..In::default()
    };
    assert_eq!(
        i.texts(),
        [
            "events-ingest failed",
            "ch-shard-b unreachable for 3 min",
            "Start dev failed",
            "prod-eu (prod) is stopped",
            "1 job in progress",
            "1 target looks like prod but is untagged",
        ]
    );
}

#[test]
fn a_dismissal_holds_until_the_condition_clears() {
    let mut d: Dismissals = ["job-1".to_owned(), "untagged-prod".to_owned()].into();
    let current: BTreeSet<String> = ["job-1".to_owned()].into();
    assert!(prune(&mut d, &current));
    assert_eq!(d, ["job-1".to_owned()].into());
    assert!(!prune(&mut d, &current));
}

#[test]
fn summarize_covers_every_lifecycle_command() {
    let got: Vec<String> = scenes::activity_records().iter().map(summarize).collect();
    let want = [
        "started test",
        "couldn't stop test: server not running",
        "clickhousectl local clickhouse list --json",
        "stopped all servers",
        "removed old",
        "wrote .env for default",
        "installed 25.10",
        "switched to 25.10",
        "removed version 25.8",
        "created analytics",
        "deleted 00000000…",
        "woke 00000000…",
        "scaled 00000000…",
        "updated 00000000…",
        "reset the password of 00000000…",
        "clickhousectl cloud service get 00000000-0000-4000-8000-000000000005 --org-id 00000000-0000-4000-8000-000000000001 --json",
        "signed in to Cloud",
        "signed out of Cloud",
        "started 00000000…",
        "couldn't stop 00000000…: sign-in needed",
        "initialised project",
    ];
    assert_eq!(got, want);
    let pg = |a: &[&str]| {
        super::summarize::known(&a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    };
    assert_eq!(
        pg(&["local", "postgres", "start", "--json"]).as_deref(),
        Some("started a Postgres server")
    );
    assert_eq!(
        pg(&["local", "server", "start", "dev", "--version", "latest"]).as_deref(),
        Some("started dev")
    );
}

#[test]
fn activity_is_mutating_records_newest_first() {
    let records = scenes::activity_records();
    let lines = super::activity::provider(&records, Default::default()).recent(8);
    assert_eq!(lines.len(), 8);
    let ids: Vec<u64> = lines.iter().filter_map(|l| l.record).collect();
    assert_eq!(
        ids,
        [21, 20, 19, 18, 17, 15, 14, 13],
        "16 (get) isn't mutating"
    );
    assert_eq!(
        lines[0].text(),
        "12:24 · Workbench · initialised project in /fixture/acme"
    );
    assert!(lines[1].outcome.failed());
    assert!(
        lines[1].summary.starts_with("couldn't "),
        "a failure reads as one: {}",
        lines[1].summary
    );
    assert_eq!(lines[1].actor, "Agent · claude");
    let all = super::activity::provider(&records, Default::default()).recent(100);
    let first = all.last().unwrap();
    assert_eq!(
        first.text(),
        "12:04 · Workbench · started test in /fixture/acme"
    );
    assert!(
        all.iter().all(|l| l.record != Some(3)),
        "list isn't mutating"
    );
}

#[test]
fn filters_match_env_and_search_and_round_trip_through_the_workspace() {
    let tags = EnvTags::new();
    let t = prod(cloud("prod-eu", Status::Running));
    let u = cloud("staging", Status::Running);
    let f = Filters {
        env: EnvFilter::Prod,
        ..Filters::default()
    };
    assert!(f.matches(&t, "Acme", &tags) && !f.matches(&u, "Acme", &tags));
    let f = Filters {
        search: "ACME".into(),
        ..Filters::default()
    };
    assert!(f.matches(&u, "Acme Example", &tags), "the org name matches");
    let f = Filters {
        env: EnvFilter::SuggestedProd,
        ..Filters::default()
    };
    assert!(!f.matches(&t, "", &tags), "tagged already");
    assert!(f.matches(&cloud("prod-us", Status::Running), "", &tags));

    let mut s = AppState::default();
    s.fleet.filters = Filters {
        location: LocationFilter::Cloud,
        env: EnvFilter::Prod,
        search: "eu".into(),
    };
    let mut ws = WorkspaceFile::default();
    super::filters::save_to(&s.fleet, &mut ws);
    let text = serde_json::to_string(&ws.extra).unwrap();
    let mut fresh = AppState::default();
    let ws2 = WorkspaceFile {
        extra: serde_json::from_str(&text).unwrap(),
        ..WorkspaceFile::default()
    };
    super::filters::restore(&mut fresh, &ws2);
    assert_eq!(fresh.fleet.filters, s.fleet.filters);
    assert_eq!(fresh.fleet.search.text, "eu");
}

#[test]
fn the_attention_fixture_decodes_with_a_failed_and_a_stopped_service() {
    let p = wb_chctl::fake::fixtures_dir().join("chctl/cloud-service-list.fleet-attention.json");
    let text = std::fs::read_to_string(p).unwrap();
    let list: Vec<wb_chctl::models::cloud_services::Service> = wb_chctl::decode(&text).unwrap();
    let ts: Vec<Target> = list
        .iter()
        .filter_map(|s| wb_core::map::cloud_service("o", s, 0.0))
        .collect();
    let st = |n: &str| ts.iter().find(|t| t.display_name == n).unwrap().status;
    assert_eq!(st("prod-eu"), Status::Stopped);
    assert_eq!(st("events-ingest"), Status::Failed);
}

#[test]
fn card_width_fills_the_row_with_columns_of_at_least_300() {
    assert_eq!(super::card_width(700.0), 344.0);
    assert_eq!(super::card_width(1060.0), 345.0);
    assert_eq!(super::card_width(1500.0), 366.0);
    assert_eq!(super::card_width(200.0), 300.0);
}

/// FU-11 item 2: activity names a Cloud service from the inventory, the short id only when the
/// lookup fails.
#[test]
fn activity_names_cloud_services_from_the_inventory() {
    let mut s = AppState::default();
    scenes::filtered_none(&mut s);
    super::activity::land(&mut s);
    let texts: Vec<String> = s.fleet.activity.iter().map(|l| l.summary.clone()).collect();
    // The fixture's stop of prod-eu failed with exit 4: it reads as the attempt (FU-17).
    assert!(
        texts
            .iter()
            .any(|t| t == "couldn't stop prod-eu: sign-in needed"),
        "{texts:?}"
    );
    let names = super::activity::cloud_names(&s);
    assert_eq!(
        names.get(scenes::PROD_EU).map(String::as_str),
        Some("prod-eu")
    );
    let records = scenes::activity_records();
    let unknown = super::activity::provider(&records, Default::default()).recent(8);
    assert!(unknown.iter().any(|l| l.summary.contains("stop 00000000…")));
}

/// FU-11 item 3: counts break between items, never leaving a "·" at a line's end.
#[test]
fn count_lines_break_between_counts() {
    let parts: Vec<String> = [
        "3 running",
        "1 idle",
        "2 provisioning",
        "1 stopped",
        "1 failed",
        "2 unknown",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let lines = super::cards::count_lines(&parts, 330.0);
    assert!(lines.len() > 1, "{lines:?}");
    assert!(
        lines
            .iter()
            .all(|l| !l.ends_with('·') && !l.starts_with('·'))
    );
    assert_eq!(lines.join(" · "), parts.join(" · "));
    assert_eq!(super::cards::count_lines(&parts, 2000.0).len(), 1);
}
