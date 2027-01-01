use super::*;

// ---- Worst-case-optimal join: Leapfrog Triejoin ------------------------------
//
// LFTJ (Veldhuizen 2014) evaluates a BGP one *variable* at a time in a fixed
// global order. At each variable it intersects, via the "leapfrog" galloping
// search, the sorted value streams of every pattern that mentions that variable,
// then recurses. Each pattern is a trie of its variable columns (projected from a
// permutation index, sorted in the global variable order). The total work is
// bounded by the AGM fractional-edge-cover bound on the BGP, so for cyclic
// queries it cannot produce the asymptotically-large intermediates a binary plan
// would. See research/ARCHITECTURE.md §4.

// sq-hknqs (epic sq-qonbz, Phase 3): the LFTJ NAVIGATION — the `Trie`/`TrieIter`
// cursor (open-on-entry, galloping `seek`, binary-search `run_end`), the `Leapfrog`
// intersection and `lftj_recurse` — now lives in the shared substrate
// (`sparq_substrate::join::{Trie, TrieIter, lftj_recurse}`). The engine keeps only
// `build_trie` below (which OWNS the store scan + the zk-trace hook + the global-order
// projection) and `eval_bgp_wcoj`, which drives the substrate cursor with the engine's
// budget. The probe loop is monomorphic over `Id`/`Row` with no `Box<dyn>`.

/// Builds a pattern's trie of projected variable tuples, plus the global levels
/// of those variables (sorted ascending). Repeated-variable patterns keep only
/// rows where all positions of a variable agree.
pub(super) fn build_trie(
    (_graph, store): (&Graph, &sparq_core::store::TripleStore),
    id_pat: &IdPattern,
    pos_vars: &[Option<Variable>; 3],
    var_levels: &FxHashMap<Variable, usize>,
) -> (sjoin::Trie, Vec<usize>) {
    let mut var_positions: Vec<(Variable, Vec<usize>)> = Vec::new();
    for (pos, ov) in pos_vars.iter().enumerate() {
        if let Some(v) = ov {
            if let Some(e) = var_positions.iter_mut().find(|(x, _)| x == v) {
                e.1.push(pos);
            } else {
                var_positions.push((v.clone(), vec![pos]));
            }
        }
    }
    var_positions.sort_by_key(|(v, _)| var_levels[v]);
    let levels: Vec<usize> = var_positions.iter().map(|(v, _)| var_levels[v]).collect();

    let scan = store.scan(id_pat);
    let mut tuples: Vec<Vec<Id>> = Vec::with_capacity(scan.rows.len());
    // zk-trace hook: the WCOJ path's per-pattern input set is the trie's
    // source scan (the consistency-passing rows), recorded pre-projection.
    #[cfg(feature = "zk")]
    let mut zk_matched: Vec<[Id; 3]> = Vec::new();
    for row in scan.rows.iter() {
        let spo = scan.to_spo(row);
        let mut tup = Vec::with_capacity(var_positions.len());
        let mut ok = true;
        for (_, positions) in &var_positions {
            let v0 = spo[positions[0]];
            if positions.iter().any(|&p| spo[p] != v0) {
                ok = false;
                break;
            }
            tup.push(v0);
        }
        if ok {
            #[cfg(feature = "zk")]
            if crate::zk::enabled() {
                zk_matched.push(spo);
            }
            tuples.push(tup);
        }
    }
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        crate::zk::record_scan_ids(_graph, id_pat, pos_vars, &zk_matched, false);
    }
    (sorted_trie(tuples), levels)
}

fn sorted_trie(mut tuples: Vec<Vec<Id>>) -> sjoin::Trie {
    tuples.sort_unstable();
    tuples.dedup();
    sjoin::Trie { tuples }
}

/// Can the first connecting scan supply a strict subset of the input keys?
pub(super) fn split_input_keys(patterns: &[TriplePattern], input: &Bindings) -> bool {
    if patterns.len() < 2 || input.vars.len() < 2 {
        return false;
    }
    let mut keys = collect_vars(patterns);
    keys.retain(|v| input.col(v).is_some());
    keys.len() > 1
        && patterns.iter().any(|tp| {
            let vars = [
                tp_var(&tp.subject),
                nnp_var(&tp.predicate),
                tp_var(&tp.object),
            ];
            let matches = keys
                .iter()
                .filter(|v| vars.iter().flatten().any(|x| x == *v))
                .count();
            matches > 0 && matches < keys.len()
        })
}

/// Project a relation in global trie order. UNDEF is a wildcard, so a
/// column with even one unbound value must wait for the compatibility join.
fn binding_trie(table: &Bindings, order: &[Variable]) -> Option<(sjoin::Trie, Vec<usize>)> {
    let (levels, columns): (Vec<_>, Vec<_>) = order
        .iter()
        .enumerate()
        .filter_map(|(level, v)| Some((level, table.col(v)?)))
        .filter(|&(_, col)| table.rows.iter().all(|row| row[col] != NO_ID))
        .unzip();
    if columns.is_empty() {
        return None;
    }
    let tuples = table
        .rows
        .iter()
        .map(|row| columns.iter().map(|&col| row[col]).collect())
        .collect();
    Some((sorted_trie(tuples), levels))
}

// The substrate polls once per key at every level. A full prefix stops
// the recursion without setting a sticky query-budget failure.
struct LftjLimit(usize);

impl sjoin::Budget for LftjLimit {
    #[inline]
    fn exhausted(&self, rows: usize) -> bool {
        rows >= self.0 || budget::exhausted(rows)
    }
}

pub(super) fn eval_bgp_wcoj(
    graph: &Graph,
    patterns: &[TriplePattern],
    alternate: Option<(usize, &sparq_core::store::TripleStore)>,
    input: Option<&Bindings>,
    constraints: &[QuotedConstraint],
    cap: usize,
) -> Result<Bindings, String> {
    let store_for = |i| match alternate {
        Some((index, store)) if index == i => store,
        _ => graph.store(),
    };
    // Prepare patterns; an unsatisfiable constant makes the whole BGP empty.
    let mut prepared: Vec<(IdPattern, [Option<Variable>; 3])> = Vec::with_capacity(patterns.len());
    for tp in patterns {
        let (id_pat, pos_vars, unsat) = prepare_pattern(graph, tp)?;
        if unsat {
            // zk-trace: record ONLY this provably-empty pattern (see the
            // binary path) — siblings are not proven empty here.
            #[cfg(feature = "zk")]
            if crate::zk::enabled() {
                crate::zk::record_empty_pattern(crate::zk::key_of_algebra_pattern(tp));
            }
            return Ok(Bindings::unsorted(collect_vars(patterns), vec![]));
        }
        prepared.push((id_pat, pos_vars));
    }

    // Global variable order: most-constrained first (highest degree, then most
    // selective). Constant-only patterns contribute no variables but must match.
    // (Shared with the T22 EXPLAIN dry run.)
    let mut order_vars = wcoj_global_order(store_for, patterns, &prepared);
    for constraint in constraints {
        collect_quoted_vars(&constraint.pattern, &mut order_vars);
    }
    if cap == 0 {
        return Ok(Bindings::unsorted(order_vars, vec![]));
    }
    let n_levels = order_vars.len();

    let var_levels: FxHashMap<Variable, usize> =
        order_vars.iter().enumerate().map(|(i, v)| (v.clone(), i)).collect();

    // Build a trie per pattern that has variables; check constant-only patterns
    // for existence (empty range => empty BGP).
    let mut tries: Vec<sjoin::Trie> = Vec::new();
    let mut trie_levels: Vec<Vec<usize>> = Vec::new();
    for (i, (id_pat, pos_vars)) in prepared.iter().enumerate() {
        let store = store_for(i);
        if pos_vars.iter().all(|v| v.is_none()) {
            if store.estimate(id_pat) == 0 {
                return Ok(Bindings::unsorted(order_vars, vec![]));
            }
            continue;
        }
        let (trie, levels) = build_trie((graph, store), id_pat, pos_vars, &var_levels);
        if trie.tuples.is_empty() {
            return Ok(Bindings::unsorted(order_vars, vec![]));
        }
        tries.push(trie);
        trie_levels.push(levels);
    }

    // No variables: BGP is a ground check that already succeeded.
    if n_levels == 0 {
        return Ok(Bindings::unsorted(vec![], vec![Row::new()]));
    }

    // Each structural relation links the synthetic slot to its inner
    // variables. They participate in the same intersection as the input.
    for constraint in constraints {
        let relation = quoted_relation(graph, constraint);
        if relation.rows.is_empty() {
            return Ok(Bindings::unsorted(order_vars, vec![]));
        }
        let (trie, levels) = binding_trie(&relation, &order_vars).expect("bound triple-term slot");
        tries.push(trie);
        trie_levels.push(levels);
    }
    if let Some((trie, levels)) = input.and_then(|table| binding_trie(table, &order_vars)) {
        tries.push(trie);
        trie_levels.push(levels);
    }

    // Participating tries per global level.
    let mut parts_at_level: Vec<Vec<usize>> = vec![Vec::new(); n_levels];
    for (ti, levels) in trie_levels.iter().enumerate() {
        for &lvl in levels {
            parts_at_level[lvl].push(ti);
        }
    }

    // Choose once so the uncapped recursion pays only its usual budget poll.
    let rows = if cap == usize::MAX {
        lftj_rows(&tries, &parts_at_level, &EngineBudget)
    } else {
        lftj_rows(&tries, &parts_at_level, &LftjLimit(cap))
    };

    // Output rows are produced in global-order lexicographic order.
    let sorted_by = order_vars.first().cloned();
    let bindings = Bindings::new(order_vars, rows, sorted_by);
    if constraints.is_empty() {
        Ok(bindings)
    } else {
        project_quoted_bindings(bindings)
    }
}

fn lftj_rows(
    tries: &[sjoin::Trie],
    parts_at_level: &[Vec<usize>],
    budget: &impl sjoin::Budget,
) -> Vec<Row> {
    let mut iters: Vec<_> = tries.iter().map(sjoin::TrieIter::new).collect();
    let mut out = Vec::new();
    let n_levels = parts_at_level.len();
    let mut current = vec![NO_ID; n_levels];
    sjoin::lftj_recurse(
        &mut iters,
        parts_at_level,
        0,
        n_levels,
        &mut current,
        budget,
        &mut out,
    );
    out
}

/// The Leapfrog-Triejoin global variable order: most-constrained variables first
/// (highest pattern degree, ties broken by the smallest estimate among the
/// patterns mentioning the variable). Shared by `eval_bgp_wcoj` and EXPLAIN.
pub(crate) fn wcoj_global_order<'a>(
    store_for: impl Fn(usize) -> &'a sparq_core::store::TripleStore,
    patterns: &[TriplePattern],
    prepared: &[(IdPattern, [Option<Variable>; 3])],
) -> Vec<Variable> {
    let estimates: Vec<usize> =
        prepared.iter().enumerate().map(|(i, (ip, _))| store_for(i).estimate(ip)).collect();
    order_by_degree(patterns, prepared, &estimates)
}

/// [`wcoj_global_order`] with the estimate of each pattern, not generic so that
/// its sort is compiled once.
fn order_by_degree(
    patterns: &[TriplePattern],
    prepared: &[(IdPattern, [Option<Variable>; 3])],
    estimates: &[usize],
) -> Vec<Variable> {
    let rank = |v: &Variable| {
        let mentions = || {
            prepared.iter().zip(estimates).filter(|((_, pv), _)| pv.iter().flatten().any(|x| x == v))
        };
        (std::cmp::Reverse(mentions().count()), mentions().map(|(_, &e)| e).min().unwrap_or(usize::MAX))
    };
    let mut order_vars = collect_vars(patterns);
    order_vars.sort_by_key(rank);
    order_vars
}

/// α-acyclicity test via GYO reduction: repeatedly drop variables that occur in
/// only one pattern and patterns whose variable set is contained in another.
/// A BGP is cyclic iff anything remains. Cyclic BGPs benefit from WCOJ.
pub(super) fn bgp_is_cyclic(patterns: &[TriplePattern]) -> bool {
    let mut next_id = 0u32;
    let mut ids: FxHashMap<Variable, u32> = FxHashMap::default();
    let mut edges: Vec<WorkSet<u32>> = Vec::new();
    for tp in patterns {
        let mut e = WorkSet::new();
        for v in [tp_var(&tp.subject), nnp_var(&tp.predicate), tp_var(&tp.object)].into_iter().flatten() {
            let id = *ids.entry(v).or_insert_with(|| {
                let id = next_id;
                next_id += 1;
                id
            });
            e.insert(id);
        }
        if !e.is_empty() {
            edges.push(e);
        }
    }

    loop {
        let mut changed = false;

        // Drop variables occurring in exactly one edge.
        let mut count: FxHashMap<u32, usize> = FxHashMap::default();
        for e in &edges {
            for &v in e {
                *count.entry(v).or_default() += 1;
            }
        }
        for e in edges.iter_mut() {
            let before = e.len();
            e.retain(|v| count[v] > 1);
            if e.len() != before {
                changed = true;
            }
        }
        let before = edges.len();
        edges.retain(|e| !e.is_empty());
        if edges.len() != before {
            changed = true;
        }

        // Drop an edge contained in a distinct edge (also removes duplicates).
        let mut removed = None;
        'outer: for i in 0..edges.len() {
            for j in 0..edges.len() {
                if i != j && edges[i].is_subset(&edges[j]) {
                    removed = Some(i);
                    break 'outer;
                }
            }
        }
        if let Some(i) = removed {
            edges.remove(i);
            changed = true;
        }

        if !changed {
            break;
        }
    }

    !edges.is_empty()
}

