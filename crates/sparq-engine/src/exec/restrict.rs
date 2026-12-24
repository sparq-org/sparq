//! Evaluate a pattern for the benefit of bindings that are already known.
//!
//! OPTIONAL, MINUS, EXISTS and joins only read the solutions of one operand
//! that are compatible with some row of the other. [`eval_restricted`] may omit
//! every other solution, and must keep the multiplicity of those it returns.
//! It starts index lookups from the distinct join keys when they are few
//! compared with the smallest scan, and otherwise plans the pattern unchanged.

use super::*;

#[cfg(test)]
thread_local! {
    /// Seed whenever the shape allows it, so that small graphs reach it.
    pub(super) static ALWAYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static SEEDED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Is the outer relation small enough that its keys can drive the lookups?
fn worth_seeding(keys: usize, scan: usize) -> bool {
    #[cfg(test)]
    if ALWAYS.get() {
        return true;
    }
    keys.saturating_mul(BIND_PROBE_COST) < scan
}

/// The solutions of `p`, except that any solution incompatible with every row
/// of one of the `outers` may be missing.
pub(super) fn eval_restricted(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    outers: &[&Bindings],
    projection: Option<&[Variable]>,
) -> Result<Bindings, String> {
    #[cfg(feature = "zk")]
    let recording = crate::zk::enabled();
    #[cfg(not(feature = "zk"))]
    let recording = false;
    // Substitution inside EXISTS removes captured columns, and a proof trace
    // has to witness complete scans.
    if local.substitute_exists_domains || recording {
        return eval_graph_pattern(graph, local, p);
    }
    eval_operator(graph, p, &[], || {
        restricted(graph, local, p, outers, projection)
    })
}

fn restricted(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    outers: &[&Bindings],
    projection: Option<&[Variable]>,
) -> Result<Bindings, String> {
    use GraphPattern as G;
    if is_conjunctive(p) {
        budget::check(0)?;
        let mut patterns = Vec::new();
        let mut filters = Vec::new();
        flatten_conjunction(p, &mut patterns, &mut filters);
        if let Some(keys) = seed_table(graph, &patterns, outers)? {
            #[cfg(test)]
            SEEDED.set(SEEDED.get() + 1);
            if keys.rows.is_empty() {
                return Ok(Bindings::unsorted(collect_vars(&patterns), Vec::new()));
            }
            return eval_flat_conjunctive_from(graph, local, &patterns, filters, None, Some(keys));
        }
        return eval_graph_pattern_unsubstituted(graph, local, p, projection);
    }
    match p {
        G::Union { left, right } => {
            let l = eval_restricted(graph, local, left, outers, projection)?;
            let r = eval_restricted(graph, local, right, outers, projection)?;
            Ok(union_bindings(l, r))
        }
        G::Filter { expr, inner }
            if matches!(
                inner.as_ref(),
                G::Union { .. } | G::Join { .. } | G::Filter { .. } | G::Bgp { .. }
            ) && can_skip_expression(expr) =>
        {
            let mut b = eval_restricted(graph, local, inner, outers, None)?;
            filter_solutions(graph, local, inner, &mut b, expr)?;
            Ok(b)
        }
        _ => eval_graph_pattern_unsubstituted(graph, local, p, projection),
    }
}

/// Distinct outer keys for a connected plain BGP, or `None` to plan it cold.
fn seed_table(
    graph: &Graph,
    patterns: &[TriplePattern],
    outers: &[&Bindings],
) -> Result<Option<Bindings>, String> {
    if patterns.is_empty()
        || view::default_is_empty()
        || !bgp_uses_binary(patterns)
        || patterns.iter().any(has_quoted_triple_term)
        || pattern_components(patterns, |_| false).1 != 1
    {
        return Ok(None);
    }
    let mut scan = usize::MAX;
    let mut slots = Vec::with_capacity(patterns.len());
    for tp in patterns {
        let (id_pat, vars, unsatisfiable) = prepare_pattern(graph, tp)?;
        if unsatisfiable {
            return Ok(None);
        }
        scan = scan.min(graph.store().estimate(&id_pat));
        slots.push(vars);
    }
    let mut best: Option<Bindings> = None;
    for outer in outers {
        // Repeated keys are common, but reading far more rows than the scan
        // has could cost more than the scan.
        if outer.rows.len() / 2 > scan {
            continue;
        }
        let columns: Vec<usize> = outer
            .vars
            .iter()
            .enumerate()
            .filter(|(col, v)| {
                slots.iter().flatten().flatten().any(|slot| slot == *v)
                    && !any_unbound(&outer.rows, &[*col])
            })
            .map(|(col, _)| col)
            .collect();
        // One scan can use every shared column. Splitting a wider key over
        // several scans could multiply rows before the second column joins.
        let candidates: Vec<Vec<usize>> = if patterns.len() == 1 {
            if columns.is_empty() { Vec::new() } else { vec![columns] }
        } else {
            columns.into_iter().map(|col| vec![col]).collect()
        };
        for cols in candidates {
            let mut rows: Vec<Row> = outer
                .rows
                .iter()
                .filter(|row| cols.iter().all(|&c| !is_local(row[c])))
                .map(|row| cols.iter().map(|&c| row[c]).collect())
                .collect();
            rows.sort_unstable();
            rows.dedup();
            if worth_seeding(rows.len(), scan)
                && best.as_ref().is_none_or(|b| rows.len() < b.rows.len())
            {
                let vars: Vec<_> = cols.iter().map(|&c| outer.vars[c].clone()).collect();
                let sorted_by = Some(vars[0].clone());
                best = Some(Bindings::new(vars, rows, sorted_by));
            }
        }
    }
    Ok(best)
}

/// Join on several shared variables by looking up each row's complete key.
pub(super) fn bind_join_keys(
    graph: &Graph,
    store: &sparq_core::store::TripleStore,
    input: Bindings,
    pattern: &Prepared,
    filter: Option<(usize, ScanCmp)>,
) -> Result<Bindings, String> {
    let columns: [Option<usize>; 3] =
        std::array::from_fn(|pos| pattern.pos_vars[pos].as_ref().and_then(|v| input.col(v)));
    let new: SmallVec<[usize; 3]> = (0..3)
        .filter(|&pos| pattern.pos_vars[pos].is_some() && columns[pos].is_none())
        .collect();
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
        let scan = store.scan(&bound);
        for (n, triple) in scan.rows.iter().enumerate() {
            if n.is_multiple_of(1024) && n > 0 {
                budget::check(rows.len())?;
            }
            let spo = scan.to_spo(triple);
            if filter.is_some_and(|(pos, cmp)| !cmp.test_id(graph, spo[pos])) {
                continue;
            }
            let mut out = row.clone();
            out.extend(new.iter().map(|&pos| spo[pos]));
            rows.push(out);
        }
    }
    budget::check_with_width(rows.len(), vars.len())?;
    Ok(Bindings::new(vars, rows, input.sorted_by))
}
