//! `FactsCache` (FU-21, D-18 "Per-service fan-out is lazy and cached"): per-service facts that
//! cost a Cloud call or a query each (ClickPipes, a lineage graph, `system.clusters` rows), kept
//! for [`TTL`] and shared by every feature that reads them (the Map, Lineage).
//!
//! One entry per `(TargetId, FactKind)`. Values are whatever the owning feature stores (the
//! cache is typed at the call: `put::<Vec<ClickPipeRow>>`, `fresh::<Vec<ClickPipeRow>>`), so
//! wb-core needn't know the lineage crate's row types. Times are `AppTime` (virtual when
//! headless).

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::model::AppTime;
use crate::target_id::TargetId;

/// How long a fact stays fresh: 10 minutes.
pub const TTL: f64 = 600.0;

/// What a cached fact is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FactKind {
    /// `cloud clickpipe list <service>`.
    ClickPipes,
    /// The lineage graph read from `system.*`.
    Lineage,
    /// `system.clusters` rows for the clusters a graph routes through.
    Clusters,
}

#[derive(Clone)]
struct Slot {
    value: Arc<dyn Any + Send + Sync>,
    at: AppTime,
}

/// The cache.
#[derive(Clone, Default)]
pub struct FactsCache {
    slots: BTreeMap<(TargetId, FactKind), Slot>,
    generation: u64,
}

impl std::fmt::Debug for FactsCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FactsCache")
            .field("entries", &self.slots.len())
            .field("generation", &self.generation)
            .finish()
    }
}

impl FactsCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores `value` for `(t, kind)`, fetched at `at`.
    pub fn put<T: Any + Send + Sync>(
        &mut self,
        t: &TargetId,
        kind: FactKind,
        value: T,
        at: AppTime,
    ) {
        self.slots.insert(
            (t.clone(), kind),
            Slot {
                value: Arc::new(value),
                at,
            },
        );
        self.generation += 1;
    }

    /// The stored value and when it was fetched, however old.
    pub fn get<T: Any + Send + Sync>(
        &self,
        t: &TargetId,
        kind: FactKind,
    ) -> Option<(Arc<T>, AppTime)> {
        let s = self.slots.get(&(t.clone(), kind))?;
        let v = s.value.clone().downcast::<T>().ok()?;
        Some((v, s.at))
    }

    /// The stored value when younger than [`TTL`] at `now`.
    pub fn fresh<T: Any + Send + Sync>(
        &self,
        t: &TargetId,
        kind: FactKind,
        now: AppTime,
    ) -> Option<Arc<T>> {
        self.get::<T>(t, kind)
            .filter(|(_, at)| now - at < TTL)
            .map(|(v, _)| v)
    }

    /// Whether `(t, kind)` holds anything younger than [`TTL`] at `now`.
    pub fn is_fresh(&self, t: &TargetId, kind: FactKind, now: AppTime) -> bool {
        self.fetched_at(t, kind).is_some_and(|at| now - at < TTL)
    }

    /// When `(t, kind)` was fetched.
    pub fn fetched_at(&self, t: &TargetId, kind: FactKind) -> Option<AppTime> {
        self.slots.get(&(t.clone(), kind)).map(|s| s.at)
    }

    /// When the first of `targets`' `kind` facts stops being fresh (for `Tx::wake_after`).
    pub fn next_expiry<'a>(
        &self,
        targets: impl IntoIterator<Item = &'a TargetId>,
        kind: FactKind,
    ) -> Option<AppTime> {
        targets
            .into_iter()
            .filter_map(|t| self.fetched_at(t, kind))
            .map(|at| at + TTL)
            .reduce(f64::min)
    }

    /// Forgets every fact about `t` (a forced Refresh).
    pub fn invalidate(&mut self, t: &TargetId) {
        let before = self.slots.len();
        self.slots.retain(|(id, _), _| id != t);
        if self.slots.len() != before {
            self.generation += 1;
        }
    }

    /// Increments whenever an entry is stored or dropped.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn svc(id: &str) -> TargetId {
        TargetId::CloudService {
            org: "o".into(),
            id: id.into(),
        }
    }

    #[test]
    fn values_are_typed_per_kind_and_expire_after_the_ttl() {
        let mut c = FactsCache::new();
        let a = svc("a");
        c.put(&a, FactKind::ClickPipes, vec![1u32, 2], 10.0);
        assert_eq!(
            c.fresh::<Vec<u32>>(&a, FactKind::ClickPipes, 10.0 + TTL - 1.0)
                .as_deref(),
            Some(&vec![1, 2])
        );
        assert!(
            c.fresh::<Vec<u32>>(&a, FactKind::ClickPipes, 10.0 + TTL)
                .is_none()
        );
        assert!(
            c.get::<Vec<u32>>(&a, FactKind::ClickPipes).is_some(),
            "kept when old"
        );
        assert!(
            c.get::<String>(&a, FactKind::ClickPipes).is_none(),
            "wrong type"
        );
        assert!(
            c.get::<Vec<u32>>(&a, FactKind::Lineage).is_none(),
            "other kind"
        );
        assert!(!c.is_fresh(&svc("b"), FactKind::ClickPipes, 0.0));
    }

    #[test]
    fn invalidate_drops_one_target_and_expiry_is_the_earliest() {
        let mut c = FactsCache::new();
        let (a, b) = (svc("a"), svc("b"));
        c.put(&a, FactKind::ClickPipes, 1u8, 5.0);
        c.put(&b, FactKind::ClickPipes, 2u8, 1.0);
        c.put(&a, FactKind::Lineage, 3u8, 5.0);
        assert_eq!(
            c.next_expiry([&a, &b], FactKind::ClickPipes),
            Some(1.0 + TTL)
        );
        let g = c.generation();
        c.invalidate(&a);
        assert!(c.generation() > g);
        assert_eq!(c.len(), 1);
        assert!(c.get::<u8>(&b, FactKind::ClickPipes).is_some());
    }
}
