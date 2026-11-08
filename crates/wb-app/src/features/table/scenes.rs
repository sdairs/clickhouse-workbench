//! The Table page's scenes (WB-033), project `/fixture/acme`, the m0-demo inventory and the local
//! `default` server, with the reads decoded from the captured `table-*` cassettes (scenes cannot
//! await): `table-loading`, `table-data`, `table-data-filtered` (a filter, page 2, the filter
//! editor open), `table-empty`, `table-error`, `table-columns`, `table-parts` (two merges and a
//! mutation above the grid), `table-parts-grouped`, `table-ddl`, `table-view` (the view
//! banner), `table-kafka` (Data not read) and `table-gone`.

use serde_json::Value;
use wb_core::TargetId;
use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::result::ResultSet;
use wb_query::transport::QueryEvent;

use super::load::{Landed, Msg, header_from, land};
use super::sql::{Filter, FilterOp};
use super::{Draft, ErrorView, Load, SubTab, Total, open};
use crate::shell::TabId;
use crate::state::AppState;

pub const PROJECT: &str = "/fixture/acme";

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../fixtures/http/26.9/",
            $name,
            ".json"
        ))
    };
}

/// The decoded body of cassette `case` in `file` (one cassette or an array).
pub fn rows(file: &str, case: &str) -> ResultSet {
    let v: Value = serde_json::from_str(file).unwrap_or(Value::Null);
    let all = match v {
        Value::Array(a) => a,
        v => vec![v],
    };
    let body = all
        .iter()
        .find(|c| c["case"] == case)
        .and_then(|c| c["response"]["chunks"][0]["body"].as_str())
        .unwrap_or_default();
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100_000);
    let mut evs = d.feed(body.as_bytes());
    evs.extend(d.finish());
    let mut rs = ResultSet::default();
    for ev in evs {
        match ev {
            QueryEvent::Schema(s) => rs = ResultSet::new(s),
            QueryEvent::Rows(c) => rs.push(c),
            _ => {}
        }
    }
    rs
}

const INFO: &str = fixture!("table-info-events");

/// m0-demo with `default` the active target. Returns it.
pub fn behind(s: &mut AppState) -> TargetId {
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", PROJECT) {
        s.services.error = Some(format!("m0-demo: {e}"));
    }
    let target = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == "default")
        .map(|t| t.id.clone())
        .unwrap_or(TargetId::Remote {
            id: uuid::Uuid::nil(),
        });
    s.query.active_target = Some(target.clone());
    target
}

fn put(s: &mut AppState, tab: TabId, landed: Landed) {
    land(s, Msg { tab, landed });
}

/// `analytics.<name>` open with its header (from `info_case` in `info`) and columns landed.
fn with_info(s: &mut AppState, name: &str, info: &str, info_case: &str, busy: bool) -> TabId {
    let t = behind(s);
    let tab = open(s, t, "analytics", name);
    let (m, u) = if busy {
        (
            rows(fixture!("table-merges-events"), "table-merges-events"),
            rows(fixture!("table-mutations-events"), "table-mutations-events"),
        )
    } else {
        (
            rows(fixture!("table-merges-none"), "table-merges-none"),
            rows(fixture!("table-mutations-none"), "table-mutations-none"),
        )
    };
    let h = header_from(
        "analytics",
        &rows(info, info_case),
        &rows(fixture!("table-sizes-events"), "table-sizes-events"),
        &m,
        &u,
    );
    put(s, tab, Landed::Info(h));
    let cols = super::columns::decode(&rows(
        fixture!("table-columns-events"),
        "table-columns-events",
    ));
    put(s, tab, Landed::Columns(Ok(cols)));
    tab
}

fn events(s: &mut AppState, busy: bool) -> TabId {
    with_info(s, "events", INFO, "table-info-events", busy)
}

/// Lands a page as the poll would after the request went out.
fn page(s: &mut AppState, tab: TabId, file: &str, case: &str) {
    let Some(p) = s.table.pages.get_mut(&tab) else {
        return;
    };
    p.data.generation += 1;
    p.data.stale = false;
    let generation = p.data.generation;
    let (sql, _) = match (p.table(), p.columns.ready()) {
        (Some(t), Some(c)) => {
            let cols: Vec<_> = c.iter().map(|c| c.info.clone()).collect();
            super::sql::build_select(t, &cols, &p.data.query, false)
        }
        _ => Default::default(),
    };
    p.data.total = match p.table() {
        Some(t) if super::sql::needs_count(t, &p.data.query) => Total::Counting,
        Some(t) => t.total_rows.map_or(Total::Unknown, Total::Rows),
        None => Total::Unknown,
    };
    put(
        s,
        tab,
        Landed::Page {
            generation,
            sql,
            result: Ok(rows(file, case)),
        },
    );
}

fn sub(s: &mut AppState, tab: TabId, st: SubTab) {
    if let Some(p) = s.table.pages.get_mut(&tab) {
        p.subtab = st;
        p.data.stale = false;
    }
}

pub fn loading(s: &mut AppState) {
    let t = behind(s);
    let tab = open(s, t, "analytics", "events");
    if let Some(p) = s.table.pages.get_mut(&tab) {
        p.info = Load::Loading;
        p.columns = Load::Loading;
    }
}

pub fn data(s: &mut AppState) {
    let tab = events(s, false);
    page(s, tab, fixture!("table-page-events"), "table-page-events");
}

