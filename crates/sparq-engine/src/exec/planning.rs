use super::*;
#[cfg(feature = "dp-planner")]
use super::join_samples::Sampler;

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

/// The cost of an index lookup, counted in rows of a scan.
pub(crate) const BIND_PROBE_COST: usize = 8;

/// A lookup in a compressed store also decodes blocks. In others the sorted keys share a walk.
#[cfg(feature = "dp-planner")]
pub(super) fn bind_probe_cost(graph: &Graph) -> usize {
    if graph.store().is_compressed() {
        sparq_core::compress::BLOCK / 4
    } else {
        BIND_PROBE_COST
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
    sink: Option<&mut JoinSink>,
) -> Option<Bindings> {
    let projection = match output {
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
                    return Some(Bindings::unsorted(Vec::new(), Vec::new()));
                }
            }
            (vars.len() <= Row::new().inline_size()).then_some(vars)
        }
        BgpOutput::General(vars) => vars,
    };
    let tree = plan_bgp_dp(graph, prepared, cfg)?;
    // A declined enumeration leaves both forms of SELECT on the greedy plan.
    if !matches!(output, BgpOutput::General(None)) && budget::keep_ordinary_plan() {
        return None;
    }
    let result = eval_subtree(graph, prepared, &tree, pat_filters, projection, sink);
    #[cfg(test)]
    {
        bind_join_run_grouping::DP_PLAN.set(Some(tree));
        bind_join_run_grouping::DP_SPILLS.set(result.rows.iter().filter(|r| r.spilled()).count());
    }
    Some(result)
}

#[cfg(feature = "dp-planner")]
pub(super) fn plan_bgp_dp(
    graph: &Graph,
    prepared: &[Prepared],
    cfg: crate::dp::DpConfig,
) -> Option<crate::dp::JoinTree> {
    let n = prepared.len();
    if !(2..=crate::dp::MAX_PATTERNS).contains(&n) {
        return None;
    }
    let (mut qg, vars) = query_graph(graph, prepared);
    let tree = crate::dp::plan(&qg, cfg.max_subgraphs)?;
    let distinct = |p: &Prepared| distinct_pattern_vars(&p.pos_vars);
    if n < 3 || !prepared.iter().all(|p| p.est > 0 && distinct(p)) {
        return Some(tree);
    }
    Some(Sampler::new(graph, prepared, &vars).refine(&mut qg, tree, cfg))
}