#[cfg(all(test, feature = "parallel", not(target_arch = "wasm32")))]
thread_local! {
    pub(super) static PATTERN_PREPARATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn prepare_pattern(graph: &Graph, tp: &TriplePattern) -> Result<(IdPattern, [Option<Variable>; 3], bool), String> {
    #[cfg(all(test, feature = "parallel", not(target_arch = "wasm32")))]
    PATTERN_PREPARATIONS.set(PATTERN_PREPARATIONS.get() + 1);
    let mut id_pat: IdPattern = [None, None, None];
    let mut pos_vars: [Option<Variable>; 3] = [None, None, None];
    let mut unsat = false;

    // Resolves one (subject/object) position: variable -> pos_vars; blank node ->
    // synthetic variable; concrete term -> dictionary id (absent term => unsat).
    let mut bind_term = |slot: usize, tp: &TermPattern| -> Result<(), String> {
        match tp {
            TermPattern::Variable(v) => pos_vars[slot] = Some(v.clone()),
            TermPattern::BlankNode(b) => pos_vars[slot] = Some(bnode_var(b)),
            // See `extract_quoted_constraints`. A blank node inside is a variable too.
            TermPattern::Triple(t) if quoted_has_var(t) => {
                return Err("variable inside a triple term where a term was expected".into())
            }
            other => match graph.id_of(&term_pattern_to_term(other)?) {
                Some(id) => id_pat[slot] = Some(id),
                None => unsat = true,
            },
        }
        Ok(())
    };
    bind_term(0, &tp.subject)?;
    bind_term(2, &tp.object)?;

    match &tp.predicate {
        NamedNodePattern::Variable(v) => pos_vars[1] = Some(v.clone()),
        NamedNodePattern::NamedNode(n) => match graph.id_of(&Term::NamedNode(n.clone())) {
            Some(id) => id_pat[1] = Some(id),
            None => unsat = true,
        },
    }
    Ok((id_pat, pos_vars, unsat))
}

// Use one function item for unfiltered scans so seed scans and ordinary
// scans share a single specialization of the row builder.
pub(super) fn accept_all_rows(_: [Id; 3]) -> bool {
    true
}

pub(super) fn scan_to_bindings(
    graph: &Graph,
    id_pat: &IdPattern,
    pos_vars: &[Option<Variable>; 3],
    sort_col: Option<usize>,
    filter: Option<(usize, ScanCmp)>,
    limit: Option<usize>,
    // (sq-gr8mb / §A3) Optional semi-join prefilter: `(canonical position of
    // the connecting variable, membership filter over the other side's join keys)`. A
    // scanned row whose key at that position is ABSENT from the filter cannot match the
    // downstream join, so it is dropped before projection. The filter is membership-exact
    // (no false positives), so this never changes the RESULT — only fewer rows are kept.
    // Only present under the opt-in `semijoin-bitmap` feature, so the default build's
    // signature and per-row path are byte-identical.
    #[cfg(feature = "semijoin-bitmap")] prefilter: Option<(usize, &crate::semijoin::KeyFilter)>,
) -> Bindings {
    scan_to_bindings_from(
        (graph, graph.store(), accept_all_rows), id_pat, pos_vars, sort_col, filter, limit,
        #[cfg(feature = "semijoin-bitmap")]
        prefilter,
    )
}

pub(super) fn scan_to_bindings_from(
    (graph, store, accepts): (&Graph, &sparq_core::store::TripleStore, impl Fn([Id; 3]) -> bool + Sync),
    id_pat: &IdPattern,
    pos_vars: &[Option<Variable>; 3],
    sort_col: Option<usize>,
    filter: Option<(usize, ScanCmp)>,
    limit: Option<usize>,
    #[cfg(feature = "semijoin-bitmap")] prefilter: Option<(usize, &crate::semijoin::KeyFilter)>,
) -> Bindings {
    let mut vars: Vec<Variable> = Vec::new();
    let mut var_positions: Vec<Vec<usize>> = Vec::new();
    for (pos, v) in pos_vars.iter().enumerate() {
        if let Some(v) = v {
            if let Some(idx) = vars.iter().position(|x| x == v) {
                var_positions[idx].push(pos);
            } else {
                vars.push(v.clone());
                var_positions.push(vec![pos]);
            }
        }
    }
    let scan = match sort_col {
        Some(c) => store.scan_sorted(id_pat, c),
        None => store.scan(id_pat),
    };
    #[cfg(test)]
    wcoj_tests::observe_scan(*id_pat);
    let (actual_sort, scan_rows) = pruned_scan_rows(&scan, id_pat, filter);
    let sorted_by = actual_sort.and_then(|c| pos_vars[c].clone());

    // Per-row builder: apply the semi-join prefilter (if any) and the pushed-down
    // filter, then project (with the repeated-variable consistency check); `None`
    // drops the row.
    let build_row = |row: &[Id; 3]| -> Option<Row> {
        let spo = scan.to_spo(row);
        if !accepts(spo) {
            return None;
        }
        // (sq-gr8mb / §A3) Semi-join prefilter: drop a row whose connecting-
        // variable id is absent from the other side's join-key set — it cannot survive the
        // downstream join. EXACT membership, so the result is unchanged (only this wasted
        // row is skipped before projection). Checked first: it is the cheapest reject.
        #[cfg(feature = "semijoin-bitmap")]
        if let Some((jpos, kf)) = prefilter {
            if !kf.contains(spo[jpos]) {
                return None;
            }
        }
        if let Some((fpos, cmp)) = filter {
            if !cmp.test_id(graph, spo[fpos]) {
                return None;
            }
        }
        let mut out = Row::with_capacity(vars.len());
        for positions in &var_positions {
            let v0 = spo[positions[0]];
            if positions.iter().any(|&p| spo[p] != v0) {
                return None;
            }
            out.push(v0);
        }
        Some(out)
    };

    // zk-trace hook (feature `zk`, armed recorder only): record the matched
    // triples of this pattern scan — the rows `build_row` keeps, BEFORE
    // projection (the witness needs whole triples, not just variable columns).
    // One `enabled()` check per scan; zero per-row cost when disarmed.
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        let kept: Vec<[Id; 3]> = scan_rows
            .iter()
            .filter(|r| build_row(r).is_some())
            .map(|r| scan.to_spo(r))
            .collect();
        crate::zk::record_scan_ids(graph, id_pat, pos_vars, &kept, false);
    }

    // No LIMIT and a large relation: build the rows in parallel (order-preserving).
    #[cfg(feature = "parallel")]
    if limit.is_none() && scan_rows.len() >= PAR_THRESHOLD && !budget::evaluation_capacity_active() {
        use rayon::prelude::*;
        let rows: Vec<Row> = scan_rows.par_iter().filter_map(build_row).collect();
        budget::charge_intermediate(rows.len(), vars.len());
        return Bindings::new(vars, rows, sorted_by);
    }

    // Reserve only up to the LIMIT so a small LIMIT over a huge scan does not
    // allocate for the whole relation (the point of early termination).
    let cap = limit.map_or(scan_rows.len(), |n| n.min(scan_rows.len()));
    let mut rows: Vec<Row> = Vec::with_capacity(budget::cap_alloc(cap));
    for (i, row) in scan_rows.iter().enumerate() {
        // Coarse budget check every 4096 scanned rows.
        if i & 4095 == 0 && budget::exhausted(rows.len()) {
            break;
        }
        if let Some(out) = build_row(row) {
            rows.push(out);
            // LIMIT early-termination: stop scanning once we have enough rows.
            if let Some(n) = limit {
                if rows.len() >= n {
                    break;
                }
            }
        }
    }
    budget::charge_intermediate(rows.len(), vars.len());
    Bindings::new(vars, rows, sorted_by)
}

#[cfg(test)]
pub(super) fn merge_join(left: Bindings, right: Bindings, jv: &Variable) -> Bindings {
    merge_join_to(&left, &right, jv, None)
}

pub(super) fn merge_join_to(
    left: &Bindings,
    right: &Bindings,
    jv: &Variable,
    sink: Option<&mut JoinSink>,
) -> Bindings {
    let lk = left.col(jv).unwrap();
    let rk = right.col(jv).unwrap();
    let mut out_vars = left.vars.clone();
    let mut right_only: Vec<usize> = Vec::new();
    let mut extra_shared: Vec<(usize, usize)> = Vec::new();
    for (ri, v) in right.vars.iter().enumerate() {
        match left.col(v) {
            Some(li) if v != jv => extra_shared.push((li, ri)),
            Some(_) => {}
            None => {
                out_vars.push(v.clone());
                right_only.push(ri);
            }
        }
    }
    // The sorted-merge probe loop lives in the shared substrate (sq-hknqs); the engine supplies
    // the `Bindings`-derived key columns + its thread-local query budget, monomorphically.
    let mut rows = Vec::new();
    // The residual filters of a sink hold no pattern, and there are none under a row or byte limit.
    budget::with_width(out_vars.len(), || {
        if let Some(sink) = sink {
            let mut blocks = sink.begin(stream_pipeline::Join::Merge, &out_vars);
            sjoin::merge_join_blocks(
                &left.rows,
                lk,
                &right.rows,
                rk,
                &extra_shared,
                &right_only,
                &BlockBudget,
                &mut rows,
                |rows| blocks.full(rows),
            );
            blocks.flush(&mut rows);
        } else {
            sjoin::merge_join(&left.rows, lk, &right.rows, rk, &extra_shared, &right_only, &EngineBudget, &mut rows);
        }
    });
    Bindings::new(out_vars, rows, Some(jv.clone()))
}

/// Layout for combining two bindings: shared (left col, right col) pairs and the
/// right-only columns appended after left's vars.
pub(super) fn join_layout(left: &Bindings, right: &Bindings) -> (Vec<Variable>, Vec<(usize, usize)>, Vec<usize>) {
    let mut out_vars = left.vars.clone();
    let mut shared = Vec::new();
    let mut right_only = Vec::new();
    for (ri, v) in right.vars.iter().enumerate() {
        match left.col(v) {
            Some(li) => shared.push((li, ri)),
            None => {
                out_vars.push(v.clone());
                right_only.push(ri);
            }
        }
    }
    (out_vars, shared, right_only)
}

/// A posting descriptor costs about as much as an inline row. Only pay
/// for it when enough build rows share each key and we can submit the
/// separate Rayon passes for collecting matches and filling rows.
#[cfg(feature = "parallel")]
fn prefer_indexed_probe(build_len: usize, distinct: usize) -> bool {
    distinct != 0 && distinct <= build_len / 4 && extra_rayon_pass_allowed()
}

/// Assign matches their final positions before materialising the rows.
/// This avoids repeatedly moving worker output up a tree of vector appends.
#[cfg(feature = "parallel")]
fn try_indexed_probe(
    build: &[Row],
    probe: &[Row],
    keys: &sjoin::JoinKeys,
    tables: &[sjoin::JoinTable],
) -> Option<Vec<Row>> {
    use rayon::prelude::*;

    let distinct = tables.iter().map(|t| t.len()).sum();
    if !prefer_indexed_probe(build.len(), distinct) {
        return None;
    }
    #[cfg(test)]
    indexed_probe_tests::INDEXED_PROBES.set(indexed_probe_tests::INDEXED_PROBES.get() + 1);
    // The parallel collector preserves probe order. Each nonempty posting
    // occupies one contiguous range, with its indices already in build order.
    let mut runs: Vec<_> = probe
        .par_iter()
        .filter_map(|row| {
            let matches = sjoin::probe_matches(row, keys, tables);
            (!matches.is_empty()).then_some((0, (row, matches)))
        })
        .collect();
    let mut total = 0usize;
    for (end, (_, matches)) in &mut runs {
        total = total.checked_add(matches.len())?;
        *end = total;
    }

    collect_indexed_rows(&runs, |&(prow, matches), remaining| {
        let bi = matches[matches.len() - remaining];
        sjoin::merge_rows(&build[bi], prow, &[], &keys.right_only)
    })
}

/// Each nonempty run stores its exclusive end in the output. Pass the
/// number of rows remaining in that run, including the current one.
#[cfg(feature = "parallel")]
fn collect_indexed_rows<T: Sync>(
    runs: &[(usize, T)],
    row: impl Fn(&T, usize) -> Row + Sync,
) -> Option<Vec<Row>> {
    use rayon::prelude::*;

    let mut rows = Vec::new();
    let total = runs.last().map_or(0, |r| r.0);
    rows.try_reserve_exact(total).ok()?;
    rows.par_extend((0..total).into_par_iter().with_min_len(1024).map_init(
        || (0, 0),
        |(next, run), i| {
            // Seek once when a worker starts inside a run, then
            // advance linearly as it fills consecutive output slots.
            if i != *next {
                *run = runs.partition_point(|&(end, _)| end <= i);
            }
            let (end, ref data) = runs[*run];
            *next = i + 1;
            if *next == end {
                *run += 1;
            }
            row(data, end - i)
        },
    ));
    Some(rows)
}

#[cfg(feature = "parallel")]
fn try_partitioned_build(build: &[Row], keys: &sjoin::JoinKeys) -> Option<Vec<sjoin::JoinTable>> {
    use rayon::prelude::*;
    if build.len() < PAR_THRESHOLD || budget::evaluation_capacity_active() {
        return None;
    }
    let partition = |row: &Row| (key_hash(&keys.left_key(row)) % JOIN_PARTS as u64) as usize;
    // Keep the partitioned layout even when only the tagging pass can
    // run on Rayon. Build the private tables on the caller in row order.
    if !extra_rayon_pass_allowed() {
        let tags: Vec<_> = build.par_iter().map(|row| partition(row) as u8).collect();
        return Some(sjoin::build_partitioned(build, keys, &tags));
    }
    // Route each row once. Each worker constructs a private map from its
    // ordered indices, so posting order matches the serial build.
    let partitions = partition::RowPartitions::new(build, partition);
    #[cfg(test)]
    indexed_probe_tests::INDEXED_BUILD.set(true);
    Some(
        (0..JOIN_PARTS)
            .into_par_iter()
            .map(|part| sjoin::build_table_from_indices(build, keys, partitions.indices(part)))
            .collect(),
    )
}

#[cfg(all(test, feature = "parallel"))]
pub(super) fn hash_join(left: Bindings, right: Bindings) -> Bindings {
    hash_join_ref(&left, &right)
}

#[cfg(all(test, feature = "parallel"))]
pub(super) fn hash_join_ref(left: &Bindings, right: &Bindings) -> Bindings {
    hash_join_with_parallelism(left, right, true)
}

#[cfg(all(test, feature = "parallel"))]
pub(super) fn hash_join_with_parallelism(
    left: &Bindings,
    right: &Bindings,
    parallel: bool,
) -> Bindings {
    hash_join_to(left, right, parallel, None)
}

pub(super) fn hash_join_to(
    left: &Bindings,
    right: &Bindings,
    parallel: bool,
    sink: Option<&mut JoinSink>,
) -> Bindings {
    let width = left.vars.len() + right.vars.iter().filter(|v| !left.vars.contains(v)).count();
    budget::with_width(width, || hash_join_at_width(left, right, parallel, sink))
}

