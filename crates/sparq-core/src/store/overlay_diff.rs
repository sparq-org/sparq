//! Compare two views of an immutable base without keeping the base or a log alive.

use super::{FxHashMap, FxHashSet, Id, PredStat, TripleStore};
use std::sync::{Arc, Weak};

/// The net changes captured by [`TripleStore::overlay_snapshot`].
pub struct OverlaySnapshot {
    // Each base owns a fresh stats allocation, shared only by its forks. Weak
    // identity survives address reuse without pinning any index or mmap lock.
    base: Weak<FxHashMap<Id, PredStat>>,
    changed: FxHashSet<[Id; 3]>,
}

impl TripleStore {
    /// Copy the canonical triples whose presence differs from the immutable base.
    /// Time and space are proportional to the pending overlay. Indexes and
    /// projected rows are neither copied nor retained.
    pub fn overlay_snapshot(&self) -> OverlaySnapshot {
        let mut changed = FxHashSet::default();
        if let Some(overlay) = &self.overlay {
            changed.reserve(self.overlay_len());
            changed.extend(overlay.added.iter().chain(&overlay.deleted).copied());
        }
        OverlaySnapshot {
            base: Arc::downgrade(&self.pred_stats),
            changed,
        }
    }
}

impl OverlaySnapshot {
    /// Canonical SPO triples whose presence changed between snapshots, in
    /// unspecified order. Returns `None` for unrelated bases (including a
    /// rebuild or reopen). Check [`TripleStore::contains`] on the current
    /// store to distinguish additions from removals.
    ///
    /// Comparison uses dictionary IDs only. Forks that extend their dictionaries
    /// independently can assign the same ID to different terms. Identical ID
    /// triples then produce no change, even when the RDF triples differ. For
    /// term-level comparison, first establish compatible ID mappings or compare
    /// both full views with each view's own dictionary.
    pub fn changed_triples<'a>(
        &'a self,
        other: &'a Self,
    ) -> Option<impl Iterator<Item = [Id; 3]> + 'a> {
        // Both overlays flip membership relative to exactly the same base.
        self.base
            .ptr_eq(&other.base)
            .then(|| self.changed.symmetric_difference(&other.changed).copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_forks_reversions_and_unrelated_bases() {
        let (a, b, c) = ([1, 2, 3], [3, 4, 5], [6, 7, 8]);
        let mut store = TripleStore::from_triples(vec![a]);
        let base = store.overlay_snapshot();
        store.apply_delta(&[b], &[a]);
        let first = store.overlay_snapshot();
        let mut fork = store.fork();
        fork.apply_delta(&[a, c], &[b]);
        let second = fork.overlay_snapshot();
        assert_eq!(
            second
                .changed_triples(&first)
                .unwrap()
                .collect::<FxHashSet<_>>(),
            [a, b, c].into_iter().collect()
        );
        store.apply_delta(&[a], &[b]);
        assert!(base
            .changed_triples(&store.overlay_snapshot())
            .unwrap()
            .next()
            .is_none());
        let rebuilt = TripleStore::from_triples(vec![a]);
        assert!(base.changed_triples(&rebuilt.overlay_snapshot()).is_none());
    }
}
