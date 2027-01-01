//! (sq-iywur) Opt-in dynamic-programming join-order enumerator.
//!
//! The default planner is the greedy GOO heuristic in `crate::exec` (`goo_seed` /
//! `goo_pick`): it builds a left-deep order one pattern at a time, always extending
//! with the connected candidate of smallest estimated output. Greedy is fast and
//! usually good, but it can be arbitrarily far from optimal on adversarial BGP
//! shapes (it never reconsiders an early bad choice).
//!
//! This module adds an OPT-IN alternative: a **connected-subgraph-complement-pair
//! (DPccp) dynamic program** (Moerkotte & Neumann, *"Analysis of Two Existing and
//! One New Dynamic Programming Algorithm for the Generation of Optimal Bushy Join
//! Trees without Cross Products"*, VLDB 2006). It enumerates every connected
//! subgraph of the BGP join graph and, for each, its connected complements, filling
//! a DP table `best[S]` with the minimum cost and split for each pattern set `S`.
//! It considers **bushy** trees without cross products and minimizes the estimated time
//! of all joins: writing their rows, reading their patterns, and either merging sorted
//! inputs, building a hash table, or looking the keys of a small input up in an index.
//! `exec::join_samples` then measures the joins of the plan on a few rows and plans again
//! if the sizes are a surprise.
//!
//! ## Bounded blow-up: greedy fallback above a budget
//!
//! DPccp is worst-case exponential (a clique BGP has `2ⁿ−1` connected subgraphs, and
//! ≈`3ⁿ` csg/cmp pairs). To keep planning cheap this module counts the connected
//! subgraphs first and, if the count would exceed a configurable **budget**
//! (`DpConfig::max_subgraphs`), returns `None` so the caller transparently falls back
//! to greedy GOO. Because the pair count grows *super-linearly* in the subgraph count
//! (≈`#csg^1.585`), a second guard caps emitted csg/cmp pairs at `max_subgraphs`
//! times `PAIR_BUDGET_FACTOR` — that is what actually bounds the planning time, even
//! for a very large budget. It also bails (returns `None`) when the BGP
//! join graph is **disconnected** (a deliberate cross-product query, or an all-constant
//! pattern with no variables) — those have no single connected plan, and the greedy
//! path already handles cross products.
//!
//! ## Default-on when compiled; opt-out available sq-7d3dj.30.5
//!
//! The whole module compiles only under the non-default `dp-planner` cargo feature,
//! keeping `sparq-core` / `sparq-engine` lean when the feature is off (zero DP code
//! compiles; the default native + wasm builds are byte-identical to the greedy-only
//! build). When the feature IS compiled, DPccp runs **by default** on every thread
//! for any BGP within the `4096`-connected-subgraph budget — no explicit install is
//! required.
//!
//! To restore greedy GOO within a scoped call, use [`without_dp_planner`]. To set a
//! budget different from the compiled-in default, use [`with_dp_planner_budget`].
//! [`with_dp_planner`] re-installs the default budget explicitly and is provided for
//! symmetry and backward compatibility. Pulls in ZERO new dependencies and contains
//! no `unsafe`.

use rustc_hash::FxHashMap;
use std::cell::RefCell;

/// Default connected-subgraph budget for [`with_dp_planner`]. Above this many
/// connected subgraphs the enumerator returns `None` and the caller falls back to
/// greedy GOO. Chosen so a dense (near-clique) BGP of ~12 patterns still fits while
/// a genuinely large/dense one degrades to greedy instead of blowing up planning.
const DEFAULT_MAX_SUBGRAPHS: usize = 4096;

/// Pattern-count ceiling: the join graph is a `u64` bitset over patterns, and beyond
/// this the budget would trip first anyway. A BGP with more patterns than this is
/// planned greedily.
pub(crate) const MAX_PATTERNS: usize = 63;

/// Multiplier that derives the csg/cmp **pair** budget from `max_subgraphs`. The
/// connected-subgraph count (the DP-table size) bounds `max_subgraphs`, but the number
/// of csg/cmp *pairs* the DP compares grows super-linearly in it (≈`#csg^1.585` on
/// a clique, since `3ⁿ = (2ⁿ)^{log₂3}`), so the subgraph budget alone does *not* bound
/// the planning time. Capping emitted pairs at `max_subgraphs *`
/// this factor makes `max_subgraphs` reliably bound planner resource usage while still
/// admitting the documented dense-`~12`-pattern case (a 12-clique emits `261 625`
/// unordered pairs `< 4096 * 128`); denser/larger graphs abort to greedy GOO.
const PAIR_BUDGET_FACTOR: usize = 128;

/// Up to this many patterns, the table has a place for every subset, connected or not.
const DIRECT_TABLE: usize = 10;

// ---- thread-local installation (mirrors cs::with_cs_table) --------------------

/// Runtime configuration for the DP planner path.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DpConfig {
    /// Fall back to greedy GOO once the BGP has more connected subgraphs than this.
    pub(crate) max_subgraphs: usize,
}

/// Three-way thread-local install state for the DPccp planner. sq-7d3dj.30.5
///
/// * `Default` — no explicit override; [`active()`] returns the compiled-in default
///   (`DEFAULT_MAX_SUBGRAPHS`). This is the initial state on every thread.
/// * `Enabled(DpConfig)` — explicit install at a specific budget (set by
///   [`install`] / [`with_dp_planner_budget`]).
/// * `Disabled` — explicit opt-out; [`active()`] returns `None` (greedy GOO). Set by
///   [`without_dp_planner`].
#[derive(Clone, Copy, Debug)]
enum Install {
    Default,
    Enabled(DpConfig),
    Disabled,
}

thread_local! {
    static ACTIVE: RefCell<Install> = const { RefCell::new(Install::Default) };
}

/// Restores the previous install state when dropped (including on unwind, so a
/// panicking query never leaks an install into the calling thread).
pub(crate) struct Guard {
    prev: Install,
}

impl Drop for Guard {
    fn drop(&mut self) {
        ACTIVE.with(|a| *a.borrow_mut() = self.prev);
    }
}

/// Atomically swaps the current install state with `s`, returning a [`Guard`] that
/// restores the previous state on drop.
fn set_install(s: Install) -> Guard {
    let prev = ACTIVE.with(|a| {
        let mut borrow = a.borrow_mut();
        let prev = *borrow;
        *borrow = s;
        prev
    });
    Guard { prev }
}

/// Installs a specific `DpConfig` on this thread, returning a guard that restores
/// the previous state on drop. Called by [`with_dp_planner`] / [`with_dp_planner_budget`].
pub(crate) fn install(cfg: DpConfig) -> Guard {
    set_install(Install::Enabled(cfg))
}

