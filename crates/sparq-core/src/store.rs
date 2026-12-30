//! Triple store: the six sorted permutation indexes over dictionary-encoded
//! triples (Hexastore / RDF-3X / QLever design).
//!
//! Storing all six orderings (SPO SOP PSO POS OSP OPS) means every triple
//! pattern is answered by a single contiguous range (binary search on the
//! bound prefix), and the scan output is sorted by the remaining positions —
//! which is exactly what merge joins need. M1 holds each permutation as a
//! sorted `Vec<[Id; 3]>`; later milestones replace these with block-compressed,
//! optionally memory-mapped columns.

use crate::dict::Id;
#[cfg(feature = "parallel")]
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::borrow::Cow;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// The six permutations. Each names the order of (subject, predicate, object)
/// columns as stored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Perm {
    Spo,
    Sop,
    Pso,
    Pos,
    Osp,
    Ops,
}

const COMPACT: &[Perm] = &[Perm::Spo, Perm::Pos, Perm::Osp];

/// The permutations built by this binary. A reopened store can have fewer.
/// The full six give every triple pattern a sorted scan in the order any
/// merge join wants. The `compact-index` set
/// {SPO, POS, OSP} still answers EVERY triple pattern from one index (SPO→S*/SP*,
/// POS→P*/PO*, OSP→O*/OS*) at half the memory, at the cost of some merge joins (and
/// some lazy-count fast paths) falling back to hashing / sorting.
// Compact set on wasm ALWAYS (memory-bound target), or on native opt-in via the
// `compact-index` feature. Keyed on `target_arch` — NOT just a feature —
// so the wasm choice does not leak to the native build via Cargo feature unification.
#[cfg(not(any(target_arch = "wasm32", feature = "compact-index")))]
pub const BUILT: &[Perm] = &[Perm::Spo, Perm::Sop, Perm::Pso, Perm::Pos, Perm::Osp, Perm::Ops];
#[cfg(any(target_arch = "wasm32", feature = "compact-index"))]
pub const BUILT: &[Perm] = COMPACT;

impl Perm {
    pub const ALL: [Perm; 6] = [Perm::Spo, Perm::Sop, Perm::Pso, Perm::Pos, Perm::Osp, Perm::Ops];

    /// The column indices (into a canonical s,p,o triple) in this permutation's
    /// sort order. e.g. POS -> 1,2,0.
    #[inline]
    pub fn order(self) -> [usize; 3] {
        match self {
            Perm::Spo => [0, 1, 2],
            Perm::Sop => [0, 2, 1],
            Perm::Pso => [1, 0, 2],
            Perm::Pos => [1, 2, 0],
            Perm::Osp => [2, 0, 1],
            Perm::Ops => [2, 1, 0],
        }
    }
}

/// A triple pattern over ids: `None` is a variable (wildcard), `Some(id)` is
/// bound.
pub type Pattern = [Option<Id>; 3];

/// Per-predicate statistics for cardinality estimation (a characteristic-set-lite
/// summary): how many triples use the predicate, and how many *distinct* subjects
/// and objects it relates. Lets the planner estimate join result sizes.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PredStat {
    pub count: usize,
    pub ndv_subj: usize,
    pub ndv_obj: usize,
}

/// A permutation index's storage: either an in-memory `Vec` (built / loaded) or, with
/// the `mmap` feature, a memory-mapped on-disk file — so a dataset larger than RAM can
/// be queried, the OS paging in only the working set (out-of-core).
enum PermData {
    Owned(Vec<[Id; 3]>),
    #[cfg(feature = "mmap")]
    Mapped(memmap2::Mmap),
    /// Block-compressed (~4-6 B/triple vs 12). The memory-bound storage mode for the
    /// browser: scans decode only the blocks the key-range touches. See [`compress`].
    Compressed(crate::compress::CompressedPerm),
}

impl Default for PermData {
    fn default() -> Self {
        PermData::Owned(Vec::new())
    }
}

impl PermData {
    /// Borrows the rows as a contiguous slice. Valid only for the raw (Owned/Mapped)
    /// modes — the compressed mode has no flat layout, so callers that may hold a
    /// compressed perm must go through [`rows_in`](Self::rows_in) instead.
    #[inline]
    fn as_slice(&self) -> &[[Id; 3]] {
        match self {
            PermData::Owned(v) => v,
            #[cfg(feature = "mmap")]
            PermData::Mapped(m) => {
                let bytes: &[u8] = m;
                let n = bytes.len() / std::mem::size_of::<[Id; 3]>();
                // SAFETY: the file is a whole number of little-endian [u32;3] triples and
                // an mmap is page-aligned (>= the 4-byte alignment of `u32`).
                unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<[Id; 3]>(), n) }
            }
            PermData::Compressed(_) => unreachable!("as_slice on a compressed permutation"),
        }
    }

    /// The rows matching the inclusive key range `[lo, hi]`, sorted. Raw modes binary-
    /// search and BORROW a sub-slice (no allocation); the compressed mode decodes only
    /// the spanning blocks and returns an OWNED `Vec`. Either way the operators above
    /// receive a `&[[Id;3]]` (via the `Cow`), so their algorithms are unchanged.
    #[inline]
    fn rows_in(&self, lo: [Id; 3], hi: [Id; 3]) -> std::borrow::Cow<'_, [[Id; 3]]> {
        match self {
            PermData::Compressed(c) => std::borrow::Cow::Owned(c.range(lo, hi)),
            _ => {
                let rows = self.as_slice();
                let s = lower_bound(rows, &lo);
                let e = upper_bound(rows, &hi);
                std::borrow::Cow::Borrowed(&rows[s..e])
            }
        }
    }

    fn visit_range(
        &self,
        lo: [Id; 3],
        hi: [Id; 3],
        mut visit: impl FnMut(&[[Id; 3]]) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        match self {
            PermData::Compressed(c) => c.visit_range(lo, hi, visit),
            _ => visit(&self.rows_in(lo, hi)),
        }
    }

    /// Cheap count of rows in `[lo, hi]` (for the planner) — no full materialization.
    #[inline]
    fn count_in(&self, lo: [Id; 3], hi: [Id; 3]) -> usize {
        match self {
            PermData::Compressed(c) => c.count_range(lo, hi),
            _ => {
                let rows = self.as_slice();
                upper_bound(rows, &hi) - lower_bound(rows, &lo)
            }
        }
    }

    #[inline]
    fn len(&self) -> usize {
        match self {
            PermData::Compressed(c) => c.len(),
            _ => self.as_slice().len(),
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            PermData::Owned(v) => v.capacity() * std::mem::size_of::<[Id; 3]>(),
            #[cfg(feature = "mmap")]
            PermData::Mapped(_) => 0, // resident pages are charged to the OS page cache, not the heap
            PermData::Compressed(c) => c.heap_bytes(),
        }
    }
}

type Projection = std::sync::OnceLock<std::sync::Arc<[[Id; 3]]>>;

/// Pending updates layered over the immutable base indexes (the T17 delta-overlay):
/// triples INSERTED since the last compaction, and base triples DELETED since then.
/// Consulted at scan time — the base stays immutable (and mmap-able), and an update
/// batch costs O(batch) instead of the O(n) full rebuild. Invariants kept by
/// [`TripleStore::apply_delta`]: `added` is canonical-SPO sorted + deduplicated and
/// DISJOINT from both the base and `deleted`; `deleted` only ever holds base triples.
///
/// `Clone` because [`TripleStore::fork`] carries the overlay into the forked store
/// BY VALUE (O(overlay), bounded by the compaction policy) while the base indexes are
/// shared structurally along with any initialized projections.
#[derive(Default, Clone)]
struct Overlay {
    added: Vec<[Id; 3]>,
    deleted: FxHashSet<[Id; 3]>,
    /// CACHED perm-sorted projections of `added`, indexed by `perm as usize`
    /// (sq-7d3dj.16). See [`Overlay::added_sorted`].
    added_by_perm: [Projection; 6],
    /// Unlike additions, even SPO needs a sorted copy for ordered reads.
    deleted_by_perm: [Projection; 6],
    passes: [LinearPasses; 6],
}

#[derive(Default)]
struct LinearPasses(AtomicU32);

impl Clone for LinearPasses {
    fn clone(&self) -> Self {
        Self(AtomicU32::new(self.0.load(Relaxed)))
    }
}

// Most point lookups miss both projections after an unrelated update.
// A disjoint range needs no binary search in either one.
fn projected_range(rows: &[[Id; 3]], lo: [Id; 3], hi: [Id; 3]) -> &[[Id; 3]] {
    if rows.first().is_none_or(|row| *row > hi) || rows.last().is_some_and(|row| *row < lo) {
        return &[];
    }
    let tail = &rows[lower_bound(rows, &lo)..];
    &tail[..upper_bound(tail, &hi)]
}

impl Overlay {
    /// All of `added` projected into `perm` column order and SORTED in it — computed
    /// ONCE per permutation and reused until `added` changes (sq-7d3dj.16).
    ///
    /// Built LAZILY on the first scan that needs this permutation rather than eagerly
    /// for all six in [`TripleStore::apply_delta`]: a write batch then stays O(batch)
    /// (it only drops the caches, see [`Overlay::invalidate_added`]) instead of paying
    /// O(6·k log k) per call, and a store only ever materialises the projections its
    /// query mix actually scans — so the memory cost is bounded by the permutations in
    /// use, not a flat 6×. SPO needs no projection or sort at all: `added` is already
    /// canonical-SPO sorted, so that permutation ALIASES it and costs nothing.
    ///
    /// `OnceLock` (not `RefCell`) because scans take `&self` and `TripleStore` must stay
    /// `Sync`; concurrent readers share the synchronized initialization.
    fn added_sorted(&self, perm: Perm) -> &[[Id; 3]] {
        let order = perm.order();
        if order == [0, 1, 2] {
            return &self.added; // SPO: `added` is already the projection, already sorted
        }
        self.added_by_perm[perm as usize].get_or_init(|| {
            // The iterator knows the final length. Collect into the shared
            // allocation so the first lookup need not copy the sorted rows.
            let mut rows: std::sync::Arc<[[Id; 3]]> = self
                .added
                .iter()
                .map(|t| [t[order[0]], t[order[1]], t[order[2]]])
                .collect();
            std::sync::Arc::get_mut(&mut rows).unwrap().sort_unstable();
            rows
        })
    }

    /// Drops added projections before any nonempty delta, preserving prior behavior.
    fn invalidate_added(&mut self) {
        for slot in &mut self.added_by_perm {
            slot.take();
        }
    }

    /// Drops deleted projections only when the tombstone set changed.
    fn invalidate_deleted(&mut self) {
        for slot in &mut self.deleted_by_perm {
            slot.take();
        }
        self.passes = Default::default();
    }

    /// Reserve a linear pass until the permutation has seen enough reads
    /// to justify sorting. The counter only controls cost. OnceLock publishes
    /// the rows and synchronizes concurrent builders.
    fn deleted_projection(&self, perm: Perm) -> Option<&[[Id; 3]]> {
        if self.deleted.is_empty() {
            return Some(&[]);
        }
        let slot = &self.deleted_by_perm[perm as usize];
        if let Some(rows) = slot.get() {
            return Some(rows);
        }
        if !cfg!(feature = "overlay-deleted-projections")
            && self.passes[perm as usize].0.fetch_add(1, Relaxed) < self.deleted.len().ilog2()
        {
            #[cfg(all(test, not(feature = "overlay-deleted-projections")))]
            overlay_deleted_tests::DELETIONS_SCANNED.with(|n| n.set(n.get() + self.deleted.len()));
            return None;
        }
        Some(slot.get_or_init(|| {
            let mut rows: Vec<_> = self.project_deleted(perm).collect();
            rows.sort_unstable();
            rows.into()
        }))
    }

    fn project_deleted(&self, perm: Perm) -> impl Iterator<Item = [Id; 3]> + '_ {
        let [a, b, c] = perm.order();
        self.deleted.iter().map(move |t| [t[a], t[b], t[c]])
    }

    fn deleted_count(&self, perm: Perm, lo: [Id; 3], hi: [Id; 3]) -> usize {
        match self.deleted_projection(perm) {
            Some(rows) => projected_range(rows, lo, hi).len(),
            None => self
                .project_deleted(perm)
                .filter(|r| lo <= *r && *r <= hi)
                .count(),
        }
    }

    fn deleted_rows(&self, perm: Perm, lo: [Id; 3], hi: [Id; 3]) -> Cow<'_, [[Id; 3]]> {
        if let Some(rows) = self.deleted_projection(perm) {
            return Cow::Borrowed(projected_range(rows, lo, hi));
        }
        let mut rows: Vec<_> = self
            .project_deleted(perm)
            .filter(|r| lo <= *r && *r <= hi)
            .collect();
        if rows.len() == self.deleted.len() {
            // Even a prefix can cover the entire set. Sort only in the
            // winning initializer when several readers discover this.
            return Cow::Borrowed(self.deleted_by_perm[perm as usize].get_or_init(|| {
                rows.sort_unstable();
                rows.into()
            }));
        }
        // deleted_projection already charged the linear pass. Charge the
        // partial sort in the same units, widening the product on 32-bit.
        let m = rows.len() as u64;
        if m > 1 {
            let extra = m * u64::from(m.ilog2()) / self.deleted.len() as u64;
            if extra != 0 {
                self.passes[perm as usize]
                    .0
                    .fetch_add(extra as u32, Relaxed);
            }
        }
        rows.sort_unstable();
        Cow::Owned(rows)
    }

    /// The `added` triples matching the inclusive `[lo, hi]` key range, as rows in
    /// `perm` column order, SORTED in that order. A BORROWED sub-slice of the cached
    /// perm-sorted projection located by two binary searches — O(log k + m) on k
    /// insertions and m matches, and allocation-free.
    fn added_rows(&self, perm: Perm, lo: [Id; 3], hi: [Id; 3]) -> &[[Id; 3]] {
        projected_range(self.added_sorted(perm), lo, hi)
    }

    fn merge<'a>(
        &self,
        base: Cow<'a, [[Id; 3]]>,
        perm: Perm,
        lo: [Id; 3],
        hi: [Id; 3],
    ) -> Cow<'a, [[Id; 3]]> {
        let mut add = self.added_rows(perm, lo, hi);
        let deleted = self.deleted_rows(perm, lo, hi);
        if add.is_empty() && deleted.is_empty() {
            return base;
        }
        let mut out = Vec::with_capacity(base.len().saturating_sub(deleted.len()) + add.len());
        let mut del = &*deleted;
        let _ = merge_runs(&base, &mut add, &mut del, |run| {
            out.extend_from_slice(run);
            ControlFlow::Continue(())
        });
        out.extend_from_slice(add);
        Cow::Owned(out)
    }

    /// Exact correction to the base count for the inclusive range in `perm` order.
    fn count_correction(&self, perm: Perm, lo: [Id; 3], hi: [Id; 3]) -> (usize, usize) {
        let add = self.added_rows(perm, lo, hi).len();
        let del = self.deleted_count(perm, lo, hi);
        (add, del)
    }

    fn is_empty(&self) -> bool {
        self.added.is_empty() && self.deleted.is_empty()
    }

    fn heap_bytes(&self) -> usize {
        // The cached perm-sorted projections are part of the overlay's footprint; SPO
        // aliases `added`; deleted projections own all requested perms.
        let cached: usize = self
            .added_by_perm
            .iter()
            .chain(&self.deleted_by_perm)
            .filter_map(|slot| slot.get())
            .map(|rows| std::mem::size_of_val(rows.as_ref()))
            .sum();
        self.added.capacity() * std::mem::size_of::<[Id; 3]>()
            + self.deleted.capacity() * 13
            + cached
    }
}

const LEND_RUN: usize = 64;

/// First row at or beyond key. Start locally so adjacent changes are cheap.
fn gallop(rows: &[[Id; 3]], key: &[Id; 3]) -> usize {
    let mut start = 0;
    let mut end = 0;
    while end < rows.len() && rows[end] < *key {
        start = end + 1;
        end = 2 * start - 1;
    }
    start + lower_bound(&rows[start..end.min(rows.len())], key)
}

/// Merge one raw range or decoded block. Deletions are a subset of the
/// base, additions disjoint. Carry both sorted suffixes to the next block.
/// Empty runs signal a flush boundary for buffered consumers.
fn merge_runs(
    mut base: &[[Id; 3]],
    add: &mut &[[Id; 3]],
    del: &mut &[[Id; 3]],
    mut push: impl FnMut(&[[Id; 3]]) -> ControlFlow<()>,
) -> ControlFlow<()> {
    use crate::compress::BLOCK;

    let mut left = BLOCK;
    while !base.is_empty() {
        let n = match (add.first(), del.first()) {
            (Some(a), Some(d)) => gallop(base, a.min(d)),
            (Some(t), None) | (None, Some(t)) => gallop(base, t),
            (None, None) => base.len(),
        };
        if n > 0 {
            let run = &base[..n];
            if n >= LEND_RUN {
                push(run)?;
                left = BLOCK;
            } else if n >= left {
                push(&run[..left])?;
                push(&[])?;
                if n > left {
                    push(&run[left..])?;
                }
                left = BLOCK - (n - left);
            } else {
                push(run)?;
                left -= n;
            }
            base = &base[n..];
            if base.is_empty() {
                break;
            }
        }
        // Insertions can occur even between consecutive deleted base rows.
        while !add.is_empty() && add[0] < base[0] {
            push(&add[..1])?;
            *add = &add[1..];
        }
        // A damaged index can disagree with the overlay. Advance past
        // missing tombstones and leave an already present row to the base.
        while !del.is_empty() && del[0] < base[0] {
            *del = &del[1..];
        }
        if add.first() == base.first() {
            *add = &add[1..];
        }
        while !base.is_empty()
            && del.first() == base.first()
            && (add.is_empty() || base[0] < add[0])
        {
            base = &base[1..];
            *del = &del[1..];
            left -= 1;
            if left == 0 {
                push(&[])?;
                left = BLOCK;
            }
        }
    }
    ControlFlow::Continue(())
}

#[cfg(not(target_arch = "wasm32"))]
mod string_blocks;
#[cfg(not(target_arch = "wasm32"))]
pub use string_blocks::StringBounds;

pub struct TripleStore {
    // Each permutation in its column order, sorted (so binary search on a bound prefix
    // is a plain lexicographic comparison of the leading columns) — owned or mmap'd.
    //
    // Behind an `Arc` so [`fork`](Self::fork) can SHARE the immutable base indexes
    // across snapshot generations (the structural fork): every store is born
    // shareable, a fork is an Arc bump. The only post-build mutation,
    // [`decompress_to_ram`](Self::decompress_to_ram), goes through `Arc::get_mut`
    // (it runs on freshly opened, never-yet-shared stores). Cost when unused: one
    // extra pointer indirection per scan/estimate CALL (not per row) — measured in
    // the flat-read benchmark as within noise.
    perms: std::sync::Arc<[PermData; 6]>,
    // Per-predicate stats keyed by predicate id (for the cost-based planner).
    // Arc-shared across forks like the permutations (read-only after build).
    pred_stats: std::sync::Arc<FxHashMap<Id, PredStat>>,
    // Opened indexes may have separately persisted planner statistics,
    // even when the rows are owned or later decompressed into RAM.
    #[cfg(feature = "mmap")]
    reopened: bool,
    // The delta-overlay of pending updates, `None` when there are none — so the scan
    // hot path pays exactly one (perfectly predicted) branch when no update happened.
    // NOTE: `pred_stats` is not overlay-adjusted (planner estimates only); `estimate`
    // and `len` are exact.
    overlay: Option<Box<Overlay>>,
    #[cfg(not(target_arch = "wasm32"))]
    string_blocks: string_blocks::StringBlocks,
    // The lock of the store directory the permutations are mapped from (`None` for a store
    // that maps nothing): carried by every fork, so a mapping never outlives its lock.
    #[cfg(feature = "mmap")]
    pin: crate::dir_lock::Pin,
}

/// LSD radix sort of `[Id; 3]` rows into ascending lexicographic order — column 0
/// major, then 1, then 2 — the exact ordering a comparison `sort_unstable()`
/// produces on the same rows (an `[Id; 3]` compares lexicographically, and with
/// `Id = u32` the row packs into a 96-bit key whose numeric order IS that
/// lexicographic order). This is the O(n) index-build sort that replaces the
/// branchy comparison quicksort over the packed permutation tuples — the single
/// largest ingest self-time bucket (`research/engine-performance-review.md` §1.1,
/// sq-7d3dj.17).
///
/// Output equivalence is exact and gated: for any input, the multiset is preserved
/// and the result is fully sorted, so it is BYTE-IDENTICAL to `sort_unstable()`
/// (equal rows are indistinguishable, so stability is irrelevant). See the
/// `radix_sort_equiv_comparison_sort` differential-fuzz test.
///
/// Twelve least-significant-digit passes over the 12 key bytes (least-significant
/// first): passes 0..4 = column 2, 4..8 = column 1, 8..12 = column 0. A pass whose
/// digit is constant across every row (e.g. the high bytes of a small dictionary)
/// is a no-op and skipped; the double-buffer invariant keeps the current partial
/// result in `v` whether or not a pass runs, so the final result is always in `v`.
fn radix_sort_rows(v: &mut Vec<[Id; 3]>) {
    radix_sort_rows_from(v, 0);
}

/// [`radix_sort_rows`] without its first passes. From pass 4 on, rows that agree in
/// columns 0 and 1 keep their relative order.
fn radix_sort_rows_from(v: &mut Vec<[Id; 3]>, first: usize) {
    let n = v.len();
    if n < 2 {
        return;
    }
    // Scratch back-buffer; `v` and `scratch` are swapped after each executed pass so
    // the sorted-so-far data always lives in `v` (a skipped pass leaves it there too).
    let mut scratch: Vec<[Id; 3]> = vec![[0; 3]; n];
    for pass in first..12 {
        // Byte `pass` of the packed key, LSB first. col2 holds bytes 0..4, col1 4..8,
        // col0 8..12 — so the most-significant byte (pass 11) is column 0's top byte.
        let col = 2 - pass / 4;
        let shift = ((pass % 4) * 8) as u32;
        let digit = |row: &[Id; 3]| ((row[col] >> shift) & 0xff) as usize;

        // Histogram of this pass's digit.
        let mut count = [0usize; 256];
        for row in v.iter() {
            count[digit(row)] += 1;
        }
        // If every row shares one digit value this pass is a stable no-op — skip the
        // scatter (and the buffer swap), leaving the correct partial result in `v`.
        if count[digit(&v[0])] == n {
            continue;
        }
        // Prefix-sum the histogram into per-digit start offsets.
        let mut sum = 0usize;
        for c in count.iter_mut() {
            let here = *c;
            *c = sum;
            sum += here;
        }
        // Stable scatter into the back-buffer, then make it the live buffer.
        for row in v.iter() {
            let d = digit(row);
            scratch[count[d]] = *row;
            count[d] += 1;
        }
        std::mem::swap(v, &mut scratch);
    }
}