/// The statistics for the planner, and the index of the variable at each position of each
/// pattern.
#[cfg(feature = "dp-planner")]
pub(super) fn query_graph(
    graph: &Graph,
    prepared: &[Prepared],
) -> (crate::dp::QueryGraph, Vec<[Option<usize>; 3]>) {
    // Dense-index every variable; record its pattern bitmask and per-pattern
    // distinct-value estimate (the join-selectivity input the greedy planner uses).
    let mut var_idx: FxHashMap<Variable, usize> = FxHashMap::default();
    let mut var_pats: Vec<u64> = Vec::new();
    let mut var_ndv: Vec<Vec<(usize, f64)>> = Vec::new();
    let mut pos_vars = vec![[None; 3]; prepared.len()];
    for (p, prep) in prepared.iter().enumerate() {
        for (pos, ov) in prep.pos_vars.iter().enumerate() {
            if let Some(v) = ov {
                let ndv = pattern_var_ndv(graph, &prep.id_pat, pos, prep.est);
                let k = *var_idx.entry(v.clone()).or_insert_with(|| {
                    var_pats.push(0);
                    var_ndv.push(Vec::new());
                    var_pats.len() - 1
                });
                pos_vars[p][pos] = Some(k);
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
    let est: Vec<f64> = prepared.iter().map(|p| p.est as f64).collect();
    let mut qg = crate::dp::QueryGraph::build(est, var_pats, var_ndv);
    qg.probe = bind_probe_cost(graph) as f64;
    #[cfg(not(target_arch = "wasm32"))]
    let qg = qg.prefer_pairs(|i, j| ordered_scan_pair(graph, &prepared[i], &prepared[j]));
    (qg, pos_vars)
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

/// Evaluates the chosen join tree. A join merges two ordered ranges, looks the keys of a
/// small input up in the range of a leaf, or joins two materialized inputs.
#[cfg(feature = "dp-planner")]
pub(super) fn eval_join_tree(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    pat_filters: &[Option<(usize, ScanCmp)>],
    projection: Option<&[Variable]>,
) -> Bindings {
    eval_subtree(graph, prepared, tree, pat_filters, projection, None)
}

#[cfg(feature = "dp-planner")]
fn eval_subtree(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    pat_filters: &[Option<(usize, ScanCmp)>],
    projection: Option<&[Variable]>,
    #[allow(unused_mut)] mut sink: Option<&mut JoinSink>,
) -> Bindings {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(out) = (!decodes_for_few(graph, prepared, tree))
        .then(|| try_project_scans(graph, prepared, tree, pat_filters))
        .flatten()
    {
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
            // Start with the smallest range, so that its keys can be looked up in the other side.
            let right_first = matches!(l.as_ref(), crate::dp::JoinTree::Leaf(i)
                if smallest_range(prepared, r) < prepared[*i].est);
            let (first, second) = if right_first { (r, l) } else { (l, r) };
            let keep = |side, other| wide_columns(prepared, side, other, projection?);
            let driver = keep(first, second);
            let driver = eval_join_tree(graph, prepared, first, pat_filters, driver.as_deref());
            let probed = match second.as_ref() {
                crate::dp::JoinTree::Leaf(i) => {
                    let filter = pat_filters.get(*i).copied().flatten();
                    probe_range(graph, &prepared[*i], driver, filter, projection, &mut sink)
                }
                _ if driver.rows.is_empty() => {
                    let vars = tree_vars(prepared, tree).into_iter().cloned().collect();
                    Ok(Bindings::unsorted(vars, Vec::new()))
                }
                _ => Err(driver),
            };
            probed.unwrap_or_else(|driver| {
                let other = keep(second, first);
                let other = eval_join_tree(graph, prepared, second, pat_filters, other.as_deref());
                let (left, right) = if right_first {
                    (other, driver)
                } else {
                    (driver, other)
                };
                let (left, right) = match projection {
                    Some(vars) => narrow_inputs(left, right, vars),
                    None => (left, right),
                };
                join_inputs(left, right, sink)
            })
        }
    };
    budget::charge_intermediate(out.rows.len(), out.vars.len());
    out
}

/// Joins two inputs. A limit counts the rows at their final width, also while they are built.
#[cfg(feature = "dp-planner")]
fn join_inputs(left: Bindings, right: Bindings, sink: Option<&mut JoinSink>) -> Bindings {
    if !budget::replanned() {
        return join_bindings_to(left, right, sink);
    }
    let added = right.vars.iter().filter(|v| left.col(v).is_none()).count();
    let _width = budget::row_width(left.vars.len() + added);
    match &left.sorted_by {
        // A merge checks the limit after each key, a hash join after each row.
        Some(key)
            if right.sorted_by.as_ref() == Some(key) && large_shared_run(&left, &right, key) =>
        {
            let sink = sink.filter(|s| s.admits(left.rows.len(), right.rows.len()));
            hash_join_to(&left, &right, false, sink)
        }
        _ => join_bindings_to(left, right, sink),
    }
}

/// Whether two inputs sorted by `key` share a value with more than 65,536 pairs of rows.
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

/// Merging decodes the whole range of a compressed store, or copies it to add pending updates.
/// A few keys rather look it up.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn decodes_for_few(graph: &Graph, prepared: &[Prepared], tree: &crate::dp::JoinTree) -> bool {
    use crate::dp::JoinTree::{Join, Leaf};
    let Join(l, r) = tree else { return false };
    let (Leaf(i), Leaf(j)) = (l.as_ref(), r.as_ref()) else {
        return false;
    };
    let (a, b) = (&prepared[*i], &prepared[*j]);
    let (few, many) = if a.est < b.est { (a, b) } else { (b, a) };
    let owned = graph.store().is_compressed() || graph.store().has_pending(&many.id_pat);
    owned && many.prefer_bind_at_cost(few.est, bind_probe_cost(graph))
}

/// The columns of `side` that the join with `other` or `projection` needs, if its rows would
/// not fit inline with all of them.
#[cfg(feature = "dp-planner")]
fn wide_columns(
    prepared: &[Prepared],
    side: &crate::dp::JoinTree,
    other: &crate::dp::JoinTree,
    projection: &[Variable],
) -> Option<Vec<Variable>> {
    let columns = tree_vars(prepared, side);
    (columns.len() > Row::new().inline_size()).then(|| {
        let join = tree_vars(prepared, other);
        let needed = |v: &&Variable| projection.contains(v) || join.contains(v);
        columns.into_iter().filter(needed).cloned().collect()
    })
}

#[cfg(feature = "dp-planner")]
fn tree_vars<'a>(prepared: &'a [Prepared], tree: &crate::dp::JoinTree) -> Vec<&'a Variable> {
    let mut vars = Vec::new();
    for_each_leaf(tree, &mut |i| {
        for v in prepared[i].pos_vars.iter().flatten() {
            if !vars.contains(&v) {
                vars.push(v);
            }
        }
    });
    vars
}