/// Returns the effective `DpConfig` for the current thread:
///
/// * `Install::Default` — returns `Some(DpConfig { max_subgraphs: DEFAULT_MAX_SUBGRAPHS })`.
/// * `Install::Enabled(cfg)` — returns `Some(cfg)`.
/// * `Install::Disabled` — returns `None` (greedy GOO).
pub(crate) fn active() -> Option<DpConfig> {
    ACTIVE.with(|a| match *a.borrow() {
        Install::Default => Some(DpConfig { max_subgraphs: DEFAULT_MAX_SUBGRAPHS }),
        Install::Enabled(cfg) => Some(cfg),
        Install::Disabled => None,
    })
}

/// Runs `f` with the DP join-order planner installed at the default subgraph budget:
/// every BGP the closure evaluates on this thread is planned by the DPccp enumerator
/// when it fits the budget and is connected, and by greedy GOO otherwise. The result
/// multiset of a BGP is independent of the chosen join order.
///
/// This is equivalent to the compiled-in default and is provided for backward
/// compatibility and explicit scoped-override semantics.
///
/// ```ignore
/// let result = sparq_engine::with_dp_planner(|| sparq_engine::query(&graph, sparql))?;
/// ```
pub fn with_dp_planner<T>(f: impl FnOnce() -> T) -> T {
    with_dp_planner_budget(DEFAULT_MAX_SUBGRAPHS, f)
}

/// Like [`with_dp_planner`] but with an explicit connected-subgraph budget: a BGP
/// whose join graph has more than `max_subgraphs` connected subgraphs falls back to
/// greedy GOO instead of running the DP (bounding planning cost). `max_subgraphs = 0`
/// disables the DP entirely (always greedy).
pub fn with_dp_planner_budget<T>(max_subgraphs: usize, f: impl FnOnce() -> T) -> T {
    let _guard = install(DpConfig { max_subgraphs });
    f()
}

/// Runs `f` with the DPccp join-order planner explicitly disabled for this thread:
/// every BGP evaluated inside the closure falls back to greedy GOO regardless of the
/// compiled-in default. This is the inverse of [`with_dp_planner`].
///
/// ```ignore
/// // Obtain the greedy baseline inside a scope that normally uses the default DPccp:
/// let greedy = sparq_engine::without_dp_planner(|| sparq_engine::query(&graph, sparql))?;
/// ```
pub fn without_dp_planner<T>(f: impl FnOnce() -> T) -> T {
    let _guard = set_install(Install::Disabled);
    f()
}

// ---- the join tree ------------------------------------------------------------

/// A (bushy) join tree over pattern indices, the output of the DP enumerator. The
/// executor evaluates it recursively: a `Leaf` scans one BGP pattern, a `Join`
/// natural-joins the two sub-results.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum JoinTree {
    /// Scan the BGP pattern at this index.
    Leaf(usize),
    /// Natural-join the two sub-trees.
    Join(Box<JoinTree>, Box<JoinTree>),
}

// ---- the query graph (cardinality/adjacency inputs) ---------------------------

