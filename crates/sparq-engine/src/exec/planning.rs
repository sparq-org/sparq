use super::*;

// ---- Shared GOO planning decisions (executor + T22 EXPLAIN dry run) -----------
//
// The greedy-ordering decisions of `eval_bgp_binary` are factored into the small
// pure helpers below so EXPLAIN can REPLAY the planner without executing anything
// and without duplicating the logic (no drift): the executor calls them on its hot
// path (inlined, zero extra cost), the explain module replays them symbolically.

/// One BGP triple pattern prepared for planning: resolved constant ids, the
/// variable at each canonical position, and the index-range cardinality estimate.
pub(crate) struct Prepared {
    pub(crate) id_pat: IdPattern,
    pub(crate) pos_vars: [Option<Variable>; 3],
    pub(crate) est: usize,
    pub(crate) unsatisfiable: bool,
}

/// Index lookup cost in scan rows for greedy plans and unlimited DP joins.
pub(super) const BIND_PROBE_COST: usize = 8;

/// Interruptible joins budget for both range boundaries per driver row.
/// Unlimited joins keep the fixed crossover even when updates are pending
/// or multiple keys can share an ordered range.
#[cfg(feature = "dp-planner")]
fn bind_probe_cost(graph: &Graph) -> usize {
    if !budget::active() {
        return BIND_PROBE_COST;
    }
    let store = graph.store();
    let depth = (usize::BITS - store.len().leading_zeros()) as usize;
    let floor = if store.is_compressed() {
        sparq_core::compress::BLOCK / 2 // a seek also decodes a block
    } else {
        BIND_PROBE_COST
    };
    floor.max(2 * depth)
}

/// The rows of a scan that one probe of a speculative plan must save. On a
/// compressed store a declined trial has decoded at most a quarter as many
/// blocks as the scans that follow it.
#[cfg(all(feature = "dp-planner", feature = "parallel"))]
fn trial_probe_cost(graph: &Graph) -> usize {
    let cost = bind_probe_cost(graph);
    if graph.store().is_compressed() {
        cost.max(4 * sparq_core::compress::BLOCK)
    } else {
        cost
    }
}

impl Prepared {
    /// The bind crossover for a pattern with one shared variable.
    #[inline]
    pub(super) fn prefer_bind(&self, rows: usize) -> bool {
        self.prefer_bind_at_cost(rows, BIND_PROBE_COST)
    }

    #[inline]
    fn prefer_bind_at_cost(&self, rows: usize, probe_cost: usize) -> bool {
        rows.saturating_mul(probe_cost) < self.est
    }

    #[cfg(all(feature = "dp-planner", feature = "parallel"))]
    pub(super) fn saves_parallel_scan(&self, rows: usize, cost: usize) -> bool {
        self.est > PAR_THRESHOLD.saturating_add(rows.saturating_mul(cost))
    }

    /// The shared key of a connected, single-key DP split.
    #[cfg(feature = "dp-planner")]
    fn driver_key(&self, driver: &Bindings) -> (usize, usize) {
        driver
            .vars
            .iter()
            .enumerate()
            .find_map(|(col, v)| self.var_pos(v).map(|pos| (col, pos)))
            .expect("connected split")
    }

    /// Canonical position (0=s, 1=p, 2=o) of `v` in this pattern, if present.
    #[inline]
    pub(crate) fn var_pos(&self, v: &Variable) -> Option<usize> {
        self.pos_vars.iter().position(|pv| pv.as_ref() == Some(v))
    }
}

