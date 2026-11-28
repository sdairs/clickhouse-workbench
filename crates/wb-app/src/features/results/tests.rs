//! `rune::Runtime` tests of the results grid (WB-026) on its scenes: paging and copying the
//! cursor row of 100 000 rows, selection following a re-sort, the cell cursor and the expand
//! popover, entry keys. `chwb` is a binary crate, so these live beside the feature.

use std::time::{Duration, Instant};

use rune::{Env, Key, KeyEvent, Mods, Runtime};

use super::copy::to_tsv;
use super::grid::{EntrySource, cell_key};
use super::{ActiveEntry, scenes};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    // WB-029's schema pane stays open, as in the app: the grid scrolls sideways beside it (FU-05).
    scene(&mut s);
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(DT);
    rt.frame(DT);
    rt
}

fn entry(rt: &Runtime<AppState>) -> &super::ResultEntry {
    ActiveEntry::get(&rt.state).unwrap_or_else(|| panic!("no active entry"))
}

fn key(rt: &mut Runtime<AppState>, key: Key, f: impl FnOnce(&mut Mods)) {
    let mut mods = Mods::default();
    f(&mut mods);
    rt.key(KeyEvent { key, mods });
    rt.frame(DT);
}

fn click(rt: &mut Runtime<AppState>, k: &str) {
    let (x, y) = rt.find(k).unwrap_or_else(|| panic!("no {k}"));
    rt.pointer_move(x, y);
    rt.frame(DT);
    rt.pointer_down(x, y);
    rt.frame(DT);
    rt.pointer_up(x, y);
    rt.frame(DT);
}

fn rect(rt: &Runtime<AppState>, k: &str) -> [f32; 4] {
    rt.presented(k).unwrap_or_else(|| panic!("no {k}")).0
}

/// Scrolls the grid sideways until `k`'s centre lies inside it, and checks the grid stays inside the main
/// column (it did not widen it).
fn scroll_into_view(rt: &mut Runtime<AppState>, k: &str) {
    let main = rect(rt, "query/main");
    let grid = rect(rt, "results/grid-scroll");
    assert!(
        grid[0] + grid[2] <= main[0] + main[2] + 0.5,
        "the grid {grid:?} overflows query/main {main:?}"
    );
    let (gx, gy) = (grid[0] + grid[2] / 2.0, grid[1] + grid[3] / 2.0);
    // Off-screen columns are not built, so `k` may not exist until the grid scrolls to it.
    for _ in 0..40 {
        if let Some((x, _)) = rt.find(k)
            && x > grid[0]
            && x < grid[0] + grid[2]
        {
            return;
        }
        rt.wheel_xy(gx, gy, -80.0, 0.0);
        rt.frame(DT);
    }
    panic!(
        "{k} never scrolled into the grid {grid:?}: {:?}",
        rt.find(k)
    );
}

fn copied(rt: &mut Runtime<AppState>) -> Option<String> {
    rt.copy_request
        .take()
        .map(|c| c.content().text().to_owned())
}

fn cursor_row(rt: &Runtime<AppState>) -> usize {
    entry(rt)
        .table
        .cursor()
        .and_then(|c| c.parse().ok())
        .unwrap_or_else(|| panic!("no cursor row"))
}

#[test]
fn page_down_twenty_times_then_cmd_c_copies_the_cursor_row_and_a_resort_keeps_it() {
    let mut rt = runtime(scenes::hundred_k);
    assert_eq!(entry(&rt).rows.len(), 100_000);
    assert_eq!(cursor_row(&rt), 50_000, "the scene reveals row 50 000");
    click(&mut rt, &cell_key(50_000, 2));
    assert_eq!(cursor_row(&rt), 50_000);
    for _ in 0..20 {
        key(&mut rt, Key::PageDown, |_| {});
    }
    let row = cursor_row(&rt);
    assert!(row > 50_000 + 20, "Page Down moved by pages: {row}");
    rt.copy_request = None;
    key(&mut rt, Key::Command('c'), |m| m.cmd = true);
    let want = to_tsv(&entry(&rt).rows, [row].into_iter(), false);
    assert_eq!(copied(&mut rt).as_deref(), Some(want.as_str()));
    // ⇧⌘C adds the header line.
    key(&mut rt, Key::Command('C'), |m| {
        (m.cmd, m.shift) = (true, true)
    });
    let with = copied(&mut rt).unwrap_or_default();
    assert!(
        with.starts_with("id\tts\tuser\thits\tratio\ttags\n"),
        "{with:?}"
    );

    // Sort by `hits` (a worker, at 100 000 rows): the same row keeps the cursor. The side pane is
    // open, so the header sits past the grid's right edge until the grid scrolls sideways.
    assert!(
        rt.find("query/side/schema").is_some(),
        "the side pane is open"
    );
    scroll_into_view(&mut rt, "header/c3");
    click(&mut rt, "header/c3");
    let end = Instant::now() + Duration::from_secs(20);
    while entry(&rt).sorting() {
        assert!(Instant::now() < end, "the sort never landed");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(DT);
    }
    rt.frame(DT);
    let e = entry(&rt);
    let perm = e.perm.clone().unwrap_or_else(|| panic!("no permutation"));
    assert!(
        perm.iter().enumerate().any(|(i, &r)| r as usize != i),
        "the order changed"
    );
    assert_eq!(cursor_row(&rt), row, "the cursor follows its row");
    assert!(entry(&rt).table.is_selected(&row.to_string()));
    // ⌘C still copies that row.
    key(&mut rt, Key::Command('c'), |m| m.cmd = true);
    let want = to_tsv(&entry(&rt).rows, [row].into_iter(), false);
    assert_eq!(copied(&mut rt).as_deref(), Some(want.as_str()));
}