#[cfg(test)]
thread_local! {
    pub(crate) static PAIR_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The planner's view of a BGP: per-pattern base cardinality, the pattern-adjacency
/// graph (an edge iff two patterns share a variable), and the shared-variable
/// statistics used to estimate a join's output cardinality. Built by the executor
/// from its `Prepared` patterns; the DP itself is graph-agnostic (pure arithmetic),
/// which keeps it unit-testable without a store.
pub(crate) struct QueryGraph {
    n: usize,
    /// Per-pattern single-pattern cardinality estimate.
    est: Vec<f64>,
    /// Per-pattern adjacency mask (bit `j` set iff patterns `i`,`j` share a variable).
    neigh: Vec<u64>,
    /// For each variable in two or more patterns, those patterns by its number of distinct
    /// values in them, smallest first, and what a pattern does to the size of a join with
    /// an earlier one.
    vars: Vec<Vec<(usize, f64)>>,
    /// The patterns of every variable, for the width of a result.
    var_pats: Vec<u64>,
    /// Per pattern, the neighbours whose range is in the same order, so that the two merge.
    ordered: Vec<u64>,
    /// Sets with a known size, the largest first: known size / estimate.
    known: Vec<(u64, f64)>,
    /// How many rows of an index are read in the time of one lookup.
    pub(crate) probe: f64,
    /// The splits that the last plan compared.
    pub(crate) splits: std::cell::Cell<usize>,
}

impl QueryGraph {
    /// Builds a `QueryGraph` from raw per-pattern / per-variable statistics.
    ///
    /// * `est[p]` — single-pattern cardinality estimate of pattern `p`.
    /// * `var_pats[k]` — bitmask of patterns containing variable `k`.
    /// * `var_ndv[k]` — `(pattern, distinct-value estimate)` for each pattern of variable `k`.
    ///
    /// `neigh` (pattern adjacency) is derived: two patterns are adjacent iff some
    /// variable appears in both.
    pub(crate) fn build(
        est: Vec<f64>,
        var_pats: Vec<u64>,
        var_ndv: Vec<Vec<(usize, f64)>>,
    ) -> QueryGraph {
        let n = est.len();
        let mut neigh = vec![0u64; n];
        let mut vars = Vec::new();
        for (pats, mut ndv) in var_pats.iter().copied().zip(var_ndv) {
            if pats.count_ones() >= 2 {
                ndv.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
                let all = ndv.last().map_or(1.0, |&(_, d)| d.max(1.0));
                for (_, d) in &mut ndv {
                    let keys = d.max(1.0);
                    *d = (keys / all).sqrt() / keys;
                }
                // Every pair of patterns sharing this variable is adjacent.
                let mut m = pats;
                while m != 0 {
                    let p = m.trailing_zeros() as usize;
                    m &= m - 1;
                    neigh[p] |= pats & !(1u64 << p);
                }
                vars.push(ndv);
            }
        }
        QueryGraph {
            n,
            est,
            neigh,
            vars,
            var_pats,
            ordered: Vec::new(),
            known: Vec::new(),
            probe: crate::exec::BIND_PROBE_COST as f64,
            splits: Default::default(),
        }
    }

    /// Takes note of the pairs of ranges in the same order, which merge without a hash table.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn prefer_pairs(mut self, merges: impl Fn(usize, usize) -> bool) -> Self {
        self.ordered = (0..self.n)
            .map(|i| {
                let near = (0..self.n).filter(|&j| self.neigh[i] & (1 << j) != 0);
                near.filter(|&j| merges(i, j))
                    .fold(0, |mask, j| mask | 1 << j)
            })
            .collect();
        self
    }

    /// The union of the neighbours of every node in `s`, excluding `s` itself.
    #[inline]
    fn neighborhood(&self, s: u64) -> u64 {
        let mut out = 0u64;
        let mut m = s;
        while m != 0 {
            let v = m.trailing_zeros() as usize;
            m &= m - 1;
            out |= self.neigh[v];
        }
        out & !s
    }

    /// `{0,1,…,i}` — the nodes with index ≤ `i`.
    #[inline]
    fn b(&self, i: usize) -> u64 {
        // i < MAX_PATTERNS ≤ 63, so `1 << (i+1)` never overflows `u64`.
        (1u64 << (i + 1)) - 1
    }

    /// Whether the sub-graph induced by `mask` is connected (single component).
    fn is_connected(&self, mask: u64) -> bool {
        if mask == 0 {
            return true;
        }
        let start = mask & mask.wrapping_neg();
        let mut seen = start;
        let mut frontier = start;
        while frontier != 0 {
            let mut next = 0u64;
            let mut f = frontier;
            while f != 0 {
                let v = f.trailing_zeros() as usize;
                f &= f - 1;
                next |= self.neigh[v] & mask & !seen;
            }
            seen |= next;
            frontier = next;
        }
        seen == mask
    }

    /// Estimated output cardinality of joining every pattern in the set `s`.
    ///
    /// If the smallest key domain is contained in the others, the output is its size times
    /// each input's rows per key: divide by every distinct count except the smallest. Keys
    /// can also be missing from an input, as likely as its domain is small among all keys of
    /// the variable. The square root lies halfway between the two assumptions. It lets an
    /// input with few keys come before one that has them all.
    ///
    /// Sets with a known size correct the estimate of every set that contains them.
    pub(crate) fn card(&self, s: u64) -> f64 {
        let mut c = 1.0f64;
        let mut open = s;
        for &(known, factor) in &self.known {
            if known & open == known {
                open &= !known;
                c *= factor;
            }
        }
        let mut m = s;
        while m != 0 {
            let p = m.trailing_zeros() as usize;
            m &= m - 1;
            c *= self.est[p];
        }
        for v in &self.vars {
            // The first is the minimum in THIS subset. Subsets come in no order, so there is
            // no branch for the CPU to guess.
            let mut joined = 0;
            for &(p, factor) in v {
                let here = s >> p & 1;
                c *= [1.0, factor][(here & joined) as usize];
                joined |= here;
            }
        }
        // Map an overflowed (+∞, the product of many large `est[p]`) or ill-defined
        // (NaN — e.g. ∞/∞ when the product AND a distinct-value power both saturate)
        // cardinality to a large FINITE sentinel so it ranks as the WORST plan. A bare
        // `max(0.0)` would silently fold NaN → 0.0 (`f64::max` returns the non-NaN
        // operand), making the DP PREFER the pathological join instead of avoiding it.
        // sq-iywur
        if c.is_finite() {
            c.max(0.0)
        } else {
            f64::MAX
        }
    }

    /// Corrects the estimate of the set `s`.
    pub(crate) fn set_card(&mut self, s: u64, size: f64) {
        self.known.retain(|(known, _)| *known != s);
        let known = std::mem::take(&mut self.known);
        let factor = size / self.card(s);
        self.known = known;
        if factor.is_finite() {
            let larger = |(known, other): &(u64, f64)| {
                (known.count_ones(), *other) > (s.count_ones(), factor)
            };
            let at = self.known.partition_point(larger);
            self.known.insert(at, (s, factor));
        }
    }

    /// All pairs of patterns that share a variable.
    pub(crate) fn pairs(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let near = move |a: usize| (a + 1..self.n).filter(move |b| self.neigh[a] & (1 << b) != 0);
        (0..self.n).flat_map(move |a| near(a).map(move |b| (a, b)))
    }

    /// The pattern of `rest` that joins the set `s` with the fewest rows.
    pub(crate) fn smallest_neighbour(&self, s: u64, rest: u64) -> Option<usize> {
        let near = self.neighborhood(s) & rest;
        (0..self.n)
            .filter(|p| near & (1 << p) != 0)
            .min_by(|&a, &b| self.card(s | 1 << a).total_cmp(&self.card(s | 1 << b)))
    }

    /// The cost of a plan.
    pub(crate) fn cost(&self, tree: &JoinTree) -> f64 {
        self.sum(tree, &mut |l, r| self.join_cost(l, r)).0
    }

    fn join_cost(&self, l: u64, r: u64) -> f64 {
        let input = |s: u64| {
            if s.is_power_of_two() {
                return Entry::leaf(self.est[s.trailing_zeros() as usize]);
            }
            let rows = self.card(s);
            Entry {
                left: s,
                rows,
                input: EITHER.map(|either| either * rows),
                ..Entry::NONE
            }
        };
        Entry::join(self, l | r, l).cost_of(self, &input(l), &input(r))
    }

    /// Adds up `f` over the inputs of each join.
    fn sum(&self, tree: &JoinTree, f: &mut impl FnMut(u64, u64) -> f64) -> (f64, u64) {
        match tree {
            JoinTree::Leaf(i) => (0.0, 1 << i),
            JoinTree::Join(l, r) => {
                let ((a, l), (b, r)) = (self.sum(l, f), self.sum(r, f));
                (a + b + f(l, r), l | r)
            }
        }
    }

    /// The cost of writing the rows of the set `s`. Among equal sizes the width takes ranges
    /// without a new variable first: they can only drop rows.
    fn output_cost(&self, s: u64, rows: f64) -> f64 {
        let width = self.var_pats.iter().filter(|&&pats| pats & s != 0).count();
        rows * (1.0 + width as f64 / 8.0)
    }

    /// Whether all ranges of `s` are in the same order.
    fn merges(&self, s: u64) -> bool {
        let first = s.trailing_zeros() as usize;
        self.ordered
            .get(first)
            .is_some_and(|o| s == o & s | 1 << first)
    }

    // ---- connected-subgraph counting (budget pre-check) -----------------------

    /// Counts the connected subgraphs of the join graph, stopping as soon as the
    /// count exceeds `cap` (so the work is bounded by `cap`, not by `2ⁿ`). Used to
    /// decide whether to run the DP or fall back to greedy.
    fn count_csg(&self, cap: usize) -> usize {
        let mut count = 0usize;
        for i in (0..self.n).rev() {
            count += 1; // the singleton {i}
            if count > cap {
                return count;
            }
            let mut overflow = false;
            self.count_csg_rec(1u64 << i, self.b(i), &mut count, cap, &mut overflow);
            if overflow {
                return count;
            }
        }
        count
    }

    fn count_csg_rec(&self, s: u64, x: u64, count: &mut usize, cap: usize, overflow: &mut bool) {
        let n = self.neighborhood(s) & !x;
        let mut sub = n;
        while sub != 0 {
            *count += 1;
            if *count > cap {
                *overflow = true;
                return;
            }
            sub = sub.wrapping_sub(1) & n;
        }
        let mut sub = n;
        while sub != 0 {
            self.count_csg_rec(s | sub, x | n, count, cap, overflow);
            if *overflow {
                return;
            }
            sub = sub.wrapping_sub(1) & n;
        }
    }

    // ---- the DPccp csg-cmp-pair enumeration -----------------------------------

    /// Enumerates every connected-subgraph / connected-complement pair `(s1, s2)`
    /// (disjoint, each connected, joined by ≥1 edge) exactly once, and after every pair
    /// whose union is `s1` or `s2`: complements only have nodes above the seed, whose turn
    /// came before, and extensions grow in ascending order, a subset before its supersets.
    ///
    /// Returns `false` (aborting the walk) as soon as more than `cap` pairs have been
    /// emitted, so the caller can bound the planning time even though the
    /// pair count grows super-linearly in the connected-subgraph budget. Generic over
    /// `F: FnMut` (rather than `&mut dyn FnMut`) so the hot per-emission call inlines
    /// and carries no vtable indirection.
    fn enumerate_csg_cmp_pairs<F: FnMut(u64, u64)>(&self, cap: usize, emit: &mut F) -> bool {
        #[cfg(test)]
        PAIR_WALKS.set(PAIR_WALKS.get() + 1);
        let mut count = 0usize;
        for i in (0..self.n).rev() {
            let s1 = 1u64 << i;
            if !self.emit_csg_cmp(s1, cap, &mut count, emit) {
                return false;
            }
            if !self.enumerate_csg_rec(s1, self.b(i), cap, &mut count, emit) {
                return false;
            }
        }
        true
    }

    /// Grows the connected subgraph `s` (whose minimum node fixed the outer seed),
    /// emitting the complements of each larger connected subgraph it reaches. Returns
    /// `false` once `*count` exceeds `cap`.
    fn enumerate_csg_rec<F: FnMut(u64, u64)>(&self, s: u64, x: u64, cap: usize, count: &mut usize, emit: &mut F) -> bool {
        let n = self.neighborhood(s) & !x;
        let mut sub = n & n.wrapping_neg();
        while sub != 0 {
            if !self.emit_csg_cmp(s | sub, cap, count, emit) {
                return false;
            }
            sub = sub.wrapping_sub(n) & n;
        }
        let mut sub = n & n.wrapping_neg();
        while sub != 0 {
            if !self.enumerate_csg_rec(s | sub, x | n, cap, count, emit) {
                return false;
            }
            sub = sub.wrapping_sub(n) & n;
        }
        true
    }

    /// For a connected subgraph `s1`, enumerates and emits all its connected
    /// complements (each with minimum node greater than `min(s1)`, so each unordered
    /// pair is emitted once). Returns `false` once `*count` exceeds `cap`.
    fn emit_csg_cmp<F: FnMut(u64, u64)>(&self, s1: u64, cap: usize, count: &mut usize, emit: &mut F) -> bool {
        let min = s1.trailing_zeros() as usize;
        let x = s1 | self.b(min);
        let nbh = self.neighborhood(s1) & !x;
        // Descending index over the neighbourhood seeds. The forbidden set passed to
        // the growth is `x ∪ (B(v) ∩ nbh)` — NOT `x ∪ B(v)`: we must forbid only the
        // OTHER neighbourhood seeds with index ≤ v (to emit each pair once), while
        // still allowing the complement to grow *inward* to lower-indexed nodes that
        // are not themselves adjacent to `s1` (e.g. a complement `{2,3}` reached via
        // its non-minimum node 3). Forbidding all of `B(v)` would drop those pairs.
        let mut m = nbh;
        while m != 0 {
            let v = 63 - m.leading_zeros() as usize;
            m &= !(1u64 << v);
            let s2 = 1u64 << v;
            emit(s1, s2);
            *count += 1;
            if *count > cap {
                return false;
            }
            if !self.enumerate_cmp_rec(s1, s2, x | (self.b(v) & nbh), cap, count, emit) {
                return false;
            }
        }
        true
    }

    /// Grows the connected complement `s2` of `s1`, emitting `(s1, s2∪s')` for each
    /// larger connected complement reachable within the allowed node set. Returns
    /// `false` once `*count` exceeds `cap`.
    fn enumerate_cmp_rec<F: FnMut(u64, u64)>(&self, s1: u64, s2: u64, x: u64, cap: usize, count: &mut usize, emit: &mut F) -> bool {
        let n = self.neighborhood(s2) & !x;
        let mut sub = n & n.wrapping_neg();
        while sub != 0 {
            emit(s1, s2 | sub);
            *count += 1;
            if *count > cap {
                return false;
            }
            sub = sub.wrapping_sub(n) & n;
        }
        let mut sub = n & n.wrapping_neg();
        while sub != 0 {
            if !self.enumerate_cmp_rec(s1, s2 | sub, x | n, cap, count, emit) {
                return false;
            }
            sub = sub.wrapping_sub(n) & n;
        }
        true
    }
}