#[cfg(all(test, feature = "algebra-rewrite"))]
thread_local! {
    pub(super) static BGP_PREPARATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Prepares every pattern of a BGP for planning (constant resolution + estimates).
pub(crate) fn prepare_bgp(graph: &Graph, patterns: &[TriplePattern]) -> Result<Vec<Prepared>, String> {
    prepare_bgp_seeded(graph, patterns, &[])
}

pub(crate) fn prepare_bgp_seeded(
    graph: &Graph,
    patterns: &[TriplePattern],
    seeds: &[(&Variable, Id)],
) -> Result<Vec<Prepared>, String> {
    #[cfg(all(test, feature = "algebra-rewrite"))]
    BGP_PREPARATIONS.set(BGP_PREPARATIONS.get() + 1);
    let mut prepared: Vec<Prepared> = Vec::with_capacity(patterns.len());
    for tp in patterns {
        let (mut id_pat, mut pos_vars, mut unsat) = prepare_pattern(graph, tp)?;
        for &(var, id) in seeds {
            for (slot, v) in pos_vars.iter_mut().enumerate() {
                if v.as_ref() == Some(var) {
                    unsat |= id == NO_ID;
                    id_pat[slot] = Some(id);
                    *v = None;
                }
            }
        }
        let est = if unsat { 0 } else { graph.store().estimate(&id_pat) };
        prepared.push(Prepared { id_pat, pos_vars, est, unsatisfiable: unsat });
    }
    Ok(prepared)
}

/// The planner's estimated FINAL output cardinality of a conjunctive (BGP) subtree —
/// the sum of the final estimates for the plans in text EXPLAIN, computed by
/// REPLAYING the GOO loop (`goo_seed` → `goo_pick`) without executing anything. Used
/// only by the structured EXPLAIN (`explain-json`) to attach the BGP node's estimate
/// next to its ANALYZE actual-row count so the q-error is the engine's own estimate
/// vs reality (not a re-derived number). Returns `0.0` for an empty/unsatisfiable BGP.
/// sq-u4lgr
#[cfg(feature = "explain-json")]
pub(crate) fn bgp_estimate(
    graph: &Graph,
    p: &GraphPattern,
    seeds: &[(&Variable, Id)],
    cap: Option<usize>,
    _dry_label: Option<&mut String>,
) -> Result<f64, String> {
    let mut patterns = Vec::new();
    let mut filters = Vec::new();
    flatten_conjunction(p, &mut patterns, &mut filters);
    #[cfg(feature = "spatial-join")]
    if seeds.is_empty() {
        if let Some(plan) = spatial::active()
            .and_then(|index| spatial_join::plan(graph, index.as_ref(), &patterns, &filters))
        {
            let mut label = _dry_label;
            if let Some(text) = label.as_deref_mut() {
                *text = format!("BGP [{}]", plan.label());
            }
            let mut total = 1.0;
            for component in plan.groups {
                total *= estimate_flat(
                    graph,
                    &component.patterns,
                    &component.filters,
                    &[],
                    false,
                    label.as_deref_mut(),
                )?;
            }
            return Ok(total);
        }
    }
    #[cfg(feature = "value-join")]
    if seeds.is_empty() {
        if let Some(plan) = component_join_plan(&patterns, &filters) {
            // As in GOO, disconnected inputs multiply before residual filters.
            // Only the filters of each component can seed its scans.
            let mut label = _dry_label;
            if let Some(out) = label.as_deref_mut() {
                plan.describe_cap(graph, cap, out)?;
            }
            let mut total = 1.0;
            for component in plan.components {
                total *= estimate_flat(
                    graph,
                    &component.patterns,
                    &component.filters,
                    &[],
                    false,
                    label.as_deref_mut(),
                )?;
            }
            return Ok(total);
        }
    }
    estimate_flat(graph, &patterns, &filters, seeds, cap.is_some(), _dry_label)
}

#[cfg(feature = "explain-json")]
fn estimate_flat(
    graph: &Graph,
    patterns: &[TriplePattern],
    _filters: &[Expression],
    seeds: &[(&Variable, Id)],
    _capped: bool,
    _dry_label: Option<&mut String>,
) -> Result<f64, String> {
    if patterns.is_empty() {
        return Ok(0.0);
    }
    let prepared = prepare_bgp_seeded(graph, patterns, seeds)?;
    if prepared.iter().any(|p| p.unsatisfiable) {
        return Ok(0.0);
    }
    if !bgp_uses_binary(patterns) {
        // WCOJ (cyclic) path: the dry run does not print a single final estimate, so
        // approximate with the smallest single-pattern estimate (a conservative lower
        // bound the q-error treats like any other estimate).
        return Ok(prepared.iter().map(|p| p.est).min().unwrap_or(0) as f64);
    }
    #[cfg(feature = "value-join")]
    if !_capped && seeds.is_empty() && !_filters.is_empty() && !budget::active() {
        let (pat_filters, residual) = split_sargable(graph, patterns, _filters);
        if let Some(plan) = literal_seed_plan(graph, patterns, &pat_filters, &residual)? {
            if let Some(label) = _dry_label {
                plan.describe(graph, label);
            }
            if let Some(ids) = plan.direct_ids() {
                let mut total = 0.0;
                for &id in ids {
                    let bound = prepare_bgp_seeded(graph, patterns, &[(plan.var, id)])?;
                    total += estimate_binary(graph, &bound);
                }
                return Ok(total);
            }
        }
    }
    Ok(estimate_binary(graph, &prepared))
}

#[cfg(feature = "explain-json")]
fn estimate_binary(graph: &Graph, prepared: &[Prepared]) -> f64 {
    estimate_block(graph, prepared).0
}

/// A path group needs both the estimated output and the distinct keys of a block.
#[cfg(any(feature = "explain-json", not(target_arch = "wasm32")))]
pub(super) fn estimate_block(graph: &Graph, prepared: &[Prepared]) -> (f64, FxHashMap<Variable, f64>) {
    let mut cs_ctx = CsCtx::new(prepared);
    let seed = goo_seed(prepared);
    let mut cur_card = prepared[seed].est as f64;
    let mut var_ndv: FxHashMap<Variable, f64> = FxHashMap::default();
    let mut done = vec![false; prepared.len()];
    done[seed] = true;
    cs_ctx.note_done(seed);
    record_pattern_ndv(graph, prepared, seed, cur_card, &mut var_ndv, &cs_ctx);
    for _ in 2..=prepared.len() {
        let (i, new_card, _connected) = goo_pick(graph, prepared, &done, &var_ndv, cur_card, &cs_ctx);
        cur_card = new_card;
        done[i] = true;
        cs_ctx.note_done(i);
        record_pattern_ndv(graph, prepared, i, cur_card, &mut var_ndv, &cs_ctx);
    }
    (cur_card.max(0.0), var_ndv)
}

/// GOO seed choice: the pattern with the smallest single-pattern cardinality.
pub(crate) fn goo_seed(prepared: &[Prepared]) -> usize {
    (0..prepared.len()).min_by_key(|&i| prepared[i].est).unwrap()
}

/// The seed scan's requested sort column: a pushed-down filter scans in its own
/// column's order (sequential numeric access); otherwise sort by the first seed
/// variable shared with another pattern, to enable a merge join.
pub(crate) fn goo_seed_sort(prepared: &[Prepared], seed: usize, filter_col: Option<usize>) -> Option<usize> {
    if filter_col.is_some() {
        return filter_col;
    }
    prepared[seed]
        .pos_vars
        .iter()
        .flatten()
        .find(|v| (0..prepared.len()).any(|j| j != seed && prepared[j].var_pos(v).is_some()))
        .and_then(|v| prepared[seed].var_pos(v))
}

/// The characteristic-set planning context (the opt-in `cs-planner` feature) the
/// GOO helpers consult for STAR joins: with a `crate::cs::CsTable` installed
/// (see [`crate::with_cs_table`]), candidate scoring and subject-variable ndv for
/// patterns of the star shape `?s <p> ?o` come from the CS table instead of the
/// per-predicate independence model. Without the feature this is a zero-sized
/// no-op; without an installed table every method is `None` and the `PredStat`
/// path runs unchanged. Either way, only JOIN ORDER is affected — never results.
pub(crate) struct CsCtx {
    #[cfg(feature = "cs-planner")]
    pub(super) inner: Option<crate::cs::StarCtx>,
}

impl CsCtx {
    pub(crate) fn new(prepared: &[Prepared]) -> CsCtx {
        #[cfg(feature = "cs-planner")]
        {
            let inner = crate::cs::active().map(|table| {
                crate::cs::StarCtx::new(
                    table,
                    prepared.iter().map(|p| match (&p.pos_vars[0], p.id_pat) {
                        // The star shape: subject VARIABLE, bound predicate, unbound object.
                        (Some(v), [None, Some(pid), None]) => Some((v.clone(), pid)),
                        _ => None,
                    }),
                )
            });
            CsCtx { inner }
        }
        #[cfg(not(feature = "cs-planner"))]
        {
            let _ = prepared;
            CsCtx {}
        }
    }

    /// Marks pattern `i` joined, so later star estimates condition on it.
    #[inline]
    pub(crate) fn note_done(&mut self, i: usize) {
        #[cfg(feature = "cs-planner")]
        if let Some(s) = &mut self.inner {
            s.note_done(i);
        }
        #[cfg(not(feature = "cs-planner"))]
        let _ = i;
    }

    /// CS-based candidate output estimate (see `cs::StarCtx::pick_score`).
    #[inline]
    pub(super) fn pick_score(&self, i: usize, cur_card: f64) -> Option<f64> {
        #[cfg(feature = "cs-planner")]
        {
            self.inner.as_ref().and_then(|s| s.pick_score(i, cur_card))
        }
        #[cfg(not(feature = "cs-planner"))]
        {
            let _ = (i, cur_card);
            None
        }
    }

    /// CS-based subject-variable ndv (see `cs::StarCtx::subject_ndv`).
    #[inline]
    pub(super) fn subject_ndv(&self, i: usize) -> Option<f64> {
        #[cfg(feature = "cs-planner")]
        {
            self.inner.as_ref().and_then(|s| s.subject_ndv(i))
        }
        #[cfg(not(feature = "cs-planner"))]
        {
            let _ = i;
            None
        }
    }
}

/// Folds pattern `i`'s per-variable distinct-value estimates into the running
/// `var_ndv` map (each variable keeps its smallest — most selective — estimate,
/// capped by the running result cardinality). With a CS table installed, a star
/// pattern's SUBJECT variable uses the table's `Σ_{C ⊇ Q} count(C)` over the star
/// joined so far (call after `CsCtx::note_done`) instead of the `PredStat` marginal.
pub(crate) fn record_pattern_ndv(
    graph: &Graph,
    prepared: &[Prepared],
    i: usize,
    cur_card: f64,
    var_ndv: &mut FxHashMap<Variable, f64>,
    cs: &CsCtx,
) {
    let p = &prepared[i];
    for (pos, ov) in p.pos_vars.iter().enumerate() {
        if let Some(v) = ov {
            let raw = match pos {
                0 => cs.subject_ndv(i).unwrap_or_else(|| pattern_var_ndv(graph, &p.id_pat, pos, p.est)),
                _ => pattern_var_ndv(graph, &p.id_pat, pos, p.est),
            };
            let ndv = raw.min(cur_card.max(1.0));
            let e = var_ndv.entry(v.clone()).or_insert(ndv);
            *e = e.min(ndv);
        }
    }
}

/// One GOO step: the connected not-yet-joined pattern with the smallest estimated
/// join output (`|R| · |P| / max(ndv)` per shared variable), or — when nothing
/// connects — the smallest remaining pattern (cross product). Returns the chosen
/// pattern index, the updated result-cardinality estimate, and whether it was
/// connected. With a CS table installed, a star candidate's subject-variable
/// contribution is the table's conditional expansion `star(Q ∪ {p}) / star(Q)`
/// (predicate-correlation-aware) instead of the independence product; selectivity
/// over any OTHER shared variables keeps the independence model.
pub(crate) fn goo_pick(
    graph: &Graph,
    prepared: &[Prepared],
    done: &[bool],
    var_ndv: &FxHashMap<Variable, f64>,
    cur_card: f64,
    cs: &CsCtx,
) -> (usize, f64, bool) {
    let mut best: Option<(usize, f64)> = None;
    for i in 0..prepared.len() {
        if done[i] {
            continue;
        }
        let cs_score = cs.pick_score(i, cur_card);
        let mut sel = 1.0f64;
        let mut shared = cs_score.is_some();
        for (pos, ov) in prepared[i].pos_vars.iter().enumerate() {
            if let Some(v) = ov {
                // The subject variable of a CS-scored star candidate is already
                // accounted for by the conditional star estimate.
                if pos == 0 && cs_score.is_some() {
                    continue;
                }
                if let Some(&rndv) = var_ndv.get(v) {
                    shared = true;
                    let pndv = pattern_var_ndv(graph, &prepared[i].id_pat, pos, prepared[i].est);
                    sel /= rndv.max(pndv).max(1.0);
                }
            }
        }
        if !shared {
            continue;
        }
        let out = match cs_score {
            Some(star) => star * sel,
            None => cur_card * prepared[i].est as f64 * sel,
        };
        if best.is_none_or(|(_, bc)| out < bc) {
            best = Some((i, out));
        }
    }
    match best {
        Some((i, out)) => (i, out.max(0.0), true),
        None => {
            // Disconnected: smallest-cardinality remaining (cross product).
            let i = (0..prepared.len()).filter(|&j| !done[j]).min_by_key(|&j| prepared[j].est).unwrap();
            (i, cur_card * prepared[i].est as f64, false)
        }
    }
}

/// Estimated number of distinct values of the variable at canonical position
/// `pos` in a pattern, from the per-predicate characteristic stats. Falls back to
/// the pattern's cardinality (an upper bound) when the predicate is unbound or the
/// other terminal is bound (so the column is effectively keyed).
pub(super) fn pattern_var_ndv(graph: &Graph, id_pat: &IdPattern, pos: usize, est: usize) -> f64 {
    let est = (est as f64).max(1.0);
    #[cfg(feature = "persistent-stats")]
    if let Some(ndv) = id_pat[1].and_then(|pid| crate::stats::predicate_ndv(pid, pos)) {
        return (ndv as f64).clamp(1.0, est);
    }
    let stat = id_pat[1].and_then(|pid| graph.store().pred_stat(pid));
    match (pos, stat) {
        // subject var, predicate bound, object unbound -> distinct subjects of P
        (0, Some(s)) if id_pat[2].is_none() => (s.ndv_subj as f64).clamp(1.0, est),
        // object var, predicate bound, subject unbound -> distinct objects of P
        (2, Some(s)) if id_pat[0].is_none() => (s.ndv_obj as f64).clamp(1.0, est),
        _ => est,
    }
}

// ---- (sq-iywur) DP join-order planner bridge -----------------------
//
// Only a top-level projection over a plain BGP can opt into indexed execution.

/// A single row with one free slot fixes its key in every solution.
/// Test just the next smallest range before planning. Leave large
/// scans to the parallel planner. The seed may include pending changes.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn singleton_misses(graph: &Graph, prepared: &[Prepared]) -> bool {
    use sparq_core::store::Perm;

    let Some(i) = prepared.iter().position(|p| p.est == 1) else {
        return false;
    };
    let seed = &prepared[i];
    let key = match &seed.pos_vars {
        [Some(key), None, None] | [None, Some(key), None] | [None, None, Some(key)] => key,
        _ => return false,
    };
    let Some((_, other)) = prepared
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != i)
        .min_by_key(|(_, p)| p.est)
    else {
        return false;
    };
    let [None, Some(predicate), None] = other.id_pat else {
        return false;
    };
    if other.est >= PAR_THRESHOLD
        || !graph.has_raw_memory_indexes()
        || !graph.store().has_exact_pred_stat(predicate)
    {
        return false;
    }
    let order = match other.var_pos(key) {
        Some(0) => Perm::Pso,
        Some(2) => Perm::Pos,
        _ => return false,
    };
    let seed = graph.store().scan(&seed.id_pat);
    let [[_, _, id]] = seed.rows.as_ref() else {
        return false;
    };
    let Some(scan) = graph.store().scan_perm(&other.id_pat, order) else {
        return false;
    };
    // An unbound key needs compatibility matching. It sorts first.
    *id != NO_ID
        && scan.rows.first().is_none_or(|row| row[1] != NO_ID)
        && scan.rows.binary_search_by_key(id, |row| row[1]).is_err()
}

