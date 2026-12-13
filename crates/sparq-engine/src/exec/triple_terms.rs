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
    project_quoted_bindings(bindings)
}

pub(super) fn project_quoted_bindings(bindings: Bindings) -> Result<Bindings, String> {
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

/// Binary-join BGP plan: greedy cardinality ordering with sort-merge joins on the
/// current sort variable (falling back to hash, then cross product). `pat_filters`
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
        return Ok(Bindings::unsorted(vec![], vec![Row::new()]));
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
    eval_bgp_binary_from::<false>(graph, patterns, pat_filters, seeds, None, None)
}

/// Runs the same greedy plan with an optional alternate index for one occurrence
/// and an optional input table. Triple terms have already been decomposed.
pub(super) fn eval_bgp_binary_from<const MIXED: bool>(
    graph: &Graph,
    patterns: &[TriplePattern],
    pat_filters: &[Option<(usize, ScanCmp)>],
    seeds: &[(&Variable, Id)],
    alternate: Option<(usize, &sparq_core::store::TripleStore)>,
    input: Option<Bindings>,
) -> Result<Bindings, String> {
    Ok(
        eval_flat_binary::<MIXED>(graph, patterns, pat_filters, seeds, alternate, input)?
            .unwrap_or_else(|| Bindings::unsorted(collect_vars(patterns), vec![])),
    )
}

/// Evaluate a nonempty flat group in an active graph. `None` means preparation
/// ruled out every match before scanning. A scan with no hits returns `Some`.
pub(super) fn eval_flat_binary<const MIXED: bool>(
    graph: &Graph,
    patterns: &[TriplePattern],
    pat_filters: &[Option<(usize, ScanCmp)>],
    seeds: &[(&Variable, Id)],
    alternate: Option<(usize, &sparq_core::store::TripleStore)>,
    input: Option<Bindings>,
) -> Result<Option<Bindings>, String> {
    eval_flat_binary_inner::<MIXED>(graph, patterns, pat_filters, seeds, alternate, input, false)
}

