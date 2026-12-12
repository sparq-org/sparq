use super::*;
use std::borrow::Cow;

// ---- RDF 1.2 triple-term patterns with variables (F14) ----------------------

/// Prefix for the synthetic variables standing in for a triple-term pattern slot
/// (like [`BNODE_VAR_PREFIX`], `#` cannot appear in a SPARQL VARNAME).
pub(super) const QT_VAR_PREFIX: &str = "#qt#";

/// One BGP slot that held a triple-term pattern CONTAINING VARIABLES, replaced by a
/// synthetic variable. Its relation enumerates every stored triple term and unifies it
/// structurally against the triple-term pattern, binding the inner variables.
pub(super) struct QuotedConstraint {
    pub(super) var: Variable,
    pub(super) pattern: TriplePattern,
}

/// `true` when a triple-term pattern has a variable / blank node anywhere inside
/// (such a pattern cannot resolve to a single dictionary id).
pub(super) fn quoted_has_var(t: &TriplePattern) -> bool {
    fn slot(tp: &TermPattern) -> bool {
        match tp {
            TermPattern::Variable(_) | TermPattern::BlankNode(_) => true,
            TermPattern::Triple(inner) => quoted_has_var(inner),
            _ => false,
        }
    }
    slot(&t.subject) || matches!(t.predicate, NamedNodePattern::Variable(_)) || slot(&t.object)
}

/// Rewrites the BGP: every subject/object slot holding a variable-carrying triple-term
/// pattern becomes a fresh synthetic variable, with the triple-term pattern recorded as a
/// [`QuotedConstraint`]. Ground triple terms are untouched (they resolve to one id).
pub(super) fn extract_quoted_constraints(
    patterns: &[TriplePattern],
) -> (Cow<'_, [TriplePattern]>, Vec<QuotedConstraint>) {
    // Flat groups, including those that decline a literal seed, need no copies.
    if !patterns.iter().any(has_quoted_triple_term) {
        return (Cow::Borrowed(patterns), Vec::new());
    }
    let mut out = Vec::with_capacity(patterns.len());
    let mut constraints: Vec<QuotedConstraint> = Vec::new();
    for tp in patterns {
        let mut tp = tp.clone();
        for s in [&mut tp.subject, &mut tp.object] {
            if let TermPattern::Triple(t) = s {
                if quoted_has_var(t) {
                    let var = Variable::new_unchecked(format!("{QT_VAR_PREFIX}{}", constraints.len()));
                    constraints.push(QuotedConstraint { var: var.clone(), pattern: (**t).clone() });
                    *s = TermPattern::Variable(var);
                }
            }
        }
        out.push(tp);
    }
    (Cow::Owned(out), constraints)
}

/// The variables of a triple-term pattern in first-occurrence order (blank nodes as
/// their synthetic existential variables), appended to `out` without duplicates.
pub(super) fn collect_quoted_vars(t: &TriplePattern, out: &mut Vec<Variable>) {
    fn push(out: &mut Vec<Variable>, v: Variable) {
        if !out.contains(&v) {
            out.push(v);
        }
    }
    fn slot(tp: &TermPattern, out: &mut Vec<Variable>) {
        match tp {
            TermPattern::Variable(v) => push(out, v.clone()),
            TermPattern::BlankNode(b) => push(out, bnode_var(b)),
            TermPattern::Triple(inner) => collect_quoted_vars(inner, out),
            _ => {}
        }
    }
    slot(&t.subject, out);
    if let NamedNodePattern::Variable(v) = &t.predicate {
        push(out, v.clone());
    }
    slot(&t.object, out);
}

/// Builds the constraint's relation: one row per stored triple term that structurally
/// unifies with the quoted pattern — columns are the synthetic slot variable (bound to
/// the triple term's own id) followed by the quoted pattern's inner variables.
///
/// Enumeration scans the dictionary for `TermParts::Triple` records: triple terms are a
/// vanishing fraction of real dictionaries and the scan only runs for queries that quote
/// variables, so no ordinary query pays for it. (A persistent side index of triple-term
/// ids is the obvious upgrade if quoted-pattern workloads ever matter at scale.)
pub(super) fn quoted_relation(graph: &Graph, c: &QuotedConstraint) -> Bindings {
    let mut vars = vec![c.var.clone()];
    collect_quoted_vars(&c.pattern, &mut vars);
    let mut rows: Vec<Row> = Vec::new();
    for id in 1..=graph.dict().len() as Id {
        let dict::TermParts::Triple(comps) = graph.dict().term_parts(id) else {
            continue;
        };
        let mut binds: Row = std::iter::repeat_n(NO_ID, vars.len()).collect();
        binds[0] = id;
        if unify_quoted(graph, &c.pattern, comps, &vars, &mut binds) {
            rows.push(binds);
        }
    }
    Bindings::unsorted(vars, rows)
}

