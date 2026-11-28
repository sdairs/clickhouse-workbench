//! Layout tests at the snapshot size (1280 × 800, `snap_all`'s window) on the exact scenes the
//! wave-8 review found clipped (FU-16 items 1, 4 and 12): each scene runs with its own side-pane
//! and inspector state, and every check compares an element's rect with its container's.

use rune::{Env, Runtime};

use super::grid::EntrySource;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn settled_at(scene: fn(&mut AppState), size: (f32, f32)) -> Runtime<AppState> {
    let mut s = AppState::default();
    scene(&mut s);
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, size, env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    for _ in 0..8 {
        rt.frame(DT);
    }
    rt
}

/// `scene` in a 1280 × 800 window at 2×, settled over a few frames (so the layout reads the
/// views use have landed), as `--snap` renders it.
pub(crate) fn settled(scene: fn(&mut AppState)) -> Runtime<AppState> {
    settled_at(scene, (1280.0, 800.0))
}

pub(crate) fn rect_of(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .map(|e| e.rect)
        .unwrap_or_else(|| panic!("no {key}"))
}

/// `inner` lies within `outer` on both axes (half a point of rounding).
pub(crate) fn within(inner: [f32; 4], outer: [f32; 4]) -> bool {
    inner[2] > 0.0
        && inner[0] >= outer[0] - 0.5
        && inner[0] + inner[2] <= outer[0] + outer[2] + 0.5
        && inner[1] >= outer[1] - 0.5
        && inner[1] + inner[3] <= outer[1] + outer[3] + 0.5
}

fn overlaps_x(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] - 0.5 && b[0] < a[0] + a[2] - 0.5
}

/// Item 1: in `query-done`, `query-results` and `results-100k` (side pane open, five sub-tabs)
/// every sub-tab label shown, and "More ▾" when some don't fit, lies inside `results/area` at
/// its measured width; Export ▾ lies inside it too and overlaps neither the segmented control
/// nor "More ▾".
#[test]
fn the_results_header_clips_nothing_beside_the_side_pane() {
    let k = crate::theme::kit();
    let font = rune::TextStyle {
        line_height: 13.0,
        ..k.ty.ui
    };
    for (name, scene) in [
        (
            "query-done",
            crate::features::query::status_scenes::done as fn(&mut AppState),
        ),
        ("query-results", crate::features::query::scenes::results),
        ("results-100k", super::scenes::hundred_k),
    ] {
        let rt = settled(scene);
        assert!(
            rt.find("query/side/schema").is_some() || rt.find("query/side").is_some(),
            "{name}: the side pane is open, as in the snapshot"
        );
        let area = rect_of(&rt, "results/area");
        let els = rt.elements();
        let panes_seg = format!("{}/segment", rune::path_segment("results/panes"));
        let labels: Vec<_> = els
            .iter()
            .filter(|e| e.path.contains(&panes_seg) && e.path.ends_with("/label"))
            .collect();
        assert!(!labels.is_empty(), "{name}: no sub-tabs");
        let more = els
            .iter()
            .find(|e| e.key.as_deref() == Some(super::panes::MORE_KEY));
        let entry =
            super::ActiveEntry::get(&rt.state).unwrap_or_else(|| panic!("{name}: no entry"));
        let total = super::panes::tabs(entry).len();
        assert!(
            labels.len() == total || more.is_some(),
            "{name}: {} of {total} sub-tabs and no More ▾",
            labels.len()
        );
        for l in &labels {
            let t = l.text.clone().unwrap_or_default();
            let need = rune::text::measure(&t, &[], font, None).0;
            assert!(
                l.rect[2] + 0.5 >= need,
                "{name}: {t} cut: {} < {need}",
                l.rect[2]
            );
            assert!(
                within(l.rect, area),
                "{name}: {t} {:?} outside results/area {area:?}",
                l.rect
            );
        }
        let export = rect_of(&rt, crate::features::export::menu::BUTTON_KEY);
        let panes = rect_of(&rt, "results/panes");
        assert!(
            within(export, area),
            "{name}: Export {export:?} outside results/area {area:?}"
        );
        assert!(
            within(panes, area),
            "{name}: the sub-tabs {panes:?} outside results/area {area:?}"
        );
        assert!(
            !overlaps_x(export, panes),
            "{name}: Export {export:?} overlaps the sub-tabs {panes:?}"
        );
        if let Some(m) = more {
            assert!(
                within(m.rect, area),
                "{name}: More ▾ {:?} outside {area:?}",
                m.rect
            );
            assert!(
                !overlaps_x(export, m.rect),
                "{name}: Export overlaps More ▾"
            );
        }
    }
}