/// Stable LSD radix sort of `v` by COLUMN 0 ONLY — rows that tie on column 0 keep their
/// incoming relative order. Four passes over the four bytes of the leading column (a pass
/// whose digit is constant across every row is skipped, so a small dictionary costs one
/// or two passes, not four).
///
/// This is the primitive the DERIVED permutation build rests on
/// ([`TripleStore::derive_perm`], sq-dzfzq): re-sorting an already-sorted run by its NEW
/// leading column alone is enough to reach full lexicographic order, because stability
/// preserves the source order — which is exactly the remaining two columns, ascending —
/// inside every tie group.
fn radix_sort_rows_by_col0(v: &mut Vec<[Id; 3]>) {
    let n = v.len();
    if n < 2 {
        return;
    }
    // Allocated on the first pass that actually scatters; a fully constant leading column
    // (e.g. a single-subject graph) therefore allocates nothing at all.
    let mut scratch: Vec<[Id; 3]> = Vec::new();
    for pass in 0..4usize {
        let shift = (pass * 8) as u32;
        let digit = |row: &[Id; 3]| ((row[0] >> shift) & 0xff) as usize;

        let mut count = [0usize; 256];
        for row in v.iter() {
            count[digit(row)] += 1;
        }
        // Constant digit this pass -> a stable no-op; leave the partial result in `v`.
        if count[digit(&v[0])] == n {
            continue;
        }
        if scratch.len() != n {
            scratch = vec![[0; 3]; n];
        }
        let mut sum = 0usize;
        for c in count.iter_mut() {
            let here = *c;
            *c = sum;
            sum += here;
        }
        for row in v.iter() {
            let d = digit(row);
            scratch[count[d]] = *row;
            count[d] += 1;
        }
        std::mem::swap(v, &mut scratch);
    }
}

/// Keep small inputs and narrow pools on the existing wave-parallel build.
#[cfg(feature = "parallel")]
fn radix_chunk_len(rows: usize) -> Option<usize> {
    if rows < 256 * 1024 {
        return None;
    }
    // Radix jobs are flat. Bound both the number of bucket tables and
    // the scheduling cost on smaller inputs.
    let chunks = rayon::current_num_threads().min(32);
    (chunks >= 4).then(|| rows.div_ceil(chunks).max(32 * 1024))
}

/// Pair each input chunk with its own table or output slice.
#[cfg(feature = "parallel")]
fn radix_chunks<T: Send>(
    rows: &[[Id; 3]],
    chunk_len: usize,
    outputs: impl ExactSizeIterator<Item = T>,
    visit: impl Fn(usize, &[[Id; 3]], T) + Sync,
) {
    assert_eq!(rows.len().div_ceil(chunk_len), outputs.len());
    let jobs = rows.chunks(chunk_len).zip(outputs).enumerate();
    index_jobs(jobs, |(i, (chunk, table))| visit(i, chunk, table));
}

/// Queue jobs as siblings to bound stack depth. Run the last chunk here so
/// the caller participates without allocating another job or waiting for a handoff.
#[cfg(all(feature = "parallel", not(miri)))]
fn index_jobs<T: Send>(jobs: impl ExactSizeIterator<Item = T>, visit: impl Fn(T) + Sync) {
    let n = jobs.len();
    rayon::in_place_scope(|scope| {
        let visit = &visit;
        for (i, job) in jobs.enumerate() {
            if i + 1 == n {
                visit(job);
            } else {
                scope.spawn(move |_| visit(job));
            }
        }
    });
}

/// Miri rejects any program that spawns into a Rayon scope: under Tree Borrows a
/// worker is still inside the call that took `&Scope` when the owner frees it
/// (rayon-core 1.13.0, `ScopeBase::execute_job_closure`). There, share the queued
/// jobs through `join` from a helper thread. The last one still runs on the caller.
#[cfg(all(feature = "parallel", miri))]
fn index_jobs<T: Send>(jobs: impl ExactSizeIterator<Item = T>, visit: impl Fn(T) + Sync) {
    use rayon::prelude::*;
    let mut jobs: Vec<_> = jobs.collect();
    let Some(last) = jobs.pop() else { return };
    let visit = &visit;
    std::thread::scope(|scope| {
        if !jobs.is_empty() {
            scope.spawn(move || jobs.into_par_iter().with_max_len(1).for_each(visit));
        }
        visit(last);
    });
}

#[cfg(feature = "parallel")]
thread_local! {
    // While waiting for stolen work, Rayon can run another caller's build
    // on this worker. Only the outer build may submit more parallel work.
    static PERM_BUILD: std::cell::RefCell<()> = const { std::cell::RefCell::new(()) };
}

#[cfg(all(test, feature = "parallel"))]
thread_local! {
    // The caller drives each scan and sort synchronously, even as workers steal chunks.
    static PARALLEL_RADIX_SORTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RANKED_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PARALLEL_STATS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Starts of runs sharing the first N columns, within a nonempty range.
/// Include the predecessor so each adjacent pair belongs to the range
/// containing its second row. Only the first row needs no comparison.
#[cfg(feature = "parallel")]
fn run_starts<const N: usize>(
    rows: &[[Id; 3]],
    start: usize,
    end: usize,
) -> impl Iterator<Item = &[Id; 3]> {
    let first = rows.first().filter(|_| start == 0);
    let changes = rows[start.saturating_sub(1)..end]
        .windows(2)
        .filter(|pair| pair[0][..N] != pair[1][..N])
        .map(|pair| &pair[1]);
    first.into_iter().chain(changes)
}

/// Count distinct rows in each sorted chunk. When there are repeats,
/// compact directly into disjoint slices of the idle radix buffer.
#[cfg(feature = "parallel")]
fn parallel_dedup(rows: &mut Vec<[Id; 3]>, scratch: &mut Vec<[Id; 3]>, chunk_len: usize) {
    let mut counts = vec![0; rows.len().div_ceil(chunk_len)];
    let distinct = |i, n| run_starts::<3>(rows, i * chunk_len, i * chunk_len + n);
    radix_chunks(rows, chunk_len, counts.iter_mut(), |i, chunk, count| {
        *count = distinct(i, chunk.len()).count();
    });
    let n = counts.iter().sum();
    if n == rows.len() {
        return;
    }
    if n == 1 {
        // No byte varied so the sort never needed a scratch buffer.
        rows.truncate(1);
        return;
    }

    scratch.truncate(n);
    let mut rest = scratch.as_mut_slice();
    let parts = counts
        .into_iter()
        .map(|count| rest.split_off_mut(..count).expect("counted run starts"));
    radix_chunks(rows, chunk_len, parts, |i, chunk, output| {
        for (dest, row) in output.iter_mut().zip(distinct(i, chunk.len())) {
            *dest = *row;
        }
    });
    std::mem::swap(rows, scratch);
}

/// Fresh POS and PSO have identical predicate boundaries. Within each
/// predicate, distinct values are exactly the starts of two-column runs.
/// Split even a single large predicate across workers, combining only
/// counts, in predicate order. Bound temporary summaries when predicates
/// are numerous and let the serial scan handle that case.
#[cfg(feature = "parallel")]
fn parallel_pred_stats(perms: &[PermData; 6], chunk_len: usize) -> Option<FxHashMap<Id, PredStat>> {
    let pos = perms[Perm::Pos as usize].as_slice();
    let pso = perms[Perm::Pso as usize].as_slice();
    let mut parts = vec![Vec::new(); pos.len().div_ceil(chunk_len)];
    radix_chunks(pos, chunk_len, parts.iter_mut(), |i, chunk, runs| {
        let mut start = i * chunk_len;
        let mut rest = chunk;
        while let Some(&[p, ..]) = rest.first() {
            let count = rest.partition_point(|r| r[0] == p);
            // Include the predicate even if consecutive predicates
            // happen to share a subject or object at their boundary.
            let ndv = |rows| run_starts::<2>(rows, start, start + count).count();
            let ndv_subj = if pso.is_empty() { count } else { ndv(pso) };
            runs.push((
                p,
                PredStat {
                    count,
                    ndv_subj,
                    ndv_obj: ndv(pos),
                },
            ));
            if runs.len() > RADIX {
                break;
            }
            start += count;
            rest = &rest[count..];
        }
    });
    if parts.iter().any(|runs| runs.len() > RADIX) {
        return None;
    }
    let mut stats: FxHashMap<Id, PredStat> = FxHashMap::default();
    for (p, run) in parts.into_iter().flatten() {
        let stat = stats.entry(p).or_default();
        stat.count += run.count;
        stat.ndv_obj += run.ndv_obj;
        stat.ndv_subj += run.ndv_subj;
    }
    #[cfg(test)]
    PARALLEL_STATS.set(true);
    Some(stats)
}

/// Discover which bytes can affect ordering. The same masks apply after
/// deduplication and in every permutation, regardless of row order.
#[cfg(feature = "parallel")]
fn varying_bytes(rows: &[[Id; 3]], chunk_len: usize) -> Option<[Id; 3]> {
    let worker = rayon::current_thread_index();
    let n = rows.len().div_ceil(chunk_len);
    let mut parts = vec![([0; 3], false); n];
    #[cfg(test)]
    let rendezvous = tests::radix_rendezvous(n);
    let first = rows[0];
    radix_chunks(
        rows,
        chunk_len,
        parts.iter_mut(),
        |_i, chunk, (diff, shared)| {
            #[cfg(test)]
            rendezvous(_i);
            *shared = rayon::current_thread_index() != worker;
            for row in chunk {
                for i in 0..3 {
                    diff[i] |= row[i] ^ first[i];
                }
            }
        },
    );
    // If the caller ran every job, other builds may already occupy the
    // pool. Avoid further handoffs and allow workers to steal whole indexes.
    if !parts.iter().any(|&(_, shared)| shared) {
        return None;
    }
    let mut mask = [0; 3];
    for (diff, _) in parts {
        for i in 0..3 {
            mask[i] |= diff[i];
        }
    }
    Some(mask)
}

#[cfg(feature = "parallel")]
const RADIX: usize = 256;

#[cfg(feature = "parallel")]
fn predicate_slot(id: Id) -> usize {
    usize::from(id as u16)
}

#[cfg(feature = "parallel")]
enum RadixKey {
    Bytes(Id),
    Ranks(Vec<u8>),
}

/// For small predicate vocabularies the full IDs can vary in several
/// bytes but their sorted ranks fit in a single digit. Use the low bits
/// only for addressing, after proving the mapping for every full ID.
/// Sorting and deduplication cannot introduce any new predicates.
#[cfg(feature = "parallel")]
fn predicate_ranks(rows: &[[Id; 3]], chunk_len: usize, mask: Id) -> Option<Vec<u8>> {
    if mask.to_ne_bytes().iter().filter(|&&b| b != 0).count() < 2 {
        return None;
    }
    let mut parts = vec![FxHashSet::default(); rows.len().div_ceil(chunk_len)];
    radix_chunks(rows, chunk_len, parts.iter_mut(), |_, chunk, ids| {
        for row in chunk {
            if ids.insert(row[1]) && ids.len() > RADIX {
                break;
            }
        }
    });
    let mut ids: Vec<_> = parts.into_iter().flatten().collect();
    ids.sort_unstable();
    ids.dedup();
    // A chunk that stopped early already contributes too many distinct IDs.
    if ids.len() > RADIX {
        return None;
    }

    let mut ranks = vec![0; usize::from(u16::MAX) + 1];
    for (rank, &id) in ids.iter().enumerate() {
        ranks[predicate_slot(id)] = rank as u8;
    }
    // A collision even between different chunks invalidates the table.
    ids.iter()
        .enumerate()
        .all(|(rank, &id)| ranks[predicate_slot(id)] as usize == rank)
        .then_some(ranks)
}

#[cfg(feature = "parallel")]
fn radix_keys(rows: &[[Id; 3]], chunk_len: usize, masks: [Id; 3]) -> [RadixKey; 3] {
    let mut keys = masks.map(RadixKey::Bytes);
    if let Some(ranks) = predicate_ranks(rows, chunk_len, masks[1]) {
        keys[1] = RadixKey::Ranks(ranks);
    }
    keys
}

/// Stable LSD sort on the leading columns described by `keys`. A zero
/// byte means every row ties on that digit. Each pass partitions the
/// *output* by digit, then by input chunk in source order. Workers can thus
/// scatter independently without locks, even when every chunk has the same
/// hot digit. Ties must keep their order across chunks for derived indexes.
#[cfg(feature = "parallel")]
fn parallel_radix_sort(
    rows: &mut Vec<[Id; 3]>,
    scratch: &mut Vec<[Id; 3]>,
    keys: &[RadixKey],
    chunk_len: usize,
) {
    if rows.len() < 2 {
        return;
    }
    debug_assert!(scratch.is_empty() || scratch.len() == rows.len());
    // Borrow each chunk's tables in place. Passing whole arrays through
    // the jobs would copy them onto the workers' stacks.
    let slots = rows.len().div_ceil(chunk_len) * RADIX;
    let mut counts = vec![0usize; slots];
    let (counts, _) = counts.as_chunks_mut::<RADIX>();
    for (col, key) in keys.iter().enumerate().rev() {
        match key {
            RadixKey::Bytes(mask) => {
                for shift in [0, 8, 16, 24] {
                    if (mask >> shift) & 255 != 0 {
                        radix_pass(rows, scratch, chunk_len, counts, |row| {
                            ((row[col] >> shift) & 255) as usize
                        });
                    }
                }
            }
            RadixKey::Ranks(ranks) => {
                radix_pass(rows, scratch, chunk_len, counts, |row| {
                    ranks[predicate_slot(row[col])] as usize
                });
                #[cfg(test)]
                RANKED_PASSES.set(RANKED_PASSES.get() + 1);
            }
        }
    }
    #[cfg(test)]
    PARALLEL_RADIX_SORTS.set(PARALLEL_RADIX_SORTS.get() + 1);
}

#[cfg(feature = "parallel")]
fn radix_pass(
    rows: &mut Vec<[Id; 3]>,
    scratch: &mut Vec<[Id; 3]>,
    chunk_len: usize,
    counts: &mut [[usize; RADIX]],
    digit: impl Fn(&[Id; 3]) -> usize + Sync,
) {
    let slots = counts.len() * RADIX;
    radix_chunks(rows, chunk_len, counts.iter_mut(), |_, chunk, hist| {
        hist.fill(0);
        for row in chunk {
            hist[digit(row)] += 1;
        }
    });
    if scratch.is_empty() {
        *scratch = vec![[0; 3]; rows.len()];
    }

    // Split once per (digit, chunk). Each cursor owns exactly the
    // slots counted above, consumed left to right by one worker.
    let mut cursors = Vec::with_capacity(slots);
    cursors.resize_with(slots, std::slice::IterMut::default);
    let (cursors, _) = cursors.as_chunks_mut::<RADIX>();
    let mut rest = scratch.as_mut_slice();
    for d in 0..RADIX {
        for (hist, chunk) in counts.iter().zip(cursors.iter_mut()) {
            let (bucket, tail) = rest.split_at_mut(hist[d]);
            chunk[d] = bucket.iter_mut();
            rest = tail;
        }
    }
    radix_chunks(rows, chunk_len, cursors.iter_mut(), |_, chunk, buckets| {
        for row in chunk {
            *buckets[digit(row)].next().expect("counted slot") = *row;
        }
    });
    std::mem::swap(rows, scratch);
}

/// Skip the subject sort if one subject appears to fill at least a quarter
/// of a chunk. Vary the offset within each window so a fixed stride
/// doesn't keep hitting the same field in repeated records.
#[cfg(feature = "parallel")]
fn sampled_subject_skew(rows: &[[Id; 3]], chunk_len: usize) -> bool {
    const SAMPLES_PER_CHUNK: usize = 128;
    let mut counts = FxHashMap::default();
    let windows = rows.chunks(chunk_len.div_ceil(SAMPLES_PER_CHUNK));
    for (i, window) in windows.enumerate() {
        let offset = (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32;
        let subject = window[offset as usize % window.len()][0];
        let count = counts.entry(subject).or_insert(0);
        *count += 1;
        if *count >= SAMPLES_PER_CHUNK / 4 {
            return true;
        }
    }
    false
}

/// A long run cannot be split between workers. Probe the sorted leading
/// column at regular intervals to bound the extra work at each cut.
#[cfg(feature = "parallel")]
fn balanced_runs(rows: &[[Id; 3]], step: usize) -> bool {
    // A run spanning two probe intervals must contain two probes.
    (step..rows.len())
        .step_by(step)
        .all(|i| rows[i - step][0] != rows[i][0])
}

/// Advance nominal cuts to the end of each run. Compute all cuts before
/// handing out disjoint mutable ranges, including for an in-place sort.
#[cfg(feature = "parallel")]
fn run_ends(rows: &[[Id; 3]], chunk_len: usize) -> Vec<usize> {
    (chunk_len..rows.len())
        .step_by(chunk_len)
        .map(|i| i + rows[i..].partition_point(|row| row[0] == rows[i][0]))
        .chain([rows.len()])
        .collect()
}

#[cfg(feature = "parallel")]
fn run_jobs(
    mut rows: &mut [[Id; 3]],
    ends: Vec<usize>,
    visit: impl Fn(usize, &mut [[Id; 3]]) + Sync,
) {
    let mut start = 0;
    let jobs = ends.into_iter().map(move |end| {
        let part = rows.split_off_mut(..end - start).expect("ordered cuts");
        (std::mem::replace(&mut start, end), part)
    });
    index_jobs(jobs, |(start, part)| visit(start, part));
}

#[cfg(feature = "parallel")]
fn sort_suffix(rows: &mut [[Id; 3]]) {
    rows.sort_unstable_by_key(|r| (u64::from(r[1]) << 32) | u64::from(r[2]));
}

/// Sort into SOP when both leading keys would need several global passes.
/// Return the predicate ranks needed to derive SPO. A decline leaves the
/// columns in SPO layout, even if the subject pass already ran.
#[cfg(feature = "parallel")]
fn sort_subject_groups<'a>(
    rows: &mut Vec<[Id; 3]>,
    scratch: &mut Vec<[Id; 3]>,
    keys: &'a [RadixKey; 3],
    len: usize,
) -> Option<&'a [u8]> {
    let [RadixKey::Bytes(s), RadixKey::Ranks(ranks), RadixKey::Bytes(o)] = keys else {
        return None;
    };
    let wide = |mask: &Id| mask.to_ne_bytes().iter().filter(|&&b| b != 0).count() >= 3;
    if !BUILT.contains(&Perm::Sop) || !wide(s) || !wide(o) || sampled_subject_skew(rows, len) {
        return None;
    }
    parallel_radix_sort(rows, scratch, &keys[..1], len);
    // Use the smallest radix chunk's probe interval even on large inputs.
    // This bounds each comparison sort to fewer than two intervals.
    const SUBJECT_PROBE_STEP: usize = 4096;
    if !balanced_runs(rows, SUBJECT_PROBE_STEP) {
        return None;
    }
    let ends = run_ends(rows, len);
    run_jobs(rows, ends, |_, chunk| {
        for run in chunk.chunk_by_mut(|a, b| a[0] == b[0]) {
            for row in run.iter_mut() {
                row.swap(1, 2);
            }
            sort_suffix(run);
        }
    });
    Some(ranks)
}

/// SOP -> SPO and OSP -> OPS. Within one leading key the remaining
/// non-predicate column is already sorted. Stable partition by predicate
/// preserves that order, including when multiple rows share a rank.
#[cfg(feature = "parallel")]
fn predicate_second(source: &[[Id; 3]], output: &mut [[Id; 3]], len: usize, ranks: &[u8]) {
    let width = usize::from(*ranks.iter().max().unwrap()) + 1;
    let rank = |r: &[Id; 3]| ranks[predicate_slot(r[2])] as usize;
    run_jobs(output, run_ends(source, len), |start, mut part| {
        let input = &source[start..start + part.len()];
        let mut counts = vec![0usize; width];
        for run in input.chunk_by(|a, b| a[0] == b[0]) {
            let dest = part.split_off_mut(..run.len()).expect("matching runs");
            // For short runs avoid clearing a whole predicate histogram.
            if run.len() <= 24 {
                for (slot, &[x, y, p]) in dest.iter_mut().zip(run) {
                    *slot = [x, p, y];
                }
                sort_suffix(dest);
                continue;
            }
            counts.fill(0);
            for row in run {
                counts[rank(row)] += 1;
            }
            let mut offset = 0;
            for count in &mut counts {
                let n = *count;
                *count = offset;
                offset += n;
            }
            for row in run {
                let pos = &mut counts[rank(row)];
                dest[*pos] = [row[0], row[2], row[1]];
                *pos += 1;
            }
        }
    });
}

/// The DERIVATION PLAN (sq-dzfzq): waves of `(source, destination)` permutation pairs.
/// The general plan deduplicates SPO once and derives each remaining order
/// by remapping columns and stably sorting the new leading column. Grouped
/// builds can supply SOP up front and derive OPS directly from OSP.
///
/// Pairs within a wave can run concurrently because their sources are already
/// materialised. The large parallel build instead walks the pairs in order,
/// sharing one scratch buffer and parallelising each sort across input chunks.
///
/// Every pair must satisfy the derivability invariant asserted in
/// [`TripleStore::derive_mapping`]: deleting the destination's leading column from the
/// SOURCE's column order must leave the destination's other two columns, in order.
#[cfg(not(any(target_arch = "wasm32", feature = "compact-index")))]
const DERIVE_PLAN: &[&[(Perm, Perm)]] = &[
    // Wave 1 — both straight off the deduped SPO run.
    &[(Perm::Spo, Perm::Pso), (Perm::Spo, Perm::Osp)],
    // Wave 2 — off wave 1.
    &[(Perm::Pso, Perm::Ops), (Perm::Osp, Perm::Pos), (Perm::Osp, Perm::Sop)],
];
/// The `compact-index` / wasm plan: only {SPO, POS, OSP} are [`BUILT`], and POS derives
/// from OSP (deleting P from `[O,S,P]` leaves `[O,S]` = POS's trailing columns).
#[cfg(any(target_arch = "wasm32", feature = "compact-index"))]
const DERIVE_PLAN: &[&[(Perm, Perm)]] = &[&[(Perm::Spo, Perm::Osp)], &[(Perm::Osp, Perm::Pos)]];

/// Row cutoff for deriving permutation waves without a pool handoff.
///
/// Recalibrate with the `measure_derived_vs_radix_all_build` store-build benchmark,
/// adapting its input sweep to compare forced serial and parallel waves at fixed worker
/// counts. Use interleaved pairs and an identical-arm control; keep serial below the crossover.
#[cfg(any(feature = "parallel", test))]
pub(crate) const SERIAL_PERM_ROWS: usize = 3072;