/// Plans and evaluates a BGP with the DP enumerator, or returns `None` to fall back
/// to greedy GOO (see `crate::dp::plan` for the fall-back conditions). The prepared
/// patterns are assumed already satisfiable (the caller short-circuits an
/// unsatisfiable BGP before this point).
#[cfg(feature = "dp-planner")]
pub(super) fn eval_bgp_dp(
    graph: &Graph,
    prepared: &[Prepared],
    pat_filters: &[Option<(usize, ScanCmp)>],
    cfg: crate::dp::DpConfig,
    output: BgpOutput,
    #[allow(unused_mut)] mut sink: Option<&mut JoinSink>,
) -> Option<Result<Bindings, String>> {
    let plain_select = match output {
        BgpOutput::PlainSelect(vars) => {
            // Only this root has all required ranges and restores the header
            // itself. Reuse their counts without building input columns.
            if budget::active() {
                #[cfg(test)]
                bind_join_run_grouping::RANGE_CHECKED.set(true);
                let empty = prepared.iter().any(|p| p.est == 0);
                #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
                let empty = empty || singleton_misses(graph, prepared);
                if empty {
                    return Some(Ok(Bindings::unsorted(Vec::new(), Vec::new())));
                }
            }
            Some(vars)
        }
        BgpOutput::General(_) => None,
    };
    let (tree, single_key, access) = plan_bgp_dp(graph, prepared, cfg, plain_select)?;
    // A declined enumeration leaves both forms of SELECT on the greedy plan.
    if !matches!(output, BgpOutput::General(None)) && budget::keep_ordinary_plan() {
        return None;
    }
    let result = if let DpAccess::Indexed(cost) = access {
        let result = eval_plain_tree(graph, prepared, &tree, cost, sink);
        #[cfg(test)]
        if let Ok(b) = &result {
            bind_join_run_grouping::observe_dp_work(b.rows.len());
        }
        result
    } else {
        let projection = match output {
            BgpOutput::General(vars) => vars,
            // Restore the generic root projection for interruptible SELECT.
            BgpOutput::PlainSelect(vars)
                if budget::active()
                    && (single_key || !cfg!(feature = "yannakakis"))
                    && vars.len() <= Row::new().inline_size() =>
            {
                Some(vars)
            }
            BgpOutput::PlainSelect(_) => None,
        };
        let generic = |sink: Option<&mut JoinSink>| {
            Ok(eval_subtree(graph, prepared, &tree, pat_filters, projection, None, sink))
        };
        #[cfg(feature = "parallel")]
        if single_key && budget::active() {
            let trial = match (&access, plain_select) {
                (DpAccess::Sparse(candidate), Some(vars)) => {
                    let mut projection = SparseProjection {
                        selected: vars,
                        pending: Vec::with_capacity(prepared.len()),
                    };
                    let mut remaining = PAR_THRESHOLD;
                    try_sparse_chain(graph, prepared, candidate, &mut projection, &mut remaining)
                }
                #[cfg(not(target_arch = "wasm32"))]
                (DpAccess::Generic, Some(_)) if projection.is_none() => {
                    try_seeded_star(graph, prepared, &tree)
                }
                _ => try_root_leaf(graph, prepared, &tree, projection, sink.as_deref_mut()),
            };
            #[cfg(test)]
            bind_join_run_grouping::SPARSE_USED
                .set(matches!(access, DpAccess::Sparse(_)) && matches!(trial, Ok(Some(_))));
            match trial {
                Ok(Some(rows)) => Ok(rows),
                Err(e) => Err(e),
                Ok(None) => budget::check(0).and_then(|_| generic(sink)),
            }
        } else {
            generic(sink)
        }
        #[cfg(not(feature = "parallel"))]
        generic(sink)
    };
    #[cfg(test)]
    {
        #[cfg(feature = "parallel")]
        let tree = match access {
            DpAccess::Sparse(candidate) if bind_join_run_grouping::SPARSE_USED.get() => candidate,
            _ => tree,
        };
        bind_join_run_grouping::DP_PLAN.set(Some(tree));
        if let Ok(b) = &result {
            bind_join_run_grouping::DP_SPILLS.set(b.rows.iter().filter(|r| r.spilled()).count());
        }
    }
    Some(result)
}

