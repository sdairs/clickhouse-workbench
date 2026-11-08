//! The parameters bar (`history/params`): when a query tab's SQL has `{name:Type}` parameters
//! (WB-024's lexer `Param` tokens), a row of labelled inputs over the editor, prefilled from a
//! saved query's `parameters`. Their values go to Save / Update as `--param name=value`, and to a
//! run as `param_<name>` ([`values`], read by `query::run`). The Query API route can't send
//! parameters, so the bar says so there (`history/params/needs-direct`).
//!
//! Run rule (FU-07): the inventory guesses the Query API for every Cloud service, but a saved
//! password makes the resolve give HTTP, and only the worker may read the keychain. So on the
//! guessed route the note says a run without a saved password fails ([`NEEDS_DIRECT_GUESS`]) and
//! Run stays enabled; once a resolve put the tab on the Query API the note is [`NEEDS_DIRECT`]
//! and Run is disabled (`query::run::params_need_direct`).

use std::collections::{BTreeMap, HashMap};

use rune::{El, TextEdit, col, row, text};
use rune_kit::TextInput;
use wb_query::lex::{Tok, tokens};
use wb_query::transport::Route;

use crate::feature::ViewCtx;
use crate::features::query::state::Readiness;
use crate::shell::TabId;
use crate::state::AppState;

/// Shown once a resolve put the tab on the Query API route (Run is disabled).
pub const NEEDS_DIRECT: &str = "Parameters need a direct connection (add the service password)";
/// Shown on the inventory's guessed Query API route, before a resolve (Run stays enabled).
pub const NEEDS_DIRECT_GUESS: &str = "Parameters need a direct connection: Run uses the service's saved password, and fails without one.";

/// One tab's parameters.
#[derive(Default)]
pub struct ParamsState {
    /// In order of first use: `(name, type)`.
    pub list: Vec<(String, String)>,
    pub values: HashMap<String, TextEdit>,
    /// Defaults to prefill (a saved query's), used as names appear.
    pub defaults: BTreeMap<String, String>,
    /// The text `list` was read from.
    seen: Option<(usize, u64)>,
}

/// The `{name:Type}` parameters of `sql`, in order of first use, each name once.
pub fn parse(sql: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (tok, r) in tokens(sql) {
        if tok != Tok::Param {
            continue;
        }
        let inner = sql[r].trim_start_matches('{').trim_end_matches('}');
        let Some((name, ty)) = inner.split_once(':') else {
            continue;
        };
        let (name, ty) = (name.trim(), ty.trim());
        if name.is_empty() || out.iter().any(|(n, _)| n == name) {
            continue;
        }
        out.push((name.to_owned(), ty.to_owned()));
    }
    out
}

fn fingerprint(text: &str) -> (usize, u64) {
    (text.len(), crate::features::query::state::text_hash(text))
}

/// Re-reads the active tab's parameters when its text changed. True when the list changed.
pub fn poll(s: &mut AppState) -> bool {
    s.history.params.retain(|t, _| s.shell.tabs.contains(*t));
    let Some(tab) = crate::features::query::active(s) else {
        return false;
    };
    let Some(text) = s.query.tabs.get(&tab).map(|t| t.edit.text.clone()) else {
        return false;
    };
    let fp = fingerprint(&text);
    let p = s.history.params.entry(tab).or_default();
    if p.seen == Some(fp) {
        return false;
    }
    p.seen = Some(fp);
    let list = parse(&text);
    if list == p.list {
        return false;
    }
    for (name, _) in &list {
        if !p.values.contains_key(name) {
            let v = p.defaults.get(name).cloned().unwrap_or_default();
            p.values.insert(name.clone(), TextEdit::new(&v));
        }
    }
    p.values.retain(|n, _| list.iter().any(|(m, _)| m == n));
    p.list = list;
    true
}

/// Sets `tab`'s defaults (a saved query's `parameters`) and fills its inputs from them.
pub fn prefill(s: &mut AppState, tab: TabId, defaults: &BTreeMap<String, String>) {
    let p = s.history.params.entry(tab).or_default();
    p.defaults = defaults.clone();
    p.values = defaults
        .iter()
        .map(|(k, v)| (k.clone(), TextEdit::new(v)))
        .collect();
    p.seen = None;
}

/// `tab`'s parameter values, every listed name (empty when unset).
pub fn values(s: &AppState, tab: TabId) -> BTreeMap<String, String> {
    let Some(p) = s.history.params.get(&tab) else {
        return BTreeMap::new();
    };
    p.list
        .iter()
        .map(|(n, _)| {
            let v = p.values.get(n).map(|e| e.text.clone()).unwrap_or_default();
            (n.clone(), v)
        })
        .collect()
}

/// The bar over `tab`'s editor; `None` without parameters.
pub fn bar(s: &AppState, tab: TabId, vcx: &mut ViewCtx<'_>) -> Option<El> {
    let k = vcx.th.kit;
    let p = s.history.params.get(&tab)?;
    if p.list.is_empty() {
        return None;
    }
    let mut fields = row().w_full().gap(8.0).flex_wrap();
    for (name, ty) in &p.list {
        let edit = p.values.get(name)?;
        let n = name.clone();
        fields = fields.child(
            col()
                .key(format!("history/params/{name}"))
                .gap(2.0)
                .w(180.0)
                .child(
                    text(format!("{name}: {ty}"))
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted)
                        .a11y_hidden(),
                )
                .child(
                    TextInput::new(edit)
                        .placeholder(ty.clone())
                        .label(format!("Parameter {name}"))
                        .width(None)
                        .on_edit(move |s: &mut AppState| {
                            s.history
                                .params
                                .entry(tab)
                                .or_default()
                                .values
                                .entry(n.clone())
                                .or_insert_with(|| TextEdit::new(""))
                        })
                        .build(k),
                ),
        );
    }
    let mut out = col()
        .key("history/params")
        .w_full()
        .gap(6.0)
        .px(12.0)
        .py(8.0)
        .fill(k.c.layer_01)
        .child(
            text("PARAMETERS")
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_muted),
        )
        .child(fields);
    // On the Query API route, guessed or resolved (WB-028); Run is disabled only once resolved.
    let api = matches!(
        crate::features::query::run::readiness(s, tab),
        Readiness::Ready {
            route: Route::QueryApi,
            ..
        }
    );
    if api {
        let note = if crate::features::query::run::params_need_direct(s, tab) {
            NEEDS_DIRECT
        } else {
            NEEDS_DIRECT_GUESS
        };
        out = out.child(
            text(note)
                .key("history/params/needs-direct")
                .font(k.ty.small)
                // Amber is for transitions only: an explanation is muted.
                .color(k.c.text_muted)
                .wrap(),
        );
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_in_order_each_once() {
        let p = parse(
            "SELECT * FROM t WHERE ts >= {since:DateTime} AND s = {status: String} \
             AND ts < {since:DateTime} -- {not:Param}\n AND x = '{nor:This}'",
        );
        assert_eq!(
            p,
            vec![
                ("since".to_owned(), "DateTime".to_owned()),
                ("status".to_owned(), "String".to_owned()),
            ]
        );
        assert!(parse("SELECT 1").is_empty());
    }
}
