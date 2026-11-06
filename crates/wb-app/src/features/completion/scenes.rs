//! The completion popup's scenes (WB-030), over the `m0-demo` inventory with a query tab on the
//! local `default` server (database `analytics`), WB-029's captured catalog and the 26.9
//! completion capture (decoded here: scenes cannot await): `completion-from` (after `FROM `),
//! `completion-columns` (after `e.`), `completion-functions` (`tSOH`, with the signature),
//! `completion-loading` (the target's index still loading) and `completion-empty` (⌃Space with
//! nothing to offer).

use std::sync::Arc;

use serde_json::Value;
use wb_core::TargetId;
use wb_query::complete::{LIMIT, Parts, loader};
use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::result::ResultSet;
use wb_query::transport::QueryEvent;

use super::{Base, Seen};
use crate::features::query::state::text_hash;
use crate::features::schema::load::land;
use crate::features::schema::state::{Job, Payload};
use crate::shell::TabId;
use crate::state::AppState;

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../fixtures/http/26.9/",
            $name,
            ".json"
        ))
    };
}

/// The decoded body of a captured cassette.
fn rows(cassette: &str) -> ResultSet {
    let v: Value = serde_json::from_str(cassette).unwrap_or(Value::Null);
    let body = v["response"]["chunks"][0]["body"]
        .as_str()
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

/// The 26.9 parts the scenes complete from (settings left out: no scene needs them).
pub fn parts() -> Parts {
    let mut p = Parts::builtin();
    p.version = "26.9.1.1312".into();
    p.keywords = loader::decode_names(&rows(fixture!("completion-keywords")), "keyword");
    p.builtin_keywords = false;
    p.functions = loader::decode_functions(&rows(fixture!("completion-functions")));
    p.combinators = loader::decode_names(&rows(fixture!("completion-combinators")), "name");
    p.table_functions = loader::decode_named(&rows(fixture!("completion-table-functions")));
    p.formats = loader::decode_names(&rows(fixture!("completion-formats")), "name");
    p
}

/// The shell with a query tab on `default` (database `analytics`, side pane closed) holding
/// `text` with the caret at its end, and the catalog of `analytics` with `events`' columns.
fn behind(s: &mut AppState, text: &str) -> (TabId, TargetId) {
    use crate::features::schema::scenes as schema;
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", "/home/user/acme") {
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
    let id = crate::features::query::new_tab(s);
    let t = s.query.tab_mut(id);
    t.set_text(text);
    t.edit.set_caret(text.len());
    t.edit.focused = true;
    t.database = Some("analytics".into());
    if t.side.pane.is_open() {
        t.side.pane.toggle();
    }
    land(
        s,
        &target,
        Job::Databases,
        Ok(Payload::Databases(schema::databases())),
    );
    land(
        s,
        &target,
        Job::Objects("analytics".into()),
        Ok(Payload::Objects(schema::analytics())),
    );
    land(
        s,
        &target,
        Job::Columns("analytics".into(), "events".into()),
        Ok(Payload::Columns(schema::events_columns())),
    );
    (id, target)
}

/// Opens the popup on `tab` with what `complete` gives now, as a landed request would, and marks
/// the editor seen so `poll` has nothing to redo.
fn show(s: &mut AppState, tab: TabId, manual: bool, active: Option<usize>) {
    let t = &s.query.tabs[&tab];
    let text = t.edit.text.clone();
    let caret = t.edit.focus;
    let db = t.database.clone();
    let target = t.target.clone();
    let region = wb_query::complete::statement_region(&text, caret);
    let index = super::index_for(s, target.as_ref());
    let items = wb_query::complete::complete(
        &index,
        &text[region.clone()],
        caret - region.start,
        db.as_deref(),
        LIMIT,
    );
    let anchor = wb_query::complete::fragment(&text, caret).map_or(caret, |f| f.range.start);
    let sig = super::sig_of(s, target.as_ref());
    let c = &mut s.completion;
    c.open = true;
    c.manual = manual;
    c.tab = Some(tab);
    c.anchor = anchor;
    c.items = items;
    c.active = active;
    c.requested_sig = Some(sig);
    c.seen = Some(Seen {
        tab,
        hash: text_hash(&text),
        len: text.len(),
        caret,
    });
}

fn ready(s: &mut AppState, target: &TargetId) {
    s.completion
        .bases
        .insert(target.clone(), Base::Ready(Arc::new(parts())));
}

pub fn from(s: &mut AppState) {
    let (tab, target) = behind(s, "SELECT *\nFROM ev");
    ready(s, &target);
    show(s, tab, false, None);
}

pub fn columns(s: &mut AppState) {
    let (tab, target) = behind(s, "SELECT e.\nFROM analytics.events AS e\nLIMIT 10");
    // The caret right after `e.`.
    s.query.tab_mut(tab).edit.set_caret(9);
    ready(s, &target);
    show(s, tab, false, Some(0));
}

pub fn functions(s: &mut AppState) {
    let (tab, target) = behind(s, "SELECT tSOH");
    ready(s, &target);
    show(s, tab, false, Some(0));
}

pub fn loading(s: &mut AppState) {
    let (tab, target) = behind(s, "SELECT tSOH");
    s.completion.bases.insert(target, Base::Loading);
    show(s, tab, false, None);
}

pub fn empty(s: &mut AppState) {
    let (tab, target) = behind(s, "SELECT * FROM qqxj");
    ready(s, &target);
    show(s, tab, true, None);
}