// What a join does per row. One is about the time that it takes to write a row.
const READ: f64 = 0.7;
/// Of a merge of two sorted inputs, and of a hash join.
const EITHER: [f64; 2] = [0.5, 0.8];
/// Building a hash table costs this much more than looking it up.
const BUILD: f64 = 2.7;
/// Two ranges merge in place.
const MERGE: f64 = 0.35;
/// Looking a key up in an index, for each row that is read in the same time.
const LOOK_UP: f64 = 0.375;

/// The cheapest split of a subset, or one pattern. Each child is a smaller subset whose
/// entry is final by the time we process the parent.
#[derive(Clone, Copy)]
struct Entry {
    /// Left child mask, or zero for a pattern. The disjoint right child is
    /// the rest of the parent mask.
    left: u64,
    rows: f64,
    cost: f64,
    /// The cost with that of being an input of a merge and of a hash join.
    input: [f64; 2],
    /// The cost of writing its rows. It depends only on the subset, so compute it once
    /// across all splits.
    output: f64,
    /// Whether its ranges are not all in the same order.
    unsorted: bool,
}

impl Entry {
    /// No split yet: the size of a subset without one is never needed.
    const NONE: Self = Self {
        left: 0,
        rows: 0.0,
        cost: f64::INFINITY,
        input: [0.0; 2],
        output: 0.0,
        unsorted: false,
    };

    fn leaf(rows: f64) -> Self {
        let input = EITHER.map(|either| (READ + either) * rows);
        Self {
            rows,
            cost: 0.0,
            input,
            ..Self::NONE
        }
    }

    fn join(qg: &QueryGraph, s: u64, first_left: u64) -> Self {
        let rows = qg.card(s);
        Self {
            left: first_left,
            rows,
            output: qg.output_cost(s, rows),
            input: [f64::INFINITY; 2],
            unsorted: !qg.merges(s),
            ..Self::NONE
        }
    }

    /// Considers a split, the first one after the size of the subset.
    fn split(&mut self, qg: &QueryGraph, (s1, l): (u64, &Entry), (s2, r): (u64, &Entry)) {
        if self.left == 0 {
            *self = Self::join(qg, s1 | s2, s1);
        }
        self.consider(qg, s1, (l, r));
    }

    #[inline]
    fn consider(&mut self, qg: &QueryGraph, left: u64, (l, r): (&Entry, &Entry)) {
        let cost = self.cost_of(qg, l, r);
        if cost < self.cost {
            self.cost = cost;
            self.input = EITHER.map(|either| cost + either * self.rows);
            self.left = left;
        }
    }