#[cfg(feature = "dp-planner")]
pub(super) enum DpAccess {
    Generic,
    Indexed(usize),
    /// Try a chain of probes, keeping the original tree for fallback.
    #[cfg(feature = "parallel")]
    Sparse(crate::dp::JoinTree),
}

/// Filtered UNION arms pass no plain projection and retain the ordinary DP tree.
/// A single-key plan can still decline probes to preserve projection pruning.
#[cfg(feature = "dp-planner")]
pub(super) fn plan_bgp_dp(
    graph: &Graph,
    prepared: &[Prepared],
    cfg: crate::dp::DpConfig,
    plain_select: Option<&[Variable]>,
) -> Option<(crate::dp::JoinTree, bool, DpAccess)> {
    let n = prepared.len();
    if !(2..=crate::dp::MAX_PATTERNS).contains(&n) {
        return None;
    }
    // Dense-index every variable; record its pattern bitmask and per-pattern
    // distinct-value estimate (the join-selectivity input the greedy planner uses).
    let mut var_idx: FxHashMap<Variable, usize> = FxHashMap::default();
    let mut var_pats: Vec<u64> = Vec::new();
    let mut var_ndv: Vec<Vec<(usize, f64)>> = Vec::new();
    for (p, prep) in prepared.iter().enumerate() {
        for (pos, ov) in prep.pos_vars.iter().enumerate() {
            if let Some(v) = ov {
                let ndv = pattern_var_ndv(graph, &prep.id_pat, pos, prep.est);
                let k = *var_idx.entry(v.clone()).or_insert_with(|| {
                    var_pats.push(0);
                    var_ndv.push(Vec::new());
                    var_pats.len() - 1
                });
                var_pats[k] |= 1u64 << p;
                // A variable can appear at several positions of one pattern — keep its
                // most selective (smallest) per-pattern estimate.
                if let Some(e) = var_ndv[k].iter_mut().find(|(pp, _)| *pp == p) {
                    e.1 = e.1.min(ndv);
                } else {
                    var_ndv[k].push((p, ndv));
                }
            }
        }
    }
    // A variable present in k leaves crosses exactly k - 1 splits of
    // any binary tree. A connected DP tree has n - 1 splits, each sharing
    // at least one variable. Equality rules out every multi-key split.
    let single_key = plain_select.is_some()
        && var_pats
            .iter()
            .map(|m| m.count_ones() as usize - 1)
            .sum::<usize>()
            == n - 1
        && prepared.iter().all(|p| distinct_pattern_vars(&p.pos_vars));
    let est: Vec<f64> = prepared.iter().map(|p| p.est as f64).collect();
    let mut probe_cost = single_key.then(|| bind_probe_cost(graph));
    let mut pricing = None;
    let star = var_pats.iter().any(|m| m.count_ones() as usize == n);
    let interruptible = single_key && budget::active();
    #[cfg(feature = "parallel")]
    let parallel_scan = interruptible && prepared.iter().any(|p| p.est >= PAR_THRESHOLD);
    if let (true, Some(vars)) = (interruptible, plain_select) {
        // A subtree is unique on its boundary key if every leaf is unique
        // on all its join keys. With at most one exception, each split has
        // a functional side, even when successive joins use different keys.
        let may_multiply = prepared
            .iter()
            .filter(|p| {
                p.pos_vars
                    .iter()
                    .flatten()
                    .any(|v| var_pats[var_idx[v]].count_ones() > 1 && !unique_on(graph, p, v))
            })
            .nth(1)
            .is_some();
        if may_multiply && var_idx.keys().any(|v| !vars.contains(v)) {
            // Keep the generic planner's projection before a product.
            probe_cost = None;
        } else if star {
            let seed = prepared
                .iter()
                .enumerate()
                .filter(|(_, p)| p.pos_vars.iter().flatten().count() == 1)
                .min_by_key(|(_, p)| p.est);
            // Keep Cout and parallel scans unless the smallest key-only range
            // can probe every other large leaf. The cheapest scan decides,
            // and a lone large seed has no parallel scan to save.
            #[cfg(feature = "parallel")]
            if parallel_scan
                && !seed.zip(probe_cost).is_some_and(|((i, seed), cost)| {
                    prepared
                        .iter()
                        .enumerate()
                        .filter(|(j, p)| *j != i && p.est >= PAR_THRESHOLD)
                        .min_by_key(|(_, p)| p.est)
                        .is_some_and(|(_, p)| p.prefer_bind_at_cost(seed.est, cost))
                })
            {
                probe_cost = None;
            }
            if !may_multiply {
                pricing = seed.and(probe_cost);
            }
        }
    }
    let mut qg = crate::dp::QueryGraph::build(est, var_pats, var_ndv);
    // Inspect Cout before repricing can discard independent intersections.
    // Indexed scans run on the caller, so retain a parallel fallback.
    #[cfg(feature = "parallel")]
    let parallel_chain = !star && parallel_scan;
    #[cfg(not(feature = "parallel"))]
    let parallel_chain = false;
    #[cfg(feature = "parallel")]
    let (mut tree, splits) = if parallel_chain {
        let splits = crate::dp::ProbeSplits::new(&qg, cfg.max_subgraphs)?;
        (splits.plan(&qg)?, Some(splits))
    } else {
        (crate::dp::plan(&qg, cfg.max_subgraphs)?, None)
    };
    #[cfg(not(feature = "parallel"))]
    let mut tree = crate::dp::plan(&qg, cfg.max_subgraphs)?;
    if (pricing.is_some() || parallel_chain)
        && probe_cost
            .is_some_and(|cost| preserve_cout(graph, prepared, &tree, parallel_chain, cost))
    {
        probe_cost = None;
    } else if let Some(cost) = pricing {
        qg.price_probes(cost);
        tree = crate::dp::plan(&qg, cfg.max_subgraphs)?;
    }
    // Require a potential saving of at least one parallel-sized range
    // after pricing the smallest input's probes. Retain the original
    // splits for fallback if an actual key produces too many matches.
    #[cfg(feature = "parallel")]
    if let Some(splits) = splits.filter(|_| probe_cost.is_none()) {
        let seed = prepared[goo_seed(prepared)].est;
        let cost = bind_probe_cost(graph);
        if prepared.iter().all(|p| p.id_pat[1].is_some())
            && saves_scan(graph, prepared, &tree, seed, cost)
        {
            qg.price_probes(cost);
            if let Some(priced) = splits.chain(&qg) {
                return Some((tree, single_key, DpAccess::Sparse(priced)));
            }
        }
    }
    Some((
        tree,
        single_key,
        probe_cost.map_or(DpAccess::Generic, DpAccess::Indexed),
    ))
}

/// An ordered leaf pair skips gaps directly. Neither range in that
/// pair represents a full scan that sparse execution could save.
#[cfg(all(feature = "dp-planner", feature = "parallel"))]
fn saves_scan(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    seed: usize,
    cost: usize,
) -> bool {
    use crate::dp::JoinTree::{Join, Leaf};
    match tree {
        Leaf(i) => prepared[*i].saves_parallel_scan(seed, cost),
        Join(l, r) => {
            #[cfg(not(target_arch = "wasm32"))]
            if let (Leaf(i), Leaf(j)) = (l.as_ref(), r.as_ref()) {
                if ordered_scan_pair(graph, &prepared[*i], &prepared[*j]) {
                    return false;
                }
            }
            saves_scan(graph, prepared, l, seed, cost) || saves_scan(graph, prepared, r, seed, cost)
        }
    }
}

