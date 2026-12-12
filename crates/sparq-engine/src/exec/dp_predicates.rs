//! Predicate edges between otherwise disconnected BGP components.

use super::*;
use crate::dp::Predicate;

/// Require every pattern supplying an operand. Only deterministic arithmetic
/// and leaves are eligible. In particular, never reorder calls or EXISTS.
fn endpoint(e: &Expression, mask: &impl Fn(&Variable) -> Option<u64>) -> Option<u64> {
    use Expression::*;
    match e {
        Variable(v) => mask(v),
        Literal(_) | NamedNode(_) => Some(0),
        UnaryPlus(a) | UnaryMinus(a) => endpoint(a, mask),
        Add(a, b) | Subtract(a, b) | Multiply(a, b) | Divide(a, b) => {
            Some(endpoint(a, mask)? | endpoint(b, mask)?)
        }
        _ => None,
    }
}

pub(super) fn predicate(
    e: &Expression,
    mask: &impl Fn(&Variable) -> Option<u64>,
) -> Option<Predicate> {
    use Expression::*;
    let (a, b) = match e {
        Equal(a, b)
        | SameTerm(a, b)
        | Greater(a, b)
        | GreaterOrEqual(a, b)
        | Less(a, b)
        | LessOrEqual(a, b) => (a, b),
        _ => return None,
    };
    let left = endpoint(a, mask)?;
    let right = endpoint(b, mask)?;
    (left != 0 && right != 0 && left & right == 0).then_some(Predicate { left, right })
}

/// Consume the residual filters only if the plan can evaluate every
/// conjunct at a complete predicate edge. Decline before scanning otherwise.
pub(super) fn try_join(
    graph: &Graph,
    local: &LocalVocab,
    patterns: &[TriplePattern],
    pat_filters: &[Option<(usize, ScanCmp)>],
    residual: &[Expression],
) -> Result<Option<Bindings>, String> {
    if residual.is_empty() || budget::evaluation_capacity_active() || view::default_is_empty() {
        return Ok(None);
    }
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return Ok(None);
    }
    let Some(cfg) = crate::dp::active() else {
        return Ok(None);
    };
    if !crate::dp::eligible(patterns.len(), cfg.max_subgraphs)
        || patterns.iter().any(has_quoted_triple_term)
        || pattern_components(patterns, |_| false).1 < 2
    {
        return Ok(None);
    }
    let exprs: Vec<_> = residual.iter().flat_map(top_conjuncts).collect();
    let prepared = prepare_bgp(graph, patterns)?;
    if prepared.iter().any(|p| p.unsatisfiable) {
        return Ok(None);
    }
    let Some((tree, sorts)) = plan_bgp_dp(graph, &prepared, pat_filters, cfg, &exprs) else {
        return Ok(None);
    };
    let mut result = eval_bgp_dp(
        graph,
        &prepared,
        &tree,
        &sorts,
        pat_filters,
        Some((local, &exprs)),
    )?;
    if result.rows.is_empty() {
        result.vars = collect_vars(patterns);
    }
    Ok(Some(result))
}

/// Evaluate the exact compiled comparisons on a single scratch row. Only
/// surviving solutions enter the working set, with full bag multiplicity.
pub(super) fn join(
    graph: &Graph,
    local: &LocalVocab,
    left: Bindings,
    right: Bindings,
    indices: &[usize],
    exprs: &[&Expression],
) -> Result<Bindings, String> {
    budget::check_with_width(left.rows.len(), left.vars.len())?;
    budget::check_with_width(right.rows.len(), right.vars.len())?;
    // Other predicate edges can bring two patterns sharing a natural key
    // to this split. Preserve the natural join and its budget in that case.
    if left.vars.iter().any(|v| right.col(v).is_some()) {
        let mut result = join_connected(left, right)?;
        for &i in indices {
            apply_filter(graph, local, &mut result, exprs[i])?;
        }
        return Ok(result);
    }
    let width = left.vars.len() + right.vars.len();
    let mut out = Bindings::unsorted(left.vars, Vec::new());
    out.vars.extend(right.vars);
    let conditions: Vec<_> = indices
        .iter()
        .map(|&i| compile_expr(exprs[i], &out, local))
        .collect();
    for mut row in left.rows {
        let prefix = row.len();
        'candidate: for (i, r) in right.rows.iter().enumerate() {
            if i % 1024 == 0 {
                budget::check_with_width(out.rows.len(), width)?;
            }
            row.truncate(prefix);
            row.extend_from_slice(r);
            for condition in &conditions {
                let value = eval_compiled(graph, local, &out, &row, condition)?;
                if !effective_boolean(&value, local.ebv_semantics) {
                    continue 'candidate;
                }
            }
            out.rows.push(row.clone());
        }
    }
    budget::check_with_width(out.rows.len(), width)?;
    Ok(out)
}
