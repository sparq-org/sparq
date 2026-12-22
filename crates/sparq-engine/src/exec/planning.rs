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
const BIND_PROBE_COST: usize = 8;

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

impl Prepared {
    #[cfg(feature = "dp-planner")]
    pub(super) fn key_only(&self) -> bool {
        self.pos_vars.iter().flatten().count() == 1
    }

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
    fn saves_parallel_scan(&self, rows: usize, cost: usize) -> bool {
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
    _capped: bool,
    _dry_label: Option<&mut String>,
) -> Result<f64, String> {
    let mut patterns = Vec::new();
    let mut filters = Vec::new();
    flatten_conjunction(p, &mut patterns, &mut filters);
    #[cfg(feature = "value-join")]
    if !_capped && seeds.is_empty() {
        if let Some(plan) = component_join_plan(&patterns, &filters) {
            // As in GOO, disconnected inputs multiply before residual filters.
            // Only the filters of each component can seed its scans.
            let mut label = _dry_label;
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
    estimate_flat(graph, &patterns, &filters, seeds, _capped, _dry_label)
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
    cur_card.max(0.0)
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
) -> Option<Result<Bindings, String>> {
    let plain_select = match output {
        BgpOutput::PlainSelect(vars) => Some(vars),
        BgpOutput::General(_) => None,
    };
    let (tree, single_key, access) = plan_bgp_dp(graph, prepared, cfg, plain_select)?;
    let result = if let DpAccess::Indexed(cost) = access {
        let result = eval_plain_tree(graph, prepared, &tree, cost);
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
        let generic = || {
            Ok(eval_join_tree(
                graph,
                prepared,
                &tree,
                pat_filters,
                projection,
            ))
        };
        #[cfg(feature = "parallel")]
        if single_key && budget::active() && !graph.store().is_compressed() {
            let trial = match (&access, plain_select) {
                (DpAccess::Sparse(candidate), Some(vars)) => {
                    let mut projection = SparseProjection {
                        selected: vars,
                        pending: Vec::with_capacity(prepared.len()),
                    };
                    let mut remaining = PAR_THRESHOLD;
                    try_sparse_chain(graph, prepared, candidate, &mut projection, &mut remaining)
                }
                _ => try_root_leaf(graph, prepared, &tree, projection),
            };
            #[cfg(test)]
            bind_join_run_grouping::SPARSE_USED
                .set(matches!(access, DpAccess::Sparse(_)) && matches!(trial, Ok(Some(_))));
            match trial {
                Ok(Some(rows)) => Ok(rows),
                Err(e) => Err(e),
                Ok(None) => budget::check(0).and_then(|_| generic()),
            }
        } else {
            generic()
        }
        #[cfg(not(feature = "parallel"))]
        generic()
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
    #[cfg(not(feature = "parallel"))]
    let parallel_scan = false;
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
                .filter(|(_, p)| p.key_only())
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
                pricing = probe_cost.zip(seed.map(|(i, _)| i));
            }
        }
    }
    let mut qg = crate::dp::QueryGraph::build(est, var_pats, var_ndv);
    // Inspect Cout before repricing can discard independent intersections.
    // Indexed scans run on the caller, so retain a parallel fallback.
    let parallel_chain = !star && parallel_scan;
    #[cfg(feature = "parallel")]
    let (mut tree, splits) = if parallel_chain {
        let splits = crate::dp::ProbeSplits::new(&qg, cfg.max_subgraphs)?;
        (splits.plan(&qg)?, Some(splits))
    } else {
        (crate::dp::plan(&qg, cfg.max_subgraphs)?, None)
    };
    #[cfg(not(feature = "parallel"))]
    let mut tree = crate::dp::plan(&qg, cfg.max_subgraphs)?;
    if let Some((cost, seed)) = pricing {
        let ordered = preserve_cout(graph, prepared, &tree, false, cost);
        let key = prepared[seed].pos_vars.iter().flatten().next();
        // A star forms a clique. Bound the exponential second search even
        // when the scans look expensive enough to justify probing.
        const MAX_REPRICED_ORDERED_STAR_PATTERNS: usize = 9;
        if ordered
            && (n > MAX_REPRICED_ORDERED_STAR_PATTERNS
                || !parallel_scan
                || graph.store().is_compressed()
                || graph.store().has_overlay()
                // An empty arm can skip the final scan. A payload before
                // the key can drive a sparse scan of a large sibling.
                || prepared.iter().any(|p| {
                    p.est == 0 || p.id_pat[1].is_none() || p.pos_vars.iter().flatten().next() != key
                })
                // Only one arm can join the seed before the probes begin.
                || prepared
                    .iter()
                    .enumerate()
                    .filter(|(i, p)| *i != seed && !p.prefer_bind_at_cost(prepared[seed].est, cost))
                    .nth(1)
                    .is_some())
        {
            return Some((tree, single_key, DpAccess::Generic));
        }
        #[cfg(not(target_arch = "wasm32"))]
        let savings = if ordered {
            let mut required = None;
            let scans = star_scan_rows(graph, prepared, &tree, &mut required).unwrap_or(0);
            // Ordered merges may already cover all the large scans.
            // Avoid a second search just to replace small standalone scans.
            #[cfg(feature = "parallel")]
            if scans < PAR_THRESHOLD {
                return Some((tree, single_key, DpAccess::Generic));
            }
            // Leave a lone large root to try_root_leaf. It can batch probes
            // when the intersection yields at least two keys but fewer rows
            // than either input, even if the seed's partner binds a payload.
            #[cfg(feature = "parallel")]
            if n == 3
                && required.is_some_and(|(i, j)| {
                    [i, j]
                        .into_iter()
                        .all(|k| (3..PAR_THRESHOLD).contains(&prepared[k].est))
                })
                && prepared.iter().any(|p| p.saves_parallel_scan(2, cost))
            {
                return Some((tree, single_key, DpAccess::Generic));
            }
            let probes = prepared[seed]
                .est
                .saturating_mul(cost)
                .saturating_mul(n - 2);
            // A required merge must itself be a valid start for the probe chain.
            if scans <= probes
                || required
                    .is_some_and(|pair| unique_star_partner(graph, prepared, seed, pair).is_none())
            {
                return Some((tree, single_key, DpAccess::Generic));
            }
            Some((scans - probes, required))
        } else {
            None
        };
        qg.price_probes(cost);
        #[cfg(test)]
        bind_join_run_grouping::DP_REPRICED.set(true);
        let candidate = crate::dp::plan(&qg, cfg.max_subgraphs)?;
        #[cfg(not(target_arch = "wasm32"))]
        if savings.is_some_and(|(remaining, required)| {
            !cheaper_ordered_star(graph, prepared, &candidate, seed, cost, remaining, required)
        }) {
            return Some((tree, single_key, DpAccess::Generic));
        }
        tree = candidate;
    } else if parallel_chain
        && probe_cost.is_some_and(|cost| preserve_cout(graph, prepared, &tree, true, cost))
    {
        probe_cost = None;
    }
    // Require a potential saving of at least one parallel-sized range
    // after pricing the smallest input's probes. Retain the original
    // splits for fallback if an actual key produces too many matches.
    #[cfg(feature = "parallel")]
    if let Some(splits) = splits.filter(|_| probe_cost.is_none() && !graph.store().is_compressed())
    {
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

/// The initial pair must include the seed and cannot multiply its rows.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn unique_star_partner<'a>(
    graph: &Graph,
    prepared: &'a [Prepared],
    seed: usize,
    pair: (usize, usize),
) -> Option<&'a Prepared> {
    let other = match pair {
        (i, j) | (j, i) if i == seed => &prepared[j],
        _ => return None,
    };
    let key = prepared[seed].pos_vars.iter().flatten().next()?;
    // When two key filters drive a single multivalued arm, keep the
    // root executor's bounded probes and fallback on excessive fan-out.
    if prepared.len() == 3 && other.key_only() && prepared.iter().any(|p| !unique_on(graph, p, key))
    {
        return None;
    }
    unique_on(graph, other, key).then_some(other)
}

/// Bound the work of replacing ordered scans with a single probe chain.
/// Keep the seed's ordered intersection, if any. Until the final arm, every
/// join must be functional so actual driver rows cannot exceed the bound.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn cheaper_ordered_star(
    graph: &Graph,
    prepared: &[Prepared],
    candidate: &crate::dp::JoinTree,
    seed: usize,
    cost: usize,
    remaining: usize,
    required: Option<(usize, usize)>,
) -> bool {
    use crate::dp::JoinTree::{Join, Leaf};
    let driver = &prepared[seed];
    let key = driver.pos_vars.iter().flatten().next().unwrap();
    let mut pair = candidate;
    // Peel off the probe leaves from the root down to the initial pair.
    for step in 0..prepared.len() - 2 {
        let Join(l, r) = pair else { return false };
        let (i, child) = match (l.as_ref(), r.as_ref()) {
            (Leaf(i), child) | (child, Leaf(i)) => (*i, child),
            _ => return false,
        };
        let p = &prepared[i];
        if !p.prefer_bind_at_cost(driver.est, cost) || (step != 0 && !unique_on(graph, p, key)) {
            return false;
        }
        pair = child;
    }
    let Join(l, r) = pair else { return false };
    let (Leaf(i), Leaf(j)) = (l.as_ref(), r.as_ref()) else {
        return false;
    };
    // A retained merge was checked before repricing and costs the same
    // in both plans. A new pair must pay for both inputs from the savings.
    if let Some(required) = required {
        return (*i, *j) == required;
    }
    let Some(other) = unique_star_partner(graph, prepared, seed, (*i, *j)) else {
        return false;
    };
    let merged = projected_scan_pair(graph, &prepared[*i], &prepared[*j]).is_some();
    if !merged && !other.prefer_bind_at_cost(driver.est, cost) {
        return false;
    }
    let rhs = if merged {
        other.est
    } else {
        driver.est.saturating_mul(cost)
    };
    driver.est.saturating_add(rhs) < remaining
}