#[cfg(feature = "dp-planner")]
fn preserve_cout(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    parallel_chain: bool,
    cost: usize,
) -> bool {
    use crate::dp::JoinTree::{Join, Leaf};
    let Join(l, r) = tree else { return false };
    let keep = |child| preserve_cout(graph, prepared, child, parallel_chain, cost);
    match (l.as_ref(), r.as_ref()) {
        (Leaf(i), Leaf(j)) => {
            let (left, right) = (&prepared[*i], &prepared[*j]);
            #[cfg(not(target_arch = "wasm32"))]
            if ordered_scan_pair(graph, left, right) {
                return true;
            }
            let (seed, rhs) = leaf_pair(left, right);
            parallel_chain && !rhs.prefer_bind_at_cost(seed.est, cost)
        }
        // The first pair can fan out before the join key changes. Its
        // smaller input does not bound the cost of probing a later leaf.
        #[cfg(feature = "parallel")]
        (Leaf(i), child) | (child, Leaf(i)) => {
            (parallel_chain && prepared[*i].est >= PAR_THRESHOLD) || keep(child)
        }
        (left, right) => keep(left) || keep(right),
    }
}

#[cfg(feature = "dp-planner")]
fn leaf_pair<'a>(a: &'a Prepared, b: &'a Prepared) -> (&'a Prepared, &'a Prepared) {
    if a.est <= b.est { (a, b) } else { (b, a) }
}

/// A wide, single-key SELECT can start from an exact key-only range.
/// Only bypass the generic tree when it must materialize a large leaf.
/// Charge the seed and every product, including the final wide rows,
/// against one small allowance. A decline discards the entire trial.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn try_seeded_star(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
) -> Result<Option<Bindings>, String> {
    use crate::dp::JoinTree::{self, Join, Leaf};

    // A pair of payload scans merges in subject order. Its sorted output
    // rules out a sparse hash probe of the sibling (project_sparse_matches).
    fn scan_size(tree: &JoinTree, prepared: &[Prepared], seed: usize) -> usize {
        let Join(l, r) = tree else { return 0 };
        let payload = |t: &JoinTree| matches!(t, Leaf(j) if *j != seed);
        match (l.as_ref(), r.as_ref()) {
            (Leaf(i), Join(a, b)) | (Join(a, b), Leaf(i)) if payload(a) && payload(b) => {
                prepared[*i].est
            }
            _ => scan_size(l, prepared, seed).max(scan_size(r, prepared, seed)),
        }
    }

    let i = goo_seed(prepared);
    let seed = &prepared[i];
    if !matches!(
        seed.id_pat,
        [Some(_), Some(_), None] | [None, Some(_), Some(_)]
    ) || seed.est > CAPPED_SEED_BLOCK
        || !graph.store().has_perm(sparq_core::store::Perm::Pso)
    {
        return Ok(None);
    }
    let key = seed.pos_vars.iter().flatten().next();
    let cost = bind_probe_cost(graph);
    // Price every intermediate row as a probe, leaving at least one
    // parallel-sized range of savings even if the trial fills its quota.
    let limit = (scan_size(tree, prepared, i).saturating_sub(PAR_THRESHOLD)
        / trial_probe_cost(graph))
    .min(CAPPED_SEED_BLOCK);
    if seed.est >= limit {
        return Ok(None);
    }
    let mut arms = Vec::with_capacity(prepared.len() - 1);
    for (j, p) in prepared.iter().enumerate() {
        if j == i {
            continue;
        }
        if !matches!(p.id_pat, [None, Some(_), None])
            || p.pos_vars[0].as_ref() != key
            || !p.prefer_bind_at_cost(seed.est, cost)
        {
            return Ok(None);
        }
        arms.push(p);
    }

    budget::check(0)?;
    arms.sort_unstable_by_key(|p| p.est);
    let mut driver = eval_join_tree(graph, prepared, &Leaf(i), &[], None);
    let mut remaining = limit - seed.est;
    for p in arms {
        budget::check(0)?;
        if driver.rows.is_empty() {
            break;
        }
        let Some(rows) = probe_leaf(graph, p, driver, None, &mut remaining)? else {
            return Ok(None);
        };
        driver = rows;
    }
    Ok(Some(driver))
}

/// Keep the selected splits. If the final leaf is the largest range and
/// the other leaves are small, the actual sibling may rule it out or
/// justify a few bound probes. Otherwise keep the original input layout.
#[cfg(all(feature = "dp-planner", feature = "parallel"))]
fn try_root_leaf(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    projection: Option<&[Variable]>,
    sink: Option<&mut JoinSink>,
) -> Result<Option<Bindings>, String> {
    use crate::dp::JoinTree::{Join, Leaf};
    let (Join(l, r), Some(vars)) = (tree, projection) else {
        return Ok(None);
    };
    let (i, child, leaf) = match (l.as_ref(), r.as_ref()) {
        (Leaf(i), child) => (*i, child, l),
        (child, Leaf(i)) => (*i, child, r),
        #[cfg(not(target_arch = "wasm32"))]
        _ => return Ok(try_keyed_star(graph, prepared, tree)),
        #[cfg(target_arch = "wasm32")]
        _ => return Ok(None),
    };
    let p = &prepared[i];
    if prepared.iter().enumerate().any(|(j, other)| {
        other.id_pat[1].is_none() || (j != i && (other.est >= PAR_THRESHOLD || other.est > p.est))
    }) {
        return Ok(None);
    }
    #[cfg(test)]
    bind_join_run_grouping::observe_dp_join(false);
    #[cfg(not(target_arch = "wasm32"))]
    let keyed = try_keyed_star(graph, prepared, child);
    #[cfg(target_arch = "wasm32")]
    let keyed = None;
    let driver = keyed.unwrap_or_else(|| eval_join_tree(graph, prepared, child, &[], None));
    budget::charge_intermediate(driver.rows.len(), driver.vars.len());
    budget::check(0)?;
    let n = driver.rows.len();
    if n == 0 {
        return Ok(Some(driver));
    }
    // A single key needs just one range lookup even when it ties the
    // smallest input. The bounded probe checks fanout before copying rows.
    // Otherwise require the intersection to improve on the smallest input.
    let lone_key = n == 1 && driver.vars.len() == 1;
    if (lone_key || n < prepared[goo_seed(prepared)].est)
        && p.saves_parallel_scan(n, trial_probe_cost(graph))
    {
        // Probing can sort its input. Keep the completed sibling in its
        // original order for the projected join if a key fans out.
        let trial = Bindings::new(
            driver.vars.clone(),
            driver.rows.clone(),
            driver.sorted_by.clone(),
        );
        if let Some(rows) = probe_leaf(graph, p, trial, None, &mut (PAR_THRESHOLD - n))? {
            return Ok(Some(rows));
        }
        budget::check(0)?;
    }
    let other = eval_join_tree(graph, prepared, leaf, &[], None);
    let out = if matches!(l.as_ref(), Leaf(_)) {
        join_projected_to(other, driver, vars, sink)
    } else {
        join_projected_to(driver, other, vars, sink)
    };
    budget::charge_intermediate(out.rows.len(), out.vars.len());
    #[cfg(test)]
    bind_join_run_grouping::observe_dp_work(out.rows.len());
    Ok(Some(out))
}

/// Pending leaves are stacked from the root down. Their variables and
/// the SELECT list must survive each probe, even if the next key changes.
#[cfg(all(feature = "dp-planner", feature = "parallel"))]
struct SparseProjection<'a> {
    selected: &'a [Variable],
    pending: Vec<&'a Prepared>,
}