#[cfg(feature = "dp-planner")]
fn for_each_leaf(tree: &crate::dp::JoinTree, f: &mut impl FnMut(usize)) {
    match tree {
        crate::dp::JoinTree::Leaf(i) => f(*i),
        crate::dp::JoinTree::Join(l, r) => {
            for_each_leaf(l, f);
            for_each_leaf(r, f);
        }
    }
}

#[cfg(feature = "dp-planner")]
fn smallest_range(prepared: &[Prepared], tree: &crate::dp::JoinTree) -> usize {
    let mut est = usize::MAX;
    for_each_leaf(tree, &mut |i| est = est.min(prepared[i].est));
    est
}

/// Joins `driver` with the range of `p` by looking up its keys, or returns it unchanged if
/// reading the whole range costs less.
#[cfg(feature = "dp-planner")]
pub(super) fn probe_range(
    graph: &Graph,
    p: &Prepared,
    driver: Bindings,
    filter: Option<(usize, ScanCmp)>,
    projection: Option<&[Variable]>,
    sink: &mut Option<&mut JoinSink>,
) -> Result<Bindings, Bindings> {
    let mut keys = driver
        .vars
        .iter()
        .enumerate()
        .filter_map(|(col, v)| Some((col, p.var_pos(v)?)));
    let (Some(key), None) = (keys.next(), keys.next()) else {
        return Err(driver);
    };
    let few = |keys| p.prefer_bind_at_cost(keys, bind_probe_cost(graph));
    // Sorted rows show how many different keys there are to look up.
    let repeats = || {
        let same = |rows: &[Row]| rows[0][key.0] == rows[1][key.0];
        driver.sorted_by.as_ref() == Some(&driver.vars[key.0])
            && few(driver.rows.windows(2).filter(|w| !same(w)).count() + 1)
    };
    if !distinct_pattern_vars(&p.pos_vars)
        || !(few(driver.rows.len()) || repeats())
        || budget::keep_ordinary_plan()
    {
        return Err(driver);
    }
    let vars = driver.vars.iter().chain(
        p.pos_vars
            .iter()
            .flatten()
            .filter(|v| driver.col(v).is_none()),
    );
    let vars: Vec<_> = vars.cloned().collect();
    let sorted_by = driver.vars[key.0].clone();
    let sink = sink.take().filter(|s| s.admits(driver.rows.len(), p.est));
    let limit = budget::admitted_rows(vars.len());
    let out = bind_join_inner::<true>(
        (graph, graph.store()),
        driver,
        &p.id_pat,
        &p.pos_vars,
        key,
        filter,
        (&mut { limit }, |v| {
            projection.is_none_or(|vars| vars.contains(v))
        }),
        sink,
    );
    // A limit that stops the lookups stays exceeded, and the caller checks it.
    if matches!(out, Ok(None)) {
        budget::charge_intermediate(limit.saturating_add(1), vars.len());
    }
    let mut out = out
        .ok()
        .flatten()
        .unwrap_or_else(|| Bindings::unsorted(vars, Vec::new()));
    out.sorted_by = (out.vars[key.0] == sorted_by).then_some(sorted_by);
    Ok(out)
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
#[cfg(any(feature = "value-join", feature = "spatial-join"))]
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

#[cfg(all(test, feature = "dp-planner", not(target_arch = "wasm32")))]
#[path = "planning_tests.rs"]
mod tree_tests;
