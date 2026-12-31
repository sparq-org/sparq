//! Evaluate a filtered group for the constants that its filter allows.
//!
//! `?x IN (:a, :b)` and `?x = :a || ?x = :b` drop every solution whose `?x` is
//! not in the list. If such terms are equal only to themselves, the list acts
//! like inline data, and [`restrict`] can start index lookups from it. Every
//! filter still runs on what they return.
//!
//! `STRSTARTS(STR(?t), "http://ex/")` names no terms. But if `?t` has few
//! different values in one of the patterns, such as the types of all nodes, the
//! condition is computed once for each of them, and those that pass are the list.

use super::*;

#[cfg(test)]
thread_local! {
    /// Groups that started from a list.
    pub(super) static LISTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Columns whose different values were tried.
    pub(super) static TRIED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static TRYING: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// The most values of a column to try. A usual plan reads at least this many triples for each
/// of them.
const MOST_VALUES: usize = 256;
const TRIPLES_FOR_A_VALUE: usize = 32;
/// The same for a plan that can stop early.
const FEW_VALUES: usize = 32;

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
    let mut tests: Vec<(&Variable, Vec<&Expression>)> = Vec::new();
    for e in &conditions {
        let Some(v) = allowed_terms(e)
            .is_none()
            .then(|| tested_variable(e))
            .flatten()
        else {
            continue;
        };
        match tests.iter_mut().find(|(w, _)| *w == v) {
            Some((_, conditions)) => conditions.push(e),
            None => tests.push((v, vec![e])),
        }
    }
    if lists.is_empty() && tests.is_empty() || !restrict::allowed(local) || !restrict::repeatable(p)
    {
        return Ok(None);
    }
    #[cfg(test)]
    if !TRYING.get() {
        tests.clear();
    }
    let prepared = if is_conjunctive(p) {
        let mut patterns = Vec::new();
        flatten_conjunction(p, &mut patterns, &mut Vec::new());
        // One equal literal in a small group has its own plan, which needs no
        // estimates.
        #[cfg(feature = "value-join")]
        if patterns.len() <= 2
            && !lists.is_empty()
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
    let scan = prepared.iter().map(|p| p.est).min().unwrap_or(0);
    for (var, conditions) in tests {
        let most = (scan / TRIPLES_FOR_A_VALUE).min(if cap == usize::MAX {
            MOST_VALUES
        } else {
            FEW_VALUES
        });
        #[cfg(test)]
        let most = if restrict::ALWAYS.get() {
            MOST_VALUES
        } else {
            most
        };
        let Some(mut b) = values(graph, &prepared, var, most)? else {
            continue;
        };
        #[cfg(test)]
        TRIED.set(TRIED.get() + 1);
        for e in conditions {
            apply_filter(graph, local, &mut b, e)?;
        }
        keys.push((matches(graph, &prepared, var, &b.rows), b));
    }
    keys.sort_by_key(|(found, _)| *found);
    for (found, keys) in &keys {
        // A plan that stops at the cap finds it in this part of its first scan.
        let enough = (scan as f64) * (cap as f64 / (*found).max(1) as f64).min(1.0);
        let lookups = keys
            .rows
            .len()
            .saturating_add(found.saturating_mul(prepared.len().max(1) - 1));
        let cost = found.saturating_add(lookups.saturating_mul(probe_price(graph)));
        let stop = cap != usize::MAX && cost as f64 >= enough;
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

/// The variable of a condition that reads no other one. The caller has checked that the
/// condition has the same value whenever it is computed.
fn tested_variable(e: &Expression) -> Option<&Variable> {
    fn read<'a>(e: &'a Expression, v: &mut Option<&'a Variable>) -> bool {
        use Expression as E;
        let mut all = |list: &[&'a Expression]| list.iter().all(|e| read(e, v));
        match e {
            E::Variable(w) | E::Bound(w) => *v.get_or_insert(w) == w,
            E::NamedNode(_) | E::Literal(_) => true,
            E::Exists(_) => false,
            E::Not(a) | E::UnaryPlus(a) | E::UnaryMinus(a) => all(&[a]),
            E::Or(a, b)
            | E::And(a, b)
            | E::Equal(a, b)
            | E::SameTerm(a, b)
            | E::Greater(a, b)
            | E::GreaterOrEqual(a, b)
            | E::Less(a, b)
            | E::LessOrEqual(a, b)
            | E::Add(a, b)
            | E::Subtract(a, b)
            | E::Multiply(a, b)
            | E::Divide(a, b) => all(&[a, b]),
            E::If(a, b, c) => all(&[a, b, c]),
            E::In(a, list) => read(a, v) && list.iter().all(|e| read(e, v)),
            E::FunctionCall(_, list) | E::Coalesce(list) => list.iter().all(|e| read(e, v)),
        }
    }
    let mut v = None;
    read(e, &mut v).then_some(v).flatten()
}

/// The different values of a variable in one of the patterns, if there are at most so many.
fn values(
    graph: &Graph,
    prepared: &[Prepared],
    var: &Variable,
    most: usize,
) -> Result<Option<Bindings>, String> {
    let store = graph.store();
    // An index that is not in memory as it is has to be decoded first.
    if store.is_compressed() {
        return Ok(None);
    }
    'patterns: for p in prepared {
        let Some(pos) = p.var_pos(var).filter(|_| !store.has_pending(&p.id_pat)) else {
            continue;
        };
        let scan = store.scan_sorted(&p.id_pat, pos);
        let col = p.id_pat.iter().flatten().count();
        if scan.perm.order()[col] != pos {
            continue;
        }
        let mut rest = &scan.rows[..];
        let mut found: Vec<Row> = Vec::new();
        while let Some(first) = rest.first() {
            if found.len() == most {
                continue 'patterns;
            }
            budget::check(0)?;
            found.push(std::iter::once(first[col]).collect());
            rest = match first[col].checked_add(1) {
                Some(next) => &rest[bind_seek(rest, col, next)..],
                None => &[],
            };
        }
        return Ok(Some(Bindings::unsorted(vec![var.clone()], found)));
    }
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