#[cfg(all(test, feature = "parallel"))]
std::thread_local! {
    static PERM_PATHS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

impl TripleStore {
    /// Builds the [`BUILT`] permutation indexes from canonical s,p,o triples (all
    /// six by default, just SPO/POS/OSP under `compact-index`). Sort and
    /// deduplicate one subject-first order before deriving the others.
    /// With the `parallel` feature, work can run across permutations or within a sort.
    pub fn from_triples(triples: Vec<[Id; 3]>) -> Self {
        let perms = Self::build_raw_perms(triples);
        let pred_stats = Self::build_pred_stats(&perms);
        TripleStore {
            perms: std::sync::Arc::new(perms),
            pred_stats: std::sync::Arc::new(pred_stats),
            #[cfg(feature = "mmap")]
            reopened: false,
            #[cfg(not(target_arch = "wasm32"))]
            string_blocks: Default::default(),
            overlay: None,
            #[cfg(feature = "mmap")]
            pin: None,
        }
    }

    /// Like [`from_triples`](Self::from_triples) but stores each permutation
    /// BLOCK-COMPRESSED (~4-6 B/triple vs 12) — the memory-bound storage mode for the
    /// browser, where holding 2.5x more triples in the same RAM matters more than the
    /// per-scan decode cost. Cardinality stats are computed from the raw perms *before*
    /// encoding (so neither the build nor the planner ever decodes a whole index).
    ///
    /// sq-559dp — encodes through `CompressedPerm::encode_emit`, the SAME one-place
    /// emit-format gate the on-disk save path uses, so `SPARQ_STORE_PROFILE=compressed` can opt
    /// into the `SPQCPRM2` frame-of-reference block stream (`spqcprm2` feature +
    /// `SPARQ_EMIT_FORMAT=v2` / `with_emit_format`) instead of being pinned to V1. The default
    /// build has the gate compiled out, so the in-RAM stream stays byte-identical to V1.
    pub fn from_triples_compressed(triples: Vec<[Id; 3]>) -> Self {
        let raw = Self::build_raw_perms(triples);
        let pred_stats = Self::build_pred_stats(&raw);
        let mut perms: [PermData; 6] = std::array::from_fn(|_| PermData::default());
        for (i, pd) in raw.into_iter().enumerate() {
            if let PermData::Owned(v) = pd {
                if !v.is_empty() {
                    perms[i] = PermData::Compressed(crate::compress::CompressedPerm::encode_emit(&v));
                }
            }
        }
        TripleStore {
            perms: std::sync::Arc::new(perms),
            pred_stats: std::sync::Arc::new(pred_stats),
            #[cfg(feature = "mmap")]
            reopened: false,
            #[cfg(not(target_arch = "wasm32"))]
            string_blocks: Default::default(),
            overlay: None,
            #[cfg(feature = "mmap")]
            pin: None,
        }
    }

    /// Builds the [`BUILT`] raw permutation indexes from canonical [s,p,o] triples (all six
    /// by default, just SPO/POS/OSP under `compact-index`). The parallel build runs
    /// small stores serially, overlaps independent permutations on medium stores
    /// and narrow or busy pools, and splits large sorts across wider pools. A separate
    /// serial implementation keeps Rayon out of the wasm build.
    ///
    /// Large builds with balanced subject groups and ranked predicates can
    /// sort SOP first, deduplicate it, then derive SPO within each subject.
    /// The same partition by predicate turns OSP into OPS for balanced objects.
    ///
    /// [sq-dzfzq] General DERIVED build. One full radix sort + ONE dedup
    /// produces SPO; every other permutation is then [derived](Self::derive_perm) from an
    /// already-sorted run by a column re-map plus a stable sort on its NEW LEADING COLUMN
    /// alone — at most four byte passes over one column, usually fewer (a predicate column
    /// that fits in a byte costs exactly one), and no dedup pass. Total sort work drops from
    /// six full sorts (~72 byte passes over the whole row set, plus six dedups) to one full
    /// sort plus five single-column sorts (~25 passes, one dedup). Since large-graph ingest is
    /// memory-bandwidth bound, that traffic reduction is the point; the plan's 2-derivation
    /// depth keeps the critical path short.
    ///
    /// This SUPERSEDES the sq-7d3dj.31 concurrent-N build, which sorted and deduped all six
    /// permutations independently and in parallel. Concurrent-N bought wall-clock by spending
    /// 6x the sort work at 6x the memory traffic — a good trade only while cores sit idle and
    /// bandwidth is not the binding constraint.
    ///
    /// For the wave schedule, parallelism depends on how many independent
    /// permutations are available. The large build can split work into chunks
    /// even for the initial SPO sort, so the following trade-offs between
    /// wave scheduling and concurrent-N apply only to the original schedule:
    ///
    /// * The wave build reduces total sort work but limits concurrency to
    ///   the width of a wave. Concurrent-N can schedule every order at once.
    /// * With three permutations (`compact-index`) and no threads — the wasm configuration —
    ///   the trade does not exist and derived wins outright.
    /// * With three permutations AND enough threads to give every permutation its own core,
    ///   concurrent-N runs all three in parallel. The derived chain SPO->OSP->POS
    ///   has no independent pairs.
    ///
    /// The above is the STRUCTURAL argument, and the direction of the six-permutation trade —
    /// including whether concurrent-N eventually catches up at a high enough thread count — is
    /// UNVERIFIED on the canonical setup. The bead's canonical gate — ingest wall + query
    /// latency on WatDiv/synthetic-social at two scales, on the dedicated bench box — is still
    /// OUTSTANDING and must run before this is treated as a settled multi-core win. To generate
    /// current numbers for your own machine (non-canonical, do not commit them), run the
    /// in-tree A/B against the replaced body, `measure_derived_vs_radix_all_build`, sweeping
    /// `RAYON_NUM_THREADS` and the feature axis as documented on that test.
    ///
    /// A column permutation is a bijection on rows, so deduplicating SPO or SOP alone
    /// deduplicates every derived permutation, and "the deduped triple set, permuted, fully
    /// sorted" is unique — so each perm stays BYTE-IDENTICAL to the reference
    /// `sort_unstable`+dedup+permute. Gated by the `from_triples_perms_match_reference_sort`
    /// and `derived_perms_match_radix_all_build` differential tests.
    ///
    /// That byte-identity is also why this is an INGEST-ONLY change: scan/lookup/estimate, the
    /// delta-overlay and save/open all read the same rows, in the same order, out of Vecs of
    /// the same length AND capacity (the derived Vecs are exact-sized by construction — see
    /// `build_raw_perms_no_capacity_slack`). There is no first-touch cost and no query-latency
    /// dimension to trade, because no permutation is materialised any later than before. The
    /// LAZY half of sq-dzfzq — deferring a rarely-scanned permutation to its first use, which
    /// WOULD move cost into the query path — is deliberately NOT taken here; it is a separate,
    /// higher-risk change and is left to a follow-up.
    #[cfg(feature = "parallel")]
    fn build_raw_perms(triples: Vec<[Id; 3]>) -> [PermData; 6] {
        let chunk_len = radix_chunk_len(triples.len());
        // Borrow the output in place so that entering the pool doesn't
        // put a whole array of permutation descriptors on the worker stack.
        let mut perms = std::array::from_fn(|_| PermData::default());
        let build = || {
            PERM_BUILD.with(|active| {
                let guard = active.try_borrow_mut();
                Self::build_perms(triples, &mut perms, chunk_len, guard.is_ok());
            });
        };
        // Enter the pool once for the entire large build. Check for nesting
        // on the executing worker, even when the caller is outside Rayon.
        if chunk_len.is_some() && rayon::current_thread_index().is_none() {
            rayon::scope(|_| build());
        } else {
            build();
        }
        perms
    }

    #[cfg(feature = "parallel")]
    fn build_perms(
        mut triples: Vec<[Id; 3]>,
        perms: &mut [PermData; 6],
        chunk_len: Option<usize>,
        parallel: bool,
    ) {
        let mut scratch = Vec::new();
        let shared = chunk_len.filter(|_| parallel).and_then(|len| {
            let masks = varying_bytes(&triples, len)?;
            let keys = radix_keys(&triples, len, masks);
            let paired = sort_subject_groups(&mut triples, &mut scratch, &keys, len);
            if paired.is_none() {
                parallel_radix_sort(&mut triples, &mut scratch, &keys, len);
            }
            parallel_dedup(&mut triples, &mut scratch, len);
            if let Some(ranks) = paired {
                scratch.truncate(triples.len());
                predicate_second(&triples, &mut scratch, len, ranks);
                std::mem::swap(&mut triples, &mut scratch);
            }
            let have_sop = paired.is_some();
            Some((keys, have_sop))
        });
        if shared.is_none() {
            radix_sort_rows(&mut triples);
            triples.dedup();
        }
        // [sq-7d3dj.32.1] Eliminate dedup capacity slack: after dedup the Vec retains
        // its pre-dedup allocation. shrink_to_fit realigns len == capacity so heap_bytes() (which
        // counts capacity()) returns zero slack. The DERIVED perms are exact-sized by
        // construction (an ExactSize map-collect, then a same-length radix double-buffer).
        triples.shrink_to_fit();

        let n = triples.len();
        #[cfg(test)]
        PERM_PATHS.with(|paths| {
            let (small, large) = paths.get();
            let serial = n < SERIAL_PERM_ROWS;
            paths.set((small + usize::from(serial), large + usize::from(!serial)));
        });
        perms[Perm::Spo as usize] = PermData::Owned(triples);
        // When workers shared the sort, parallelize within each permutation.
        // The scratch buffer may already hold the final SOP index. Trim both
        // buffers after deduplication before walking the derivation plan.
        if let Some(((keys, paired), len)) = shared.zip(radix_chunk_len(n)) {
            scratch.truncate(n);
            scratch.shrink_to_fit();
            if paired {
                perms[Perm::Sop as usize] = PermData::Owned(std::mem::take(&mut scratch));
            }
            for &(src, dst) in DERIVE_PLAN.iter().copied().flatten() {
                if paired && dst == Perm::Sop {
                    continue;
                }
                let mut rows = vec![[0; 3]; n];
                if let (true, Perm::Ops, RadixKey::Ranks(ranks)) = (paired, dst, &keys[1]) {
                    let osp = perms[Perm::Osp as usize].as_slice();
                    if balanced_runs(osp, len.div_ceil(8)) {
                        predicate_second(osp, &mut rows, len, ranks);
                        perms[dst as usize] = PermData::Owned(rows);
                        continue;
                    }
                }
                let source = perms[src as usize].as_slice();
                let project = Self::derive_mapping(src, dst);
                radix_chunks(source, len, rows.chunks_mut(len), |_, input, output| {
                    for (row, slot) in input.iter().zip(output) {
                        *slot = project(row);
                    }
                });
                let key = &keys[dst.order()[0]];
                parallel_radix_sort(&mut rows, &mut scratch, std::slice::from_ref(key), len);
                perms[dst as usize] = PermData::Owned(rows);
            }
            return;
        }
        drop(scratch);
        for wave in DERIVE_PLAN {
            // Sources are materialised by an earlier wave. Small stores avoid the pool
            // handoff; larger stores overlap the independent pairs within each wave.
            let derive = |&(src, dst): &(Perm, Perm)| {
                (dst, Self::derive_perm(perms[src as usize].as_slice(), src, dst))
            };
            let built: Vec<(Perm, Vec<[Id; 3]>)> = if !parallel || n < SERIAL_PERM_ROWS {
                wave.iter().map(derive).collect()
            } else {
                wave.par_iter().map(derive).collect()
            };
            for (p, v) in built {
                perms[p as usize] = PermData::Owned(v);
            }
        }
    }

    /// Derives the `dst` permutation from the ALREADY-SORTED `src` permutation's rows: re-map
    /// the columns into `dst`'s layout, then stable-sort by `dst`'s leading column ALONE
    /// ([`radix_sort_rows_by_col0`]) — at most four byte passes over one column instead of the
    /// twelve a from-scratch [`radix_sort_rows`] costs, and no dedup pass (a column permutation
    /// is a bijection on rows, so the deduped SPO multiset stays deduped).
    ///
    /// WHY ONE COLUMN SUFFICES. `src` is in full lexicographic order, so inside any group of
    /// rows sharing a value of `dst`'s leading column the rows are still in `src` order. A
    /// STABLE sort leaves that intra-group order untouched. So the result is fully `dst`-sorted
    /// exactly when `src`'s order, restricted to such a group, already agrees with `dst`'s
    /// remaining two columns — the invariant in [`Self::derive_mapping`]. Deleting
    /// `dst`'s leading column from `src`'s column order leaves `dst`'s trailing columns, in
    /// order. Every pair in [`DERIVE_PLAN`] satisfies it, and
    /// `derive_plan_pairs_are_derivable` pins that for the plan as shipped.
    ///
    /// Output is BYTE-IDENTICAL to sorting the mapped rows from scratch (both are "the deduped
    /// triple set, permuted, fully sorted" — and a fully sorted deduped set is unique), which is
    /// what keeps scan/lookup/estimate, the delta-overlay and save/open untouched. Gated by
    /// `from_triples_perms_match_reference_sort` and `derived_perms_match_radix_all_build`.
    fn derive_perm(src_rows: &[[Id; 3]], src: Perm, dst: Perm) -> Vec<[Id; 3]> {
        let mut v: Vec<_> = src_rows
            .iter()
            .map(Self::derive_mapping(src, dst))
            .collect();
        radix_sort_rows_by_col0(&mut v);
        v
    }

    #[inline]
    fn derive_mapping(src: Perm, dst: Perm) -> impl Fn(&[Id; 3]) -> [Id; 3] {
        let (so, dor) = (src.order(), dst.order());
        debug_assert!(
            so.iter().copied().filter(|&c| c != dor[0]).eq(dor[1..].iter().copied()),
            "{:?} is not derivable from {:?}: deleting the leading column does not leave the rest in order",
            dst,
            src
        );
        // Resolve column positions once per permutation.
        let [a, b, c] = std::array::from_fn(|j| {
            so.iter()
                .position(|&c| c == dor[j])
                .expect("a permutation covers every column")
        });
        move |r| [r[a], r[b], r[c]]
    }

    /// No-threads build of the permutation indexes (wasm / no-rayon path). Deduplicates via
    /// the SPO ordering first (radix — no parallel sort to beat it here), then walks
    /// [`DERIVE_PLAN`] in order, reusing the deduped array for the SPO slot. [sq-7d3dj.32.1]
    /// shrink_to_fit after dedup so the SPO slot carries zero capacity slack
    /// (the derived perms are exact by construction). [sq-dzfzq] each derived perm
    /// now costs one single-column sort instead of a full 12-digit one — on wasm, where there
    /// are no threads to hide the work behind, this is the whole saving.
    #[cfg(not(feature = "parallel"))]
    fn build_raw_perms(mut triples: Vec<[Id; 3]>) -> [PermData; 6] {
        radix_sort_rows(&mut triples);
        triples.dedup();
        // [sq-7d3dj.32.1] Release the pre-dedup capacity so the SPO slot is
        // exact-sized.  heap_bytes() counts capacity(); without this call it would count
        // the full pre-dedup allocation even after duplicates are removed.
        triples.shrink_to_fit();

        // Place each permutation at its canonical slot; the rest stay empty. Every non-SPO
        // BUILT permutation is DERIVED from an already-materialised one (sq-dzfzq) — with no
        // threads there is nothing to overlap, so the waves just run in order and the saving is
        // pure work: one full 12-digit sort plus one single-column sort per derived perm,
        // instead of a full sort (and a dedup) each.
        let mut perms: [PermData; 6] = std::array::from_fn(|_| PermData::default());
        perms[Perm::Spo as usize] = PermData::Owned(triples);
        for &(src, dst) in DERIVE_PLAN.iter().copied().flatten() {
            perms[dst as usize] = PermData::Owned(Self::derive_perm(perms[src as usize].as_slice(), src, dst));
        }
        perms
    }

    /// Persists the permutation indexes to `dir` (one raw little-endian `[u32;3]` file
    /// per permutation) so they can be memory-mapped later via [`open`](Self::open) —
    /// the on-disk side of out-of-core querying. Crate-internal: a directory is written only
    /// under its lock, through [`Graph::save`](crate::Graph::save) and the builders.
    #[cfg(feature = "mmap")]
    pub(crate) fn save(&self, dir: &std::path::Path) -> std::io::Result<()> {
        self.save_with(dir, false)
    }

    /// Like [`save`](Self::save) but writes each permutation BLOCK-COMPRESSED (the
    /// delta+varint format of [`crate::compress`], ~3-5x smaller on disk). The files are
    /// auto-detected by [`open`](Self::open) via [`crate::compress::FILE_MAGIC`], so old
    /// raw directories keep working and the two formats can be mixed.
    #[cfg(feature = "mmap")]
    pub(crate) fn save_compressed(&self, dir: &std::path::Path) -> std::io::Result<()> {
        self.save_with(dir, true)
    }

    #[cfg(feature = "mmap")]
    fn save_with(&self, dir: &std::path::Path, compressed: bool) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        for (i, p) in self.perms.iter().enumerate() {
            let perm = Perm::ALL[i];
            let path = dir.join(format!("perm{i}.bin"));
            // Folding an overlay into a missing index would persist only the additions.
            if !self.has_perm(perm) {
                crate::write_fresh(&path, &[])?;
                continue;
            }
            // Raw modes borrow zero-copy; a compressed perm is decoded back to raw rows so
            // `save` is total (e.g. a `load_str_compressed` graph can still be persisted).
            let rows: std::borrow::Cow<[[Id; 3]]> = match p {
                PermData::Compressed(c) => std::borrow::Cow::Owned(c.decode_all()),
                _ => std::borrow::Cow::Borrowed(p.as_slice()),
            };
            // Fold pending updates into each available order without changing the overlay.
            let rows: std::borrow::Cow<[[Id; 3]]> = match &self.overlay {
                Some(ov) => ov.merge(rows, perm, [Id::MIN; 3], [Id::MAX; 3]),
                None => rows,
            };
            if compressed && !rows.is_empty() {
                // Unbuilt (empty) permutations stay raw-empty so `open` skips them by size.
                // sq-7d3dj.32.2.7: `encode_emit` honours the emit-format config gate —
                // `SPQCPRM1` by default, `SPQCPRM2` only when a `spqcprm2` build has opted in.
                let mut w = std::io::BufWriter::new(crate::FreshFile::create(&path)?);
                crate::compress::CompressedPerm::encode_emit(&rows).write_to(&mut w)?;
                crate::commit_fresh(w)?;
            } else {
                // SAFETY: reinterpret the contiguous [u32;3] rows as bytes for writing.
                let bytes = unsafe { std::slice::from_raw_parts(rows.as_ptr().cast::<u8>(), std::mem::size_of_val(rows.as_ref())) };
                crate::write_fresh(&path, bytes)?;
            }
        }
        self.save_pred_stats(dir)
    }

    /// Copies available indexes into a staged base without decoding them.
    #[cfg(feature = "mmap")]
    pub(crate) fn copy_base_permutations(
        &self,
        base: &std::path::Path,
        staged: &std::path::Path,
    ) -> std::io::Result<()> {
        debug_assert!(self.overlay.is_none());
        for (i, perm) in Perm::ALL.into_iter().enumerate() {
            let name = format!("perm{i}.bin");
            let mut target = crate::FreshFile::create(&staged.join(&name))?;
            if self.has_perm(perm) {
                let mut source = std::fs::File::open(base.join(name))?;
                std::io::copy(&mut source, &mut target)?;
            }
            target.commit()?;
        }
        self.save_pred_stats(staged)
    }

    /// Persists per-predicate statistics in ascending predicate-ID order.
    ///
    /// This lets `open` avoid re-scanning the POS/PSO indexes
    /// (a ~2-permutation read — the dominant out-of-core open cost + resident RSS once the
    /// dict is mmap'd). Small: a handful of fields per distinct predicate.
    ///
    /// # Errors
    /// Returns an error if creating, writing, or flushing the statistics file fails.
    #[cfg(feature = "mmap")]
    pub(crate) fn save_pred_stats(&self, dir: &std::path::Path) -> std::io::Result<()> {
        use std::io::Write;
        let mut w = std::io::BufWriter::new(crate::FreshFile::create(&dir.join("predstats.bin"))?);
        w.write_all(&(self.pred_stats.len() as u64).to_le_bytes())?;
        // Hash-map iteration can change after loading/reserving identical stats.
        // Canonicalize the shared writer so external builds and re-saves agree bytewise.
        let mut entries: Vec<_> = self.pred_stats.iter().collect();
        entries.sort_unstable_by_key(|&(&p, _)| p);
        for (&p, s) in entries {
            w.write_all(&p.to_le_bytes())?;
            w.write_all(&(s.count as u64).to_le_bytes())?;
            w.write_all(&(s.ndv_subj as u64).to_le_bytes())?;
            w.write_all(&(s.ndv_obj as u64).to_le_bytes())?;
        }
        crate::commit_fresh(w)
    }

    /// Loads persisted per-predicate stats (written by [`save_pred_stats`]); `None` if the
    /// file is absent (an older saved dir) so the caller falls back to recomputing.
    #[cfg(feature = "mmap")]
    fn load_pred_stats(dir: &std::path::Path) -> Option<FxHashMap<Id, PredStat>> {
        use std::io::Read;
        let mut r = std::io::BufReader::new(std::fs::File::open(dir.join("predstats.bin")).ok()?);
        fn rd8(r: &mut impl Read) -> Option<u64> {
            let mut b = [0u8; 8];
            r.read_exact(&mut b).ok()?;
            Some(u64::from_le_bytes(b))
        }
        // The predicate id is written as a little-endian `Id` (u32, 4 bytes) by
        // `save_pred_stats` — this loader used to read 8 bytes for it, mis-framing every
        // record, so the load ALWAYS failed and `open` silently fell back to recomputing
        // the stats, paging in the whole POS+PSO indexes (~24 B/triple of resident memory
        // and most of the out-of-core open time). Measured in research/memory-tiering.md.
        fn rd_id(r: &mut impl Read) -> Option<Id> {
            let mut b = [0u8; std::mem::size_of::<Id>()];
            r.read_exact(&mut b).ok()?;
            Some(Id::from_le_bytes(b))
        }
        // sq-f5jh: `predstats.bin` is an UNTRUSTED on-disk file (trust boundary
        // B5). `n` is a u64 count read straight from it, and `reserve(n)` was unbounded — a
        // single flipped count byte could ask `FxHashMap` to pre-allocate billions of slots
        // (~17 B each) and ABORT the process (uncatchable OOM DoS; under llvm-cov's added
        // memory pressure this is the residual rc=101 / coverage-undercount trigger). Each
        // record on disk is `size_of::<Id>() + 24` bytes (id + three u64s), so the file
        // length is a hard upper bound on the real record count: clamp the reservation to it
        // (the per-record `read_exact`s below still error cleanly via `?`/`None` if the file
        // actually ends early). We never reserve for more records than can possibly fit.
        let n = rd8(&mut r)? as usize;
        const PREDSTAT_REC_BYTES: usize = std::mem::size_of::<Id>() + 24; // id + count + ndv_subj + ndv_obj
        let file_len = std::fs::metadata(dir.join("predstats.bin")).ok()?.len() as usize;
        let max_records = file_len.saturating_sub(8) / PREDSTAT_REC_BYTES; // 8-byte header
        let mut stats = FxHashMap::default();
        stats.reserve(n.min(max_records));
        for _ in 0..n {
            let p = rd_id(&mut r)?;
            let count = rd8(&mut r)? as usize;
            let ndv_subj = rd8(&mut r)? as usize;
            let ndv_obj = rd8(&mut r)? as usize;
            stats.insert(p, PredStat { count, ndv_subj, ndv_obj });
        }
        Some(stats)
    }

    /// Opens permutations from `dir` (written by [`Graph::save`](crate::Graph::save)),
    /// owning small files and mapping larger files. For mapped indexes the OS
    /// pages in only the ranges a query touches, so datasets larger than RAM are
    /// queryable. Per-predicate stats are recomputed from the mapped POS/PSO indexes.
    ///
    /// Crate-internal: a store's files are opened only by its [`Graph`](crate::Graph), under the
    /// directory's lock, and `pin` (that lock) is kept with the mappings for as long as they,
    /// or any fork of them, live.
    #[cfg(feature = "mmap")]
    pub(crate) fn open(dir: &std::path::Path, pin: crate::dir_lock::Pin) -> std::io::Result<Self> {
        let mut perms: [PermData; 6] = std::array::from_fn(|_| PermData::default());
        for (i, slot) in perms.iter_mut().enumerate() {
            let path = dir.join(format!("perm{i}.bin"));
            let backing = crate::backing::Backing::open(&path)?;
            if backing.is_empty() {
                continue; // an empty (unbuilt, e.g. compact-index) permutation
            }
            // FORMAT AUTO-DETECTION: a block-compressed file (written by `save_compressed`)
            // starts with FILE_MAGIC (`SPQCPRM1`) or, for a `spqcprm2`-emitting build,
            // FILE_MAGIC_V2 (`SPQCPRM2`); anything else is the original raw [u32;3] format.
            // sq-7d3dj.32.2.7: both magics route to `from_backing`, which re-checks the
            // magic and picks the V1/V2 decode reader — a V1 file decodes byte-identically
            // forever. Compressed perms are served lazily, block-wise from the backing.
            *slot = if backing.len() >= 8
                && (backing[..8] == crate::compress::FILE_MAGIC || backing[..8] == crate::compress::FILE_MAGIC_V2)
            {
                PermData::Compressed(crate::compress::CompressedPerm::from_backing(backing)?)
            } else {
                match backing.decode::<12, _>(|b| std::array::from_fn(|i| {
                    Id::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap())
                })) {
                    crate::backing::Array::Owned(rows) => PermData::Owned(rows),
                    crate::backing::Array::Mapped(map) => PermData::Mapped(map),
                }
            };
        }
        // Use the persisted stats if present (no POS/PSO re-scan — keeps open fast and the
        // resident set small); else recompute (backward compatible with older saved dirs).
        let pred_stats = Self::load_pred_stats(dir).unwrap_or_else(|| Self::compute_pred_stats(&perms));
        Ok(TripleStore {
            perms: std::sync::Arc::new(perms),
            pred_stats: std::sync::Arc::new(pred_stats),
            reopened: true,
            #[cfg(not(target_arch = "wasm32"))]
            string_blocks: Default::default(),
            overlay: None,
            pin,
        })
    }

    /// Use matching POS and PSO ranges while both are fresh and raw.
    /// Reopened stores keep the independent scans below.
    fn build_pred_stats(perms: &[PermData; 6]) -> FxHashMap<Id, PredStat> {
        #[cfg(feature = "parallel")]
        if let Some(len) = radix_chunk_len(perms[Perm::Pos as usize].len()) {
            let stats = PERM_BUILD.with(|active| {
                let _guard = active.try_borrow_mut().ok()?;
                parallel_pred_stats(perms, len)
            });
            if let Some(stats) = stats {
                return stats;
            }
        }
        Self::compute_pred_stats(perms)
    }

    /// Per-predicate stats: count + distinct objects from POS (always built), and
    /// distinct subjects from PSO when it is built (the full six-permutation index),
    /// else approximated by the count (under `compact-index`, where PSO is absent —
    /// the planner then treats subjects as non-selective, which is safe for ordering).
    fn compute_pred_stats(perms: &[PermData; 6]) -> FxHashMap<Id, PredStat> {
        // Full-range `rows_in`: raw modes borrow the whole slice (zero-copy, as before);
        // a compressed perm (an opened compressed dir missing predstats.bin) is decoded.
        let pos = perms[Perm::Pos as usize].rows_in([Id::MIN; 3], [Id::MAX; 3]); // [P, O, S]
        let pso = perms[Perm::Pso as usize].rows_in([Id::MIN; 3], [Id::MAX; 3]); // [P, S, O], empty under compact-index
        let mut stats: FxHashMap<Id, PredStat> = FxHashMap::default();
        // POS: count + distinct O per P. ndv_subj defaults to count (refined below).
        let mut i = 0;
        while i < pos.len() {
            let p = pos[i][0];
            let (mut count, mut ndv_o, mut last_o) = (0usize, 0usize, None);
            while i < pos.len() && pos[i][0] == p {
                count += 1;
                if last_o != Some(pos[i][1]) {
                    ndv_o += 1;
                    last_o = Some(pos[i][1]);
                }
                i += 1;
            }
            stats.insert(p, PredStat { count, ndv_subj: count, ndv_obj: ndv_o });
        }
        // PSO (when built): exact distinct S per P.
        let mut i = 0;
        while i < pso.len() {
            let p = pso[i][0];
            let (mut ndv_s, mut last_s) = (0usize, None);
            while i < pso.len() && pso[i][0] == p {
                if last_s != Some(pso[i][1]) {
                    ndv_s += 1;
                    last_s = Some(pso[i][1]);
                }
                i += 1;
            }
            stats.entry(p).or_default().ndv_subj = ndv_s;
        }
        stats
    }

    /// Stats for a predicate id (for the cost-based planner), if present.
    pub fn pred_stat(&self, predicate: Id) -> Option<PredStat> {
        self.pred_stats.get(&predicate).copied()
    }

    /// Whether [`Self::pred_stat`] gives exact triple, subject and object
    /// counts for the current store. Only a fresh base with both predicate
    /// orders and no pending changes provides this guarantee.
    pub fn has_exact_pred_stats(&self) -> bool {
        !self.has_overlay() && self.exact_base_stats()
    }

    /// Like [`Self::has_exact_pred_stats`], restricted to one predicate.
    /// Pending updates to other predicates leave its counts exact.
    pub fn has_exact_pred_stat(&self, predicate: Id) -> bool {
        self.exact_base_stats() && !self.has_pending(&[None, Some(predicate), None])
    }

    fn exact_base_stats(&self) -> bool {
        #[cfg(feature = "mmap")]
        if self.reopened {
            return false;
        }
        self.has_perm(Perm::Pso)
    }

    pub fn len(&self) -> usize {
        let base = self.perms[0].len();
        match &self.overlay {
            Some(ov) => base + ov.added.len() - ov.deleted.len(),
            None => base,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether any base permutation uses block compression. Pending updates
    /// do not change the base layout. An empty raw base returns false.
    #[inline]
    pub fn is_compressed(&self) -> bool {
        self.perms.iter().any(|p| matches!(p, PermData::Compressed(_)))
    }

    /// Whether a delta-overlay of pending updates exists (i.e. updates were applied
    /// since the base was built / last compacted).
    pub fn has_overlay(&self) -> bool {
        self.overlay.is_some()
    }

    /// (sq-5lf) Strong-reference count of the `Arc`-shared base permutation
    /// indexes — i.e. how many stores currently SHARE this exact base storage. 1 for a
    /// freshly built / just-compacted store; bumps by one for each live
    /// `fork` / [`Graph::snapshot`](crate::Graph::snapshot) of it. Used to
    /// PROVE structural sharing in tests (a cheap snapshot bumps this count rather than
    /// duplicating the index memory). Two stores share a base iff this is > 1 and they
    /// were derived from the same lineage.
    pub fn base_strong_count(&self) -> usize {
        std::sync::Arc::strong_count(&self.perms)
    }

    /// Whether the store (base merged with any overlay) contains the canonical triple.
    pub fn contains(&self, t: [Id; 3]) -> bool {
        match &self.overlay {
            Some(ov) => {
                !ov.deleted.contains(&t)
                    && (ov.added.binary_search(&t).is_ok() || self.base_contains(t))
            }
            None => self.base_contains(t),
        }
    }

    /// Whether the immutable BASE (ignoring the overlay) contains the canonical triple —
    /// one binary search of the SPO permutation (always built, in every index set).
    #[inline]
    fn base_contains(&self, t: [Id; 3]) -> bool {
        self.perms[Perm::Spo as usize].count_in(t, t) > 0
    }

    /// Applies an update batch as a DELTA-OVERLAY: `deletes` first, then `inserts`
    /// (SPARQL's DELETE/INSERT order), each O(log n + batch · overlay) — instead of the
    /// O(n) rebuild. Set semantics: re-inserting a present triple and deleting an absent
    /// one are no-ops; a delete of a pending insertion simply retracts it. When the
    /// overlay nets out to nothing it is dropped entirely, so an untouched (or fully
    /// reverted) store scans with zero overhead.
    pub fn apply_delta(&mut self, inserts: &[[Id; 3]], deletes: &[[Id; 3]]) {
        if inserts.is_empty() && deletes.is_empty() {
            return;
        }
        let mut ov = self.overlay.take().unwrap_or_default();
        // Added projections retain the existing conservative reset.
        // Preserve deletion projections across inserts/no-ops: only actual tombstone
        // changes require another sort. No overlay read occurs before publication.
        ov.invalidate_added();
        let mut deleted_changed = false;
        for t in deletes {
            if let Ok(i) = ov.added.binary_search(t) {
                ov.added.remove(i); // retract a pending insertion
            } else if self.base_contains(*t) {
                deleted_changed |= ov.deleted.insert(*t);
            }
        }
        for t in inserts {
            if ov.deleted.remove(t) {
                deleted_changed = true;
                continue; // re-insert of a deleted base triple: just undelete
            }
            if self.base_contains(*t) {
                continue; // already present in the base
            }
            if let Err(i) = ov.added.binary_search(t) {
                ov.added.insert(i, *t);
            }
        }
        if deleted_changed {
            ov.invalidate_deleted();
            // Linear passes visit buckets, even after a bulk undelete.
            let capacity = ov.deleted.capacity();
            if capacity > 1024 && capacity > 4 * ov.deleted.len() {
                ov.deleted.shrink_to(2 * ov.deleted.len());
            }
        }
        self.overlay = if ov.is_empty() { None } else { Some(ov) };
    }

    /// Decodes every block-compressed permutation into its raw in-RAM form, so later
    /// scans are pure binary-search slice borrows (zero decode cost) — the LOAD-TIME
    /// DECOMPRESSION mode for an opened compressed directory: pay one full decode up
    /// front, query at exactly raw-store speed. Raw/mapped permutations are untouched.
    ///
    /// Runs on freshly built/opened stores (load-time), which are never yet forked;
    /// on a structurally SHARED store (post-`fork`) it is a no-op —
    /// decompression is an optimisation, never a correctness requirement.
    pub fn decompress_to_ram(&mut self) {
        let Some(perms) = std::sync::Arc::get_mut(&mut self.perms) else {
            return; // shared with a fork: leave the (immutable) base untouched
        };
        for slot in perms {
            if let PermData::Compressed(c) = slot {
                *slot = PermData::Owned(c.decode_all());
            }
        }
    }

    /// A structural FORK of this store: the immutable base permutation indexes and
    /// planner stats are SHARED (Arc bumps, O(1)); the pending delta-overlay is
    /// carried by value (O(overlay), bounded by the compaction policy). The fork and
    /// the original then evolve independently through [`apply_delta`](Self::apply_delta)
    /// — neither ever mutates the shared base, so existing readers are unaffected. The fork
    /// holds the directory lock of mapped permutations, like the original.
    pub(crate) fn fork(&self) -> TripleStore {
        TripleStore {
            perms: std::sync::Arc::clone(&self.perms),
            pred_stats: std::sync::Arc::clone(&self.pred_stats),
            #[cfg(feature = "mmap")]
            reopened: self.reopened,
            #[cfg(not(target_arch = "wasm32"))]
            string_blocks: Default::default(),
            overlay: self.overlay.clone(),
            #[cfg(feature = "mmap")]
            pin: self.pin.clone(),
        }
    }

    /// Number of pending overlay entries (insertions + deletions) — the input to a
    /// compaction threshold policy (a fork costs O(this); folding it costs O(n)).
    pub fn overlay_len(&self) -> usize {
        self.overlay.as_ref().map_or(0, |ov| ov.added.len() + ov.deleted.len())
    }

    /// Heap footprint of the permutation indexes, the overlay and the planner's
    /// per-predicate statistics map in bytes (for benchmarking). Each holder
    /// counts shared indexes and cached overlay projections. Memory-mapped
    /// permutations contribute 0 — their resident pages are OS page cache. The stats map
    /// is counted as capacity × (entry + 1 control byte), like `Dict`'s tables (#3115).
    pub fn heap_bytes(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        let blocks = self.string_blocks.heap_bytes();
        #[cfg(target_arch = "wasm32")]
        let blocks = 0;
        blocks + self.perms.iter().map(PermData::heap_bytes).sum::<usize>()
            + self.overlay.as_ref().map_or(0, |ov| ov.heap_bytes())
            + self.pred_stats.capacity() * (std::mem::size_of::<(Id, PredStat)>() + 1)
    }

    /// Whether this store can scan the given order. A full reader can open
    /// a compact image with only SPO, POS and OSP.
    /// Compare optional orders with the immutable SPO row count before merging
    /// any overlay. An empty base can serve every compiled order from the overlay.
    #[inline]
    pub fn has_perm(&self, perm: Perm) -> bool {
        BUILT.contains(&perm)
            && (!cfg!(feature = "mmap")
                || COMPACT.contains(&perm)
                || self.perms[perm as usize].len() == self.perms[Perm::Spo as usize].len())
    }

    /// Chooses the permutation whose sort order places all bound pattern
    /// positions as a contiguous prefix, so the matches form one range. Returns
    /// the permutation and the number of leading bound columns.
    fn choose(&self, pattern: &Pattern) -> (Perm, usize) {
        // Prefer an order where every bound position precedes every unbound one.
        let bound = |i: usize| pattern[i].is_some();
        for &perm in BUILT {
            let order = perm.order();
            // count leading bound columns
            let mut lead = 0;
            while lead < 3 && bound(order[lead]) {
                lead += 1;
            }
            // valid if all bound positions are within the leading prefix
            let total_bound = (0..3).filter(|&i| bound(i)).count();
            if lead == total_bound && self.has_perm(perm) {
                return (perm, lead);
            }
        }
        (Perm::Spo, 0)
    }

    /// Like [`choose`], but among the permutations whose sort order places every
    /// bound position as a prefix, prefers one whose first *unbound* column is
    /// `sort_col` (a position 0..3 into a canonical triple). This makes the scan
    /// output sorted by that column, enabling a merge join on it.
    fn choose_sorted(&self, pattern: &Pattern, sort_col: usize) -> (Perm, usize) {
        let bound = |i: usize| pattern[i].is_some();
        let total_bound = (0..3).filter(|&i| bound(i)).count();
        // Prefer: bound positions form the leading prefix AND column `sort_col`
        // is the first column after the prefix.
        for &perm in BUILT {
            let order = perm.order();
            let mut lead = 0;
            while lead < 3 && bound(order[lead]) {
                lead += 1;
            }
            if lead == total_bound && lead < 3 && order[lead] == sort_col && self.has_perm(perm) {
                return (perm, lead);
            }
        }
        self.choose(pattern)
    }

    fn choose_order(&self, pattern: &Pattern, sort_col: Option<usize>) -> (Perm, usize) {
        match sort_col {
            Some(c) => self.choose_sorted(pattern, c),
            None => self.choose(pattern),
        }
    }

    /// The order of the rows of [`Self::scan`] or, with a preferred sort column,
    /// [`Self::scan_sorted`].
    pub fn scan_order(&self, pattern: &Pattern, sort_col: Option<usize>) -> Perm {
        self.choose_order(pattern, sort_col).0
    }

    /// Whether pending insertions or deletions match this pattern. Uses
    /// the same order as [`Self::scan`]. A clean raw range can be borrowed.
    /// The first call after an update can sort pending changes in that order.
    pub fn has_pending(&self, pattern: &Pattern) -> bool {
        let Some(overlay) = &self.overlay else {
            return false;
        };
        let (perm, lead) = self.choose(pattern);
        let (lo, hi) = Self::bounds(pattern, perm, lead);
        !overlay.added_rows(perm, lo, hi).is_empty() || overlay.deleted_count(perm, lo, hi) != 0
    }

    /// Returns the contiguous slice of rows (in `perm` order) matching the bound
    /// prefix of the pattern, together with the chosen permutation.
    pub fn scan(&self, pattern: &Pattern) -> Scan<'_> {
        let (perm, lead) = self.choose(pattern);
        self.scan_with(pattern, perm, lead)
    }

    /// Scans choosing a permutation whose output is sorted by canonical column
    /// `sort_col` (when possible), for merge joins.
    pub fn scan_sorted(&self, pattern: &Pattern, sort_col: usize) -> Scan<'_> {
        let (perm, lead) = self.choose_sorted(pattern, sort_col);
        self.scan_with(pattern, perm, lead)
    }

    /// The matches whose id in the canonical column `col` is one of `ids`, from
    /// the first to the last, in the order of [`Self::scan_sorted`]. Only this
    /// part of the index is read. `None` if no index has them next to each other.
    pub fn scan_between(&self, pattern: &Pattern, col: usize, ids: (Id, Id)) -> Option<Scan<'_>> {
        let (perm, lo, hi) = self.bounds_between(pattern, col, ids)?;
        Some(self.scan_bounds(perm, lo, hi))
    }

    /// How many matches [`Self::scan_between`] returns, at the cost of
    /// [`Self::estimate`].
    pub fn count_between(&self, pattern: &Pattern, col: usize, ids: (Id, Id)) -> Option<usize> {
        let (perm, lo, hi) = self.bounds_between(pattern, col, ids)?;
        Some(self.count_bounds(perm, lo, hi))
    }

    fn bounds_between(
        &self,
        pattern: &Pattern,
        col: usize,
        (first, last): (Id, Id),
    ) -> Option<(Perm, [Id; 3], [Id; 3])> {
        let (perm, lead) = self.choose_sorted(pattern, col);
        let (mut lo, mut hi) = Self::bounds(pattern, perm, lead);
        if first > last || perm.order().get(lead) != Some(&col) {
            return None;
        }
        (lo[lead], hi[lead]) = (first, last);
        Some((perm, lo, hi))
    }

    /// Visit nonempty borrowed batches in the order of [`Self::scan`] or, with a
    /// preferred sort column, [`Self::scan_sorted`]. A miss never calls `visit`.
    /// Batch sizes are unspecified. Raw ranges can be borrowed whole. Compressed
    /// blocks reuse a decode buffer. Merges may sort matching deletions
    /// until the store caches the full deletion projection.
    /// Returning [`ControlFlow::Break`] stops before decoding the next block.
    pub fn scan_batches(
        &self,
        pattern: &Pattern,
        sort_col: Option<usize>,
        visit: impl FnMut(Scan<'_>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        self.scan_batches_between(pattern, sort_col, None, visit)
    }

    /// [`Self::scan_batches`] for the ids that [`Self::scan_between`] takes, in the
    /// sort column. It visits every match without `ids`, or if that function has
    /// no scan.
    pub fn scan_batches_between(
        &self,
        pattern: &Pattern,
        sort_col: Option<usize>,
        ids: Option<(Id, Id)>,
        visit: impl FnMut(Scan<'_>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let part = sort_col.zip(ids).and_then(|(col, ids)| self.bounds_between(pattern, col, ids));
        let (perm, lo, hi) = part.unwrap_or_else(|| {
            let (perm, lead) = self.choose_order(pattern, sort_col);
            let (lo, hi) = Self::bounds(pattern, perm, lead);
            (perm, lo, hi)
        });
        self.batches_with(perm, (lo, hi), visit)
    }

    /// Visit batches in exactly [`Self::scan_perm`] order. Returns `None`
    /// without calling the visitor if that scan is unavailable.
    pub fn scan_perm_batches(
        &self,
        pattern: &Pattern,
        perm: Perm,
        visit: impl FnMut(Scan<'_>) -> ControlFlow<()>,
    ) -> Option<ControlFlow<()>> {
        let lead = self.prefix_len(pattern, perm)?;
        Some(self.batches_with(perm, Self::bounds(pattern, perm, lead), visit))
    }

    fn batches_with(
        &self,
        perm: Perm,
        (lo, hi): ([Id; 3], [Id; 3]),
        mut visit: impl FnMut(Scan<'_>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        use crate::compress::BLOCK;

        let base = &self.perms[perm as usize];
        let mut emit = |rows: &[[Id; 3]]| {
            if rows.is_empty() {
                return ControlFlow::Continue(());
            }
            visit(Scan {
                rows: std::borrow::Cow::Borrowed(rows),
                perm,
            })
        };
        let Some(overlay) = &self.overlay else {
            return base.visit_range(lo, hi, emit);
        };

        let mut add = overlay.added_rows(perm, lo, hi);
        // Deletions are checked against SPO. Fresh orders share its rows,
        // but a separately opened order may lack a deleted row even if
        // its length agrees. Use an upper bound in that case.
        let known_deleted = overlay.deleted.len();
        #[cfg(feature = "mmap")]
        let known_deleted = if self.reopened && perm != Perm::Spo {
            0
        } else {
            known_deleted
        };
        if known_deleted == base.len() {
            return add.chunks(BLOCK).try_for_each(emit);
        }
        let deleted = overlay.deleted_rows(perm, lo, hi);
        let mut del = &*deleted;
        if add.is_empty() && del.is_empty() {
            return base.visit_range(lo, hi, emit);
        }
        let mut remaining = (base.len() + add.len()).saturating_sub(known_deleted);
        // Count accepted batches so a visitor break on the last batch
        // remains distinguishable from normal completion.
        let mut deliver = |rows: &[[Id; 3]]| {
            emit(rows)?;
            remaining = remaining.saturating_sub(rows.len());
            if remaining == 0 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        let mut merged = Vec::with_capacity(BLOCK);
        let flow = base.visit_range(lo, hi, |rows| {
            merge_runs(rows, &mut add, &mut del, |mut run| {
                if run.is_empty() || run.len() >= LEND_RUN {
                    deliver(&merged)?;
                    merged.clear();
                    return deliver(run);
                }
                let room = BLOCK - merged.len();
                if run.len() >= room {
                    merged.extend_from_slice(&run[..room]);
                    deliver(&merged)?;
                    merged.clear();
                    run = &run[room..];
                }
                merged.extend_from_slice(run);
                ControlFlow::Continue(())
            })?;
            deliver(&merged)?;
            merged.clear();
            ControlFlow::Continue(())
        });
        if remaining == 0 {
            return ControlFlow::Continue(());
        }
        flow?;
        add.chunks(BLOCK).try_for_each(emit)
    }

    /// (sq-7d3dj.30.4) Scans a SPECIFIC permutation `perm`, for callers that
    /// need a particular SECONDARY column order rather than just a primary sort column
    /// (e.g. the DISTINCT loose skip-scan wants the layout `[..bound.., P, J, ..]` so each
    /// `P`-block is `J`-sorted). Returns `None` when `perm` is not built (e.g. the compact
    /// index) or when the pattern's bound positions do not form a leading prefix of `perm`
    /// (so a contiguous range scan is impossible). The returned rows are identical to what
    /// `scan`/`scan_sorted` would yield had they chosen `perm` — only the choice differs.
    pub fn scan_perm(&self, pattern: &Pattern, perm: Perm) -> Option<Scan<'_>> {
        let lead = self.prefix_len(pattern, perm)?;
        Some(self.scan_with(pattern, perm, lead))
    }

    fn prefix_len(&self, pattern: &Pattern, perm: Perm) -> Option<usize> {
        if !self.has_perm(perm) {
            return None;
        }
        let order = perm.order();
        let bound = |i: usize| pattern[i].is_some();
        let total_bound = (0..3).filter(|&i| bound(i)).count();
        let mut lead = 0;
        while lead < 3 && bound(order[lead]) {
            lead += 1;
        }
        // Every bound position must be within the leading prefix, else this permutation
        // cannot answer the pattern with one contiguous range.
        (lead == total_bound).then_some(lead)
    }

    /// The inclusive [lo, hi] key bounds for a pattern's bound prefix in `perm` order.
    #[inline]
    fn bounds(pattern: &Pattern, perm: Perm, lead: usize) -> ([Id; 3], [Id; 3]) {
        let order = perm.order();
        let mut lo = [Id::MIN; 3];
        let mut hi = [Id::MAX; 3];
        for k in 0..lead {
            let v = pattern[order[k]].unwrap();
            lo[k] = v;
            hi[k] = v;
        }
        (lo, hi)
    }

    fn scan_with(&self, pattern: &Pattern, perm: Perm, lead: usize) -> Scan<'_> {
        let (lo, hi) = Self::bounds(pattern, perm, lead);
        self.scan_bounds(perm, lo, hi)
    }

    fn scan_bounds(&self, perm: Perm, lo: [Id; 3], hi: [Id; 3]) -> Scan<'_> {
        let base = self.perms[perm as usize].rows_in(lo, hi);
        let rows = match &self.overlay {
            None => base,
            Some(ov) => ov.merge(base, perm, lo, hi),
        };
        Scan { rows, perm }
    }

    /// Estimated number of matches for a pattern (the range length) — the cardinality
    /// estimate used by the greedy planner. On the base, raw modes
    /// subtract binary-search bounds; the compressed mode counts via the block directory
    /// decoding at most two boundary blocks (never the whole range).
    /// The first call after an update can sort pending changes in the chosen order.
    pub fn estimate(&self, pattern: &Pattern) -> usize {
        let (perm, lead) = self.choose(pattern);
        let (lo, hi) = Self::bounds(pattern, perm, lead);
        self.count_bounds(perm, lo, hi)
    }

    fn count_bounds(&self, perm: Perm, lo: [Id; 3], hi: [Id; 3]) -> usize {
        let base = self.perms[perm as usize].count_in(lo, hi);
        match &self.overlay {
            None => base,
            Some(ov) => {
                let (add, del) = ov.count_correction(perm, lo, hi);
                (base + add).saturating_sub(del)
            }
        }
    }
}

impl crate::Graph {
    /// Whether the default graph's dictionary and raw permutation indexes can
    /// be read without accessing mapped files or decoding compressed blocks.
    /// Named graphs and pending updates are independent of the base layout.
    pub fn has_raw_memory_indexes(&self) -> bool {
        #[cfg(feature = "mmap")]
        if self.dict().is_mapped() {
            return false;
        }
        self.store()
            .perms
            .iter()
            .all(|p| matches!(p, PermData::Owned(_)))
    }
}

/// Rows in a permutation's column order. [`TripleStore::scan`] borrows a raw
/// range or owns the decoded or merged rows. [`TripleStore::scan_batches`]
/// lends rows only for the duration of each callback, reusing scratch storage
/// for compressed blocks and overlay merges.
pub struct Scan<'a> {
    pub rows: std::borrow::Cow<'a, [[Id; 3]]>,
    pub perm: Perm,
}

