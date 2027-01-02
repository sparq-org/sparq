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
        lftj_rows(&tries, &parts_at_level, &EngineBudget::new())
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
    // Where each column comes from, and the positions that repeat a column's variable.
    let mut from = [0; 3];
    let mut repeats: Vec<(usize, usize)> = Vec::new();
    for (pos, v) in pos_vars.iter().enumerate() {
        if let Some(v) = v {
            if let Some(idx) = vars.iter().position(|x| x == v) {
                repeats.push((from[idx], pos));
            } else {
                from[vars.len()] = pos;
                vars.push(v.clone());
            }
        }
    }
    let width = vars.len();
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
        if repeats.iter().any(|&(first, again)| spo[first] != spo[again]) {
            return None;
        }
        // The cells behind the last column don't count.
        Some(Row::from_buf_and_len([spo[from[0]], spo[from[1]], spo[from[2]], NO_ID], width))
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
    // Most merges find about one match for each row of the smaller side.
    let expected = if sink.is_some() { 0 } else { left.rows.len().min(right.rows.len()) };
    let mut rows = Vec::with_capacity(budget::cap_alloc(expected));
    // The residual filters of a sink hold no pattern, and there are none under a row or byte limit.
    budget::with_width(out_vars.len(), || {
        let blocks = sink.and_then(|s| {
            let probe = Probe {
                vars: &left.vars,
                rows: &left.rows,
                run: None,
            };
            s.begin(stream_pipeline::Join::Merge, &out_vars, probe)
        });
        if let Some(mut blocks) = blocks {
            sjoin::merge_join_blocks(
                &left.rows,
                lk,
                &right.rows,
                rk,
                &extra_shared,
                &right_only,
                &BlockBudget(EngineBudget::new()),
                &mut rows,
                |rows| blocks.full(rows),
            );
            blocks.flush(&mut rows);
        } else {
            sjoin::merge_join(&left.rows, lk, &right.rows, rk, &extra_shared, &right_only, &EngineBudget::new(), &mut rows);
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

#[cfg(any(all(test, feature = "parallel"), feature = "dp-planner"))]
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
            let blocks = probe_blocks(sink, &out_vars, probe);
            let rows = probe_unique_batches(&probe.rows, blocks, |chunk, out| {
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
        let blocks = probe_blocks(sink, &out_vars, probe);
        let rows = probe_unique_batches(&probe.rows, blocks, |chunk, out| {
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
    if let Some(mut blocks) = probe_blocks(sink, &out_vars, probe) {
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
        &EngineBudget::new(),
        &mut rows,
    );
    Bindings::unsorted(out_vars, rows)
}

/// The output of a hash join, unless the query may be tried again.
pub(super) fn probe_blocks<'a, 's>(
    sink: Option<&'a mut JoinSink<'_, 's>>,
    vars: &[Variable],
    probe: &'a Bindings,
) -> Option<stream_pipeline::Blocks<'a, 's>> {
    let probe = Probe {
        vars: &probe.vars,
        rows: &probe.rows,
        run: None,
    };
    sink.filter(|_| !budget::replanned())?
        .begin(stream_pipeline::Join::Hash, vars, probe)
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
const PROBE_BATCH: usize = 256;

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn probe_unique_batches<T>(
    mut probe: &[T],
    mut blocks: Option<stream_pipeline::Blocks>,
    emit: impl Fn(&[T], &mut Vec<Row>),
) -> Vec<Row> {
    #[cfg(test)]
    indexed_probe_tests::BATCHED_PROBE.set(true);
    if budget::exhausted(0) {
        return Vec::new();
    }
    let limits = budget::snapshot();
    let mut rows = Vec::new();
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
        (&mut remaining, |_| true, |_| true),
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

/// A speculative plan may discard the whole join before a skewed key
/// expands. The trial allowance counts the raw product even when the
/// next join rejects a key. It is separate from sticky budget failures.
#[cfg(any(test, feature = "dp-planner"))]
pub(super) fn bind_join_bounded<const TRIAL: bool>(
    source: (&Graph, &sparq_core::store::TripleStore),
    result: Bindings,
    id_pat: &IdPattern,
    pos_vars: &[Option<Variable>; 3],
    key: (usize, usize),
    filt: Option<(usize, ScanCmp)>,
    trial: (&mut usize, impl FnMut(&[Id; 3]) -> bool, impl Fn(&Variable) -> bool),
) -> Result<Option<Bindings>, String> {
    bind_join_inner::<TRIAL>(source, result, id_pat, pos_vars, key, filt, trial, None)
}

#[allow(clippy::too_many_arguments)]
fn bind_join_inner<const TRIAL: bool>(
    (graph, store): (&Graph, &sparq_core::store::TripleStore),
    mut result: Bindings,
    id_pat: &IdPattern,
    pos_vars: &[Option<Variable>; 3],
    (rk, pp): (usize, usize),
    filt: Option<(usize, ScanCmp)>,
    (remaining, mut keep, needed): (
        &mut usize,
        impl FnMut(&[Id; 3]) -> bool,
        impl Fn(&Variable) -> bool,
    ),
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
    let width = out_vars.len();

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
    let mut blocks = sink.and_then(|s| {
        let probe = Probe {
            vars: &out_vars[..width],
            rows: &result.rows,
            run: Some(rk),
        };
        s.begin(stream_pipeline::Join::Bind, &out_vars, probe)
    });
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
        let max_matches = if TRIAL {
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
                let rows = &bind_join_run_grouping::PROBED_ROWS;
                rows.set(rows.get() + probe.rows.len());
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
        // Charge the complete run before filtering. A selective next
        // leaf must not hide an oversized intermediate from the trial.
        if TRIAL {
            *remaining -= scan.rows.len() * run.len();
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
            if TRIAL && !keep(&pspo) {
                // Rejected keys do not reach the expansion loop below.
                until_poll -= 1;
                if until_poll == 0 {
                    budget::check(run_start)?;
                    until_poll = POLL_INTERVAL;
                }
                continue;
            }
            if let Some((fpos, cmp)) = filt {
                if !cmp.test_id(graph, pspo[fpos]) {
                    continue;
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
    if let Some(mut blocks) = probe_blocks(sink, &vars, probe) {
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

/// A sorted left input can discard gaps in the next subject scan. Keep
/// each matching triple once and let the parent merge expand duplicates.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn project_sibling_subjects(keys: &[Row], data: &[[Id; 3]]) -> Option<Vec<Row>> {
    let runs = bind_runs(keys, data, 1);
    let total = runs.last().map_or(0, |&(end, _)| end);
    if budget::check_with_width(total, 2).is_err() {
        return Some(Vec::new());
    }
    let rows = if total >= PAR_THRESHOLD {
        // A dense result is cheaper to project from the contiguous range.
        if total > data.len() / 2 {
            return None;
        }
        collect_bind_runs(&runs, data, 1)?
    } else {
        let mut rows = Vec::with_capacity(total);
        for (end, cursor) in runs {
            let start = cursor - (end - rows.len());
            for row in &data[start..cursor] {
                if rows.len().is_multiple_of(4096) && budget::exhausted(rows.len()) {
                    return Some(Vec::new());
                }
                rows.push(Row::from_slice(&row[1..]));
            }
        }
        rows
    };
    #[cfg(test)]
    wcoj_tests::SIBLING_ROWS.set(Some(total));
    Some(rows)
}

/// Preserve early projection at the root of a wide join. Only subtrees
/// keeping all their columns may substitute a sparse probe for a hash join.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
pub(super) fn try_project_tree(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
    filters: &[Option<(usize, ScanCmp)>],
    projection: Option<&[Variable]>,
    _sibling: Option<(&Bindings, bool)>,
    _sink: Option<&mut JoinSink>,
) -> Option<Bindings> {
    let out = try_project_scans(graph, prepared, tree, filters, None, _sibling);
    if out.is_some() || projection.is_some() {
        return out;
    }
    #[cfg(feature = "parallel")]
    if let crate::dp::JoinTree::Join(l, r) = tree {
        return try_scan_join(graph, prepared, l, r, filters, _sibling, _sink);
    }
    None
}

/// A large ordered leaf would be the probe side of a hash join. Defer
/// projecting it until we know the other input's keys. If they are sparse,
/// seek to just their runs. For an object key, probe in the original
/// subject order so hash-join output (including ties) stays unchanged.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn try_scan_join(
    graph: &Graph,
    prepared: &[Prepared],
    left: &crate::dp::JoinTree,
    right: &crate::dp::JoinTree,
    filters: &[Option<(usize, ScanCmp)>],
    sibling: Option<(&Bindings, bool)>,
    sink: Option<&mut JoinSink>,
) -> Option<Bindings> {
    use crate::dp::JoinTree::Leaf;

    let (i, other, scan_first) = match (left, right) {
        (Leaf(i), Leaf(j)) if prepared[*i].est > prepared[*j].est => (*i, right, true),
        (_, Leaf(i)) => (*i, left, false),
        (Leaf(i), _) => (*i, right, true),
        _ => return None,
    };
    let p = &prepared[i];
    if p.est < PAR_THRESHOLD
        || p.pos_vars.iter().flatten().count() < 2
        || filters.get(i).is_some_and(Option::is_some)
        || !distinct_pattern_vars(&p.pos_vars)
        || !can_project_scans()
    {
        return None;
    }
    if let Leaf(j) = other {
        if !filters.get(*j).is_some_and(Option::is_some) {
            let driver = sibling.and_then(|(left, projected)| (!projected).then_some(left));
            if let Some(out) = project_unique_chain(graph, &prepared[*j], p, driver) {
                return Some(out);
            }
        }
    }
    let input = eval_join_tree(graph, prepared, other, filters, None);
    if let Some(out) = project_sparse_matches(graph, p, &input)
        .or_else(|| project_object_matches(graph, p, &input, sibling.map(|(left, _)| left)))
    {
        return Some(out);
    }

    // Keep the evaluated subtree, even if the runtime shape declines.
    let leaf = eval_join_tree(graph, prepared, &Leaf(i), filters, None);
    Some(if scan_first {
        join_bindings_to(leaf, input, sink)
    } else {
        join_bindings_to(input, leaf, sink)
    })
}

/// The shared input was evaluated before we knew whether either probe
/// would run. Charge it when the probe first selects a different plan.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn keep_ordinary_probe(input: &Bindings) -> bool {
    if !budget::working_set_limited() {
        return false;
    }
    if budget::keep_ordinary_plan() {
        return true;
    }
    budget::charge_intermediate(input.rows.len(), input.vars.len());
    false
}

/// A sibling can bind the same subject multiple times. Read each
/// matching run once, in probe order, without filtering the sibling.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn subject_runs(mut keys: Vec<Id>, data: &[[Id; 3]]) -> Vec<(usize, usize)> {
    keys.sort_unstable();
    keys.dedup();
    let mut runs = Vec::new();
    let mut cursor = 0;
    for group in keys.chunks(8) {
        let base = cursor;
        let starts = subject_starts::<1>(group, &data[base..], PROBE_BATCH);
        for (i, &id) in group.iter().enumerate() {
            cursor = match starts {
                Some(offsets) => base + offsets[i],
                None => cursor + bind_seek(&data[cursor..], 1, id),
            };
            if cursor == data.len() {
                return runs;
            }
            cursor = record_run(&mut runs, data, 1, cursor, id);
        }
    }
    runs
}

/// Interleave independent lower bounds so a cache miss on one subject
/// need not stall the others. Keep clustered keys on the ordinary cursor.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn subject_starts<const COL: usize>(
    keys: &[Id],
    rows: &[[Id; 3]],
    mut len: usize,
) -> Option<[usize; 8]> {
    let keys: &[Id; 8] = keys.try_into().ok()?;
    debug_assert!(keys.is_sorted());
    if rows.get(len - 1)?[COL] >= keys[7] {
        return None;
    }
    #[cfg(test)]
    indexed_probe_tests::GROUPED_SEEKS.set(true);
    // Sorted probes can share a walk over block ends. Fall back to
    // exponential search if the group spans too many blocks per key.
    const BLOCK: usize = 32;
    let limit = 4 * keys.len() * BLOCK;
    if len >= BLOCK && rows.get(limit - 1).is_none_or(|row| row[COL] >= keys[7]) {
        #[cfg(test)]
        indexed_probe_tests::BLOCK_SEEKS.set(true);
        let mut start = 0;
        let mut starts = [0; 8];
        for i in 0..8 {
            while start + BLOCK < rows.len() && rows[start + BLOCK - 1][COL] < keys[i] {
                start += BLOCK;
            }
            // Back up for a partial tail. Every extra row is below this key.
            starts[i] = start.min(rows.len() - BLOCK);
        }
        return Some(lower_bounds::<COL>(keys, rows, starts, BLOCK));
    }
    // Grow only to cover this group. The last key advances the cursor
    // past at least half the window, even when every lookup misses.
    while len < rows.len() && rows[len - 1][COL] < keys[7] {
        len *= 2;
    }
    Some(lower_bounds::<COL>(keys, rows, [0; 8], len.min(rows.len())))
}

/// Refine equal-width, nonempty search intervals in the same sorted slice.
/// The queries themselves need not be ordered or distinct.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[inline(always)]
fn lower_bounds<const COL: usize>(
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
            starts[i] = std::hint::select_unpredictable(rows[mid][COL] < keys[i], mid, starts[i]);
        }
        len -= half;
    }
    for i in 0..8 {
        starts[i] += usize::from(rows[starts[i]][COL] < keys[i]);
    }
    starts
}

/// Test a group of sorted probes against a subject-ordered anchor. Return
/// misses too so the caller can charge each probe to the query budget.
/// Keep the last lower bound for ties across groups. On decline neither
/// cursor moves.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[inline]
pub(super) fn sparse_subjects<'a, const COL: usize>(
    probes: &mut &'a [[Id; 3]],
    subjects: &mut &'a [[Id; 3]],
) -> Option<impl Iterator<Item = (&'a [Id; 3], bool)>> {
    let (group, tail) = probes.split_first_chunk::<8>()?;
    let keys = group.map(|row| row[COL]);
    let anchor = *subjects;
    let starts = subject_starts::<2>(&keys, anchor, keys.len() * BIND_PROBE_COST)?;
    *probes = tail;
    *subjects = &anchor[starts[7]..];
    Some(
        group
            .iter()
            .zip(starts)
            .map(move |(row, i)| (row, anchor.get(i).is_some_and(|r| r[2] == row[COL]))),
    )
}

/// Open a full predicate range for a projected join.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn projection_range<'a>(
    graph: &'a Graph,
    p: &Prepared,
    perm: sparq_core::store::Perm,
) -> Option<sparq_core::store::Scan<'a>> {
    let scan = graph.store().scan_perm(&p.id_pat, perm)?;
    #[cfg(test)]
    wcoj_tests::PROJECTION_RANGES.with_borrow_mut(|ranges| {
        ranges.push((perm, matches!(scan.rows, std::borrow::Cow::Owned(_))));
    });
    Some(scan)
}

/// Check the object prefix without materializing a second predicate
/// range in POS order. The caller has already checked for an empty PSO.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn bound_objects(graph: &Graph, p: &Prepared) -> bool {
    let store = graph.store();
    store.has_perm(sparq_core::store::Perm::Pos)
        && store.estimate(&[None, p.id_pat[1], Some(NO_ID)]) == 0
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn chain_capacity(estimate: usize, width: usize) -> usize {
    if !budget::working_set_limited() {
        return estimate;
    }
    let _width = budget::row_width(width);
    budget::cap_alloc(estimate)
}

/// For two predicate scans linked object-to-subject, a unique build key
/// needs just its other ID. Read the build in key order but retain the
/// probe's PSO order and the hash join's build-first column layout.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn project_unique_chain(
    graph: &Graph,
    build: &Prepared,
    probe: &Prepared,
    sibling: Option<&Bindings>,
) -> Option<Bindings> {
    use sparq_core::store::Perm;

    let [Some(bs), None, Some(bo)] = &build.pos_vars else {
        return None;
    };
    let [Some(ps), None, Some(po)] = &probe.pos_vars else {
        return None;
    };
    let store = graph.store();
    if bs == bo
        || !needs_pso(build)
        || !needs_pso(probe)
        || probe.prefer_bind(build.est)
        || !ordered_reads_allowed(graph)
        || store.is_compressed()
    {
        return None;
    }
    let stat = store.pred_stat(build.id_pat[1]?)?;
    let (perm, ndv, extra) = match (bs == po, bo == ps) {
        (true, false) => (Perm::Pso, stat.ndv_subj, ps),
        (false, true) => (Perm::Pos, stat.ndv_obj, po),
        _ => return None,
    };
    // With object-ordered build keys, restriction can also open the
    // entire PSO links range. Decline before opening either scan.
    let probe_subject = perm == Perm::Pos;
    if ndv != build.est || (probe_subject && store.has_pending(&build.id_pat)) {
        return None;
    }
    let keys = projection_range(graph, build, perm)?;
    let lo = keys.rows.first()?[1];
    let hi = keys.rows.last()?[1];
    let span = ((hi - lo) as usize).checked_add(1)?;
    // Cap the scratch table at the size of the unprojected probe vector.
    if lo == NO_ID || span > probe.est.saturating_mul(size_of::<Row>() / size_of::<Id>()) {
        return None;
    }
    let scan = projection_range(graph, probe, Perm::Pso)?;
    let first = scan.rows.first()?;
    let bound = if probe_subject {
        first[1] != NO_ID
    } else {
        bound_objects(graph, probe)
    };
    if !bound || keys.rows.len() != build.est || scan.rows.len() != probe.est {
        return None;
    }

    #[cfg(test)]
    {
        wcoj_tests::observe_scan(build.id_pat);
        wcoj_tests::observe_scan(probe.id_pat);
        wcoj_tests::PROBED_SCANS.set(wcoj_tests::PROBED_SCANS.get() + 1);
    }
    let vars = vec![bs.clone(), bo.clone(), extra.clone()];
    if budget::exhausted(0) {
        return Some(Bindings::unsorted(vars, Vec::new()));
    }
    const BATCH: usize = 1024;
    // A key may repeat on the probe side, but each probe emits at most once.
    let project = |chunk: &[[Id; 3]], rows: &mut Vec<Row>, table: &[Id], limit: usize| {
        let emit = |rows: &mut Vec<Row>, s, o, value| {
            let cells = if probe_subject {
                [value, s, o]
            } else {
                [o, value, s]
            };
            rows.push(Row::from_slice(&cells));
        };
        // Sparse object keys can arrive in any order. Interleave searches
        // only when the entire group must be visited before the first tie.
        // Leave out-of-range keys and short tails to the scalar loop.
        let mut consumed = 0;
        if table.is_empty() && !probe_subject {
            for group in chunk.as_chunks::<8>().0 {
                if limit - rows.len() <= group.len() {
                    break;
                }
                let objects = group.map(|r| r[2]);
                if objects.iter().any(|o| !(lo..=hi).contains(o)) {
                    break;
                }
                // The last build key is hi, so each lower bound is in the slice.
                let starts = lower_bounds::<1>(&objects, &keys.rows, [0; 8], keys.rows.len());
                for (&[_, s, o], pos) in group.iter().zip(starts) {
                    let [_, key, value] = keys.rows[pos];
                    if key == o && value != NO_ID {
                        emit(rows, s, o, value);
                    }
                }
                consumed += group.len();
            }
        }
        #[cfg(test)]
        {
            wcoj_tests::CHAIN_PROBES.set(wcoj_tests::CHAIN_PROBES.get() + consumed);
            wcoj_tests::CHAIN_GROUPED.set(wcoj_tests::CHAIN_GROUPED.get() + consumed);
        }
        for (i, &[_, s, o]) in chunk[consumed..].iter().enumerate() {
            #[cfg(test)]
            wcoj_tests::CHAIN_PROBES.set(wcoj_tests::CHAIN_PROBES.get() + 1);
            let key = if probe_subject { s } else { o };
            if !(lo..=hi).contains(&key) {
                continue;
            }
            let value = if table.is_empty() {
                let Ok(i) = keys.rows.binary_search_by_key(&key, |r| r[1]) else {
                    continue;
                };
                keys.rows[i][2]
            } else {
                table[(key - lo) as usize]
            };
            if value != NO_ID {
                emit(rows, s, o, value);
                if rows.len() == limit {
                    return consumed + i + 1;
                }
            }
        }
        chunk.len()
    };
    // Only restrict the chain's starting subject when it is the sole
    // shared variable with the parent and is bound on both sides.
    let mut data = scan.rows.as_ref();
    let driver = sibling.and_then(|left| {
        let (subject, other) = if probe_subject { (bs, po) } else { (ps, bs) };
        if data[0][1] == NO_ID
            || !(1..=PROBE_BATCH).contains(&left.rows.len())
            || left.col(other).is_some()
            || left.col(bo).is_some()
        {
            return None;
        }
        let k = left.col(subject)?;
        (!any_unbound(&left.rows, &[k])).then_some((left, k))
    });
    let restrict = |data: &mut &[[Id; 3]], table: &[Id], rows: &mut Vec<Row>| {
        let (left, k) = driver?;
        // Stop at the first tie, when the parent must build on the left.
        // If the batch falls short, resume immediately after it.
        let prefix = &data[..BATCH.min(data.len())];
        let consumed = project(prefix, rows, table, left.rows.len());
        *data = &data[consumed..];
        if rows.len() < left.rows.len() {
            return None;
        }

        let mut keys = left.rows.iter().map(|r| r[k]).collect();
        if probe_subject {
            // Follow distinct build subjects through one PSO range. The
            // parent expands duplicate bindings, so count each link once.
            let links = projection_range(graph, build, Perm::Pso)?;
            let runs = subject_runs(keys, &links.rows);
            let count = runs.last().map_or(0, |&(end, _)| end);
            if count > BATCH {
                return None;
            }
            keys = Vec::with_capacity(count);
            for (end, cursor) in runs {
                let start = cursor - (end - keys.len());
                let range = &links.rows[start..cursor];
                keys.extend(range.iter().map(|r| r[2]));
            }
        }
        Some(subject_runs(keys, data))
    };

    // Charge a binary search for each bit of the ID. Search the prefix
    // before allocating a wide table only when that work is small relative
    // to filling it. Keep the prefix even if the suffix needs the table.
    let search_limit = span / (BIND_PROBE_COST * Id::BITS as usize);
    let defer = driver.is_some() && BATCH <= search_limit;
    let mut rows = Vec::new();
    let mut runs = if defer {
        rows.reserve(BATCH);
        restrict(&mut data, &[], &mut rows)
    } else {
        None
    };
    let selected = runs.as_ref().map(|r| r.last().map_or(0, |&(end, _)| end));
    let sparse = selected.is_some_and(|count| probe.est - data.len() + count <= search_limit);
    let mut table = Vec::new();
    if !sparse {
        // The build can still reveal an unbound value or a repeated key.
        // Decline a table that would not fit before allocating or retrying.
        if !budget::scratch_fits(span.saturating_mul(size_of::<Id>())) {
            return None;
        }
        if budget::exhausted(0) {
            return Some(Bindings::unsorted(vars, Vec::new()));
        }
        table.try_reserve_exact(span).ok()?;
        table.resize(span, NO_ID);
    }
    // The distinct count already equals the scan length. When exact, it
    // proves strict key order in this sorted slice. Check for unbound
    // payloads in the opposite order. Keep the full check on small
    // builds, on reopened indexes and when filling the direct table.
    let mut verify = keys.rows.as_ref();
    if sparse && verify.len() >= BATCH && store.has_exact_pred_stat(build.id_pat[1]?) {
        let bound = if probe_subject {
            projection_range(graph, build, Perm::Pso)?.rows.first()?[1] != NO_ID
        } else {
            bound_objects(graph, build)
        };
        if !bound {
            return None;
        }
        verify = &[];
    }
    let mut previous = NO_ID;
    for chunk in verify.chunks(BATCH) {
        if budget::exhausted(0) {
            return Some(Bindings::unsorted(vars, Vec::new()));
        }
        for &[_, key, value] in chunk {
            if key <= previous || value == NO_ID {
                return None;
            }
            previous = key;
            if !sparse {
                table[(key - lo) as usize] = value;
            }
        }
    }
    if budget::keep_ordinary_plan() {
        return None;
    }
    #[cfg(test)]
    wcoj_tests::CHAIN_BUILD.set((table.len(), verify.len()));
    if budget::exhausted(0) {
        return Some(Bindings::unsorted(vars, Vec::new()));
    }
    let estimate = if defer {
        selected.unwrap_or(data.len())
    } else {
        probe.est
    };
    rows.reserve(chain_capacity(estimate, vars.len()));
    #[cfg(test)]
    wcoj_tests::CHAIN_CAPACITY.set(rows.capacity());
    if !defer {
        runs = restrict(&mut data, &table, &mut rows);
    }
    // bind_runs gives cumulative match counts and exclusive source ends.
    let mut previous = 0;
    let all = [(data.len(), data.len())];
    for &(end, cursor) in runs.as_deref().unwrap_or(&all) {
        let len = end - previous;
        previous = end;
        for chunk in data[cursor - len..cursor].chunks(BATCH) {
            if budget::exhausted(rows.len()) {
                return Some(Bindings::unsorted(vars, Vec::new()));
            }
            project(chunk, &mut rows, &table, usize::MAX);
        }
    }
    budget::exhausted(rows.len());
    Some(Bindings::unsorted(vars, trim_join_rows(rows)))
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn project_sparse_matches(graph: &Graph, p: &Prepared, input: &Bindings) -> Option<Bindings> {
    use sparq_core::store::Perm;

    // Bound the sort and leave denser inputs to the parallel join.
    if input.rows.len() >= PAR_THRESHOLD || !p.prefer_bind(input.rows.len()) {
        return None;
    }
    let mut vars = p.pos_vars.iter().flatten();
    let key = vars.next()?;
    let k = input.col(key)?;
    if input.sorted_by.as_ref() == Some(key)
        || vars.clone().any(|v| input.col(v).is_some())
        || input.rows.iter().any(|row| row[k] == NO_ID)
    {
        return None;
    }
    // These are the natural scan orders with the variable suffix
    // already in projection order. Compact stores may lack PSO.
    let (perm, col) = match p.id_pat {
        [None, None, None] => (Perm::Spo, 0),
        [Some(_), None, None] => (Perm::Spo, 1),
        [None, Some(_), None] => (Perm::Pso, 1),
        [None, None, Some(_)] => (Perm::Osp, 1),
        _ => return None,
    };
    // Stable sort preserves build order within each posting. Count groups
    // before opening the scan so the indexed join can read it just once.
    let mut postings: Vec<_> = input.rows.iter().collect();
    postings.sort_by_key(|row| row[k]);
    let groups = || postings.chunk_by(|a, b| a[k] == b[k]);
    let distinct = groups().count();
    if prefer_indexed_probe(postings.len(), distinct) {
        return None;
    }

    let scan = graph.store().scan_perm(&p.id_pat, perm)?;
    #[cfg(test)]
    wcoj_tests::observe_scan(p.id_pat);
    if scan.rows.len() <= input.rows.len()
        || scan.rows[0][col] == NO_ID
        || keep_ordinary_probe(input)
    {
        return None;
    }
    #[cfg(test)]
    wcoj_tests::PROBED_SCANS.set(wcoj_tests::PROBED_SCANS.get() + 1);

    let finish = |rows: Vec<Row>| {
        let _ = budget::exhausted(rows.len());
        let mut output = input.vars.clone();
        output.extend(vars.cloned());
        Some(Bindings::unsorted(output, rows))
    };
    // Only an open SPO scan appends both predicate and object.
    if col == 0 && distinct == postings.len() {
        if let Some(rows) = project_subject_runs(&postings, k, &scan.rows) {
            return finish(rows);
        }
    }

    // Iterate the matching triples first, just as the hash probe would do.
    let mut data = scan.rows.as_ref();
    let mut rows = Vec::new();
    'groups: for group in groups() {
        if budget::exhausted(rows.len()) {
            break;
        }
        let id = group[0][k];
        data = &data[bind_seek(data, col, id)..];
        while let Some((triple, rest)) = data.split_first() {
            if triple[col] != id {
                break;
            }
            data = rest;
            for row in group {
                if rows.len().is_multiple_of(1024) && budget::exhausted(rows.len()) {
                    break 'groups;
                }
                let suffix = &triple[col + 1..];
                let mut out = Row::with_capacity(row.len() + suffix.len());
                out.extend_from_slice(row);
                out.extend_from_slice(suffix);
                rows.push(out);
            }
        }
    }
    finish(rows)
}

/// With unique build keys each subject run contributes at most once. Locate
/// the runs before expanding the narrow prefixes so the result needs only
/// one reservation, even when a few subjects have many outgoing edges.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn project_subject_runs(postings: &[&Row], k: usize, mut data: &[[Id; 3]]) -> Option<Vec<Row>> {
    if postings.len() < PROBE_BATCH || postings.iter().any(|row| !matches!(row.len(), 2 | 3)) {
        return None;
    }
    let mut runs = Vec::new();
    runs.try_reserve_exact(postings.len()).ok()?;
    let mut total = 0;
    for &row in postings {
        if budget::exhausted(0) {
            return Some(Vec::new());
        }
        let key = row[k];
        data = &data[bind_seek(data, 0, key)..];
        let Some(first) = data.first() else { break };
        if first[0] == key {
            let len = equal_run_len(data, |triple| triple[0] == key);
            runs.push((row, &data[..len]));
            total += len;
            data = &data[len..];
        }
    }
    if budget::check_with_width(total, postings[0].len() + 2).is_err() {
        return Some(Vec::new());
    }
    let mut rows = Vec::new();
    rows.try_reserve_exact(total).ok()?;
    #[cfg(test)]
    indexed_probe_tests::SUBJECT_RUNS.set(true);
    for (row, run) in runs {
        for chunk in run.chunks(1024) {
            if budget::exhausted(rows.len()) {
                return Some(Vec::new());
            }
            let (a, b) = (row[0], row[1]);
            if let Some(&c) = row.get(2) {
                rows.extend(
                    chunk
                        .iter()
                        .map(|&[_, p, o]| Row::from_slice(&[a, b, c, p, o])),
                );
            } else {
                rows.extend(
                    chunk
                        .iter()
                        .map(|&[_, p, o]| Row::from_slice(&[a, b, p, o])),
                );
            }
        }
    }
    Some(rows)
}

/// The object is not the leading key of PSO. Instead of materialising the
/// entire probe and hashing a tuple per row, match object IDs in place.
/// Keep larger builds on the partitioned and direct-addressing paths.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn project_object_matches(
    graph: &Graph,
    p: &Prepared,
    input: &Bindings,
    sibling: Option<&Bindings>,
) -> Option<Bindings> {
    use rayon::prelude::*;
    use sparq_core::store::Perm;

    let [Some(subject), None, Some(object)] = &p.pos_vars else {
        return None;
    };
    let key = input.col(object)?;
    let store = graph.store();
    let n = input.rows.len();
    if !needs_pso(p)
        || n >= PAR_THRESHOLD
        || input.vars.len() >= Row::new().inline_size()
        || input.col(subject).is_some()
        || !ordered_reads_allowed(graph)
        || store.is_compressed()
    {
        return None;
    }
    let scan = projection_range(graph, p, Perm::Pso)?;
    // Only substitute a strict build/probe split with fully bound keys.
    if scan.rows.len() <= n || !bound_objects(graph, p) {
        return None;
    }

    let mut vars = input.vars.clone();
    vars.push(subject.clone());
    // The build limit bounds both row offsets and posting lengths. Store
    // just (head, length) per key and allocate links only on a duplicate.
    const { assert!(PAR_THRESHOLD <= u16::MAX as usize) };
    // For a sparse probe, keep one exact posting per low-bit bucket.
    // Empty and nonmatching single-key buckets need no hash lookup.
    // The build limit leaves a posting length free to mark collisions.
    const SPILLED: u16 = u16::MAX;
    let direct = p.prefer_bind(n)
        && store
            .pred_stat(p.id_pat[1]?)
            .is_some_and(|s| n < s.ndv_obj / 2);
    // Bound space by the build size even for widely separated IDs.
    let buckets = 2 * n.next_power_of_two();
    let slot = |id: Id| id as usize & (buckets - 1);
    let mut slots = vec![(NO_ID, (0u16, 0u16)); if direct { buckets } else { 0 }];
    let mut table = FxHashMap::<Id, (u16, u16)>::with_capacity_and_hasher(n, Default::default());
    let mut distinct = 0;
    let mut next = Vec::new();
    const BATCH: usize = 1024;
    for (offset, row) in input.rows.iter().rev().enumerate() {
        if offset.is_multiple_of(BATCH) && budget::exhausted(0) {
            return Some(Bindings::unsorted(vars, Vec::new()));
        }
        let id = row[key];
        if id == NO_ID {
            return None;
        }
        // Prepend in reverse so even interleaved duplicates retain build order.
        let i = n - 1 - offset;
        let (head, len) = if direct {
            let (stored, posting) = &mut slots[slot(id)];
            if posting.1 == 0 || *stored == id {
                *stored = id;
                posting
            } else {
                // Move the entire list on the first collision. All later
                // keys in this bucket use the ordinary full-ID table.
                if posting.1 != SPILLED {
                    table.insert(*stored, *posting);
                    *stored = NO_ID;
                    posting.1 = SPILLED;
                }
                table.entry(id).or_default()
            }
        } else {
            table.entry(id).or_default()
        };
        if *len == 0 {
            distinct += 1;
        } else {
            if next.is_empty() {
                next.resize(n, 0);
            }
            next[i] = *head;
        }
        *head = i as u16;
        *len += 1;
    }
    if prefer_indexed_probe(n, distinct) || keep_ordinary_probe(input) {
        return None;
    }
    // When every key spilled, probe the full-ID table directly.
    if table.len() == distinct {
        slots.clear();
    }
    #[cfg(test)]
    {
        indexed_probe_tests::OBJECT_BUCKETS.set((slots.len(), table.len()));
        let heads = table
            .values()
            .chain(slots.iter().filter(|(id, _)| *id != NO_ID).map(|(_, p)| p))
            .map(std::mem::size_of_val)
            .sum::<usize>();
        wcoj_tests::OBJECT_POSTING_BYTES.set(heads + std::mem::size_of_val(next.as_slice()));
        wcoj_tests::observe_scan(p.id_pat);
        wcoj_tests::PROBED_SCANS.set(wcoj_tests::PROBED_SCANS.get() + 1);
    }
    if n == 0 || budget::exhausted(0) {
        return Some(Bindings::unsorted(vars, Vec::new()));
    }
    let bucket_posting = |o: Id| {
        let (stored, posting) = &slots[slot(o)];
        if *stored == o {
            Some(posting)
        } else if posting.1 == SPILLED {
            table.get(&o)
        } else {
            None
        }
    };
    let restricted = sibling.and_then(|left| {
        if slots.is_empty()
            || !(1..=BATCH).contains(&left.rows.len())
            || scan.rows[0][1] == NO_ID
            || input.vars.iter().any(|v| left.col(v).is_some())
        {
            return None;
        }
        let k = left.col(subject)?;
        if any_unbound(&left.rows, &[k]) {
            return None;
        }

        // Keep enough actual matches to pin the parent's build side.
        // Both ordinary and projected joins build left on a tie.
        // Cap both the trial scan and the candidate buffer at a fraction
        // of the ordinary scan, even if the subject ranges are dense.
        let limit = (scan.rows.len() / BIND_PROBE_COST).min(PAR_THRESHOLD);
        let mut selected = Vec::with_capacity(left.rows.len());
        let mut matches = 0;
        let mut data = scan.rows.iter();
        for (i, row) in data.by_ref().take(limit).enumerate() {
            if i.is_multiple_of(BATCH) && budget::exhausted(0) {
                return Some(Vec::new());
            }
            if let Some(&(_, len)) = bucket_posting(row[2]) {
                selected.push(*row);
                matches += len as usize;
                if matches >= left.rows.len() {
                    break;
                }
            }
        }
        if matches < left.rows.len() {
            return None;
        }

        // Seek only in the suffix, including when a subject straddles
        // the split. Duplicate subjects still participate in the parent.
        let tail = data.as_slice();
        let subjects = left.rows.iter().map(|row| row[k]).collect();
        let runs = subject_runs(subjects, tail);
        if budget::exhausted(0) {
            return Some(Vec::new());
        }
        let count = runs.last().map_or(0, |&(end, _)| end);
        if count > limit - selected.len() {
            return None;
        }
        selected.reserve(count);
        let mut previous = 0;
        for (end, cursor) in runs {
            selected.extend_from_slice(&tail[cursor - (end - previous)..cursor]);
            previous = end;
        }
        Some(selected)
    });
    let data = restricted.as_deref().unwrap_or(&scan.rows);
    #[cfg(test)]
    indexed_probe_tests::OBJECT_PROBES.set(data.len());
    // Bound cancellation latency both on long stretches of misses and
    // within a single high-fanout posting. Preserve build order on ties.
    let limits = budget::snapshot();
    // After pruning, keep two small chunks in one fold only if each
    // probe emits at most one row. Still poll at each chunk boundary.
    let paired = restricted.is_some() && next.is_empty() && data.len() <= 2 * BATCH;
    let rows = data
        .par_chunks(BATCH)
        .with_min_len(if paired { 2 } else { 1 })
        .try_fold(Vec::new, |mut rows, chunk| {
            limits.worker_check(0)?;
            let emit = |(s, &(mut i, len)): (Id, &(u16, u16))| {
                rows.reserve(len as usize);
                for j in 0..len {
                    if j != 0 {
                        i = next[i as usize];
                    }
                    if rows.len().is_multiple_of(BATCH) {
                        #[cfg(test)]
                        bind_join_run_grouping::observe_poll(rows.len());
                        limits.worker_check(rows.len())?;
                    }
                    let mut row = input.rows[i as usize].clone();
                    row.push(s);
                    rows.push(row);
                }
                Ok::<_, crate::BudgetExceeded>(())
            };
            if slots.is_empty() {
                chunk
                    .iter()
                    .filter_map(|&[_, s, o]| table.get(&o).map(|p| (s, p)))
                    .try_for_each(emit)?;
            } else {
                chunk
                    .iter()
                    .filter_map(|&[_, s, o]| bucket_posting(o).map(|p| (s, p)))
                    .try_for_each(emit)?;
            }
            Ok(rows)
        })
        .try_reduce(Vec::new, |mut a, mut b| {
            a.append(&mut b);
            Ok(a)
        })
        .unwrap_or_else(budget::failed_worker_rows);
    budget::exhausted(rows.len());
    Some(Bindings::unsorted(vars, rows))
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

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn chain_reservation_only_limits_the_working_set() {
        use std::time::{Duration, Instant};

        let estimate = (1 << 20) + 7;
        let deadline = QueryBudget {
            deadline: Some(Instant::now() + Duration::from_secs(60)),
            ..Default::default()
        };
        let cancelled = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(false)));
        let rows = QueryBudget {
            max_rows: Some(10),
            ..Default::default()
        };
        let bytes = QueryBudget {
            max_bytes: Some(27 * size_of::<Id>()),
            ..Default::default()
        };
        for (limit, expected) in [
            (deadline, estimate),
            (cancelled, estimate),
            (rows, 11),
            (bytes, 10),
        ] {
            budget::with_budget(&limit, || {
                budget::set_width(2);
                assert_eq!(chain_capacity(estimate, 3), expected);
                assert_eq!(budget::set_width(1), 2 * size_of::<Id>());
            });
        }
    }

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

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn scan_join_declines_without_requesting_a_retry() {
        use crate::dp::JoinTree::Leaf;

        // Two shared columns rule out the probes. An unbound first key also
        // keeps the wide leaf on the ordinary scan when the join falls back.
        let (mut dict, mut rows) =
            Graph::parse_to_triples("<urn:s> <urn:p> <urn:o> .", "ntriples").unwrap();
        let wide = dict.intern_iri("urn:wide");
        let subject = rows[0][0];
        rows.push([NO_ID, wide, rows[0][2]]);
        for i in 0..PAR_THRESHOLD {
            rows.push([subject, wide, dict.intern_blank(&i.to_string())]);
        }
        let graph = Graph::from_parts(dict, rows);
        let patterns = wcoj_tests::bgp("SELECT * { ?s <urn:p> ?o . ?s <urn:wide> ?o }");
        let prepared = prepare_bgp(&graph, &patterns).unwrap();
        let cap = QueryBudget {
            max_rows: Some(10),
            ..Default::default()
        };
        budget::with_query_budget(&cap, crate::EbvSemantics::Rec2013, true, || {
            let out = try_scan_join(&graph, &prepared, &Leaf(0), &Leaf(1), &[], None, None);
            assert!(out.is_some());
            assert!(!budget::replanned());
        });
    }

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn chain_asks_only_after_checking_the_table_and_build_keys() {
        let patterns = wcoj_tests::bgp("SELECT * { ?s <urn:link> ?k . ?k <urn:p> ?v }");
        for bound in [false, true] {
            let (mut dict, mut rows) = Graph::parse_to_triples(
                "<urn:s> <urn:link> <urn:k> .\n<urn:k> <urn:p> <urn:v> .",
                "ntriples",
            )
            .unwrap();
            let link = dict.intern_iri("urn:link");
            let other = dict.intern_iri("urn:other");
            let first = dict.intern_iri("urn:k");
            rows.push([if bound { other } else { NO_ID }, link, other]);
            let graph = Graph::from_parts(dict, rows);
            if !graph.store().has_perm(sparq_core::store::Perm::Pso) {
                return;
            }
            let prepared = prepare_bgp(&graph, &patterns).unwrap();
            let bytes = (other - first + 1) as usize * size_of::<Id>();
            for max in [bytes - 1, bytes] {
                let limit = QueryBudget {
                    max_bytes: Some(max),
                    ..Default::default()
                };
                budget::with_query_budget(&limit, crate::EbvSemantics::Rec2013, true, || {
                    let out = project_unique_chain(&graph, &prepared[0], &prepared[1], None);
                    let accepted = bound && max == bytes;
                    assert_eq!(budget::replanned(), accepted);
                    assert_eq!(out.map(|b| b.rows.len()), accepted.then_some(1));
                    assert!(budget::failure().is_none());
                });
            }
        }
    }

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn accepted_scan_probes_charge_the_input_even_without_matches() {
        let data: String = (0..2 * BIND_PROBE_COST + 1)
            .map(|i| format!("<urn:s{i}> <urn:p> <urn:o{i}> .\n"))
            .collect();
        let graph = Graph::load_str(&data, "nt").unwrap();
        if !graph.store().has_perm(sparq_core::store::Perm::Pso) {
            return;
        }
        let patterns = wcoj_tests::bgp("SELECT * { ?s <urn:p> ?o }");
        let prepared = prepare_bgp(&graph, &patterns).unwrap();
        let cap = QueryBudget {
            max_bytes: Some(size_of::<Id>()),
            ..Default::default()
        };
        for var in ["s", "o"] {
            let input = Bindings::unsorted(
                vec![Variable::new(var).unwrap()],
                vec![Row::from_slice(&[Id::MAX]), Row::from_slice(&[Id::MAX - 1])],
            );
            budget::RESTARTS.set(0);
            budget::with_query_budget(&cap, crate::EbvSemantics::Rec2013, true, || {
                let out = if var == "s" {
                    project_sparse_matches(&graph, &prepared[0], &input)
                } else {
                    project_object_matches(&graph, &prepared[0], &input, None)
                };
                let first = budget::RESTARTS.get() == 0;
                assert_eq!(out.is_some(), first);
                assert_eq!(budget::failure().is_some(), first);
            });
            assert_eq!(budget::RESTARTS.take(), 1);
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
        #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
        pub(super) static OBJECT_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
        pub(super) static OBJECT_BUCKETS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
        #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
        pub(super) static SUBJECT_RUNS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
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

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn unique_sparse_runs_reserve_once_and_preserve_probe_order() {
        use crate::dp::JoinTree::Leaf;
        use std::fmt::Write;

        let mut ttl = String::from("@prefix : <urn:> .\n");
        for n in 0..2049 {
            writeln!(ttl, ":hot :p {n} . :root :hot {n} .").unwrap();
        }
        for i in 0..PROBE_BATCH {
            writeln!(ttl, ":s{i} :q :x, :y .").unwrap();
        }
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        let patterns = wcoj_tests::bgp("SELECT * WHERE { ?s ?p ?o }");
        let prepared = prepare_bgp(&graph, &patterns).unwrap();
        let leaf = eval_join_tree(&graph, &prepared, &Leaf(0), &[], None);
        let subjects: Vec<_> = leaf
            .rows
            .chunk_by(|a, b| a[0] == b[0])
            .map(|g| g[0][0])
            .collect();
        let make = |n: usize, width: usize, duplicate: bool| {
            let mut vars = vec![Variable::new("v").unwrap(), Variable::new("s").unwrap()];
            vars.extend((2..width).map(|i| Variable::new(format!("v{i}")).unwrap()));
            let rows = (0..n)
                .rev()
                .map(|i| {
                    let id = if i + 1 == n {
                        Id::MAX
                    } else if duplicate && i == 3 {
                        subjects[1]
                    } else {
                        subjects[i]
                    };
                    Row::from_slice(&[i as Id + 1, id, NO_ID, 2][..width])
                })
                .collect();
            Bindings::unsorted(vars, rows)
        };
        let check = |p: &Prepared, scan: &Bindings, input: &Bindings, reserve: bool| {
            let expected = hash_join_with_parallelism(input, scan, false);
            SUBJECT_RUNS.take();
            let actual = project_sparse_matches(&graph, p, input).unwrap();
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.sorted_by, expected.sorted_by);
            assert!(actual.rows == expected.rows);
            assert_eq!(SUBJECT_RUNS.take(), reserve);
            if reserve {
                assert_eq!(actual.rows.capacity(), expected.rows.len());
            }
        };
        for (n, width, duplicate, reserve) in [
            (PROBE_BATCH, 2, false, true),
            (PROBE_BATCH + 1, 3, false, true),
            (PROBE_BATCH - 1, 2, false, false),
            (PROBE_BATCH, 4, false, false),
            (PROBE_BATCH, 3, true, false),
        ] {
            check(&prepared[0], &leaf, &make(n, width, duplicate), reserve);
        }

        // A fixed subject appends only the object, even with unique keys.
        let fixed = wcoj_tests::bgp("SELECT * WHERE { <urn:root> ?s ?o }");
        let fixed = prepare_bgp(&graph, &fixed).unwrap();
        let input = make(PROBE_BATCH, 2, false);
        let scan = eval_join_tree(&graph, &fixed, &Leaf(0), &[], None);
        check(&fixed[0], &scan, &input, false);

        // Interrupt range discovery and the middle of a long subject run.
        let input = make(subjects.len() + 1, 3, false);
        for (range, skip) in [(0..1, 3), (1024..2049, 0)] {
            bind_join_run_grouping::cancel_at(range, skip, |limits| {
                budget::with_budget(limits, || {
                    let out = project_sparse_matches(&graph, &prepared[0], &input).unwrap();
                    assert!(out.rows.is_empty());
                    assert_eq!(
                        budget::check(0).unwrap_err(),
                        "query budget exceeded (cancelled)"
                    );
                });
            });
        }
    }

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn counted_projections_check_the_full_width_before_building_rows() {
        fn check(n: usize, width: usize, project: impl Fn() -> (Vec<Row>, bool)) {
            let (expected, built) = project();
            assert!(built);
            assert_eq!(expected.len(), n);
            assert!(expected.iter().all(|row| row.len() == width));
            planning::limits_tests::check_boundaries(
                n,
                n * width * size_of::<Id>(),
                project,
                |(rows, built), fits| {
                    assert_eq!(built, fits);
                    if fits {
                        assert!(rows == expected);
                    } else {
                        assert!(rows.is_empty());
                    }
                },
            );
        }

        for n in [3, PAR_THRESHOLD] {
            let data: Vec<_> = (0..2 * n)
                .map(|i| [1, 2 + (i / n) as Id, i as Id + 4])
                .collect();
            let keys = [Row::from_slice(&[2])];
            check(n, 2, || {
                wcoj_tests::SIBLING_ROWS.take();
                let out = project_sibling_subjects(&keys, &data).unwrap();
                (out, wcoj_tests::SIBLING_ROWS.take().is_some())
            });
        }

        let data: Vec<_> = (1..=PROBE_BATCH as Id).map(|s| [s, 1, 2]).collect();
        for width in [2, 3] {
            let keys: Vec<_> = data
                .iter()
                .map(|row| Row::from_slice(&row[..width]))
                .collect();
            let postings: Vec<_> = keys.iter().collect();
            check(data.len(), width + 2, || {
                SUBJECT_RUNS.take();
                let out = project_subject_runs(&postings, 0, &data).unwrap();
                (out, SUBJECT_RUNS.take())
            });
        }
    }

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn object_buckets_preserve_colliding_postings_and_decline_dense_inputs() {
        use crate::dp::JoinTree::Leaf;
        use sparq_core::store::{Perm, BUILT};
        use std::fmt::Write;

        let mut ttl = String::from("@prefix : <urn:> .\n");
        for i in 0..PAR_THRESHOLD {
            writeln!(ttl, ":s{i} :p {} ; :q {i} .", i % 4096).unwrap();
        }
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        for (predicate, n, direct) in [
            ("p", 2, false), // all keys spill
            ("p", 6, false), // all keys spill, with duplicates
            ("p", 7, true),
            ("p", 257, true),
            ("p", 2048, false), // too few distinct objects
            ("q", PAR_THRESHOLD / BIND_PROBE_COST, false), // too few probes
        ] {
            let patterns =
                wcoj_tests::bgp(&format!("SELECT * WHERE {{ ?s <urn:{predicate}> ?o }}"));
            let prepared = prepare_bgp(&graph, &patterns).unwrap();
            let scan = eval_join_tree(&graph, &prepared, &Leaf(0), &[], None);
            let mut ids: Vec<_> = scan.rows.iter().map(|row| row[1]).collect();
            ids.sort_unstable();
            ids.dedup();
            if matches!(n, 2 | 6 | 7) {
                // The same low bits collide at both bucket sizes. Include
                // duplicates before and after the spill, then a private key.
                let a = ids[0];
                let mut collisions = ids.iter().copied().filter(|id| id & 15 == a & 15);
                let b = collisions.nth(1).unwrap();
                let c = collisions.next().unwrap();
                let other = ids.iter().copied().find(|id| id & 15 != a & 15).unwrap();
                ids = match n {
                    2 => vec![a, b],
                    6 => vec![a, c, b, b, a, a],
                    _ => vec![a, c, b, other, b, a, a],
                };
            }
            let input = Bindings::unsorted(
                vec![Variable::new("v").unwrap(), Variable::new("o").unwrap()],
                ids[..n]
                    .iter()
                    .enumerate()
                    .map(|(i, &id)| Row::from_slice(&[i as Id + 1, id]))
                    .collect(),
            );
            let expected = hash_join_with_parallelism(&input, &scan, false);
            // A sibling must not start a bucket probe after a complete spill.
            let sibling = (n == 6).then(|| {
                Bindings::unsorted(
                    vec![Variable::new("s").unwrap()],
                    vec![Row::from_slice(&[scan.rows[0][0]])],
                )
            });
            OBJECT_BUCKETS.take();
            let out = project_object_matches(&graph, &prepared[0], &input, sibling.as_ref());
            if !BUILT.contains(&Perm::Pso) {
                assert!(out.is_none());
                continue;
            }
            let actual = out.unwrap();
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.sorted_by, expected.sorted_by);
            assert!(actual.rows == expected.rows);
            let (buckets, hashed) = OBJECT_BUCKETS.take();
            assert_eq!(buckets > 0, direct, "{predicate} {n}");
            if n == 2 {
                assert_eq!(hashed, 2);
            } else if matches!(n, 6 | 7) {
                assert_eq!(hashed, 3);
            }
        }
    }

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn sparse_subject_windows_match_individual_seeks() {
        // Repeated subjects straddle window boundaries. Odd keys miss,
        // and distinct keys can land on the same insertion point.
        let rows: Vec<_> = (0..4099).map(|i| [1, 2 * (i / 3 + 1), i]).collect();
        let check = |ids: Vec<Id>, grouped: bool| {
            let mut keys: Vec<_> = ids.iter().map(|&id| Row::from_slice(&[id])).collect();
            keys.sort_unstable_by_key(|r| r[0]);
            keys.dedup();
            GROUPED_SEEKS.take();
            assert_eq!(subject_runs(ids, &rows), bind_runs(&keys, &rows, 1));
            assert_eq!(GROUPED_SEEKS.take(), grouped);
        };
        check(vec![], false);
        check(vec![2, 4, 6, 8, 10, 12, 14, 172], false);
        check(vec![2, 4, 6, 8, 10, 12, 14, 173], true);
        check(vec![2, 4, 6, 8, 10, 12, 14, 14], false);
        check(vec![1, 2, 3, 4, 339, 340, 341, 342, 344], true);
        check(vec![1, 2, 3, 4, 341, 342, 343, 344, Id::MAX], true);
        for n in 1..=32 {
            let mut ids: Vec<_> = (0..n).rev().map(|i| 97 * i + 2).collect();
            ids.extend_from_within(..);
            check(ids, n >= 8);
        }
    }

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn sorted_probe_blocks_preserve_first_matches_and_decline_wide_gaps() {
        // Equal subjects straddle block ends. The last block can overlap
        // its predecessor, including when the final probe misses.
        let rows: Vec<_> = (0..4099).map(|i| [1, 2 * (i / 5), i]).collect();
        let check = |n: usize, keys: [Id; 8], blocked| {
            let rows = &rows[..n];
            BLOCK_SEEKS.take();
            let starts = subject_starts::<1>(&keys, rows, 64).unwrap();
            assert_eq!(BLOCK_SEEKS.take(), blocked, "{n} {keys:?}");
            assert_eq!(starts, keys.map(|key| bind_seek(rows, 1, key)));
        };
        let boundary = rows[1023][1];
        for last in [boundary, boundary + 1, Id::MAX] {
            let keys = [0, 12, 12, 13, 24, 25, 38, last];
            check(rows.len(), keys, last == boundary);
        }
        let mut seed = 93_u64;
        for n in 65..1024 {
            let mut keys = [0; 8];
            for key in &mut keys {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                *key = (seed >> 32) as Id % (rows[n - 1][1] + 3);
            }
            keys.sort_unstable();
            keys[7] = keys[7].max(rows[63][1] + 1);
            check(n, keys, true);
        }
    }

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn sparse_star_batches_match_scalar_merge_in_order() {
        let right: Vec<_> = (1..=512).map(|i| [1, 2, i * 2]).collect();
        let mut seed = 79_u64;
        for n in 0..=65 {
            for step in [2, 32] {
                let mut left = Vec::new();
                let mut x = Vec::new();
                let mut y = Vec::new();
                for i in 1..=n {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let r = (seed >> 32) as Id;
                    let key = i * step + r % step;
                    left.push([1, 2, key]);
                    // Misses, repeated payloads, and probes beyond the anchor.
                    x.extend((0..r % 4).map(|j| [3, key, j + 1]));
                    y.extend((0..r % 3).map(|j| [4, key, j + 1]));
                }
                GROUPED_SEEKS.take();
                let expected = merge_star::<false>(&left, &right, &x, Some(&y));
                assert!(!GROUPED_SEEKS.take());
                let actual = merge_keyed_star(&left, &right, &x, Some(&y));
                let grouped = GROUPED_SEEKS.take();
                if step == 2 || !(8..=64).contains(&n) {
                    assert!(!grouped, "{step} {n}");
                } else if n >= 16 {
                    assert!(grouped, "{step} {n}");
                }
                assert_eq!(actual, expected, "{step} {n}");
            }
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

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn restricted_unique_probes_share_a_fold_only_for_two_batches() {
        use crate::dp::JoinTree::Leaf;
        use crate::{BudgetExceeded, QueryFailure};
        use sparq_core::store::{Perm, BUILT};
        use std::fmt::Write;

        // Put one subject first. Each build hits a suffix of its objects
        // and nothing else, so the unrestricted join is an exact oracle.
        let mut ttl = String::from("@prefix : <urn:> .\n");
        for i in 0..PAR_THRESHOLD {
            let s = if i < 2049 { "first" } else { "rest" };
            writeln!(ttl, ":{s} :p {i} .").unwrap();
        }
        let graph = Graph::load_str(&ttl, "trig").unwrap();
        let patterns = wcoj_tests::bgp("SELECT * WHERE { ?s <urn:p> ?o }");
        let prepared = prepare_bgp(&graph, &patterns).unwrap();
        let scan = eval_join_tree(&graph, &prepared, &Leaf(0), &[], None);
        pool(2).install(|| {
            for (n, duplicate, together) in [
                (1025, false, true),
                (2048, false, true),
                (2049, false, false),
                (1025, true, false),
            ] {
                let hits = &scan.rows[2049 - n..2049];
                let left = Bindings::unsorted(
                    vec![scan.vars[0].clone()],
                    vec![Row::from_slice(&[hits[0][0]])],
                );
                let mut input = Bindings::unsorted(
                    vec![scan.vars[1].clone()],
                    hits.iter().map(|r| Row::from_slice(&[r[1]])).collect(),
                );
                if duplicate {
                    input.rows.push(input.rows.last().unwrap().clone());
                }
                let run = || project_object_matches(&graph, &prepared[0], &input, Some(&left));
                if !BUILT.contains(&Perm::Pso) {
                    assert!(run().is_none());
                    continue;
                }
                let expected = hash_join_with_parallelism(&input, &scan, false);
                let actual = run().unwrap();
                assert_eq!(OBJECT_PROBES.take(), n);
                assert_eq!(actual.vars, expected.vars);
                assert_eq!(actual.rows, expected.rows);

                // Only a shared fold carries the output count into the
                // second batch. Cancellation there must discard both.
                bind_join_run_grouping::cancel_at(1024..1025, 0, |limits| {
                    budget::with_budget(limits, || {
                        let out = run().unwrap();
                        if together {
                            assert_eq!(
                                budget::failure(),
                                Some(QueryFailure::Budget(BudgetExceeded::Cancelled))
                            );
                            assert!(out.rows.is_empty());
                        } else {
                            assert_eq!(budget::failure(), None);
                            assert_eq!(out.rows, expected.rows);
                        }
                    });
                });
            }
        });
    }

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn object_probes_restrict_subjects_only_with_a_stable_parent_join() {
        use crate::dp::JoinTree::{Join, Leaf};
        use sparq_core::store::{Perm, BUILT};
        use std::fmt::Write;

        let mut ttl =
            String::from("@prefix : <urn:> . :wide :large 1 . :x :rare 0 ; :kind 1 . :y :kind 2 .");
        for i in 0..PAR_THRESHOLD {
            writeln!(ttl, ":s{i} :p {i} .").unwrap();
            if i % 10 == 0 {
                writeln!(ttl, ":x :q {i} .").unwrap();
            }
            if i % 500 == 0 {
                writeln!(ttl, ":s{i} :pick 1, 2 . :y :q {i} .").unwrap();
            }
            if i < PAR_THRESHOLD / 4 {
                writeln!(ttl, ":wide :p {i} .").unwrap();
            }
        }
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        // Keep enough columns for the projected parent to narrow its input.
        let build = Join(Box::new(Leaf(2)), Box::new(Leaf(3)));
        let right = Join(Box::new(Leaf(1)), Box::new(build));
        let tree = Join(Box::new(Leaf(0)), Box::new(right));
        let projection = [Variable::new("s").unwrap(), Variable::new("x").unwrap()];
        for (left, predicate, project, restrict) in [
            ("?s :pick ?v", "q", false, true),
            ("?s :pick ?v", "q", true, true),
            ("?s :pick ?v", "rare", false, false), // right builds first
            ("?s :large ?v", "q", false, false),   // wide subject range
            ("?s :pick ?o", "q", false, false),    // second shared column
        ] {
            let patterns = wcoj_tests::bgp(&format!(
                "PREFIX : <urn:> SELECT * WHERE {{ {left} . ?s :p ?o . ?x :{predicate} ?o ; :kind ?w }}"
            ));
            let prepared = prepare_bgp(&graph, &patterns).unwrap();
            let leaf = |i| eval_join_tree(&graph, &prepared, &Leaf(i), &[], None);
            let rhs = join_bindings(leaf(1), join_bindings(leaf(2), leaf(3)));
            let vars = project.then_some(projection.as_slice());
            let expected = match vars {
                Some(vars) => join_projected(leaf(0), rhs, vars),
                None => join_bindings(leaf(0), rhs),
            };
            if restrict {
                assert_eq!(expected.rows.len(), 400);
            }
            OBJECT_PROBES.take();
            let actual = eval_join_tree(&graph, &prepared, &tree, &[], vars);
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.sorted_by, expected.sorted_by);
            assert!(actual.rows == expected.rows, "{left} {predicate}");
            let probes = OBJECT_PROBES.take();
            if !BUILT.contains(&Perm::Pso) {
                assert_eq!(probes, 0);
            } else if restrict {
                assert!((1..prepared[1].est).contains(&probes), "{left} {project}");
            } else {
                assert_eq!(probes, prepared[1].est, "{left} {predicate}");
            }
        }
    }

    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    #[test]
    fn sparse_scan_yields_to_eligible_indexed_probe() {
        use crate::dp::JoinTree::{Join, Leaf};
        use wcoj_tests::{bgp, BINDING_SCANS, PROBED_SCANS};

        // Subject-bound scans keep the same order even with compact indexes.
        let mut ttl = String::from("@prefix : <urn:> .\n");
        for i in 0..4 {
            ttl.push_str(&format!(":left :u{i} :c0, :c1 . :right :u{i} :c0, :c1 .\n"));
        }
        for i in 0..50_000 {
            ttl.push_str(&format!(":posts :c{} :p{i} .\n", i % 8));
        }
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        let patterns = bgp("PREFIX : <urn:> SELECT * WHERE {
            :left ?u ?c . :right ?u ?c . :posts ?c ?p
        }");
        let prepared = prepare_bgp(&graph, &patterns).unwrap();
        let eval = |tree: &crate::dp::JoinTree| eval_join_tree(&graph, &prepared, tree, &[], None);
        let build = Join(Box::new(Leaf(0)), Box::new(Leaf(1)));
        let expected = hash_join_with_parallelism(&eval(&build), &eval(&Leaf(2)), false);
        assert_eq!(expected.rows.len(), 50_000);
        let tree = Join(Box::new(build), Box::new(Leaf(2)));
        let free = QueryBudget::unlimited();
        let cancellable = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(false)));
        for (workers, limits, indexed) in [
            (4, &free, true),
            (1, &free, false),
            (4, &cancellable, false),
        ] {
            pool(workers).install(|| {
                budget::with_budget(limits, || {
                    INDEXED_PROBES.take();
                    PROBED_SCANS.take();
                    BINDING_SCANS.take();
                    let actual = eval(&tree);
                    assert_eq!(INDEXED_PROBES.take(), usize::from(indexed));
                    assert_eq!(PROBED_SCANS.take(), usize::from(!indexed));
                    assert_eq!(BINDING_SCANS.take(), patterns.len());
                    assert_eq!(actual.vars, expected.vars);
                    assert_eq!(actual.sorted_by, expected.sorted_by);
                    assert_eq!(actual.rows, expected.rows);
                });
            });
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

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn exact_leaf_stats(graph: &Graph, leaf: &Prepared) -> bool {
    let store = graph.store();
    match leaf.id_pat[1] {
        Some(p) => store.has_exact_pred_stat(p),
        None => store.has_exact_pred_stats(),
    }
}

/// Two constant-object arms are sets of subject IDs. Intersect them
/// before emitting payloads, keeping the order of the chosen DP tree.
/// Called only for plain, interruptible projections with single-key splits.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
pub(super) fn try_keyed_star(
    graph: &Graph,
    prepared: &[Prepared],
    tree: &crate::dp::JoinTree,
) -> Option<Bindings> {
    use crate::dp::JoinTree::{Join, Leaf};
    use sparq_core::store::Perm;

    let Join(l, r) = tree else { return None };
    let leaf = |node: &crate::dp::JoinTree| match node {
        Leaf(i) => Some(&prepared[*i]),
        _ => None,
    };
    let (a, b, x, y) = match (l.as_ref(), r.as_ref()) {
        // An ordered payload pair and an independent key intersection.
        (Join(x, y), Join(a, b)) => (leaf(a)?, leaf(b)?, leaf(x)?, Some(leaf(y)?)),
        // The key lists join first. Their actual intersection determines
        // which side builds the hash table for the incoming edges.
        (Join(a, b), Leaf(i)) => (leaf(a)?, leaf(b)?, &prepared[*i], None),
        // Two serial hash joins below a final leaf lookup.
        (Leaf(i), Join(x, b)) => (&prepared[*i], leaf(b)?, leaf(x)?, None),
        _ => return None,
    };
    let [Some(key), None, None] = &a.pos_vars else {
        return None;
    };
    // A fresh base with both predicate orders gives exact range sizes
    // and deduplicated keys. Do not infer this from a reopened image.
    if b.pos_vars != a.pos_vars
        || !needs_pso(x)
        || !can_project_scans()
        || !graph.has_raw_memory_indexes()
        || !exact_leaf_stats(graph, a)
        || !exact_leaf_stats(graph, b)
        || graph.store().has_pending(&x.id_pat)
        || y.is_some_and(|p| graph.store().has_pending(&p.id_pat))
    {
        return None;
    }
    // Check the leading unbound column in each required order. An
    // unbound join key would require a compatibility join.
    let range = |p: &Prepared, perm| {
        let scan = projection_range(graph, p, perm)?;
        let std::borrow::Cow::Borrowed(rows) = scan.rows else {
            return None;
        };
        let col = p.id_pat.iter().flatten().count();
        rows.first()
            .is_none_or(|row| row[col] != NO_ID)
            .then_some(rows)
    };
    let (order, vars, sorted_by) = if let Some(y) = y {
        // The smaller key range bounds the number of seeks on either side.
        let n = a.est.min(b.est);
        if !needs_pso(y)
            || x.pos_vars[0].as_ref() != Some(key)
            || y.pos_vars[0].as_ref() != Some(key)
            || x.est.max(y.est) < PAR_THRESHOLD
            || !x.prefer_bind(n)
            || !y.prefer_bind(n)
        {
            return None;
        }
        let vars = vec![key.clone(), x.pos_vars[2].clone()?, y.pos_vars[2].clone()?];
        (Perm::Pso, vars, Some(key.clone()))
    } else {
        if x.pos_vars[2].as_ref() != Some(key)
            || x.est >= a.est.min(b.est)
            || a.est.max(b.est) >= PAR_THRESHOLD
        {
            return None;
        }
        let source = x.pos_vars[0].clone()?;
        if matches!(r.as_ref(), Leaf(_)) {
            // Only probe PSO directly when a single batch of unique keys
            // can build the table. Reuse a larger intersection in the
            // original join, which may build on the incoming edges instead.
            // POS checks the shared object for unbound values. PSO is
            // the original scan order when the subject lists build.
            let edges = range(x, Perm::Pso)?;
            if edges.len() <= PROBE_BATCH {
                return None;
            }
            range(x, Perm::Pos)?;
            let keys = try_project_scans(graph, prepared, l, &[], None, None)?;
            if keys.rows.len() > PROBE_BATCH {
                let edges = eval_join_tree(graph, prepared, r, &[], None);
                return Some(join_bindings(keys, edges));
            }
            let vars = vec![key.clone(), source];
            #[cfg(test)]
            wcoj_tests::KEYED_STAR_STEPS.set(Some(0)); // Direct probe, no merge steps.
            if keys.rows.is_empty() {
                return Some(Bindings::unsorted(vars, Vec::new()));
            }
            let subjects: FxHashSet<_> = keys.rows.iter().map(|row| row[0]).collect();
            let rows = probe_unique_batches(edges, None, |chunk, out| {
                for &[_, source, target] in chunk {
                    if subjects.contains(&target) {
                        out.push(Row::from_slice(&[target, source]));
                    }
                }
            });
            return Some(Bindings::unsorted(vars, rows));
        }
        // Even if every triple matches, x builds both hash tables and
        // the unique subjects probe them in ascending order. Within
        // a key the original PSO postings are in subject order, just as
        // in POS. Keep the hash result's column order and metadata.
        (Perm::Pos, vec![source, key.clone()], None)
    };
    let left = range(a, Perm::Pos)?;
    let right = range(b, Perm::Pos)?;
    let payload = range(x, order)?;
    let second = match y {
        Some(y) => Some(range(y, Perm::Pso)?),
        None => None,
    };
    if budget::keep_ordinary_plan() {
        return None;
    }
    let rows = merge_keyed_star(left, right, payload, second);
    Some(Bindings::new(vars, rows, sorted_by))
}

/// Advance an ordered merge after comparing its two heads. The first
/// row is already below the target, so start at its neighbour and gallop
/// only if that key also falls short.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[inline]
fn skip_below(rows: &[[Id; 3]], col: usize, key: Id) -> &[[Id; 3]] {
    #[cfg(test)]
    if col == 2 {
        wcoj_tests::SUBJECT_SKIPS.set(wcoj_tests::SUBJECT_SKIPS.get() + 1);
    }
    let below = |row: &[Id; 3]| row[col] < key;
    debug_assert!(below(&rows[0]));
    &rows[equal_run_len(rows, below)..]
}

/// Search the two independent PSO payloads together. Only use fixed
/// windows for sparse probes with a bounded walk on both sides. Keep
/// the ordinary exponential seeks for nearby keys and very wide gaps.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[inline]
fn paired_payload_starts(x: &[[Id; 3]], y: &[[Id; 3]], key: Id) -> Option<[usize; 2]> {
    const BLOCK: usize = 128;
    let sparse = |rows: &[[Id; 3]]| {
        rows.len() >= BLOCK
            && rows[BIND_PROBE_COST - 1][1] < key
            && rows.get(16 * BLOCK - 1).is_none_or(|r| r[1] >= key)
    };
    if !sparse(x) || !sparse(y) {
        return None;
    }
    // The lookahead above bounds the number of block ends visited.
    // Strict comparison keeps the start of a run spanning a boundary.
    let [a, b] = [x, y].map(|rows| {
        let blocks = rows
            .as_chunks::<BLOCK>()
            .0
            .iter()
            .take_while(|block| block[BLOCK - 1][1] < key)
            .count();
        // A partial tail can include earlier rows known to be below key.
        (blocks * BLOCK).min(rows.len() - BLOCK)
    });
    let seek = |rows: &[[Id; 3]], start: usize| {
        start + rows[start..start + BLOCK].partition_point(|row| row[1] < key)
    };
    Some([seek(x, a), seek(y, b)])
}

/// Intersect the two unique subject ranges and all required payloads.
/// Seek the payloads when both subject ranges agree and expand in the
/// original left-major order.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
pub(super) fn merge_keyed_star(
    left: &[[Id; 3]],
    right: &[[Id; 3]],
    payload: &[[Id; 3]],
    second: Option<&[[Id; 3]]>,
) -> Vec<Row> {
    // The subject lists are sets. Advance the shorter one first on
    // incoming edges. Keep the two-payload probe order unchanged.
    if second.is_none() && right.len() < left.len() {
        merge_star::<false>(right, left, payload, second)
    } else if second.is_some() && left.len() <= right.len() / BIND_PROBE_COST {
        merge_star::<true>(left, right, payload, second)
    } else {
        merge_star::<false>(left, right, payload, second)
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
fn merge_star<'a, const SPARSE: bool>(
    mut left: &'a [[Id; 3]],
    mut right: &'a [[Id; 3]],
    mut payload: &[[Id; 3]],
    mut second: Option<&[[Id; 3]]>,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut steps = 0usize;
    // Charge misses as well as rows in a single large product.
    let mut stop = |n| {
        steps += 1;
        steps.is_multiple_of(1024) && budget::exhausted(n)
    };
    let mut batch = None;
    'keys: while let Some(p) = payload.first() {
        if stop(rows.len()) {
            break;
        }
        // Either payload can rule out a gap, including the remaining
        // probes in a batch that was started before the last seek.
        let payload_key = match second {
            Some([q, ..]) => p[1].max(q[1]),
            Some([]) => break,
            None => p[1],
        };
        let probe: Option<(&[Id; 3], bool)> = batch.as_mut().and_then(Iterator::next);
        let key = if let Some((&[_, _, key], found)) = probe {
            if !found || key < payload_key {
                continue;
            }
            key
        } else {
            let (Some(u), Some(v)) = (left.first(), right.first()) else {
                break;
            };
            let key = u[2].max(v[2]).max(payload_key);
            // Incoming edges are the shortest range. Let them skip
            // gaps before advancing either subject list.
            if second.is_none() && p[1] < key {
                payload = skip_below(payload, 1, key);
                continue;
            }
            if u[2] < key {
                left = skip_below(left, 2, key);
                continue;
            }
            if v[2] < key {
                // Only batch once the leading probe has caught up to
                // the payload. A large payload gap can skip probes too.
                if SPARSE {
                    batch = sparse_subjects::<2>(&mut left, &mut right);
                    if batch.is_some() {
                        continue;
                    }
                }
                right = skip_below(right, 2, key);
                continue;
            }
            left = &left[1..];
            right = &right[1..];
            key
        };

        // Seek both payloads before testing either hit. Even when the
        // first misses, the second can skip a whole gap of candidate keys.
        if let Some(rhs) = &mut second {
            let [a, b] = if SPARSE {
                paired_payload_starts(payload, rhs, key)
            } else {
                None
            }
            .unwrap_or_else(|| [bind_seek(payload, 1, key), bind_seek(rhs, 1, key)]);
            payload = &payload[a..];
            *rhs = &rhs[b..];
        } else {
            payload = &payload[bind_seek(payload, 1, key)..];
        }
        let hit = |range: &[[Id; 3]]| range.first().is_some_and(|r| r[1] == key);
        if !(hit(payload) && second.is_none_or(hit)) {
            continue;
        }

        let (matches, rest) = payload.split_at(equal_run_len(payload, |r| r[1] == key));
        payload = rest;
        if let Some(rhs) = &mut second {
            let n = equal_run_len(rhs, |r| r[1] == key);
            for x in matches {
                for y in &rhs[..n] {
                    if stop(rows.len()) {
                        break 'keys;
                    }
                    rows.push(Row::from_slice(&[key, x[2], y[2]]));
                }
            }
            *rhs = &rhs[n..];
        } else {
            for x in matches {
                if stop(rows.len()) {
                    break 'keys;
                }
                rows.push(Row::from_slice(&[x[2], key]));
            }
        }
    }
    #[cfg(test)]
    wcoj_tests::KEYED_STAR_STEPS.set(Some(steps));
    rows
}

/// Check the layout without opening or decoding either range during planning.
#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
pub(super) fn ordered_scan_pair(graph: &Graph, left: &Prepared, right: &Prepared) -> bool {
    // Keep left-to-right scan order. If only the right leaf needs PSO,
    // decline before decoding a left range we might have to discard.
    let index = if needs_pso(left) {
        graph.store().has_perm(sparq_core::store::Perm::Pso)
    } else {
        !needs_pso(right)
    };
    index && left.pos_vars.iter().flatten().next() == right.pos_vars.iter().flatten().next()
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
    indexed_merge: Option<bool>,
    _sibling: Option<(&Bindings, bool)>,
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
            let keys = _sibling.and_then(|(left, projected)| {
                let [Some(subject), None, Some(object)] = &p.pos_vars else {
                    return None;
                };
                // With one shared key and one new column, join_projected
                // can choose which side to trim by row count only when
                // the left input is exactly at the inline width.
                // Nonempty key lists already have an in-place retain merge.
                if p.est < PROBE_BATCH
                    || (left.vars.len() == 1 && !left.rows.is_empty())
                    || left.rows.len() >= PAR_THRESHOLD
                    || !p.prefer_bind(left.rows.len())
                    || left.sorted_by.as_ref() != Some(subject)
                    || left.vars.first() != Some(subject)
                    || left.col(object).is_some()
                    || (projected && left.vars.len() == Row::new().inline_size())
                    || left.rows.first().is_some_and(|row| row[0] == NO_ID)
                {
                    return None;
                }
                Some(left.rows.as_slice())
            });
            if (p.est < PAR_THRESHOLD && keys.is_none())
                || filtered(*i)
                || !distinct_pattern_vars(&p.pos_vars)
            {
                return None;
            }
            let (scan, col) = ordered(p)?;
            if budget::keep_ordinary_plan() {
                return None;
            }
            #[cfg(test)]
            wcoj_tests::PROJECTED_SCANS.set(wcoj_tests::PROJECTED_SCANS.get() + 1);
            let vars: Vec<_> = p.pos_vars.iter().flatten().cloned().collect();
            let rows = keys
                .and_then(|keys| project_sibling_subjects(keys, &scan.rows))
                .unwrap_or_else(|| {
                    // Every triple is a row, so charge them up front.
                    if budget::check_with_width(scan.rows.len(), vars.len()).is_err() {
                        return Vec::new();
                    }
                    // Reuse the opened range even if the runs were dense.
                    scan.rows
                        .par_iter()
                        .map(|row| Row::from_slice(&row[col..]))
                        .collect()
                });
            let sorted_by = vars.first().cloned();
            return Some(Bindings::new(vars, rows, sorted_by));
        }
    };
    let (Leaf(i), Leaf(j)) = (l, r) else {
        return None;
    };
    // A generic tree would materialise both small leaves. Merge the
    // borrowed ranges when the payload is no larger than the key list.
    // Respect indexed probes and probes that save a full parallel scan.
    #[cfg(feature = "parallel")]
    let planned_merge = || prepared[*i].est >= PAR_THRESHOLD
        || indexed_merge.unwrap_or_else(|| {
            if prepared[*j].est < PAR_THRESHOLD {
                return prepared[*j].est <= prepared[*i].est
                    && graph.has_raw_memory_indexes()
                    && exact_leaf_stats(graph, &prepared[*i])
                    && exact_leaf_stats(graph, &prepared[*j]);
            }
            !prepared[*j].saves_parallel_scan(prepared[*i].est, BIND_PROBE_COST)
                && !graph.store().is_compressed()
                && !graph.store().has_pending(&prepared[*i].id_pat)
                && !graph.store().has_pending(&prepared[*j].id_pat)
        });
    #[cfg(not(feature = "parallel"))]
    let planned_merge = || indexed_merge.unwrap_or(false);
    // With two fixed positions the key list has at most one triple per
    // key, so checking PSO first preserves column and tie order.
    let (i, j) = if prepared[*i].pos_vars.iter().flatten().count() == 1
        && needs_pso(&prepared[*j])
        && planned_merge()
    {
        (j, i)
    } else {
        (i, j)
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

#[cfg(all(
    test,
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn unbound_probe_objects_keep_both_joins_on_the_ordinary_path() {
    use sparq_core::store::Perm;

    let (dict, mut rows) = Graph::parse_to_triples(
        "@prefix : <urn:> . :a :p :b . :c :p :b . :b :link :d .",
        "trig",
    )
    .unwrap();
    let probe = dict.lookup_iri("urn:p");
    let patterns = wcoj_tests::bgp("PREFIX : <urn:> SELECT * { ?s :p ?o . ?o :link ?v }");
    for bound in [true, false] {
        if !bound {
            rows.iter_mut().find(|row| row[1] == probe).unwrap()[2] = NO_ID;
        }
        let graph = Graph::from_parts(dict.clone(), rows.clone());
        if !graph.store().has_perm(Perm::Pso) {
            return;
        }
        let prepared = prepare_bgp(&graph, &patterns).unwrap();
        let build = &prepared[1];
        let probe = &prepared[0];
        let input = eval_join_tree(&graph, &prepared, &crate::dp::JoinTree::Leaf(1), &[], None);
        assert_eq!(
            project_unique_chain(&graph, build, probe, None).is_some(),
            bound
        );
        assert_eq!(
            project_object_matches(&graph, probe, &input, None).is_some(),
            bound
        );
    }
}

#[cfg(all(
    test,
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn pending_projected_ranges_match_materialized_joins() {
    use crate::dp::JoinTree::Leaf;
    use sparq_core::store::Perm;
    use wcoj_tests::{bgp, CHAIN_BUILD, OBJECT_POSTING_BYTES, PROJECTION_RANGES, SIBLING_ROWS};

    let mut data = String::from("@prefix : <urn:> . :s0 :key :v . :s1 :key :w .");
    for i in 0..512 {
        data.push_str(&format!(" :s{i} :p :s{i} ; :link :v ."));
    }
    let g = Graph::load_str(&data, "turtle").unwrap();
    if !g.store().has_perm(Perm::Pso) {
        return;
    }
    let patterns = bgp("PREFIX : <urn:> SELECT * WHERE { ?s :p ?o . ?o :link ?v . ?s :key ?k }");
    for (pending, fresh, related) in pending_cases(
        &g,
        "<urn:s0> <urn:p> <urn:s1> .",
        "<urn:s0> <urn:p> <urn:s0> .",
    ) {
        let prepared = prepare_bgp(&pending, &patterns).unwrap();
        let leaf = |i| eval_join_tree(&fresh, &prepared, &Leaf(i), &[], None);
        let compare = |actual: Bindings, reference: Bindings| {
            assert_eq!(wcoj_tests::rowset(&actual), wcoj_tests::rowset(&reference));
        };
        // PSO supplies the ordinary join input. Checking for unbound
        // objects must never open a second, owned POS range.
        CHAIN_BUILD.take();
        PROJECTION_RANGES.take();
        let chain = project_unique_chain(&pending, &prepared[1], &prepared[0], None).unwrap();
        assert_eq!(
            PROJECTION_RANGES.take(),
            [(Perm::Pso, false), (Perm::Pso, related)]
        );
        let (slots, verified) = CHAIN_BUILD.take();
        assert!(slots > 0);
        assert_eq!(verified, 512);
        compare(chain, join_bindings(leaf(1), leaf(0)));

        let keys = leaf(2);
        SIBLING_ROWS.take();
        let filtered = try_project_scans(
            &pending,
            &prepared,
            &Leaf(0),
            &[],
            None,
            Some((&keys, false)),
        )
        .unwrap();
        assert_eq!(SIBLING_ROWS.take(), Some(filtered.rows.len()));
        compare(
            join_bindings(keys, filtered),
            join_bindings(leaf(2), leaf(0)),
        );

        let mut objects = leaf(2);
        objects.vars[0] = Variable::new("o").unwrap();
        objects.sorted_by = None;
        OBJECT_POSTING_BYTES.take();
        PROJECTION_RANGES.take();
        let matches = project_object_matches(&pending, &prepared[0], &objects, None).unwrap();
        assert_eq!(PROJECTION_RANGES.take(), [(Perm::Pso, related)]);
        assert!(OBJECT_POSTING_BYTES.take() > 0);
        compare(matches, join_bindings(objects, leaf(0)));
    }
}

#[cfg(all(
    test,
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn pending_chain_checks_links_and_duplicate_dense_keys() {
    use crate::dp::JoinTree::Leaf;
    use sparq_core::store::Perm;
    use wcoj_tests::{bgp, rowset, PROJECTION_RANGES};

    let base = Graph::load_str(
        "@prefix : <urn:> . :a :p :b ; :link :b . :b :p :c ; :link :c . :c :p :a .",
        "trig",
    )
    .unwrap();
    if !base.store().has_perm(Perm::Pso) {
        return;
    }
    for (body, add, links) in [
        (
            "?s :link ?o . ?o :p ?v",
            "<urn:c> <urn:link> <urn:a> .",
            true,
        ),
        (
            "?o :link ?v . ?s :p ?o",
            "<urn:a> <urn:link> <urn:c> .",
            false,
        ),
    ] {
        // Keep the saved distinct count equal to the live row count.
        let mut pending = base.fork();
        pending
            .apply_delta_nquads(add, "<urn:b> <urn:link> <urn:c> .")
            .unwrap();
        let patterns = bgp(&format!("PREFIX : <urn:> SELECT * WHERE {{ {body} }}"));
        let prepared = prepare_bgp(&pending, &patterns).unwrap();
        let build = &prepared[0];
        let probe = &prepared[1];
        let driver = Bindings::unsorted(
            vec![Variable::new("s").unwrap()],
            vec![Row::from_slice(&[pending.dict().lookup_iri("urn:a")])],
        );
        PROJECTION_RANGES.take();
        let fast = project_unique_chain(&pending, build, probe, links.then_some(&driver));
        assert!(fast.is_none());
        let scans = PROJECTION_RANGES.take();
        if links {
            assert!(scans.is_empty());
        } else {
            assert_eq!(scans, [(Perm::Pso, true), (Perm::Pso, false)]);
        }
        let join = |g: &Graph| {
            let leaf = |i| eval_join_tree(g, &prepared, &Leaf(i), &[], None);
            join_bindings(leaf(0), leaf(1))
        };
        let actual = fast.unwrap_or_else(|| join(&pending));
        pending.compact().unwrap();
        assert_eq!(rowset(&actual), rowset(&join(&pending)));
        assert_eq!(actual.rows.len(), 2);
    }
}

#[cfg(all(
    test,
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn pending_projection_respects_the_interruptible_sort_limit() {
    use crate::dp::JoinTree::Leaf;
    use sparq_core::store::Perm;
    use wcoj_tests::{bgp, rowset, PROJECTION_RANGES};
    let mut g = Graph::load_str(
        "@prefix : <urn:> . :a :p :b . :b :link :c . :c :p :b .",
        "trig",
    )
    .unwrap();
    if !g.store().has_perm(Perm::Pso) {
        return;
    }
    let patterns = bgp("PREFIX : <urn:> SELECT * WHERE { ?s :p ?o . ?o :link ?v }");
    let prepared = prepare_bgp(&g, &patterns).unwrap();
    let leaf = |i| eval_join_tree(&g, &prepared, &Leaf(i), &[], None);
    let expected = rowset(&join_bindings(leaf(1), leaf(0)));
    let input = leaf(1);
    let check = |g: &Graph, allowed: bool| {
        PROJECTION_RANGES.take();
        let results = [
            project_unique_chain(g, &prepared[1], &prepared[0], None),
            project_object_matches(g, &prepared[0], &input, None),
        ];
        assert_eq!(PROJECTION_RANGES.take().is_empty(), !allowed);
        for result in results {
            assert_eq!(result.is_some(), allowed);
            if let Some(actual) = result {
                assert_eq!(rowset(&actual), expected);
            }
        }
    };
    let data: String = (0..65_536)
        .map(|i| format!("<urn:x{i}> <urn:q> <urn:y> .\n"))
        .collect();
    g.apply_delta_nquads(&data, "").unwrap();
    let live = crate::QueryBudget::cancelled_by(Default::default());
    budget::with_budget(&live, || check(&g, true));
    g.apply_delta_nquads("<urn:last> <urn:q> <urn:y> .", "")
        .unwrap();
    budget::with_budget(&live, || check(&g, false));
    check(&g, true);
}