pub(super) fn join_quoted_constraints(
    graph: &Graph,
    mut bindings: Bindings,
    constraints: &[QuotedConstraint],
) -> Result<Bindings, String> {
    for constraint in constraints {
        bindings = join_bindings(bindings, quoted_relation(graph, constraint));
    }
    budget::check_with_width(bindings.rows.len(), bindings.vars.len())?;
    // Each BGP reuses the same synthetic variable names. Drop their columns
    // after unification so separate BGPs share only actual pattern bindings.
    let vars: Vec<_> = bindings
        .vars
        .iter()
        .filter(|v| !v.as_str().starts_with(QT_VAR_PREFIX))
        .cloned()
        .collect();
    Ok(project_bindings(bindings, &vars))
}

/// Binds `v` to `id`, or checks consistency when the variable is already bound
/// (the same variable repeated inside a quoted pattern must match the same id).
pub(super) fn bind_quoted_var(v: &Variable, id: Id, vars: &[Variable], binds: &mut [Id]) -> bool {
    let i = vars.iter().position(|x| x == v).expect("quoted var collected");
    if binds[i] == NO_ID {
        binds[i] = id;
        true
    } else {
        binds[i] == id
    }
}

/// Structurally unifies a triple-term pattern against a stored triple term's
/// component ids, recursing through nested triple-term patterns.
pub(super) fn unify_quoted(graph: &Graph, pat: &TriplePattern, comps: [Id; 3], vars: &[Variable], binds: &mut [Id]) -> bool {
    fn slot(graph: &Graph, tp: &TermPattern, id: Id, vars: &[Variable], binds: &mut [Id]) -> bool {
        match tp {
            TermPattern::Variable(v) => bind_quoted_var(v, id, vars, binds),
            TermPattern::BlankNode(b) => bind_quoted_var(&bnode_var(b), id, vars, binds),
            TermPattern::Triple(inner) => {
                if dict::is_inline(id) {
                    return false;
                }
                match graph.dict().term_parts(id) {
                    dict::TermParts::Triple(c) => unify_quoted(graph, inner, c, vars, binds),
                    _ => false,
                }
            }
            // A ground component: term-identity match (same as ordinary BGP slots).
            other => match term_pattern_to_term(other) {
                Ok(t) => graph.id_of(&t) == Some(id),
                Err(_) => false,
            },
        }
    }
    if !slot(graph, &pat.subject, comps[0], vars, binds) {
        return false;
    }
    match &pat.predicate {
        NamedNodePattern::NamedNode(n) => {
            if graph.id_of(&Term::NamedNode(n.clone())) != Some(comps[1]) {
                return false;
            }
        }
        NamedNodePattern::Variable(v) => {
            if !bind_quoted_var(v, comps[1], vars, binds) {
                return false;
            }
        }
    }
    slot(graph, &pat.object, comps[2], vars, binds)
}

/// Whether this conjunctive BGP would be routed to the worst-case-optimal plan
/// (so the caller knows whether sargable-filter pushdown into the binary scan
/// applies).
pub(crate) fn bgp_uses_binary(patterns: &[TriplePattern]) -> bool {
    !(patterns.len() >= 3 && bgp_is_cyclic(patterns))
}

/// Binary BGP execution shares scan, bind and merge/hash choices between
/// the optional DP planner and its greedy fallback. `pat_filters`
/// holds an optional pushed-down numeric FILTER per pattern (by original index).
pub(super) fn eval_bgp_binary(graph: &Graph, patterns: &[TriplePattern], pat_filters: &[Option<(usize, ScanCmp)>]) -> Result<Bindings, String> {
    eval_bgp_binary_seeded(graph, patterns, pat_filters, &[])
}