pub(super) fn eval_flat_binary_inner<const MIXED: bool>(
    graph: &Graph,
    patterns: &[TriplePattern],
    pat_filters: &[Option<(usize, ScanCmp)>],
    seeds: &[(&Variable, Id)],
    alternate: Option<(usize, &sparq_core::store::TripleStore)>,
    input: Option<Bindings>,
    _plain_select: bool,
) -> Result<Option<Bindings>, String> {
    let (alternate, mut input) = if MIXED {
        (alternate, input)
    } else {
        (None, None)
    };
    let pfilter = |i: usize| -> Option<(usize, ScanCmp)> { pat_filters.get(i).copied().flatten() };

    let alternate_for = |i| alternate.filter(|(index, _)| *index == i).map(|(_, store)| store);
    let store_for = |i| alternate_for(i).unwrap_or_else(|| graph.store());
    let mut prepared = prepare_bgp_seeded(graph, patterns, seeds)?;
    if let Some((index, store)) = alternate {
        let pattern = &mut prepared[index];
        pattern.est = store.estimate(&pattern.id_pat);
    }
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

    #[cfg(all(feature = "dp-planner", feature = "yannakakis"))]
    if !MIXED && _plain_select && prepared.iter().any(|p| p.est >= YANNAKAKIS_MIN_REL) {
        return eval_bgp_yannakakis(graph, patterns, pat_filters).map(Some);
    }

    // (sq-iywur) Optional DP join-order planner path. When the `dp-planner`
    // feature is compiled AND a planner is installed on this thread (`with_dp_planner`*),
    // enumerate connected-subgraph-complement pairs (DPccp) for a Cout-optimal BUSHY join
    // tree and evaluate that, instead of the greedy GOO order below. Falls back to greedy
    // (returns `None`) when no planner is installed, the BGP join graph is disconnected /
    // has an all-constant pattern (no single connected plan), or the connected-subgraph
    // count exceeds the budget. A BGP is a commutative/associative natural join, so the DP
    // tree yields the SAME rows as greedy (differentially tested); the default build
    // (feature off) is byte-identical — this whole block compiles away.
    #[cfg(feature = "dp-planner")]
    let run_dp = |cfg| eval_bgp_dp(graph, &prepared, pat_filters, cfg, _plain_select);
    #[cfg(feature = "dp-planner")]
    let mut dp = (!MIXED).then(crate::dp::active).flatten();
    #[cfg(all(feature = "dp-planner", feature = "id-filter-fastpath"))]
    let mut deferred_dp = dp.take_if(|_| {
        !pat_filters.is_empty() && prefer_selective_probes(graph, &prepared, pat_filters)
    });
    #[cfg(feature = "dp-planner")]
    if let Some(bindings) = dp.take().and_then(run_dp) {
        return bindings.map(Some);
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
    if !MIXED && seeds.is_empty() {
        // Cluster materialisation re-plans the original patterns using only the default store.
        if let Some(plan) = crate::cluster::detect(&prepared, crate::cluster::active_thresholds(), |i| {
            pfilter(i).is_some()
        }) {
            return eval_bgp_cluster(graph, patterns, pat_filters, &plan).map(Some);
        }
    }

    let var_pos = |i: usize, v: &Variable| -> Option<usize> { prepared[i].var_pos(v) };

    // Cost-based greedy (GOO): seed with the smallest single-pattern cardinality,
    // then repeatedly add the connected pattern that yields the smallest *estimated
    // join result*, using the per-predicate characteristic stats (distinct
    // subjects/objects) to estimate join selectivity. The join order only affects
    // performance (the result is identical for any order — differentially tested).
    // The decision logic lives in `goo_seed` / `goo_seed_sort` / `goo_pick` /
    // `record_pattern_ndv`, shared verbatim with the T22 EXPLAIN dry-run planner.
    let mut cs_ctx = CsCtx::new(&prepared);
    let bound_input = input
        .as_ref()
        .is_none_or(|b| b.rows.iter().flatten().all(|&id| id != NO_ID));
    let mut done = vec![false; prepared.len()];
    let mut var_ndv: FxHashMap<Variable, f64> = FxHashMap::default();
    // A preceding FILTER or NOT has already run. Its table participates in
    // seed selection like any other relation, so a selective scan can lead.
    let seed = goo_seed(&prepared);
    let (mut result, mut cur_card, mut remaining) = if let Some(table) =
        input.take_if(|table| table.rows.len() < prepared[seed].est)
    {
        let rows = table.rows.len() as f64;
        var_ndv.extend(table.vars.iter().cloned().map(|v| (v, rows)));
        (table, rows, prepared.len())
    } else {
        let seed_sort_col = goo_seed_sort(&prepared, seed, pfilter(seed).map(|(c, _)| c));
        let result = scan_to_bindings_from(
            (graph, store_for(seed), accept_all_rows),
            &prepared[seed].id_pat,
            &prepared[seed].pos_vars,
            seed_sort_col,
            pfilter(seed),
            None,
            #[cfg(feature = "semijoin-bitmap")]
            None,
        );
        if !seeds.is_empty() && result.rows.is_empty() {
            return Ok(Some(result));
        }
        done[seed] = true;
        cs_ctx.note_done(seed);
        let rows = prepared[seed].est as f64;
        record_pattern_ndv(graph, &prepared, seed, rows, &mut var_ndv, &cs_ctx);
        (result, rows, prepared.len() - 1)
    };

    // Binding a shared key can split a connected BGP. GOO exhausts each
    // component before starting the next. Keep its logical cardinality model,
    // but defer products until all the selective joins have run.
    let mut completed = Vec::new();
    while remaining != 0 || input.is_some() {
        // Join the deferred table once a key connects it to the plan. A
        // disconnected table can wait until all scans have been joined.
        if let Some(table) = input
            .take_if(|table| remaining == 0 || table.vars.iter().any(|v| var_ndv.contains_key(v)))
        {
            result = join_bindings(table, result);
            budget::check_with_width(result.rows.len(), result.vars.len())?;
            if result.rows.is_empty() {
                break;
            }
            cur_card = result.rows.len() as f64;
            for var in &result.vars {
                var_ndv.entry(var.clone()).or_insert(cur_card);
            }
            continue;
        }
        #[cfg(all(test, feature = "value-join"))]
        eqjoin::observe_intermediate(result.rows.len());
        // A single prolific key can invalidate the whole bind chain even
        // when the next probe alone still looks cheap. Reconsider the full
        // group before expanding an input larger than the plan allowed.
        #[cfg(all(feature = "dp-planner", feature = "id-filter-fastpath"))]
        if let Some(bindings) = deferred_dp
            .take_if(|_| result.rows.len() > cur_card.ceil() as usize)
            .and_then(run_dp)
        {
            return bindings.map(Some);
        }
        // Pick the connected candidate with the smallest estimated output.
        remaining -= 1;
        let (i, new_card, _connected) = goo_pick(graph, &prepared, &done, &var_ndv, cur_card, &cs_ctx);
        cur_card = new_card;
        done[i] = true;
        cs_ctx.note_done(i);

        // Index-nested-loop (bind) join: when the running result is MUCH smaller than
        // the next pattern and exactly one variable connects them, look up each result
        // join value in the pattern's index (a bound scan) instead of scanning the whole
        // (large) relation and merge/hash-joining. This is the win on a selective join —
        // e.g. a chain whose far end is selective — where the merge would scan millions
        // of rows to match a few thousand. Same result, validated differentially.
        let connecting: Vec<Variable> = result.vars.iter().filter(|v| var_pos(i, v).is_some()).cloned().collect();
        if bound_input
            && connecting.len() == 1
            && distinct_pattern_vars(&prepared[i].pos_vars)
            && prepared[i].prefer_bind(result.rows.len())
        {
            let jv = &connecting[0];
            let rk = result.col(jv).unwrap();
            let pp = var_pos(i, jv).unwrap();
            // Only intermediate results need a bound. The last probe must
            // emit the complete bag even when its estimate is too small.
            loop {
                #[cfg(all(feature = "dp-planner", feature = "id-filter-fastpath"))]
                let limit = if remaining != 0 && deferred_dp.is_some() {
                    new_card.ceil() as usize
                } else {
                    usize::MAX
                };
                if try_bind_join_from(
                    (graph, store_for(i)),
                    &mut result,
                    &prepared[i].id_pat,
                    &prepared[i].pos_vars,
                    (rk, pp),
                    pfilter(i),
                    #[cfg(all(feature = "dp-planner", feature = "id-filter-fastpath"))]
                    limit,
                )? {
                    break;
                }
                // The partial output has been dropped. If enumeration
                // declines, retry this step once without the estimate.
                #[cfg(all(feature = "dp-planner", feature = "id-filter-fastpath"))]
                if let Some(bindings) = deferred_dp.take().and_then(run_dp) {
                    return bindings.map(Some);
                }
            }
            record_pattern_ndv(graph, &prepared, i, cur_card, &mut var_ndv, &cs_ctx);
            if result.rows.is_empty() {
                break;
            }
            continue;
        }

        // Range filters request their column, otherwise prefer a merge.
        let filt = pfilter(i);
        let merge_var = result.sorted_by.clone().filter(|sv| var_pos(i, sv).is_some());
        let scan_sort = prepared[i].rhs_sort_col(filt, merge_var.as_ref());

        // (sq-gr8mb / §A3) Semi-join prefilter: build a membership filter over
        // ONE connecting variable's ids from the already-materialised `result`, and pass
        // it to the scan so rows that cannot survive the join are dropped before they are
        // built/joined. A row survives the downstream join only if it matches on EVERY
        // shared variable, so filtering on one of them removes only rows that would fail
        // anyway — the result is identical, just fewer rows scanned. Built only when a
        // single-column membership test is well-defined: a connecting variable that does
        // not repeat in the pattern (a repeat is handled by `build_row`'s consistency
        // check; the prefilter checks the variable's first canonical position).
        #[cfg(feature = "semijoin-bitmap")]
        let prefilter_keys = if bound_input && alternate_for(i).is_none() {
            result
                .vars
                .iter()
                .find_map(|v| var_pos(i, v).map(|pos| (v, pos)))
                .and_then(|(v, pos)| {
                    let rk = result.col(v)?;
                    crate::semijoin::KeyFilter::build(result.rows.iter().map(|r| r[rk]))
                        .map(|kf| (pos, kf))
                })
        } else {
            None
        };
        #[cfg(feature = "semijoin-bitmap")]
        let prefilter = prefilter_keys.as_ref().map(|(pos, kf)| (*pos, kf));

        // Restrict the alternate scan by all bound join keys before forming
        // its rows. A matching RHS row can still join with several left rows.
        let rhs = if let Some(store) = alternate_for(i) {
            let columns: [Option<usize>; 3] = std::array::from_fn(|pos| {
                prepared[i].pos_vars[pos].as_ref().and_then(|v| result.col(v))
            });
            let keys = (bound_input && !connecting.is_empty()).then(|| {
                result
                    .rows
                    .iter()
                    .map(|row| columns.map(|col| col.map_or(NO_ID, |col| row[col])))
                    .collect::<FxHashSet<_>>()
            });
            scan_to_bindings_from(
                (graph, store, |spo: [Id; 3]| {
                    keys.as_ref().is_none_or(|keys| {
                        keys.contains(&std::array::from_fn(|pos| {
                            if columns[pos].is_some() { spo[pos] } else { NO_ID }
                        }))
                    })
                }),
                &prepared[i].id_pat,
                &prepared[i].pos_vars,
                scan_sort,
                filt,
                None,
                #[cfg(feature = "semijoin-bitmap")]
                None,
            )
        } else {
            scan_to_bindings(
                graph,
                &prepared[i].id_pat,
                &prepared[i].pos_vars,
                scan_sort,
                filt,
                None,
                #[cfg(feature = "semijoin-bitmap")]
                prefilter,
            )
        };
        if !bound_input {
            // The general join handles seed tables containing unbound columns.
            result = join_bindings(result, rhs);
        } else if let Some(jv) = merge_var.filter(|jv| rhs.sorted_by.as_ref() == Some(jv)) {
            result = merge_join(result, rhs, &jv);
        } else if !connecting.is_empty() {
            result = hash_join(result, rhs);
        } else if !seeds.is_empty() {
            completed.push(result);
            result = rhs;
        } else {
            result = cross_product(result, rhs);
        }
        #[cfg(all(test, feature = "dp-planner", feature = "id-filter-fastpath"))]
        bind_join_run_grouping::observe_join_rows(result.rows.len());
        // The last probe can grow the join past its limit without another
        // loop poll. Charge it before a later step or FILTER discards rows.
        budget::check_with_width(result.rows.len(), result.vars.len())?;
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