impl<'a> Scan<'a> {
    /// Maps a stored row back to a canonical s,p,o triple.
    #[inline]
    pub fn to_spo(&self, row: &[Id; 3]) -> [Id; 3] {
        let order = self.perm.order();
        let mut out = [0; 3];
        out[order[0]] = row[0];
        out[order[1]] = row[1];
        out[order[2]] = row[2];
        out
    }

    /// The same rows in the order of another index.
    pub fn into_order(self, perm: Perm) -> Scan<'a> {
        if perm == self.perm {
            return self;
        }
        let order = perm.order();
        let mut rows: Vec<[Id; 3]> = self
            .rows
            .iter()
            .map(|row| {
                let spo = self.to_spo(row);
                order.map(|col| spo[col])
            })
            .collect();
        // Rows that agree in the first two columns are sorted by the third already.
        radix_sort_rows_from(&mut rows, 4);
        Scan { rows: rows.into(), perm }
    }
}

/// First index where `rows[i] >= key` comparing only the leading columns that
/// are constrained (MIN acts as -inf in unconstrained columns of `key`).
fn lower_bound(rows: &[[Id; 3]], key: &[Id; 3]) -> usize {
    rows.partition_point(|row| row < key)
}

/// First index where `rows[i] > key` (MAX acts as +inf).
fn upper_bound(rows: &[[Id; 3]], key: &[Id; 3]) -> usize {
    rows.partition_point(|row| row <= key)
}