    /// The cost of this set as a join of `l` and `r`.
    #[inline]
    fn cost_of(&self, qg: &QueryGraph, l: &Entry, r: &Entry) -> f64 {
        let kind = usize::from(self.unsorted);
        let build = [0.0, BUILD][kind] * l.rows.min(r.rows);
        let mut cost = l.input[kind] + r.input[kind] + build;
        if l.left == 0 || r.left == 0 {
            cost = cost.min(self.cost_of_range(qg.probe, l, r));
        }
        cost + self.output
    }

    /// The same if a range is not read as a whole.
    fn cost_of_range(&self, probe: f64, l: &Entry, r: &Entry) -> f64 {
        if !self.unsorted && l.left == r.left {
            let (few, many) = (l.rows.min(r.rows), l.rows.max(r.rows));
            return MERGE * (few + many.min(probe * few));
        }
        let look_up = |keys: &Entry, range: &Entry| {
            if range.left == 0 && range.rows > probe * keys.rows {
                keys.input[0] + (LOOK_UP * probe - EITHER[0]) * keys.rows
            } else {
                f64::INFINITY
            }
        };
        look_up(l, r).min(look_up(r, l))
    }
}

/// Follow the winning splits once, keeping boxed trees out of the DP table.
fn materialize_tree(split: &impl Fn(u64) -> Option<u64>, s: u64) -> Option<JoinTree> {
    let left = split(s)?;
    if left == 0 {
        return Some(JoinTree::Leaf(s.trailing_zeros() as usize));
    }
    Some(JoinTree::Join(
        Box::new(materialize_tree(split, left)?),
        Box::new(materialize_tree(split, s ^ left)?),
    ))
}

/// Runs the DPccp enumerator over `qg`, returning the minimum-cost bushy join tree
/// spanning **all** patterns, or `None` — meaning "fall back to greedy GOO" — when:
///
/// * there are fewer than **3** patterns or more than `MAX_PATTERNS` — for n=1 there is
///   nothing to order; for n=2 greedy GOO is already `Cout`-optimal (there is exactly one
///   connected join, and greedy seeds from the more selective pattern) and carries less
///   overhead than the full DPccp enumeration path. sq-7d3dj.30.5
/// * the BGP join graph is disconnected (no single connected plan; greedy does the
///   cross products);
/// * the connected-subgraph count exceeds `max_subgraphs` (DP-table budget guard); or
/// * the csg/cmp pair count exceeds `max_subgraphs * PAIR_BUDGET_FACTOR` (a separate
///   guard: pairs grow super-linearly in the subgraph count, so this is what bounds the
///   planning time even for a very large `max_subgraphs`).
pub(crate) fn plan(qg: &QueryGraph, max_subgraphs: usize) -> Option<JoinTree> {
    // Every nonempty subset of a clique is connected. Only index all
    // masks directly when the table fits the default subgraph bound.
    let n = qg.n;
    if (3..=DEFAULT_MAX_SUBGRAPHS.ilog2() as usize).contains(&n)
        && qg.neigh.iter().all(|m| m.count_ones() as usize == n - 1)
    {
        return plan_clique(qg, max_subgraphs);
    }
    plan_general(qg, max_subgraphs)
}

fn plan_general(qg: &QueryGraph, max_subgraphs: usize) -> Option<JoinTree> {
    let n = qg.n;
    if !(3..=MAX_PATTERNS).contains(&n) || max_subgraphs == 0 {
        return None;
    }
    // `n <= MAX_PATTERNS` (63) after the guard above, so the shift never overflows and
    // the full set is always `(1 << n) - 1` — no `n == 64` special case is reachable.
    let full: u64 = (1u64 << n) - 1;
    if !qg.is_connected(full) {
        return None;
    }
    if n <= DIRECT_TABLE && full as usize <= max_subgraphs {
        let mut best = vec![Entry::NONE; full as usize + 1];
        (0..n).for_each(|v| best[1 << v] = Entry::leaf(qg.est[v]));
        fill(qg, max_subgraphs, |s1, s2| {
            let (l, r) = (best[s1 as usize], best[s2 as usize]);
            best[(s1 | s2) as usize].split(qg, (s1, &l), (s2, &r));
        })?;
        return materialize_tree(&|mask| Some(best[mask as usize].left), full);
    }

    let subgraphs = qg.count_csg(max_subgraphs);
    if subgraphs > max_subgraphs {
        return None;
    }
    let mut best = FxHashMap::with_capacity_and_hasher(subgraphs, Default::default());
    best.extend((0..n).map(|v| (1u64 << v, Entry::leaf(qg.est[v]))));
    fill(qg, max_subgraphs, |s1, s2| {
        let (l, r) = (best[&s1], best[&s2]);
        best.entry(s1 | s2)
            .or_insert(Entry::NONE)
            .split(qg, (s1, &l), (s2, &r));
    })?;
    materialize_tree(&|mask| best.get(&mask).map(|entry| entry.left), full)
}

/// Calls `split` for every pair, unless there are too many.
fn fill(qg: &QueryGraph, max_subgraphs: usize, mut split: impl FnMut(u64, u64)) -> Option<()> {
    let mut pairs = 0;
    let cap = max_subgraphs.saturating_mul(PAIR_BUDGET_FACTOR);
    let done = qg.enumerate_csg_cmp_pairs(cap, &mut |s1, s2| {
        pairs += 1;
        split(s1, s2);
    });
    qg.splits.set(pairs);
    done.then_some(())
}

