//! (sq-iywur) Opt-in dynamic-programming join-order enumerator.
//!
//! The library uses greedy GOO unless built with `dp-planner`. With the
//! feature enabled, eligible groups use a connected-subgraph-complement-pair
//! (DPccp) dynamic program (Moerkotte & Neumann, VLDB 2006). It fills
//! `best[S]` with the minimum `Cout` and split for each connected pattern set.
//! For comparisons between components, candidate enumeration uses one
//! representative from each endpoint. Only complete endpoint sets can
//! justify a predicate join. The cost model ignores FILTER selectivity.
//!
//! ## Physical orders and result equivalence
//!
//! A BGP is a conjunctive natural join, which is commutative and associative on
//! multisets, so **every** join tree over the same patterns yields the **same**
//! bindings. The executor uses the winning splits and their interesting orders
//! to drive the same merge, bind and hash joins as greedy. Cost is seeded from the same
//! index-range/characteristic-set cardinality estimator the greedy planner uses
//! (`Prepared::est` + `pattern_var_ndv`), so the two planners consume identical
//! statistics.
//!
//! ## Bounded blow-up: greedy fallback above a budget
//!
//! DPccp is worst-case exponential (a clique BGP has `2ⁿ−1` connected subgraphs, and
//! ≈`3ⁿ` csg/cmp pairs). To keep planning cheap this module counts the connected
//! subgraphs first and, if the count would exceed a configurable **budget**
//! (`DpConfig::max_subgraphs`), returns `None` so the caller transparently falls back
//! to greedy GOO. Because the pair count grows *super-linearly* in the subgraph count
//! (≈`#csg^1.585`), a second guard caps emitted csg/cmp pairs at `max_subgraphs`
//! times `PAIR_BUDGET_FACTOR` — that is what actually bounds the `pairs` allocation
//! and sort, even for a very large budget. It also bails (returns `None`) when the BGP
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
//! for eligible groups within the `4096`-connected-subgraph budget. No install is
//! required.
//!
//! To restore greedy GOO within a scoped call, use [`without_dp_planner`]. To set a
//! budget different from the compiled-in default, use [`with_dp_planner_budget`].
//! [`with_dp_planner`] re-installs the default budget explicitly and is provided for
//! symmetry and backward compatibility. Pulls in ZERO new dependencies and contains
//! no `unsafe`.

use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::cell::RefCell;

/// Default connected-subgraph budget for [`with_dp_planner`]. Above this many
/// connected subgraphs the enumerator returns `None` and the caller falls back to
/// greedy GOO. Chosen so a dense (near-clique) BGP of ~12 patterns still fits while
/// a genuinely large/dense one degrades to greedy instead of blowing up planning.
const DEFAULT_MAX_SUBGRAPHS: usize = 4096;

/// Pattern-count ceiling: the join graph is a `u64` bitset over patterns, and beyond
/// this the budget would trip first anyway. A BGP with more patterns than this is
/// planned greedily.
const MAX_PATTERNS: usize = 63;

/// Multiplier that derives the csg/cmp **pair** budget from `max_subgraphs`. The
/// connected-subgraph count (the DP-table size) bounds `max_subgraphs`, but the number
/// of csg/cmp *pairs* the DP materialises grows super-linearly in it (≈`#csg^1.585` on
/// a clique, since `3ⁿ = (2ⁿ)^{log₂3}`), so the subgraph budget alone does *not* bound
/// the `pairs` allocation + sort. Capping emitted pairs at `max_subgraphs *`
/// this factor makes `max_subgraphs` reliably bound planner resource usage while still
/// admitting the documented dense-`~12`-pattern case (a 12-clique emits `261 625`
/// unordered pairs `< 4096 * 128`); denser/larger graphs abort to greedy GOO.
const PAIR_BUDGET_FACTOR: usize = 128;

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
/// when it fits the budget and is connected, and by greedy GOO otherwise.
/// Both planners preserve the multiset of BGP solutions.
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
    /// Natural join, then apply any comparisons due at this split.
    Join(Box<JoinTree>, Box<JoinTree>, Vec<usize>),
    /// No shared key. The comparisons alone connect the two inputs.
    Theta(Box<JoinTree>, Box<JoinTree>, Vec<usize>),
}

// ---- the query graph (cardinality/adjacency inputs) ---------------------------

/// One join variable (a variable shared by at least two patterns): the bitmask of
/// patterns it appears in, plus its per-pattern distinct-value estimate. Variables
/// confined to a single pattern never affect a join, so they are not stored here.
struct VarEntry {
    key: usize,
    /// Bit `p` set iff pattern `p` contains this variable.
    pats: u64,
    /// `(pattern index, distinct-value estimate)` for each pattern containing it.
    ndv: Vec<(usize, f64)>,
}