/// Seed only flat basic graph patterns. A seed becomes an indexed constant
/// before cardinality estimation and join ordering.
pub(super) fn eval_bgp_binary_seeded(
    graph: &Graph,
    patterns: &[TriplePattern],
    pat_filters: &[Option<(usize, ScanCmp)>],
    seeds: &[(&Variable, Id)],
) -> Result<Bindings, String> {
    if patterns.is_empty() {
        return Ok(Bindings { vars: vec![], rows: vec![Row::new()], sorted_by: None });
    }
    // L1 dataset view: the conjunctive-flattening path calls this directly
    // (bypassing eval_bgp), so the empty-default short-circuit must be here too.
    if view::default_is_empty() {
        return Ok(Bindings::unsorted(collect_vars(patterns), vec![]));
    }
    // Triple-term patterns with variables (F14): the conjunctive-flattening path calls
    // this directly (bypassing eval_bgp), so the decomposition must happen here too.
    // The rewrite preserves pattern count/order, so `pat_filters` indexes stay aligned.
    let (rewritten, constraints) = extract_quoted_constraints(patterns);
    if !constraints.is_empty() {
        #[cfg(feature = "zk")]
        let _zk = crate::zk::op_scope(crate::zk::Op::QuotedTriples);
        let bindings = eval_bgp_binary(graph, &rewritten, pat_filters)?;
        return join_quoted_constraints(graph, bindings, &constraints);
    }
    Ok(eval_flat_binary(graph, patterns, pat_filters, seeds)?
        .unwrap_or_else(|| Bindings::unsorted(collect_vars(patterns), vec![])))
}

/// Evaluate a nonempty flat group in an active graph. `None` means preparation
/// ruled out every match before scanning. A scan with no hits returns `Some`.
pub(super) fn eval_flat_binary(
    graph: &Graph,
    patterns: &[TriplePattern],
    pat_filters: &[Option<(usize, ScanCmp)>],
    seeds: &[(&Variable, Id)],
) -> Result<Option<Bindings>, String> {
    let pfilter = |i: usize| -> Option<(usize, ScanCmp)> { pat_filters.get(i).copied().flatten() };

    let prepared = prepare_bgp_seeded(graph, patterns, seeds)?;
    if prepared.iter().any(|p| p.unsatisfiable) {
        // zk-trace: an unsatisfiable constant (a term absent from the
        // dictionary) is a PROVABLY-EMPTY input set — the per-property proof
        // must witness "no such triple exists". Record ONLY the patterns that
        // are provably empty; a satisfiable SIBLING was never consumed (the
        // join short-circuits), so claiming it empty would over-state the
        // trace.
        #[cfg(feature = "zk")]
        if crate::zk::enabled() {
            for (tp, prep) in patterns.iter().zip(&prepared) {
                if prep.unsatisfiable {
                    crate::zk::record_empty_pattern(crate::zk::key_of_algebra_pattern(tp));
                }
            }
        }
        return Ok(None);
    }

    // Only planning can decline. Execution errors (including budget failures)
    // must propagate without retrying the query in a different order.
    #[cfg(feature = "dp-planner")]
    if let Some(cfg) = crate::dp::active() {
        if let Some((tree, sorts)) = plan_bgp_dp(graph, &prepared, pat_filters, cfg, &[]) {
            let mut result = eval_bgp_dp(graph, &prepared, &tree, &sorts, pat_filters, None)?;
            // An empty branch skips its siblings. Retain all unseeded columns
            // for consumers such as OPTIONAL and UNION.
            if result.rows.is_empty() {
                result = Bindings::unsorted(collect_vars(patterns), vec![]);
                result.vars.retain(|v| !seeds.iter().any(|(s, _)| *s == v));
            }
            return Ok(Some(result));
        }
    }

    // (sq-7d3dj.30.14) Membership-cluster pre-materialisation (opt-in
    // `cluster-materialize`). When the BGP has the SP2Bench-q07 shape — one
    // unbound-predicate container-membership pattern + a small bound-predicate anchor
    // sharing exactly one variable — evaluate that {anchor, membership} pair STANDALONE
    // (bounding the shared variable from the small anchor) and natural-join it to the
    // rest, instead of letting greedy GOO bind-join the wide membership relation per
    // driver binding. A BGP is a commutative/associative natural join, so partitioning
    // into two connected sub-BGPs and joining yields the SAME rows as any greedy order
    // (differentially tested, tests/cluster_materialize_differential.rs). `detect`
    // DECLINES (returns None → unchanged greedy plan) on any non-matching shape. The
    // whole block compiles away when the feature is off (default + wasm byte-identical).
    #[cfg(feature = "cluster-materialize")]
    if seeds.is_empty() {
        // Cluster materialisation re-plans the original, unseeded patterns.
        if let Some(plan) = crate::cluster::detect(&prepared, crate::cluster::active_thresholds(), |i| {
            pfilter(i).is_some()
        }) {
            return eval_bgp_cluster(graph, patterns, pat_filters, &plan).map(Some);
        }
    }

    // Cost-based greedy (GOO): seed with the smallest single-pattern cardinality,
    // then repeatedly add the connected pattern that yields the smallest *estimated
    // join result*, using the per-predicate characteristic stats (distinct
    // subjects/objects) to estimate join selectivity. The join order only affects
    // performance (the result is identical for any order — differentially tested).
    // The decision logic lives in `goo_seed` / `goo_seed_sort` / `goo_pick` /
    // `record_pattern_ndv`, shared verbatim with the T22 EXPLAIN dry-run planner.
    let mut cs_ctx = CsCtx::new(&prepared);
    let seed = goo_seed(&prepared);
    let seed_sort_col = goo_seed_sort(&prepared, seed, pfilter(seed).map(|(c, _)| c));

    let mut result = scan_seed(graph, &prepared[seed], seed_sort_col, pfilter(seed));
    if !seeds.is_empty() && result.rows.is_empty() {
        return Ok(Some(result));
    }
    let mut done = vec![false; prepared.len()];
    done[seed] = true;
    cs_ctx.note_done(seed);

    // Running estimate of the result cardinality and the per-variable distinct
    // count (ndv), used to score the next join.
    let mut cur_card = prepared[seed].est as f64;
    let mut var_ndv: FxHashMap<Variable, f64> = FxHashMap::default();
    record_pattern_ndv(graph, &prepared, seed, cur_card, &mut var_ndv, &cs_ctx);

    // Binding a shared key can split a connected BGP. GOO exhausts each
    // component before starting the next. Keep its logical cardinality model,
    // but defer products until all the selective joins have run.
    let mut completed = Vec::new();
    for _ in 1..prepared.len() {
        #[cfg(all(test, feature = "value-join"))]
        eqjoin::observe_intermediate(result.rows.len());
        // Pick the connected candidate with the smallest estimated output.
        let (i, new_card, connected) = goo_pick(graph, &prepared, &done, &var_ndv, cur_card, &cs_ctx);
        cur_card = new_card;
        done[i] = true;
        cs_ctx.note_done(i);

        result = if connected {
            join_pattern(graph, result, &prepared[i], pfilter(i))?
        } else {
            let rhs = scan_seed(graph, &prepared[i], None, pfilter(i));
            let next = if seeds.is_empty() {
                cross_product(result, rhs)
            } else {
                completed.push(result);
                rhs
            };
            budget::check_with_width(next.rows.len(), next.vars.len())?;
            next
        };
        record_pattern_ndv(graph, &prepared, i, cur_card, &mut var_ndv, &cs_ctx);

        if result.rows.is_empty() {
            break;
        }
    }
    for left in completed.into_iter().rev() {
        result = cross_product(left, result);
    }
    Ok(Some(result))
}