#[test]
fn right_twice_then_return_on_a_map_cell_expands_it_and_escape_closes() {
    let mut rt = runtime(|s| {
        scenes::map_tab(s);
    });
    click(&mut rt, &cell_key(0, 0));
    assert_eq!(cursor_row(&rt), 0);
    assert_eq!(entry(&rt).cursor_col, 0);
    key(&mut rt, Key::Right, |_| {});
    key(&mut rt, Key::Right, |_| {});
    assert_eq!(entry(&rt).cursor_col, 2);
    assert!(rt.find("results/expand").is_none());
    key(&mut rt, Key::Enter, |_| {});
    assert_eq!(entry(&rt).expanded, Some((0, 2)));
    assert!(rt.find("results/expand").is_some(), "no popover");
    let shown = rt
        .elements()
        .into_iter()
        .find(|i| i.key.as_deref() == Some("results/expand/text"))
        .and_then(|i| i.text)
        .unwrap_or_default();
    assert!(
        shown.starts_with("{\n  \"clicks\": [\n    3,"),
        "not indented JSON: {shown:?}"
    );
    key(&mut rt, Key::Escape, |_| {});
    assert_eq!(entry(&rt).expanded, None);
    assert!(rt.find("results/expand").is_none());
}

#[test]
fn the_multi_scene_opens_on_the_error_and_entries_step() {
    let mut rt = runtime(scenes::multi);
    for i in 0..3 {
        assert!(
            rt.find(&format!("results/entry/{i}")).is_some(),
            "no entry {i}"
        );
    }
    assert!(rt.find("results/messages").is_some());
    assert_eq!(entry(&rt).pane_id(), "messages");
    key(&mut rt, Key::Left, |m| (m.cmd, m.alt) = (true, true));
    assert_eq!(entry(&rt).kind, wb_query::split::StatementKind::Insert);
    assert!(
        rt.find("results/messages").is_some(),
        "an INSERT opens on Messages"
    );
    click(&mut rt, "results/entry/0");
    assert_eq!(entry(&rt).pane_id(), "results");
    assert!(rt.find("results/grid").is_some());
}

