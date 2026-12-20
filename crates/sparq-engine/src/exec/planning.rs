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
    let (tree, single_key, probe_cost) = plan_bgp_dp(graph, prepared, cfg, plain_select)?;
    let result = if let Some(cost) = probe_cost {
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
        Ok(eval_join_tree(
            graph,
            prepared,
            &tree,
            pat_filters,
            projection,
            plain_select.is_some(),
        ))
    };
    #[cfg(test)]
    {
        bind_join_run_grouping::DP_PLAN.set(Some(tree));
        if let Ok(b) = &result {
            bind_join_run_grouping::DP_SPILLS.set(b.rows.iter().filter(|r| r.spilled()).count());
        }
    }
    Some(result)
}

/// Filtered UNION arms pass no plain projection and retain the ordinary DP tree.
/// A single-key plan can still decline probes to preserve projection pruning.
#[cfg(feature = "dp-planner")]
pub(super) fn plan_bgp_dp(
    graph: &Graph,
    prepared: &[Prepared],
    cfg: crate::dp::DpConfig,
    plain_select: Option<&[Variable]>,
) -> Option<(crate::dp::JoinTree, bool, Option<usize>)> {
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
    let probe_cost = single_key.then(|| bind_probe_cost(graph));
    let star = var_pats.iter().any(|m| m.count_ones() as usize == n);
    let interruptible = single_key && budget::active();
    #[cfg(feature = "parallel")]
    let parallel_scan = interruptible && prepared.iter().any(|p| p.est >= PAR_THRESHOLD);
    #[cfg(not(feature = "parallel"))]
    let parallel_scan = false;
    // With at most one non-unique leaf each split has a functional side,
    // even when successive joins use different keys.
    let mut non_unique = prepared.iter().filter(|p| {
        p.pos_vars
            .iter()
            .flatten()
            .any(|v| var_pats[var_idx[v]].count_ones() > 1 && !unique_on(graph, p, v))
    });
    let first_non_unique = if interruptible {
        non_unique.next()
    } else {
        None
    };
    let may_multiply = first_non_unique.is_some() && non_unique.next().is_some();
    let mut qg = crate::dp::QueryGraph::build(est, var_pats, var_ndv);
    let tree = crate::dp::plan(&qg, cfg.max_subgraphs)?;
    let (true, Some(vars), Some(cost)) = (interruptible, plain_select, probe_cost) else {
        return Some((tree, single_key, probe_cost));
    };
    if may_multiply && var_idx.keys().any(|v| !vars.contains(v)) {
        // Keep the generic planner's projection before a product.
        return Some((tree, single_key, None));
    }
    if !star {
        // Chains keep the Cout splits, but indexed scans run on the caller.
        let keep = parallel_scan && preserve_cout(graph, prepared, &tree, true, cost);
        return Some((tree, single_key, (!keep).then_some(cost)));
    }

    let seed = prepared
        .iter()
        .enumerate()
        .filter(|(_, p)| p.key_only())
        .min_by_key(|(_, p)| p.est);
    let Some((_seed, _driver)) = seed else {
        return Some((tree, single_key, (!parallel_scan).then_some(cost)));
    };
    let raw_star = || {
        !graph.store().is_compressed()
            && !graph.store().has_overlay()
            && prepared.iter().all(|p| p.id_pat[1].is_some())
    };
    // Repricing must pay for every other large leaf. The cheapest
    // scan decides, and a lone large seed has no other scan to save.
    #[cfg(feature = "parallel")]
    if parallel_scan {
        let cheapest = prepared
            .iter()
            .enumerate()
            .filter(|(j, p)| *j != _seed && p.est >= PAR_THRESHOLD)
            .map(|(_, p)| p)
            .min_by_key(|p| p.est);
        if !cheapest.is_some_and(|p| p.prefer_bind_at_cost(_driver.est, cost)) {
            // A smaller payload can bound a standalone final probe
            // without changing any of the Cout splits.
            let probe = !may_multiply
                && raw_star()
                && can_probe_star_root(prepared, &tree, first_non_unique, cost);
            return Some((tree, single_key, probe.then_some(cost)));
        }
    }
    if may_multiply {
        return Some((tree, single_key, probe_cost));
    }
    // Inspect Cout before repricing can discard independent intersections.
    let ordered = preserve_cout(graph, prepared, &tree, false, cost);
    if ordered && (!parallel_scan || !raw_star()) {
        return Some((tree, single_key, None));
    }
    qg.price_probes(cost);
    let candidate = crate::dp::plan(&qg, cfg.max_subgraphs)?;
    #[cfg(not(target_arch = "wasm32"))]
    if ordered && !cheaper_ordered_star(graph, prepared, &tree, &candidate, _seed, cost) {
        return Some((tree, single_key, None));
    }
    Some((candidate, single_key, probe_cost))
}