/// Follow a linear tree from its smallest initial range. Each split has
/// exactly one shared variable and all slots in a leaf are distinct.
/// Discard the trial if its intermediates together grow to scan size.
/// No partial result may escape a decline.
#[cfg(all(feature = "dp-planner", feature = "parallel"))]
fn try_sparse_chain<'a>(
    graph: &Graph,
    prepared: &'a [Prepared],
    tree: &crate::dp::JoinTree,
    projection: &mut SparseProjection<'a>,
    remaining: &mut usize,
) -> Result<Option<Bindings>, String> {
    use crate::dp::JoinTree::{Join, Leaf};
    let Join(l, r) = tree else { unreachable!() };
    budget::check(0)?;
    // A small leaf can still be worth probing to avoid a parallel scan
    // elsewhere in the chain. Bound that work by the smallest such scan.
    let driver_limit = |p: &Prepared| (p.est.max(PAR_THRESHOLD) - 1) / trial_probe_cost(graph);
    let (driver, p) = match (l.as_ref(), r.as_ref()) {
        (Leaf(i), Leaf(j)) => {
            let (seed, rhs) = leaf_pair(&prepared[*i], &prepared[*j]);
            if seed.est > *remaining {
                return Ok(None);
            }
            let rows = scan_to_bindings(
                graph,
                &seed.id_pat,
                &seed.pos_vars,
                None,
                None,
                Some(usize::MAX),
                #[cfg(feature = "semijoin-bitmap")]
                None,
            );
            if rows.rows.len() > (*remaining).min(driver_limit(rhs)) {
                return Ok(None);
            }
            *remaining -= rows.rows.len();
            (rows, rhs)
        }
        (Leaf(i), child) | (child, Leaf(i)) => {
            let p = &prepared[*i];
            projection.pending.push(p);
            let Some(rows) = try_sparse_chain(graph, prepared, child, projection, remaining)?
            else {
                return Ok(None);
            };
            projection.pending.pop();
            (rows, p)
        }
        _ => return Ok(None),
    };
    budget::check(0)?;
    if driver.rows.is_empty() {
        return Ok(Some(driver));
    }
    // The next leaf caps this step only. Charge the shared allowance
    // for every pair examined, including keys rejected by lookahead.
    let limit = projection
        .pending
        .last()
        .map_or(*remaining, |next| (*remaining).min(driver_limit(next)));
    let mut available = limit;
    let out = probe_leaf(graph, p, driver, Some(projection), &mut available)?;
    *remaining -= limit - available;
    Ok(out)
}

/// A new endpoint must also occur in the next leaf if it is the next
/// join key. Check a selective range before copying and sorting the
/// product. The next join still emits all matching payloads and duplicates.
#[cfg(all(feature = "dp-planner", feature = "parallel"))]
fn next_keys<'a>(
    graph: &'a Graph,
    p: &Prepared,
    bound: usize,
    next: &Prepared,
) -> Option<impl FnMut(&[Id; 3]) -> bool + 'a> {
    // Sparse chains have fixed predicates. Only consider large ranges
    // where the next leaf can cover at most half the estimated distinct keys.
    let pos = 2 - bound;
    let key = next.var_pos(p.pos_vars[pos].as_ref()?)?;
    if graph.store().is_compressed()
        || p.est < PAR_THRESHOLD
        || next.est > PAR_THRESHOLD
        || 2.0 * next.est as f64 > pattern_var_ndv(graph, &p.id_pat, pos, p.est)
    {
        return None;
    }
    let scan = graph.store().scan_sorted(&next.id_pat, key);
    let col = next.id_pat.iter().flatten().count();
    // A compact store can return a different order.
    if scan.perm.order()[col] != key {
        return None;
    }
    let std::borrow::Cow::Borrowed(rows) = scan.rows else {
        return None;
    };
    // Wait until binary searches have done roughly a scan's worth of
    // comparisons. Count actual probes, since repeated drivers share a run.
    #[cfg(not(target_arch = "wasm32"))]
    let mut until_build = match rows.len() {
        0 | 1 => 0,
        n => 1 + n.div_ceil(n.ilog2() as usize),
    };
    #[cfg(not(target_arch = "wasm32"))]
    let mut bitmap = None;
    // Keep the adaptive lookup out of the bind loop when no filter applies.
    Some(
        #[inline(never)]
        move |row: &[Id; 3]| {
            let id = row[pos];
            #[cfg(not(target_arch = "wasm32"))]
            {
                if until_build > 0 {
                    until_build -= 1;
                    if until_build == 0 {
                        // Spend at most one binding row per input triple.
                        bitmap = crate::semijoin::KeyFilter::bounded_bitmap(
                            rows[0][col],
                            rows[rows.len() - 1][col],
                            rows.iter().map(|r| r[col]),
                            (rows.len() * size_of::<Row>() * 8) as u64,
                        );
                    }
                }
                if let Some(keys) = &bitmap {
                    #[cfg(test)]
                    bind_join_run_grouping::SPARSE_BITMAP.set(true);
                    return keys.contains(id);
                }
            }
            rows.binary_search_by_key(&id, |r| r[col]).is_ok()
        },
    )
}

#[cfg(all(feature = "dp-planner", feature = "parallel"))]
fn probe_leaf(
    graph: &Graph,
    p: &Prepared,
    driver: Bindings,
    projection: Option<&SparseProjection<'_>>,
    remaining: &mut usize,
) -> Result<Option<Bindings>, String> {
    let key = p.driver_key(&driver);
    let mut filter = projection
        .and_then(|project| project.pending.last())
        .and_then(|next| next_keys(graph, p, key.1, next));
    let needed = |v: &Variable| {
        projection.is_none_or(|project| {
            project.selected.contains(v)
                || project.pending.iter().any(|leaf| leaf.var_pos(v).is_some())
        })
    };
    bind_join_bounded::<true>(
        (graph, graph.store()),
        driver,
        &p.id_pat,
        &p.pos_vars,
        key,
        None,
        (
            remaining,
            |row| filter.as_mut().is_none_or(|keep| keep(row)),
            needed,
        ),
    )
}

/// A key-only pattern is unique by triple identity. For open predicate
/// ranges use base statistics only when the index counts that column.
#[cfg(feature = "dp-planner")]
fn unique_on(graph: &Graph, p: &Prepared, key: &Variable) -> bool {
    use sparq_core::store::Perm;
    if p.pos_vars.iter().flatten().count() == 1 {
        return true;
    }
    let Some(stats) = p.id_pat[1].and_then(|id| graph.store().pred_stat(id)) else {
        return false;
    };
    if graph.store().has_pending(&p.id_pat) {
        return false;
    }
    match p.var_pos(key) {
        Some(0) if graph.store().has_perm(Perm::Pso) => stats.ndv_subj == stats.count,
        Some(2) => stats.ndv_obj == stats.count,
        _ => false,
    }
}

// ---- (sq-7d3dj.30.14) membership-cluster pre-materialisation ---------
//
// Given a `crate::cluster::ClusterPlan` partition of the BGP, evaluate the two
// sub-BGPs (the standalone {anchor, membership} cluster and the driver `rest`)
// INDEPENDENTLY with the ordinary greedy `eval_bgp_binary`, then NATURAL-JOIN them
// with the shared `join_bindings`. Both sides are evaluated UNCORRELATED, so the
// materialised cluster is the full union-compatible relation greedy would also have
// produced — there is no cross-site sideways-information hazard (there is only one
// evaluation of the cluster). A BGP is a commutative/associative natural join, so the
// result bag is IDENTICAL to the flat greedy plan for any partition — the win is
// purely that bounding the shared variable from the small anchor avoids driving the
// wide unbound-predicate relation per `rest` binding. Only compiled under the opt-in
// `cluster-materialize` feature.
//
// `pat_filters[i]` is a (COLUMN-position, cmp) pushed-down sargable filter for pattern
// `i`; the column position is intrinsic to the pattern (not a BGP-relative index), so
// re-slicing per sub-BGP needs no remapping. `detect` has already declined any cluster
// pattern that carries a filter, so a cluster pattern's slot is always `None` here; the
// `rest` slots carry through verbatim.
#[cfg(feature = "cluster-materialize")]
pub(super) fn eval_bgp_cluster(
    graph: &Graph,
    patterns: &[TriplePattern],
    pat_filters: &[Option<(usize, ScanCmp)>],
    plan: &crate::cluster::ClusterPlan,
) -> Result<Bindings, String> {
    let sub = |idxs: &[usize]| -> (Vec<TriplePattern>, Vec<Option<(usize, ScanCmp)>>) {
        (
            idxs.iter().map(|&i| patterns[i].clone()).collect(),
            idxs.iter().map(|&i| pat_filters.get(i).copied().flatten()).collect(),
        )
    };
    let (cluster_pats, cluster_filts) = sub(&plan.cluster);
    let (rest_pats, rest_filts) = sub(&plan.rest);
    let cluster = eval_bgp_binary(graph, &cluster_pats, &cluster_filts)?;
    // An empty cluster makes the whole (inner) BGP empty — short-circuit like the
    // greedy loop does when a bind join empties the running result.
    if cluster.rows.is_empty() {
        return Ok(Bindings::unsorted(collect_vars(patterns), vec![]));
    }
    let rest = eval_bgp_binary(graph, &rest_pats, &rest_filts)?;
    Ok(join_bindings(cluster, rest))
}