/// Item 4: in `table-data` and `results-100k` the last header the grid shows keeps its name
/// whole inside the grid, or lies wholly past its edge; the fade is there.
#[test]
fn the_last_visible_grid_header_keeps_its_name() {
    for (name, scene) in [
        (
            "table-data",
            crate::features::table::scenes::data as fn(&mut AppState),
        ),
        ("results-100k", super::scenes::hundred_k),
    ] {
        let rt = settled(scene);
        let grid = rect_of(&rt, "results/grid-scroll");
        let els = rt.elements();
        assert!(
            els.iter()
                .any(|e| e.key.as_deref() == Some("results/grid-more")),
            "{name}: no right-edge fade"
        );
        let entry_names: Vec<String> = {
            let e = if name == "table-data" {
                crate::features::table::data::PageEntry::get(&rt.state)
            } else {
                super::ActiveEntry::get(&rt.state)
            }
            .unwrap_or_else(|| panic!("{name}: no entry"));
            e.rows
                .schema()
                .columns
                .iter()
                .map(|c| c.name.clone())
                .collect()
        };
        let k = crate::theme::kit();
        let st = rune_kit::TableStyle::from_kit(k);
        let mut checked = 0;
        for (j, col) in entry_names.iter().enumerate() {
            let key = format!("header/c{j}");
            let Some(h) = els.iter().find(|e| {
                e.role == "columnheader" && e.path.ends_with(&format!("results-table/{key}"))
            }) else {
                continue; // not built: past the edge
            };
            let r = h.rect;
            if r[0] >= grid[0] + grid[2] - 0.5 {
                continue; // wholly past the edge
            }
            // Where the header's label starts, and how wide its name is.
            let label = els
                .iter()
                .filter(|e| e.path.starts_with(&h.path) && e.text.is_some())
                .find(|e| {
                    e.text
                        .as_deref()
                        .is_some_and(|t| t.starts_with(col.as_str()))
                })
                .unwrap_or_else(|| panic!("{name}: {key} has no label starting {col}"));
            if label.rect[0] >= grid[0] + grid[2] - 0.5 {
                continue; // label (e.g. a right-aligned column's) lies wholly past the edge
            }
            let name_w = rune::text::measure(col, &[], st.header_font, None).0;
            assert!(
                label.rect[0] + name_w <= grid[0] + grid[2] + 0.5,
                "{name}: {key}'s name {col} is cut by the grid edge ({:?} + {name_w} past {grid:?})",
                label.rect
            );
            checked += 1;
        }
        assert!(checked >= 2, "{name}: only {checked} headers visible");
    }
}

/// Item 12: `results-raw` says in one line why Export ▾ is disabled.
#[test]
fn raw_output_says_why_export_is_disabled() {
    let rt = settled(super::scenes::raw);
    let els = rt.elements();
    let export = els
        .iter()
        .find(|e| e.key.as_deref() == Some(crate::features::export::menu::BUTTON_KEY))
        .unwrap_or_else(|| panic!("no Export"));
    assert!(!export.focusable, "Export is disabled");
    assert!(export.help.is_some(), "Export has its reason as a tooltip");
    let reason = rect_of(&rt, "results/raw-export-reason");
    assert!(within(reason, rect_of(&rt, "results/area")));
}

/// The elements whose path runs through `under` (a key path) with `role`.
fn under<'a>(els: &'a [rune::ElementInfo], under: &str, role: &str) -> Vec<&'a rune::ElementInfo> {
    let seg = rune::path_segment(under);
    let seg: &str = &seg;
    els.iter()
        .filter(|e| e.role == role && !e.exiting && e.path.contains(seg))
        .collect()
}

/// The scroll viewport keyed `scroll` inside `parent`.
fn viewport(rt: &Runtime<AppState>, parent: &str) -> [f32; 4] {
    let child_scroll = format!("{}/scroll", rune::path_segment(parent));
    let keyed_scroll = format!("{parent}/scroll");
    rt.elements()
        .into_iter()
        .find(|e| {
            e.path.ends_with(&child_scroll)
                || e.key.as_deref() == Some(keyed_scroll.as_str())
                || e.key.as_deref() == Some(parent)
        })
        .map(|e| e.rect)
        .unwrap_or_else(|| panic!("no {parent} viewport"))
}

/// Scrolls the viewport at `view` sideways until the header labelled `label` (under `parent`)
/// lies wholly inside it; returns its rect.
fn scroll_header_in(
    rt: &mut Runtime<AppState>,
    parent: &str,
    view: [f32; 4],
    label: &str,
) -> [f32; 4] {
    let (x, y) = (view[0] + view[2] / 2.0, view[1] + view[3] / 2.0);
    for _ in 0..60 {
        let els = rt.elements();
        if let Some(h) = under(&els, parent, "columnheader")
            .into_iter()
            .find(|h| h.label.as_deref() == Some(label))
            && within(h.rect, view)
        {
            return h.rect;
        }
        rt.wheel_xy(x, y, -40.0, 0.0);
        rt.frame(DT);
    }
    panic!("{label} never scrolled inside {view:?}");
}

