use super::*;

fn texts<'a>(sql: &'a str, p: &[PlannedStatement]) -> Vec<&'a str> {
    p.iter().map(|s| &sql[s.range.clone()]).collect()
}

const THREE: &str = "SELECT 1;\n-- between\nSELECT 2; SELECT 3;\n/* tail */";

#[test]
fn plan_picks_the_statement_under_the_caret() {
    let at = |c: usize| texts(THREE, &plan(THREE, c..c, c, RunMode::Current));
    assert_eq!(at(0), ["SELECT 1"]);
    assert_eq!(at(3), ["SELECT 1"]);
    // At the end of a statement (before its `;`) it is still that one.
    assert_eq!(at(8), ["SELECT 1"]);
    // Same line, after the `;` and before the next statement: the one ending on this line.
    let second_end = THREE.find("SELECT 2;").unwrap_or(0) + 9;
    assert_eq!(at(second_end), ["SELECT 2"]);
    // Inside the comment line between statements: the next one below.
    let comment = THREE.find("between").unwrap_or(0);
    assert_eq!(at(comment), ["SELECT 2"]);
    // In the trailing comment: the last one above.
    let tail = THREE.find("tail").unwrap_or(0);
    assert_eq!(at(tail), ["SELECT 3"]);
}

#[test]
fn plan_ranges_are_absolute() {
    let c = THREE.find("SELECT 3").unwrap_or(0) + 2;
    let p = plan(THREE, c..c, c, RunMode::Current);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].range.start, THREE.find("SELECT 3").unwrap_or(0));
    assert_eq!(p[0].kind, StatementKind::Select);
}

#[test]
fn plan_splits_a_selection_spanning_two_statements() {
    let a = THREE.find("1;").unwrap_or(0) - 7;
    let b = THREE.find("SELECT 2").unwrap_or(0) + 8;
    let p = plan(THREE, a..b, b, RunMode::Current);
    assert_eq!(texts(THREE, &p), ["SELECT 1", "SELECT 2"]);
    assert_eq!(p[1].range.start, THREE.find("SELECT 2").unwrap_or(0));
    // A selection that is only a comment plans nothing.
    let c = THREE.find("-- between").unwrap_or(0);
    assert!(plan(THREE, c..c + 10, c, RunMode::Current).is_empty());
}

#[test]
fn run_all_is_every_statement_whatever_the_selection() {
    let all = plan(THREE, 0..3, 1, RunMode::All);
    assert_eq!(texts(THREE, &all), ["SELECT 1", "SELECT 2", "SELECT 3"]);
    assert_eq!(all, plan(THREE, 0..0, 0, RunMode::All));
    assert!(plan("-- nothing\n  ", 0..0, 0, RunMode::All).is_empty());
    assert!(plan("", 0..0, 0, RunMode::Current).is_empty());
}

#[test]
fn own_format_runs_raw() {
    let sql = "SELECT 1 FORMAT CSV; INSERT INTO t FORMAT CSV\n1,2";
    let p = plan(sql, 0..0, 0, RunMode::All);
    assert_eq!(p[0].raw_format.as_deref(), Some("CSV"));
    assert_eq!(p[1].raw_format, None, "inline data is input, not output");
}

#[test]
fn use_targets() {
    assert_eq!(use_target("USE analytics").as_deref(), Some("analytics"));
    assert_eq!(use_target("use `my db`").as_deref(), Some("my db"));
    assert_eq!(use_target("/* x */ USE db2").as_deref(), Some("db2"));
    assert_eq!(use_target("SELECT 1"), None);
}

#[test]
fn token_at_finds_the_failing_token() {
    let text = "SELECT 1;\nSELECT 1,\nFROM t AS 2 2;";
    let start = text.find("SELECT 1,").unwrap_or(0);
    let stmt = start..text.len() - 1;
    let abs = start + 20;
    assert_eq!(&text[abs..abs + 1], "2");
    let r = token_at(text, stmt.clone(), abs);
    assert_eq!(&text[r], "2");
    // A position on whitespace points at the token before it.
    let r = token_at(text, stmt.clone(), start + 19);
    assert_eq!(&text[r], "AS");
    // Past the end: the last token.
    let r = token_at(text, stmt.clone(), stmt.end);
    assert_eq!(&text[r], "2");
}

#[test]
fn edit_deltas() {
    assert_eq!(edit_delta("abc", "abXc"), (2, 2, 3));
    assert_eq!(edit_delta("abc", "ac"), (1, 2, 1));
    assert_eq!(edit_delta("aaa", "aaaa"), (3, 3, 4));
    assert_eq!(edit_delta("", "x"), (0, 0, 1));
}

#[test]
fn readiness_by_status_and_location() {
    use std::path::PathBuf;
    use wb_core::{Source, TargetFacts};
    let t = |status, location, kind| Target {
        id: TargetId::LocalClickHouse {
            project: PathBuf::from("/fixture"),
            name: "x".into(),
        },
        display_name: "x".into(),
        kind,
        location,
        env: None,
        status,
        version: None,
        endpoints: Vec::new(),
        facts: TargetFacts::default(),
        last_refreshed: 0.0,
        source: Source::LocalClickHouseList,
    };
    let local = || Location::Local {
        project: PathBuf::from("/fixture"),
    };
    let cloud = || Location::Cloud {
        provider: "aws".into(),
        region: "eu-west-1".into(),
    };
    assert_eq!(
        readiness_of(&t(Status::Running, local(), Engine::ClickHouse)),
        Readiness::Ready {
            route: Route::Http,
            wakes: false
        }
    );
    assert_eq!(
        readiness_of(&t(Status::Idle, cloud(), Engine::ClickHouse)),
        Readiness::Ready {
            route: Route::QueryApi,
            wakes: true
        }
    );
    assert_eq!(
        readiness_of(&t(Status::Stopped, local(), Engine::ClickHouse)),
        Readiness::NotReady(Status::Stopped)
    );
    assert_eq!(
        readiness_of(&t(Status::Running, local(), Engine::Postgres)),
        Readiness::Unsupported
    );
    assert!(default_resolver(&t(Status::Stopped, local(), Engine::ClickHouse)).is_err());
    assert!(default_resolver(&t(Status::Running, cloud(), Engine::ClickHouse)).is_ok());
}
