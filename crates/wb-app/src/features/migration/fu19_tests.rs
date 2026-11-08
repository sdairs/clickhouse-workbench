//! FU-19's checks on the migration scenes: nothing-to-migrate is reachable from Compare (item 1),
//! Compare, the header and the preview say one expected-differences count (item 3), the opened
//! tab's Schema pane lists its bound database (item 6), and the header stays comments within 100
//! columns (item 7).

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use rune::{Env, Runtime};

use super::generate::HEADER_COLUMNS;
use super::{preview_for, scenes};
use crate::features::compare::compare::Category;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    scene(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    for _ in 0..10 {
        rt.frame(DT);
    }
    rt
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
    rt.frame(DT);
}

/// Item 1 on `compare-same`: Generate stays enabled with nothing to migrate, says so, and opens
/// the "Left already matches right" preview (`migration-preview-nothing`).
#[test]
fn generate_with_nothing_to_migrate_opens_the_nothing_preview() {
    let mut rt = runtime(crate::features::compare::scenes::same);
    let c = rt.state.compare.comparison().expect("compared");
    assert!(!c.has_drift());
    let help = rt
        .elements()
        .iter()
        .find(|e| e.key.as_deref() == Some("compare/generate"))
        .and_then(|e| e.help.clone());
    assert_eq!(help.as_deref(), Some("Left already matches right"));
    assert!((super::GENERATE.enabled)(&rt.state).is_ok());
    click(&mut rt, "compare/generate");
    let p = rt
        .state
        .migration
        .preview
        .as_ref()
        .expect("the preview opened");
    assert!(p.migration.planned.is_empty());
    assert!(rt.find("migration/preview/nothing").is_some());
}

/// Item 3: for the `compare-local-vs-cloud` pair and the nothing pair, the Compare chip, the
/// generated header and the preview count the same expected differences, the database engine
/// labelled apart.
#[test]
fn compare_header_and_preview_count_expected_differences_alike() {
    for scene in [
        crate::features::compare::scenes::local_vs_cloud as fn(&mut AppState),
        scenes::preview_nothing,
    ] {
        let mut s = AppState::default();
        scene(&mut s);
        let c = s.compare.comparison().expect("compared").clone();
        let chip = c.count(Category::ExpectedOnly);
        let p = preview_for(&s, scenes::compared_at()).expect("a preview");
        assert_eq!(p.migration.ignored_expected, chip);
        assert_eq!(p.migration.ignored_db_engine, c.database_engines_differ());
        let label = c.expected_label();
        assert!(
            label.starts_with(&format!("{chip} expected difference")),
            "{label}"
        );
        assert_eq!(p.migration.ignored_label(), label);
        let compared = p
            .migration
            .header
            .lines()
            .take_while(|l| !l.starts_with("-- Nothing in this file"))
            .map(|l| l.trim_start_matches('-').trim())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(compared.contains(&label), "{compared}");
        assert!(super::preview::summary(&p).contains(&label));
    }
    // The pair Compare shows: the database engine is labelled apart, not counted.
    let mut s = AppState::default();
    crate::features::compare::scenes::local_vs_cloud(&mut s);
    let c = s.compare.comparison().unwrap();
    assert!(c.database_engines_differ());
    assert!(c.expected_label().ends_with(" + database engine"));
}

/// Item 6 on `migration-query-tab` and `migration-query-tab-prod`: the Schema pane lists the
/// tab's bound database, from the LEFT side, not the generic catalog.
#[test]
fn the_query_tab_schema_pane_lists_its_bound_database() {
    for (scene, db) in [
        (scenes::query_tab as fn(&mut AppState), "raw"),
        (scenes::query_tab_prod, scenes::DRIFT_DB),
    ] {
        let rt = runtime(scene);
        let s = &rt.state;
        let tab = crate::features::query::active(s).expect("the tab");
        let t = s.query.tabs.get(&tab).expect("its state");
        assert_eq!(t.database.as_deref(), Some(db));
        let target = t.target.clone().expect("bound");
        let dbs = s
            .schema
            .targets
            .get(&target)
            .and_then(|ts| ts.catalog.databases())
            .expect("the pane's databases");
        assert_eq!(
            dbs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            [db]
        );
        assert!(
            rt.find(&format!("schema/tree/db/{db}")).is_some()
                || rt
                    .elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(db) && e.key.is_some()),
            "{db} is drawn in the pane"
        );
    }
}

/// Item 7: every generated header line is a comment no wider than 100 columns (60, in fact), on the scenes'
/// pairs (whose "Compared" and "Nothing in this file" lines used to soft-wrap).
#[test]
fn header_lines_stay_comments_within_100_columns() {
    for scene in [
        scenes::query_tab as fn(&mut AppState),
        scenes::preview,
        scenes::preview_nothing,
    ] {
        let mut s = AppState::default();
        scene(&mut s);
        let p = preview_for(&s, scenes::compared_at()).expect("a preview");
        for line in p.migration.header.lines() {
            assert!(line.starts_with("--"), "{line:?}");
            assert!(line.chars().count() <= HEADER_COLUMNS.min(100), "{line:?}");
        }
    }
    let long = format!("-- {}", "word ".repeat(40));
    let wrapped = super::generate::wrap_comment(long.trim_end());
    assert!(wrapped.len() > 1);
    assert!(
        wrapped
            .iter()
            .all(|l| l.starts_with("-- ") && l.chars().count() <= HEADER_COLUMNS)
    );
}

/// Item 7 in the scenes themselves: at 1280×800 with the Schema pane open, every header line of
/// the opened migration fits the editor's visible width, so none soft-wraps to column 0 without
/// its `--` (the unit test above can't see the editor's width). A test runtime lays text out in
/// Rune's default faces, so the lines are measured in the bundled Inconsolata the snaps and the
/// app draw with, on this thread only.
#[test]
fn header_lines_fit_the_query_tab_editor() {
    let mut scenes_seen = Vec::new();
    for scene in [
        scenes::query_tab as fn(&mut AppState),
        scenes::query_tab_prod,
    ] {
        let rt = runtime(scene);
        let id = crate::features::query::active(&rt.state).expect("a query tab");
        let text = rt.state.query.tabs[&id].edit.text.clone();
        let (rect, _) = rt.presented("query/editor-input").expect("the editor");
        scenes_seen.push((text, rect[2]));
    }
    // After the runtimes: each one's text system notes Rune's default faces as it is built.
    let mono = crate::theme::kit().ty.mono;
    let (sans, mono_family) = crate::theme::FAMILIES;
    let _families = rune::text::with_families(sans, mono_family);
    let _app_fonts = rune::text::TextSystem::new(crate::theme::FONTS, crate::theme::FAMILIES);
    for (text, width) in scenes_seen {
        let header: Vec<&str> = text.lines().take_while(|l| l.starts_with("--")).collect();
        assert!(header.len() > 3, "{text}");
        for line in header {
            let w = rune::text::measure(line, &[], mono, None).0;
            assert!(w <= width, "{line:?} is {w} wide; the editor shows {width}");
        }
    }
}
