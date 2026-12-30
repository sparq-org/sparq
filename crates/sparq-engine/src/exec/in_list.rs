//! Evaluate a filtered group for the constants that its filter allows.
//!
//! `?x IN (:a, :b)` and `?x = :a || ?x = :b` drop every solution whose `?x` is
//! not in the list. If such terms are equal only to themselves, the list acts
//! like inline data, and [`restrict`] can start index lookups from it. Every
//! filter still runs on what they return.

use super::*;

#[cfg(test)]
thread_local! {
    /// Groups that started from a list.
    pub(super) static LISTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The solutions of `p`, whose outermost `filters` have run, or `None` if no
/// list makes that clearly cheaper than the usual plan. A caller that needs
/// only `cap` solutions may get more.
pub(super) fn try_listed(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    filters: &[Expression],
    cap: usize,
) -> Result<Option<Bindings>, String> {
    let conditions: Vec<_> = filters.iter().flat_map(split_and).collect();
    let lists: Vec<_> = conditions
        .iter()
        .filter_map(|e| Some((*e, allowed_terms(e)?)))
        .collect();
    if lists.is_empty() || !restrict::allowed(local) || !restrict::repeatable(p) {
        return Ok(None);
    }
    let prepared = if is_conjunctive(p) {
        let mut patterns = Vec::new();
        flatten_conjunction(p, &mut patterns, &mut Vec::new());
        // One equal literal in a small group has its own plan, which needs no
        // estimates.
        #[cfg(feature = "value-join")]
        if patterns.len() <= 2
            && lists
                .iter()
                .all(|(e, _)| matches!(e, Expression::Equal(..)))
        {
            return Ok(None);
        }
        if !bgp_uses_binary(&patterns)
            || patterns
                .iter()
                .any(|tp| has_quoted_triple_term(tp) || has_intra_triple_repeated_var(tp))
        {
            return Ok(None);
        }
        prepare_bgp(graph, &patterns)?
    } else {
        Vec::new()
    };
    if prepared.iter().any(|p| p.unsatisfiable) {
        return Ok(None);
    }
    let mark = local.savepoint();
    let bytes = budget::byte_savepoint();
    let mut keys: Vec<(usize, Bindings)> = lists
        .into_iter()
        .map(|(_, (var, terms))| {
            let rows = terms
                .into_iter()
                .map(|t| graph.id_of(&t).unwrap_or_else(|| local.intern(t)));
            let rows: Vec<Row> = rows.map(|id| std::iter::once(id).collect()).collect();
            (
                matches(graph, &prepared, var, &rows),
                Bindings::unsorted(vec![var.clone()], rows),
            )
        })
        .collect();
    keys.sort_by_key(|(found, _)| *found);
    let scan = prepared.iter().map(|p| p.est).min().unwrap_or(0);
    for (found, keys) in &keys {
        // A plan that stops at the cap finds it in this part of its first scan.
        let enough = (scan as f64) * (cap as f64 / (*found).max(1) as f64).min(1.0);
        let stop = cap != usize::MAX && found.saturating_mul(probe_price(graph)) as f64 >= enough;
        #[cfg(test)]
        let stop = stop && !restrict::ALWAYS.get();
        if stop {
            break;
        }
        if let Some(b) = restrict::compatible(graph, local, p, keys)? {
            #[cfg(test)]
            LISTED.set(LISTED.get() + 1);
            return Ok(Some(b));
        }
    }
    local.rollback_to(mark);
    budget::restore_bytes(bytes);
    Ok(None)
}

/// The variable and the terms of a condition that is true only if the variable
/// has one of these terms.
fn allowed_terms(e: &Expression) -> Option<(&Variable, Vec<Term>)> {
    let mut terms = Vec::new();
    let var = collect_terms(e, &mut terms)?;
    Some((var, terms))
}

fn collect_terms<'a>(e: &'a Expression, terms: &mut Vec<Term>) -> Option<&'a Variable> {
    use Expression as E;
    // Another literal can be equal to one that is written differently.
    let exact = |e: &Expression| match e {
        E::NamedNode(n) => Some(Term::NamedNode(n.clone())),
        E::Literal(l) if l.datatype() == xsd::STRING => Some(Term::Literal(l.clone())),
        _ => None,
    };
    match e {
        E::Equal(a, b) | E::SameTerm(a, b) => match (a.as_ref(), b.as_ref()) {
            (E::Variable(v), c) | (c, E::Variable(v)) => {
                terms.push(exact(c)?);
                Some(v)
            }
            _ => None,
        },
        E::In(v, list) => {
            let E::Variable(v) = v.as_ref() else {
                return None;
            };
            for e in list {
                terms.push(exact(e)?);
            }
            Some(v)
        }
        E::Or(a, b) => {
            let v = collect_terms(a, terms)?;
            (collect_terms(b, terms)? == v).then_some(v)
        }
        _ => None,
    }
}

/// How many triples of the most selective pattern have one of the terms.
fn matches(graph: &Graph, prepared: &[Prepared], var: &Variable, rows: &[Row]) -> usize {
    let found = |p: &Prepared| {
        let pos = p.var_pos(var)?;
        let mut pattern = p.id_pat;
        Some(rows.iter().fold(0, |sum: usize, row| {
            pattern[pos] = Some(row[0]);
            sum.saturating_add(graph.store().estimate(&pattern))
        }))
    };
    prepared
        .iter()
        .filter_map(found)
        .min()
        .unwrap_or(usize::MAX)
}
