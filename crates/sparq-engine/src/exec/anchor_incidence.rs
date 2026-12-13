//! Exact predicate incidence for the opt-in DISTINCT semijoin.
//!
//! UNION branches share one overlay snapshot and one set per key. Keep a small
//! working set on the evaluating thread across queries. A cold thread, eviction
//! or a different immutable base starts from the live indexes. No graph, mapping
//! or dictionary is retained.

use super::{
    anchor_probe_incidence, block_intersects_anchor, budget, AnchorSet, Graph, Id, IdPattern,
};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::store::OverlaySnapshot;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Predicates = FxHashSet<Id>;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) struct Key {
    pub(super) anchor: IdPattern,
    pub(super) anchor_pos: usize,
    pub(super) probe_pos: usize,
    pub(super) bound: Option<Id>,
}

struct Entry {
    key: Key,
    snapshot: Rc<OverlaySnapshot>,
    predicates: Rc<Predicates>,
}

// Bound retention even for queries with many constants or large write bursts.
// Larger inputs still get exact, per-pushdown incidence.
const MAX_KEYS: usize = 8;
const MAX_RETAINED_ROWS: usize = 16_384;

#[derive(Default)]
pub(super) struct IncidenceCache {
    snapshot: Option<Rc<OverlaySnapshot>>,
    sets: FxHashMap<Key, Option<Rc<Predicates>>>,
}

impl IncidenceCache {
    pub(super) fn get(
        &mut self,
        graph: &Graph,
        key: Key,
        anchor: &AnchorSet,
        blocks: &[[Id; 3]],
    ) -> Option<&Predicates> {
        self.sets
            .entry(key)
            .or_insert_with(|| key.load(graph, anchor, blocks, &mut self.snapshot))
            .as_deref()
    }
}

impl Key {
    fn load(
        self,
        graph: &Graph,
        anchor: &AnchorSet,
        blocks: &[[Id; 3]],
        snapshot: &mut Option<Rc<OverlaySnapshot>>,
    ) -> Option<Rc<Predicates>> {
        // A sticky working-set check must never see the old set or the union
        // of old and new witnesses halfway through a repair. Under a cap,
        // build monotonically from live rows. Also skip snapshot creation
        // when copying and comparing the delta would touch more rows
        // than the two live inputs together.
        let delta = graph.store().overlay_len();
        if budget::snapshot().working_set_limited()
            || delta > MAX_RETAINED_ROWS
            || delta > blocks.len().saturating_add(anchor.sorted.len()) / 2
        {
            return self.rebuild_from_blocks(anchor, blocks).map(Rc::new);
        }
        let rebuild = || {
            // With pending updates, scan_sorted would merge a second permutation
            // before clipping to the anchor window. Reuse the live probe rows
            // and retain the result just like a clean-base rebuild.
            if delta != 0 {
                return self.rebuild_from_blocks(anchor, blocks).map(Rc::new);
            }
            let mut probe = [None; 3];
            probe[2 - self.probe_pos] = self.bound;
            anchor_probe_incidence(graph, anchor, self.probe_pos, &probe).map(Rc::new)
        };
        let current = snapshot.get_or_insert_with(|| Rc::new(graph.store().overlay_snapshot()));
        // Take the old entry out before repair. A cancelled repair can never
        // publish a partial set or associate it with a new snapshot.
        let old = RECENT.with_borrow_mut(|entries| {
            let i = entries.iter().position(|e| e.key == self)?;
            Some(entries.remove(i))
        });
        let predicates = match old {
            Some(mut entry) => {
                if let Some(changes) = current.changed_triples(&entry.snapshot) {
                    self.repair(
                        graph,
                        anchor,
                        blocks,
                        changes,
                        Rc::make_mut(&mut entry.predicates),
                    )?;
                    entry.predicates
                } else {
                    rebuild()?
                }
            }
            None => rebuild()?,
        };
        if budget::exhausted(predicates.len()) {
            return None;
        }
        if predicates.capacity() <= MAX_RETAINED_ROWS {
            RECENT.with_borrow_mut(|entries| {
                if entries.len() == MAX_KEYS {
                    entries.remove(0);
                }
                entries.push(Entry {
                    key: self,
                    snapshot: Rc::clone(current),
                    predicates: Rc::clone(&predicates),
                });
            });
        }
        Some(predicates)
    }