/// WB-052's budget: wheel-scrolling 100 000 rows at 120 Hz, p95 frame ≤ 8 ms (headless at 2×,
/// release), measured as Rune's own table benchmark does.
#[test]
#[ignore = "perf: cargo test --release -p wb-app --bin chwb results_scroll_perf -- --ignored"]
fn results_scroll_perf() {
    let mut rt = runtime(scenes::hundred_k);
    let (x, y) = rt
        .find("results-table")
        .unwrap_or_else(|| panic!("no table"));
    let mut times = Vec::new();
    for f in 1..=600 {
        let dy = if (f / 150) % 2 == 0 { -48.0 } else { 48.0 };
        rt.wheel(x, y, dy);
        let t = Instant::now();
        rt.frame(f as f64 / 120.0);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    let p95 = times[times.len() * 95 / 100];
    eprintln!(
        "results-100k scroll: p50 {:.2} ms, p95 {p95:.2} ms",
        times[times.len() / 2]
    );
    assert!(p95 <= 8.0, "p95 {p95:.2} ms");
}

/// FU-11 item 12: the index table's Type (kind and name) and Keys cells sit at their natural
/// width, so no fixture label ("PrimaryKey", "Skip iv", "toYYYYMM(d)") is cut to "…"; a skip
/// index's description ellipsizes after its name. At 1280 × 800 beside the schema pane the
/// Condition, Parts and Granules columns lie inside the visible grid, without scrolling.
#[test]
fn index_type_and_keys_are_not_truncated() {
    let k = crate::theme::kit();
    let rt = runtime(crate::features::explain::scenes::indexes);
    let els = rt.elements();
    let grid = rect(&rt, "explain/indexes/grid");
    let inside = |r: [f32; 4]| r[0] >= grid[0] - 0.5 && r[0] + r[2] <= grid[0] + grid[2] + 0.5;
    let mut seen = Vec::new();
    let mut counts = [0, 0, 0];
    for e in els
        .iter()
        .filter(|e| e.path.contains("explain-indexes/viewport/rows/"))
    {
        for (n, col) in ["/condition", "/parts", "/granules"].iter().enumerate() {
            if e.path.contains(col) {
                assert!(
                    inside(e.rect),
                    "{} outside the grid {grid:?}: {:?}",
                    e.path,
                    e.rect
                );
                counts[n] += 1;
            }
        }
        let (font, t) = if e.path.ends_with("/type/#0") {
            let t = e.text.clone().unwrap_or_default();
            // The kind and name, before a skip index's " · description".
            let head = t.split(" · ").next().unwrap_or_default().to_owned();
            (k.ty.ui, head)
        } else if e.path.ends_with("/keys/#0") {
            (k.ty.mono, e.text.clone().unwrap_or_default())
        } else {
            continue;
        };
        let need = rune::text::measure(&t, &[], font, None).0;
        assert!(e.rect[2] + 0.5 >= need, "{t} cut: {} < {need}", e.rect[2]);
        seen.push(t);
    }
    assert!(
        counts.iter().all(|&c| c > 0),
        "condition/parts/granules cells: {counts:?}"
    );
    for want in ["PrimaryKey", "toYYYYMM(d)", "Skip iv"] {
        assert!(seen.iter().any(|t| t == want), "no {want} cell in {seen:?}");
    }
    let cond = els
        .iter()
        .filter(|e| {
            e.path.contains("explain-indexes/viewport/rows/") && e.path.ends_with("/condition")
        })
        .map(|e| e.rect[2])
        .fold(f32::MAX, f32::min);
    assert!(cond >= 90.0, "Condition only {cond} wide");
}

/// FU-11 item 6: beside the side pane the sub-tabs keep their whole labels and Export ▾ stays
/// inside the column (the explain-indexes and stats-done scenes, four sub-tabs).
#[test]
fn the_header_clips_neither_a_sub_tab_nor_export() {
    let k = crate::theme::kit();
    // The four-sub-tab scenes FU-11 checked, and the five-sub-tab ones that clipped (FU-16 1).
    for scene in [
        crate::features::explain::scenes::indexes as fn(&mut AppState),
        crate::features::explain::scenes::stats_done,
        crate::features::query::status_scenes::done,
        crate::features::query::scenes::results,
        scenes::hundred_k,
    ] {
        let rt = runtime(scene);
        let els = rt.elements();
        let panes_seg = format!("{}/segment", rune::path_segment("results/panes"));
        let labels: Vec<_> = els
            .iter()
            .filter(|e| e.path.contains(&panes_seg) && e.path.ends_with("/label"))
            .collect();
        let more = rt.find(super::panes::MORE_KEY).is_some();
        assert!(labels.len() >= 4 || more, "{} sub-tabs", labels.len());
        for l in labels {
            let t = l.text.clone().unwrap_or_default();
            let need = rune::text::measure(&t, &[], k.ty.ui, None).0;
            assert!(l.rect[2] + 0.5 >= need, "{t} cut: {} < {need}", l.rect[2]);
        }
        let export = rect(&rt, crate::features::export::menu::BUTTON_KEY);
        let panes = rect(&rt, "results/panes");
        let body = els
            .iter()
            .find(|e| e.key.as_deref() == Some("results/area"))
            .map_or(f32::MAX, |e| e.rect[0] + e.rect[2]);
        assert!(
            export[0] >= panes[0] + panes[2],
            "Export overlaps the sub-tabs"
        );
        if more {
            let m = rect(&rt, super::panes::MORE_KEY);
            assert!(m[0] >= panes[0] + panes[2] && m[0] + m[2] <= export[0]);
        }
        assert!(
            export[0] + export[2] <= body + 0.5,
            "Export clipped: {export:?} past {body}"
        );
    }
}