fn hash_join_at_width(
    left: &Bindings,
    right: &Bindings,
    _parallel: bool,
    sink: Option<&mut JoinSink>,
) -> Bindings {
    // Build the hash table on the smaller side.
    let (build, probe) = if left.rows.len() <= right.rows.len() {
        (left, right)
    } else {
        (right, left)
    };
    // Shared vars relative to (build, probe).
    let shared: Vec<(usize, usize)> = build
        .vars
        .iter()
        .enumerate()
        .filter_map(|(bi, v)| probe.col(v).map(|pi| (bi, pi)))
        .collect();
    let mut out_vars = build.vars.clone();
    let probe_only: Vec<usize> = probe
        .vars
        .iter()
        .enumerate()
        .filter(|(_, v)| !build.vars.contains(v))
        .map(|(i, v)| {
            out_vars.push(v.clone());
            i
        })
        .collect();
    // The join column layout for the shared substrate kernel: `key_cols` are the (build, probe)
    // shared-variable index pairs (the equi-join key); the probe-only columns are appended after
    // the build row. Both probe paths share the substrate lookup and row layout.
    let keys = sjoin::JoinKeys {
        key_cols: shared,
        right_only: probe_only,
    };
    // One distinct key per build row bounds output by input. With narrow
    // bindings, a batch bounds both misses and row copies between polls.
    // Keep per-row accounting for any capacity limit.
    #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
    let batched = _parallel
        && probe.rows.len() >= PROBE_BATCH
        && build.vars.len() <= Row::new().inline_size()
        && probe.vars.len() <= Row::new().inline_size()
        && budget::active()
        && !budget::evaluation_capacity_active()
        // Keep Rayon's row-level splitting for large multi-worker probes.
        && (probe.rows.len() < PAR_THRESHOLD || rayon::current_num_threads() == 1);
    // For a serial probe with strictly increasing build IDs, one row
    // offset per ID replaces the tuple keys and posting lists. The
    // smaller side fits in u32 because both inputs are below PAR_THRESHOLD.
    #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
    if batched && probe.rows.len() < PAR_THRESHOLD && keys.key_cols.len() == 1 {
        let (bk, pk) = keys.key_cols[0];
        if build.rows.is_sorted_by(|a, b| a[bk] < b[bk]) && !budget::keep_ordinary_plan() {
            let offsets: FxHashMap<_, _> = build
                .rows
                .iter()
                .enumerate()
                .map(|(i, row)| (row[bk], i as u32))
                .collect();
            let rows = probe_unique_batches(&probe.rows, sink, &out_vars, |chunk, out| {
                for row in chunk {
                    if let Some(&i) = offsets.get(&row[pk]) {
                        out.push(merge_rows(
                            &build.rows[i as usize],
                            row,
                            &[],
                            &keys.right_only,
                        ));
                    }
                }
            });
            return Bindings::unsorted(out_vars, rows);
        }
    }
    #[cfg(feature = "parallel")]
    let tables = if _parallel {
        try_partitioned_build(&build.rows, &keys)
    } else {
        None
    };
    #[cfg(feature = "parallel")]
    let tables = tables.unwrap_or_else(|| vec![sjoin::build_table(&build.rows, &keys)]);
    #[cfg(not(feature = "parallel"))]
    let tables = vec![sjoin::build_table(&build.rows, &keys)];
    #[cfg(all(test, feature = "parallel"))]
    indexed_probe_tests::BUILD_TABLES.set(tables.len());
    #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
    if batched
        && tables.len() == 1
        && tables[0].len() == build.rows.len()
        && !budget::keep_ordinary_plan()
    {
        let rows = probe_unique_batches(&probe.rows, sink, &out_vars, |chunk, out| {
            sjoin::hash_probe_serial(
                chunk,
                &keys,
                &build.rows,
                &tables,
                &keys.right_only,
                &sjoin::NoBudget,
                out,
            );
        });
        return Bindings::unsorted(out_vars, rows);
    }
    if let Some(sink) = sink.filter(|_| !budget::replanned()) {
        let mut blocks = sink.begin(stream_pipeline::Join::Hash, &out_vars);
        let mut rows = Vec::new();
        let key = match keys.key_cols.as_slice() {
            [(_, col)] => Some(*col),
            _ => None,
        };
        let mut append = |blocks: &mut stream_pipeline::Blocks, row: &Row, mut hits: &[usize]| {
            while !hits.is_empty() {
                let n = hits.len().min(blocks.room(rows.len())).min(1024);
                let (part, rest) = hits.split_at(n);
                sjoin::emit_matches(row, part, &build.rows, &keys.right_only, &mut rows);
                if blocks.full(&mut rows) || (!rest.is_empty() && budget::exhausted(0)) {
                    return true;
                }
                hits = rest;
            }
            false
        };
        let find = |chunk: &[Row], start: usize, found: &mut Vec<_>| {
            let mut at = start;
            // Adjacent rows of an index scan often have the same posting.
            for run in chunk.chunk_by(|a, b| key.is_some_and(|k| a[k] == b[k])) {
                let hits = sjoin::probe_matches(&run[0], &keys, &tables);
                if !hits.is_empty() {
                    found.extend((at..at + run.len()).map(|i| (i, hits)));
                }
                at += run.len();
            }
        };
        blocks.probe(&probe.rows, find, &mut append);
        blocks.flush(&mut rows);
        return Bindings::unsorted(out_vars, rows);
    }
    // The probe is read-only over the (partitioned) table, so for a large probe side build the
    // output in parallel on native.
    #[cfg(feature = "parallel")]
    if _parallel && probe.rows.len() >= PAR_THRESHOLD && !budget::evaluation_capacity_active() {
        use rayon::prelude::*;
        let rows =
            try_indexed_probe(&build.rows, &probe.rows, &keys, &tables).unwrap_or_else(|| {
                use std::sync::atomic::{AtomicUsize, Ordering};

                // Workers cannot see the installing thread's budget.
                let limits = budget::snapshot();
                // Rayon can start hundreds of folds, so a cap for each would
                // bound nothing. They charge one count, a match list before
                // it is expanded and small ones in batches.
                let limited = limits.working_set_limited();
                let produced = AtomicUsize::new(0);
                probe
                    .rows
                    .par_iter()
                    .try_fold(
                        || (Vec::new(), 0),
                        |(mut rows, mut uncounted), prow| {
                            let matches = sjoin::probe_matches(prow, &keys, &tables);
                            let mut total = 0;
                            if limited {
                                uncounted += matches.len();
                                total = uncounted;
                                if uncounted >= sjoin::GROUP_POLL {
                                    total += produced.fetch_add(uncounted, Ordering::Relaxed);
                                    uncounted = 0;
                                } else {
                                    total += produced.load(Ordering::Relaxed);
                                }
                            }
                            limits.worker_check(total)?;
                            sjoin::emit_matches(prow, matches, &build.rows, &keys.right_only, &mut rows);
                            Ok((rows, uncounted))
                        },
                    )
                    .map(|fold| {
                        fold.map(|(rows, uncounted)| {
                            produced.fetch_add(uncounted, Ordering::Relaxed);
                            rows
                        })
                    })
                    .try_reduce(Vec::new, |mut a, mut b| {
                        a.append(&mut b);
                        Ok(a)
                    })
                    .unwrap_or_else(budget::failed_worker_rows)
            });
        let _ = budget::exhausted(rows.len()); // sticky gate on the combined size
        return Bindings::unsorted(out_vars, rows);
    }
    let mut rows = Vec::new();
    sjoin::hash_probe_serial(
        &probe.rows,
        &keys,
        &build.rows,
        &tables,
        &keys.right_only,
        &EngineBudget,
        &mut rows,
    );
    Bindings::unsorted(out_vars, rows)
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
const PROBE_BATCH: usize = 256;

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn probe_unique_batches<T>(
    mut probe: &[T],
    sink: Option<&mut JoinSink>,
    vars: &[Variable],
    emit: impl Fn(&[T], &mut Vec<Row>),
) -> Vec<Row> {
    #[cfg(test)]
    indexed_probe_tests::BATCHED_PROBE.set(true);
    if budget::exhausted(0) {
        return Vec::new();
    }
    let limits = budget::snapshot();
    let mut rows = Vec::new();
    let mut blocks = sink
        .filter(|_| !budget::replanned())
        .map(|s| s.begin(stream_pipeline::Join::Hash, vars));
    while !probe.is_empty() {
        let n = blocks.as_ref().map_or(PROBE_BATCH, |b| b.room(rows.len()).min(PROBE_BATCH));
        let (chunk, rest) = probe.split_at(n.min(probe.len()));
        probe = rest;
        if let Err(cause) = limits.worker_check(rows.len()) {
            return budget::failed_worker_rows(cause);
        }
        emit(chunk, &mut rows);
        if blocks.as_mut().is_some_and(|b| b.full(&mut rows)) {
            break;
        }
    }
    if let Some(mut blocks) = blocks {
        blocks.flush(&mut rows);
    }
    if budget::exhausted(rows.len()) {
        Vec::new()
    } else {
        rows
    }
}

/// Skip a gap between successive bind keys. Exponential search keeps adjacent
/// probes cheap and avoids walking the intervening rows of a sparse index.
pub(super) fn bind_seek(rows: &[[Id; 3]], col: usize, key: Id) -> usize {
    #[cfg(all(test, feature = "dp-planner", not(target_arch = "wasm32")))]
    {
        let mut seeks = wcoj_tests::BIND_SEEKS.get();
        seeks[col] += 1;
        wcoj_tests::BIND_SEEKS.set(seeks);
        if col != 2 {
            wcoj_tests::PAYLOAD_SEEK.set(true);
        }
    }
    let mut start = 0;
    let mut step = 1;
    while start + step <= rows.len() && rows[start + step - 1][col] < key {
        start += step;
        step *= 2;
    }
    let end = rows.len().min(start + step - 1);
    start + rows[start..end].partition_point(|row| row[col] < key)
}

/// Store exclusive output and source ends. Strictly increasing keys
/// give disjoint ranges. Coalesce adjacent matches.
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn bind_runs(keys: &[Row], rows: &[[Id; 3]], col: usize) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut cursor = 0;
    for row in keys {
        cursor += bind_seek(&rows[cursor..], col, row[0]);
        if cursor == rows.len() {
            break;
        }
        cursor = record_run(&mut runs, rows, col, cursor, row[0]);
    }
    runs
}

/// Consume the equal run at a lower bound and return the next unread offset.
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn record_run(
    runs: &mut Vec<(usize, usize)>,
    rows: &[[Id; 3]],
    col: usize,
    start: usize,
    id: Id,
) -> usize {
    if rows[start][col] != id {
        return start;
    }
    let size = equal_run_len(&rows[start..], |r| r[col] == id);
    let total = runs.last().map_or(0, |&(n, _)| n);
    if matches!(runs.last(), Some(&(_, end)) if end == start) {
        runs.pop();
    }
    runs.push((total + size, start + size));
    start + size
}

/// When each input is just a unique key and the index suffix is already
/// in binding order, every matching triple is one complete output row.
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn project_bind_batch(
    keys: &[Row],
    scan: Option<&sparq_core::store::Scan<'_>>,
    key: usize,
    positions: &[usize],
    filter: Option<(usize, ScanCmp)>,
) -> Option<Vec<Row>> {
    let scan = scan?;
    if filter.is_some() || keys.len() < PAR_THRESHOLD || !extra_rayon_pass_allowed() {
        return None;
    }
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return None;
    }
    let col = 2 - positions.len();
    let order = scan.perm.order();
    if keys[0].len() != 1
        || order[col] != key
        || &order[col + 1..] != positions
        || !keys.is_sorted_by(|a, b| a[0] < b[0])
    {
        return None;
    }

    let runs = bind_runs(keys, &scan.rows, col);
    #[cfg(test)]
    bind_join_run_grouping::PROJECTED.set(true);
    collect_bind_runs(&runs, &scan.rows, col)
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn collect_bind_runs(runs: &[(usize, usize)], rows: &[[Id; 3]], col: usize) -> Option<Vec<Row>> {
    collect_indexed_rows(runs, |&end, remaining| {
        Row::from_slice(&rows[end - remaining][col..])
    })
}

/// Sort rows by one column. Every join sorts through here: a sort in place at
/// each join would add its own copy of the sorting code to the build.
#[inline(never)]
pub(super) fn sort_rows(rows: &mut [Row], col: usize) {
    rows.sort_unstable_by_key(|row| row[col]);
}

fn sort_bind_rows(rows: &mut [Row], rk: usize) {
    sort_rows(rows, rk);
    #[cfg(test)]
    bind_join_run_grouping::observe_sort();
}

/// Index-nested-loop join on one shared variable. Seek ascending key runs
/// in the bound probe's index when it groups them after the fixed prefix.
/// The pattern must have distinct variables.
#[cfg(test)]
pub(super) fn bind_join(
    graph: &Graph,
    result: Bindings,
    id_pat: &IdPattern,
    pos_vars: &[Option<Variable>; 3],
    rk: usize,
    pp: usize,
    filt: Option<(usize, ScanCmp)>,
) -> Result<Bindings, String> {
    bind_join_to((graph, graph.store()), result, id_pat, pos_vars, (rk, pp), filt, None)
}

pub(super) fn bind_join_to(
    source: (&Graph, &sparq_core::store::TripleStore),
    result: Bindings,
    id_pat: &IdPattern,
    pos_vars: &[Option<Variable>; 3],
    key: (usize, usize),
    filt: Option<(usize, ScanCmp)>,
    sink: Option<&mut JoinSink>,
) -> Result<Bindings, String> {
    let mut remaining = usize::MAX;
    bind_join_inner::<false>(
        source,
        result,
        id_pat,
        pos_vars,
        key,
        filt,
        (&mut remaining, |_| true),
        sink,
    )
    .map(|result| result.expect("unbounded join cannot decline"))
}