#[cfg(test)]
#[path = "store/overlay_deleted_tests.rs"]
mod overlay_deleted_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// MANDATORY differential-fuzz equivalence gate (sq-7d3dj.17): the O(n) LSD
    /// `radix_sort_rows` used to build every permutation index MUST produce output
    /// BYTE-IDENTICAL to the comparison `sort_unstable()` it replaces, for every input.
    /// The permutations back index range lookups and merge-join order, so any divergence
    /// is a silent correctness bug — this test is the gate that forbids it.
    ///
    /// Covers the degenerate shapes the ingest path can hand the sorter: empty, single,
    /// two (ordered + reversed), all-identical rows, all-same-subject, heavy duplicates,
    /// the `Id::MAX` boundary (top key bytes = `0xFF`, exercising the no-op-pass skip on a
    /// non-constant digit), small-range ids (high bytes constant → passes skipped), and
    /// full 32-bit-range ids (every one of the 12 passes active).
    #[test]
    fn radix_sort_equiv_comparison_sort() {
        // Assert radix output == comparison-sort output on one row set, non-vacuously
        // (the reference is the exact sort the radix path replaces).
        fn check(rows: &[[Id; 3]]) {
            let mut reference = rows.to_vec();
            reference.sort_unstable();
            let mut radixed = rows.to_vec();
            radix_sort_rows(&mut radixed);
            assert_eq!(radixed, reference, "radix diverged from sort_unstable for {rows:?}");
        }

        // Fixed degenerate + boundary shapes.
        check(&[]);
        check(&[[7, 7, 7]]);
        check(&[[1, 2, 3], [1, 2, 3]]); // duplicate pair
        check(&[[2, 0, 0], [1, 0, 0]]); // reversed pair (col-0 tiebreak)
        check(&[[9; 3]; 64]); // all identical
        check(&[[5, 1, 9], [5, 3, 2], [5, 2, 2], [5, 2, 1]]); // all-same-subject
        check(&[
            [Id::MAX, Id::MAX, Id::MAX],
            [0, 0, 0],
            [Id::MAX, 0, Id::MAX],
            [0, Id::MAX, 0],
            [Id::MAX, Id::MAX, 0],
            [1, Id::MAX, Id::MAX],
        ]); // max-id boundary, high bytes 0xFF but non-constant

        // Randomized sets across several id-range regimes (some keep high key bytes
        // constant → passes skipped; the full-range regime activates all 12 passes).
        let mut st = 0x9E3779B9u32;
        let mut rng = || {
            st ^= st << 13;
            st ^= st >> 17;
            st ^= st << 5;
            st
        };
        // Each regime alone picks the passes that run, so short sets suffice under Miri.
        let (sets, max) = if cfg!(miri) { (3, 200) } else { (40, 3000) };
        for regime in 0..4 {
            for _ in 0..sets {
                let n = (rng() % max) as usize;
                let mut rows: Vec<[Id; 3]> = Vec::with_capacity(n);
                for _ in 0..n {
                    // Three raw draws, then shape per regime: tiny (byte 0 only), two low
                    // bytes, ragged per-column widths, or the full 32-bit range.
                    let (a, b, c) = (rng(), rng(), rng());
                    let cell = |raw: u32, bits: u32| match regime {
                        0 => 1 + raw % 16,
                        1 => 1 + raw % 60_000,
                        2 => raw & ((1u32 << bits) - 1).max(1),
                        _ => raw,
                    };
                    rows.push([cell(a, 20), cell(b, 12), cell(c, 28)]);
                }
                // Salt in exact duplicates + a boundary row so ties + max-id are exercised.
                if !rows.is_empty() {
                    rows.push(rows[rows.len() / 2]);
                    rows.push([Id::MAX, Id::MAX, Id::MAX]);
                    rows.push([0, 0, 0]);
                }
                check(&rows);
            }
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn permutation_path_changes_at_serial_cutoff() {
        PERM_PATHS.with(|paths| paths.set((0, 0)));
        for (n, expected) in [(3071, (1, 0)), (3072, (1, 1))] {
            let store = TripleStore::from_triples((0..n).map(|i| [i, 2, 3]).collect());
            assert_eq!(store.len(), n as usize);
            PERM_PATHS.with(|paths| assert_eq!(paths.get(), expected));
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_radix_stable_across_uneven_chunks() {
        // The second column records input order. Equal leading keys must
        // retain that order even when a worker owns only part of a tie.
        let mut state = 0x1234_abcd_u32;
        let many = if cfg!(miri) { 515 } else { 4099 }; // Still three chunks.
        for (n, mask) in [
            (0, 0),
            (1, 7),
            (many, 0),
            (many, 7),
            (many, 0xff00_00ff),
            (many, u32::MAX),
        ] {
            let mut rows: Vec<_> = (0..n)
                .map(|i| {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    [if i % 3 == 0 { mask } else { state & mask }, i, !state]
                })
                .collect();
            let mut expected = rows.clone();
            let mut scratch = vec![[0; 3]; rows.len()];
            radix_sort_rows_by_col0(&mut expected);
            parallel_radix_sort(&mut rows, &mut scratch, &[RadixKey::Bytes(mask)], 257);
            assert_eq!(rows, expected, "leading column, mask {mask:x}");
            rows.reverse();
            radix_sort_rows(&mut expected);
            let keys = [Id::MAX; 3].map(RadixKey::Bytes);
            parallel_radix_sort(&mut rows, &mut scratch, &keys, 513);
            assert_eq!(rows, expected, "all columns, mask {mask:x}");
        }
    }

    #[cfg(feature = "parallel")]
    thread_local! {
        static REQUIRE_RADIX_HELPER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    // In the idle-pool tests, make two chunks rendezvous so a real worker
    // steals work even if the OS initially schedules only the caller.
    #[cfg(feature = "parallel")]
    pub(super) fn radix_rendezvous(n: usize) -> impl Fn(usize) {
        let rendezvous = (REQUIRE_RADIX_HELPER.get() && n > 1).then(|| std::sync::Barrier::new(2));
        move |i| {
            if let Some(barrier) = &rendezvous {
                if i == 0 || i + 1 == n {
                    barrier.wait();
                }
            }
        }
    }

    #[cfg(feature = "parallel")]
    fn reference_permutation(triples: &[[Id; 3]], perm: Perm) -> Vec<[Id; 3]> {
        let [a, b, c] = perm.order();
        let mut expected: Vec<_> = triples.iter().map(|t| [t[a], t[b], t[c]]).collect();
        expected.sort_unstable();
        expected.dedup();
        expected
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn radix_chunks_keep_one_job_on_the_caller() {
        // Outside the pool only inline work can run on this thread.
        let caller = std::thread::current().id();
        for n in [0, 1, 12, 13] {
            let rows: Vec<_> = (0..n).map(|i| [i, 0, 0]).collect();
            let mut parts = vec![(0, false); rows.len().div_ceil(4)];
            radix_chunks(&rows, 4, parts.iter_mut(), |i, chunk, part| {
                assert_eq!(chunk[0][0] as usize, i * 4);
                *part = (chunk.len(), std::thread::current().id() == caller);
            });
            assert_eq!(parts.iter().map(|p| p.0).sum::<usize>(), rows.len());
            assert_eq!(parts.iter().filter(|p| p.1).count(), usize::from(n != 0));
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn shared_radix_skips_constant_bytes_and_keeps_tail_differences() {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(8)
            .build()
            .unwrap();
        pool.install(|| {
            let n = 262_145usize;
            let len = radix_chunk_len(n).unwrap();
            assert_eq!(n.div_ceil(len), 8);
            assert!(radix_chunk_len(262_143).is_none());

            REQUIRE_RADIX_HELPER.set(true);
            for diff in [[0; 3], [0x8000_0000, 0, 1], [0, 0x0100_0100, Id::MAX]] {
                let mut rows = vec![[Id::MAX; 3]; 1025];
                // The last chunk has one row. Comparing only to the first
                // row of each local chunk would miss every differing byte.
                rows[1024] = diff.map(|x| !x);
                let masks = varying_bytes(&rows, 256).unwrap();
                assert_eq!(masks, diff);
                let mut expected = rows.clone();
                expected.sort_unstable();
                let mut scratch = Vec::new();
                parallel_radix_sort(&mut rows, &mut scratch, &masks.map(RadixKey::Bytes), 256);
                assert_eq!(rows, expected);
                assert_eq!(scratch.is_empty(), diff == [0; 3]);
            }
            REQUIRE_RADIX_HELPER.set(false);
        });
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn predicate_ranks_require_a_lossless_digit_across_all_chunks() {
        let check = |ids: Vec<Id>, len, ranked| {
            let mask = ids.iter().fold(0, |m, id| m | (id ^ ids[0]));
            let mut rows: Vec<_> = ids
                .iter()
                .enumerate()
                .map(|(i, &id)| [i as Id % 5, id, i as Id % 11])
                .collect();
            let mut expected = rows.clone();
            expected.sort_unstable();
            let keys = radix_keys(&rows, len, [Id::MAX, mask, Id::MAX]);
            assert_eq!(matches!(keys[1], RadixKey::Ranks(_)), ranked);
            parallel_radix_sort(&mut rows, &mut Vec::new(), &keys, len);
            assert_eq!(rows, expected);
        };
        // Full IDs order differently from their low bits. Exercise every
        // rank, including zero, and repeat keys across uneven chunks.
        let id = |i: Id| i.wrapping_mul(0x9e37_79b9);
        let many = if cfg!(miri) { 1027 } else { 4099 };
        check((0..many).map(|i| id(i % 256)).collect(), 513, true);
        check(vec![Id::MAX, 0, 1, Id::MAX, 0], 2, true);
        check(vec![1, 3, 7], 2, false);
        check(vec![9; 5], 2, false);
        check(vec![1, 2, 1, 2, 0x10001], 2, false);
        // Overflow within a chunk and across individually eligible chunks.
        for len in [513, 129] {
            check((0..300).map(id).collect(), len, false);
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn sorted_runs_compact_into_radix_scratch_in_input_order() {
        let rows: Vec<_> = (0..37).map(|i| [i / 8, i / 4, i % 4]).collect();
        let check = |mut input: Vec<[Id; 3]>, len| {
            let mut expected = input.clone();
            expected.dedup();
            let mut scratch = if expected.len() == 1 {
                Vec::new()
            } else {
                vec![[Id::MAX; 3]; input.len()]
            };
            let original = input.as_ptr();
            let target = scratch.as_ptr();
            let copy = expected.len() > 1 && expected.len() < input.len();
            parallel_dedup(&mut input, &mut scratch, len);
            assert_eq!(input, expected);
            assert_eq!(input.as_ptr(), if copy { target } else { original });
        };
        let lens: &[usize] = if cfg!(miri) {
            &[2, 12]
        } else {
            &[1, 2, 7, 12, 37, 38]
        };
        for &len in lens {
            check(rows.clone(), len);
            check(vec![rows[0]; rows.len()], len);
            let mut long_run = rows.clone();
            long_run[1..36].fill(rows[1]);
            check(long_run, len);
            for i in 1..rows.len() {
                let mut repeated = rows.clone();
                repeated[i] = repeated[i - 1];
                check(repeated, len);
            }
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    #[cfg_attr(miri, ignore = "too many rows; smaller radix tests cover the jobs")]
    fn grouped_permutations_match_waves_and_decline_skew() {
        let (narrow, wide) = radix_test_pools();
        let n = 275_103; // A fixed sampling stride would miss the interleaved subject.
        let id = |i: Id| i.wrapping_mul(0x9e37_79b9);
        let full = BUILT.contains(&Perm::Sop);
        for (subjects, objects, predicates, hot_every, expected_sorts) in [
            // Both pairs, skewed objects, rank overflow.
            (2501, 2053, 256, None, 4),
            (400_009, 2, 37, None, 5),
            (2501, 2053, 257, None, 6),
            // Balanced high-degree subjects need radix sorting. Equally
            // large object groups only need a linear predicate partition.
            (40, 400_009, 17, None, 7),
            (400_009, 40, 17, None, 4),
            // Obvious subject skew skips the preliminary sort, including
            // a catalog membership interleaved with per-item metadata.
            (400_009, 400_009, 37, Some(4), 6),
            (2, 400_009, 37, None, 6),
            // A smaller run at the start still trips the sorted check.
            (400_009, 400_009, 37, Some(26), 7),
            // Deduplication drops this build below the parallel threshold.
            (257, 3, 7, None, 1),
        ] {
            let mut state = 47_u32;
            let mut next = |bound| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 8) % bound
            };
            let mut rows: Vec<_> = (0..n)
                .map(|_| [id(next(subjects)), id(next(predicates)), id(next(objects))])
                .collect();
            if let Some(stride) = hot_every {
                for row in rows.iter_mut().skip(1).step_by(stride) {
                    row[0] = 0;
                }
            }
            rows.extend_from_within(..5003);
            let reference = narrow.install(|| TripleStore::from_triples(rows.clone()));
            let store = wide.install(|| {
                PARALLEL_RADIX_SORTS.set(0);
                let store = TripleStore::from_triples(rows);
                let sorts = if full || expected_sorts == 1 {
                    expected_sorts
                } else {
                    BUILT.len()
                };
                assert_eq!(
                    PARALLEL_RADIX_SORTS.get(),
                    sorts,
                    "{subjects} subjects, {hot_every:?}"
                );
                store
            });
            assert_eq!(store.pred_stats, reference.pred_stats);
            for &perm in BUILT {
                let PermData::Owned(rows) = &store.perms[perm as usize] else {
                    panic!("missing {perm:?}");
                };
                assert_eq!(rows.capacity(), reference.len());
                assert!(
                    rows == reference.perms[perm as usize].as_slice(),
                    "{perm:?}"
                );
            }
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn chunked_predicate_stats_match_serial_runs() {
        let triples: Vec<_> = (0..517)
            .map(|i| [i % 3, if i < 401 { 0 } else { i % 11 }, i / 7])
            .chain([[0, Id::MAX - 1, 0], [0, Id::MAX, 0], [Id::MAX; 3]])
            .collect();
        let mut perms = std::array::from_fn(|_| PermData::default());
        perms[Perm::Pos as usize] = PermData::Owned(reference_permutation(&triples, Perm::Pos));
        for compact in [true, false] {
            if !compact {
                perms[Perm::Pso as usize] =
                    PermData::Owned(reference_permutation(&triples, Perm::Pso));
            }
            let expected = TripleStore::compute_pred_stats(&perms);
            for len in [1, 2, 5, 11, 53, 257, 512] {
                let got = parallel_pred_stats(&perms, len).expect("few predicates");
                assert_eq!(got, expected, "chunk {len}, compact={compact}");
                assert_eq!(got.capacity(), expected.capacity());
            }
        }

        if cfg!(miri) {
            return; // The last check needs too many rows to interpret.
        }
        // The first chunk fits. A dense tail must discard all partial counts.
        let many: Vec<_> = (0u32..262_144)
            .map(|i| [i, i.saturating_sub(261_120), i])
            .collect();
        for perm in [Perm::Pos, Perm::Pso] {
            perms[perm as usize] = PermData::Owned(reference_permutation(&many, perm));
        }
        assert!(parallel_pred_stats(&perms, 32_768).is_none());
        assert_eq!(
            TripleStore::build_pred_stats(&perms),
            TripleStore::compute_pred_stats(&perms)
        );
    }

    #[cfg(feature = "parallel")]
    fn radix_test_pools() -> (rayon::ThreadPool, rayon::ThreadPool) {
        let pool = |threads| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .start_handler(move |_| REQUIRE_RADIX_HELPER.set(threads == 4))
                .build()
                .unwrap()
        };
        (pool(2), pool(4))
    }

    #[cfg(feature = "parallel")]
    fn radix_test_triples(n: usize, distinct: usize, predicates: Id) -> Vec<[Id; 3]> {
        let mut triples = Vec::with_capacity(2 * n);
        let stride = if predicates == 7 { 1 } else { 0x1100_00ff };
        for i in (0..n).rev() {
            let id = (i % distinct) as Id;
            let p = (id % predicates).wrapping_mul(stride);
            triples.push([id % 257, p, id.wrapping_mul(0x9e37_79b9)]);
        }
        triples.extend_from_within(..101);
        triples
    }

    #[cfg(feature = "parallel")]
    #[test]
    #[cfg_attr(miri, ignore = "too many rows; smaller radix tests cover the jobs")]
    fn large_build_matches_wave_build_including_dedup_and_fallback() {
        let (narrow, wide) = radix_test_pools();
        let n = 262_147;
        assert!(narrow.install(|| radix_chunk_len(n)).is_none());
        assert!(wide.install(|| radix_chunk_len(3072)).is_none());
        assert!(wide.install(|| radix_chunk_len(n)).is_some());

        // Both inputs start large. Only the first stays large after dedup.
        for distinct in [n, 4099] {
            let triples = radix_test_triples(n, distinct, 7);
            let reference = narrow.install(|| TripleStore::from_triples(triples.clone()));
            let store = wide.install(|| TripleStore::from_triples(triples));
            assert_eq!(store.len(), distinct);
            for &perm in BUILT {
                let PermData::Owned(rows) = &store.perms[perm as usize] else {
                    panic!("missing {perm:?} index");
                };
                assert_eq!(
                    rows.capacity(),
                    distinct,
                    "{perm:?} retained scratch capacity"
                );
                assert!(
                    rows == reference.perms[perm as usize].as_slice(),
                    "{perm:?} differs"
                );
            }
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    #[cfg_attr(miri, ignore = "too many rows; smaller radix tests cover the jobs")]
    fn large_build_uses_parallel_radix_and_matches_comparison_sort() {
        let (narrow, wide) = radix_test_pools();
        // Exercise both dispatches: the SPO sort sees the full input,
        // while the derived sorts see only the distinct rows.
        for (n, distinct, sorts, predicates) in [
            (262_144, 262_144, BUILT.len(), 7),
            (262_144, 262_144, BUILT.len(), 256),
            (262_147, 4099, 1, 257),
            (262_147, 4099, 1, 7),
            (3072, 3072, 0, 7),
        ] {
            let triples = radix_test_triples(n, distinct, predicates);
            let build = |pool: &rayon::ThreadPool, compressed: bool, expected_sorts| {
                pool.install(|| {
                    PARALLEL_RADIX_SORTS.set(0);
                    PARALLEL_STATS.set(false);
                    RANKED_PASSES.set(0);
                    let store = if compressed {
                        TripleStore::from_triples_compressed(triples.clone())
                    } else {
                        TripleStore::from_triples(triples.clone())
                    };
                    assert_eq!(
                        PARALLEL_RADIX_SORTS.get(),
                        expected_sorts,
                        "{distinct} distinct rows, compressed={compressed}"
                    );
                    assert_eq!(store.len(), distinct);
                    let full = expected_sorts == BUILT.len();
                    assert_eq!(PARALLEL_STATS.get(), full);
                    // SPO, POS and also PSO on the full index.
                    let ranked = if full && predicates == 256 {
                        2 + usize::from(BUILT.contains(&Perm::Pso))
                    } else {
                        0
                    };
                    assert_eq!(RANKED_PASSES.get(), ranked);
                    store
                })
            };
            let outside = TripleStore::from_triples(triples.clone());
            let wave = build(&narrow, false, 0);
            let raw = build(&wide, false, sorts);
            for &perm in BUILT {
                let rows = raw.perms[perm as usize].as_slice();
                assert!(rows.is_sorted(), "unsorted {perm:?}");
            }
            let compressed = build(&wide, true, sorts);
            assert_eq!(*raw.pred_stats, TripleStore::compute_pred_stats(&raw.perms));
            assert_eq!(compressed.pred_stats, raw.pred_stats);
            // Model a second build picked up while this worker is waiting.
            // Even with idle helpers, it must finish without splitting a pass.
            let nested = wide.install(|| PERM_BUILD.with_borrow_mut(|_| build(&wide, false, 0)));
            for &perm in BUILT {
                let expected = reference_permutation(&triples, perm);
                let i = perm as usize;
                let PermData::Owned(rows) = &raw.perms[i] else {
                    panic!("missing {perm:?} index");
                };
                assert_eq!(
                    rows.capacity(),
                    distinct,
                    "{perm:?} retained scratch capacity"
                );
                assert!(rows == &expected, "raw {perm:?} differs");
                assert!(
                    outside.perms[i].as_slice() == expected,
                    "outside {perm:?} differs"
                );
                assert!(
                    wave.perms[i].as_slice() == expected,
                    "wave {perm:?} differs"
                );
                assert!(
                    nested.perms[i].as_slice() == expected,
                    "nested {perm:?} differs"
                );
                assert!(matches!(compressed.perms[i], PermData::Compressed(_)));
                let decoded = compressed.perms[i].rows_in([Id::MIN; 3], [Id::MAX; 3]);
                assert!(decoded == expected, "compressed {perm:?} differs");
            }
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    #[cfg_attr(miri, ignore = "too many rows; smaller radix tests cover the jobs")]
    fn concurrent_builds_use_waves_when_all_workers_are_busy() {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap();
        let barrier = std::sync::Barrier::new(4);
        let mut input: Vec<_> = (1..=307_201_u32)
            .rev()
            .map(|i| [i % 155, i % 41, i.wrapping_mul(0x9e37_79b9)])
            .collect();
        let distinct = input.len();
        input.extend_from_within(..101);
        let builds = pool.broadcast(|ctx| {
            let triples = input.clone();
            let compressed = ctx.index().is_multiple_of(2);
            PARALLEL_RADIX_SORTS.set(0);
            // Hold early finishers until every worker has built its own store.
            barrier.wait();
            let result = std::panic::catch_unwind(|| {
                if compressed {
                    TripleStore::from_triples_compressed(triples)
                } else {
                    TripleStore::from_triples(triples)
                }
            });
            barrier.wait();
            (PARALLEL_RADIX_SORTS.get(), result.unwrap())
        });
        for (sorts, store) in &builds {
            assert_eq!(*sorts, 0, "a busy pool split a radix pass");
            assert_eq!(store.len(), distinct);
        }
        for &perm in BUILT {
            let expected = reference_permutation(&input, perm);
            for (_, store) in &builds {
                let rows = store.perms[perm as usize].rows_in([Id::MIN; 3], [Id::MAX; 3]);
                assert!(rows == expected, "concurrent {perm:?} differs");
            }
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    #[cfg_attr(miri, ignore = "too many rows; smaller radix tests cover the jobs")]
    fn large_build_on_small_worker_stacks() {
        check_concurrent_builds(4, 262_147);
        check_concurrent_builds(22, 750_001);
    }

    #[cfg(feature = "parallel")]
    fn check_concurrent_builds(workers: usize, n: Id) {
        // Unoptimized Rayon iterator frames need more room, and MSVC debug
        // frames are larger still. Both stay far below the default 2 MiB.
        let stack_kib = match (cfg!(windows), cfg!(debug_assertions)) {
            (true, true) => 128,
            (true, false) => 64,
            (false, true) => 48,
            (false, false) => 24,
        };
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .stack_size(stack_kib * 1024)
            .build()
            .unwrap();
        let triples: Vec<_> = (0..n).rev().map(|i| [i, i % 7, i % 257]).collect();
        let store = pool.install(|| {
            PARALLEL_RADIX_SORTS.set(0);
            REQUIRE_RADIX_HELPER.set(true);
            let store = TripleStore::from_triples(triples.clone());
            REQUIRE_RADIX_HELPER.set(false);
            assert_eq!(PARALLEL_RADIX_SORTS.get(), BUILT.len());
            store
        });
        assert_eq!(store.len(), n as usize);
        assert!(store.contains([0, 0, 0]));

        // Queue independent builds together. A worker waiting for
        // a stolen chunk can pick up another caller's build on the same stack,
        // so one stack may hold up to one build per caller. Size the shared
        // pool for that nesting; the single build above keeps the tight bound.
        let callers = 8;
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .stack_size(stack_kib * 1024 * callers)
            .build()
            .unwrap();
        let start = std::sync::Barrier::new(callers);
        std::thread::scope(|scope| {
            for _ in 0..callers {
                scope.spawn(|| {
                    let input = triples.clone();
                    start.wait();
                    let built = pool.install(|| TripleStore::from_triples(input));
                    for &perm in BUILT {
                        let i = perm as usize;
                        assert!(
                            built.perms[i].as_slice() == store.perms[i].as_slice(),
                            "concurrent {perm:?} differs"
                        );
                    }
                });
            }
        });
    }

    /// End-to-end build equivalence: each BUILT permutation of a radix-built store must
    /// equal the reference the comparison sort would produce — deduped SPO triples,
    /// column-permuted, `sort_unstable()`ed. Proves the wiring in `build_raw_perms`, not
    /// just the sort primitive, and is non-vacuous (the reference is computed independently
    /// of the store). Runs across both index sets (`compact-index` builds three perms).
    #[test]
    fn from_triples_perms_match_reference_sort() {
        // Under Miri, only the parallel side: the random builds below are all serial there.
        for n in [SERIAL_PERM_ROWS - 1, SERIAL_PERM_ROWS].into_iter().skip(usize::from(cfg!(miri))) {
            let triples: Vec<[Id; 3]> = (0..n as Id)
                .rev()
                .map(|i| [i, i % 17, i % 257])
                .collect();
            let store = TripleStore::from_triples(triples.clone());
            assert_eq!(store.len(), n, "boundary input must remain unique after dedup");
            for &perm in BUILT {
                let order = perm.order();
                let mut want: Vec<_> = triples
                    .iter()
                    .map(|t| [t[order[0]], t[order[1]], t[order[2]]])
                    .collect();
                want.sort_unstable();
                assert_eq!(store.perms[perm as usize].as_slice(), want, "boundary {n}, {perm:?}");
            }
        }
        let mut st = 0xC0FFEEu32;
        let mut rng = || {
            st ^= st << 13;
            st ^= st >> 17;
            st ^= st << 5;
            st
        };
        let (builds, spread) = if cfg!(miri) { (2, 100) } else { (8, 4000) };
        for _ in 0..builds {
            let n = 500 + (rng() % spread) as usize;
            let mut triples: Vec<[Id; 3]> = Vec::with_capacity(n);
            for _ in 0..n {
                triples.push([1 + rng() % 300, 1 + rng() % 20, 1 + rng() % 1500]);
            }
            // Reference deduped SPO set (independent of the store under test).
            let mut deduped = triples.clone();
            deduped.sort_unstable();
            deduped.dedup();

            let store = TripleStore::from_triples(triples);
            for &perm in BUILT {
                let order = perm.order();
                let mut want: Vec<[Id; 3]> = deduped
                    .iter()
                    .map(|t| [t[order[0]], t[order[1]], t[order[2]]])
                    .collect();
                want.sort_unstable();
                let got = store.perms[perm as usize].as_slice();
                assert_eq!(got, &want[..], "permutation {perm:?} differs from the comparison-sort reference");
            }
        }
    }

    /// [sq-dzfzq] The reference build the DERIVED build replaced: every BUILT
    /// permutation mapped from the raw input and sorted+deduped INDEPENDENTLY with the full
    /// 12-digit radix (the sq-7d3dj.31 concurrent-N body). Kept test-only as the differential
    /// oracle for `derived_perms_match_radix_all_build` and as the "A" arm of
    /// `measure_derived_vs_radix_all_build`.
    fn build_raw_perms_radix_all(triples: &[[Id; 3]]) -> Vec<(Perm, Vec<[Id; 3]>)> {
        let build = |p: Perm| {
            let order = p.order();
            let mut v: Vec<[Id; 3]> =
                triples.iter().map(|t| [t[order[0]], t[order[1]], t[order[2]]]).collect();
            radix_sort_rows(&mut v);
            v.dedup();
            v.shrink_to_fit();
            (p, v)
        };
        // Mirrors the replaced body's OWN concurrency, so the A/B compares schedules and not
        // merely work: rayon when `parallel` is on, sequential otherwise.
        #[cfg(feature = "parallel")]
        {
            BUILT.par_iter().map(|&p| build(p)).collect()
        }
        #[cfg(not(feature = "parallel"))]
        {
            BUILT.iter().map(|&p| build(p)).collect()
        }
    }

    /// [sq-dzfzq] The derivability invariant `derive_perm` rests on, checked for the
    /// plan AS SHIPPED: for every `(src, dst)` pair, deleting `dst`'s LEADING column from
    /// `src`'s column order must leave `dst`'s two trailing columns in that order — that is
    /// exactly the condition under which a stable sort of the re-mapped rows by `dst`'s leading
    /// column alone lands in full `dst` lexicographic order.
    ///
    /// Also pins the two properties that make the plan a valid *schedule*: every source is
    /// already materialised when its wave runs (SPO, or a destination of an earlier wave), and
    /// the plan produces each non-SPO BUILT permutation exactly once and nothing else.
    /// Non-vacuous: swap either column of a pair and the first assertion fails.
    #[test]
    fn derive_plan_pairs_are_derivable() {
        let mut have: Vec<Perm> = vec![Perm::Spo];
        for wave in DERIVE_PLAN {
            for &(src, dst) in wave.iter() {
                assert!(have.contains(&src), "{src:?} is not materialised before it is used to derive {dst:?}");
                let (so, dor) = (src.order(), dst.order());
                let rest: Vec<usize> = so.iter().copied().filter(|&c| c != dor[0]).collect();
                assert_eq!(rest, dor[1..], "{dst:?} is NOT derivable from {src:?} by a stable sort on its leading column");
            }
            // Destinations only become available to the NEXT wave.
            for &(_, dst) in wave.iter() {
                assert!(!have.contains(&dst), "{dst:?} is derived twice");
                have.push(dst);
            }
        }
        have.sort_unstable_by_key(|p| *p as usize);
        let mut want: Vec<Perm> = BUILT.to_vec();
        want.sort_unstable_by_key(|p| *p as usize);
        assert_eq!(have, want, "the derivation plan must produce exactly the BUILT set");
    }

    /// [sq-dzfzq] RESULT-EQUIVALENCE of the derived build: every BUILT permutation of
    /// a derived-built store must be BYTE-IDENTICAL to the independent full-radix sort+dedup of
    /// the same input (`build_raw_perms_radix_all` — the body the derived build replaced).
    /// Complements `from_triples_perms_match_reference_sort` (which compares against
    /// `sort_unstable`): this one pins the specific *replacement* claim.
    ///
    /// The corpora deliberately span the shapes the single-column stable sort could get wrong:
    /// a constant leading column (no radix pass runs at all), a leading column that spans more
    /// than one byte (multiple passes, so stability across passes matters), heavy duplicates,
    /// and the id-space boundaries.
    #[test]
    fn derived_perms_match_radix_all_build() {
        // Under Miri, `from_triples_perms_match_reference_sort` builds at this limit.
        let boundary: &[usize] = if cfg!(miri) { &[] } else { &[SERIAL_PERM_ROWS - 1, SERIAL_PERM_ROWS] };
        for &n in boundary {
            let triples: Vec<[Id; 3]> = (0..n as Id)
                .rev()
                .map(|i| [i, i % 17, i % 257])
                .collect();
            let want = build_raw_perms_radix_all(&triples);
            let store = TripleStore::from_triples(triples);
            assert_eq!(store.len(), n, "boundary input must remain unique after dedup");
            for (perm, rows) in want {
                assert_eq!(store.perms[perm as usize].as_slice(), rows, "boundary {n}, {perm:?}");
            }
        }
        let mut st = 0x5EEDBEEFu32;
        let mut rng = || {
            st ^= st << 13;
            st ^= st >> 17;
            st ^= st << 5;
            st
        };
        // (subject span, predicate span, object span) — 1 means a CONSTANT column.
        let shapes: [(u32, u32, u32); 6] = [
            (1, 1, 1),          // every column constant: no radix pass executes anywhere
            (1, 7, 100_000),    // constant subject, wide multi-byte object
            (300, 1, 300),      // constant predicate
            (100_000, 5, 3),    // wide subject, tiny object -> heavy duplicates
            (40, 40, 40),       // all sub-byte: exactly one pass per derivation
            (3_000_000, 900, 5_000_000), // all multi-byte
        ];
        for (si, pi, oi) in shapes {
            // Under Miri only the small sizes: the edge cases are all in them (sq-0s15k).
            let sizes: &[usize] = if cfg!(miri) {
                &[0, 1, 2, 97]
            } else {
                &[0, 1, 2, 997, 6_000]
            };
            for &n in sizes {
                let mut triples: Vec<[Id; 3]> = (0..n)
                    .map(|_| [1 + rng() % si, 1 + rng() % pi, 1 + rng() % oi])
                    .collect();
                if n > 2 {
                    // Exact duplicates and both id-space boundaries.
                    triples.push(triples[n / 2]);
                    triples.push([Id::MAX, Id::MAX, Id::MAX]);
                    triples.push([0, 0, 0]);
                    triples.push([Id::MAX, 0, Id::MAX]);
                }
                let want = build_raw_perms_radix_all(&triples);
                let store = TripleStore::from_triples(triples);
                for (perm, want_rows) in want {
                    assert_eq!(
                        store.perms[perm as usize].as_slice(),
                        &want_rows[..],
                        "derived {perm:?} differs from the independent full-radix build (shape {si}/{pi}/{oi}, n={n})"
                    );
                }
            }
        }
    }

    /// [sq-dzfzq] NON-CANONICAL work-box A/B for the derived permutation build —
    /// the measure-first half of the bead. `#[ignore]`d: it times, so it must never run in the
    /// normal test lane, and its numbers belong to whatever box ran it. Run explicitly:
    ///
    /// ```text
    /// cargo test -p sparq-core --release measure_derived_vs_radix_all_build -- --ignored --nocapture
    /// ```
    ///
    /// The interesting axis is THREADS vs PERMUTATIONS (see `build_raw_perms`), so sweep it:
    /// vary `RAYON_NUM_THREADS`, and add `--no-default-features` (no threads) and/or
    /// `--features compact-index` (three permutations) to move the other end.
    ///
    /// Arm A is `build_raw_perms_radix_all` — the sq-7d3dj.31 body INCLUDING its own rayon
    /// fan-out, so this is a schedule-level comparison, not just a work-count one. Arm B is the
    /// shipped [`TripleStore::build_raw_perms`]. The arms are interleaved and repeated so slow
    /// drift cancels, and the input clone arm B consumes is taken OUTSIDE its timer (arm A
    /// clones per permutation inside its own). No number is asserted — the gate is
    /// `derived_perms_match_radix_all_build`; this only reports.
    #[test]
    #[ignore = "timing measurement; non-canonical, run explicitly"]
    fn measure_derived_vs_radix_all_build() {
        use std::time::{Duration, Instant};

        // Two scales, on a shape with realistic RDF skew (few predicates, many objects).
        for n in [200_000usize, 2_000_000] {
            let mut st = 0xA5A5_1234u32;
            let mut rng = || {
                st ^= st << 13;
                st ^= st >> 17;
                st ^= st << 5;
                st
            };
            let triples: Vec<[Id; 3]> = (0..n)
                .map(|_| [1 + rng() % (n as u32 / 8).max(2), 1 + rng() % 60, 1 + rng() % (n as u32 / 2).max(2)])
                .collect();

            let (mut a, mut b) = (Duration::ZERO, Duration::ZERO);
            for _ in 0..3 {
                let t = Instant::now();
                let ra = build_raw_perms_radix_all(&triples);
                a += t.elapsed();

                let input = triples.clone();
                let t = Instant::now();
                let got = TripleStore::build_raw_perms(input);
                b += t.elapsed();

                // Keep both arms alive across the timing loop AND re-check equivalence here, so
                // the measurement can never report a speedup for a wrong answer.
                for (perm, want) in &ra {
                    assert_eq!(got[*perm as usize].as_slice(), &want[..], "{perm:?} differs between the two arms");
                }
            }
            println!(
                "sq-dzfzq build A/B (NON-canonical work-box) n={}: radix-all {:?} vs derived {:?} -> {:.2}x",
                n,
                a,
                b,
                a.as_secs_f64() / b.as_secs_f64()
            );
        }
    }

    pub(super) fn assert_scan_batches(
        store: &TripleStore,
        pattern: &Pattern,
        sort: Option<usize>,
        perm: Perm,
        expected: &[[Id; 3]],
    ) {
        let mut rows = Vec::new();
        let flow = store.scan_batches(pattern, sort, |batch| {
            assert!(!batch.rows.is_empty());
            assert_eq!(batch.perm, perm);
            rows.extend_from_slice(&batch.rows);
            ControlFlow::Continue(())
        });
        assert!(flow.is_continue());
        assert_eq!(rows, expected, "{pattern:?} sorted by {sort:?}");
    }

    fn assert_full_scan_batches(store: &TripleStore, expected: &[[Id; 3]]) {
        assert_scan_batches(store, &[None; 3], None, Perm::Spo, expected);
    }

    #[test]
    fn scan_batches_stop_decoding_on_break_even_with_a_deleted_prefix() {
        use crate::compress::{BLOCK, DECODED_BLOCKS};

        let base: Vec<_> = (1..=1000).map(|s| [s, 1, 0]).collect();
        let mut store = TripleStore::from_triples_compressed(base.clone());
        let check = |store: &TripleStore, expected: &[[Id; 3]]| {
            // Building the store and applying a delta can also decode blocks.
            DECODED_BLOCKS.set(0);
            let flow = store.scan_batches(&[None; 3], None, |batch| {
                assert_eq!(*batch.rows, expected[..BLOCK]);
                ControlFlow::Break(())
            });
            assert!(flow.is_break());
            assert_eq!(DECODED_BLOCKS.get(), 1);

            DECODED_BLOCKS.set(0);
            assert_full_scan_batches(store, expected);
            assert_eq!(DECODED_BLOCKS.get(), base.len().div_ceil(BLOCK));
        };
        check(&store, &base);

        // The second subject establishes that every new object for the first
        // subject can be emitted, even though both base rows are deleted.
        let mut replacements: Vec<_> = (1..=500).map(|o| [1, 1, o]).collect();
        store.apply_delta(&replacements, &base[..900]);
        replacements.extend_from_slice(&base[900..]);
        check(&store, &replacements);
    }

    #[test]
    fn scan_batches_offer_partial_blocks_before_deleted_ranges() {
        use crate::compress::DECODED_BLOCKS;

        let base: Vec<_> = (1..=1024).map(|s| [s, 1, 0]).collect();
        for end in [base.len(), 896] {
            for (mut store, expected_decodes) in [
                (TripleStore::from_triples_compressed(base.clone()), 4),
                (TripleStore::from_triples(base.clone()), 0),
            ] {
                // A sink can fill its first chunk partway through the fourth
                // block, even when deletions leave that block partially full.
                store.apply_delta(&[], &base[480..end]);
                DECODED_BLOCKS.set(0);
                let mut prefix = Vec::new();
                let flow = store.scan_batches(&[None; 3], None, |batch| {
                    prefix.extend_from_slice(&batch.rows);
                    if prefix.len() >= 431 {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                });
                assert!(flow.is_break());
                assert_eq!(DECODED_BLOCKS.get(), expected_decodes);
                assert_eq!(prefix, base[..480]);

                DECODED_BLOCKS.set(0);
                assert_full_scan_batches(&store, &[&base[..480], &base[end..]].concat());
                if end == base.len() {
                    assert_eq!(DECODED_BLOCKS.get(), expected_decodes);
                }
            }
        }
    }

    #[test]
    fn scan_batches_skip_empty_ranges() {
        for store in [
            TripleStore::from_triples(vec![[1, 1, 1]]),
            TripleStore::from_triples_compressed(vec![[1, 1, 1]]),
        ] {
            let flow = store.scan_batches(&[None, Some(2), None], None, |_| {
                panic!("a missing predicate has no batch")
            });
            assert!(flow.is_continue());
        }
    }

    #[test]
    fn scan_batches_skip_a_fully_deleted_base() {
        use crate::compress::DECODED_BLOCKS;

        let base: Vec<_> = (1..=1000).map(|s| [s, 1, 0]).collect();
        let mut store = TripleStore::from_triples_compressed(base.clone());
        let added: Vec<_> = (1..=500).map(|o| [1, 2, o]).collect();
        store.apply_delta(&added, &base);

        DECODED_BLOCKS.set(0);
        assert_full_scan_batches(&store, &added);
        let flow = store.scan_batches(&[None, Some(2), None], Some(2), |batch| {
            assert_eq!(batch.to_spo(&batch.rows[0]), added[0]);
            ControlFlow::Break(())
        });
        assert!(flow.is_break());
        let flow = store.scan_batches(&[None, Some(1), None], Some(2), |_| {
            panic!("the deleted predicate has no rows")
        });
        assert!(flow.is_continue());
        assert_eq!(DECODED_BLOCKS.get(), 0);
    }

    #[test]
    fn scan_batches_borrow_the_raw_range_after_an_unrelated_deletion() {
        let mut triples: Vec<_> = (0..1000).map(|s| [s, 1, 1000 - s]).collect();
        triples.push([1, 2, 3]);
        let mut store = TripleStore::from_triples(triples);
        store.apply_delta(&[], &[[1, 2, 3]]);

        let pattern = [None, Some(1), None];
        let reference = store.scan_sorted(&pattern, 2);
        assert_eq!(reference.rows.len(), 1000);
        let flow = store.scan_batches(&pattern, Some(2), |batch| {
            assert_eq!(batch.perm, reference.perm);
            assert!(std::ptr::eq(batch.rows.as_ref(), reference.rows.as_ref()));
            ControlFlow::Break(())
        });
        assert!(flow.is_break());
    }

    #[test]
    fn scan_batches_match_rebuilt_ranges_and_honor_break() {
        use crate::compress::BLOCK;

        // Four base blocks under Miri, the last one partial.
        let (rows, more) = if cfg!(miri) { (400, 500) } else { (1200, 1500) };
        let base: Vec<_> = (0..rows).map(|i| [i * 2, i % 5, i % 17]).collect();
        let deleted: Vec<_> = base.iter().step_by(7).copied().collect();
        let added: Vec<_> = (0..more).map(|i| [i * 2 + 1, i % 6, i % 19]).collect();
        let mut live: Vec<_> = base
            .iter()
            .copied()
            .filter(|t| !deleted.contains(t))
            .collect();
        live.extend_from_slice(&added);
        let rebuilt = TripleStore::from_triples(live);

        let mut compressed = TripleStore::from_triples_compressed(base.clone());
        let mut raw = TripleStore::from_triples(base);
        for store in [&mut raw, &mut compressed] {
            store.apply_delta(&added, &deleted);
            for pattern in [
                [None; 3],
                [None, Some(2), None],
                [None, Some(5), None], // overlay only
                [None, None, Some(0)],
                [Some(7), None, Some(3)],
                [Some(100), Some(0), None],
                [None, Some(1), Some(2)],
                [Some(0), Some(0), Some(0)], // deleted
                [Some(1), Some(0), Some(0)], // inserted
            ] {
                for sort in [None, Some(0), Some(1), Some(2)] {
                    let reference = match sort {
                        None => rebuilt.scan(&pattern),
                        Some(c) => rebuilt.scan_sorted(&pattern, c),
                    };
                    assert_scan_batches(store, &pattern, sort, reference.perm, &reference.rows);
                }
            }
            let mut calls = 0;
            let flow = store.scan_batches(&[None; 3], Some(2), |batch| {
                calls += 1;
                let expected = rebuilt.scan_sorted(&[None; 3], 2);
                assert_eq!(*batch.rows, expected.rows[..BLOCK]);
                ControlFlow::Break(())
            });
            assert!(flow.is_break());
            assert_eq!(calls, 1);
        }
    }

    /// (sq-7d3dj.30.4) `scan_perm` returns the rows for a SPECIFIC built
    /// permutation (with the pattern's bound positions as a leading prefix), and `None`
    /// when the permutation is not built or the bound positions are not a prefix.
    #[test]
    fn scan_perm_selects_named_permutation() {
        let triples: Vec<[Id; 3]> = vec![
            [10, 1, 100],
            [10, 2, 100],
            [11, 1, 100],
            [12, 1, 101],
        ];
        let store = TripleStore::from_triples(triples.clone());

        // Fully-unbound: a built predicate-first permutation must be selectable, and its rows
        // sorted in that permutation's column order. Which predicate-first perm is BUILT
        // differs by index set: the default 6-perm build has PSO; the 3-perm `compact-index`
        // build ({SPO, POS, OSP}) has POS instead — where `scan_perm(Perm::Pso)` correctly
        // returns `None` because PSO is not built (the documented contract).
        #[cfg(not(any(target_arch = "wasm32", feature = "compact-index")))]
        {
            let scan = store.scan_perm(&[None, None, None], Perm::Pso).expect("PSO is built");
            assert_eq!(scan.perm, Perm::Pso);
            let spo: Vec<[Id; 3]> = scan.rows.iter().map(|r| scan.to_spo(r)).collect();
            let mut want = triples.clone();
            want.sort_by_key(|t| (t[1], t[0], t[2])); // predicate, subject, object
            assert_eq!(spo, want, "PSO scan not sorted by (predicate, subject, object)");
        }
        #[cfg(any(target_arch = "wasm32", feature = "compact-index"))]
        {
            // PSO is NOT built under compact-index → `scan_perm` declines it (the contract).
            assert!(
                store.scan_perm(&[None, None, None], Perm::Pso).is_none(),
                "PSO is not built under compact-index; scan_perm must return None"
            );
            // POS IS built there and serves the fully-unbound pattern, sorted (predicate, object, subject).
            let scan = store.scan_perm(&[None, None, None], Perm::Pos).expect("POS is built");
            assert_eq!(scan.perm, Perm::Pos);
            let spo: Vec<[Id; 3]> = scan.rows.iter().map(|r| scan.to_spo(r)).collect();
            let mut want = triples.clone();
            want.sort_by_key(|t| (t[1], t[2], t[0])); // predicate, object, subject
            assert_eq!(spo, want, "POS scan not sorted by (predicate, object, subject)");
        }

        // Object bound: OSP places the object as the leading prefix → Some. (OSP is built in
        // both the default and the compact index set.)
        let obj = store.scan_perm(&[None, None, Some(100)], Perm::Osp).expect("OSP built");
        assert!(obj.rows.iter().all(|r| obj.to_spo(r)[2] == 100), "OSP range must be object=100");
        assert_eq!(obj.rows.len(), 3);

        // Object bound but SPO does NOT put the bound object in the leading prefix → None.
        assert!(
            store.scan_perm(&[None, None, Some(100)], Perm::Spo).is_none(),
            "SPO cannot serve an object-only bound pattern as a prefix range"
        );
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn compact_base_uses_complete_orders_even_after_overlay_save() {
        let dir = std::env::temp_dir().join(format!("sparq_compact_base_{}", std::process::id()));
        let mut store = TripleStore::from_triples(vec![[1, 2, 3], [1, 2, 4]]);
        // The layout left by opening a compact image in a full build.
        let missing = [Perm::Sop, Perm::Pso, Perm::Ops];
        let perms = std::sync::Arc::get_mut(&mut store.perms).unwrap();
        for perm in missing {
            perms[perm as usize] = PermData::default();
        }
        store.apply_delta(&[[1, 2, 5]], &[[1, 2, 3]]);
        let check = |store: &TripleStore| {
            let pattern = [None, Some(2), None];
            assert_eq!(store.estimate(&pattern), 2);
            for (sort, scan) in [
                (None, store.scan(&pattern)),
                (Some(0), store.scan_sorted(&pattern, 0)),
            ] {
                assert_eq!(scan.perm, Perm::Pos);
                assert_eq!(&*scan.rows, &[[2, 4, 1], [2, 5, 1]]);
                assert_scan_batches(store, &pattern, sort, scan.perm, &scan.rows);
            }
            assert!(store.has_perm(Perm::Pos));
            for perm in missing {
                assert!(!store.has_perm(perm));
                assert!(store.scan_perm(&[None; 3], perm).is_none());
            }
        };
        check(&store);
        store.save(&dir).unwrap();
        for perm in missing {
            let file = dir.join(format!("perm{}.bin", perm as usize));
            assert_eq!(std::fs::metadata(file).unwrap().len(), 0);
        }
        check(&TripleStore::open(&dir, None).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// [sq-7d3dj.31] Direct gate on the concurrent-N build's INDEPENDENT per-perm
    /// dedup: with the parallel build, SPO is no longer deduped-first-then-mapped — every perm
    /// dedups its own sorted copy. On a heavily-duplicated input (the same handful of triples
    /// repeated thousands of times) each BUILT perm must still hold EXACTLY the distinct set,
    /// sorted, with no residual duplicate row — proving independent dedup equals the SPO-first
    /// dedup it replaced. Non-vacuous: the expected length is the true distinct count.
    #[test]
    fn from_triples_independent_dedup_removes_all_duplicates() {
        let base: [[Id; 3]; 5] = [[3, 1, 9], [1, 2, 2], [1, 2, 8], [7, 4, 4], [3, 1, 5]];
        let mut triples: Vec<[Id; 3]> = Vec::new();
        // Repeat the whole set 4000× (20 000 rows, only 5 distinct) plus one lone triple.
        for _ in 0..if cfg!(miri) { 100 } else { 4000 } {
            triples.extend_from_slice(&base);
        }
        triples.push([9, 9, 9]);
        let distinct = 6; // the 5 in `base` plus [9,9,9]

        let store = TripleStore::from_triples(triples);
        for &perm in BUILT {
            let rows = store.perms[perm as usize].as_slice();
            assert_eq!(rows.len(), distinct, "permutation {perm:?} still holds duplicate rows");
            // Fully sorted in this perm's column order, and strictly increasing (no dup).
            assert!(rows.windows(2).all(|w| w[0] < w[1]), "permutation {perm:?} not strictly sorted/deduped");
        }
    }

    #[test]
    fn raw_memory_indexes_follow_the_base_storage() {
        let g = crate::Graph::load_str("<urn:s> <urn:p> <urn:o> .", "nt").unwrap();
        assert!(g.has_raw_memory_indexes());
        assert!(g.fork().has_raw_memory_indexes());
        assert!(!g.fork().into_compressed().has_raw_memory_indexes());

        #[cfg(feature = "mmap")]
        {
            let dir = crate::ScratchDir::create(&std::env::temp_dir(), "raw-indexes").unwrap();
            let path = dir.path().join("store");
            g.save(&path).unwrap();
            let open = |threshold| {
                crate::backing::with_threshold(threshold, || crate::Graph::open_read_only(&path))
                    .unwrap()
            };
            let owned = open(crate::backing::SMALL_FILE_BYTES);
            assert!(owned.has_raw_memory_indexes());
            assert!(owned.fork().has_raw_memory_indexes());

            // Each permutation fits in memory, but the dictionary offsets do not.
            let mixed = open(std::mem::size_of::<[Id; 3]>());
            assert!(!mixed.has_raw_memory_indexes());
            assert!(!mixed.fork().has_raw_memory_indexes());
            let mapped = open(0);
            // Isolate each half. A rebuilt graph can still read through a
            // mapped dictionary, even through the frozen base of a fork.
            let rebuilt = crate::Graph::from_parts(mapped.dict().clone(), g.iter_ids().collect());
            assert!(!rebuilt.has_raw_memory_indexes());
            assert!(!rebuilt.fork().has_raw_memory_indexes());
            let mut raw = g.fork();
            raw.store = mapped.store().fork();
            assert!(!raw.has_raw_memory_indexes());
        }
    }

    /// The compressed store must answer EVERY triple pattern with the exact same rows
    /// (and the same `estimate`) as the raw store — across all bound/unbound shapes and
    /// many key ranges, including misses and the boundaries of the id space.
    #[test]
    fn compressed_scans_match_raw() {
        // A few-predicate, clustered-subject, sparse-object graph spanning many blocks.
        let mut triples: Vec<[Id; 3]> = Vec::new();
        let mut st = 0x12345677u32;
        let mut rng = || {
            st ^= st << 13;
            st ^= st >> 17;
            st ^= st << 5;
            st
        };
        for _ in 0..if cfg!(miri) { 600 } else { 40_000 } {
            triples.push([1 + rng() % 800, 1 + rng() % 12, 1 + rng() % 5000]);
        }
        let object = triples[triples.len() / 2][2];
        let raw = TripleStore::from_triples(triples.clone());
        let cmp = TripleStore::from_triples_compressed(triples);
        assert_eq!(raw.len(), cmp.len());
        assert!(!raw.is_compressed());
        assert!(cmp.is_compressed());

        let dump = |s: &Scan| {
            let mut v: Vec<[Id; 3]> = s.rows.iter().map(|r| s.to_spo(r)).collect();
            v.sort_unstable();
            v
        };
        // Probe values: present ids, absent ids, and the id-space boundaries.
        let svals = [None, Some(1), Some(400), Some(801), Some(Id::MAX)];
        let pvals = [None, Some(1), Some(6), Some(13)];
        let ovals = [None, Some(1), Some(object), Some(5001)];
        for &s in &svals {
            for &p in &pvals {
                for &o in &ovals {
                    let pat: Pattern = [s, p, o];
                    let rs = raw.scan(&pat);
                    let cs = cmp.scan(&pat);
                    assert_eq!(dump(&rs), dump(&cs), "rows differ for pattern {pat:?}");
                    // estimate() must equal the true match count for both modes.
                    assert_eq!(cmp.estimate(&pat), dump(&rs).len(), "estimate wrong for {pat:?}");
                }
            }
        }
        // Per-predicate stats must be identical (computed from raw before encoding).
        for p in 1..=13 {
            assert_eq!(raw.pred_stat(p), cmp.pred_stat(p), "pred_stat differs for {p}");
        }
    }

    /// A scan of some ids of a column is this part of the whole scan, and rows can
    /// be sorted into the order of every index.
    #[test]
    fn scans_between_two_ids_match_the_whole_scan() {
        let mut state = 0x2545_F491u32;
        let mut rng = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        let mut triples = |n| -> Vec<[Id; 3]> {
            (0..n).map(|_| [1 + rng() % 30, 1 + rng() % 4, if rng() % 9 == 0 { Id::MAX } else { 1 + rng() % 300 }]).collect()
        };
        let base = triples(if cfg!(miri) { 300 } else { 3_000 });
        let added = triples(50);
        let mut stores = vec![TripleStore::from_triples(base.clone()), TripleStore::from_triples_compressed(base.clone())];
        for mut store in [stores[0].fork(), stores[1].fork()] {
            store.apply_delta(&added, &base[..40]);
            stores.push(store);
        }
        let ranges = [(0, 0), (1, 1), (2, 3), (3, 2), (20, 200), (29, Id::MAX), (Id::MAX, Id::MAX), (0, Id::MAX)];
        let mut parts = 0;
        for store in &stores {
            for s in [None, Some(7), Some(31)] {
                for p in [None, Some(2)] {
                    for o in [None, Some(Id::MAX), Some(base[50][2])] {
                        let pattern = [s, p, o];
                        for col in 0..3 {
                            let whole = store.scan_sorted(&pattern, col);
                            assert_eq!(store.scan_order(&pattern, Some(col)), whole.perm);
                            let bound = pattern.iter().flatten().count();
                            let sorted = pattern[col].is_none() && whole.perm.order()[bound] == col;
                            for (first, last) in ranges {
                                let count = store.count_between(&pattern, col, (first, last));
                                let part = store.scan_between(&pattern, col, (first, last));
                                let mut batches = Vec::new();
                                let _ = store.scan_batches_between(&pattern, Some(col), Some((first, last)), |scan| {
                                    assert_eq!(scan.perm, whole.perm);
                                    batches.extend_from_slice(&scan.rows);
                                    ControlFlow::Continue(())
                                });
                                assert_eq!(part.is_some(), sorted && first <= last, "{pattern:?} {col} {first} {last}");
                                let Some(part) = part else {
                                    assert_eq!(count, None);
                                    assert_eq!(batches, *whole.rows);
                                    continue;
                                };
                                let mut expected = whole.rows.to_vec();
                                expected.retain(|row| (first..=last).contains(&row[bound]));
                                assert_eq!((part.perm, &*part.rows), (whole.perm, &*expected), "{pattern:?} {col} {first} {last}");
                                assert_eq!(count, Some(expected.len()));
                                assert_eq!(batches, expected);
                                parts += usize::from(!expected.is_empty() && expected.len() < whole.rows.len());
                            }
                        }
                        let natural = store.scan(&pattern);
                        assert_eq!(store.scan_order(&pattern, None), natural.perm);
                        for perm in Perm::ALL {
                            let mut expected: Vec<[Id; 3]> =
                                natural.rows.iter().map(|row| perm.order().map(|col| natural.to_spo(row)[col])).collect();
                            expected.sort_unstable();
                            let other = store.scan(&pattern).into_order(perm);
                            assert_eq!((other.perm, &*other.rows), (perm, &*expected), "{pattern:?} {perm:?}");
                        }
                    }
                }
            }
        }
        assert!(parts > 50, "{parts}");
    }

    /// sq-559dp — the IN-RAM compressed profile honours the SPQCPRM2 emit gate.
    /// `from_triples_compressed` now encodes through `CompressedPerm::encode_emit` (the same
    /// one-place gate `save_compressed` uses), so `SPARQ_STORE_PROFILE=compressed` can opt into
    /// the frame-of-reference col2 reset instead of being pinned to V1. Asserts three things:
    ///
    /// 1. DEFAULT (no override) still builds `V1` perms — the byte-identity invariant; and
    /// 2. under `with_emit_format(V2)` every non-empty perm is `V2` — the gate actually reaches
    ///    the in-RAM path; and
    /// 3. on a corpus whose objects cluster inside a block (large absolute ids, small in-block
    ///    spread — the `reset_d1` shape the FoR encoding targets) the V2 store's resident bytes
    ///    are STRICTLY lower, i.e. the acceptance "lower comp_store_bpt" direction holds. This
    ///    is a SHAPE assertion on a designed corpus, not a canonical benchmark number: V2 is not
    ///    universally smaller (a far-from-frame reset costs zigzag bytes), which is exactly why
    ///    the emit gate stays opt-in.
    ///
    /// Both formats must also answer every pattern exactly as the raw store does.
    #[cfg(feature = "spqcprm2")]
    #[test]
    fn in_ram_compressed_honours_v2_emit_gate() {
        use crate::compress::{with_emit_format, EmitFormat};

        // Clustered objects: 3-byte absolute ids (>= 2^21) with a small in-block spread, each
        // subject carrying several predicates so most rows hit the `reset_d1` (col2 absolute in
        // V1 / frame-delta in V2) branch of the block encoder.
        let mut triples: Vec<[Id; 3]> = Vec::new();
        for s in 1..600u32 {
            for p in 1..9u32 {
                triples.push([s, p, 4_000_000 + s * 8 + p]);
            }
        }
        let raw = TripleStore::from_triples(triples.clone());
        let v1 = TripleStore::from_triples_compressed(triples.clone());
        let v2 = with_emit_format(EmitFormat::V2, || TripleStore::from_triples_compressed(triples));

        let mut checked = 0;
        for i in 0..6 {
            if let (PermData::Compressed(a), PermData::Compressed(b)) = (&v1.perms[i], &v2.perms[i]) {
                assert_eq!(a.format(), crate::compress::Format::V1, "default in-RAM emit must stay V1 (perm {})", i);
                assert_eq!(b.format(), crate::compress::Format::V2, "emit gate did not reach the in-RAM path (perm {})", i);
                checked += 1;
            }
        }
        assert!(checked > 0, "no compressed permutations were built");

        // Same answers in both formats, for every bound/unbound shape.
        let dump = |s: &Scan| {
            let mut v: Vec<[Id; 3]> = s.rows.iter().map(|r| s.to_spo(r)).collect();
            v.sort_unstable();
            v
        };
        for &s in &[None, Some(1), Some(300), Some(601)] {
            for &p in &[None, Some(1), Some(8), Some(9)] {
                for &o in &[None, Some(4_000_009), Some(4_002_400), Some(7)] {
                    let pat: Pattern = [s, p, o];
                    let want = dump(&raw.scan(&pat));
                    assert_eq!(dump(&v1.scan(&pat)), want, "V1 rows differ for {:?}", pat);
                    assert_eq!(dump(&v2.scan(&pat)), want, "V2 rows differ for {:?}", pat);
                    assert_eq!(v2.estimate(&pat), want.len(), "V2 estimate wrong for {:?}", pat);
                }
            }
        }

        let bytes = |s: &TripleStore| s.perms.iter().map(PermData::heap_bytes).sum::<usize>();
        assert!(
            bytes(&v2) < bytes(&v1),
            "V2 in-RAM store must be smaller on a clustered-object corpus: v2={} v1={}",
            bytes(&v2),
            bytes(&v1)
        );
    }
    /// The COMPRESSED on-disk format must round-trip exactly: `save_compressed` → `open`
    /// must answer every triple pattern with the same rows, in the same scan order, with
    /// the same `estimate`, as the raw `save` → `open` of the same store — whether served
    /// lazily (block-wise off the mapped file) or after `decompress_to_ram`. Also checks
    /// FORMAT AUTO-DETECTION (magic header present iff compressed; both dirs open through
    /// the same `open`), the old-format compat (the raw dir keeps working untouched), and
    /// that the compressed files are genuinely smaller.
    #[cfg(feature = "mmap")]
    #[test]
    fn compressed_save_open_roundtrip() {
        let mut triples: Vec<[Id; 3]> = Vec::new();
        let mut st = 0xBEEF5EEDu32;
        let mut rng = || {
            st ^= st << 13;
            st ^= st >> 17;
            st ^= st << 5;
            st
        };
        for _ in 0..60_000 {
            triples.push([1 + rng() % 1500, 1 + rng() % 17, 1 + rng() % 9000]);
        }
        let store = TripleStore::from_triples(triples);

        let base = std::env::temp_dir().join(format!("sparq_cperm_{}", std::process::id()));
        let raw_dir = base.join("raw");
        let cmp_dir = base.join("cmp");
        store.save(&raw_dir).unwrap();
        store.save_compressed(&cmp_dir).unwrap();

        // Auto-detection bytes: compressed BUILT perms carry FILE_MAGIC and are smaller;
        // raw files never start with the magic.
        let mut raw_total = 0u64;
        let mut cmp_total = 0u64;
        for &perm in BUILT {
            let f = format!("perm{}.bin", perm as usize);
            let r = std::fs::read(raw_dir.join(&f)).unwrap();
            let c = std::fs::read(cmp_dir.join(&f)).unwrap();
            assert_ne!(&r[..8], &crate::compress::FILE_MAGIC, "raw {f} must not carry the magic");
            assert_eq!(&c[..8], &crate::compress::FILE_MAGIC, "compressed {f} must carry the magic");
            assert!(c.len() < r.len(), "{f}: compressed ({}) not smaller than raw ({})", c.len(), r.len());
            raw_total += r.len() as u64;
            cmp_total += c.len() as u64;
        }
        assert!(cmp_total * 2 < raw_total, "expected >2x overall perm compression, got {raw_total}/{cmp_total}");

        let raw = crate::backing::with_threshold(0, || TripleStore::open(&raw_dir, None)).unwrap(); // mapped raw reference
        let lazy = TripleStore::open(&cmp_dir, None).unwrap(); // auto-detected compressed
        let mut eager = TripleStore::open(&cmp_dir, None).unwrap();
        eager.decompress_to_ram(); // load-time decompression mode
        assert!(matches!(lazy.perms[Perm::Spo as usize], PermData::Compressed(_)), "compressed file not auto-detected");
        assert!(lazy.is_compressed());
        assert!(!eager.is_compressed());
        assert!(!raw.is_compressed());
        for reopened in [&raw, &lazy, &eager] {
            assert!(!reopened.has_exact_pred_stats());
            assert!(!reopened.has_exact_pred_stat(1));
            assert!(!reopened.fork().has_exact_pred_stats());
        }
        assert!(matches!(raw.perms[Perm::Spo as usize], PermData::Mapped(_)), "raw file must stay mmap'd");
        assert!(matches!(eager.perms[Perm::Spo as usize], PermData::Owned(_)), "decompress_to_ram must own the rows");
        assert_eq!(raw.len(), lazy.len());
        assert_eq!(raw.len(), eager.len());

        // Every pattern shape (and the merge-join sorted variants) must yield identical
        // rows in identical order, and identical estimates, across the three stores.
        let svals = [None, Some(1), Some(700), Some(1501)];
        let pvals = [None, Some(1), Some(9), Some(18)];
        let ovals = [None, Some(1), Some(4500), Some(9001)];
        for &s in &svals {
            for &p in &pvals {
                for &o in &ovals {
                    let pat: Pattern = [s, p, o];
                    for sort_col in [None, Some(0), Some(1), Some(2)] {
                        fn scans<'a>(g: &'a TripleStore, pat: &Pattern, sort_col: Option<usize>) -> Scan<'a> {
                            match sort_col {
                                None => g.scan(pat),
                                Some(c) => g.scan_sorted(pat, c),
                            }
                        }
                        let (r, l, e) = (scans(&raw, &pat, sort_col), scans(&lazy, &pat, sort_col), scans(&eager, &pat, sort_col));
                        assert_eq!(r.perm, l.perm);
                        assert_eq!(r.rows, l.rows, "lazy rows differ for {pat:?} sort {sort_col:?}");
                        assert_eq!(r.rows, e.rows, "eager rows differ for {pat:?} sort {sort_col:?}");
                    }
                    assert_eq!(raw.estimate(&pat), lazy.estimate(&pat), "estimate differs for {pat:?}");
                }
            }
        }
        // Pred stats: persisted identically; and recomputable from compressed perms when
        // predstats.bin is missing (the fallback decodes, it must not panic or differ).
        std::fs::remove_file(cmp_dir.join("predstats.bin")).unwrap();
        let refallback = TripleStore::open(&cmp_dir, None).unwrap();
        for p in 1..=18 {
            assert_eq!(raw.pred_stat(p), lazy.pred_stat(p), "persisted pred_stat differs for {p}");
            assert_eq!(raw.pred_stat(p), refallback.pred_stat(p), "recomputed pred_stat differs for {p}");
        }
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn exact_pred_stats_follow_the_index_generation() {
        let triples = vec![[1, 2, 3], [1, 2, 3], [1, 2, 4], [5, 2, 4]];
        for base in [
            TripleStore::from_triples(triples.clone()),
            TripleStore::from_triples_compressed(triples),
        ] {
            let exact = BUILT.contains(&Perm::Pso);
            assert_eq!(base.has_exact_pred_stats(), exact);
            if exact {
                let stat = base.pred_stat(2).unwrap();
                assert_eq!((stat.count, stat.ndv_subj, stat.ndv_obj), (3, 2, 2));
            }
            let mut fork = base.fork();
            assert_eq!(fork.has_exact_pred_stats(), exact);
            // Same count, but now each object occurs only once.
            fork.apply_delta(&[[6, 2, 7]], &[[5, 2, 4]]);
            assert_eq!(fork.len(), base.len());
            assert!(!fork.has_exact_pred_stats());
            assert!(!fork.fork().has_exact_pred_stats());
            assert_eq!(base.has_exact_pred_stats(), exact);
            fork.apply_delta(&[[5, 2, 4]], &[[6, 2, 7]]);
            assert_eq!(fork.has_exact_pred_stats(), exact);
        }
    }

    /// `load_pred_stats` must actually LOAD the persisted file — not silently return
    /// `None` and let `open` fall back to recomputing (which pages in the whole POS+PSO
    /// indexes, defeating the point of persisting the stats). Regression test for the
    /// id-width mis-framing bug: the predicate id is written as a 4-byte `Id`, and the
    /// loader read 8 — so every load failed and `compressed_save_open_roundtrip` above
    /// still passed (recomputed == recomputed). Asserts the load is `Some` AND exact.
    #[cfg(feature = "mmap")]
    #[test]
    fn pred_stats_load_is_some_and_exact() {
        let mut triples: Vec<[Id; 3]> = Vec::new();
        let mut st = 0xACCE55u32;
        let mut rng = || {
            st ^= st << 13;
            st ^= st >> 17;
            st ^= st << 5;
            st
        };
        for _ in 0..30_000 {
            triples.push([1 + rng() % 900, 1 + rng() % 23, 1 + rng() % 4000]);
        }
        let store = TripleStore::from_triples(triples);
        let dir = std::env::temp_dir().join(format!("sparq_predstats_{}", std::process::id()));
        store.save(&dir).unwrap();
        let loaded = TripleStore::load_pred_stats(&dir)
            .expect("persisted predstats.bin must load, not fall back to a POS+PSO re-scan");
        assert_eq!(loaded, *store.pred_stats, "loaded pred stats must equal the saved ones");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Persisted bytes depend on statistics, not hash-map layout or reloads.
    #[cfg(feature = "mmap")]
    #[test]
    fn pred_stats_serialization_is_canonical_across_map_layouts() {
        // The same records had different iteration orders after external-build reload.
        let records: [(Id, PredStat); 4] = [
            (1, PredStat { count: 400, ndv_subj: 400, ndv_obj: 140 }),
            (2, PredStat { count: 400, ndv_subj: 400, ndv_obj: 400 }),
            (182, PredStat { count: 400, ndv_subj: 400, ndv_obj: 400 }),
            (424, PredStat { count: 400, ndv_subj: 400, ndv_obj: 90 }),
        ];
        // Independent format oracle: u64 record count, then u32 ID + three u64 values.
        let mut expected = 4u64.to_le_bytes().to_vec();
        for (id, stats) in &records {
            expected.extend_from_slice(&id.to_le_bytes());
            for value in [stats.count, stats.ndv_subj, stats.ndv_obj] {
                expected.extend_from_slice(&(value as u64).to_le_bytes());
            }
        }
        let dir = std::env::temp_dir().join(format!("sparq_predstats_order_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("predstats.bin");
        for capacity in [0, 4, 64, 1024] {
            for order in [[0, 1, 2, 3], [3, 2, 1, 0], [2, 0, 3, 1]] {
                let mut stats = FxHashMap::default();
                stats.reserve(capacity);
                for i in order {
                    stats.insert(records[i].0, records[i].1);
                }
                let mut store = TripleStore::from_triples(Vec::new());
                store.pred_stats = std::sync::Arc::new(stats);
                store.save_pred_stats(&dir).unwrap();
                assert_eq!(
                    std::fs::read(&path).unwrap(),
                    expected,
                    "capacity {capacity}, order {order:?}"
                );
                let loaded = TripleStore::load_pred_stats(&dir).unwrap();
                assert_eq!(loaded, *store.pred_stats);
                store.pred_stats = std::sync::Arc::new(loaded);
                store.save_pred_stats(&dir).unwrap();
                assert_eq!(std::fs::read(&path).unwrap(), expected, "reload must preserve exact bytes");
            }
        }
        // Existing files need not already be ordered: read compatibility is unchanged.
        let mut legacy = expected[..8].to_vec();
        for record in expected[8..].chunks_exact(28).rev() {
            legacy.extend_from_slice(record);
        }
        std::fs::write(&path, legacy).unwrap();
        let loaded = TripleStore::load_pred_stats(&dir).unwrap();
        assert_eq!(loaded, records.into_iter().collect::<FxHashMap<_, _>>());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The delta-overlay must be INVISIBLE in results: a store with an overlay must answer
    /// every triple pattern with exactly the rows of a store REBUILT from the merged triple
    /// set — and the rows must stay sorted in the scan's permutation order (the guarantee
    /// merge joins rely on). Also: `estimate` stays exact, `len`/`contains` agree, and an
    /// overlay that nets out to nothing is dropped (zero-overhead empty case).
    #[test]
    fn overlay_scans_match_rebuild() {
        let mut st = 0xC0FFEEu32;
        let mut rng = || {
            st ^= st << 13;
            st ^= st >> 17;
            st ^= st << 5;
            st
        };
        let mut triples: Vec<[Id; 3]> = Vec::new();
        for _ in 0..if cfg!(miri) { 600 } else { 20_000 } {
            triples.push([1 + rng() % 400, 1 + rng() % 9, 1 + rng() % 2000]);
        }
        let mut store = TripleStore::from_triples(triples.clone());

        // Deletes: a sample of base triples (plus an absent one — must be a no-op).
        // Inserts: fresh triples (plus a base duplicate — must be a no-op).
        triples.sort_unstable();
        triples.dedup();
        let deletes: Vec<[Id; 3]> = triples.iter().step_by(7).copied().chain([[9999, 9999, 9999]]).collect();
        let mut inserts: Vec<[Id; 3]> = (0..if cfg!(miri) { 60 } else { 500 }).map(|_| [401 + rng() % 50, 10 + rng() % 3, 2001 + rng() % 100]).collect();
        inserts.push(triples[3]); // already in the base
        store.apply_delta(&inserts, &deletes);
        assert!(store.has_overlay());

        // Reference: the same set operations applied eagerly, then a full rebuild.
        let mut reference: Vec<[Id; 3]> = triples.clone();
        let del: std::collections::HashSet<[Id; 3]> = deletes.iter().copied().collect();
        reference.retain(|t| !del.contains(t));
        reference.extend(inserts.iter().copied().filter(|t| !del.contains(t)));
        reference.sort_unstable();
        reference.dedup();
        let rebuilt = TripleStore::from_triples(reference.clone());

        assert_eq!(store.len(), rebuilt.len(), "len must reflect the overlay");
        for t in &reference {
            assert!(store.contains(*t));
        }
        assert!(!store.contains([9999, 9999, 9999]));

        // Every pattern x sort-column, over every permutation the planner can pick, must
        // agree with the rebuild — rows AND sort order. Reused below to re-check the SAME
        // store after a SECOND delta, which is what pins cache invalidation (sq-7d3dj.16).
        let sweep = |store: &TripleStore, rebuilt: &TripleStore, label: &str| {
            let svals = [None, Some(1), Some(200), Some(420), Some(9999)];
            let pvals = [None, Some(1), Some(5), Some(11)];
            let ovals = [None, Some(2), Some(1500), Some(2050)];
            for &s in &svals {
                for &p in &pvals {
                    for &o in &ovals {
                        let pat: Pattern = [s, p, o];
                        for sort_col in [None, Some(0), Some(1), Some(2)] {
                            let (ov_scan, rb_scan) = match sort_col {
                                None => (store.scan(&pat), rebuilt.scan(&pat)),
                                Some(c) => (store.scan_sorted(&pat, c), rebuilt.scan_sorted(&pat, c)),
                            };
                            // Rows must be SORTED in the chosen permutation's order…
                            assert!(
                                ov_scan.rows.windows(2).all(|w| w[0] <= w[1]),
                                "unsorted overlay scan for {pat:?} ({label})"
                            );
                            // …and identical (same perm choice — `choose` is pattern-only) to the rebuild.
                            assert_eq!(ov_scan.perm, rb_scan.perm);
                            assert_eq!(
                                ov_scan.rows, rb_scan.rows,
                                "rows differ for {pat:?} sort {sort_col:?} ({label})"
                            );
                        }
                        assert_eq!(
                            store.estimate(&pat),
                            rebuilt.scan(&pat).rows.len(),
                            "estimate wrong for {pat:?} ({label})"
                        );
                    }
                }
            }
        };
        sweep(&store, &rebuilt, "first delta");

        // sq-7d3dj.16: the sweep above has now materialised a cached perm-sorted projection
        // of `added` for EVERY permutation it scanned. A SECOND delta must invalidate all of
        // them — it both GROWS `added` (fresh insertions) and SHRINKS it (a delete of a
        // pending insertion retracts it, the `added.remove` path), so a stale cache would
        // surface retracted rows and miss new ones. Re-running the identical sweep against a
        // fresh rebuild of the twice-updated set is what catches that.
        let more_inserts: Vec<[Id; 3]> = (0..if cfg!(miri) { 40 } else { 300 }).map(|_| [451 + rng() % 50, 13 + rng() % 3, 2101 + rng() % 100]).collect();
        // Retract a sample of the FIRST batch's pending insertions, and delete more base triples.
        let pending: Vec<[Id; 3]> = inserts.iter().copied().filter(|t| triples.binary_search(t).is_err()).collect();
        let more_deletes: Vec<[Id; 3]> =
            pending.iter().step_by(3).copied().chain(triples.iter().skip(1).step_by(11).copied()).collect();
        store.apply_delta(&more_inserts, &more_deletes);

        let mut reference2: Vec<[Id; 3]> = reference.clone();
        let del2: std::collections::HashSet<[Id; 3]> = more_deletes.iter().copied().collect();
        reference2.retain(|t| !del2.contains(t));
        reference2.extend(more_inserts.iter().copied().filter(|t| !del2.contains(t)));
        reference2.sort_unstable();
        reference2.dedup();
        let rebuilt2 = TripleStore::from_triples(reference2);
        assert_eq!(store.len(), rebuilt2.len(), "len must reflect the second delta");
        sweep(&store, &rebuilt2, "second delta");

        // Restore the single-delta state the revert check below expects.
        let undo_ins: Vec<[Id; 3]> = more_deletes.iter().copied().filter(|t| reference.binary_search(t).is_ok()).collect();
        store.apply_delta(&undo_ins, &more_inserts);
        sweep(&store, &rebuilt, "reverted to first delta");

        // Reverting every EFFECTIVE change must drop the overlay entirely (no residual
        // overhead): re-insert the base triples that were deleted, delete the genuinely
        // new ones (the no-op delete/insert from above never entered the overlay).
        let eff_del: Vec<[Id; 3]> = deletes.iter().copied().filter(|t| triples.binary_search(t).is_ok()).collect();
        let eff_add: Vec<[Id; 3]> = inserts.iter().copied().filter(|t| triples.binary_search(t).is_err()).collect();
        store.apply_delta(&eff_del, &eff_add);
        assert!(!store.has_overlay(), "a fully reverted overlay must be dropped");
        let full = store.scan(&[None, None, None]);
        let mut orig: Vec<[Id; 3]> = triples.clone();
        orig.sort_unstable();
        assert_eq!(full.rows.as_ref(), &orig[..]);
    }

    /// The overlay zero-copy fast path (sq-7d3dj.3) must be PERF-ONLY: a scanned range the
    /// overlay does not touch (`count_correction == (0, 0)`) returns the BORROWED base
    /// slice, byte-identical (rows AND sort order) to the general merge path, while a range
    /// the overlay DOES touch still takes the owned merge path and reflects the correction.
    /// Proven directly — the `Cow` variant witnesses which path ran (a raw base range
    /// borrows; `merge` allocates an owned `Vec`), so the equality checks are non-vacuous.
    #[test]
    fn overlay_zero_copy_fast_path() {
        use std::borrow::Cow;

        // Base: subjects 1..=100, predicate 1, objects 1..=10 (1000 triples, several perms).
        let mut triples: Vec<[Id; 3]> = Vec::new();
        for s in 1..=100u32 {
            for o in 1..=10u32 {
                triples.push([s, 1, o]);
            }
        }
        // A no-overlay reference store: EVERY scan already borrows (the `None` branch).
        let base_store = TripleStore::from_triples(triples.clone());
        assert!(!base_store.has_overlay());

        // A small overlay touching ONLY subject 50: insert (50,1,11), delete (50,1,1).
        let mut store = TripleStore::from_triples(triples.clone());
        store.apply_delta(&[[50, 1, 11]], &[[50, 1, 1]]);
        assert!(store.has_overlay(), "the overlay must exist for a non-vacuous test");

        // A full rebuild of the corrected triple set (the general-path oracle).
        let mut reference: Vec<[Id; 3]> = triples.clone();
        reference.retain(|t| *t != [50, 1, 1]);
        reference.push([50, 1, 11]);
        let rebuilt = TripleStore::from_triples(reference);

        // (i) UNTOUCHED range (subject 7): fast path — rows are BORROWED and identical to
        // the no-overlay base store (which also borrows). This is the "store WITH an
        // overlay, scanned range clean" case the fast path exists for.
        for s in [1u32, 7, 49, 51, 100] {
            let pat: Pattern = [Some(s), None, None];
            let scan = store.scan(&pat);
            assert!(matches!(scan.rows, Cow::Borrowed(_)), "untouched subject {} must be zero-copy borrowed", s);
            assert_eq!(scan.rows, base_store.scan(&pat).rows, "fast-path rows must equal the base for subject {}", s);
            // A clean range is untouched by the overlay, so the rebuild agrees too.
            assert_eq!(scan.rows, rebuilt.scan(&pat).rows, "fast-path rows must equal the rebuild for subject {}", s);
        }

        // (ii) TOUCHED range (subject 50): general merge path — rows are OWNED, reflect the
        // correction (object 1 gone, 11 added), and match the rebuild in sort order.
        let touched: Pattern = [Some(50), None, None];
        let scan = store.scan(&touched);
        assert!(matches!(scan.rows, Cow::Owned(_)), "a range the overlay touches must take the merge path");
        assert_eq!(scan.rows, rebuilt.scan(&touched).rows, "merge-path rows must equal the rebuild");
        assert!(scan.rows.windows(2).all(|w| w[0] <= w[1]), "merge-path rows must stay sorted");

        // (iii) A full unbound scan intersects the overlay -> merge path, equals rebuild.
        let all: Pattern = [None, None, None];
        let scan = store.scan(&all);
        assert!(matches!(scan.rows, Cow::Owned(_)), "an overlay-intersecting full scan takes the merge path");
        assert_eq!(scan.rows, rebuilt.scan(&all).rows, "full merge-path scan must equal the rebuild");

        // (iv) An overlay that touches a range only via a DELETE (no insert) must still take
        // the merge path there (count_correction = (0, 1) != (0, 0)) and drop the row.
        let mut del_store = TripleStore::from_triples(triples.clone());
        del_store.apply_delta(&[], &[[7, 1, 5]]);
        let pat: Pattern = [Some(7), None, None];
        let scan = del_store.scan(&pat);
        assert!(matches!(scan.rows, Cow::Owned(_)), "a delete-only touched range must take the merge path");
        assert!(!scan.rows.contains(&[7, 1, 5]), "the deleted row must be absent");
        assert_eq!(scan.rows.len(), base_store.scan(&pat).rows.len() - 1, "exactly one row dropped");

        // (v) sq-7d3dj.16 — CACHE INVALIDATION, witnessed by the `Cow` variant. The cached
        // perm-sorted projection of `added` must never outlive the `added` it came from, in
        // BOTH directions: a range currently on the zero-copy path must LEAVE it when an
        // insertion lands there, and must RETURN to it when that insertion is retracted.
        //
        // The warm-up below scans P-bound and O-bound patterns as well as S-bound ones,
        // because SPO alone would NOT exercise a cache: `added` is already canonical-SPO
        // sorted, so that permutation aliases it and can never go stale. POS/PSO and
        // OSP/OPS are the permutations that really do materialise a projection, so those
        // are the ones a missing invalidation would serve stale rows from.
        let pat7: Pattern = [Some(7), None, None];
        let pat_p: Pattern = [None, Some(1), None];
        let pat_o: Pattern = [None, None, Some(11)];
        assert!(matches!(store.scan(&pat7).rows, Cow::Borrowed(_)), "subject 7 starts clean (cache warmed)");
        // Warm the non-SPO projections. Object 11 exists ONLY as the overlay's insertion,
        // so the O-bound scan is exactly one overlay row — a stale OSP cache is then visible
        // as a wrong row rather than as a needle in the base.
        let warm_p = store.scan(&pat_p).rows.len();
        // OSP rows are (o, s, p), so the single overlay insertion (50, 1, 11) reads (11, 50, 1).
        assert_eq!(store.scan(&pat_o).rows.as_ref(), [[11, 50, 1]], "OSP warm-up sees only the inserted object 11");

        // GROW: insert into the warmed ranges. Every projection must be rebuilt, so the scans
        // see the new row, subject 7 leaves the fast path, and all of it matches a rebuild.
        store.apply_delta(&[[7, 1, 11]], &[]);
        let mut grown: Vec<[Id; 3]> = triples.clone();
        grown.retain(|t| *t != [50, 1, 1]);
        grown.extend([[50, 1, 11], [7, 1, 11]]);
        let grown_rebuild = TripleStore::from_triples(grown);
        let scan = store.scan(&pat7);
        assert!(matches!(scan.rows, Cow::Owned(_)), "an insertion into the range must leave the fast path");
        assert!(scan.rows.contains(&[7, 1, 11]), "the freshly inserted row must be visible (stale cache would hide it)");
        assert_eq!(scan.rows, grown_rebuild.scan(&pat7).rows, "grown rows must equal the rebuild");
        assert!(scan.rows.windows(2).all(|w| w[0] <= w[1]), "grown rows must stay sorted");
        // The NON-SPO caches warmed above must have been invalidated too — these are the
        // assertions a missing `invalidate_added` fails, since SPO can never go stale.
        assert_eq!(
            store.scan(&pat_o).rows.as_ref(),
            [[11, 7, 1], [11, 50, 1]],
            "OSP must see BOTH object-11 rows (a stale cache keeps only the old one)"
        );
        assert_eq!(store.scan(&pat_p).rows.len(), warm_p + 1, "POS must count the new predicate-1 row");
        for pat in [pat_p, pat_o] {
            let scan = store.scan(&pat);
            assert_eq!(scan.rows, grown_rebuild.scan(&pat).rows, "grown cross-perm rows differ for {pat:?}");
            assert!(scan.rows.windows(2).all(|w| w[0] <= w[1]), "grown cross-perm rows must stay sorted");
        }

        // SHRINK: retract that pending insertion (the `added.remove` path). Every projection
        // must be rebuilt again, so the row disappears and subject 7 returns to zero-copy.
        store.apply_delta(&[], &[[7, 1, 11]]);
        let scan = store.scan(&pat7);
        assert!(matches!(scan.rows, Cow::Borrowed(_)), "retracting the insertion must restore the fast path");
        assert!(!scan.rows.contains(&[7, 1, 11]), "the retracted row must be gone (stale cache would keep it)");
        assert_eq!(scan.rows, base_store.scan(&pat7).rows, "retracted rows must equal the untouched base");
        assert_eq!(
            store.scan(&pat_o).rows.as_ref(),
            [[11, 50, 1]],
            "OSP must drop the retracted row (a stale cache keeps it)"
        );
        assert_eq!(store.scan(&pat_p).rows.len(), warm_p, "POS must be back to its pre-insert count");
        for pat in [pat7, pat_p, pat_o, [Some(50), None, None]] {
            assert_eq!(store.scan(&pat).rows, rebuilt.scan(&pat).rows, "reverted cross-perm rows differ for {pat:?}");
        }
    }

    /// `heap_bytes` must count the planner's per-predicate statistics map (`pred_stats`),
    /// not only the permutations + overlay (#3115). Wide-predicate corpora (Wikidata has
    /// ~100k properties) carry MBs here; it was silently uncounted.
    #[test]
    fn heap_bytes_counts_pred_stats() {
        // 1_000 distinct predicates so the stats map is non-trivially sized.
        let triples: Vec<[Id; 3]> = (0..1_000u64).map(|p| [1, p as Id, 2]).collect();
        let store = TripleStore::from_triples(triples);
        assert_eq!(store.pred_stats.len(), 1_000);
        let perms: usize = store.perms.iter().map(PermData::heap_bytes).sum();
        let stats = store.pred_stats.capacity() * (std::mem::size_of::<(Id, PredStat)>() + 1);
        assert!(stats > 0);
        assert_eq!(
            store.heap_bytes(),
            perms + stats,
            "heap_bytes must include pred_stats"
        );
    }

    /// [sq-7d3dj.32.1] Each built raw-mode permutation Vec must carry zero
    /// capacity slack after construction.  heap_bytes() uses capacity(), so any excess
    /// inflates the reported B/triple; shrink_to_fit() (called in both build_raw_perms
    /// bodies) must leave len == capacity.  The input has heavy duplicates so the pre-dedup
    /// allocation is larger than the post-dedup len — without shrink_to_fit the test fails.
    #[test]
    fn build_raw_perms_no_capacity_slack() {
        // Build a Vec with heavy duplicates to maximise pre/post-dedup slack.
        // 4 unique triples repeated 100x each → capacity starts at 400, len after dedup = 4.
        let unique: Vec<[Id; 3]> = vec![
            [1, 1, 1],
            [2, 2, 2],
            [3, 3, 3],
            [4, 4, 4],
        ];
        let mut triples: Vec<[Id; 3]> = Vec::with_capacity(400);
        for _ in 0..100 {
            triples.extend_from_slice(&unique);
        }
        let store = TripleStore::from_triples(triples);
        for &perm in BUILT {
            if let PermData::Owned(ref v) = store.perms[perm as usize] {
                assert_eq!(
                    v.len(),
                    v.capacity(),
                    "permutation {perm:?}: capacity ({}) > len ({}) — dedup slack not eliminated",
                    v.capacity(),
                    v.len(),
                );
            }
        }
    }
}
