//! The filter above the tree (`schema/filter`): a local filter over loaded nodes on every
//! keystroke, and a debounced server search (`rune::Latest`) for databases not loaded yet, whose
//! hits are inserted under their databases (which become partially loaded). Esc clears it.

use std::sync::Arc;

use rune::{El, Key, Tx};
use rune_kit::{Kit, TextInput};
use wb_core::TargetId;
use wb_query::catalog::Catalog;

use super::load;
use crate::state::AppState;

/// The filter field.
pub fn view(s: &AppState, k: &Kit) -> El {
    TextInput::new(&s.schema.filter)
        .placeholder("Filter")
        .label("Filter schema")
        .leading_icon(k.glyph.search)
        .clear_button()
        .width(None)
        .on_edit(|s: &mut AppState| &mut s.schema.filter)
        .on_change(|s: &mut AppState, _tx: &mut Tx| changed(s))
        .on_key(|s: &mut AppState, ev: &rune::KeyEvent, _tx: &mut Tx| {
            if ev.key == Key::Escape && !s.schema.filter.text.is_empty() {
                clear(s);
                return true;
            }
            false
        })
        .build(k)
        .key("schema/filter")
}

/// Clears the filter (Esc).
pub fn clear(s: &mut AppState) {
    s.schema.filter.replace_text("");
    changed(s);
}

/// The text changed: filter locally now, search the server after the debounce.
pub fn changed(s: &mut AppState) {
    apply(s);
    request(s);
}

/// Applies the filter to the current tree when its query differs from the last applied one
/// (or `force`, after a rebuild). True when the tree changed.
pub fn apply_if_changed(s: &mut AppState, force: bool) -> bool {
    if !force && s.schema.query() == s.schema.applied_filter {
        return false;
    }
    apply(s);
    true
}

fn apply(s: &mut AppState) {
    let q = s.schema.query().to_lowercase();
    s.schema.applied_filter = s.schema.query().to_owned();
    if let Some(c) = s.schema.current.clone()
        && let Some(t) = s.schema.targets.get_mut(&c)
        && !t.tree.is_filtering()
        && !q.is_empty()
    {
        t.unfiltered_open = super::tree::open_ids(&t.tree);
    }
    let m = s.schema.model_mut();
    if q.is_empty() {
        m.clear_filter();
    } else {
        m.filter(|n| n.label.to_lowercase().contains(&q));
    }
}

/// Sends the server search for the current query, unless every database is loaded already.
pub fn request(s: &mut AppState) {
    let q = s.schema.query().to_owned();
    let Some(target_id) = s.schema.current.clone() else {
        return;
    };
    if q.is_empty() {
        s.schema.search.cancel();
        s.schema.searched = None;
        return;
    }
    let cols = s.schema.search_columns;
    let all_loaded = s.schema.cur().is_some_and(|t| {
        t.catalog
            .databases()
            .is_some_and(|dbs| dbs.iter().all(|d| t.db_loaded(&d.name)))
    });
    if all_loaded && !cols {
        return;
    }
    let (Some(handle), Some(target)) =
        (load::handle(s), s.inventory.store.get(&target_id).cloned())
    else {
        return;
    };
    let key = (target_id.clone(), q.clone(), cols);
    if s.schema.searched.as_ref() == Some(&key) {
        return;
    }
    s.schema.searched = Some(key);
    let resolver = s.query.resolver.clone();
    s.schema.search.request(
        (target_id, q, cols),
        move |(tid, q, cols): (TargetId, String, bool)| {
            let result = match resolver(&target) {
                Ok(r) => {
                    let t = Arc::clone(&r.transport);
                    handle
                        .block_on(async move {
                            Catalog::new(t.as_ref())
                                .search(&q, cols)
                                .await
                                .map(|h| (q, h))
                        })
                        .map_err(|e| load::message(&e))
                }
                Err(e) => Err(e.to_string()),
            };
            match result {
                Ok((q, hits)) => (tid, q, Ok(hits)),
                Err(e) => (tid, String::new(), Err(e)),
            }
        },
    );
}

/// Lands a search answer: hits in databases that aren't loaded go under them. True when the
/// tree changed.
pub fn land(s: &mut AppState) -> bool {
    let Some((target, q, result)) = s.schema.search.take() else {
        return false;
    };
    let Ok(hits) = result else {
        return false;
    };
    if q != s.schema.query() {
        return false;
    }
    let t = s.schema.target_mut(&target);
    let mut by_db: std::collections::BTreeMap<String, Vec<_>> = std::collections::BTreeMap::new();
    for h in hits {
        if t.db_loaded(&h.database) && h.column.is_none() {
            continue;
        }
        if t.catalog.columns(&h.database, &h.table).is_some() {
            continue;
        }
        by_db.entry(h.database.clone()).or_default().push(h);
    }
    if by_db.is_empty() {
        return false;
    }
    for (db, hits) in by_db {
        let list = t.partial.entry(db).or_default();
        for h in hits {
            if !list.contains(&h) {
                list.push(h);
            }
        }
    }
    t.dirty = true;
    true
}