/// The matches of `pattern`, or the first of them if there are more than `max`.
pub(super) fn scan_at_most<'a>(
    store: &'a sparq_core::store::TripleStore,
    pattern: &IdPattern,
    max: usize,
) -> sparq_core::store::Scan<'a> {
    use std::ops::ControlFlow::{Break, Continue};
    let (mut rows, mut perm) = (Vec::new(), sparq_core::store::Perm::Spo);
    let _ = store.scan_batches(pattern, None, |scan| {
        perm = scan.perm;
        rows.extend_from_slice(&scan.rows);
        if rows.len() > max {
            Break(())
        } else {
            Continue(())
        }
    });
    sparq_core::store::Scan {
        rows: rows.into(),
        perm,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bind_join_inner<const TRIAL: bool>(
    (graph, store): (&Graph, &sparq_core::store::TripleStore),
    mut result: Bindings,
    id_pat: &IdPattern,
    pos_vars: &[Option<Variable>; 3],
    (rk, pp): (usize, usize),
    filt: Option<(usize, ScanCmp)>,
    (remaining, needed): (&mut usize, impl Fn(&Variable) -> bool),
    sink: Option<&mut JoinSink>,
) -> Result<Option<Bindings>, String> {
    // Stale metadata must never split a key across runs. The input is owned,
    // so sorting it in place needs neither per-key postings nor a row index.
    let presorted = result
        .sorted_by
        .as_ref()
        .is_some_and(|sv| result.vars.get(rk) == Some(sv))
        && result.rows.is_sorted_by_key(|row| row[rk]);
    if !presorted {
        sort_bind_rows(&mut result.rows, rk);
    }

    // The pattern's NEW variable columns (every variable position except the join one;
    // the only shared variable is the join variable, so the rest are new).
    let mut new_positions: SmallVec<[usize; 2]> = (0..3)
        .filter(|&p| p != pp && pos_vars[p].is_some())
        .collect();
    let mut out_vars = result.vars;

    // A fixed-predicate probe adds at most one column. At the inline
    // boundary, omit a dead payload or replace a column after its last
    // use. The driver (including its key) stays intact during lookup.
    let mut reuse = None;
    if TRIAL && out_vars.len() == Row::new().inline_size() && new_positions.len() == 1 {
        if needed(pos_vars[new_positions[0]].as_ref().unwrap()) {
            reuse = out_vars.iter().position(|v| !needed(v));
        } else {
            new_positions.clear();
        }
    }
    for &p in &new_positions {
        let var = pos_vars[p].clone().unwrap();
        if let Some(slot) = reuse {
            out_vars[slot] = var;
        } else {
            out_vars.push(var);
        }
    }

    let mut batch: Option<sparq_core::store::Scan<'_>> = None;
    let mut col = id_pat.iter().flatten().count();
    let mut cursor = 0;
    let mut out_rows: Vec<Row> = Vec::new();
    let mut blocks = sink.map(|s| s.begin(stream_pipeline::Join::Bind, &out_vars));
    // The join key occupies one triple slot. Reuse the other two slots
    // across all matches, including runs that span multiple budget polls.
    let mut values = [NO_ID; 2];
    let new_vals = &mut values[..new_positions.len()];
    // Record filtered matches once under the original pattern key, across all runs.
    #[cfg(feature = "zk")]
    let mut zk_matched: Vec<[Id; 3]> = Vec::new();
    // An ordered trial can visit many small runs. Carry the expansion
    // counter across keys, retaining per-run checks for point scans and
    // joins with working-set limits or a residual filter.
    const POLL_INTERVAL: usize = 1024;
    let limited = budget::working_set_limited();
    let share_polls = TRIAL && filt.is_none() && !limited;
    let mut until_poll = 0;
    'probe: for (i, run) in result.rows.chunk_by(|a, b| a[rk] == b[rk]).enumerate() {
        let run_start = out_rows.len();
        if !share_polls || batch.is_none() || until_poll == 0 {
            if budget::exhausted(run_start) {
                break;
            }
            until_poll = POLL_INTERVAL;
        }
        // Bound the product without multiplying the two lengths. A trial
        // need not walk the rest of a skewed key to know it cannot fit.
        let max_matches = if TRIAL && filt.is_none() {
            *remaining / run.len()
        } else {
            usize::MAX
        };
        let val = run[0][rk];
        let scan = if let Some(source) = &batch {
            cursor += bind_seek(&source.rows[cursor..], col, val);
            let start = cursor;
            let same = |row: &[Id; 3]| {
                #[cfg(test)]
                bind_join_run_grouping::BATCH_COMPARISONS.with(|n| n.set(n.get() + 1));
                row[col] == val
            };
            if TRIAL {
                // Find the far boundary without walking a potentially
                // oversized key. A miss leaves the cursor at the next key.
                let rest = &source.rows[start..];
                if rest.first().is_some_and(same) {
                    let len = equal_run_len(rest, same);
                    if len > max_matches {
                        return Ok(None);
                    }
                    cursor += len;
                }
            } else {
                while cursor < source.rows.len() && same(&source.rows[cursor]) {
                    cursor += 1;
                }
            }
            sparq_core::store::Scan {
                rows: std::borrow::Cow::Borrowed(&source.rows[start..cursor]),
                perm: source.perm,
            }
        } else {
            let mut bound = *id_pat;
            bound[pp] = Some(val);
            // A compressed scan would decode every match of the key first.
            let bounded = TRIAL && store.is_compressed();
            let probe = if bounded {
                scan_at_most(store, &bound, max_matches)
            } else {
                store.scan(&bound)
            };
            #[cfg(test)]
            {
                bind_join_run_grouping::observe_scan(probe.perm);
            }
            if TRIAL && probe.rows.len() > max_matches {
                return Ok(None);
            }
            // Widen the first probe only if the constants still form a
            // prefix and the key is the next column.
            if i == 0
                && run.len() < result.rows.len()
                && !store.is_compressed()
                && matches!(probe.rows, std::borrow::Cow::Borrowed(_))
            {
                // A bound subject picks SPO. Fixing the predicate lets us
                // seek subjects within one range without reordering objects.
                // A pushed predicate equality fixes the same prefix but the
                // predicate still belongs in the output and the filter.
                let prefix = match (pp, *id_pat, filt) {
                    (0, [None, Some(_), _], _) if TRIAL => Some(*id_pat),
                    #[cfg(feature = "algebra-rewrite")]
                    (0, [None, None, None], Some((1, ScanCmp::Predicate(p)))) => {
                        Some([None, Some(p), None])
                    }
                    _ => None,
                };
                // The first key can be clean while later keys have changed.
                // Check each candidate before opening a wider range.
                if let Some(pattern) = prefix.filter(|pat| !store.has_pending(pat)) {
                    let source = store.scan_sorted(&pattern, pp);
                    let key = pattern.iter().flatten().count();
                    // A compact index may fall back to object order.
                    if source.perm.order()[key] == pp {
                        col = key;
                        batch = Some(source);
                    }
                }
                if batch.is_none() && !store.has_pending(id_pat) {
                    batch = store.scan_perm(id_pat, probe.perm);
                }
                #[cfg(test)]
                if let Some(source) = &batch {
                    bind_join_run_grouping::observe_scan(source.perm);
                }
                #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
                if !TRIAL && blocks.is_none() {
                    if let Some(rows) =
                        project_bind_batch(&result.rows, batch.as_ref(), pp, &new_positions, filt)
                    {
                        out_rows = rows;
                        break;
                    }
                }
            }
            probe
        };
        // Charge the complete run. A selective next leaf must not hide an
        // oversized intermediate from the trial. Rows that a filter can
        // still drop are charged one match at a time.
        if TRIAL {
            if filt.is_none() {
                *remaining -= scan.rows.len() * run.len();
            }
            // A miss has no rejected or emitted row to advance the counter.
            if scan.rows.is_empty() {
                until_poll -= 1;
                continue;
            }
        }
        // Without a test per match the size of the run is known. Refuse it
        // before it is expanded, not after. Blocks never hold the whole run.
        let exact = !TRIAL && filt.is_none();
        let product = run.len().saturating_mul(scan.rows.len());
        if limited && exact && blocks.is_none() && product > POLL_INTERVAL {
            budget::check_with_width(run_start.saturating_add(product), out_vars.len())?;
        }
        // Bound both dimensions of the product, even for a single key.
        for prow in scan.rows.iter() {
            let pspo = scan.to_spo(prow);
            if let Some((fpos, cmp)) = filt {
                if !cmp.test_id(graph, pspo[fpos]) {
                    continue;
                }
                if TRIAL {
                    let Some(rest) = remaining.checked_sub(run.len()) else {
                        return Ok(None);
                    };
                    *remaining = rest;
                }
            }
            #[cfg(feature = "zk")]
            if crate::zk::enabled() {
                zk_matched.push(pspo);
            }
            for (value, &pos) in new_vals.iter_mut().zip(&new_positions) {
                *value = pspo[pos];
            }
            let mut rest = run;
            while !rest.is_empty() {
                let mut take = rest.len().min(until_poll);
                if let Some(b) = &blocks {
                    take = take.min(b.room(out_rows.len()));
                }
                let (chunk, tail) = rest.split_at(take);
                #[cfg(test)]
                bind_join_run_grouping::EXPANDED.set(bind_join_run_grouping::EXPANDED.get() + chunk.len());
                if let Some(slot) = reuse {
                    out_rows.extend(chunk.iter().map(|row| {
                        let mut out = row.clone();
                        out[slot] = new_vals[0];
                        out
                    }));
                } else {
                    sjoin::bind_combine_rows(chunk, new_vals, &mut out_rows);
                }
                if blocks.as_mut().is_some_and(|b| b.full(&mut out_rows)) {
                    break 'probe;
                }
                until_poll -= chunk.len();
                if until_poll == 0 {
                    // Charge the rows so far if the run had no check of its own.
                    if limited && !exact {
                        budget::check_with_width(out_rows.len(), out_vars.len())?;
                    } else {
                        budget::check(run_start)?;
                    }
                    until_poll = POLL_INTERVAL;
                }
                rest = tail;
            }
        }
    }
    if let Some(mut blocks) = blocks {
        blocks.flush(&mut out_rows);
    }
    // The last run has no following poll. Charge the full intermediate
    // before a residual filter or another join can shrink it.
    budget::check_with_width(out_rows.len(), out_vars.len())?;
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        crate::zk::record_scan_ids(graph, id_pat, pos_vars, &zk_matched, true);
    }
    Ok(Some(Bindings::unsorted(out_vars, out_rows)))
}


pub(super) fn cross_product(left: Bindings, right: Bindings) -> Bindings {
    cross_product_ref(&left, &right)
}

// Borrow rows so the capped caller can reuse its RHS without cloning it.
pub(super) fn cross_product_ref(left: &Bindings, right: &Bindings) -> Bindings {
    let mut out_vars = left.vars.clone();
    out_vars.extend(right.vars.iter().cloned());
    let mut rows = Vec::with_capacity(budget::cap_alloc(left.rows.len().saturating_mul(right.rows.len())));
    budget::with_width(out_vars.len(), || {
        for l in &left.rows {
            // Coarse budget check once per left row.
            if budget::exhausted(rows.len()) {
                break;
            }
            for r in &right.rows {
                let mut row = l.clone();
                row.extend_from_slice(r);
                rows.push(row);
            }
        }
    });
    Bindings::unsorted(out_vars, rows)
}

/// Generic join used for Join of non-conjunctive sub-results. With fully-bound
/// shared columns it takes the fast path (merge if both are sorted on the join
/// var, else hash); when a shared column can be unbound (from OPTIONAL / UNION /
/// VALUES UNDEF), it falls back to a correct solution-compatibility nested loop.
pub(super) fn join_bindings(left: Bindings, right: Bindings) -> Bindings {
    join_bindings_to(left, right, None)
}

