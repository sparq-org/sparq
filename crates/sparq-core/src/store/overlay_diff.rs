//! Compare two views of an immutable base without keeping the base or a log alive.

use super::{FxHashMap, FxHashSet, Id, PredStat, TripleStore};
use std::sync::{Arc, Weak};

/// The net changes captured by [`TripleStore::overlay_snapshot`].
pub struct OverlaySnapshot {
    // Each base owns a fresh stats allocation, shared only by its forks. Weak
    // identity survives address reuse without pinning any index or mmap lock.
    base: Weak<FxHashMap<Id, PredStat>>,
    changed: Option<Arc<FxHashSet<[Id; 3]>>>,
}

impl TripleStore {
    /// Capture the canonical triples whose presence differs from the immutable base.
    /// The first snapshot after an update copies the pending changes. Subsequent
    /// snapshots share that set until the next update. No indexes or projected
    /// rows are retained.
    pub fn overlay_snapshot(&self) -> OverlaySnapshot {
        let changed = self.overlay.as_ref().map(|overlay| {
            Arc::clone(overlay.snapshot.get_or_init(|| {
                #[cfg(test)]
                tests::BUILDS.set(tests::BUILDS.get() + 1);
                let mut changed = FxHashSet::default();
                changed.reserve(self.overlay_len());
                changed.extend(overlay.added.iter().chain(&overlay.deleted).copied());
                Arc::new(changed)
            }))
        });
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
        if !self.base.ptr_eq(&other.base) {
            return None;
        }
        // Both overlays flip membership relative to exactly the same base.
        // A shared set (including the clean base) needs no membership probes.
        static EMPTY: FxHashSet<[Id; 3]> = FxHashSet::with_hasher(rustc_hash::FxBuildHasher);
        let left = self.changed.as_deref().unwrap_or(&EMPTY);
        let right = other.changed.as_deref().unwrap_or(&EMPTY);
        let diff = (!std::ptr::eq(left, right)).then(|| {
            #[cfg(test)]
            tests::DIFFS.set(tests::DIFFS.get() + 1);
            left.symmetric_difference(right)
        });
        Some(diff.into_iter().flatten().copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        pub(super) static BUILDS: Cell<usize> = const { Cell::new(0) };
        pub(super) static DIFFS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn unchanged_reads_share_changes_until_a_fork_mutates() {
        let witness = [1, 2, 3];
        let mut store = TripleStore::from_triples(vec![witness]);
        let tags: Vec<_> = (1..=512).map(|id| [id, 4, 5]).collect();
        store.apply_delta(&tags, &[]);
        let cold = store.heap_bytes();
        BUILDS.set(0);
        DIFFS.set(0);
        let before = store.overlay_snapshot();
        let changes = |view: &TripleStore| {
            view.overlay_snapshot()
                .changed_triples(&before)
                .unwrap()
                .collect::<FxHashSet<_>>()
        };
        let mut fork = store.fork();
        for view in [&store, &fork, &store] {
            assert!(changes(view).is_empty());
        }
        assert_eq!((BUILDS.get(), DIFFS.get()), (1, 0));
        assert!(store.heap_bytes() > cold);

        // Replace a pending tag with a tombstone. Equal overlay lengths must
        // not hide the loss of the only witness in this fork.
        fork.apply_delta(&[], &[tags[0], witness]);
        assert_eq!(store.overlay_len(), fork.overlay_len());
        assert_eq!(changes(&fork), [tags[0], witness].into_iter().collect());
        let probe = [None, Some(2), Some(3)];
        assert!(fork.scan(&probe).rows.is_empty());
        assert_eq!(store.scan(&probe).rows.len(), 1);
        assert!(changes(&store).is_empty());
        assert_eq!((BUILDS.get(), DIFFS.get()), (2, 1));

        fork.apply_delta(&[witness], &[]);
        assert_eq!(changes(&fork), [tags[0]].into_iter().collect());
        assert_eq!(fork.scan(&probe).rows.len(), 1);
    }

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
