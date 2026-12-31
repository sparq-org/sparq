//! Evaluate one operand of a join for the solutions of the other one.
//!
//! EXISTS, a join, OPTIONAL and MINUS only read the solutions of an operand
//! that are compatible with some row of the other one. [`eval_restricted`] may
//! omit every other solution, and must keep the multiplicity of those it
//! returns. It starts index lookups from the distinct keys of the known side if
//! the estimates, which include the matches of each key, make that clearly
//! cheaper than a plan without the keys. The lookups stop if they cost much
//! more than estimated, so a wrong estimate wastes little.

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

/// How much more a plan without the keys has to read than the number of keys, to count the
/// triples of each key.
const COUNT_MARGIN: f64 = 128.0;

/// The solutions of `p`, except that any solution incompatible with every row
/// of `outer` may be missing.
pub(super) fn eval_restricted(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    outer: &Bindings,
    projection: Option<&[Variable]>,
) -> Result<Bindings, String> {
    if let Some(b) = try_restricted(graph, local, p, outer, 2.0)? {
        return Ok(b);
    }
    eval_operator(graph, p, &[], || eval_graph_pattern_unsubstituted(graph, local, p, projection))
}

/// Can one operand be evaluated for the solutions of the other? They can come
/// in another order, which decides the rows of an unordered LIMIT, so canonical
/// answers keep the ordinary plan.
pub(super) fn allowed(local: &LocalVocab) -> bool {
    sip::enabled()
        && local.correlation.is_empty()
        && !local.substitute_exists_domains
        && !budget::evaluation_capacity_active()
        && !budget::canonical_answers()
        && !recording()
}

/// The solutions of `p` for a join, an OPTIONAL or a MINUS with `known`, or
/// `None` to evaluate `p` as usual.
pub(super) fn operand(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    known: &Bindings,
) -> Result<Option<Bindings>, String> {
    if !allowed(local) || !repeatable(p) {
        return Ok(None);
    }
    // Two large operands are more common here than many rows for each key.
    try_restricted(graph, local, p, known, 1.0 / BIND_PROBE_COST as f64)
}

/// The solutions of a filtered `p` that are compatible with a row of `known`,
/// if its filter drops all others, or `None` to evaluate `p` as usual.
pub(super) fn compatible(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    known: &Bindings,
) -> Result<Option<Bindings>, String> {
    let mark = trace::enabled().then(trace::checkpoint);
    let b = restricted(graph, local, p, known, 1.0 / BIND_PROBE_COST as f64)?;
    if let Some(mark) = mark.filter(|_| b.is_none()) {
        trace::rewind(mark);
    }
    Ok(b)
}

/// A proof lists the triples that the ordinary plan reads.
fn recording() -> bool {
    #[cfg(feature = "zk")]
    return crate::zk::enabled();
    #[cfg(not(feature = "zk"))]
    false
}

/// [`eval_restricted`], or `None` if no part of `p` should start from the keys.
/// `most` limits the rows of `outer` that are read to find the keys, for each
/// triple that a plan without them would read.
fn try_restricted(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    outer: &Bindings,
    most: f64,
) -> Result<Option<Bindings>, String> {
    // A bound walk records the path and its direction as a single operator.
    if matches!(p, GraphPattern::Path { .. }) {
        let b = path_group::try_group(graph, local, p, Some(outer))?;
        if let Some(b) = &b {
            budget::check_with_width(b.rows.len(), b.vars.len())?;
        }
        return Ok(b);
    }
    let mark = trace::enabled().then(trace::checkpoint);
    let mut found = true;
    let b = eval_operator(graph, p, &[], || {
        Ok(restricted(graph, local, p, outer, most)?.unwrap_or_else(|| {
            found = false;
            Bindings::unsorted(Vec::new(), Vec::new())
        }))
    })?;
    if let Some(mark) = mark.filter(|_| !found) {
        trace::rewind(mark);
    }
    Ok(found.then_some(b))
}