pub(super) fn join_bindings_to(
    left: Bindings,
    right: Bindings,
    sink: Option<&mut JoinSink>,
) -> Bindings {
    let (out_vars, shared, right_only) = join_layout(&left, &right);
    if shared.is_empty() {
        return cross_product(left, right);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let (mut left, mut right) = (left, right);
    #[cfg(not(target_arch = "wasm32"))]
    if shared.as_slice() == [(0, 0)] {
        if let Some(rows) = try_retain_merge(&mut left, &mut right) {
            budget::charge_intermediate(rows.len(), out_vars.len());
            return Bindings::new(out_vars, rows, left.sorted_by);
        }
    }
    // A single known column avoids an inner column loop on every input row.
    let bound = match shared.as_slice() {
        #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
        [(lc, rc)] => !any_unbound(&left.rows, &[*lc]) && !any_unbound(&right.rows, &[*rc]),
        _ => {
            let lcols: Vec<usize> = shared.iter().map(|&(lc, _)| lc).collect();
            let rcols: Vec<usize> = shared.iter().map(|&(_, rc)| rc).collect();
            !any_unbound(&left.rows, &lcols) && !any_unbound(&right.rows, &rcols)
        }
    };
    if bound {
        #[allow(unused_mut)]
        let mut sink = sink.filter(|s| s.admits(left.rows.len(), right.rows.len()));
        if let (Some(lv), Some(rv)) = (&left.sorted_by, &right.sorted_by) {
            if lv == rv && right.col(lv).is_some() {
                let jv = lv.clone();
                return merge_join_to(&left, &right, &jv, sink);
            }
        }
        // Both direct joins need a parallel-sized probe. Keep smaller
        // inputs on the serial hash path without entering either one.
        #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
        if left.rows.len().max(right.rows.len()) >= PAR_THRESHOLD {
            if let Some(out) = try_direct_join(&mut left, &mut right, &shared, sink.as_deref_mut()) {
                return out;
            }
        }
        return hash_join_to(&left, &right, true, sink);
    }
    let mut rows = Vec::new();
    // Look up the rows of the smaller side.
    let swap = left.rows.len() < right.rows.len();
    let (own, other) = if swap { (&left, &right) } else { (&right, &left) };
    let pairs = shared.iter().map(|&(lc, rc)| if swap { (lc, rc) } else { (rc, lc) });
    let mut keys = partial_keys::PartialKeys::new(&own.rows, pairs.collect());
    let mut found = Vec::new();
    let mut work = usize::MAX;
    for row in &other.rows {
        if work >= 4096 {
            work = 0;
            if budget::exhausted(rows.len()) {
                break;
            }
        }
        let listed = keys.find(row, &mut found);
        work += if listed { 1 + found.len() } else { own.rows.len() };
        for i in keys.matches(row, listed.then_some(&found)) {
            let (lrow, rrow) = if swap { (&own.rows[i], row) } else { (row, &own.rows[i]) };
            rows.push(merge_rows(lrow, rrow, &shared, &right_only));
        }
    }
    Bindings::unsorted(out_vars, rows)
}

/// Link build rows by their single bound key. Match the hash join's
/// choice of build side, output columns and probe-major order.
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn try_direct_join(
    left: &mut Bindings,
    right: &mut Bindings,
    shared: &[(usize, usize)],
    sink: Option<&mut JoinSink>,
) -> Option<Bindings> {
    use rayon::prelude::*;

    #[cfg(test)]
    indexed_probe_tests::TRIED_DIRECT.set(true);
    let [(lc, rc)] = *shared else { return None };
    let (build, probe, bk, pk) = if left.rows.len() <= right.rows.len() {
        (left, right, lc, rc)
    } else {
        (right, left, rc, lc)
    };
    let n = build.rows.len();
    if n < PAR_THRESHOLD {
        return try_key_filter(build, probe, pk);
    }
    if n > u32::MAX as usize || budget::evaluation_capacity_active() {
        return None;
    }
    // join_layout finds the first occurrence, but the hash join keys on
    // every matching build column, including repeated SERVICE variables.
    if build.vars[bk + 1..].contains(&build.vars[bk]) {
        return None;
    }

    // Limit direct addressing to eight u32 slots per build row.
    let (mut lo, mut hi) = (Id::MAX, 0);
    let mut narrow = probe.vars.len() <= Row::new().inline_size();
    for row in &build.rows {
        narrow &= row.len() <= Row::new().inline_size();
        lo = lo.min(row[bk]);
        hi = hi.max(row[bk]);
    }
    let span = ((hi - lo) as usize).checked_add(1)?;
    let sparse = span > n.saturating_mul(8);
    // Under a deadline the partitioned hash build runs serially after
    // tagging. For a much larger probe, hash just the ID to a row offset.
    if sparse && (!budget::active() || probe.rows.len() / 2 < n) {
        return None;
    }
    let slots = if sparse { 0 } else { span };
    let len = n.checked_add(slots)?;
    if budget::keep_ordinary_plan() {
        return None;
    }
    let interrupted = || Some(Bindings::unsorted(join_layout(build, probe).0, Vec::new()));
    let map_bytes = if sparse { n.saturating_mul(12) } else { 0 };
    budget::charge_scratch(
        len.saturating_mul(size_of::<u32>())
            .saturating_add(map_bytes),
    );
    if (sparse || budget::replanned()) && budget::exhausted(0) {
        return interrupted();
    }
    let mut by_id = FxHashMap::default();
    if sparse {
        by_id.try_reserve(n).ok()?;
    }
    let mut index = Vec::new();
    index.try_reserve_exact(len).ok()?;
    index.resize(len, u32::MAX);
    let (next, heads) = index.split_at_mut(n);
    // Prepend in reverse so even non-adjacent duplicates are visited
    // in build order. Every valid row offset is below the sentinel.
    let mut distinct = 0;
    for (i, row) in build.rows.iter().enumerate().rev() {
        let head = if sparse {
            if i.is_multiple_of(PROBE_BATCH) && budget::exhausted(0) {
                return interrupted();
            }
            by_id.entry(row[bk]).or_insert(u32::MAX)
        } else {
            &mut heads[(row[bk] - lo) as usize]
        };
        next[i] = std::mem::replace(head, i as u32);
        distinct += usize::from(next[i] == u32::MAX);
    }
    // Let the hash join fill final slots instead of repeatedly appending
    // worker-local vectors when many build rows share a key.
    if prefer_indexed_probe(n, distinct) {
        return None;
    }

    #[cfg(test)]
    wcoj_tests::DIRECT_SLOTS.set(heads.len());
    let (vars, _, cols) = join_layout(build, probe);
    let limits = budget::snapshot();
    let first = |row: &Row| {
        let key = row[pk];
        if sparse {
            by_id.get(&key).copied().unwrap_or(u32::MAX)
        } else if (lo..=hi).contains(&key) {
            heads[(key - lo) as usize]
        } else {
            u32::MAX
        }
    };
    // Poll by input position even on misses, without changing Rayon's
    // splits. Bound the copy per match by checking the actual build row
    // widths above and the probe columns appended by merge_rows.
    let lookup = |pos: usize, row: &Row| {
        if !narrow || pos.is_multiple_of(PROBE_BATCH) {
            #[cfg(test)]
            bind_join_run_grouping::observe_poll(0);
            limits.worker_check(0)?;
        }
        Ok(first(row))
    };
    let append = |rows: &mut Vec<Row>,
                  row: &Row,
                  mut i: u32,
                  mut blocks: Option<&mut stream_pipeline::Blocks>| {
        while i != u32::MAX {
            // One probe can match the entire build.
            if rows.len().is_multiple_of(PROBE_BATCH) {
                limits.worker_check(rows.len())?;
            }
            rows.push(merge_rows(&build.rows[i as usize], row, &[], &cols));
            if blocks.as_mut().is_some_and(|b| b.full(rows)) {
                return Ok(true);
            }
            i = next[i as usize];
        }
        Ok(false)
    };
    if let Some(sink) = sink.filter(|_| !budget::replanned()) {
        let mut blocks = sink.begin(stream_pipeline::Join::Hash, &vars);
        let mut rows = Vec::new();
        let find = |chunk: &[Row], start: usize, found: &mut Vec<(usize, u32)>| {
            found.extend(chunk.iter().enumerate().filter_map(|(i, row)| {
                let head = first(row);
                (head != u32::MAX).then_some((start + i, head))
            }));
        };
        blocks.probe(&probe.rows, find, |blocks, row, head| {
            append(&mut rows, row, head, Some(blocks)).unwrap_or_else(|cause| {
                budget::record_worker_failure(cause);
                true
            })
        });
        blocks.flush(&mut rows);
        return Some(Bindings::unsorted(vars, rows));
    }
    // With a unique build key each probe slot suffices for its output.
    // Mark misses with an empty row (matches always include the key).
    let rows = if distinct == n {
        let mut rows = std::mem::take(&mut probe.rows);
        let all_matched = rows
            .par_iter_mut()
            .with_min_len(2048)
            .enumerate()
            .map(|(pos, row)| {
                let i = lookup(pos, row)?;
                if i == u32::MAX {
                    row.clear();
                    Ok(false)
                } else {
                    *row = merge_rows(&build.rows[i as usize], row, &[], &cols);
                    Ok(true)
                }
            })
            .try_reduce(|| true, |a, b| Ok(a && b));
        all_matched.map(|all| compact_probe_rows(rows, all))
    } else {
        probe
            .rows
            .par_iter()
            .with_min_len(2048)
            .enumerate()
            .try_fold(Vec::new, |mut rows, (pos, row)| {
                append(&mut rows, row, lookup(pos, row)?, None)?;
                Ok(rows)
            })
            .try_reduce(Vec::new, |mut a, mut b| {
                a.append(&mut b);
                Ok(a)
            })
    };
    let rows = match rows {
        Ok(rows) => {
            budget::exhausted(rows.len());
            rows
        }
        Err(cause) => budget::failed_worker_rows(cause),
    };
    Some(Bindings::unsorted(vars, rows))
}

/// A small unique set of bound keys only filters the probe. Its IDs
/// can be far apart, so keep a set whose size depends on the key count.
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn try_key_filter(build: &Bindings, probe: &mut Bindings, key: usize) -> Option<Bindings> {
    use rayon::prelude::*;

    if build.vars.len() != 1
        || build.rows.is_empty()
        || build.rows.len() > PROBE_BATCH
        || probe.vars.len() > Row::new().inline_size()
        || probe.vars[key + 1..].contains(&probe.vars[key])
        || budget::evaluation_capacity_active()
        // Keep the serial hash probe when waiting for the sole worker
        // would prevent the caller from polling its budget.
        || (budget::active() && rayon::current_num_threads() == 1)
    {
        return None;
    }
    let keys: FxHashSet<_> = build.rows.iter().map(|row| row[0]).collect();
    if keys.len() != build.rows.len() || budget::keep_ordinary_plan() {
        return None;
    }

    // Put the key first as in the hash join. Moving it within the row
    // preserves the order of all remaining columns.
    let mut vars = std::mem::take(&mut probe.vars);
    vars[..=key].rotate_right(1);
    if budget::exhausted(0) {
        return Some(Bindings::unsorted(vars, Vec::new()));
    }
    let mut rows = std::mem::take(&mut probe.rows);
    let limits = budget::snapshot();
    let rows = rows
        .par_chunks_mut(PROBE_BATCH)
        .map(|chunk| {
            limits.worker_check(0)?;
            let mut all = true;
            for row in chunk {
                if keys.contains(&row[key]) {
                    row[..=key].rotate_right(1);
                } else {
                    row.clear();
                    all = false;
                }
            }
            Ok(all)
        })
        .try_reduce(|| true, |a, b| Ok(a && b))
        .map(|all| compact_probe_rows(rows, all))
        .unwrap_or_else(budget::failed_worker_rows);
    let rows = if budget::exhausted(rows.len()) {
        Vec::new()
    } else {
        rows
    };
    Some(Bindings::unsorted(vars, rows))
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn compact_probe_rows(mut rows: Vec<Row>, all_matched: bool) -> Vec<Row> {
    if !all_matched {
        rows.retain(|row| !row.is_empty());
    }
    trim_join_rows(rows)
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn can_project_scans() -> bool {
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return false;
    }
    !budget::evaluation_capacity_active() && !trace::enabled() && !budget::ordinary_plan_required()
}

/// Interleave independent lower bounds so a cache miss on one subject
/// need not stall the others. Keep clustered keys on the ordinary cursor.
#[cfg(all(
    feature = "dp-planner",
    feature = "algebra-rewrite",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn subject_starts(keys: &[Id], rows: &[[Id; 3]], mut len: usize) -> Option<[usize; 8]> {
    let keys: &[Id; 8] = keys.try_into().ok()?;
    debug_assert!(keys.is_sorted());
    if rows.get(len - 1)?[2] >= keys[7] {
        return None;
    }
    #[cfg(test)]
    indexed_probe_tests::GROUPED_SEEKS.set(true);
    // Sorted probes can share a walk over block ends. Fall back to
    // exponential search if the group spans too many blocks per key.
    const BLOCK: usize = 32;
    let limit = 4 * keys.len() * BLOCK;
    if len >= BLOCK && rows.get(limit - 1).is_none_or(|row| row[2] >= keys[7]) {
        #[cfg(test)]
        indexed_probe_tests::BLOCK_SEEKS.set(true);
        let mut start = 0;
        let mut starts = [0; 8];
        for i in 0..8 {
            while start + BLOCK < rows.len() && rows[start + BLOCK - 1][2] < keys[i] {
                start += BLOCK;
            }
            // Back up for a partial tail. Every extra row is below this key.
            starts[i] = start.min(rows.len() - BLOCK);
        }
        return Some(lower_bounds(keys, rows, starts, BLOCK));
    }
    // Grow only to cover this group. The last key advances the cursor
    // past at least half the window, even when every lookup misses.
    while len < rows.len() && rows[len - 1][2] < keys[7] {
        len *= 2;
    }
    Some(lower_bounds(keys, rows, [0; 8], len.min(rows.len())))
}

/// Refine equal-width, nonempty search intervals in the same sorted slice.
/// The queries themselves need not be ordered or distinct.
#[cfg(all(
    feature = "dp-planner",
    feature = "algebra-rewrite",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[inline(always)]
fn lower_bounds(
    keys: &[Id; 8],
    rows: &[[Id; 3]],
    mut starts: [usize; 8],
    mut len: usize,
) -> [usize; 8] {
    // Keep all intervals the same width. On an odd split the halves
    // overlap at the midpoint. Resolve the final element separately.
    // Avoid a data-dependent branch between consecutive probes.
    while len > 1 {
        let half = len / 2;
        for i in 0..8 {
            let mid = starts[i] + half;
            starts[i] = std::hint::select_unpredictable(rows[mid][2] < keys[i], mid, starts[i]);
        }
        len -= half;
    }
    for i in 0..8 {
        starts[i] += usize::from(rows[starts[i]][2] < keys[i]);
    }
    starts
}

/// Test a group of sorted probes against a subject-ordered anchor. Return
/// misses too so the caller can charge each probe to the query budget.
/// Keep the last lower bound for ties across groups. On decline neither
/// cursor moves.
#[cfg(all(
    feature = "dp-planner",
    feature = "algebra-rewrite",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[inline]
pub(super) fn sparse_subjects<'a>(
    probes: &mut &'a [[Id; 3]],
    subjects: &mut &'a [[Id; 3]],
) -> Option<impl Iterator<Item = (&'a [Id; 3], bool)>> {
    let (group, tail) = probes.split_first_chunk::<8>()?;
    let keys = group.map(|row| row[1]);
    let anchor = *subjects;
    let starts = subject_starts(&keys, anchor, keys.len() * BIND_PROBE_COST)?;
    *probes = tail;
    *subjects = &anchor[starts[7]..];
    Some(
        group
            .iter()
            .zip(starts)
            .map(move |(row, i)| (row, anchor.get(i).is_some_and(|r| r[2] == row[1]))),
    )
}

/// With just one shared column, first on each side, a unique key-only
/// input can only remove rows from its partner. Keep matching rows in
/// place, including duplicates, in their original merge order.
#[cfg(not(target_arch = "wasm32"))]
fn try_retain_merge(left: &mut Bindings, right: &mut Bindings) -> Option<Vec<Row>> {
    let (keys, data) = if left.vars.len() == 1 {
        (left, right)
    } else {
        (right, left)
    };
    if keys.vars.len() != 1
        || keys.sorted_by.as_ref() != keys.vars.first()
        || data.sorted_by != keys.sorted_by
    {
        return None;
    }

    let mut keys = keys.rows.as_slice();
    // A small input ending before the middle key lets the ordinary merge
    // stop early. Don't scan the whole key side for uniqueness first.
    let mid = keys.len() / 2;
    if data.rows.len() < mid && data.rows.last()?[0] < keys[mid][0] {
        return None;
    }

    // With a cap the ordinary merge can also stop when the keys run
    // out. Retaining rows would still walk the long tail of the data.
    let mid = data.rows.len() / 2;
    if budget::working_set_limited() && keys.len() < mid && keys.last()?[0] < data.rows[mid][0] {
        return None;
    }

    // Verify the order before mutating anything. NO_ID sorts first
    // and requires the compatibility join.
    if keys.first()?[0] == NO_ID
        || data.rows.first()?[0] == NO_ID
        || !keys.is_sorted_by(|a, b| {
            #[cfg(test)]
            wcoj_tests::CHECKED_UNIQUENESS.set(true);
            a[0] < b[0]
        })
        || !data.rows.is_sorted_by_key(|r| r[0])
        || budget::keep_ordinary_plan()
    {
        return None;
    }

    // Both cursors count towards the next poll, even across long gaps.
    let mut steps = 0usize;
    let mut rows = std::mem::take(&mut data.rows);
    rows.retain(|row| {
        while let Some(key) = keys.first() {
            if steps.is_multiple_of(4096) && budget::exhausted(0) {
                keys = &[];
                break;
            }
            steps += 1;
            match key[0].cmp(&row[0]) {
                Ordering::Less => keys = &keys[1..],
                Ordering::Equal => return true,
                Ordering::Greater => return false,
            }
        }
        false
    });
    Some(trim_join_rows(rows))
}

/// Avoid retaining a large input allocation behind a selective join.
#[cfg(not(target_arch = "wasm32"))]
fn trim_join_rows(mut rows: Vec<Row>) -> Vec<Row> {
    if rows.len() < rows.capacity() / 2 {
        rows.shrink_to_fit();
    }
    rows
}

#[cfg(all(test, feature = "parallel"))]
pub(super) mod indexed_probe_tests {
    use super::*;
    use crate::QueryBudget;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn only_unique_hash_probes_request_a_retry() {
        let probe = Bindings::unsorted(
            vec![Variable::new("k").unwrap()],
            vec![Row::from_slice(&[1]); PROBE_BATCH],
        );
        let limit = QueryBudget {
            max_rows: Some(10),
            ..Default::default()
        };
        for (keys, unique) in [([1, 1], false), ([1, 2], true), ([2, 1], true)] {
            let build = Bindings::unsorted(
                probe.vars.clone(),
                keys.iter().map(|k| Row::from_slice(&[*k])).collect(),
            );
            budget::RESTARTS.set(0);
            budget::with_query_budget(&limit, crate::EbvSemantics::Rec2013, true, || {
                BATCHED_PROBE.take();
                hash_join_with_parallelism(&build, &probe, true);
                assert_eq!(BATCHED_PROBE.take(), unique && budget::RESTARTS.get() == 0);
                assert!(budget::failure().is_some());
            });
            assert_eq!(budget::RESTARTS.take(), usize::from(unique));
        }
    }

    fn pool(threads: usize) -> rayon::ThreadPool {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
    }

    thread_local! {
        #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
        pub(super) static GROUPED_SEEKS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
        pub(super) static BLOCK_SEEKS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static INDEXED_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static INDEXED_BUILD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static BUILD_TABLES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        #[cfg(not(target_arch = "wasm32"))]
        pub(in crate::exec) static BATCHED_PROBE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        #[cfg(not(target_arch = "wasm32"))]
        pub(super) static TRIED_DIRECT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn repeated_key(n: usize) -> Bindings {
        Bindings::unsorted(
            vec![Variable::new("k").unwrap()],
            vec![Row::from_slice(&[1]); n],
        )
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn assert_probe_matches_serial(
        build: &Bindings,
        probe: &Bindings,
        limits: &QueryBudget,
        batched: bool,
    ) {
        let expected = hash_join_with_parallelism(build, probe, false);
        assert!(!expected.rows.is_empty());
        budget::with_budget(limits, || {
            BATCHED_PROBE.set(false);
            let actual = hash_join_ref(probe, build);
            assert_eq!(BATCHED_PROBE.get(), batched);
            assert_eq!(budget::failure(), None);
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.sorted_by, expected.sorted_by);
            assert_eq!(actual.rows, expected.rows);
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn sparse_unique_probe_keeps_parallel_row_splitting() {
        let vars = |a, b| ["k", a, b].map(|v| Variable::new(v).unwrap()).to_vec();
        let build = Bindings::unsorted(
            vars("a", "b"),
            (1..=PROBE_BATCH as Id)
                .map(|k| Row::from_slice(&[k, k + 1, k + 2]))
                .collect(),
        );
        let timed = QueryBudget {
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
            ..Default::default()
        };
        // A three-column chain feeds a join on the leading key. Most
        // probes miss, but repeated hits must retain both payloads in order.
        for (n, workers, batched) in [
            (PAR_THRESHOLD - 1, 2, true),
            (PAR_THRESHOLD, 1, true),
            (PAR_THRESHOLD, 2, false),
            (3 * PAR_THRESHOLD, 2, false),
        ] {
            let probe = Bindings::unsorted(
                vars("x", "y"),
                (1..=n as Id)
                    .map(|i| Row::from_slice(&[i % (PAR_THRESHOLD as Id / 2), i, i + 1]))
                    .collect(),
            );
            pool(workers).install(|| assert_probe_matches_serial(&build, &probe, &timed, batched));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn unique_probe_batches_match_serial_and_decline_unbounded_work() {
        let timed = QueryBudget {
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
            ..Default::default()
        };
        let mut capped = timed.clone();
        capped.max_rows = Some(PAR_THRESHOLD);
        let mut strict = timed.clone();
        strict.strict_numeric_capacity = true;
        let vars = |names: &str| {
            names
                .split_whitespace()
                .map(|v| Variable::new(v).unwrap())
                .collect()
        };
        pool(2).install(|| {
            for (n, duplicate, wide, limits, batched) in [
                (PROBE_BATCH - 1, false, false, &timed, false),
                (PROBE_BATCH, false, false, &timed, true),
                (PAR_THRESHOLD - 1, false, false, &timed, true),
                (PAR_THRESHOLD + 1, false, false, &timed, false),
                (PAR_THRESHOLD, true, false, &timed, false),
                (PROBE_BATCH, false, true, &timed, false),
                (PROBE_BATCH, false, false, &capped, false),
                (PROBE_BATCH, false, false, &strict, false),
                (PROBE_BATCH, false, false, &QueryBudget::unlimited(), false),
            ] {
                let build = Bindings::unsorted(
                    vars("a k b"),
                    (1..=17)
                        .map(|i| {
                            let k = if duplicate && i == 17 { 1 } else { i };
                            Row::from_slice(&[i, k, i + 1])
                        })
                        .collect(),
                );
                // Repeated hits, misses and a spilled output row with the
                // shared variable in different columns on the two sides.
                let mut probe = Bindings::unsorted(
                    vars(if wide { "x y k z w" } else { "x y k" }),
                    (0..n as Id)
                        .map(|i| {
                            Row::from_slice(&[i, i + 1, i % 29, 3, 4][..if wide { 5 } else { 3 }])
                        })
                        .collect(),
                );
                if n == PAR_THRESHOLD - 1 {
                    // A composite key in the opposite column order.
                    probe.vars[0] = build.vars[2].clone();
                    for row in &mut probe.rows {
                        row[0] = row[2] + 1;
                    }
                }
                assert_probe_matches_serial(&build, &probe, limits, batched);
            }
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn ordered_id_build_skips_postings_only_for_unique_serial_probes() {
        let active = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(false)));
        let capped = QueryBudget {
            max_rows: Some(2 * PAR_THRESHOLD),
            ..active.clone()
        };
        let n = PROBE_BATCH;
        let vars = |names: [&str; 2]| names.map(|v| Variable::new(v).unwrap()).to_vec();
        for (len, reverse, duplicate, composite, limits, compact) in [
            (n, false, false, false, &active, true),
            (3 * n, true, false, false, &active, true),
            (3 * n, false, true, false, &active, false),
            (3 * n, false, false, true, &active, false),
            (3 * n, false, false, false, &capped, false),
            (n - 1, false, false, false, &active, false),
            (PAR_THRESHOLD, false, false, false, &active, false),
        ] {
            // The final key may duplicate its predecessor. Probe both
            // extremes repeatedly with misses and a different column order.
            let mut build = Bindings::unsorted(
                vars(["v", "k"]),
                (0..n.min(len) as Id)
                    .map(|i| Row::from_slice(&[i + 1, i * 65537]))
                    .collect(),
            );
            let last = build.rows.len() - 1;
            let high = if duplicate {
                build.rows[last - 1][1]
            } else {
                Id::MAX
            };
            build.rows[last][1] = high;
            let keys = [high, NO_ID, 65537, 7];
            let probe = Bindings::unsorted(
                vars(["k", if composite { "v" } else { "p" }]),
                (0..len)
                    .rev()
                    .map(|i| Row::from_slice(&[keys[i % keys.len()], i as Id + 1]))
                    .collect(),
            );
            let (l, r) = if reverse {
                (probe, build)
            } else {
                (build, probe)
            };
            let expected = hash_join_with_parallelism(&l, &r, false);
            BUILD_TABLES.set(0);
            let actual = budget::with_budget(limits, || hash_join_ref(&l, &r));
            assert_eq!(BUILD_TABLES.take() == 0, compact);
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.sorted_by, expected.sorted_by);
            assert_eq!(actual.rows, expected.rows);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn unique_probe_batches_discard_rows_at_final_check() {
        use crate::{BudgetExceeded, QueryFailure};

        pool(1).install(|| {
            for n in [3 * PROBE_BATCH, PAR_THRESHOLD] {
                let mut probe = repeated_key(n);
                probe.rows.last_mut().unwrap()[0] = 2;
                let mut build = repeated_key(1);
                build.rows[0][0] = 2;
                // Cancellation after the sole match must discard it.
                bind_join_run_grouping::cancel_at(1..2, 0, |limits| {
                    budget::with_budget(limits, || {
                        let joined = hash_join_ref(&build, &probe);
                        assert_eq!(
                            budget::failure(),
                            Some(QueryFailure::Budget(BudgetExceeded::Cancelled))
                        );
                        assert!(joined.rows.is_empty());
                    });
                });
                let expired = QueryBudget {
                    deadline: Some(std::time::Instant::now()),
                    ..Default::default()
                };
                budget::with_budget(&expired, || {
                    assert!(hash_join_ref(&build, &probe).rows.is_empty());
                    assert_eq!(
                        budget::failure(),
                        Some(QueryFailure::Budget(BudgetExceeded::Deadline))
                    );
                });
            }
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn serial_chain_probes_skip_direct_join_dispatch() {
        let workers = pool(2);
        let live = QueryBudget::cancelled_by(Arc::default());
        // A projected chain probes a small unique build on its last column.
        // Include a key-only build at the parallel boundary as a positive control.
        for (width, len, direct) in [(4, 44_733, false), (1, 49_999, false), (1, 50_000, true)] {
            let vars = ["k", "a", "b", "c"].map(|v| Variable::new(v).unwrap());
            let build = Bindings::unsorted(
                vars[..width].to_vec(),
                (1..=229)
                    .map(|k| Row::from_slice(&[k, 2, 3, 4][..width]))
                    .collect(),
            );
            let probe = Bindings::unsorted(
                ["x", "y", "k"].map(|v| Variable::new(v).unwrap()).to_vec(),
                (1..=len)
                    .map(|i| Row::from_slice(&[i, 5, 1 + i % 20_000]))
                    .collect(),
            );
            let expected = hash_join_with_parallelism(&build, &probe, false);
            let actual = workers.install(|| {
                budget::with_budget(&live, || {
                    TRIED_DIRECT.set(false);
                    BATCHED_PROBE.set(false);
                    let out = join_bindings(build, probe);
                    assert_eq!(TRIED_DIRECT.get(), direct);
                    assert_eq!(BATCHED_PROBE.get(), !direct);
                    out
                })
            });
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.rows, expected.rows);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn direct_join_filters_large_probes_with_small_key_sets() {
        let workers = pool(2);
        let n = PAR_THRESHOLD;
        let keys = [7, Id::MAX, 8];
        let large: Vec<_> = (1..=(PROBE_BATCH + 1) as Id).collect();
        let live = QueryBudget::cancelled_by(Arc::default());
        let capped = QueryBudget {
            max_rows: Some(2 * n),
            ..live.clone()
        };
        // Vary the key order and density. A repeated build key must still
        // multiply every matching probe, even when the repeats are separated.
        for (ids, len, width, misses, limits, reuse) in [
            (&keys[..], n, 3, false, &live, true),
            (&keys, n + 1, 4, true, &live, true),
            (&[7, 10, 7], n, 3, false, &live, false),
            (&large, n, 3, true, &live, false),
            (&[], n, 3, true, &live, false),
            (&keys, n - 1, 3, false, &live, false),
            (&keys, n, 5, false, &live, false),
            (&keys, n, 2, false, &live, false), // repeated probe column
            (&keys, n, 3, true, &capped, false),
        ] {
            for reverse in [false, true] {
                let mut vars = ["a", "k", "b", "c", "d"].map(|v| Variable::new(v).unwrap());
                let key = vars[1].clone();
                if width == 2 {
                    vars[0] = key.clone();
                } else if reverse {
                    vars.swap(1, 2);
                }
                let build = Bindings::unsorted(
                    vec![key],
                    ids.iter().map(|&id| Row::from_slice(&[id])).collect(),
                );
                let probe = Bindings::unsorted(
                    vars[..width].to_vec(),
                    (0..len)
                        .rev()
                        .map(|i| {
                            let k = if misses && i % 4 == 0 {
                                [1, 9, Id::MAX - 1][i % 3]
                            } else {
                                keys[i % 3]
                            };
                            let mut cells = [i as Id + 1, k, 3, 4, 5];
                            if reverse && width != 2 {
                                cells.swap(1, 2);
                            }
                            Row::from_slice(&cells[..width])
                        })
                        .collect(),
                );
                let ptr = probe.rows.as_ptr();
                let (l, r) = if reverse {
                    (probe, build)
                } else {
                    (build, probe)
                };
                let expected = hash_join_with_parallelism(&l, &r, false);
                let actual =
                    workers.install(|| budget::with_budget(limits, || join_bindings(l, r)));
                assert_eq!(actual.vars, expected.vars);
                assert_eq!(actual.sorted_by, expected.sorted_by);
                assert!(actual.rows == expected.rows);
                assert_eq!(actual.rows.as_ptr() == ptr, reuse);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn direct_join_charges_dense_and_sparse_indexes_before_probing() {
        use crate::{BudgetExceeded, EbvSemantics, QueryFailure};

        let n = PAR_THRESHOLD;
        let key = Variable::new("k").unwrap();
        let side = |rows| Bindings::unsorted(vec![key.clone()], rows);
        for (stride, bytes) in [(1, n * 8), (10, n * 16)] {
            let build = || {
                side(
                    (0..n as Id)
                        .map(|i| Row::from_slice(&[1 + i * stride]))
                        .collect(),
                )
            };
            let probe = || {
                let mut rows = vec![Row::from_slice(&[Id::MAX]); n * 2];
                rows[0][0] = 1;
                side(rows)
            };
            let expected = hash_join_with_parallelism(&build(), &probe(), false);
            assert_eq!(expected.rows.len(), 1);
            for cap in [bytes - 1, bytes] {
                let limit = QueryBudget {
                    max_bytes: Some(cap),
                    ..Default::default()
                };
                budget::RESTARTS.set(0);
                budget::with_query_budget(&limit, EbvSemantics::Rec2013, true, || {
                    let out = try_direct_join(&mut build(), &mut probe(), &[(0, 0)], None);
                    if budget::RESTARTS.get() > 0 {
                        assert!(out.is_none());
                    } else if cap == bytes {
                        assert_eq!(out.unwrap().rows, expected.rows);
                    } else {
                        assert!(out.unwrap().rows.is_empty());
                        assert_eq!(
                            budget::failure(),
                            Some(QueryFailure::Budget(BudgetExceeded::Bytes))
                        );
                    }
                });
                assert_eq!(budget::RESTARTS.take(), usize::from(cap < bytes));
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn declined_direct_joins_leave_the_plan_unchanged() {
        pool(2).install(|| {
            let key = Variable::new("k").unwrap();
            let n = PAR_THRESHOLD;
            let limit = QueryBudget {
                max_rows: Some(n),
                ..Default::default()
            };
            let mut probe = Bindings::unsorted(vec![key.clone()], vec![Row::from_slice(&[1]); n]);
            for (width, len) in [(1, 2), (2, n), (1, n)] {
                let mut rows = vec![Row::from_slice(&[1, 1][..width]); len];
                if len == n {
                    rows[0][0] = Id::MAX;
                }
                let mut build = Bindings::unsorted(vec![key.clone(); width], rows);
                budget::with_query_budget(&limit, crate::EbvSemantics::Rec2013, true, || {
                    assert!(try_direct_join(&mut build, &mut probe, &[(0, 0)], None).is_none());
                    assert!(!budget::replanned());
                });
            }
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn direct_join_sparse_heads_preserve_hash_order_and_decline_limits() {
        let n = PAR_THRESHOLD;
        let live = QueryBudget::cancelled_by(Arc::default());
        let capped = QueryBudget {
            max_rows: Some(4 * n),
            ..live.clone()
        };
        let strict = QueryBudget {
            strict_numeric_capacity: true,
            ..live.clone()
        };
        let key = |i: usize| if i == 0 { Id::MAX } else { i as Id * 37 };
        let vars = |names: [&str; 3]| names.map(|s| Variable::new(s).unwrap()).to_vec();
        for (len, duplicate, reverse, limits, eligible) in [
            (2 * n, false, false, &live, true),
            (2 * n + 1, true, true, &live, true),
            (2 * n - 1, true, false, &live, false),
            (2 * n, false, true, &capped, false),
            (2 * n, true, false, &strict, false),
            (2 * n, false, false, &QueryBudget::unlimited(), false),
        ] {
            // Interleave duplicate build keys and probe the same key
            // repeatedly, with misses inside and outside the stored range.
            let build = Bindings::unsorted(
                vars(["a", "k", "b"]),
                (0..n)
                    .map(|i| {
                        let k = key(if duplicate { i % (n / 4) } else { i });
                        Row::from_slice(&[i as Id + 1, k, 7])
                    })
                    .collect(),
            );
            let probe = Bindings::unsorted(
                vars(["x", "y", "k"]),
                (0..len)
                    .rev()
                    .map(|i| {
                        let k = match i % 5 {
                            1 => 1,
                            2 => Id::MAX - 1,
                            _ => key(i % n),
                        };
                        Row::from_slice(&[9, i as Id + 1, k])
                    })
                    .collect(),
            );
            let (mut l, mut r) = if reverse {
                (probe, build)
            } else {
                (build, probe)
            };
            let expected = hash_join_with_parallelism(&l, &r, false);
            let (_, shared, _) = join_layout(&l, &r);
            let actual = budget::with_budget(limits, || {
                let out = try_direct_join(&mut l, &mut r, &shared, None);
                assert_eq!(out.is_some(), eligible);
                out.unwrap_or_else(|| join_bindings(l, r))
            });
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.sorted_by, expected.sorted_by);
            assert!(actual.rows == expected.rows);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn assert_interrupted_join(build: &mut Bindings, probe: &mut Bindings, limits: &QueryBudget) {
        use crate::{BudgetExceeded, QueryFailure};

        budget::with_budget(limits, || {
            let out = try_direct_join(build, probe, &[(0, 0)], None).unwrap();
            assert!(out.rows.is_empty());
            assert_eq!(
                budget::failure(),
                Some(QueryFailure::Budget(BudgetExceeded::Cancelled))
            );
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn direct_join_batches_misses_only_for_narrow_rows() {
        pool(1).install(|| {
            let n = PAR_THRESHOLD;
            let batches = n.div_ceil(PROBE_BATCH);
            let side = |names: &[&str], id| {
                Bindings::unsorted(
                    names.iter().map(|&v| Variable::new(v).unwrap()).collect(),
                    vec![Row::from_slice(&[id; 5][..names.len()]); n],
                )
            };
            for (bw, pw, narrow) in [(4, 3, true), (5, 1, false), (1, 5, false)] {
                for duplicate in [false, true] {
                    // Only the last probe hits. Allow one extra poll for
                    // the first output from a duplicate posting.
                    for skip in [batches - 1, batches + 1] {
                        let mut build = side(&["k", "a", "b", "c", "d"][..bw], 1);
                        for (i, row) in build.rows.iter_mut().enumerate().skip(1) {
                            row[0] = i as Id + 1;
                        }
                        if duplicate {
                            build.rows[n - 1][0] = 1;
                        }
                        let mut probe = side(&["k", "x", "y", "z", "w"][..pw], Id::MAX);
                        probe.rows[n - 1][0] = 1;
                        let expected = hash_join_with_parallelism(&build, &probe, false);
                        bind_join_run_grouping::cancel_at(0..1, skip, |limits| {
                            budget::with_budget(limits, || {
                                let out =
                                    try_direct_join(&mut build, &mut probe, &[(0, 0)], None).unwrap();
                                if narrow && skip > batches {
                                    budget::check(out.rows.len()).unwrap();
                                    assert_eq!(out.vars, expected.vars);
                                    assert_eq!(out.rows, expected.rows);
                                } else {
                                    assert!(out.rows.is_empty());
                                    assert_eq!(
                                        budget::check(0).unwrap_err(),
                                        "query budget exceeded (cancelled)"
                                    );
                                }
                            });
                        });
                    }
                }
            }
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn direct_join_sparse_heads_poll_during_build_and_hot_posting() {
        pool(1).install(|| {
            let mut build = repeated_key(PAR_THRESHOLD);
            build.rows[0][0] = Id::MAX;
            let mut probe = repeated_key(2 * PAR_THRESHOLD);
            probe.rows.fill(Row::from_slice(&[2]));
            probe.rows.last_mut().unwrap()[0] = 1;
            for skip in [0, 3] {
                bind_join_run_grouping::cancel_at(0..1, skip, |limits| {
                    assert_interrupted_join(&mut build, &mut probe, limits);
                });
            }
            // Only the last probe matches. Skip the lookup batches and the
            // first posting poll so only a check within the posting can fire.
            budget::with_worker_pulse(probe.rows.len().div_ceil(PROBE_BATCH) + 1, |limits| {
                assert_interrupted_join(&mut build, &mut probe, limits);
            });
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn direct_join_key_filter_polls_on_misses() {
        pool(2).install(|| {
            let mut build = repeated_key(1);
            build.rows[0][0] = 2;
            let mut probe = repeated_key(PAR_THRESHOLD);
            // Cancel on the second batch. The flag clears before the exit check.
            budget::with_worker_pulse(1, |limits| {
                assert_interrupted_join(&mut build, &mut probe, limits);
            });
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn direct_join_yields_to_eligible_indexed_probe() {
        let free = QueryBudget::unlimited();
        let cancellable = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(false)));
        // Gaps make the key span wider than the distinct count. Cycle the
        // payloads across keys so build order within each posting matters.
        let side = |name: &str, keys: Id| {
            Bindings::unsorted(
                vec![Variable::new(name).unwrap(), Variable::new("k").unwrap()],
                (1..=65_536)
                    .map(|i| Row::from_slice(&[i, 2 * (i % keys) + 1]))
                    .collect(),
            )
        };
        for (keys, workers, limits, indexed) in [
            (2_048, 4, &free, true),
            (16_384, 2, &free, true),
            (16_385, 2, &free, false),
            (16_384, 1, &free, false),
            (16_384, 2, &cancellable, false),
        ] {
            let build = side("a", keys);
            let probe = side("b", 16_384);
            let expected = hash_join_with_parallelism(&build, &probe, false);
            pool(workers).install(|| {
                budget::with_budget(limits, || {
                    INDEXED_PROBES.set(0);
                    wcoj_tests::DIRECT_SLOTS.set(0);
                    let actual = join_bindings(build, probe);
                    assert_eq!(INDEXED_PROBES.get(), usize::from(indexed));
                    assert_eq!(wcoj_tests::DIRECT_SLOTS.get() == 0, indexed);
                    assert_eq!(actual.vars, expected.vars);
                    assert_eq!(actual.rows, expected.rows);
                });
            });
        }
    }

    #[cfg(all(
        feature = "dp-planner",
        feature = "algebra-rewrite",
        not(target_arch = "wasm32")
    ))]
    #[test]
    fn sorted_probe_blocks_preserve_first_matches_and_decline_wide_gaps() {
        // Equal subjects straddle block ends. The last block can overlap
        // its predecessor, including when the final probe misses.
        let rows: Vec<_> = (0..4099).map(|i| [1, i, 2 * (i / 5)]).collect();
        let check = |n: usize, keys: [Id; 8], blocked| {
            let rows = &rows[..n];
            BLOCK_SEEKS.take();
            let starts = subject_starts(&keys, rows, 64).unwrap();
            assert_eq!(BLOCK_SEEKS.take(), blocked, "{n} {keys:?}");
            assert_eq!(starts, keys.map(|key| bind_seek(rows, 2, key)));
        };
        let boundary = rows[1023][2];
        for last in [boundary, boundary + 1, Id::MAX] {
            let keys = [0, 12, 12, 13, 24, 25, 38, last];
            check(rows.len(), keys, last == boundary);
        }
        let mut seed = 93_u64;
        for n in 65..1024 {
            let mut keys = [0; 8];
            for key in &mut keys {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                *key = (seed >> 32) as Id % (rows[n - 1][2] + 3);
            }
            keys.sort_unstable();
            keys[7] = keys[7].max(rows[63][2] + 1);
            check(n, keys, true);
        }
    }

    #[cfg(all(
        feature = "dp-planner",
        feature = "algebra-rewrite",
        not(feature = "yannakakis"),
        not(target_arch = "wasm32")
    ))]
    #[test]
    fn sparse_predicate_batches_keep_ties_and_decline_clusters() {
        use sparq_core::store::Perm;
        let mut ttl = String::from("@prefix : <urn:> .");
        for i in 0..1100 {
            // Keep the all-variable lookup above the bind crossover.
            ttl.push_str(&format!(" :s{i} a :T ; :pad 0,1,2,3,4,5,6,7 ."));
            if i % 100 == 0 {
                ttl.push_str(&format!(" :s{i} :spread 1 . :x{i} :miss 1 ."));
            }
            if i < 8 {
                ttl.push_str(&format!(" :s{i} :cluster 1 ."));
            }
        }
        // The eighth and ninth probes have the same subject.
        ttl.push_str(" :s700 :spread 2 . :outside :spread 3 .");
        let graph = Graph::load_str(&ttl, "trig").unwrap();
        let general = QueryBudget {
            strict_numeric_capacity: true,
            ..Default::default()
        };
        for (predicate, len, grouped) in [
            ("spread", 12, true),
            ("miss", 0, true),
            ("cluster", 8, false),
        ] {
            for projection in ["?s", "?v ?s ?p"] {
                let query = crate::PreparedQuery::parse_source(&format!(
                    "PREFIX : <urn:> SELECT {projection} WHERE {{ ?s a :T . ?s ?p ?v FILTER(?p = :{predicate}) }}"
                )).unwrap();
                let expected = crate::query_prepared_with_budget(&graph, &query, &general).unwrap();
                GROUPED_SEEKS.take();
                let actual = crate::query_prepared(&graph, &query).unwrap();
                assert_eq!(
                    GROUPED_SEEKS.take(),
                    grouped && graph.store().has_perm(Perm::Pso),
                    "{predicate} {projection}"
                );
                assert_eq!(actual.vars, expected.vars);
                assert_eq!(actual.len(), len);
                assert_eq!(actual.rows, expected.rows);
            }
        }
    }

    #[test]
    fn parallel_hash_probe_checks_limits_on_combined_rows() {
        use crate::{BudgetExceeded, QueryFailure};

        let build = repeated_key(1);
        let probe = repeated_key(PAR_THRESHOLD);
        // The join stops at the first cap that its rows pass, like the
        // serial probe, and gives no rows.
        pool(1).install(|| {
            for (max_rows, cells, cause) in [
                (96, 64, BudgetExceeded::Bytes),
                (PAR_THRESHOLD, 64, BudgetExceeded::Bytes),
                (64, PAR_THRESHOLD, BudgetExceeded::Rows),
            ] {
                let limits = QueryBudget {
                    max_rows: Some(max_rows),
                    max_bytes: Some(cells * budget::BYTES_PER_ID),
                    ..Default::default()
                };
                budget::with_budget(&limits, || {
                    let joined = hash_join_ref(&build, &probe);
                    assert_eq!(budget::failure(), Some(QueryFailure::Budget(cause)));
                    assert!(joined.rows.is_empty());
                });
            }
        });
    }

    #[test]
    fn select_uses_indexed_probe_and_parallel_projection() {
        let graph = Graph::load_str("", "turtle").unwrap();
        // The product probes a repeated key. OFFSET keeps the final answer
        // small without limiting either the probe or the projection.
        let query = format!(
            "SELECT ?v ?b WHERE {{
                VALUES ?k {{ {} }} VALUES ?v {{ {} }}
                VALUES (?k ?b) {{ (1 2) (1 3) (1 4) (1 5) }}
            }} OFFSET 262140",
            "1 ".repeat(256),
            (0..256).map(|v| format!(" {v}")).collect::<String>()
        );
        let run = |workers| {
            pool(workers).install(|| {
                INDEXED_PROBES.set(0);
                PARALLEL_PROJECTS.set(0);
                let answer = crate::query(&graph, &query).unwrap();
                assert_eq!(INDEXED_PROBES.get(), usize::from(workers > 1));
                assert_eq!(PARALLEL_PROJECTS.get(), usize::from(workers > 1));
                assert_eq!(answer.rows.len(), 4);
                answer.rows
            })
        };
        assert_eq!(run(2), run(1));
    }

    fn serial(
        build: &[Row],
        probe: &[Row],
        keys: &sjoin::JoinKeys,
        tables: &[sjoin::JoinTable],
    ) -> Vec<Row> {
        let mut rows = Vec::new();
        sjoin::hash_probe_serial(
            probe,
            keys,
            build,
            tables,
            &keys.right_only,
            &sjoin::NoBudget,
            &mut rows,
        );
        rows
    }

    #[test]
    fn partitioned_build_preserves_postings_and_serial_probe_order() {
        let block = usize::from(u16::MAX) + 1;
        pool(3).install(|| {
            // All rows in one partition, uneven keys, and a spilled composite key.
            // Repeat the first row's key across block boundaries and in the tail.
            for (n, period, width) in [
                (PAR_THRESHOLD, 1, 1),
                (block + 1, 257, 1),
                (2 * block + 7, 101, 2),
                (block + 13, 37, 3),
            ] {
                let build: Vec<_> = (0..n)
                    .map(|i| {
                        let k = (i % block % period) as Id;
                        Row::from_slice(&[k, Id::MAX - k / 2, i as Id % 3, i as Id])
                    })
                    .collect();
                let keys = sjoin::JoinKeys {
                    key_cols: (0..width).map(|c| (c, 2 - c)).collect(),
                    right_only: vec![3],
                };
                let tables = try_partitioned_build(&build, &keys).expect("eligible build");
                assert_eq!(tables.len(), JOIN_PARTS);
                let reference = [sjoin::build_table(&build, &keys)];
                let count: usize = tables.iter().map(|t| t.len()).sum();
                assert_eq!(count, reference[0].len());
                for (key, posting) in &reference[0] {
                    let part = (key_hash(key) % JOIN_PARTS as u64) as usize;
                    assert_eq!(tables[part].get(key), Some(posting));
                }
                let probes = [
                    Row::from_slice(&[0, Id::MAX, 0, 11]),
                    Row::from_slice(&[1, Id::MAX, 1, NO_ID]),
                    Row::from_slice(&[0, Id::MAX, Id::MAX, 12]),
                ];
                let expected = serial(&build, &probes, &keys, &reference);
                assert!(!expected.is_empty());
                assert_eq!(serial(&build, &probes, &keys, &tables), expected);
            }
        });
    }

    #[test]
    fn hash_join_selects_build_for_budget_and_preserves_probe_order() {
        const N: usize = 50_000;
        let keys = sjoin::JoinKeys {
            key_cols: vec![(0, 1), (1, 0)],
            right_only: vec![2],
        };
        let free = QueryBudget::unlimited();
        let rows = QueryBudget {
            max_rows: Some(N),
            ..free.clone()
        };
        let bytes = QueryBudget {
            max_bytes: Some(1 << 24),
            ..free.clone()
        };
        let strict = QueryBudget {
            strict_numeric_capacity: true,
            ..free.clone()
        };
        let temporal = QueryBudget {
            temporal_year_range: Some((1, 9999)),
            ..free.clone()
        };
        let cancellable = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(false)));
        #[cfg(not(target_arch = "wasm32"))]
        let timed = QueryBudget {
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
            ..free.clone()
        };
        let vars = |names: [&str; 3]| names.map(|name| Variable::new(name).unwrap()).to_vec();
        for (workers, n, budget, tables, indexed) in [
            (3, N, &free, JOIN_PARTS, true),
            #[cfg(not(target_arch = "wasm32"))]
            (3, N, &timed, JOIN_PARTS, false),
            (3, N - 1, &free, 1, false),
            (1, N, &free, JOIN_PARTS, false),
            (3, N, &rows, JOIN_PARTS, false),
            (3, N, &bytes, JOIN_PARTS, false),
            (3, N, &strict, 1, false),
            (3, N, &temporal, 1, false),
            (3, N, &cancellable, JOIN_PARTS, false),
        ] {
            // Duplicate composite keys, reversed probes and misses make both
            // posting order and probe order visible in the output.
            let build = Bindings::unsorted(
                vars(["i", "j", "a"]),
                (0..n as Id)
                    .map(|i| {
                        let k = i % (N / 2) as Id;
                        Row::from_slice(&[k / 257, k % 257, i])
                    })
                    .collect(),
            );
            let probe = Bindings::unsorted(
                vars(["j", "i", "b"]),
                (0..n as Id)
                    .rev()
                    .map(|i| Row::from_slice(&[i % 257, i / 257, i + 1]))
                    .collect(),
            );
            let reference = [sjoin::build_table(&build.rows, &keys)];
            let expected = serial(&build.rows, &probe.rows, &keys, &reference);
            assert_eq!(expected.len(), n);
            pool(workers).install(|| {
                budget::with_budget(budget, || {
                    BUILD_TABLES.set(0);
                    INDEXED_BUILD.set(false);
                    let out = hash_join_ref(&build, &probe);
                    assert_eq!(
                        (BUILD_TABLES.get(), INDEXED_BUILD.get()),
                        (tables, indexed),
                        "{workers} workers, {n} rows, {budget:?}"
                    );
                    budget::check(out.rows.len()).unwrap();
                    assert_eq!(out.rows, expected);
                });
            });
        }
    }

    #[test]
    fn ordered_matches_across_worker_boundaries() {
        pool(3).install(|| {
            // Include long postings, near misses on a composite key, repeated
            // payloads, and rows spilling their inline storage.
            for (groups, build_rows, probes, extra) in [
                (1, 1025, 1030, &[2][..]),
                (7, 131, 4099, &[3, 2]),
                (11, 139, 2003, &[]),
                (1, 31, 0, &[2]),
                (1, 19, 1, &[2]),
            ] {
                let build: Vec<Row> = (0..build_rows)
                    .map(|i| Row::from_slice(&[i % groups, 1, i % 101]))
                    .collect();
                let probe: Vec<Row> = (0..probes)
                    .map(|i| {
                        Row::from_slice(&[if i % 1029 == 0 { 2 } else { 1 }, i % groups, i, NO_ID])
                    })
                    .collect();
                let keys = sjoin::JoinKeys {
                    key_cols: vec![(0, 1), (1, 0)],
                    right_only: extra.to_vec(),
                };
                let parts: Vec<_> = build
                    .iter()
                    .map(|row| (key_hash(&keys.left_key(row)) % JOIN_PARTS as u64) as u8)
                    .collect();
                for tables in [
                    vec![sjoin::build_table(&build, &keys)],
                    sjoin::build_partitioned(&build, &keys, &parts),
                ] {
                    let expected = serial(&build, &probe, &keys, &tables);
                    let got = try_indexed_probe(&build, &probe, &keys, &tables).unwrap();
                    assert_eq!(got.len(), expected.len());
                    for (actual, wanted) in got.iter().zip(&expected) {
                        assert_eq!(actual, wanted);
                    }
                }
            }
        });
    }

    #[test]
    fn declines_low_multiplicity_single_worker_and_active_budgets() {
        let key = Variable::new("k").unwrap();
        let keys = sjoin::JoinKeys {
            key_cols: vec![(0, 0)],
            right_only: vec![1],
        };
        let probe = Bindings::unsorted(
            vec![key.clone(), Variable::new("p").unwrap()],
            (0..PAR_THRESHOLD as Id)
                .map(|i| Row::from_slice(&[i % 4, i]))
                .collect(),
        );
        let rows = QueryBudget {
            max_rows: Some(PAR_THRESHOLD),
            ..QueryBudget::unlimited()
        };
        let bytes = QueryBudget {
            max_bytes: Some(1 << 24),
            ..QueryBudget::unlimited()
        };
        let cancellable = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(false)));
        #[cfg(not(target_arch = "wasm32"))]
        let timed = QueryBudget {
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
            ..QueryBudget::unlimited()
        };
        let free = QueryBudget::unlimited();
        for (threads, repeats, limits, eligible) in [
            (2, 4, &free, true),
            (1, 4, &free, false),
            (2, 3, &free, false),
            (2, 2, &free, false),
            (2, 1, &free, false),
            (2, 0, &free, false),
            (2, 4, &rows, false),
            (2, 4, &bytes, false),
            (2, 4, &cancellable, false),
            #[cfg(not(target_arch = "wasm32"))]
            (2, 4, &timed, false),
        ] {
            let build = Bindings::unsorted(
                vec![key.clone(), Variable::new("b").unwrap()],
                (0..repeats).map(|i| Row::from_slice(&[1, i])).collect(),
            );
            let tables = [sjoin::build_table(&build.rows, &keys)];
            let expected = serial(&build.rows, &probe.rows, &keys, &tables);
            pool(threads).install(|| {
                budget::with_budget(limits, || {
                    INDEXED_PROBES.set(0);
                    let actual = hash_join_ref(&probe, &build);
                    assert_eq!(INDEXED_PROBES.get(), usize::from(eligible));
                    budget::check(actual.rows.len()).unwrap();
                    assert_eq!(actual.rows, expected);
                })
            });
        }
    }

    #[test]
    fn cancelled_probe_reports_cancellation_even_after_flag_clears() {
        let flag = Arc::new(AtomicBool::new(true));
        let limits = QueryBudget::cancelled_by(flag.clone());
        let build = repeated_key(4);
        let probe = repeated_key(PAR_THRESHOLD);
        pool(2).install(|| {
            budget::with_budget(&limits, || {
                INDEXED_PROBES.set(0);
                let out = hash_join_ref(&build, &probe);
                assert_eq!(INDEXED_PROBES.get(), 0);
                assert!(out.rows.is_empty());
                flag.store(false, Ordering::Relaxed);
                assert_eq!(
                    budget::check(0).unwrap_err(),
                    "query budget exceeded (cancelled)"
                );
            })
        });
    }
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn needs_pso(p: &Prepared) -> bool {
    matches!(p.id_pat, [None, Some(_), None])
}

/// Advance an ordered merge after comparing its two heads. The first
/// row is already below the target, so start at its neighbour and gallop
/// only if that key also falls short.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[inline]
fn skip_below(rows: &[[Id; 3]], col: usize, key: Id) -> &[[Id; 3]] {
    let below = |row: &[Id; 3]| row[col] < key;
    debug_assert!(below(&rows[0]));
    &rows[equal_run_len(rows, below)..]
}

/// Check the layout without opening or decoding either range during planning.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
pub(super) fn ordered_scan_pair(graph: &Graph, left: &Prepared, right: &Prepared) -> bool {
    let index = |p| !needs_pso(p) || graph.store().has_perm(sparq_core::store::Perm::Pso);
    let key = |p: &Prepared| p.pos_vars.iter().flatten().next().cloned();
    index(left) && index(right) && key(left) == key(right)
}

/// Project directly from the stored suffix when it is already in binding
/// order. Adjacent leaves can also omit both intermediate row vectors when
/// the same merge key comes first on each side.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
pub(super) fn try_project_scans(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    filters: &[Option<(usize, ScanCmp)>],
) -> Option<Bindings> {
    use crate::dp::JoinTree::{Join, Leaf};
    use sparq_core::store::Perm;
    if !can_project_scans() {
        return None;
    }
    let filtered = |i| filters.get(i).is_some_and(Option::is_some);
    // With only the predicate bound, projection needs PSO. A full-index
    // reader can open a compact image where scan() would decode POS.
    let ordered = |p: &Prepared| {
        let col = p.id_pat.iter().flatten().count();
        if col == 3 {
            return None;
        }
        let scan = if needs_pso(p) {
            graph.store().scan_perm(&p.id_pat, Perm::Pso)?
        } else {
            graph.store().scan(&p.id_pat)
        };
        #[cfg(test)]
        wcoj_tests::observe_scan(p.id_pat);
        let positions = (0..3).filter(|&i| p.pos_vars[i].is_some());
        // An unbound shared key needs the compatibility join. In a sorted
        // suffix the sentinel would come first.
        if !positions.eq(scan.perm.order()[col..].iter().copied())
            || scan.rows.first().is_some_and(|row| row[col] == NO_ID)
        {
            return None;
        }
        Some((scan, col))
    };

    let (l, r) = match tree {
        Join(l, r) => (l.as_ref(), r.as_ref()),
        #[cfg(not(feature = "parallel"))]
        Leaf(_) => return None,
        #[cfg(feature = "parallel")]
        Leaf(i) => {
            use rayon::prelude::*;
            let p = &prepared[*i];
            if p.est < PAR_THRESHOLD || filtered(*i) || !distinct_pattern_vars(&p.pos_vars) {
                return None;
            }
            let (scan, col) = ordered(p)?;
            if budget::keep_ordinary_plan() {
                return None;
            }
            #[cfg(test)]
            wcoj_tests::PROJECTED_SCANS.set(wcoj_tests::PROJECTED_SCANS.get() + 1);
            let vars: Vec<_> = p.pos_vars.iter().flatten().cloned().collect();
            // Every triple is a row, so charge them up front.
            let rows = if budget::check_with_width(scan.rows.len(), vars.len()).is_err() {
                Vec::new()
            } else {
                scan.rows
                    .par_iter()
                    .map(|row| Row::from_slice(&row[col..]))
                    .collect()
            };
            let sorted_by = vars.first().cloned();
            return Some(Bindings::new(vars, rows, sorted_by));
        }
    };
    let (Leaf(i), Leaf(j)) = (l, r) else {
        return None;
    };
    if filtered(*i) || filtered(*j) {
        return None;
    }
    let (left, right) = (&prepared[*i], &prepared[*j]);
    if !ordered_scan_pair(graph, left, right) {
        return None;
    }
    let mut lv = left.pos_vars.iter().flatten();
    let key = lv.next()?;
    let mut vars = vec![key.clone()];
    for v in lv.chain(right.pos_vars.iter().flatten().skip(1)) {
        // Repeats need equality checks. A wide result may need early projection.
        if vars.contains(v) || vars.len() == Row::new().inline_size() {
            return None;
        }
        vars.push(v.clone());
    }

    let (lhs, lk) = ordered(left)?;
    let (rhs, rk) = ordered(right)?;
    if budget::keep_ordinary_plan() {
        return None;
    }
    #[cfg(test)]
    wcoj_tests::MERGED_SCANS.set(wcoj_tests::MERGED_SCANS.get() + 1);
    let _width = budget::working_set_limited().then(|| budget::row_width(vars.len()));
    let (mut l, mut r) = (lhs.rows.as_ref(), rhs.rows.as_ref());
    let mut rows = Vec::new();
    // Keep the neighbour-first search for merges with a unique key list.
    // Two payload ranges can both repeat keys. Use the ordinary exponential
    // seek across gaps between their runs.
    let key_list = lk == 2 || rk == 2;
    // A key-only scan cannot multiply its partner. Keep ordinary checks
    // for intersections and for payloads bounded by a single batch.
    const BATCH: usize = 4096;
    let batch_rows = match (lk, rk) {
        (2, 2) => false,
        (2, _) => r.len() >= BATCH,
        (_, 2) => l.len() >= BATCH,
        _ => true,
    };
    // Count both comparisons and emitted rows so long gaps and large
    // products both poll.
    // Keep the counter in the merge loop even when the width guard is active.
    #[inline(always)]
    fn exhausted(steps: &mut usize, n: usize) -> bool {
        let poll = steps.is_multiple_of(BATCH);
        *steps += 1;
        if !poll {
            return false;
        }
        #[cfg(test)]
        wcoj_tests::observe_merge_poll();
        budget::exhausted(n)
    }
    let mut steps = 0usize;
    'merge: while let (Some(a), Some(b)) = (l.first(), r.first()) {
        let stop = if batch_rows {
            exhausted(&mut steps, rows.len())
        } else {
            budget::exhausted(rows.len())
        };
        if stop {
            break;
        }
        match a[lk].cmp(&b[rk]) {
            Ordering::Less if key_list => l = skip_below(l, lk, b[rk]),
            Ordering::Greater if key_list => r = skip_below(r, rk, a[lk]),
            Ordering::Less => l = &l[bind_seek(l, lk, b[rk])..],
            Ordering::Greater => r = &r[bind_seek(r, rk, a[lk])..],
            Ordering::Equal => {
                let nl = equal_run_len(l, |x| x[lk] == a[lk]);
                let nr = equal_run_len(r, |x| x[rk] == b[rk]);
                // Preserve left-major order and every pair of duplicate keys.
                for x in &l[..nl] {
                    for y in &r[..nr] {
                        if batch_rows && exhausted(&mut steps, rows.len()) {
                            break 'merge;
                        }
                        // A key-only side contributes no payload. Otherwise
                        // the two suffixes together fit in one inline row.
                        let row = match (lk, rk) {
                            (_, 2) => Row::from_slice(&x[lk..]),
                            (2, _) => Row::from_slice(&y[rk..]),
                            (1, 1) => Row::from_slice(&[x[1], x[2], y[2]]),
                            (0, 1) => Row::from_buf([x[0], x[1], x[2], y[2]]),
                            (1, 0) => Row::from_buf([x[1], x[2], y[1], y[2]]),
                            _ => unreachable!("wide projections declined above"),
                        };
                        rows.push(row);
                    }
                }
                l = &l[nl..];
                r = &r[nr..];
            }
        }
    }
    Some(Bindings::new(vars, rows, Some(key.clone())))
}

#[cfg(all(test, feature = "parallel", not(target_arch = "wasm32")))]
#[test]
fn bind_runs_coalesce_only_contiguous_matches() {
    let rows = [1, 1, 2, 4, 4, 5, 6, 6, 7].map(|id| [8, id, 9]);
    // A missing input key splits the ranges. A key absent from the
    // index leaves the source contiguous.
    let keys = [1, 3, 4, 5, 7, 10].map(|id| Row::from_slice(&[id]));
    assert_eq!(bind_runs(&keys, &rows, 1), [(2, 2), (5, 6), (6, 9)]);
    assert!(bind_runs(&keys[5..], &rows, 1).is_empty());
}