/// A standalone scan reads its full range. Preserve ordered intersections
/// involving a key filter. An independent payload merge can skip whole
/// clusters even when the key ranges overlap, so count no savings for it.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn star_scan_rows(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    required: &mut Option<(usize, usize)>,
) -> Option<usize> {
    use crate::dp::JoinTree::{Join, Leaf};
    match tree {
        Leaf(i) => Some(prepared[*i].est),
        Join(l, r) => {
            if let (Leaf(i), Leaf(j)) = (l.as_ref(), r.as_ref()) {
                let (a, b) = (&prepared[*i], &prepared[*j]);
                if projected_scan_pair(graph, a, b).is_some() {
                    if (a.key_only() || b.key_only()) && required.replace((*i, *j)).is_some() {
                        // A single probe chain cannot retain two key intersections.
                        return None;
                    }
                    return Some(0);
                }
            }
            let mut rows = |child| star_scan_rows(graph, prepared, child, required);
            Some(rows(l)?.saturating_add(rows(r)?))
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

/// Keep the selected splits. If the final leaf is the largest range and
/// the other leaves are small, the actual sibling may rule it out or
/// justify a few bound probes. Otherwise keep the original input layout.
#[cfg(all(feature = "dp-planner", feature = "parallel"))]
fn try_root_leaf(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    projection: Option<&[Variable]>,
) -> Result<Option<Bindings>, String> {
    use crate::dp::JoinTree::{Join, Leaf};
    let (Join(l, r), Some(vars)) = (tree, projection) else {
        return Ok(None);
    };
    let (i, child, leaf) = match (l.as_ref(), r.as_ref()) {
        (Leaf(i), child) => (*i, child, l),
        (child, Leaf(i)) => (*i, child, r),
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
    let driver = eval_join_tree(graph, prepared, child, &[], None);
    budget::check(0)?;
    let n = driver.rows.len();
    if n == 0 {
        return Ok(Some(driver));
    }
    // Reconsider the leaf's access only when the actual intersection
    // is more selective than any input the planner could start from.
    if n < prepared[goo_seed(prepared)].est && p.saves_parallel_scan(n, bind_probe_cost(graph)) {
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
        join_projected(other, driver, vars)
    } else {
        join_projected(driver, other, vars)
    };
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
    let driver_limit = |p: &Prepared| (p.est.max(PAR_THRESHOLD) - 1) / bind_probe_cost(graph);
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
    if p.est < PAR_THRESHOLD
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
    if p.key_only() {
        return true;
    }
    let Some(stats) = p.id_pat[1].and_then(|id| graph.store().pred_stat(id)) else {
        return false;
    };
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
) -> Result<Bindings, String> {
    use crate::dp::JoinTree::{Join, Leaf};
    let Join(l, r) = tree else {
        unreachable!("leaf scans are handled at their parent")
    };
    #[cfg(test)]
    bind_join_run_grouping::observe_dp_join(true);
    budget::check(0)?;
    let eval = |child| {
        let rows = eval_plain_tree(graph, prepared, child, probe_cost)?;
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
            if budget::active()
                && (!rhs.prefer_bind_at_cost(p.est, probe_cost) || !graph.store().is_compressed())
            {
                if let Some(out) = try_project_scans(graph, prepared, tree, &[]) {
                    return Ok(out);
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
        (left, right) => return join_dp_inputs(eval(left)?, eval(right)?),
    };
    // A scan or a completed subtree can outlive the deadline.
    budget::check(driver.rows.len())?;
    let (col, pos) = p.driver_key(&driver);
    if p.prefer_bind_at_cost(driver.rows.len(), probe_cost) {
        return bind_join(graph, driver, &p.id_pat, &p.pos_vars, col, pos, None);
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
    join_dp_inputs(driver, other)
}

#[cfg(feature = "dp-planner")]
fn join_dp_inputs(driver: Bindings, other: Bindings) -> Result<Bindings, String> {
    budget::check(0)?;
    // Compact indexes can decline a requested scan order.
    Ok(match driver.sorted_by.as_ref() {
        Some(key) if other.sorted_by.as_ref() == Some(key) => merge_join_ref(&driver, &other, key),
        _ => hash_join_with_parallelism(&driver, &other, !budget::active()),
    })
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
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(out) = try_project_tree(graph, prepared, tree, pat_filters, projection) {
        #[cfg(test)]
        if matches!(tree, crate::dp::JoinTree::Join(..)) {
            bind_join_run_grouping::observe_dp_join(false);
            bind_join_run_grouping::observe_dp_work(out.rows.len());
        }
        return out;
    }
    match tree {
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
            let right = eval_join_tree(graph, prepared, r, pat_filters, None);
            let result = match projection {
                Some(vars) => join_projected(left, right, vars),
                None => join_bindings(left, right),
            };
            #[cfg(test)]
            bind_join_run_grouping::observe_dp_work(result.rows.len());
            result
        }
    }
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
