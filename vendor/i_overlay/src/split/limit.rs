//! A limit on the work of splitting the segments of an overlay where they meet.
//!
//! A crossing is rounded to the grid, which moves the segments a little, so they are
//! compared again until no crossing is rounded. Segments that nearly coincide can meet
//! again at more places than before, and their number then grows from round to round.

extern crate std;

use core::cell::Cell;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::thread_local;

/// The most work that the overlays of one call of [`within`] may take together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitLimit {
    /// Pairs of segments that are compared, and [`CROSS_WORK`] more for each that needs
    /// more than a comparison of the bounding boxes.
    pub pairs: usize,
    /// Points at which segments are split.
    pub splits: usize,
}

/// The work of computing a crossing, in comparisons of bounding boxes.
pub const CROSS_WORK: usize = 8;

const UNLIMITED: SplitLimit = SplitLimit {
    pairs: usize::MAX,
    splits: usize::MAX,
};

thread_local! {
    static LEFT: Cell<SplitLimit> = const { Cell::new(UNLIMITED) };
    static EXCEEDED: Cell<bool> = const { Cell::new(false) };
}

/// Runs `overlay`, and returns `None` if it exceeds `limit` on this thread. Outside this
/// function there is no limit. An overlay above the limit stops early and is empty.
pub fn within<T>(limit: SplitLimit, overlay: impl FnOnce() -> T) -> Option<T> {
    struct Restore(SplitLimit, bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            LEFT.set(self.0);
            EXCEEDED.set(self.1);
        }
    }
    let _restore = Restore(LEFT.replace(limit), EXCEEDED.replace(false));
    let result = overlay();
    (!EXCEEDED.get()).then_some(result)
}

/// What is left of the limit during one split. Its counters are shared by the threads
/// of the split.
pub(super) struct Budget {
    limit: SplitLimit,
    pairs: AtomicUsize,
    splits: AtomicUsize,
}

impl Budget {
    pub(super) fn of_thread() -> Self {
        Self {
            limit: LEFT.get(),
            pairs: AtomicUsize::new(0),
            splits: AtomicUsize::new(0),
        }
    }

    /// Counts work. Returns `false` once it is above the limit.
    #[inline]
    pub(super) fn spend(&self, pairs: usize, splits: usize) -> bool {
        let pairs = self.pairs.fetch_add(pairs, Ordering::Relaxed) + pairs;
        let splits = self.splits.fetch_add(splits, Ordering::Relaxed) + splits;
        pairs <= self.limit.pairs && splits <= self.limit.splits
    }

    /// Takes the counted work from the limit of the thread. Returns `false` if it was
    /// above the limit.
    pub(super) fn settle(self) -> bool {
        let (pairs, splits) = (self.pairs.into_inner(), self.splits.into_inner());
        LEFT.set(SplitLimit {
            pairs: self.limit.pairs.saturating_sub(pairs),
            splits: self.limit.splits.saturating_sub(splits),
        });
        let is_within = pairs <= self.limit.pairs && splits <= self.limit.splits;
        if !is_within {
            EXCEEDED.set(true);
        }
        is_within
    }
}
