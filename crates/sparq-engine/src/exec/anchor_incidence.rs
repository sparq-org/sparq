//! Exact predicate incidence for the opt-in DISTINCT semijoin.
//!
//! Clean graphs use the per-pushdown join-ordered scan. With pending updates,
//! retain only complete results of the exact block scan. A previous result can
//! rule out misses after a small change, but every candidate still needs a hit.

use super::{budget, AnchorSet, Graph, Id, IdPattern};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::store::OverlaySnapshot;
use std::cell::{Cell, RefCell};

type Predicates = FxHashSet<Id>;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) struct Key {
    pub(super) anchor: IdPattern,
    pub(super) anchor_pos: usize,
    pub(super) probe_pos: usize,
    pub(super) bound: Option<Id>,
}

pub(super) type IncidenceCache = FxHashMap<Key, Option<Predicates>>;

// Keep the overlay shortcut out of the clean index's per-member loop.
// Most type anchors have one row per member. Seek only on a repeated id.
pub(super) fn overlay_anchor_ids(mut rows: &[[Id; 3]], k: usize) -> Option<Vec<Id>> {
    let mut ids = Vec::new();
    while let Some((first, tail)) = rows.split_first() {
        if budget::exhausted(ids.len()) {
            return None;
        }
        let id = first[k];
        ids.push(id);
        rows = tail;
        if rows.first().is_some_and(|r| r[k] == id) {
            #[cfg(test)]
            ANCHOR_SEEKS.set(ANCHOR_SEEKS.get() + 1);
            rows = &rows[rows.partition_point(|r| r[k] <= id)..];
        }
    }
    Some(ids)
}

struct Entry {
    key: Key,
    snapshot: OverlaySnapshot,
    delta: usize,
    predicates: Predicates,
}

const MAX_KEYS: usize = 8;

// A fixed number of row reads bounds both the decision and the retained
// state. Each distinct predicate sampled inside the anchor window costs
// the exact scan at least one intersection, even with highly skewed runs.
// Missing a run can only cause a decline.
const SAMPLES: usize = 32;
// Copy, compare, check store membership, and possibly search a new block.
const WORK_PER_CHANGE: usize = 4;

pub(super) struct OverlayRead {
    key: Key,
    snapshot: Option<OverlaySnapshot>,
    delta: usize,
    runs: usize,
    pub(super) candidates: Option<Predicates>,
}

impl Key {
    // Called only for a complete probe (no earlier UNION results to skip).
    pub(super) fn prepare(
        self,
        graph: &Graph,
        anchor: &AnchorSet,
        blocks: &[[Id; 3]],
    ) -> Option<OverlayRead> {
        let delta = graph.store().overlay_len();
        if budget::snapshot().working_set_limited()
            || delta >= SAMPLES / WORK_PER_CHANGE
            || blocks.is_empty()
        {
            return None;
        }
        let kp = usize::from(self.bound.is_some());
        let window = anchor.sorted[0]..=anchor.sorted[anchor.sorted.len() - 1];
        let mut previous = None;
        let mut runs = 0;
        for chunk in blocks.chunks(blocks.len().div_ceil(SAMPLES)) {
            let p = chunk[0][kp];
            if previous != Some(p) && window.contains(&chunk[0][kp + 1]) {
                previous = Some(p);
                runs += 1;
            }
        }
        // Bound both overlays and one search per old hit before taking
        // a snapshot. A few long runs can contain many rows but hit early.
        if runs <= WORK_PER_CHANGE * delta {
            return None;
        }
        let old = RECENT.with_borrow_mut(|entries| {
            let i = entries.iter().position(|e| e.key == self)?;
            Some(entries.swap_remove(i))
        });
        let mut snapshot = None;
        let candidates = if let Some(entry) = old {
            if runs <= WORK_PER_CHANGE * (delta + entry.delta) + entry.predicates.len() {
                return None;
            }
            let current = snapshot.insert(capture(graph));
            self.candidates(graph, anchor, current, entry)
        } else {
            None
        };
        Some(OverlayRead {
            key: self,
            snapshot,
            delta,
            runs,
            candidates,
        })
    }

