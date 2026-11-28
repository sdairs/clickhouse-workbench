//! Behaviour checks on the query scenes the wave-8 review named (FU-16 items 6, 8, 9, 10, 13
//! and 14), each run at the snapshot size with its own pane state.

use crate::features::results::layout_tests::settled;

/// Item 6: in `query-running`, statement 1 answered and statement 2 has no byte yet: the status
/// line names the running statement, not "connecting…".
#[test]
fn the_status_line_names_the_running_statement_once_one_answered() {
    let rt = settled(super::scenes::running);
    let id = super::active(&rt.state).unwrap_or_else(|| panic!("no query tab"));
    let t = &rt.state.query.tabs[&id];
    let e = t
        .results
        .entries
        .iter()
        .find(|e| e.state == super::state::EntryState::Running)
        .unwrap_or_else(|| panic!("no running statement"));
    let (i, n) = super::status_view::statement_of(t, e).unwrap_or_else(|| panic!("no index"));
    assert_eq!(i, 2, "the second statement runs");
    assert_eq!(n, t.results.entries.len());
    let words = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("query/status/text"))
        .and_then(|e| e.text)
        .unwrap_or_default();
    assert!(words.contains(&format!("{i}/{n}")), "{words}");
}

/// Item 8: `history-saved` (parameters, the guessed Query API route): Run and Run all give the
/// same reason as the bar's note.
#[test]
fn run_says_what_parameters_need_on_the_guessed_query_api() {
    let rt = settled(crate::features::history::scenes::saved);
    let id = super::active(&rt.state).unwrap_or_else(|| panic!("no query tab"));
    assert!(super::target_chip::params_on_guessed_api(&rt.state, id));
    let els = rt.elements();
    for key in ["query/run", "query/run-all"] {
        let b = els
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("no {key}"));
        let help = b.help.as_deref().unwrap_or_default();
        assert!(
            help.starts_with(crate::features::history::params::NEEDS_DIRECT_GUESS),
            "{key}: {help}"
        );
    }
}

/// Item 9: `palette-actions` with `orders.sql` a query tab: the three query toggles are available.
#[test]
fn the_query_toggles_are_available_with_a_query_tab_focused() {
    let rt = settled(crate::scenes::palette::actions);
    assert!(super::active(&rt.state).is_some(), "a query tab is active");
    for a in [
        &super::TOGGLE_COMMENT,
        &crate::features::history::TOGGLE,
        &crate::features::schema::TOGGLE,
    ] {
        assert_eq!((a.enabled)(&rt.state), Ok(()), "{}", a.id);
    }
}

/// Item 10: `chart-gaps` (a `DateTime` with no zone) names the server's zone on its axis.
#[test]
fn a_time_axis_without_its_own_zone_names_the_servers() {
    let rt = settled(crate::features::chart::scenes::gaps);
    let want = format!("({})", crate::features::chart::scenes::SERVER_TZ);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref().is_some_and(|t| t.ends_with(&want))),
        "no axis title ending {want}"
    );
}

/// Item 13: `completion-from` badges a materialized view `mv`.
#[test]
fn a_materialized_view_completes_with_the_mv_chip() {
    let rt = settled(crate::features::completion::scenes::from);
    let mv = rt
        .state
        .completion
        .items
        .iter()
        .find(|c| c.label == "mv_events_hourly")
        .unwrap_or_else(|| panic!("no mv_events_hourly"));
    assert_eq!(crate::features::completion::popup::object_word(mv), "mv");
}

/// Item 14: `history-pane`'s cursor row keeps its actions on one line, the rest behind "…";
/// `history-saved-error` names the network failure's reason.
#[test]
fn history_rows_keep_one_line_and_errors_say_why() {
    let mut rt = settled(crate::features::history::scenes::pane);
    for _ in 0..50 {
        if !rt.state.history.rows.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
        rt.frame(1.0 / 60.0);
    }
    let els = rt.elements();
    let row_seg = rune::path_segment("history/row");
    let row_seg: &str = &row_seg;
    let more = els
        .iter()
        .find(|e| {
            e.key.as_deref().is_some_and(|k| k.ends_with("/more")) && e.path.contains(row_seg)
        })
        .unwrap_or_else(|| panic!("no … on the cursor row"));
    let open = els
        .iter()
        .find(|e| {
            e.key.as_deref().is_some_and(|k| k.ends_with("/open")) && e.path.contains(row_seg)
        })
        .unwrap_or_else(|| panic!("no Open"));
    assert!(
        (more.rect[1] - open.rect[1]).abs() < 1.0,
        "… wrapped: {:?} vs {:?}",
        more.rect,
        open.rect
    );

    let rt = settled(crate::features::history::scenes::saved_error);
    let failed = rt
        .state
        .history
        .saved
        .lists
        .values()
        .find_map(|l| match l {
            crate::features::history::saved::ListState::Failed(e) => Some(e.message.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no failed list"));
    // The fixture's reason (`network-error.details.stderr`), not chctl's bare summary.
    assert!(failed.contains("connection refused"), "{failed}");
}
