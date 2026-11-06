//! Off-thread reads for the Connections tab: Live and Last N hours through the query feature's
//! resolver, on the Services runtime (or `State::exec`), landing as [`Msg`]s.

use std::sync::mpsc::Sender;

use wb_core::{Target, TargetId};
use wb_query::result::CellRef;
use wb_query::transport::collect;

use super::rows::{self, HistoryRow, LiveRow};
use super::{ErrorView, History, Msg, handle, is_cloud, sql};
use crate::state::AppState;

/// One cell as text or a number (the probe's `count()`).
fn cell_u64(c: CellRef<'_>) -> u64 {
    match c {
        CellRef::UInt(u) => u,
        CellRef::Int(i) => u64::try_from(i).unwrap_or(0),
        CellRef::Text(t) | CellRef::Big(t) => t.parse().unwrap_or(0),
        _ => 0,
    }
}

fn decode<T: serde::de::DeserializeOwned>(
    rs: &wb_query::result::ResultSet,
) -> Result<Vec<T>, ErrorView> {
    crate::features::lineage::source::decode(rs).map_err(|e| ErrorView::plain(e.message()))
}

/// What a worker needs to query `t`: the runtime, the resolver, the target as the inventory has
/// it, the channel and the waker.
pub(super) struct Job {
    pub handle: tokio::runtime::Handle,
    pub resolver: crate::features::query::state::Resolver,
    pub target: Target,
    pub tx: Sender<Msg>,
    pub wake: rune::Waker,
}

pub(super) fn job(s: &AppState, t: &TargetId) -> Option<Job> {
    Some(Job {
        handle: handle(s)?,
        resolver: s.query.resolver.clone(),
        target: s.inventory.store.get(t)?.clone(),
        tx: s.connections.tx.clone(),
        wake: crate::services::wake(&s.services),
    })
}

/// Reads Live for `t` now.
pub fn fetch_live(s: &mut AppState, t: &TargetId) {
    let Some(j) = job(s, t) else {
        return;
    };
    let now = s.connections.now;
    let v = s.connections.views.entry(t.clone()).or_default();
    v.live_busy = true;
    v.live_issued = Some(now);
    let cloud = is_cloud(t);
    let id = t.clone();
    j.handle.spawn(async move {
        let (route, result) = match (j.resolver)(&j.target) {
            Err(e) => (
                None,
                Err(ErrorView::plain(format!("{}: {e}", j.target.display_name))),
            ),
            Ok(r) => {
                let caps = r.transport.capabilities();
                let q = sql::read_request(sql::live_sql(cloud), &caps, sql::LIVE_LIMIT);
                let result = collect(r.transport.as_ref(), q)
                    .await
                    .map_err(|e| ErrorView::from_query(&e))
                    .and_then(|rs| decode::<LiveRow>(&rs));
                (Some((r.route, caps)), result)
            }
        };
        let _ = j.tx.send(Msg::Live {
            target: id,
            issued: now,
            route,
            result,
        });
        (j.wake)();
    });
}

/// Reads Last N hours for `t` over the current window: the probe, then the aggregation.
pub fn fetch_history(s: &mut AppState, t: &TargetId) {
    let Some(j) = job(s, t) else {
        return;
    };
    let window = s.connections.window;
    let v = s.connections.views.entry(t.clone()).or_default();
    v.history_busy = true;
    v.history_window = Some(window);
    let cloud = is_cloud(t);
    let id = t.clone();
    j.handle.spawn(async move {
        let (route, result) = match (j.resolver)(&j.target) {
            Err(e) => (
                None,
                Err(ErrorView::plain(format!("{}: {e}", j.target.display_name))),
            ),
            Ok(r) => {
                let caps = r.transport.capabilities();
                let t = r.transport.as_ref();
                let probe = collect(t, sql::read_request(sql::PROBE_SQL, &caps, 10)).await;
                let result = match probe {
                    Err(e) => Err(ErrorView::from_query(&e)),
                    Ok(rs) if rs.is_empty() || cell_u64(rs.cell(0, 0)) == 0 => {
                        Ok(History::NoQueryLog)
                    }
                    Ok(_) => {
                        let q = sql::read_request(
                            sql::history_sql(cloud, window.hours()),
                            &caps,
                            sql::HISTORY_LIMIT,
                        );
                        match collect(t, q).await {
                            Err(e) => Err(ErrorView::from_query(&e)),
                            Ok(rs) => decode::<HistoryRow>(&rs).map(|rows| History::Groups {
                                groups: rows::group(&rows),
                                capped: rs.is_capped(),
                            }),
                        }
                    }
                };
                (Some((r.route, caps)), result)
            }
        };
        let _ = j.tx.send(Msg::History {
            target: id,
            window,
            route,
            result,
        });
        (j.wake)();
    });
}