    fn candidates(
        self,
        graph: &Graph,
        anchor: &AnchorSet,
        current: &OverlaySnapshot,
        entry: Entry,
    ) -> Option<Predicates> {
        let changes = current.changed_triples(&entry.snapshot)?;
        let mut predicates = entry.predicates;
        for t in changes {
            if self
                .anchor
                .iter()
                .zip(t)
                .all(|(v, id)| v.is_none_or(|v| v == id))
            {
                // Existing edges of a new member can introduce arbitrary
                // predicates. Do not perform per-member scans to find them.
                return None;
            }
            if self.bound.is_some_and(|v| v != t[2 - self.probe_pos])
                || !anchor.hash.contains(&t[self.probe_pos])
                || predicates.contains(&t[1])
            {
                continue;
            }
            #[cfg(test)]
            LOOKUPS.set(LOOKUPS.get() + 1);
            if graph.store().contains(t) {
                predicates.insert(t[1]);
                #[cfg(test)]
                tests::after_insert(&predicates, t[1]);
            }
        }
        // Deleted witnesses remain candidates until the output scan.
        // That single search verifies survivors and drops last deletions.
        Some(predicates)
    }
}

fn capture(graph: &Graph) -> OverlaySnapshot {
    #[cfg(test)]
    SNAPSHOTS.set(SNAPSHOTS.get() + 1);
    graph.store().overlay_snapshot()
}

impl OverlayRead {
    // The output contains exactly the predicates with a live witness. Never
    // publish the candidate set, which can still include deleted predicates.
    pub(super) fn finish(self, graph: &Graph, out: &[Id]) {
        // A cold scan can reject a hit-heavy result before copying any delta.
        if self.runs <= WORK_PER_CHANGE * self.delta + out.len() {
            return;
        }
        #[cfg(test)]
        tests::REPAIRED.set(self.candidates.is_some());
        RECENT.with_borrow_mut(|entries| {
            if entries.len() == MAX_KEYS {
                entries.remove(0);
            }
            entries.push(Entry {
                key: self.key,
                snapshot: self.snapshot.unwrap_or_else(|| capture(graph)),
                delta: self.delta,
                predicates: out.iter().copied().collect(),
            });
        });
    }
}

thread_local! {
    #[cfg(test)]
    pub(super) static ANCHOR_SEEKS: Cell<usize> = const { Cell::new(0) };
    #[cfg(test)]
    pub(super) static PROBE_SCANS: Cell<usize> = const { Cell::new(0) };
    #[cfg(test)]
    pub(super) static BLOCK_SEARCHES: Cell<usize> = const { Cell::new(0) };
    #[cfg(test)]
    pub(super) static INTERSECTIONS: Cell<usize> = const { Cell::new(0) };
    #[cfg(test)]
    pub(super) static LOOKUPS: Cell<usize> = const { Cell::new(0) };
    #[cfg(test)]
    pub(super) static SNAPSHOTS: Cell<usize> = const { Cell::new(0) };
    static RECENT: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    static ENABLED: Cell<bool> = const { Cell::new(true) };
    static BUILT: Cell<bool> = const { Cell::new(false) };
    static PRUNED: Cell<usize> = const { Cell::new(0) };
}

/// Whether the incidence prune is active on this thread (default on with the feature).
#[inline]
pub(crate) fn enabled() -> bool {
    ENABLED.with(|e| e.get())
}

/// Enables/disables the prune on this thread, returning the previous value. The
/// differential test flips it to compare pruned vs exact within one binary.
pub(crate) fn set_enabled(v: bool) -> bool {
    ENABLED.with(|e| e.replace(v))
}

/// Clears the per-query incidence statistics.
pub(crate) fn reset_stats() {
    BUILT.with(|b| b.set(false));
    PRUNED.with(|c| c.set(0));
}

/// Records that an incidence set was BUILT (a set was available for at least one branch).
pub(crate) fn note_built() {
    BUILT.with(|b| b.set(true));
}

/// Records `n` candidate predicates pruned by the incidence set (block scan skipped).
pub(crate) fn note_pruned(n: usize) {
    PRUNED.with(|c| c.set(c.get().saturating_add(n)));
}

/// `(incidence_built, predicates_pruned)` since the last [`reset_stats`]. The acceptance
/// test asserts the set was built AND pruned the value-typed no-hit predicates.
pub(crate) fn stats() -> (bool, usize) {
    (BUILT.with(|b| b.get()), PRUNED.with(|c| c.get()))
}

#[cfg(test)]
mod tests;