/// Each row of the one non-unique arm can match at most one row in
/// every other arm. If all arms are functional, the smallest range
/// bounds the driver. Require the only parallel scan to be a standalone
/// leaf at the root so the driver includes every range used in the bound.
#[cfg(all(feature = "dp-planner", feature = "parallel"))]
fn can_probe_star_root(
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    non_unique: Option<&Prepared>,
    cost: usize,
) -> bool {
    use crate::dp::JoinTree::{Join, Leaf};
    let Join(l, r) = tree else { return false };
    let i = match (l.as_ref(), r.as_ref()) {
        (Leaf(i), Join(..)) | (Join(..), Leaf(i)) => *i,
        _ => return false,
    };
    if prepared
        .iter()
        .enumerate()
        .any(|(j, p)| j != i && p.est >= PAR_THRESHOLD)
    {
        return false;
    }
    let rows = match non_unique {
        Some(p) => p.est,
        None => prepared.iter().map(|p| p.est).min().unwrap(),
    };
    prepared[i].prefer_bind_at_cost(rows, cost)
}

/// Bound the work of replacing ordered scans with a single probe chain.
/// Keep the seed's ordered intersection, if any. Until the final arm, every
/// join must be functional so actual driver rows cannot exceed the bound.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn cheaper_ordered_star(
    graph: &Graph,
    prepared: &[Prepared],
    cout: &crate::dp::JoinTree,
    candidate: &crate::dp::JoinTree,
    seed: usize,
    cost: usize,
) -> bool {
    use crate::dp::JoinTree::{Join, Leaf};
    let driver = &prepared[seed];
    let key = driver.pos_vars.iter().flatten().next().unwrap();
    let mut pair = candidate;
    let mut cheapest = usize::MAX;
    // Peel off the probe leaves from the root down to the initial pair.
    for step in 0..prepared.len() - 2 {
        let Join(l, r) = pair else { return false };
        let (i, child) = match (l.as_ref(), r.as_ref()) {
            (Leaf(i), child) | (child, Leaf(i)) => (*i, child),
            _ => return false,
        };
        let p = &prepared[i];
        cheapest = cheapest.min(p.est);
        if step != 0 && !unique_on(graph, p, key) {
            return false;
        }
        pair = child;
    }
    let Join(l, r) = pair else { return false };
    let (Leaf(i), Leaf(j)) = (l.as_ref(), r.as_ref()) else {
        return false;
    };
    if *i != seed && *j != seed {
        return false;
    }
    let other = &prepared[if *i == seed { *j } else { *i }];
    let merged = ordered_scan_pair(graph, &prepared[*i], &prepared[*j]);
    if !unique_on(graph, other, key) || (!merged && !other.prefer_bind_at_cost(driver.est, cost)) {
        return false;
    }

    // Overlapping ID ranges can still describe unrelated populations.
    // Credit an independent merge only for keys the two constants can
    // exclude from their predicates' domains, at most their combined loss.
    let excluded = |p: &Prepared| {
        predicate_keys(graph, p, key).map_or(0, |(keys, _)| keys.saturating_sub(p.est))
    };
    let (left, right) = if merged && other.key_only() {
        (excluded(driver), excluded(other))
    } else {
        (0, 0)
    };
    let Some(rows) = star_scan_rows(graph, prepared, cout, pair, left.saturating_add(right)) else {
        return false;
    };
    // Charge both ranges for the initial merge on both sides of the
    // comparison. If it is new, the candidate must pay for it in full.
    let initial = driver.est.saturating_add(if merged {
        other.est
    } else {
        driver.est.saturating_mul(cost)
    });
    let fits = |keys: usize, planning: usize| {
        let probes = keys.saturating_mul(cost);
        probes < cheapest
            && probes.saturating_mul(prepared.len() - 2)
                < rows.saturating_sub(initial).saturating_sub(planning)
    };
    if fits(driver.est, 0) {
        return true;
    }

    // Only refine a pair of restrictive key filters. Charge the extra
    // galloping seeks at twice the search depth of the mean gap.
    if left == 0 || right == 0 || driver.est == 0 {
        return false;
    }
    let gap = other.est / driver.est;
    let depth = (usize::BITS - gap.leading_zeros()) as usize;
    let planning = driver.est.saturating_mul(2 * depth);
    if !fits(0, planning) {
        return false;
    }
    filter_overlap_fits(graph, driver, other, |keys| fits(keys, planning))
}