/// Item 2: in `explain-indexes`, every header and cell lies inside the grid's scroll viewport
/// once scrolled to (the fade is there while it overflows); the Type texts are whole, the
/// Min-Max condition is whole (or has its tooltip), and the skip index shows a condition.
#[test]
fn the_index_table_fits_its_grid_and_reads_whole() {
    let mut rt = settled(crate::features::explain::scenes::indexes);
    let grid = rect_of(&rt, "explain/indexes/grid");
    let view = viewport(&rt, "explain/indexes/grid");
    assert!(
        within(view, grid),
        "the viewport {view:?} is inside {grid:?}"
    );
    let els = rt.elements();
    let grid_seg = rune::path_segment("explain/indexes/grid");
    let grid_seg: &str = &grid_seg;
    assert!(
        els.iter()
            .any(|e| e.key.as_deref() == Some("results/grid-more") && e.path.contains(grid_seg)),
        "no right-edge fade"
    );
    let k = crate::theme::kit();
    let types: Vec<_> = els
        .iter()
        .filter(|e| {
            e.path.contains("explain-indexes/viewport/rows/") && e.path.ends_with("/type/#0")
        })
        .collect();
    assert_eq!(types.len(), 4, "one Type cell per index");
    for e in types {
        let t = e.text.clone().unwrap_or_default();
        let need = rune::text::measure(&t, &[], k.ty.ui, None).0;
        assert!(
            e.rect[2] + 0.5 >= need,
            "Type {t} cut: {} < {need}",
            e.rect[2]
        );
        assert!(
            within(e.rect, view),
            "Type {t} {:?} outside {view:?}",
            e.rect
        );
        assert!(
            e.help.is_some(),
            "Type {t} has the full kind as its tooltip"
        );
    }
    let minmax = els
        .iter()
        .find(|e| e.key.as_deref() == Some("explain/indexes/condition/0"))
        .unwrap_or_else(|| panic!("no Min-Max condition"));
    let t = minmax.text.clone().unwrap_or_default();
    let need = rune::text::measure(&t, &[], k.ty.mono, None).0;
    assert!(
        minmax.rect[2] + 0.5 >= need || minmax.help.is_some(),
        "Min-Max condition {t} cut without a tooltip"
    );
    assert!(
        within(minmax.rect, view),
        "Min-Max condition outside the grid"
    );
    assert!(
        els.iter()
            .any(|e| e.key.as_deref() == Some("explain/indexes/condition/3")),
        "the skip index shows a condition, not —"
    );
    let labels: Vec<String> = under(&els, "explain/indexes", "columnheader")
        .iter()
        .filter_map(|h| h.label.clone())
        .collect();
    assert!(labels.len() >= 5, "{labels:?}");
    for label in labels {
        let h = scroll_header_in(&mut rt, "explain/indexes", view, &label);
        let els = rt.elements();
        for c in under(&els, "explain/indexes", "gridcell")
            .into_iter()
            .filter(|c| (c.rect[0] - h[0]).abs() < 1.0)
        {
            assert!(
                within(c.rect, view),
                "{label} cell {:?} outside {view:?}",
                c.rect
            );
        }
    }
}

/// Item 3: in `table-columns`, every WB-033 column header scrolls inside the grid; the fade
/// and the "more columns" line are there while columns overflow; Ratio's header and cells are
/// whole.
#[test]
fn every_columns_tab_column_can_be_reached() {
    let mut rt = settled(crate::features::table::scenes::columns);
    let grid = rect_of(&rt, "table/columns");
    let view = viewport(&rt, "table/columns");
    assert!(within(view, grid));
    let els = rt.elements();
    let cols_seg = rune::path_segment("table/columns");
    let cols_seg: &str = &cols_seg;
    assert!(
        els.iter()
            .any(|e| e.key.as_deref() == Some("results/grid-more") && e.path.contains(cols_seg)),
        "no right-edge fade"
    );
    assert!(
        els.iter()
            .any(|e| e.key.as_deref() == Some("table/columns/more")),
        "no scroll cue line"
    );
    let k = crate::theme::kit();
    let mono = rune_kit::TableStyle::from_kit(k).mono;
    for (_, title) in crate::features::table::columns::COLUMNS {
        let h = scroll_header_in(&mut rt, "table/columns", view, title);
        assert!(within(h, grid), "{title} {h:?} outside {grid:?}");
        if title == "Ratio" {
            let els = rt.elements();
            let cells: Vec<_> = under(&els, "table/columns", "gridcell")
                .into_iter()
                .filter(|c| (c.rect[0] - h[0]).abs() < 1.0)
                .collect();
            assert!(!cells.is_empty(), "no Ratio cells");
            for c in cells {
                assert!(within(c.rect, view), "a Ratio cell {:?} is cut", c.rect);
                for t in els
                    .iter()
                    .filter(|e| e.path.starts_with(&c.path) && e.text.is_some())
                {
                    let words = t.text.clone().unwrap_or_default();
                    let need = rune::text::measure(&words, &[], mono, None).0;
                    assert!(t.rect[2] + 0.5 >= need, "Ratio {words} cut");
                }
            }
        }
    }
}