/// Run a connected DP tree with exactly one shared variable at each split.
/// Orient a leaf pair by estimated size. A subtree always drives a sibling
/// leaf, so a selective result can probe the index without scanning that leaf.
#[cfg(feature = "dp-planner")]
fn eval_plain_tree(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    probe_cost: usize,
    sink: Option<&mut JoinSink>,
) -> Result<Bindings, String> {
    use crate::dp::JoinTree::{Join, Leaf};
    let Join(l, r) = tree else {
        unreachable!("leaf scans are handled at their parent")
    };
    #[cfg(test)]
    bind_join_run_grouping::observe_dp_join(true);
    budget::check(0)?;
    let eval = |child| {
        let rows = eval_plain_tree(graph, prepared, child, probe_cost, None)?;
        #[cfg(test)]
        bind_join_run_grouping::observe_dp_work(rows.rows.len());
        Ok::<_, String>(rows)
    };
    // The bounded scanner polls on the caller. Use its full range for
    // interruptible plans so a busy worker pool cannot stall a scan.
    let scan_limit = budget::active().then_some(usize::MAX);
    let (driver, p) = match (l.as_ref(), r.as_ref()) {
        (Leaf(i), Leaf(j)) => {
            let (p, rhs) = leaf_pair(&prepared[*i], &prepared[*j]);
            // A raw ordered merge can skip gaps without reading either
            // range in full. Compressed scans decode the ranges up front,
            // so keep selective probes there.
            #[cfg(not(target_arch = "wasm32"))]
            if budget::active() {
                let merge = !rhs.prefer_bind_at_cost(p.est, probe_cost);
                if merge || !graph.store().is_compressed() {
                    if let Some(out) =
                        try_project_scans(graph, prepared, tree, &[], Some(merge), None)
                    {
                        budget::charge_intermediate(out.rows.len(), out.vars.len());
                        return Ok(out);
                    }
                }
            }
            let sort = p
                .pos_vars
                .iter()
                .position(|v| v.as_ref().is_some_and(|v| rhs.var_pos(v).is_some()));
            let seed = scan_to_bindings(
                graph,
                &p.id_pat,
                &p.pos_vars,
                sort,
                None,
                scan_limit,
                #[cfg(feature = "semijoin-bitmap")]
                None,
            );
            (seed, rhs)
        }
        (Leaf(i), child) | (child, Leaf(i)) => (eval(child)?, &prepared[*i]),
        (left, right) => return join_dp_inputs(eval(left)?, eval(right)?, sink),
    };
    // A scan or a completed subtree can outlive the deadline.
    budget::check(driver.rows.len())?;
    let (col, pos) = p.driver_key(&driver);
    if p.prefer_bind_at_cost(driver.rows.len(), probe_cost) {
        if budget::working_set_limited() {
            // Size a common key's matches before building them. Each pair
            // contributes a row and only the join column is shared.
            let width = driver.vars.len() + p.pos_vars.iter().flatten().count() - 1;
            let admitted = budget::admitted_rows(width);
            let mut remaining = admitted;
            return bind_join_bounded::<true>(
                (graph, graph.store()),
                driver,
                &p.id_pat,
                &p.pos_vars,
                (col, pos),
                None,
                (&mut remaining, |_| true, |_| true),
            )?
            .ok_or_else(|| {
                budget::charge_intermediate(admitted + 1, width);
                budget::check(0).expect_err("the unfiltered bind exceeds its allowance")
            });
        }
        let last = sink.filter(|s| s.admits(driver.rows.len(), p.est));
        return bind_join_to(
            (graph, graph.store()), driver, &p.id_pat, &p.pos_vars, (col, pos), None, last,
        );
    }
    let ordered = driver.sorted_by.as_ref() == Some(&driver.vars[col]);
    // A balanced merge with unique driver keys gains little from
    // building a membership set as large as the scan itself.
    #[cfg(feature = "semijoin-bitmap")]
    let keys = if ordered
        && driver.rows.len() >= p.est
        && driver.rows.windows(2).all(|w| w[0][col] < w[1][col])
    {
        None
    } else {
        crate::semijoin::KeyFilter::build(driver.rows.iter().map(|r| r[col]))
    };
    let other = scan_to_bindings(
        graph,
        &p.id_pat,
        &p.pos_vars,
        ordered.then_some(pos),
        None,
        scan_limit,
        #[cfg(feature = "semijoin-bitmap")]
        keys.as_ref().map(|k| (pos, k)),
    );
    join_dp_inputs(driver, other, sink)
}

#[cfg(feature = "dp-planner")]
fn large_shared_run(left: &Bindings, right: &Bindings, key: &Variable) -> bool {
    let (lk, rk) = (left.col(key).unwrap(), right.col(key).unwrap());
    let mut l = left.rows.chunk_by(|a, b| a[lk] == b[lk]).peekable();
    let mut r = right.rows.chunk_by(|a, b| a[rk] == b[rk]).peekable();
    while let (Some(a), Some(b)) = (l.peek(), r.peek()) {
        let order = a[0][lk].cmp(&b[0][rk]);
        if order.is_eq() && a.len().saturating_mul(b.len()) > 65_536 {
            return true;
        }
        if !order.is_gt() {
            l.next();
        }
        if !order.is_lt() {
            r.next();
        }
    }
    false
}

#[cfg(feature = "dp-planner")]
fn join_dp_inputs(
    driver: Bindings,
    other: Bindings,
    sink: Option<&mut JoinSink>,
) -> Result<Bindings, String> {
    budget::check(0)?;
    let limited = budget::working_set_limited();
    let _width = limited.then(|| {
        let extra = other
            .vars
            .iter()
            .filter(|v| driver.col(v).is_none())
            .count();
        budget::row_width(driver.vars.len() + extra)
    });
    let sink = sink.filter(|s| s.admits(driver.rows.len(), other.rows.len()));
    // Compact indexes can decline a requested scan order.
    let out = match driver.sorted_by.as_ref() {
        Some(key) if other.sorted_by.as_ref() == Some(key) => {
            // Size a common key's matches before building them. Hash probing
            // checks the limit after each probe row in a large run.
            if limited && large_shared_run(&driver, &other, key) {
                hash_join_with_parallelism(&driver, &other, false)
            } else {
                merge_join_to(&driver, &other, key, sink)
            }
        }
        _ => hash_join_to(&driver, &other, !budget::active(), sink),
    };
    budget::charge_intermediate(out.rows.len(), out.vars.len());
    Ok(out)
}

/// Evaluate the chosen join tree. Project matching rows directly for ordered
/// sibling scans or a large ordered probe with sparse build keys.
#[cfg(feature = "dp-planner")]
pub(super) fn eval_join_tree(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    pat_filters: &[Option<(usize, ScanCmp)>],
    projection: Option<&[Variable]>,
) -> Bindings {
    eval_subtree(graph, prepared, tree, pat_filters, projection, None, None)
}