/// Two fixed terms put the sole variable last in each borrowed range.
/// Bound their intersection without assuming independent filters or
/// producing bindings. Stop once either bound decides the plan.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn filter_overlap_fits(
    graph: &Graph,
    driver: &Prepared,
    other: &Prepared,
    fits: impl Fn(usize) -> bool,
) -> bool {
    let a = graph.store().scan(&driver.id_pat);
    let b = graph.store().scan(&other.id_pat);
    let mut rest = &b.rows[..];
    let mut matches = 0;
    for (i, row) in a.rows.iter().enumerate() {
        if i.is_multiple_of(INTERSECTION_POLL_INTERVAL) && budget::exhausted(0) {
            return false;
        }
        rest = &rest[bind_seek(rest, 2, row[2])..];
        let Some(next) = rest.first() else {
            return true;
        };
        if next[2] == row[2] {
            matches += 1;
            if !fits(matches) {
                return false;
            }
        } else if fits(matches + (a.rows.len() - i - 1)) {
            return true;
        }
    }
    true
}

#[cfg(all(test, feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn ordered_intersection_bounds_planning_work_between_polls() {
    use std::cell::Cell;
    let ttl = (0..513)
        .map(|i| format!("<urn:s{i}> <urn:p> true .\n"))
        .collect::<String>();
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let patterns = wcoj_tests::bgp("SELECT * WHERE { ?s <urn:p> true }");
    let p = &prepare_bgp(&graph, &patterns).unwrap()[0];
    for (skip, expected) in [(0, 0), (1, 256), (2, 512)] {
        let visited = Cell::new(0);
        bind_join_run_grouping::cancel_at(0..1, skip, |limits| {
            budget::with_budget(limits, || {
                assert!(!filter_overlap_fits(&graph, p, p, |keys| {
                    visited.set(keys);
                    true
                }));
            });
        });
        assert_eq!(visited.get(), expected);
    }
}

/// A standalone scan reads its full range. Preserve ordered intersections
/// involving a key filter. Independent payload merges can skip large gaps,
/// so give them no credit unless two filters intersect first. In that case
/// cap the savings at the smaller overlapping range.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn star_scan_rows(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    pair: &crate::dp::JoinTree,
    savings: usize,
) -> Option<usize> {
    use crate::dp::JoinTree::{Join, Leaf};
    match tree {
        Leaf(i) => Some(prepared[*i].est),
        Join(l, r) => {
            if let (Leaf(i), Leaf(j)) = (l.as_ref(), r.as_ref()) {
                let (a, b) = (&prepared[*i], &prepared[*j]);
                if ordered_scan_pair(graph, a, b) {
                    if a.key_only() || b.key_only() {
                        return (tree == pair).then(|| a.est.saturating_add(b.est));
                    }
                    if savings == 0 {
                        return Some(0);
                    }
                    return Some(savings.min(payload_overlap(graph, a, b)?));
                }
            }
            let rows = |child| star_scan_rows(graph, prepared, child, pair, savings);
            Some(rows(l)?.saturating_add(rows(r)?))
        }
    }
}

/// Ordered payloads with fixed predicates share their subject column.
/// On raw indexes without overlays both PSO ranges are borrowed. Count
/// rows inside the common key bounds by binary search, without joining
/// or materializing either input. A single shared outlier can otherwise
/// make an almost disjoint merge look as expensive as a full scan.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn payload_overlap(graph: &Graph, a: &Prepared, b: &Prepared) -> Option<usize> {
    use sparq_core::store::Perm;
    let a = graph.store().scan_perm(&a.id_pat, Perm::Pso)?.rows;
    let b = graph.store().scan_perm(&b.id_pat, Perm::Pso)?.rows;
    let lo = a.first()?[1].max(b.first()?[1]);
    let hi = a.last()?[1].min(b.last()?[1]);
    let count = |rows: &[[Id; 3]]| {
        rows.partition_point(|r| r[1] <= hi)
            .saturating_sub(rows.partition_point(|r| r[1] < lo))
    };
    Some(count(&a).min(count(&b)))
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

