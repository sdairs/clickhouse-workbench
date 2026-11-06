//! Client-side sort of loaded rows (WB-026 "Sort"): a stable permutation by one column in the
//! column's own order (`ResultSet::cmp_rows`: Enum by value, UInt128 numerically, IPs and UUIDs
//! by their numeric key), NULLs last in both directions. Large results sort on a `rune::Latest`
//! worker over a cheap `ResultSet` clone; a third click on the same header clears the sort.

use std::cmp::Ordering;
use std::sync::Arc;

use rune::{Latest, Tx};
use rune_kit::SortDir;
use wb_query::result::{CellRef, ResultSet};

use super::ResultEntry;

/// Results with at most this many rows sort in the click's handler.
pub const SYNC_ROWS: usize = 20_000;

/// A sort in flight; its answer carries the generation it was asked in, so an older answer
/// never lands.
pub struct SortJob {
    pub latest: Latest<(u64, Arc<[u32]>)>,
}

/// Display order → source row, sorted by `col` in `dir`, stable, NULLs last either way.
pub fn permutation(rs: &ResultSet, col: usize, dir: SortDir) -> Vec<u32> {
    let n = rs.len();
    let nulls: Vec<bool> = (0..n)
        .map(|i| matches!(rs.cell(i, col), CellRef::Null))
        .collect();
    let mut perm: Vec<u32> = (0..n as u32).collect();
    perm.sort_by(|&a, &b| {
        let (a, b) = (a as usize, b as usize);
        match (nulls[a], nulls[b]) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            _ => dir.apply(rs.cmp_rows(col, a, b)),
        }
    });
    perm
}

/// The column index a grid column id names (`c<j>`).
pub fn column_of(id: &str) -> Option<usize> {
    id.strip_prefix('c')?.parse().ok()
}

/// A header click on `column` of `e`: the sort the header now shows, or none on the third
/// click. Small results sort at once; large ones start a worker.
pub fn on_sort(e: &mut ResultEntry, column: &str, dir: SortDir, waker: Option<rune::Waker>) {
    let Some(col) = column_of(column) else {
        e.table.clear_sort();
        return;
    };
    // The table already flipped its header; asc → desc → cleared.
    let clear = dir == SortDir::Ascending
        && e.last_sort.as_ref() == Some(&(column.to_owned(), SortDir::Descending));
    e.sort_generation += 1;
    e.sort_job = None;
    if clear {
        e.table.clear_sort();
        e.last_sort = None;
        e.perm = None;
        return;
    }
    e.last_sort = Some((column.to_owned(), dir));
    let rows = e.rows.clone();
    if rows.len() <= SYNC_ROWS {
        e.perm = Some(permutation(&rows, col, dir).into());
        return;
    }
    let latest = Latest::default();
    if let Some(w) = waker {
        latest.set_waker(w);
    }
    let generation = e.sort_generation;
    latest.request(rows, move |rows| {
        (generation, permutation(&rows, col, dir).into())
    });
    e.sort_job = Some(SortJob { latest });
}

/// Lands a finished sort; true when it did.
pub fn land(e: &mut ResultEntry) -> bool {
    let Some(job) = &e.sort_job else {
        return false;
    };
    let Some((generation, perm)) = job.latest.take() else {
        return false;
    };
    if generation == e.sort_generation {
        e.perm = Some(perm);
        e.sort_job = None;
        return true;
    }
    false
}

/// A sort started from a handler with a `Tx` (wakes the frame loop while it runs headless).
pub fn wake_while_pending(e: &ResultEntry, tx: &mut Tx) {
    if e.sort_job.as_ref().is_some_and(|j| j.latest.is_pending()) {
        tx.wake_after(std::time::Duration::from_millis(16));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;
    use wb_query::decode::{RowDecoder, WireFormat};
    use wb_query::transport::QueryEvent;

    fn rs(body: &str) -> ResultSet {
        let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 1000);
        let mut evs = d.feed(body.as_bytes());
        evs.extend(d.finish());
        let mut out = ResultSet::default();
        for e in evs {
            match e {
                QueryEvent::Schema(s) => out = ResultSet::new(s),
                QueryEvent::Rows(c) => out.push(c),
                _ => {}
            }
        }
        out
    }

    #[test]
    fn stable_with_nulls_last_both_ways() {
        let r = rs("[\"n\",\"tag\"]\n[\"Nullable(Int32)\",\"String\"]\n\
                    [2,\"a\"]\n[null,\"b\"]\n[1,\"c\"]\n[2,\"d\"]\n[null,\"e\"]\n[1,\"f\"]\n");
        assert_eq!(
            permutation(&r, 0, SortDir::Ascending),
            [2, 5, 0, 3, 1, 4],
            "equal keys keep their order; NULLs last"
        );
        assert_eq!(
            permutation(&r, 0, SortDir::Descending),
            [0, 3, 2, 5, 1, 4],
            "descending still puts NULLs last"
        );
    }

    #[test]
    fn enum_by_value_and_uint128_numerically() {
        let r = rs("[\"e\"]\n[\"Enum8('z' = 1, 'a' = 2, 'm' = 3)\"]\n\
                    [\"m\"]\n[\"z\"]\n[\"a\"]\n");
        assert_eq!(permutation(&r, 0, SortDir::Ascending), [1, 2, 0]);
        let r = rs("[\"u\"]\n[\"UInt128\"]\n\
                    [\"9\"]\n[\"340282366920938463463374607431768211455\"]\n[\"10\"]\n[\"100\"]\n");
        assert_eq!(
            permutation(&r, 0, SortDir::Ascending),
            [0, 2, 3, 1],
            "numeric, not lexical (\"10\" < \"9\")"
        );
    }

    #[test]
    fn column_ids() {
        assert_eq!(column_of("c12"), Some(12));
        assert_eq!(column_of("#"), None);
    }
}