fn restricted(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    outer: &Bindings,
    most: f64,
) -> Result<Option<Bindings>, String> {
    use GraphPattern as G;
    if is_conjunctive(p) {
        budget::check(0)?;
        let mut patterns = Vec::new();
        let mut filters = Vec::new();
        flatten_conjunction(p, &mut patterns, &mut filters);
        let Some(mut b) = seeded(graph, &patterns, outer, most)? else {
            return Ok(None);
        };
        #[cfg(test)]
        SEEDED.set(SEEDED.get() + 1);
        for filter in &filters {
            filter_solutions(graph, local, p, &mut b, filter)?;
        }
        return Ok(Some(b));
    }
    // Within a subquery, only the variables that it returns are those outside.
    let visible = |variables: &[Variable]| -> Option<Bindings> {
        let columns: Vec<usize> = (0..outer.vars.len()).filter(|&c| variables.contains(&outer.vars[c])).collect();
        let rows = || outer.rows.iter().map(|row| columns.iter().map(|&c| row[c]).collect()).collect();
        let vars = columns.iter().map(|&c| outer.vars[c].clone()).collect();
        (!columns.is_empty()).then(|| Bindings::unsorted(vars, rows()))
    };
    let b = match p {
        G::Join { left, right } => {
            if let Some(b) = path_group::try_group(graph, local, p, Some(outer))? {
                return Ok(Some(b));
            }
            if let Some(l) = try_restricted(graph, local, left, outer, most)? {
                return join_operand(graph, local, l, right).map(Some);
            }
            let Some(r) = try_restricted(graph, local, right, outer, most)? else {
                return Ok(None);
            };
            return join_operand(graph, local, r, left).map(Some);
        }
        G::Union { left, right } => {
            let l = try_restricted(graph, local, left, outer, most)?;
            let r = try_restricted(graph, local, right, outer, most)?;
            if l.is_none() && r.is_none() {
                return Ok(None);
            }
            let l = l.map_or_else(|| eval_graph_pattern(graph, local, left), Ok)?;
            let r = r.map_or_else(|| eval_graph_pattern(graph, local, right), Ok)?;
            return Ok(Some(union_bindings(l, r)));
        }
        G::Filter { inner, .. }
        | G::LeftJoin { left: inner, .. }
        | G::Minus { left: inner, .. }
        | G::Extend { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner } => try_restricted(graph, local, inner, outer, most)?,
        // Every solution of a group has its key.
        G::Project { inner, variables } | G::Group { inner, variables, .. } => match visible(variables) {
            Some(outer) => try_restricted(graph, local, inner, &outer, most)?,
            None => None,
        },
        _ => None,
    };
    let Some(mut b) = b else {
        return Ok(None);
    };
    Ok(Some(match p {
        G::Filter { inner, expr } => {
            filter_solutions(graph, local, inner, &mut b, expr)?;
            b
        }
        G::LeftJoin { right, expression, .. } => eval_optional_from(graph, local, b, right, expression.as_ref(), None)?,
        G::Minus { right, .. } => {
            let r = eval_operand(graph, local, right, &b)?;
            minus_bindings(b, r)
        }
        G::Extend { variable, expression, .. } => extend_bindings(graph, local, b, variable, expression)?,
        G::Distinct { .. } => {
            distinct_bindings(&mut b);
            b
        }
        G::Project { variables, .. } => project_bindings(b, variables),
        G::Group { variables, aggregates, .. } => group_aggregate(graph, local, b, variables, aggregates)?,
        _ => b,
    }))
}

/// Join `known` to the solutions of another operand.
pub(super) fn join_operand(
    graph: &Graph,
    local: &mut LocalVocab,
    known: Bindings,
    p: &GraphPattern,
) -> Result<Bindings, String> {
    if let Some(joined) = try_sip_join(graph, local, &known, p, SipJoin::Inner)? {
        return Ok(joined);
    }
    let b = eval_operand(graph, local, p, &known)?;
    Ok(join_bindings(known, b))
}