/// Unlike a shared variable, a comparison requires *all* the patterns
/// supplying one operand in one child and the other operand in its sibling.
pub(crate) struct Predicate {
    pub(crate) left: u64,
    pub(crate) right: u64,
}

impl Predicate {
    fn connects(&self, a: u64, b: u64) -> bool {
        (self.left & a == self.left && self.right & b == self.right)
            || (self.left & b == self.left && self.right & a == self.right)
    }

    /// A predicate becomes due at the lowest common ancestor of its inputs.
    fn due(&self, a: u64, b: u64) -> bool {
        let inputs = self.left | self.right;
        inputs & (a | b) == inputs && inputs & a != 0 && inputs & b != 0
    }
}

/// A vertex per triple pattern, natural joins on shared variables and
/// optional comparison predicates with set-valued endpoints.
pub(crate) struct QueryGraph {
    n: usize,
    /// Per-pattern single-pattern cardinality estimate.
    est: Vec<f64>,
    /// Interesting single-key scan orders, indexed by pattern.
    pub(crate) orders: Vec<Orders>,
    /// Join variables (those in ≥2 patterns), for the cardinality model.
    vars: Vec<VarEntry>,
    pub(crate) predicates: Vec<Predicate>,
}

impl QueryGraph {
    /// Builds a `QueryGraph` from raw per-pattern / per-variable statistics.
    ///
    /// * `est[p]` — single-pattern cardinality estimate of pattern `p`.
    /// * `var_pats[k]` — bitmask of patterns containing variable `k`.
    /// * `var_ndv[k]` — `(pattern, distinct-value estimate)` for each pattern of variable `k`.
    pub(crate) fn build(est: Vec<f64>, var_pats: Vec<u64>, var_ndv: Vec<Vec<(usize, f64)>>) -> QueryGraph {
        let n = est.len();
        let mut orders = vec![Orders::new(); n];
        let mut vars = Vec::new();
        for (k, (pats, ndv)) in var_pats.into_iter().zip(var_ndv).enumerate() {
            if pats.count_ones() >= 2 {
                let mut m = pats;
                while m != 0 {
                    orders[m.trailing_zeros() as usize].push(k);
                    m &= m - 1;
                }
                vars.push(VarEntry { key: k, pats, ndv });
            }
        }
        QueryGraph { n, est, orders, vars, predicates: Vec::new() }
    }

    /// The merge kernel compares all pairs in an equal-key run. A long
    /// run on only one side is cheap if the other side is nearly unique.
    /// Use the smaller average run as a hint. Execution checks actual runs.
    fn merge_key(&self, s: u64, orders: &Orders, preferred: Option<usize>) -> Option<usize> {
        let mut key = preferred.or_else(|| orders.first().copied())?;
        if orders.len() > 1 {
            let run = |k| {
                let var = self.vars.iter().find(|v| v.key == k).unwrap();
                var.ndv
                    .iter()
                    .filter(|(p, _)| s & (1 << p) != 0)
                    .map(|&(p, d)| self.est[p] / d.max(1.0))
                    .fold(f64::INFINITY, f64::min)
            };
            let mut shortest = run(key);
            if shortest > crate::exec::MAX_MERGE_RUN as f64 {
                for &alternative in orders {
                    let size = run(alternative);
                    if size < shortest {
                        key = alternative;
                        shortest = size;
                    }
                }
            }
        }
        Some(key)
    }

    /// A shared variable can extend the set by any incident pattern.
    /// No expansion into pairs is needed for a star.
    #[inline]
    fn neighborhood(&self, s: u64) -> u64 {
        let mut out = 0;
        for var in &self.vars {
            if var.pats & s != 0 {
                out |= var.pats;
            }
        }
        // Use one representative per endpoint for candidate enumeration.
        // Every legal cut contains both representatives on opposite sides,
        // so this bounded superset cannot miss a legal plan. The DP checks
        // the complete endpoints before accepting a split.
        for p in &self.predicates {
            let a = p.left & p.left.wrapping_neg();
            let b = p.right & p.right.wrapping_neg();
            if s & (a | b) != 0 {
                out |= a | b;
            }
        }
        out & !s
    }

    fn legal_split(&self, a: u64, b: u64) -> bool {
        if self.predicates.is_empty() {
            return true; // DPccp already established a natural edge.
        }
        let mut connected = false;
        for p in &self.predicates {
            if p.due(a, b) {
                if !p.connects(a, b) {
                    return false;
                }
                connected = true;
            }
        }
        connected || self.shares_key(a, b)
    }