/// A key-only pattern is unique by triple identity.
#[cfg(feature = "dp-planner")]
fn unique_on(graph: &Graph, p: &Prepared, key: &Variable) -> bool {
    p.key_only() || predicate_keys(graph, p, key).is_some_and(|(keys, rows)| keys == rows)
}

/// Distinct keys and total rows for the predicate before applying the
/// other constant. Use statistics only when the index counts that column.
#[cfg(feature = "dp-planner")]
fn predicate_keys(graph: &Graph, p: &Prepared, key: &Variable) -> Option<(usize, usize)> {
    use sparq_core::store::Perm;
    let stats = graph.store().pred_stat(p.id_pat[1]?)?;
    let keys = match p.var_pos(key) {
        Some(0) if graph.store().has_perm(Perm::Pso) => stats.ndv_subj,
        Some(2) => stats.ndv_obj,
        _ => return None,
    };
    Some((keys, stats.count))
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

/// Merge an ordered plain-tree input with a borrowed POS range. After the
/// fixed prefix the key is either the object followed by a new subject,
/// or the subject alone. The planner has ruled out further shared columns.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn merge_pos_leaf(
    graph: &Graph,
    driver: &Bindings,
    p: &Prepared,
    col: usize,
    pos: usize,
) -> Option<Bindings> {
    let key = match (p.id_pat, pos) {
        ([None, Some(_), None], 2) => 1,
        ([None, Some(_), Some(_)], 0) => 2,
        _ => return None,
    };
    let store = graph.store();
    if store.is_compressed() || store.has_overlay() {
        return None;
    }
    let scan = store.scan_perm(&p.id_pat, sparq_core::store::Perm::Pos)?;
    #[cfg(test)]
    {
        wcoj_tests::observe_scan(p.id_pat);
        POS_MERGES.set(POS_MERGES.get() + 1);
    }
    let mut vars = driver.vars.clone();
    if key == 1 {
        vars.push(p.pos_vars[0].clone()?);
    }
    let mut rows = Vec::new();
    let mut rest = scan.rows.as_ref();
    'driver: for (i, row) in driver.rows.iter().enumerate() {
        if i.is_multiple_of(INTERSECTION_POLL_INTERVAL) && budget::exhausted(rows.len()) {
            break;
        }
        let id = row[col];
        rest = &rest[bind_seek(rest, key, id)..];
        if rest.is_empty() {
            break;
        }
        // Keep the cursor on the first hit for repeated driver keys.
        for (j, hit) in rest.iter().take_while(|r| r[key] == id).enumerate() {
            if key == 1
                && j.is_multiple_of(INTERSECTION_POLL_INTERVAL)
                && budget::exhausted(rows.len())
            {
                break 'driver;
            }
            let mut out = row.clone();
            out.extend_from_slice(&hit[key + 1..]);
            rows.push(out);
        }
    }
    Some(Bindings::new(vars, rows, driver.sorted_by.clone()))
}