pub fn data_filtered(s: &mut AppState) {
    let tab = events(s, false);
    if let Some(p) = s.table.pages.get_mut(&tab) {
        p.data.query.filters.push(Filter {
            column: "status".into(),
            op: FilterOp::Eq,
            value: "paid".into(),
        });
        p.data.query.page = 1;
        p.data.draft = Some(Draft {
            column: "ts".into(),
            op: Some(FilterOp::Ge),
            value: rune::TextEdit::new("2026-11-01 00:00:00"),
            open: None,
        });
    }
    let file = fixture!("table-page-filtered-next");
    page(s, tab, file, "table-page-filtered-next");
    let generation = s.table.pages.get(&tab).map_or(0, |p| p.data.generation);
    put(
        s,
        tab,
        Landed::Count {
            generation,
            result: Ok(1600),
        },
    );
}

pub fn empty(s: &mut AppState) {
    let tab = events(s, false);
    if let Some(p) = s.table.pages.get_mut(&tab) {
        p.data.query.filters.push(Filter {
            column: "status".into(),
            op: FilterOp::Eq,
            value: "chargeback".into(),
        });
    }
    // The page's names and types with no rows.
    let rs = rows(fixture!("table-page-events"), "table-page-events");
    let mut none = ResultSet::new(rs.schema_arc().clone());
    none.set_capped(false);
    let Some(p) = s.table.pages.get_mut(&tab) else {
        return;
    };
    p.data.generation += 1;
    p.data.stale = false;
    let generation = p.data.generation;
    put(
        s,
        tab,
        Landed::Page {
            generation,
            sql: "SELECT * FROM analytics.`events` WHERE status = {f0:String} ORDER BY kind, user_id, ts LIMIT 200 OFFSET 0".into(),
            result: Ok(none),
        },
    );
    put(
        s,
        tab,
        Landed::Count {
            generation,
            result: Ok(0),
        },
    );
}

/// A memory-limit exception in the server's words.
const MEMORY_LIMIT: &str = "Code: 241. DB::Exception: Query memory limit exceeded: would use 9.31 GiB (attempt to allocate chunk of 4.00 MiB), maximum: 9.31 GiB. OvercommitTracker decision: Query was selected to stop by OvercommitTracker. (MEMORY_LIMIT_EXCEEDED) (version 26.9.1.1312 (official build))";

pub fn error(s: &mut AppState) {
    let tab = events(s, false);
    if let Some(p) = s.table.pages.get_mut(&tab) {
        p.data.stale = false;
        // The server's whole exception, as a read that hit the memory limit returns it: one
        // short line, the rest behind Details (FU-16 item 7).
        let se =
            wb_query::error::parse_exception(MEMORY_LIMIT).map(wb_query::error::QueryError::Server);
        p.data.status = Load::Failed(match &se {
            Some(e) => ErrorView::from_query(e),
            None => ErrorView::plain(MEMORY_LIMIT),
        });
    }
}

pub fn columns(s: &mut AppState) {
    let tab = events(s, false);
    sub(s, tab, SubTab::Columns);
}

fn parts_rows(s: &mut AppState, tab: TabId, grouped: bool) {
    let Some(p) = s.table.pages.get_mut(&tab) else {
        return;
    };
    p.subtab = SubTab::Parts;
    p.data.stale = false;
    p.parts.grouped = grouped;
    p.parts.generation += 1;
    let generation = p.parts.generation;
    if grouped {
        let r = crate::features::lineage::source::decode(&rows(
            fixture!("table-parts-grouped-events"),
            "table-parts-grouped-events",
        ))
        .unwrap_or_default();
        put(
            s,
            tab,
            Landed::Partitions {
                generation,
                result: Ok(r),
            },
        );
    } else {
        let r = crate::features::lineage::source::decode(&rows(
            fixture!("table-parts-events"),
            "table-parts-events",
        ))
        .unwrap_or_default();
        put(
            s,
            tab,
            Landed::Parts {
                generation,
                result: Ok((r, false)),
            },
        );
    }
}

pub fn parts(s: &mut AppState) {
    let tab = events(s, true);
    parts_rows(s, tab, false);
}

pub fn parts_grouped(s: &mut AppState) {
    let tab = events(s, false);
    parts_rows(s, tab, true);
}

pub fn ddl(s: &mut AppState) {
    let tab = events(s, false);
    sub(s, tab, SubTab::Ddl);
    let d = wb_query::catalog::decode::first_text(&rows(
        fixture!("table-show-create-events"),
        "table-show-create-events",
    ))
    .unwrap_or_default();
    put(s, tab, Landed::Ddl(Ok(d)));
}

pub fn view(s: &mut AppState) {
    let tab = with_info(
        s,
        "v_recent",
        fixture!("table-info-view"),
        "table-info-view",
        false,
    );
    // A view has no parts: its header shows no sizes, and its columns none.
    if let Some(p) = s.table.pages.get_mut(&tab) {
        if let Load::Ready(h) = &mut p.info {
            h.sizes = None;
        }
        if let Load::Ready(c) = &mut p.columns {
            for r in c.iter_mut() {
                r.info.compressed = 0;
                r.info.uncompressed = 0;
                r.marks = 0;
            }
        }
    }
    page(s, tab, fixture!("table-page-events"), "table-page-events");
}

pub fn kafka(s: &mut AppState) {
    let tab = with_info(
        s,
        "events_queue",
        fixture!("table-info-kafka"),
        "table-info-kafka",
        false,
    );
    if let Some(p) = s.table.pages.get_mut(&tab) {
        if let Load::Ready(h) = &mut p.info {
            h.sizes = None;
        }
        p.data.stale = false;
    }
}

pub fn gone(s: &mut AppState) {
    let t = behind(s);
    let tab = open(s, t, "analytics", "dropped");
    put(
        s,
        tab,
        Landed::Info(header_from(
            "analytics",
            &rows(fixture!("table-info-gone"), "table-info-gone"),
            &ResultSet::default(),
            &ResultSet::default(),
            &ResultSet::default(),
        )),
    );
}