#[test]
fn flat_patterns_are_borrowed_until_a_triple_term_needs_rewriting() {
    let flat = [TriplePattern {
        subject: Variable::new_unchecked("s").into(),
        predicate: Variable::new_unchecked("p").into(),
        object: Variable::new_unchecked("v").into(),
    }];
    let (patterns, constraints) = extract_quoted_constraints(&flat);
    assert!(constraints.is_empty());
    assert_eq!(patterns.as_ptr(), flat.as_ptr());

    let nested = [TriplePattern {
        object: flat[0].clone().into(),
        ..flat[0].clone()
    }];
    let (patterns, constraints) = extract_quoted_constraints(&nested);
    assert_eq!(constraints.len(), 1);
    assert_eq!(constraints[0].pattern, flat[0]);
    assert_eq!(patterns[0].object, constraints[0].var.clone().into());
}

/// Filters take precedence over a planner's preferred scan order.
pub(super) fn scan_seed(
    graph: &Graph,
    pattern: &Prepared,
    sort: Option<usize>,
    filter: Option<(usize, ScanCmp)>,
) -> Bindings {
    scan_to_bindings(
        graph,
        &pattern.id_pat,
        &pattern.pos_vars,
        filter.map(|(col, _)| col).or(sort),
        filter,
        None,
        #[cfg(feature = "semijoin-bitmap")]
        None,
    )
}