    fn shares_key(&self, a: u64, b: u64) -> bool {
        self.vars.iter().any(|v| v.pats & a != 0 && v.pats & b != 0)
    }

    /// `{0,1,…,i}` — the nodes with index ≤ `i`.
    #[inline]
    fn b(&self, i: usize) -> u64 {
        // i < MAX_PATTERNS ≤ 63, so `1 << (i+1)` never overflows `u64`.
        (1u64 << (i + 1)) - 1
    }

    /// Whether the sub-graph induced by `mask` is connected (single component).
    pub(crate) fn is_connected(&self, mask: u64) -> bool {
        if mask == 0 {
            return true;
        }
        let start = mask & mask.wrapping_neg();
        let mut seen = start;
        let mut frontier = start;
        while frontier != 0 {
            let next = self.neighborhood(frontier) & mask & !seen;
            seen |= next;
            frontier = next;
        }
        seen == mask
    }

    /// Product of scan estimates discounted by shared variables. Natural-only
    /// plans retain the original minimum distinct count per equality. When
    /// comparing a natural join with a predicate product, use GOO's larger
    /// distinct count for each equality and carry the smaller domain forward.
    /// This divides by all counts except the minimum, independent of the split.
    /// A lookup on a single key can then reduce a wide scan before the product.
    fn card(&self, s: u64) -> f64 {
        let mut c = 1.0f64;
        let mut m = s;
        while m != 0 {
            let p = m.trailing_zeros() as usize;
            m &= m - 1;
            c *= self.est[p];
        }
        for v in &self.vars {
            let occ = (v.pats & s).count_ones();
            if occ >= 2 {
                let mut counts = v
                    .ndv
                    .iter()
                    .filter(|(p, _)| s & (1 << p) != 0)
                    .map(|&(_, d)| d.max(1.0));
                if self.predicates.is_empty() {
                    let ndv = counts.fold(f64::INFINITY, f64::min);
                    c /= ndv.powi((occ - 1) as i32);
                } else {
                    let mut domain = counts.next().unwrap();
                    for d in counts {
                        c /= domain.max(d);
                        domain = domain.min(d);
                    }
                }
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
    /// (disjoint, each connected, joined by ≥1 edge) exactly once. The planner sorts
    /// the pairs by union size before combining them.
    ///
    /// Returns `false` (aborting the walk) as soon as more than `cap` pairs have been
    /// emitted, so the caller can bound the `pairs` allocation + sort even though the
    /// pair count grows super-linearly in the connected-subgraph budget. Generic over
    /// `F: FnMut` (rather than `&mut dyn FnMut`) so the hot per-emission call inlines
    /// and carries no vtable indirection.
    fn enumerate_csg_cmp_pairs<F: FnMut(u64, u64)>(&self, cap: usize, emit: &mut F) -> bool {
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
        let mut sub = n;
        while sub != 0 {
            if !self.emit_csg_cmp(s | sub, cap, count, emit) {
                return false;
            }
            sub = sub.wrapping_sub(1) & n;
        }
        let mut sub = n;
        while sub != 0 {
            if !self.enumerate_csg_rec(s | sub, x | n, cap, count, emit) {
                return false;
            }
            sub = sub.wrapping_sub(1) & n;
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
        let mut sub = n;
        while sub != 0 {
            emit(s1, s2 | sub);
            *count += 1;
            if *count > cap {
                return false;
            }
            sub = sub.wrapping_sub(1) & n;
        }
        let mut sub = n;
        while sub != 0 {
            if !self.enumerate_cmp_rec(s1, s2 | sub, x | n, cap, count, emit) {
                return false;
            }
            sub = sub.wrapping_sub(1) & n;
        }
        true
    }
}

/// A triple pattern supplies at most three interesting single-column orders.
type Orders = SmallVec<[usize; 3]>;

pub(crate) struct Plan {
    pub(crate) tree: JoinTree,
    /// Preferred variable index for each scan in original pattern order.
    pub(crate) sort_vars: Vec<Option<usize>>,
}

/// The cheapest split of a subset. Each child is a smaller subset whose entry
/// is final by the time we process the parent in increasing union-size order.
struct Entry {
    cost: f64,
    /// Every split of this subset produces the same estimated cardinality.
    card: f64,
    /// All orders available through sort-free merges. A key must be
    /// available in both children, so this intersection is independent of
    /// the split. All alternatives share one Cout-optimal backpointer.
    orders: Orders,
    /// Left child mask, or zero for a singleton. The disjoint right child is
    /// the rest of the parent mask.
    left: u64,
}

/// Follow the winning splits once, keeping boxed trees out of the DP table.
fn materialize_tree(
    qg: &QueryGraph,
    best: &FxHashMap<u64, Entry>,
    s: u64,
    preferred: Option<usize>,
    sort_vars: &mut [Option<usize>],
) -> Option<JoinTree> {
    let entry = best.get(&s)?;
    let left = entry.left;
    if left == 0 {
        let i = s.trailing_zeros() as usize;
        sort_vars[i] = preferred;
        return Some(JoinTree::Leaf(i));
    }
    // A parent can select any common order. Below a hash join, each
    // child gets to choose its own best available merge key.
    let key = qg.merge_key(s, &entry.orders, preferred);
    let right = s ^ left;
    let l = Box::new(materialize_tree(qg, best, left, key, sort_vars)?);
    let r = Box::new(materialize_tree(qg, best, right, key, sort_vars)?);
    let predicates: Vec<_> = qg
        .predicates
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.connects(left, right).then_some(i))
        .collect();
    Some(if predicates.is_empty() || qg.shares_key(left, right) {
        JoinTree::Join(l, r, predicates)
    } else {
        JoinTree::Theta(l, r, predicates)
    })
}

/// Check before building pattern bitmasks as well as before enumerating.
pub(crate) fn eligible(n: usize, max_subgraphs: usize) -> bool {
    (3..=MAX_PATTERNS).contains(&n) && max_subgraphs >= n
}

/// Runs the DPccp enumerator over `qg`, returning the minimum-`Cout` bushy join tree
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
///   `pairs` allocation + sort even for a very large `max_subgraphs`).
pub(crate) fn plan(qg: &QueryGraph, max_subgraphs: usize) -> Option<Plan> {
    let n = qg.n;
    if !eligible(n, max_subgraphs) {
        return None;
    }
    // `n <= MAX_PATTERNS` (63) after the guard above, so the shift never overflows and
    // the full set is always `(1 << n) - 1` — no `n == 64` special case is reachable.
    let full: u64 = (1u64 << n) - 1;
    if !qg.is_connected(full) {
        return None;
    }
    let subsets = qg.count_csg(max_subgraphs);
    if subsets > max_subgraphs {
        return None;
    }

    // Collect the complete SET of connected-subgraph / connected-complement pairs,
    // then combine them in ascending union-size order. The DPccp enumeration yields
    // exactly the right pairs; processing by increasing `|s1∪s2|` makes the DP
    // trivially correct — both components (which are strictly smaller) are always
    // finalised before their union is built, with no reliance on emission order.
    //
    // The pair count grows super-linearly in `count_csg` (≈`#csg^1.585` on a clique),
    // so the DP-table budget above does not bound this allocation + sort; cap emitted
    // pairs at `max_subgraphs * PAIR_BUDGET_FACTOR` and fall back to greedy on overflow.
    let pair_cap = max_subgraphs.saturating_mul(PAIR_BUDGET_FACTOR);
    let mut pairs: Vec<(u64, u64)> = Vec::new();
    if !qg.enumerate_csg_cmp_pairs(pair_cap, &mut |s1, s2| pairs.push((s1, s2))) {
        return None;
    }
    pairs.sort_by_key(|&(s1, s2)| (s1 | s2).count_ones());

    let mut best: FxHashMap<u64, Entry> = FxHashMap::default();
    best.reserve(subsets);
    for v in 0..n {
        best.insert(
            1u64 << v,
            Entry {
                cost: 0.0,
                card: qg.est[v],
                orders: qg.orders[v].clone(),
                left: 0,
            },
        );
    }
    // Distinct counts cannot predict partial overlap. Under a working-set
    // cap, finish each natural component before materializing matches of
    // a keyless comparison with another component.
    let complete_components = !qg.predicates.is_empty() && crate::exec::budget::working_set_limited();
    for (s1, s2) in pairs {
        let s = s1 | s2;
        let (Some(a), Some(b)) = (best.get(&s1), best.get(&s2)) else {
            continue;
        };
        if !qg.legal_split(s1, s2)
            || (complete_components && !qg.shares_key(s1, s2) && qg.shares_key(s, full ^ s))
        {
            continue;
        }
        let children = a.cost + b.cost;
        if let Some(entry) = best.get_mut(&s) {
            let cost = children + entry.card;
            if cost < entry.cost {
                entry.cost = cost;
                entry.left = s1;
            }
        } else {
            let card = qg.card(s);
            let mut orders = best[&s1].orders.clone();
            let right = &best[&s2].orders;
            orders.retain(|key| right.contains(key));
            best.insert(
                s,
                Entry {
                    cost: children + card,
                    card,
                    orders,
                    left: s1,
                },
            );
        }
    }
    let mut sort_vars = vec![None; n];
    let tree = materialize_tree(qg, &best, full, None, &mut sort_vars)?;
    Some(Plan { tree, sort_vars })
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
                    let c = cost[sub as usize] + cost[comp as usize] + qg.card(s);
                    if c < cost[s as usize] {
                        cost[s as usize] = c;
                    }
                }
                sub = (sub - 1) & s;
            }
        }
        Some(cost[full as usize])
    }

    /// The `Cout` of an actual `JoinTree` (sum of every intermediate-join cardinality).
    fn tree_cost(qg: &QueryGraph, t: &JoinTree) -> (f64, u64) {
        match t {
            JoinTree::Leaf(i) => (0.0, 1u64 << i),
            JoinTree::Join(l, r, _) | JoinTree::Theta(l, r, _) => {
                let (cl, sl) = tree_cost(qg, l);
                let (cr, sr) = tree_cost(qg, r);
                let s = sl | sr;
                (cl + cr + qg.card(s), s)
            }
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
        let result = plan(&g, 4096).expect("connected 3-chain must plan");
        let (cost, span) = tree_cost(&g, &result.tree);
        assert_eq!(span, 0b111, "tree must span all patterns");
        assert_eq!(Some(cost), ref_opt_cost(&g, 3), "DP must match brute-force optimum");
    }

    #[test]
    fn star_of_four_optimal() {
        // A 4-pattern star: patterns 1,2,3 each share the centre variable with 0.
        let g = qg(&[50.0, 20.0, 5.0, 100.0], &[(0b1111, 10.0)]);
        let result = plan(&g, 4096).expect("connected star must plan");
        let (cost, span) = tree_cost(&g, &result.tree);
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
        let join = |l, r| JoinTree::Join(Box::new(l), Box::new(r), Vec::new());

        // Pin the original planner's child order for tied costs and for a
        // skewed cycle where later splits improve on earlier candidates.
        let cases = [
            (
                qg(&[10.0; 8], &[(0xff, 5.0)]),
                join(
                    join(join(Leaf(0), Leaf(7)), join(Leaf(5), Leaf(6))),
                    join(join(Leaf(1), Leaf(4)), join(Leaf(2), Leaf(3))),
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
                            join(join(Leaf(0), Leaf(6)), Leaf(7)),
                            join(join(Leaf(2), Leaf(4)), Leaf(3)),
                        ),
                        Leaf(5),
                    ),
                    Leaf(1),
                ),
            ),
        ];
        for (g, expected) in cases {
            TREE_DROPS.set(0);
            let result = plan(&g, DEFAULT_MAX_SUBGRAPHS).expect("connected graph must plan");
            assert_eq!(result.tree, expected);
            assert_eq!(TREE_DROPS.get(), 0, "discarded a candidate tree");
            drop(result);
            assert_eq!(TREE_DROPS.get(), 2 * g.n - 1, "one node per leaf and join");
        }
    }

    #[test]
    fn predicate_edges_require_complete_opposite_sides() {
        let mut g = qg(&[10.0; 4], &[(0b0011, 10.0), (0b1100, 10.0)]);
        g.predicates.push(Predicate {
            left: 0b0011,
            right: 0b1100,
        });
        assert!(!g.legal_split(0b0001, 0b0100));
        assert!(!g.legal_split(0b0011, 0b0100));
        assert!(!g.legal_split(0b0101, 0b1010));
        assert!(g.legal_split(0b1100, 0b0011));
        let result = plan(&g, 4096).unwrap();
        let JoinTree::Theta(a, b, edges) = &result.tree else {
            panic!("predicate must join both complete pairs")
        };
        assert_eq!(edges, &[0]);
        assert_eq!(tree_cost(&g, a).1, 0b0011);
        assert_eq!(tree_cost(&g, b).1, 0b1100);
        assert!(plan(&g, 4).is_none());

        // One representative from each operand can discover a candidate,
        // but without either natural edge no subtree can supply that side.
        g.vars.pop();
        assert!(plan(&g, 4096).is_none());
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
        let result = plan(&g, 4096).expect("clique within budget plans");
        let (cost, span) = tree_cost(&g, &result.tree);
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
                (Some(result), Some(opt)) => {
                    let (cost, span) = tree_cost(&g, &result.tree);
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
