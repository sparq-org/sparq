//! Evaluate the inner pattern of a semijoin for the solutions of the outer one.
//!
//! EXISTS only reads the inner solutions that are compatible with some outer
//! row. [`eval_restricted`] may omit every other solution, and must keep the
//! multiplicity of those it returns. It starts index lookups from the distinct
//! outer keys if the estimates, which include the matches of each key, make
//! that clearly cheaper than a plan without the keys. The lookups stop if they
//! cost much more than estimated, so a wrong estimate wastes little.

use super::*;

#[cfg(test)]
thread_local! {
    /// Seed whenever the shape allows it, without a limit, so that small
    /// graphs reach it.
    pub(super) static ALWAYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Trust the estimate, but still stop at the limit.
    pub(super) static OPTIMISTIC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Completed and abandoned plans that started from the outer keys.
    pub(super) static SEEDED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static ABANDONED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How much cheaper the lookups have to be, and how far they may exceed their
/// estimate.
const SEED_MARGIN: f64 = 4.0;

/// The solutions of `p`, except that any solution incompatible with every row
/// of `outer` may be missing.
pub(super) fn eval_restricted(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    outer: &Bindings,
    projection: Option<&[Variable]>,
) -> Result<Bindings, String> {
    // A bound walk records the path and its direction as a single operator.
    if matches!(p, GraphPattern::Path { .. }) {
        if let Some(b) = path_group::try_group(graph, local, p, Some(outer))? {
            budget::check_with_width(b.rows.len(), b.vars.len())?;
            return Ok(b);
        }
    }
    eval_operator(graph, p, &[], || restricted(graph, local, p, outer, projection))
}

fn restricted(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    outer: &Bindings,
    projection: Option<&[Variable]>,
) -> Result<Bindings, String> {
    use GraphPattern as G;
    if is_conjunctive(p) {
        budget::check(0)?;
        let mut patterns = Vec::new();
        let mut filters = Vec::new();
        flatten_conjunction(p, &mut patterns, &mut filters);
        if let Some(mut b) = seeded(graph, &patterns, outer)? {
            #[cfg(test)]
            SEEDED.set(SEEDED.get() + 1);
            for filter in &filters {
                filter_solutions(graph, local, p, &mut b, filter)?;
            }
            return Ok(b);
        }
        return eval_graph_pattern_unsubstituted(graph, local, p, projection);
    }
    match p {
        G::Union { left, right } => {
            let l = eval_restricted(graph, local, left, outer, projection)?;
            let r = eval_restricted(graph, local, right, outer, projection)?;
            Ok(union_bindings(l, r))
        }
        G::Filter { expr, inner }
            if matches!(
                inner.as_ref(),
                G::Union { .. } | G::Join { .. } | G::Filter { .. } | G::Bgp { .. }
            ) && can_skip_expression(expr) =>
        {
            let mut b = eval_restricted(graph, local, inner, outer, None)?;
            filter_solutions(graph, local, inner, &mut b, expr)?;
            Ok(b)
        }
        G::Join { .. } => match path_group::try_group(graph, local, p, Some(outer))? {
            Some(b) => Ok(b),
            None => eval_graph_pattern_unsubstituted(graph, local, p, projection),
        },
        _ => eval_graph_pattern_unsubstituted(graph, local, p, projection),
    }
}

/// Join a connected plain BGP to the distinct outer keys by index lookups, or
/// return `None` to plan it without them.
fn seeded(graph: &Graph, patterns: &[TriplePattern], outer: &Bindings) -> Result<Option<Bindings>, String> {
    if patterns.is_empty()
        || view::default_is_empty()
        || !bgp_uses_binary(patterns)
        || patterns.iter().any(|tp| has_quoted_triple_term(tp) || has_intra_triple_repeated_var(tp))
        || pattern_components(patterns, |_| false).1 != 1
    {
        return Ok(None);
    }
    let prepared = prepare_bgp(graph, patterns)?;
    if prepared.iter().any(|p| p.unsatisfiable) {
        return Ok(None);
    }
    // A plan without the keys reads at least this many triples.
    let scan = prepared.iter().map(|p| p.est).min().unwrap_or(0);
    let (_, cold) = plan(graph, &prepared, None);
    // Repeated keys are common, but reading them has a cost too.
    if (outer.rows.len() / 2) as f64 > cold {
        return Ok(None);
    }
    let columns: Vec<usize> = (0..outer.vars.len())
        .filter(|&col| {
            // Without the second test the answer stays the same, since an
            // unbound key matches everything, but the lookups become scans.
            prepared.iter().any(|p| p.var_pos(&outer.vars[col]).is_some()) && !any_unbound(&outer.rows, &[col])
        })
        .collect();
    // One scan can use every shared column. Splitting a wider key over
    // several scans could multiply rows before the second column joins.
    let candidates: Vec<Vec<usize>> = match columns.as_slice() {
        [] => return Ok(None),
        _ if patterns.len() == 1 => vec![columns],
        _ => columns.into_iter().map(|col| vec![col]).collect(),
    };
    let mut best: Option<(f64, Vec<usize>, Bindings)> = None;
    for cols in candidates {
        // A local ID is a term that the dictionary did not contain when it
        // was interned, so no triple has it.
        let mut rows: Vec<Row> = outer
            .rows
            .iter()
            .filter(|row| cols.iter().all(|&c| !is_local(row[c])))
            .map(|row| cols.iter().map(|&c| row[c]).collect())
            .collect();
        rows.sort_unstable();
        rows.dedup();
        let keys = Bindings::unsorted(cols.iter().map(|&c| outer.vars[c].clone()).collect(), rows);
        let (order, cost) = plan(graph, &prepared, Some(&keys));
        if best.as_ref().is_none_or(|(least, ..)| cost < *least) {
            best = Some((cost, order, keys));
        }
    }
    let Some((cost, order, mut b)) = best else {
        return Ok(None);
    };
    #[allow(unused_mut)]
    let mut accept = cost * SEED_MARGIN < cold;
    // The estimate without the keys follows one greedy order, and another plan
    // can be far cheaper. Every plan reads the smallest scan, so the lookups
    // may not cost much more than that either.
    let mut work = scan.max((cost * SEED_MARGIN) as usize).min(scan * BIND_PROBE_COST);
    #[cfg(test)]
    {
        accept |= ALWAYS.get() || OPTIMISTIC.get();
        if ALWAYS.get() {
            work = usize::MAX;
        }
    }
    if !accept {
        return Ok(None);
    }
    for i in order {
        b = match look_up(graph, b, &prepared[i], &mut work)? {
            Some(b) => b,
            None => {
                #[cfg(test)]
                ABANDONED.set(ABANDONED.get() + 1);
                return Ok(None);
            }
        };
    }
    Ok(Some(b))
}

/// A greedy join order and its estimated cost in triples read. A plan that
/// starts from `keys` looks up every pattern. Any other plan can also scan.
fn plan(graph: &Graph, prepared: &[Prepared], keys: Option<&Bindings>) -> (Vec<usize>, f64) {
    let mut cs = CsCtx::new(prepared);
    let mut ndv: FxHashMap<Variable, f64> = FxHashMap::default();
    let mut done = vec![false; prepared.len()];
    let mut order = Vec::with_capacity(prepared.len());
    let mut cost = 0.0;
    let mut rows = match keys {
        Some(keys) => {
            let rows = keys.rows.len() as f64;
            ndv.extend(keys.vars.iter().map(|v| (v.clone(), rows)));
            rows
        }
        None => {
            let seed = goo_seed(prepared);
            let rows = prepared[seed].est as f64;
            cost += rows;
            done[seed] = true;
            order.push(seed);
            cs.note_done(seed);
            record_pattern_ndv(graph, prepared, seed, rows, &mut ndv, &cs);
            rows
        }
    };
    while order.len() < prepared.len() {
        let (i, out, _) = goo_pick(graph, prepared, &done, &ndv, rows, &cs);
        let lookups = rows * BIND_PROBE_COST as f64;
        cost += if keys.is_some() { lookups + out } else { lookups.min(prepared[i].est as f64) + out };
        rows = out;
        done[i] = true;
        order.push(i);
        cs.note_done(i);
        record_pattern_ndv(graph, prepared, i, rows, &mut ndv, &cs);
    }
    (order, cost)
}

/// Join one pattern by looking up its known variables for each row. Return
/// `None` once that has taken all of the `work` left.
fn look_up(graph: &Graph, input: Bindings, pattern: &Prepared, work: &mut usize) -> Result<Option<Bindings>, String> {
    let store = graph.store();
    // Reading a range of these stores copies it.
    let copies = store.is_compressed() || store.has_overlay();
    let columns: [Option<usize>; 3] =
        std::array::from_fn(|pos| pattern.pos_vars[pos].as_ref().and_then(|v| input.col(v)));
    let new: SmallVec<[usize; 3]> =
        (0..3).filter(|&pos| pattern.pos_vars[pos].is_some() && columns[pos].is_none()).collect();
    let mut vars = input.vars;
    vars.extend(new.iter().map(|&pos| pattern.pos_vars[pos].clone().unwrap()));
    let mut rows: Vec<Row> = Vec::new();
    for (i, row) in input.rows.iter().enumerate() {
        if i.is_multiple_of(256) {
            budget::check(rows.len())?;
        }
        let mut bound = pattern.id_pat;
        for (slot, col) in bound.iter_mut().zip(columns) {
            if let Some(col) = col {
                *slot = Some(row[col]);
            }
        }
        let mut spend = |triples: usize| {
            let left = work.checked_sub(BIND_PROBE_COST + triples);
            *work = left.unwrap_or(0);
            left.is_some()
        };
        if copies && !spend(store.estimate(&bound)) {
            return Ok(None);
        }
        let scan = store.scan(&bound);
        if !copies && !spend(scan.rows.len()) {
            return Ok(None);
        }
        rows.extend(scan.rows.iter().map(|triple| {
            let spo = scan.to_spo(triple);
            let mut out = row.clone();
            out.extend(new.iter().map(|&pos| spo[pos]));
            out
        }));
    }
    budget::check_with_width(rows.len(), vars.len())?;
    Ok(Some(Bindings::unsorted(vars, rows)))
}