/// When all slots are bound, each driver row can match at most one
/// triple. Use membership probes if the full scan might exceed the cap.
/// Repeated variables and proof recording retain the ordinary scan.
fn probe_complete_triples(
    graph: &Graph,
    driver: &mut Bindings,
    pattern: &Prepared,
) -> Result<bool, String> {
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return Ok(false);
    }
    let width = pattern.pos_vars.iter().flatten().count();
    if budget::fits(pattern.est, width) || !distinct_pattern_vars(&pattern.pos_vars) {
        return Ok(false);
    }
    let columns = pattern
        .pos_vars
        .each_ref()
        .map(|v| v.as_ref().and_then(|v| driver.col(v)));
    if columns.iter().flatten().count() != width {
        return Ok(false);
    }
    let mut kept = 0;
    for i in 0..driver.rows.len() {
        if i % 1024 == 0 {
            budget::check(0)?;
        }
        let row = &driver.rows[i];
        let triple = std::array::from_fn(|i| {
            columns[i]
                .map(|col| row[col])
                .or(pattern.id_pat[i])
                .expect("fully bound slot")
        });
        if graph.store().contains(triple) {
            driver.rows.swap(kept, i);
            kept += 1;
        }
    }
    driver.rows.truncate(kept);
    Ok(true)
}

/// Extend a fully bound BGP result by one connected pattern, in either planner.
pub(super) fn join_pattern(
    graph: &Graph,
    mut result: Bindings,
    pattern: &Prepared,
    filter: Option<(usize, ScanCmp)>,
) -> Result<Bindings, String> {
    // A scan can finish between coarse polls, or on a parallel worker.
    // Charge the actual driver even if a bound probe finds no matches.
    let limited = budget::working_set_limited();
    if limited {
        budget::check_with_width(result.rows.len(), result.vars.len())?;
    }
    let mut shared = result
        .vars
        .iter()
        .enumerate()
        .filter_map(|(col, v)| pattern.var_pos(v).map(|pos| (col, pos)));
    let (col, pos) = shared.next().expect("connected BGP join");
    // Only a single shared key with no intra-pattern equality constraints
    // can be bound directly. Probe once per run of the smaller input.
    if result.rows.len().saturating_mul(8) < pattern.est
        && shared.next().is_none()
        && distinct_pattern_vars(&pattern.pos_vars)
    {
        return bind_join(
            graph,
            result,
            &pattern.id_pat,
            &pattern.pos_vars,
            col,
            pos,
            filter,
        );
    }

    if limited && filter.is_none() && probe_complete_triples(graph, &mut result, pattern)? {
        return Ok(result);
    }

    let sort = filter
        .map(|(c, _)| c)
        .or_else(|| result.sorted_by.as_ref().and_then(|v| pattern.var_pos(v)));
    // Membership in just one shared column is necessary even for a multi-key
    // join. The scan and final join still enforce every equality.
    #[cfg(feature = "semijoin-bitmap")]
    let keys = scan_prefilter(&result, col, sort == Some(pos), pattern.est);
    let rhs = scan_to_bindings(
        graph,
        &pattern.id_pat,
        &pattern.pos_vars,
        sort,
        filter,
        None,
        #[cfg(feature = "semijoin-bitmap")]
        keys.as_ref().map(|keys| (pos, keys)),
    );
    // Only the fully materialized path has a second input to charge.
    if limited {
        budget::check_with_width(rhs.rows.len(), rhs.vars.len())?;
    }
    join_connected(result, rhs)
}

/// For a balanced merge, building a set of as many distinct keys as
/// candidate rows can cost more than the merge itself. Keep the reducer for
/// repeated keys and under working-set caps, where pruning can affect fit.
#[cfg(feature = "semijoin-bitmap")]
pub(super) fn scan_prefilter(
    result: &Bindings,
    col: usize,
    scan_on_key: bool,
    estimate: usize,
) -> Option<crate::semijoin::KeyFilter> {
    if scan_on_key
        && result.sorted_by.as_ref() == Some(&result.vars[col])
        && result.rows.len() >= estimate
        && !budget::working_set_limited()
        && result.rows.windows(2).all(|w| w[0][col] < w[1][col])
    {
        return None;
    }
    crate::semijoin::KeyFilter::build(result.rows.iter().map(|r| r[col]))
}

/// Both sides of a connected BGP join bind every shared variable. A compact
/// index or pushed filter can override a sort request, so check actual orders.
pub(super) fn join_connected(left: Bindings, right: Bindings) -> Result<Bindings, String> {
    let result = match left.sorted_by.as_ref() {
        Some(key) if right.sorted_by.as_ref() == Some(key) => merge_join_ref(&left, &right, key),
        _ => hash_join(left, right),
    };
    // Charge the last probe before a later join or residual filter shrinks it.
    budget::check_with_width(result.rows.len(), result.vars.len())?;
    Ok(result)
}