/// Score a complete join graph without walking its edges.
/// Each child mask is strictly smaller than its parent, so numerical order
/// finalizes both children before any split uses them.
fn plan_clique(qg: &QueryGraph, max_subgraphs: usize) -> Option<JoinTree> {
    let full = (1usize << qg.n) - 1;
    // Each pattern is left, right or absent. Exclude empty sides and
    // count each unordered split once, using the same caps as enumerate.
    let pairs = (3usize.pow(qg.n as u32) - 1) / 2 - full;
    if full > max_subgraphs || pairs > max_subgraphs.saturating_mul(PAIR_BUDGET_FACTOR) {
        return None;
    }

    qg.splits.set(pairs);
    let mut best = Vec::with_capacity(full + 1);
    best.push(Entry::NONE); // mask zero is unused
    for s in 1..=full {
        if s.is_power_of_two() {
            best.push(Entry::leaf(qg.est[s.trailing_zeros() as usize]));
            continue;
        }
        // The same order as in `enumerate_csg_cmp_pairs`, so that ties end the same: the
        // lowest pattern with each subset of the others in turn, except all of them.
        let first = s & s.wrapping_neg();
        let rest = s ^ first;
        let mut entry = Entry::join(qg, s as u64, first as u64);
        let mut sub = 0;
        while sub != rest {
            let left = first | sub;
            entry.consider(qg, left as u64, (&best[left], &best[s ^ left]));
            sub = sub.wrapping_sub(rest) & rest;
        }
        best.push(entry);
    }
    materialize_tree(&|mask| Some(best[mask as usize].left), full as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a `QueryGraph` from an adjacency-free description: per-pattern est plus
    /// a list of `(pattern-mask, ndv)` variables. `ndv` is applied uniformly to every
    /// pattern in the mask.
    fn qg(est: &[f64], vars: &[(u64, f64)]) -> QueryGraph {
        let mut var_pats = Vec::new();
        let mut var_ndv = Vec::new();
        for &(pats, ndv) in vars {
            var_pats.push(pats);
            let mut v = Vec::new();
            let mut m = pats;
            while m != 0 {
                let p = m.trailing_zeros() as usize;
                m &= m - 1;
                v.push((p, ndv));
            }
            var_ndv.push(v);
        }
        QueryGraph::build(est.to_vec(), var_pats, var_ndv)
    }

    /// Independent, obviously-correct reference: the minimum `Cout` over all bushy
    /// join trees, via a plain subset DP in increasing popcount order (subsets always
    /// precede supersets, so no ordering subtlety). Returns `None` if `full` is
    /// disconnected.
    fn ref_opt_cost(qg: &QueryGraph, n: usize) -> Option<f64> {
        let full: u64 = (1u64 << n) - 1;
        if !qg.is_connected(full) {
            return None;
        }
        let mut cost = vec![f64::INFINITY; 1usize << n];
        // Order subsets by popcount so every proper subset is solved first.
        let mut masks: Vec<u64> = (1u64..(1u64 << n)).collect();
        masks.sort_by_key(|m| m.count_ones());
        for &s in &masks {
            if s.count_ones() == 1 {
                cost[s as usize] = 0.0;
                continue;
            }
            if !qg.is_connected(s) {
                continue;
            }
            let mut sub = (s - 1) & s;
            while sub != 0 {
                let comp = s ^ sub;
                // Both halves connected and connected to each other (share an edge).
                if qg.is_connected(sub)
                    && qg.is_connected(comp)
                    && qg.neighborhood(sub) & comp != 0
                {
                    let c = cost[sub as usize] + cost[comp as usize] + qg.join_cost(sub, comp);
                    if c < cost[s as usize] {
                        cost[s as usize] = c;
                    }
                }
                sub = (sub - 1) & s;
            }
        }
        Some(cost[full as usize])
    }

    #[test]
    fn cardinality_divides_by_every_domain_but_the_smallest() {
        // Two rows per key everywhere. The largest domain counts as all keys.
        let g = QueryGraph::build(
            vec![32.0, 2.0, 8.0],
            vec![0b111],
            vec![vec![(0, 16.0), (1, 1.0), (2, 4.0)]],
        );
        assert_eq!(g.card(0b011), 4.0);
        assert_eq!(g.card(0b101), 16.0);
        assert_eq!(g.card(0b110), 2.0);
        assert_eq!(g.card(0b111), 4.0);
    }

    #[test]
    fn a_known_size_corrects_every_set_that_contains_it() {
        let new = || {
            qg(
                &[100.0; 4],
                &[(0b0011, 100.0), (0b0110, 50.0), (0b1100, 20.0)],
            )
        };
        let (before, mut g) = (new(), new());
        g.set_card(0b0011, 700.0);
        assert_eq!(g.card(0b0011), 700.0);
        assert_eq!(g.card(0b0111), 7.0 * before.card(0b0111));
        assert_eq!(g.card(0b0110), before.card(0b0110));
        // Two disjoint sets count both, a larger one replaces those that it contains.
        g.set_card(0b1100, 1000.0);
        assert_eq!(g.card(0b1111), 14.0 * before.card(0b1111));
        g.set_card(0b0111, 30.0);
        assert_eq!(g.card(0b0111), 30.0);
        assert_eq!(g.card(0b0011), 700.0);
        g.set_card(0b0111, 60.0);
        assert_eq!(g.card(0b0111), 60.0);
        assert_eq!(
            g.card(0b1111),
            before.card(0b1111) * 60.0 / before.card(0b0111)
        );
        // An estimate of zero has no factor.
        let mut g = qg(&[0.0, 5.0], &[(0b11, 5.0)]);
        g.set_card(0b11, 3.0);
        assert_eq!(g.card(0b11), 0.0);
    }

    #[test]
    fn a_join_without_a_finite_size_is_the_last_choice() {
        use JoinTree::Leaf;
        let mut g = qg(&[1e200, 1e200, 1.0], &[(0b111, 1.0)]);
        g.set_card(0b111, 10.0);
        let JoinTree::Join(l, r) = &plan(&g, 4096).unwrap() else {
            panic!("three patterns join");
        };
        assert!(
            [l, r].iter().all(|t| ***t != Leaf(2)),
            "starts with the largest join"
        );
    }

    #[test]
    fn a_cheap_lookup_saves_reading_a_range() {
        // A large range can join the ten rows by lookups, or a smaller one by reading it.
        let plan_at = |probe: f64| {
            let vars = vec![vec![(0, 10.0), (1, 2000.0)], vec![(0, 10.0), (2, 100.0)]];
            let mut g = QueryGraph::build(vec![10.0, 2000.0, 100.0], vec![0b011, 0b101], vars);
            g.probe = probe;
            g.cost(&plan(&g, 4096).unwrap())
        };
        assert!(plan_at(8.0) < plan_at(32.0));
        assert!(plan_at(32.0) < plan_at(400.0));
        // Lookups that cost more than reading the ranges do not happen.
        assert_eq!(plan_at(400.0), plan_at(800.0));
    }

    #[test]
    fn a_star_starts_with_the_input_that_misses_keys() {
        // Joining the smallest input 0 with either range gives as many rows if no key is
        // missing. Input 2 has only some of the keys.
        let g = QueryGraph::build(
            vec![10.0, 1000.0, 200.0],
            vec![0b111],
            vec![vec![(0, 10.0), (1, 1000.0), (2, 200.0)]],
        );
        let tree = plan(&g, 4096).unwrap();
        let JoinTree::Join(l, r) = &tree else {
            panic!("three patterns join");
        };
        let last = [l, r]
            .into_iter()
            .find(|t| matches!(***t, JoinTree::Leaf(_)));
        assert_eq!(last.unwrap().as_ref(), &JoinTree::Leaf(1));
    }

    #[test]
    fn ordered_ranges_join_before_a_hash_join_of_the_same_size() {
        use JoinTree::{Join, Leaf};
        for merges in [(0, 1), (0, 2), (1, 2)] {
            let g = qg(&[10.0; 3], &[(0b111, 10.0)])
                .prefer_pairs(|i, j| (i.min(j), i.max(j)) == merges);
            let tree = plan(&g, 4096).unwrap();
            let Join(l, r) = &tree else {
                panic!("three patterns join");
            };
            let pair = if matches!(**l, Join(..)) { l } else { r };
            assert_eq!(
                **pair,
                Join(Box::new(Leaf(merges.0)), Box::new(Leaf(merges.1)))
            );
        }
    }

    #[test]
    fn a_star_starts_with_ranges_that_add_no_variable() {
        for wide in 0..3 {
            // This pattern also binds a variable that no other pattern has.
            let g = qg(&[10.0; 3], &[(0b111, 10.0), (1 << wide, 10.0)]);
            let tree = plan(&g, 4096).unwrap();
            let JoinTree::Join(l, r) = &tree else {
                panic!("three patterns join");
            };
            assert!([l, r].iter().any(|t| ***t == JoinTree::Leaf(wide)));
        }
    }

    #[test]
    fn chain_of_three_optimal_order() {
        // ?a p ?b . ?b q ?c . ?c r ?d  — a 3-pattern chain. The middle pattern (1)
        // is huge; the ends (0,2) are tiny and each shares one variable with 1.
        // Optimal joins the two cheap ends against the middle, never the two ends
        // together (no shared variable ⇒ cross product) — which greedy could also
        // find, but here we assert the DP returns THE optimal cost.
        let g = qg(&[10.0, 100_000.0, 10.0], &[(0b011, 5.0), (0b110, 5.0)]);
        let tree = plan(&g, 4096).expect("connected 3-chain must plan");
        let (cost, span) = g.sum(&tree, &mut |l, r| g.join_cost(l, r));
        assert_eq!(span, 0b111, "tree must span all patterns");
        assert_eq!(Some(cost), ref_opt_cost(&g, 3), "DP must match brute-force optimum");
    }

    #[test]
    fn clique_plans_match_general_splits_and_decline_missing_edges() {
        let check = |g: &QueryGraph, clique: bool| {
            let budget = g.count_csg(usize::MAX);
            assert!(plan(g, budget - 1).is_none());
            let expected = plan_general(g, budget).unwrap();
            PAIR_WALKS.take();
            let actual = plan(g, budget).unwrap();
            assert_eq!(PAIR_WALKS.take(), usize::from(!clique));
            assert_eq!(actual, expected);
            // A larger budget allows a table with a place for every subset.
            assert_eq!(plan_general(g, 1 << g.n), Some(expected));
        };

        // Each edge can come from a different variable. Removing just
        // the last one keeps the graph connected but rules out a clique.
        let triangle = [(0b011, 2.), (0b101, 3.), (0b110, 4.)];
        check(&qg(&[10.; 3], &triangle), true);
        check(&qg(&[10.; 3], &triangle[..2]), false);

        let mut seed = 31_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            seed >> 32
        };
        for n in 3..=8 {
            let full = (1u64 << n) - 1;
            for case in 0..16 {
                let est: Vec<_> = (0..n)
                    .map(|_| match case {
                        0 => 1.,
                        1 => f64::MAX,
                        _ => (next() % 100) as f64,
                    })
                    .collect();
                // Half of the graphs miss some edges of the last pattern.
                let pats = [full >> (case / 2 % 2), next() & full | 1 | 1 << (n - 1)];
                let ndv = pats.map(|pats| {
                    let near = (0..n).filter(|p| pats >> p & 1 == 1);
                    near.map(|p| (p, (next() % 10 + 1) as f64)).collect()
                });
                let g = QueryGraph::build(est, pats.into(), ndv.into());
                check(&g, pats.contains(&full));
            }
        }
    }

    #[test]
    fn star_of_four_optimal() {
        // A 4-pattern star: patterns 1,2,3 each share the centre variable with 0.
        let g = qg(&[50.0, 20.0, 5.0, 100.0], &[(0b1111, 10.0)]);
        let tree = plan(&g, 4096).expect("connected star must plan");
        let (cost, span) = g.sum(&tree, &mut |l, r| g.join_cost(l, r));
        assert_eq!(span, 0b1111);
        assert_eq!(Some(cost), ref_opt_cost(&g, 4));
    }

    // Any temporary candidate trees would be dropped before plan returns.
    thread_local! {
        static TREE_DROPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    impl Drop for JoinTree {
        fn drop(&mut self) {
            TREE_DROPS.set(TREE_DROPS.get() + 1);
        }
    }

    #[test]
    fn only_the_winning_tree_is_materialized() {
        use JoinTree::Leaf;
        let join = |l, r| JoinTree::Join(Box::new(l), Box::new(r));

        // Pin the planner's child order for tied costs and for a
        // skewed cycle where later splits improve on earlier candidates.
        let cases = [
            (
                qg(&[10.0; 8], &[(0xff, 5.0)]),
                join(
                    join(Leaf(0), join(Leaf(1), Leaf(2))),
                    join(
                        join(Leaf(3), Leaf(4)),
                        join(Leaf(5), join(Leaf(6), Leaf(7))),
                    ),
                ),
            ),
            (
                qg(
                    &[10.0, 100_000.0, 20.0, 500.0, 5.0, 2000.0, 40.0, 100.0],
                    &[
                        (0x03, 5.0),
                        (0x06, 10.0),
                        (0x0c, 20.0),
                        (0x18, 5.0),
                        (0x30, 5.0),
                        (0x60, 10.0),
                        (0xc0, 20.0),
                        (0x81, 5.0),
                        (0x55, 5.0),
                    ],
                ),
                join(
                    join(
                        join(
                            join(join(join(Leaf(0), Leaf(4)), Leaf(6)), Leaf(7)),
                            Leaf(5),
                        ),
                        join(Leaf(2), Leaf(3)),
                    ),
                    Leaf(1),
                ),
            ),
        ];
        for (g, expected) in cases {
            TREE_DROPS.set(0);
            let tree = plan(&g, DEFAULT_MAX_SUBGRAPHS).expect("connected graph must plan");
            assert_eq!(tree, expected);
            assert_eq!(TREE_DROPS.get(), 0, "discarded a candidate tree");
            drop(tree);
            assert_eq!(TREE_DROPS.get(), 2 * g.n - 1, "one node per leaf and join");
        }
    }

    #[test]
    fn disconnected_falls_back() {
        // Two patterns sharing no variable ⇒ disconnected ⇒ None (greedy handles it).
        let g = qg(&[10.0, 10.0], &[(0b01, 3.0), (0b10, 3.0)]);
        assert!(plan(&g, 4096).is_none());
    }

    #[test]
    fn single_pattern_falls_back() {
        let g = qg(&[10.0], &[]);
        assert!(plan(&g, 4096).is_none());
    }

    #[test]
    fn budget_zero_falls_back() {
        // n=2 now returns None for any budget (n<3 threshold), and zero budget would
        // also trip for n>=3. Use n=3 to test the budget-zero guard specifically.
        let g = qg(&[10.0, 20.0, 30.0], &[(0b011, 4.0), (0b110, 4.0)]);
        assert!(plan(&g, 0).is_none(), "a zero budget must always fall back to greedy");
    }

    /// For n=2 connected BGPs, DPccp adds overhead without benefit — greedy GOO is
    /// already optimal (one join order). `plan()` must return `None`. sq-7d3dj.30.5
    #[test]
    fn two_pattern_bgp_falls_back_to_greedy() {
        let g = qg(&[10.0, 20.0], &[(0b11, 4.0)]);
        assert!(plan(&g, 4096).is_none(), "n=2 connected BGP must fall back (n<3 threshold)");
        assert!(plan(&g, DEFAULT_MAX_SUBGRAPHS).is_none(), "n=2 must fall back at default budget");
    }

    #[test]
    fn tight_budget_falls_back_on_clique() {
        // A 5-clique has 2^5-1 = 31 connected subgraphs; a budget of 8 must trip.
        let g = qg(
            &[10.0, 10.0, 10.0, 10.0, 10.0],
            &[(0b11111, 7.0), (0b01111, 6.0), (0b00111, 5.0)],
        );
        assert!(plan(&g, 8).is_none(), "clique above budget must fall back");
        // With a generous budget it plans and matches the optimum.
        let tree = plan(&g, 4096).expect("clique within budget plans");
        let (cost, span) = g.sum(&tree, &mut |l, r| g.join_cost(l, r));
        assert_eq!(span, 0b11111);
        assert_eq!(Some(cost), ref_opt_cost(&g, 5));
    }

    #[test]
    fn pair_budget_aborts_enumeration() {
        // The csg/cmp pair count grows ≈3ⁿ while the subgraph budget bounds ≈2ⁿ, so the
        // pair cap is a distinct guard. A 6-clique emits 301 unordered pairs; enumerating
        // with a tiny cap must abort early and never materialise more than `cap + 1`,
        // so `max_subgraphs` reliably bounds the planner's `pairs` allocation.
        let g = qg(&[10.0; 6], &[(0b111111, 5.0)]);
        let mut pairs = Vec::new();
        let completed = g.enumerate_csg_cmp_pairs(4, &mut |s1, s2| pairs.push((s1, s2)));
        assert!(!completed, "a tiny pair cap must abort the enumeration");
        assert!(pairs.len() <= 5, "aborted enumeration must stay within cap+1, got {}", pairs.len());

        // With a generous cap the same enumeration completes and yields every pair.
        let mut all = Vec::new();
        let completed = g.enumerate_csg_cmp_pairs(usize::MAX, &mut |s1, s2| all.push((s1, s2)));
        assert!(completed, "a generous cap must let the full enumeration complete");
        assert_eq!(all.len(), 301, "6-clique has (3⁶−2⁷+1)/2 = 301 unordered csg/cmp pairs");
    }

    #[test]
    fn matches_bruteforce_on_many_random_graphs() {
        // Deterministic PRNG (xorshift) — no dev-dep. For many random connected
        // graphs of 3..=6 patterns, the DP's Cout must equal the brute-force optimum,
        // and the returned tree must span every pattern and realise that cost.
        let mut state: u64 = 0x9E3779B97F4A7C15;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut checked = 0;
        for _ in 0..4000 {
            let n = 3 + (next() % 4) as usize; // 3..=6
            let est: Vec<f64> = (0..n).map(|_| 1.0 + (next() % 5000) as f64).collect();
            // Random variables, each spanning a random ≥2-pattern subset.
            let nvars = 1 + (next() % 4) as usize;
            let mut var_pats = Vec::new();
            let mut var_ndv = Vec::new();
            for _ in 0..nvars {
                let mut pats = next() & ((1u64 << n) - 1);
                // Force ≥2 patterns so the variable is a join edge.
                while pats.count_ones() < 2 {
                    pats |= 1u64 << (next() % n as u64);
                }
                var_pats.push(pats);
                let ndv = 1.0 + (next() % 200) as f64;
                let mut v = Vec::new();
                let mut m = pats;
                while m != 0 {
                    let p = m.trailing_zeros() as usize;
                    m &= m - 1;
                    v.push((p, ndv));
                }
                var_ndv.push(v);
            }
            let g = QueryGraph::build(est, var_pats, var_ndv);
            match (plan(&g, 1 << 20), ref_opt_cost(&g, n)) {
                (Some(tree), Some(opt)) => {
                    let (cost, span) = g.sum(&tree, &mut |l, r| g.join_cost(l, r));
                    assert_eq!(span, (1u64 << n) - 1, "tree must span all patterns");
                    assert!(
                        (cost - opt).abs() <= 1e-6 * opt.max(1.0),
                        "DP cost {} != brute-force optimum {}",
                        cost,
                        opt
                    );
                    checked += 1;
                }
                (None, None) => {} // both agree the graph is disconnected
                (a, b) => panic!("DP/reference disagree on connectivity: {:?} vs {:?}", a.is_some(), b.is_some()),
            }
        }
        assert!(checked > 100, "expected many connected samples, got {}", checked);
    }

    // ---- default-on and opt-out tests sq-7d3dj.30.5 ----------------

    /// `active()` returns `None` inside `without_dp_planner` — direct unit test for
    /// the `Disabled` install state and the `without_dp_planner` public function.
    #[test]
    fn disabled_state_makes_active_return_none() {
        without_dp_planner(|| {
            assert!(active().is_none(), "active() must be None inside without_dp_planner");
        });
    }

    /// A scoped `install` at a custom budget restores the enclosing state when the guard drops.
    /// Uses `with_dp_planner` as the outer scope to establish a known `Enabled` state.
    #[test]
    fn install_override_restores_on_drop() {
        with_dp_planner(|| {
            // Outer: Enabled(DEFAULT_MAX_SUBGRAPHS).
            assert_eq!(active().unwrap().max_subgraphs, DEFAULT_MAX_SUBGRAPHS);
            {
                let _g = install(DpConfig { max_subgraphs: 7 });
                assert_eq!(active().unwrap().max_subgraphs, 7);
            }
            // Guard dropped: Enabled(DEFAULT_MAX_SUBGRAPHS) restored.
            assert_eq!(active().unwrap().max_subgraphs, DEFAULT_MAX_SUBGRAPHS);
        });
    }

    /// After `without_dp_planner` guard drops, the previously enclosing state is restored
    /// (here `Enabled(DEFAULT_MAX_SUBGRAPHS)` from `with_dp_planner`).
    #[test]
    fn opt_out_restores_prior_state_on_drop() {
        with_dp_planner(|| {
            let result = without_dp_planner(|| {
                assert!(active().is_none());
                99u64 // Return a sentinel to confirm the closure ran.
            });
            assert_eq!(result, 99);
            // Restored to Enabled(DEFAULT_MAX_SUBGRAPHS).
            assert_eq!(active().unwrap().max_subgraphs, DEFAULT_MAX_SUBGRAPHS);
        });
    }
}