/// Item 7: `table-error` is the shared envelope (title, Details, Retry and Copy SQL); Export ▾
/// and the page size are disabled, and the pager is hidden.
#[test]
fn a_failed_table_read_is_the_shared_envelope_with_its_controls_off() {
    let rt = settled(crate::features::table::scenes::error);
    let els = rt.elements();
    let has = |k: &str| {
        els.iter()
            .any(|e| e.key.as_deref() == Some(k) && !e.exiting)
    };
    assert!(has("table/error"));
    assert!(has("table/error/actions"));
    assert!(has("table/retry") && has("table/copy-sql"));
    let err_seg = rune::path_segment("table/error");
    let err_seg: &str = &err_seg;
    assert!(
        els.iter()
            .any(|e| e.path.contains(err_seg) && e.label.as_deref() == Some("Details")),
        "no Details disclosure"
    );
    assert!(!has("table/data/pager"));
    let export = els
        .iter()
        .find(|e| e.key.as_deref() == Some(crate::features::table::data::EXPORT_KEY))
        .unwrap_or_else(|| panic!("no Export"));
    assert!(!export.focusable, "Export is disabled");
    assert_eq!(
        export.help.as_deref(),
        Some(crate::features::table::data::LOAD_FAILED)
    );
    let page_size_seg = rune::path_segment("table/data/page-size");
    let page_size_seg: &str = &page_size_seg;
    let segments: Vec<_> = els
        .iter()
        .filter(|e| e.path.contains(page_size_seg) && e.role == "radio")
        .collect();
    assert!(!segments.is_empty());
    assert!(
        segments.iter().all(|e| !e.focusable),
        "page size is disabled"
    );
}

/// Item 11: `table-kafka` has its engine badge; Kafka and view tables disable Parts.
#[test]
fn stream_and_view_tables_disable_parts() {
    for (name, scene) in [
        (
            "table-kafka",
            crate::features::table::scenes::kafka as fn(&mut AppState),
        ),
        ("table-view", crate::features::table::scenes::view),
    ] {
        let rt = settled(scene);
        let els = rt.elements();
        let parts = els
            .iter()
            .find(|e| e.key.as_deref() == Some("table/subtab/parts"))
            .unwrap_or_else(|| panic!("{name}: no Parts tab"));
        assert!(!parts.focusable, "{name}: Parts is disabled");
        assert!(parts.help.is_some(), "{name}: Parts says why");
        if name == "table-kafka" {
            assert!(
                els.iter()
                    .any(|e| e.key.as_deref() == Some("table/header/badge")),
                "no Kafka badge"
            );
        }
    }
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

/// Item 1's "More ▾": picking a sub-tab from it opens that pane and shows it in the control.
#[test]
fn more_opens_a_sub_tab_that_did_not_fit() {
    // Narrower window so sub-tabs overflow even without a permanent inspector column (UX v2).
    let mut rt = settled_at(crate::features::query::status_scenes::done, (960.0, 800.0));
    let entry = super::ActiveEntry::get(&rt.state).unwrap_or_else(|| panic!("no entry"));
    let tabs = super::panes::tabs(entry);
    let panes_seg = format!("{}/segment", rune::path_segment("results/panes"));
    let shown: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| e.path.contains(&panes_seg) && e.role == "radio")
        .filter_map(|e| e.label)
        .collect();
    let (id, title) = *tabs
        .iter()
        .find(|t| !shown.iter().any(|s| s == t.1))
        .unwrap_or_else(|| panic!("every sub-tab fits: {shown:?}"));
    click(&mut rt, super::panes::MORE_KEY);
    click(&mut rt, &format!("results/panes-more/{id}"));
    let entry = super::ActiveEntry::get(&rt.state).unwrap_or_else(|| panic!("no entry"));
    assert_eq!(entry.pane_id(), id);
    assert!(!entry.more_open, "the menu closed");
    let selected = rt
        .elements()
        .into_iter()
        .any(|e| e.path.contains(&panes_seg) && e.label.as_deref() == Some(title));
    assert!(selected, "{title} took a place in the control");
    // Export still fits beside it.
    assert!(within(
        rect_of(&rt, crate::features::export::menu::BUTTON_KEY),
        rect_of(&rt, "results/area")
    ));
}