/// Can parts of `p` be evaluated for fewer solutions, and in another order? A
/// call must not have an effect or a failure that would then be missing.
pub(super) fn repeatable(p: &GraphPattern) -> bool {
    struct Repeatable;
    impl crate::algebra_walk::Visitor for Repeatable {
        fn pattern(&mut self, p: &GraphPattern) -> bool {
            !matches!(p, GraphPattern::Service { .. })
        }
        fn expression(&mut self, e: &Expression) -> bool {
            !matches!(e, Expression::FunctionCall(f, _) if !can_skip_call(f))
        }
        fn aggregate(&mut self, a: &AggregateExpression) -> bool {
            use AggregateFunction as F;
            // SAMPLE and GROUP_CONCAT show the order of their solutions.
            !matches!(
                a,
                AggregateExpression::FunctionCall { name: F::Sample | F::GroupConcat { .. } | F::Custom(_), .. }
            )
        }
    }
    crate::algebra_walk::all_pattern(p, &mut Repeatable)
}

/// Join a connected plain BGP to the distinct outer keys by index lookups, or
/// return `None` to plan it without them.
fn seeded(
    graph: &Graph,
    patterns: &[TriplePattern],
    outer: &Bindings,
    most: f64,
) -> Result<Option<Bindings>, String> {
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
    let (_, cold) = plan(graph, &prepared, None, None);
    // Repeated keys are common, but reading them has a cost too.
    let too_many = outer.rows.len() as f64 > cold * most;
    #[cfg(test)]
    let too_many = too_many && !ALWAYS.get();
    if too_many {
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
        // Values such as the types of nodes can have very different numbers of triples.
        let first = (keys.rows.len() as f64 * COUNT_MARGIN < cold).then(|| count(graph, &prepared, &keys)).flatten();
        let (order, cost) = plan(graph, &prepared, Some(&keys), first);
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
    if !accept || budget::keep_ordinary_plan() {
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

/// The pattern with the fewest triples for the keys, and their number.
pub(super) fn count(graph: &Graph, prepared: &[Prepared], keys: &Bindings) -> Option<(usize, f64)> {
    let found = |(i, p): (usize, &Prepared)| {
        let columns: Option<SmallVec<[usize; 3]>> = keys.vars.iter().map(|v| p.var_pos(v)).collect();
        let columns = columns?;
        let mut pattern = p.id_pat;
        let triples = keys.rows.iter().fold(0, |sum: usize, row| {
            columns.iter().zip(row).for_each(|(&pos, &id)| pattern[pos] = Some(id));
            sum.saturating_add(graph.store().estimate(&pattern))
        });
        Some((i, triples as f64))
    };
    prepared.iter().enumerate().filter_map(found).min_by(|a, b| a.1.total_cmp(&b.1))
}

/// A greedy join order and its estimated cost in triples read. A plan that
/// starts from `keys` looks up every pattern, `first` the one whose triples
/// were counted. Any other plan can also scan.
fn plan(
    graph: &Graph,
    prepared: &[Prepared],
    keys: Option<&Bindings>,
    mut first: Option<(usize, f64)>,
) -> (Vec<usize>, f64) {
    let price = probe_price(graph) as f64;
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
        let (i, out) = first.take().unwrap_or_else(|| {
            let (i, out, _) = goo_pick(graph, prepared, &done, &ndv, rows, &cs);
            (i, out)
        });
        let lookups = rows * price;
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
pub(super) fn look_up(graph: &Graph, input: Bindings, pattern: &Prepared, work: &mut usize) -> Result<Option<Bindings>, String> {
    let store = graph.store();
    let price = probe_price(graph);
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
        let mut spend = |cost: usize| {
            let left = work.checked_sub(cost);
            *work = left.unwrap_or(0);
            left.map_or(ControlFlow::Break(()), |_| ControlFlow::Continue(()))
        };
        if spend(price).is_break() {
            return Ok(None);
        }
        let done = store.scan_batches(&bound, None, |scan| {
            spend(scan.rows.len())?;
            rows.extend(scan.rows.iter().map(|triple| {
                let spo = scan.to_spo(triple);
                let mut out = row.clone();
                out.extend(new.iter().map(|&pos| spo[pos]));
                out
            }));
            ControlFlow::Continue(())
        });
        if done.is_break() {
            return Ok(None);
        }
    }
    budget::check_with_width(rows.len(), vars.len())?;
    Ok(Some(Bindings::unsorted(vars, rows)))
}