#[cfg(feature = "dp-planner")]
fn eval_subtree(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    pat_filters: &[Option<(usize, ScanCmp)>],
    projection: Option<&[Variable]>,
    _sibling: Option<(&Bindings, bool)>,
    #[allow(unused_mut)] mut sink: Option<&mut JoinSink>,
) -> Bindings {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(out) = try_project_tree(
        graph, prepared, tree, pat_filters, projection, _sibling, sink.as_deref_mut(),
    ) {
        #[cfg(test)]
        if matches!(tree, crate::dp::JoinTree::Join(..)) {
            bind_join_run_grouping::observe_dp_join(false);
            bind_join_run_grouping::observe_dp_work(out.rows.len());
        }
        budget::charge_intermediate(out.rows.len(), out.vars.len());
        return out;
    }
    let out = match tree {
        crate::dp::JoinTree::Leaf(i) => {
            let p = &prepared[*i];
            scan_to_bindings(
                graph,
                &p.id_pat,
                &p.pos_vars,
                None,
                pat_filters.get(*i).copied().flatten(),
                None,
                #[cfg(feature = "semijoin-bitmap")]
                None,
            )
        }
        crate::dp::JoinTree::Join(l, r) => {
            #[cfg(test)]
            bind_join_run_grouping::observe_dp_join(false);
            let left = eval_join_tree(graph, prepared, l, pat_filters, None);
            // Only the immediate parent can restrict the right subtree.
            let sibling = Some((&left, projection.is_some()));
            let right = eval_subtree(graph, prepared, r, pat_filters, None, sibling, None);
            let result = match projection {
                Some(vars) => join_projected_to(left, right, vars, sink),
                None => join_bindings_to(left, right, sink),
            };
            #[cfg(test)]
            bind_join_run_grouping::observe_dp_work(result.rows.len());
            result
        }
    };
    budget::charge_intermediate(out.rows.len(), out.vars.len());
    out
}

pub(crate) fn collect_vars(patterns: &[TriplePattern]) -> Vec<Variable> {
    let mut vars = Vec::new();
    for tp in patterns {
        for v in [tp_var(&tp.subject), nnp_var(&tp.predicate), tp_var(&tp.object)].into_iter().flatten() {
            if !vars.contains(&v) {
                vars.push(v);
            }
        }
    }
    vars
}

/// Flattens a top-level `&&` tree into its conjuncts (left-to-right); a non-`And`
/// expression is a single conjunct. A surviving FILTER row needs EVERY conjunct
/// TRUE (false and type-error both eliminate), which is what licenses treating one
/// mandatory conjunct as a join key.
#[cfg(any(feature = "value-join", feature = "spatial-join"))]
pub(super) fn top_conjuncts(e: &Expression) -> Vec<&Expression> {
    match e {
        Expression::And(a, b) => {
            let mut v = top_conjuncts(a);
            v.extend(top_conjuncts(b));
            v
        }
        other => vec![other],
    }
}

#[derive(Default)]
#[cfg(any(feature = "value-join", feature = "spatial-join"))]
pub(crate) struct Component {
    pub(crate) patterns: Vec<TriplePattern>,
    pub(crate) filters: Vec<Expression>,
}

/// The same partition drives both value and spatial joins.
#[cfg(any(feature = "value-join", feature = "spatial-join"))]
pub(super) struct ComponentLayout {
    comp_of_pattern: Vec<usize>,
    comp_vars: Vec<FxHashSet<Variable>>,
    pub(super) var_comp: FxHashMap<Variable, usize>,
}

#[cfg(any(feature = "value-join", feature = "spatial-join"))]
impl ComponentLayout {
    /// Push whole local filters only. A mixed filter or a filter with no
    /// variables stays residual. The caller must establish reorder safety.
    pub(super) fn split(
        &self,
        patterns: &[TriplePattern],
        filters: &[Expression],
    ) -> (Vec<Component>, Vec<Expression>) {
        let n_comps = self.comp_vars.len();
        let mut components: Vec<_> = (0..n_comps).map(|_| Component::default()).collect();
        for (tp, ci) in patterns.iter().zip(self.comp_of_pattern.iter().copied()) {
            components[ci].patterns.push(tp.clone());
        }
        let mut residual: Vec<Expression> = Vec::new();
        for f in filters {
            let mut vs = FxHashSet::default();
            expr_vars(f, &mut vs);
            match (0..n_comps).find(|&i| !vs.is_empty() && vs.is_subset(&self.comp_vars[i])) {
                Some(ci) => components[ci].filters.push(f.clone()),
                None => residual.push(f.clone()),
            }
        }
        (components, residual)
    }
}

/// Collect every variable an expression reads, including `BOUND`.
#[cfg(any(feature = "value-join", feature = "spatial-join", not(target_arch = "wasm32")))]
pub(super) fn expr_vars(e: &Expression, out: &mut FxHashSet<Variable>) {
    use Expression::*;
    match e {
        Variable(v) | Bound(v) => {
            out.insert(v.clone());
        }
        NamedNode(_) | Literal(_) => {}
        And(a, b)
        | Or(a, b)
        | Equal(a, b)
        | SameTerm(a, b)
        | Greater(a, b)
        | GreaterOrEqual(a, b)
        | Less(a, b)
        | LessOrEqual(a, b)
        | Add(a, b)
        | Subtract(a, b)
        | Multiply(a, b)
        | Divide(a, b) => {
            expr_vars(a, out);
            expr_vars(b, out);
        }
        UnaryPlus(a) | UnaryMinus(a) | Not(a) => expr_vars(a, out),
        In(a, list) => {
            expr_vars(a, out);
            for x in list {
                expr_vars(x, out);
            }
        }
        If(c, t, f) => {
            expr_vars(c, out);
            expr_vars(t, out);
            expr_vars(f, out);
        }
        Coalesce(list) | FunctionCall(_, list) => {
            for x in list {
                expr_vars(x, out);
            }
        }
        Exists(p) => {
            let mut vs = FxHashSet::default();
            collect_pattern_vars(p, &mut vs);
            out.extend(vs);
        }
    }
}

#[cfg(any(feature = "value-join", feature = "spatial-join"))]
pub(super) fn component_layout(patterns: &[TriplePattern]) -> Option<ComponentLayout> {
    let (comp_of_pattern, n_comps) = pattern_components(patterns, |_| false);
    if n_comps < 2 {
        return None;
    }
    let mut comp_vars: Vec<FxHashSet<Variable>> = vec![FxHashSet::default(); n_comps];
    let mut var_comp: FxHashMap<Variable, usize> = FxHashMap::default();
    for (i, tp) in patterns.iter().enumerate() {
        for v in collect_vars(std::slice::from_ref(tp)) {
            var_comp.insert(v.clone(), comp_of_pattern[i]);
            comp_vars[comp_of_pattern[i]].insert(v);
        }
    }
    Some(ComponentLayout {
        comp_of_pattern,
        comp_vars,
        var_comp,
    })
}

/// Group patterns connected by unseeded variables. Return the dense component
/// index of each pattern in first-appearance order and the component count.
pub(super) fn pattern_components(
    patterns: &[TriplePattern],
    seeded: impl Fn(&Variable) -> bool,
) -> (Vec<usize>, usize) {
    let n = patterns.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], x: usize) -> usize {
        let mut r = x;
        while parent[r] != r {
            r = parent[r];
        }
        let mut c = x;
        while parent[c] != r {
            let next = parent[c];
            parent[c] = r;
            c = next;
        }
        r
    }
    let mut first_use: FxHashMap<Variable, usize> = FxHashMap::default();
    for (i, tp) in patterns.iter().enumerate() {
        let vars = [tp_var(&tp.subject), nnp_var(&tp.predicate), tp_var(&tp.object)];
        for v in vars.into_iter().flatten().filter(|v| !seeded(v)) {
            match first_use.get(&v) {
                Some(&j) => {
                    let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                    if ri != rj {
                        parent[ri] = rj;
                    }
                }
                None => {
                    first_use.insert(v, i);
                }
            }
        }
    }
    let mut label: FxHashMap<usize, usize> = FxHashMap::default();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let r = find(&mut parent, i);
        let next = label.len();
        out.push(*label.entry(r).or_insert(next));
    }
    let k = label.len();
    (out, k)
}

#[cfg(all(test, feature = "dp-planner", not(target_arch = "wasm32")))]
#[path = "planning_limits_tests.rs"]
pub(super) mod limits_tests;
