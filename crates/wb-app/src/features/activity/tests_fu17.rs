//! FU-17's runtime tests on the named scenes: a start is logged only once it ends, failed rows
//! never read as successes and DDL is prose, the Recent activity card stays inside the main
//! pane, and the Service page's tab drops its target chips.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use rune::{Env, Runtime};

use super::scenes;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(f: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    f(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..40 {
        rt.frame(DT);
    }
}

/// The labels of the Fleet's Recent activity rows (`fleet/activity/<i>`), top to bottom.
fn strip(rt: &Runtime<AppState>) -> Vec<String> {
    let mut v: Vec<(f32, String)> = rt
        .elements()
        .into_iter()
        .filter(|e| {
            e.key.as_deref().is_some_and(|k| {
                k.strip_prefix("fleet/activity/")
                    .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
            })
        })
        .map(|e| (e.rect[1], e.label.unwrap_or_default()))
        .collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v.into_iter().map(|x| x.1).collect()
}

fn started_dev(rt: &Runtime<AppState>) -> usize {
    strip(rt)
        .iter()
        .filter(|l| l.ends_with("· started dev") || l.contains("· started dev in "))
        .count()
}

/// Item 1 on `local-start-running-job`: no "started dev" while the start job runs (its command
/// has returned, its server isn't up yet), exactly one once the job has ended.
#[test]
fn a_running_start_is_not_logged_until_it_ends() {
    use wb_core::activity::sources::command_log;
    use wb_core::activity::{ActivityFilter, ActivityStore};
    let rt = runtime(crate::features::local_lifecycle::scenes::running_job);
    let running = super::fetch::running_jobs(&rt.state);
    assert!(!running.is_empty(), "the scene's start job is running");
    assert_eq!(started_dev(&rt), 0, "{:?}", strip(&rt));
    let count = |s: &ActivityStore| {
        s.query(&ActivityFilter::default())
            .iter()
            .filter(|e| e.summary == "started dev")
            .count()
    };
    assert_eq!(count(&rt.state.activity.store), 0);
    // The start's record is what the job holds back; once nothing runs it lands, once.
    let records = rt.state.commandlog.log.records();
    let held = super::fetch::held_ids(&records, &running);
    assert!(
        records
            .iter()
            .any(|r| held.contains(&r.id) && r.args.contains(&"start".into()))
    );
    let mut ended = ActivityStore::default();
    ended.ingest(command_log::batch(&records, 0));
    ended.ingest(command_log::batch(&records, 0));
    assert_eq!(count(&ended), 1);
}

/// Item 1: a running job holds back only its own records. Yesterday's finished `stop dev`
/// stays in the timeline and the Fleet strip while a `start dev` job runs on the same target.
#[test]
fn an_earlier_stop_stays_listed_while_a_start_runs() {
    use std::time::Duration;
    use wb_chctl::{CommandRecord, CommandSink, Outcome};
    use wb_core::activity::ActivityFilter;
    let mut rt = runtime(crate::features::local_lifecycle::scenes::running_job);
    let running = super::fetch::running_jobs(&rt.state);
    let job = running
        .iter()
        .find(|j| j.target.is_some())
        .expect("the start job has a target")
        .clone();
    let start = rt
        .state
        .commandlog
        .log
        .records()
        .into_iter()
        .find(|r| r.target == job.target && r.args.contains(&"start".into()))
        .expect("the start's record");
    let stop = CommandRecord {
        invocation_id: uuid::Uuid::new_v4(),
        args: start
            .args
            .iter()
            .map(|a| {
                if a == "start" {
                    "stop".into()
                } else {
                    a.clone()
                }
            })
            .collect(),
        started_at: start.started_at - Duration::from_secs(24 * 3600),
        duration_ms: Some(900),
        outcome: Outcome::Ok,
        ..start
    };
    rt.state.commandlog.log.record(&stop);
    let records = rt.state.commandlog.log.records();
    let held = super::fetch::held_ids(&records, &running);
    assert_eq!(held.len(), 1, "only the start itself is held");
    assert!(
        records
            .iter()
            .any(|r| held.contains(&r.id) && r.args.contains(&"start".into()))
    );
    settle(&mut rt);
    assert!(
        !super::fetch::running_jobs(&rt.state).is_empty(),
        "the start job still runs"
    );
    let summaries: Vec<String> = rt
        .state
        .activity
        .store
        .query(&ActivityFilter::default())
        .iter()
        .map(|e| e.summary.clone())
        .collect();
    assert!(
        summaries.iter().any(|t| t == "stopped dev"),
        "{summaries:?}"
    );
    assert!(
        !summaries.iter().any(|t| t == "started dev"),
        "{summaries:?}"
    );
    let lines = strip(&rt);
    assert!(lines.iter().any(|l| l.contains("stopped dev")), "{lines:?}");
    assert_eq!(started_dev(&rt), 0, "{lines:?}");
}

/// Items 2–3 on `fleet-recent-activity`: a failed row reads as the attempt with a reason, an
/// agent is named as the sidebar names its session, and DDL is prose, never a cut statement.
#[test]
fn recent_activity_reads_failures_as_failures_and_ddl_as_prose() {
    let rt = runtime(scenes::fleet_recent);
    let lines = strip(&rt);
    assert!(!lines.is_empty());
    for l in &lines {
        assert!(!l.contains('…'), "a cut summary: {l}");
        assert!(
            !l.contains("CREATE TABLE") && !l.contains("TRUNCATE TABLE"),
            "{l}"
        );
        assert!(!l.contains("local clickhouse"), "raw argv: {l}");
    }
    // Every failed row (its outcome mark says so) is an attempt, not a done verb.
    let els = rt.elements();
    for (i, e) in els.iter().enumerate() {
        let Some(k) = e.key.as_deref() else { continue };
        if !k.starts_with("fleet/activity/") || !k[15..].chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let failed = els.iter().any(|c| {
            c.parent == Some(i)
                && c.key.as_deref() == Some("outcome")
                && c.label.as_deref() == Some("failed")
        });
        if failed {
            let l = e.label.clone().unwrap_or_default();
            assert!(l.contains("couldn't ") || l.contains("failed"), "{l}");
        }
    }
    let agent = super::agent_name(&rt.state, "claude-code");
    assert!(
        lines.iter().any(|l| l.contains(&format!("{agent} · acme"))),
        "{lines:?}"
    );
}

/// Item 7 at 1280×800: the Recent activity card lies inside the main pane.
#[test]
fn the_recent_activity_card_fits_the_main_pane() {
    let rt = runtime(scenes::fleet_recent);
    let pane = rt.presented("fleet/tab").expect("the Fleet pane").0;
    let card = rt.presented("fleet/activity-card").expect("the card").0;
    assert!(
        card[1] + card[3] <= pane[1] + pane[3] + 0.5,
        "card {card:?} runs past the pane {pane:?}"
    );
    assert!(
        rt.find("fleet/activity/all").is_some(),
        "Show all opens the rest"
    );
}

/// Item 13 on `activity-service-page`: scoped to prod-eu, no row carries a target chip.
#[test]
fn the_service_page_tab_has_no_target_chips() {
    let rt = runtime(scenes::service_page);
    let els = rt.elements();
    let rows: Vec<usize> = els
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("activity/row/"))
        })
        .map(|(i, _)| i)
        .collect();
    assert!(!rows.is_empty());
    assert!(
        !els.iter()
            .any(|e| e.key.as_deref() == Some("target")
                && e.parent.is_some_and(|p| rows.contains(&p))),
        "a target chip on a scoped row"
    );
    // The session label and its chips are one wrapping group.
    assert!(rt.find("activity/filter/sessions").is_some());
}
