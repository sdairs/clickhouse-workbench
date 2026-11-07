//! Kill a live query (WB-037 "Kill"): a row's ✕ opens WB-022's confirm dialog (typed name on
//! `prod`, D-12) with the user, elapsed time, replica and the query's first 300 characters.
//! Confirm sends `KILL QUERY … ASYNC` once, through the target's transport and not read-only,
//! then refreshes Live; the row shows "cancelling" until it leaves `system.processes`, or
//! "still running" after 10 s. Cancel sends nothing.
//!
//! Kill is disabled when the route is the Query API on OAuth credentials (read-only). A user
//! without the `KILL QUERY` grant gets the server's error, shown as is.

use wb_core::{Confirmation, TargetId};
use wb_query::transport::{Route, collect};

use super::fetch::job;
use super::{ErrorView, Msg, fetch_live, is_cloud, sql, target_name};
use crate::features::cloud_auth::WriteAbility;
use crate::features::env_tags::confirm::{self, ConfirmRequest};
use crate::state::AppState;

/// Characters of the query the dialog shows.
pub const PREVIEW_CHARS: usize = 300;

/// Why ✕ is disabled for `target`, or `None`.
pub fn disabled_reason(s: &AppState, target: &TargetId) -> Option<&'static str> {
    let api = match s.connections.views.get(target).and_then(|v| v.route) {
        Some((route, _)) => route == Route::QueryApi,
        // Not resolved yet: a Cloud service without a saved password goes over the Query API.
        None => is_cloud(target),
    };
    (api && s.cloud_auth.write_ability() == WriteAbility::NeedsApiKey)
        .then_some("Signed in with OAuth, which is read-only: use an API key to kill queries")
}

/// The confirm level: the target's name typed on prod, else a plain confirm.
pub fn level(s: &AppState, target: &TargetId) -> Confirmation {
    if s.env_tags.policy().is_prod(target) {
        Confirmation::TypedName
    } else {
        Confirmation::Simple
    }
}

/// `text` cut to `n` characters, with "…" when cut.
pub fn preview(text: &str, n: usize) -> String {
    let mut out: String = text.chars().take(n).collect();
    if text.chars().count() > n {
        out.push('…');
    }
    out
}

/// ✕ on `query_id`: asks first.
pub fn ask(s: &mut AppState, target: &TargetId, query_id: &str) {
    if disabled_reason(s, target).is_some() {
        return;
    }
    let Some(row) = s
        .connections
        .views
        .get(target)
        .and_then(|v| v.live.as_ref())
        .and_then(|l| l.as_ref().ok())
        .and_then(|rows| rows.iter().find(|r| r.row.query_id == query_id))
        .map(|r| r.row.clone())
    else {
        return;
    };
    let name = target_name(s, target);
    let mut body = vec![
        format!("User: {}", row.user),
        format!("Elapsed: {:.1} s", row.elapsed),
    ];
    if let Some(r) = row.replica.as_deref().filter(|r| !r.is_empty()) {
        body.push(format!("Replica: {r}"));
    }
    // The query and the kill it sends, as plain mono SQL (FU-12 7): no `$` (it isn't a shell
    // command) and the query id whole.
    let kill = super::sql::kill_statement(is_cloud(target), query_id, false).0;
    let code = format!(
        "{}\n\n-- Sends:\n{kill}",
        preview(row.query.trim(), PREVIEW_CHARS)
    );
    if is_cloud(target) {
        body.push("Runs KILL QUERY ON CLUSTER default, so every replica stops it.".into());
    }
    let t = target.clone();
    let qid = query_id.to_owned();
    confirm::request(
        s,
        ConfirmRequest {
            title: format!("Kill this query on {name}?"),
            body,
            code: Some(code),
            confirm_label: "Kill query".into(),
            ..ConfirmRequest::new(level(s, target), name, move |s, ok| {
                if ok {
                    start(s, &t, &qid);
                }
            })
        },
    );
}

/// Sends the kill (after the confirm).
pub fn start(s: &mut AppState, target: &TargetId, query_id: &str) {
    let Some(j) = job(s, target) else {
        return;
    };
    if let Some(v) = s.connections.views.get_mut(target) {
        v.kill_error = None;
    }
    let cloud = is_cloud(target);
    let id = target.clone();
    let qid = query_id.to_owned();
    j.handle.spawn(async move {
        let result = match (j.resolver)(&j.target) {
            Err(e) => Err(ErrorView::plain(format!("{}: {e}", j.target.display_name))),
            Ok(r) => {
                let caps = r.transport.capabilities();
                collect(r.transport.as_ref(), sql::kill_request(cloud, &qid, &caps))
                    .await
                    .map(|_| ())
                    .map_err(|e| ErrorView::from_query(&e))
            }
        };
        let _ = j.tx.send(Msg::Killed {
            target: id,
            query_id: qid,
            result,
        });
        (j.wake)();
    });
}

/// The kill's answer: "cancelling" and a Live read at once, or the server's error.
pub fn landed(
    s: &mut AppState,
    target: &TargetId,
    query_id: String,
    result: Result<(), ErrorView>,
) {
    let now = s.connections.now;
    let v = s.connections.views.entry(target.clone()).or_default();
    match result {
        Ok(()) => {
            v.cancelling.insert(
                query_id,
                super::Cancel {
                    since: now,
                    stuck: false,
                },
            );
            if !v.live_busy {
                fetch_live(s, target);
            }
        }
        Err(e) => v.kill_error = Some(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_cut_at_300_characters() {
        let q = "é".repeat(301);
        let p = preview(&q, PREVIEW_CHARS);
        assert_eq!(p.chars().count(), 301);
        assert!(p.ends_with('…'));
        assert_eq!(preview("SELECT 1", PREVIEW_CHARS), "SELECT 1");
    }
}