#[cfg(all(test, feature = "dp-planner", not(target_arch = "wasm32")))]
thread_local! {
    static POS_MERGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(all(test, feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn ordered_pos_merges_match_materialized_leaves() {
    use crate::dp::JoinTree::{Join, Leaf};

    let raw = Graph::load_str(
        "@prefix : <urn:> .
         :a :edge :x, :y . :b :edge :x . :c :edge :z .
         :x :wide true ; :few true . :y :wide true .
         :i :wide true ; :few true ; :none true . :j :wide true ; :none true .
         :k :wide true . :p :other :x, :y . :q :other :x, :z .",
        "turtle",
    )
    .unwrap();
    let mut updated = raw.fork();
    updated
        .apply_delta_nquads("<urn:d> <urn:edge> <urn:x> .", "")
        .unwrap();
    let interruptible = crate::QueryBudget::cancelled_by(Default::default());
    for (graph, borrowed) in [
        (raw.fork(), true),
        (raw.into_compressed(), false),
        (updated, false),
    ] {
        for (arm, merges) in [
            // Change which side drives and which column holds the key.
            ("?s :wide true", 1),
            ("?s :few true", 1),
            ("?s :none true", 1),
            ("?v :other ?s", 1),
            ("?s :edge ?v", 0),
            // A subtree can drive another merge only on its sorted column.
            ("?s :wide true . ?v :other ?s", 2),
            ("?s :wide true . ?a :few true", 1),
        ] {
            let patterns = wcoj_tests::bgp(&format!(
                "PREFIX : <urn:> SELECT * WHERE {{ ?a :edge ?s . {arm} }}"
            ));
            let prepared = prepare_bgp(&graph, &patterns).unwrap();
            let tree = (1..prepared.len())
                .fold(Leaf(0), |left, i| Join(Box::new(left), Box::new(Leaf(i))));
            let run = || eval_plain_tree(&graph, &prepared, &tree, BIND_PROBE_COST).unwrap();
            POS_MERGES.take();
            let reference = run();
            assert_eq!(POS_MERGES.take(), 0);
            let got = budget::with_budget(&interruptible, run);
            assert_eq!(
                POS_MERGES.take(),
                if borrowed { merges } else { 0 },
                "{arm}"
            );
            assert_eq!(got.vars, reference.vars);
            assert_eq!(got.sorted_by, reference.sorted_by);
            assert_eq!(got.rows, reference.rows, "{arm}");
        }
    }
}

#[cfg(all(test, feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn ordered_pos_merge_polls_inside_a_single_key() {
    use crate::dp::JoinTree::{Join, Leaf};

    let ttl = (0..2048)
        .map(|i| format!("<urn:n{i}> <urn:edge> <urn:key> .\n"))
        .collect::<String>();
    let graph = Graph::load_str(&(ttl + "<urn:key> <urn:flag> true ."), "turtle").unwrap();
    let patterns = wcoj_tests::bgp("SELECT * WHERE { ?s <urn:flag> true . ?a <urn:edge> ?s }");
    let prepared = prepare_bgp(&graph, &patterns).unwrap();
    let tree = Join(Box::new(Leaf(0)), Box::new(Leaf(1)));
    POS_MERGES.take();
    bind_join_run_grouping::cancel_at(2..2048, 0, |limits| {
        // Force a scan even though the driver consists of a single key.
        let result =
            budget::with_budget(limits, || eval_plain_tree(&graph, &prepared, &tree, 2048));
        assert_eq!(POS_MERGES.take(), 1);
        assert!(matches!(result, Err(e) if e.contains("cancel")));
    });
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
                if let Some(out) = try_project_scans(graph, prepared, tree, &[], false) {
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
    let (col, pos) = driver
        .vars
        .iter()
        .enumerate()
        .find_map(|(col, v)| p.var_pos(v).map(|pos| (col, pos)))
        .expect("connected split");
    if p.prefer_bind_at_cost(driver.rows.len(), probe_cost) {
        return bind_join(graph, driver, &p.id_pat, &p.pos_vars, col, pos, None);
    }
    let ordered = driver.sorted_by.as_ref() == Some(&driver.vars[col]);
    #[cfg(not(target_arch = "wasm32"))]
    if ordered && budget::active() {
        if let Some(out) = merge_pos_leaf(graph, &driver, p, col, pos) {
            budget::check(out.rows.len())?;
            return Ok(out);
        }
    }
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

/// Evaluate the chosen join tree. Adjacent scans in merge order can project
/// matches directly. Other inputs use the ordinary materialised natural join.
/// Only a plain SELECT may propagate an empty child with a partial schema.
/// Its caller projects the final columns and checks for cancellation.
#[cfg(feature = "dp-planner")]
pub(super) fn eval_join_tree(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    pat_filters: &[Option<(usize, ScanCmp)>],
    projection: Option<&[Variable]>,
    plain_select: bool,
) -> Bindings {
    use crate::dp::JoinTree::{Join, Leaf};
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(out) = try_project_scans(graph, prepared, tree, pat_filters, plain_select) {
        #[cfg(test)]
        if matches!(tree, Join(..)) {
            bind_join_run_grouping::observe_dp_join(false);
            bind_join_run_grouping::observe_dp_work(out.rows.len());
        }
        return out;
    }
    match tree {
        Leaf(i) => {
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
        Join(l, r) => {
            #[cfg(test)]
            bind_join_run_grouping::observe_dp_join(false);
            // Every ancestor is an inner join. A subtree that finds no
            // matches can save its sibling scan in either orientation.
            // Restore operand order before joining nonempty inputs.
            let defer_left =
                plain_select && matches!((l.as_ref(), r.as_ref()), (Leaf(_), Join(..)));
            let (first, second) = if defer_left { (r, l) } else { (l, r) };
            let eval =
                |child| eval_join_tree(graph, prepared, child, pat_filters, None, plain_select);
            let first = eval(first);
            if plain_select && first.rows.is_empty() {
                return first;
            }
            let second = eval(second);
            if plain_select && second.rows.is_empty() {
                return second;
            }
            let (left, right) = if defer_left {
                (second, first)
            } else {
                (first, second)
            };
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