    // The caller already merged and restricted the probe to its bound prefix.
    // Each predicate block is sorted by the join column immediately after it.
    fn rebuild_from_blocks(self, anchor: &AnchorSet, mut blocks: &[[Id; 3]]) -> Option<Predicates> {
        let kp = usize::from(self.bound.is_some());
        let mut predicates = Predicates::default();
        while let Some(row) = blocks.first() {
            if budget::exhausted(predicates.len()) {
                return None;
            }
            let p = row[kp];
            let (block, rest) = blocks.split_at(blocks.partition_point(|r| r[kp] <= p));
            if block_intersects_anchor(block, kp + 1, anchor).0 {
                predicates.insert(p);
            }
            blocks = rest;
        }
        (!budget::exhausted(predicates.len())).then_some(predicates)
    }

    fn repair(
        self,
        graph: &Graph,
        anchor: &AnchorSet,
        blocks: &[[Id; 3]],
        changes: impl Iterator<Item = [Id; 3]>,
        predicates: &mut Predicates,
    ) -> Option<()> {
        let mut members = FxHashSet::default();
        let mut removed = Vec::new();
        let other = 2 - self.probe_pos;
        for (n, t) in changes.enumerate() {
            if n & 4095 == 0 && budget::exhausted(predicates.len()) {
                return None;
            }
            // A triple can affect both sides of the join.
            if self
                .anchor
                .iter()
                .zip(t)
                .all(|(v, id)| v.is_none_or(|v| v == id))
            {
                members.insert(t[self.anchor_pos]);
                // Each range count can walk every tombstone. Even reverting
                // to a clean base still costs an index seek per member.
                let seek = graph.len().max(1).ilog2() as usize;
                let scan_cost = graph.store().overlay_len().max(seek);
                if members.len().saturating_mul(scan_cost) > blocks.len() {
                    *predicates = self.rebuild_from_blocks(anchor, blocks)?;
                    return Some(());
                }
            }
            if self.bound.is_some_and(|v| v != t[other]) {
                continue;
            }
            if graph.store().contains(t) {
                if anchor.hash.contains(&t[self.probe_pos]) {
                    predicates.insert(t[1]);
                    #[cfg(test)]
                    tests::after_insert(predicates, t[1]);
                }
            } else if predicates.contains(&t[1]) {
                removed.push((t[self.probe_pos], t[1]));
            }
        }
        // Only a current or potentially departed member could have supplied
        // a witness. Wait for all anchor changes before screening deletions.
        let mut dirty = FxHashSet::default();
        for (member, p) in removed {
            if anchor.hash.contains(&member) || members.contains(&member) {
                dirty.insert(p);
            }
        }
        // A member entering/leaving the anchor changes even its unchanged
        // probe edges. Removed edges were already covered by the delta above.
        for member in members {
            if budget::exhausted(predicates.len()) {
                return None;
            }
            let mut pattern = [None; 3];
            pattern[self.probe_pos] = Some(member);
            pattern[other] = self.bound;
            let live = anchor.hash.contains(&member);
            #[cfg(test)]
            tests::MEMBER_SCANS.set(tests::MEMBER_SCANS.get() + 1);
            let scan = graph.store().scan(&pattern);
            for (n, row) in scan.rows.iter().enumerate() {
                if n & 4095 == 0 && budget::exhausted(predicates.len()) {
                    return None;
                }
                let p = scan.to_spo(row)[1];
                if live {
                    predicates.insert(p);
                } else if predicates.contains(&p) {
                    dirty.insert(p);
                }
            }
        }
        // A removed witness need not be the last one. Only recheck affected
        // predicates, using the already merged [bound?, predicate, join, ...]
        // blocks and the current (deduplicated) anchor.
        let kp = usize::from(self.bound.is_some());
        for p in dirty {
            if budget::exhausted(predicates.len()) {
                return None;
            }
            let lo = blocks.partition_point(|r| r[kp] < p);
            let hi = blocks.partition_point(|r| r[kp] <= p);
            if !block_intersects_anchor(&blocks[lo..hi], kp + 1, anchor).0 {
                predicates.remove(&p);
            }
        }
        #[cfg(test)]
        tests::REPAIRED.set(true);
        Some(())
    }
}

thread_local! {
    #[cfg(test)]
    pub(super) static ANCHOR_SEEKS: Cell<usize> = const { Cell::new(0) };
    #[cfg(test)]
    pub(super) static PROBE_SCANS: Cell<usize> = const { Cell::new(0) };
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
