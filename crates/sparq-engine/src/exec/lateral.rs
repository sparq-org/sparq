//! `LATERAL` (SEP-0006): evaluate the right side for each solution of the left one.
//!
//! The rules are those of "corrected substitution". A variable of the left solution that
//! the right side mentions keeps its name there: every triple pattern, property path and
//! `GRAPH ?g` that mentions it is joined with its value, and every expression reads its
//! value. The empty pattern `{}` is joined with all of them. So `MINUS`, `OPTIONAL` and
//! grouping still see the variable. A sub-SELECT (or an aggregation) that does not return a
//! variable has one of its own under that name, which the left solution does not reach.
//!
//! The captured terms travel in [`LocalVocab::correlation`], as they do for EXISTS, and a
//! [`Scope`] says which of them came from a LATERAL. Three things avoid one evaluation per
//! row: a right side that is an ordinary join is planned as one ([`as_join`]), a larger
//! class is evaluated once for many rows ([`joinable`]), and equal inputs share a result.

use super::*;
#[cfg(not(target_arch = "wasm32"))]
use crate::algebra_walk::all_expr;
use crate::algebra_walk::{all_pattern, Visitor};
use std::collections::hash_map::Entry;
use std::sync::Arc;

/// The captures that enclosing LATERALs added to the correlation.
pub(super) struct Scope {
    vars: Vec<Variable>,
    /// Whether the part around the outermost LATERAL is evaluated with
    /// [`LocalVocab::substitute_exists_domains`]. Its captures lose their columns, as there.
    domains: bool,
}

// ---- Which variables does a pattern use? ---------------------------------------

/// Can the value of `v` around `p` make a difference to `p`, or `p` bind `v`? A variable
/// that a projection or a grouping hides is another one with the same name. `empty` is the
/// answer for the empty pattern.
fn uses(p: &GraphPattern, v: &Variable, empty: bool) -> bool {
    use GraphPattern as G;
    let has = |p: &GraphPattern| uses(p, v, empty);
    match p {
        G::Bgp { patterns } if patterns.is_empty() => empty,
        G::Bgp { .. } | G::Path { .. } | G::Values { .. } => pattern_has_var(p, v),
        G::Join { left, right } | G::Union { left, right } | G::Lateral { left, right } => {
            has(left) || has(right)
        }
        // Two empty patterns share a variable that neither of them mentions.
        G::Minus { left, right } => {
            has(left) || has(right) || uses(left, v, true) && uses(right, v, true)
        }
        G::LeftJoin { left, right, expression } => {
            has(left) || has(right) || expression.as_ref().is_some_and(|e| expr_has_var(e, v))
        }
        G::Filter { expr, inner } => expr_has_var(expr, v) || has(inner),
        G::Extend { inner, variable, expression } => {
            variable == v || expr_has_var(expression, v) || has(inner)
        }
        G::Graph { name, inner } | G::Service { name, inner, .. } => {
            matches!(name, NamedNodePattern::Variable(n) if n == v) || has(inner)
        }
        G::OrderBy { inner, expression } => {
            has(inner)
                || expression.iter().any(|o| {
                    let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = o;
                    expr_has_var(e, v)
                })
        }
        G::Reduced { inner } | G::Slice { inner, .. } => has(inner),
        // Whether a row of an empty pattern has `v` decides which rows are the same here.
        G::Distinct { inner } => uses(inner, v, true),
        G::Project { inner, variables } => variables.contains(v) && has(inner),
        G::Group { inner, variables, aggregates } => {
            aggregates.iter().any(|(output, _)| output == v)
                || variables.contains(v)
                    && (uses(inner, v, true)
                        || aggregates.iter().any(|(_, a)| {
                            matches!(a, AggregateExpression::FunctionCall { expr, .. } if expr_has_var(expr, v))
                        }))
        }
    }
}

/// Does `p` use a variable that an enclosing LATERAL has captured?
fn uses_capture(local: &LocalVocab, p: &GraphPattern) -> bool {
    captured(local).any(|(v, _)| uses(p, v, true))
}

fn captured<'l>(local: &'l LocalVocab) -> impl Iterator<Item = (&'l Variable, &'l Arc<Term>)> {
    let vars = local.lateral.as_deref().map_or(&[][..], |scope| &scope.vars);
    vars.iter().filter_map(|v| local.correlation.get_key_value(v))
}

/// Run `eval` without the captures that `visible` rejects. Without any left, the ordinary
/// rules and all their shortcuts apply.
pub(super) fn within<T>(
    local: &mut LocalVocab,
    visible: impl Fn(&Variable) -> bool,
    eval: impl FnOnce(&mut LocalVocab) -> T,
) -> T {
    let Some(scope) = local.lateral.take() else {
        return eval(local);
    };
    let mut hidden = Vec::new();
    let mut captures = false;
    for v in &scope.vars {
        if visible(v) {
            captures |= local.correlation.contains_key(v);
        } else {
            hidden.extend(local.correlation.remove_entry(v));
        }
    }
    if captures {
        local.lateral = Some(scope.clone());
    }
    local.substitute_exists_domains = captures || scope.domains;
    let result = eval(local);
    local.substitute_exists_domains = true;
    local.lateral = Some(scope);
    local.correlation.extend(hidden);
    result
}

// ---- Right sides that are joins ------------------------------------------------

/// `left LATERAL right` as a join, if the two are the same for every graph, and a join can
/// start index lookups from its left side for this `right`.
pub(crate) fn as_join(left: &GraphPattern, right: &GraphPattern) -> Option<GraphPattern> {
    use GraphPattern as G;
    fn plain(p: &GraphPattern) -> bool {
        match p {
            G::Bgp { .. } | G::Path { .. } | G::Values { .. } => true,
            G::Join { left, right } | G::Union { left, right } => plain(left) && plain(right),
            G::Filter { inner, .. } => plain(inner),
            // The endpoint gets the bindings in blocks.
            G::Service { name: NamedNodePattern::NamedNode(_), .. } => true,
            _ => false,
        }
    }
    (plain(right) && joinable(&in_scope_vars(left), right)).then(|| GraphPattern::Join {
        left: Box::new(left.clone()),
        right: Box::new(right.clone()),
    })
}

/// Is evaluating `p` for a solution of `outer` the same as evaluating it alone and joining?
/// It is if each condition, OPTIONAL and MINUS sees every variable that it shares with
/// `outer` already bound inside `p`.
fn joinable(outer: &[Variable], p: &GraphPattern) -> bool {
    use GraphPattern as G;
    let certain = |p: &GraphPattern| {
        let mut vars = FxHashSet::default();
        certain_vars(p, &mut vars);
        vars
    };
    let reads_inside = |inner: &GraphPattern, e: &Expression| {
        let bound = certain(inner);
        can_skip_expression(e) && !outer.iter().any(|v| !bound.contains(v) && expr_has_var(e, v))
    };
    let shares_inside = |left: &GraphPattern, right: &GraphPattern| {
        let bound = certain(left);
        !outer.iter().any(|v| !bound.contains(v) && pattern_has_var(right, v))
    };
    match p {
        // MINUS and DISTINCT see the captures in the row of the empty pattern.
        G::Bgp { patterns } => !patterns.is_empty(),
        G::Values { .. } | G::Path { .. } => true,
        G::Join { left, right } | G::Union { left, right } => {
            joinable(outer, left) && joinable(outer, right)
        }
        G::Minus { left, right } => {
            joinable(outer, left) && joinable(outer, right) && shares_inside(left, right)
        }
        G::LeftJoin { left, right, expression } => {
            joinable(outer, left)
                && joinable(outer, right)
                && shares_inside(left, right)
                && expression.as_ref().is_none_or(|e| reads_inside(left, e))
        }
        G::Filter { expr, inner } => reads_inside(inner, expr) && joinable(outer, inner),
        G::Extend { inner, variable, expression } => {
            !outer.contains(variable) && reads_inside(inner, expression) && joinable(outer, inner)
        }
        G::Graph { inner, .. } | G::Service { inner, .. } | G::Reduced { inner } => joinable(outer, inner),
        G::Distinct { inner } => joinable(outer, inner) && shares_inside(inner, inner),
        G::Project { inner, variables } => {
            let outer: Vec<_> = outer.iter().filter(|v| variables.contains(v)).cloned().collect();
            joinable(&outer, inner)
        }
        G::Lateral { .. } | G::Slice { .. } | G::OrderBy { .. } | G::Group { .. } => false,
    }
}

// ---- The operator --------------------------------------------------------------

#[inline(never)]
pub(super) fn eval(
    graph: &Graph,
    local: &mut LocalVocab,
    left: &GraphPattern,
    right: &GraphPattern,
) -> Result<Bindings, String> {
    // The recorder attributes scans to one evaluation of each pattern.
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return Err("unsupported graph pattern: LATERAL has no zero-knowledge trace".into());
    }
    if let Some(join) = as_join(left, right) {
        return eval_graph_pattern_unsubstituted(graph, local, &join, None);
    }
    let l = eval_graph_pattern(graph, local, left)?;
    // Beyond a few rows, one evaluation costs less than many lookups.
    if l.rows.len() > SIP_MAX_SMALL_ROWS && joinable(&l.vars, right) && !has_service(right) {
        let r = operand(graph, local, &l, right)?;
        return Ok(join_bindings(l, r));
    }
    each(graph, local, l, right, usize::MAX)
}

/// The first `cap` rows, by the contract of [`super::dispatch::try_capped`].
#[inline(never)]
pub(super) fn try_capped(
    graph: &Graph,
    local: &mut LocalVocab,
    left: &GraphPattern,
    right: &GraphPattern,
    cap: usize,
    usage: CapUse,
) -> Result<Option<Bindings>, String> {
    if let Some(join) = as_join(left, right) {
        return dispatch::try_capped(graph, local, &join, cap, usage, None);
    }
    // An evaluation that is left out must not be missed.
    if matches!(usage, CapUse::PreserveOptional)
        || budget::evaluation_capacity_active()
        || !all_pattern(right, &mut Repeatable { service: false })
    {
        return Ok(None);
    }
    let (l, complete) = match dispatch::try_capped(graph, local, left, cap, CapUse::JoinProbe, None)? {
        Some(l) => {
            let complete = l.rows.len() < cap;
            (l, complete)
        }
        None => (eval_graph_pattern(graph, local, left)?, true),
    };
    let b = each(graph, local, l, right, cap)?;
    Ok((complete || b.rows.len() >= cap).then_some(b))
}

/// Accepts patterns with the same solutions each time: no RAND(), UUID() or BNODE(), and no
/// extension function, which could notice how often it is called. NOW() is fixed for a query.
struct Repeatable {
    service: bool,
}

impl Visitor for Repeatable {
    fn pattern(&mut self, p: &GraphPattern) -> bool {
        self.service || !matches!(p, GraphPattern::Service { .. })
    }
    fn expression(&mut self, e: &Expression) -> bool {
        !matches!(e, Expression::FunctionCall(f, _)
            if !can_skip_call(f) && *f != spargebra::algebra::Function::Now)
    }
}

fn has_service(p: &GraphPattern) -> bool {
    struct Absent;
    impl Visitor for Absent {
        fn pattern(&mut self, p: &GraphPattern) -> bool {
            !matches!(p, GraphPattern::Service { .. })
        }
    }
    !all_pattern(p, &mut Absent)
}

/// The solutions of the right side for one key, with the place of each column in the output.
struct Solutions {
    rows: Vec<Row>,
    columns: Vec<(usize, usize)>,
    /// How many rows of the left side still need them.
    pending: usize,
}

/// Evaluate `right` for each row of `l`, in order, and stop after `cap` rows.
fn each(
    graph: &Graph,
    local: &mut LocalVocab,
    l: Bindings,
    right: &GraphPattern,
    cap: usize,
) -> Result<Bindings, String> {
    let mut vars = l.vars.clone();
    let mut reachable = in_scope_vars(right);
    // An empty pattern in `right` also returns what a LATERAL around this one has captured.
    reachable.extend(captured(local).map(|(v, _)| v).filter(|v| uses(right, v, true)).cloned());
    // The rows keep their order, but `right` can give a value to an unbound cell.
    let sorted_by = l.sorted_by.clone().filter(|v| !reachable.contains(v));
    for v in reachable {
        if !vars.contains(&v) {
            vars.push(v);
        }
    }
    // An outer capture comes first: a row with another value disappears later anyway. The
    // column of a blank node in a pattern is no part of the solution.
    let input = |v: &Variable| {
        !is_witness_variable(v) && !local.correlation.contains_key(v) && uses(right, v, false)
    };
    let inputs: Vec<usize> = (0..l.vars.len()).filter(|&c| input(&l.vars[c])).collect();
    let key = |row: &Row| -> Row { inputs.iter().map(|&c| row[c]).collect() };

    let share = all_pattern(right, &mut Repeatable { service: true });
    // How many rows have each key, so that a result can go once the last of them is done.
    let mut counts: FxHashMap<Row, usize> = FxHashMap::default();
    if share {
        for rows in l.rows.chunks(1024) {
            budget::check_with_width(counts.len(), inputs.len() + 1)?;
            for row in rows {
                *counts.entry(key(row)).or_default() += 1;
            }
        }
    }
    let service = has_service(right);
    #[cfg(feature = "service")]
    if service {
        let requests = if share { counts.len() } else { l.rows.len() };
        remote::check_requests(right, requests)?;
    }

    let outer = local.lateral.take();
    let outer_mode = local.substitute_exists_domains;
    let mut captures = outer.as_ref().map_or_else(Vec::new, |scope| scope.vars.clone());
    captures.extend(inputs.iter().map(|&c| l.vars[c].clone()));
    local.lateral = Some(Arc::new(Scope {
        vars: captures,
        domains: outer.as_ref().map_or(outer_mode, |scope| scope.domains),
    }));
    local.substitute_exists_domains = true;

    let result = (|| -> Result<_, String> {
        let mut rows: Vec<Row> = Vec::new();
        let mut kept: FxHashMap<Row, Solutions> = FxHashMap::default();
        // EXPLAIN ANALYZE shows the right side once, with the sums over all evaluations.
        let first = trace::enabled().then(trace::checkpoint);
        for row in &l.rows {
            if rows.len() >= cap {
                break;
            }
            let key = key(row);
            let evaluate = |local: &mut LocalVocab| -> Result<Solutions, String> {
                let mark = first.map(|first| (first, trace::checkpoint()));
                let b = for_key(graph, local, right, service, inputs.iter().map(|&c| &l.vars[c]), &key)?;
                if let Some((first, mark)) = mark {
                    trace::fold(first, mark);
                }
                let columns = b.vars.iter().enumerate();
                let columns = columns.filter_map(|(c, v)| Some((c, vars.iter().position(|x| x == v)?)));
                Ok(Solutions { columns: columns.collect(), rows: b.rows, pending: 0 })
            };
            if !share {
                let solutions = evaluate(local)?;
                merge(row, &solutions, vars.len(), cap, &mut rows)?;
                continue;
            }
            match kept.entry(key.clone()) {
                Entry::Occupied(mut entry) => {
                    merge(row, entry.get(), vars.len(), cap, &mut rows)?;
                    entry.get_mut().pending -= 1;
                    if entry.get().pending == 0 {
                        entry.remove();
                    }
                }
                Entry::Vacant(entry) => {
                    let mut solutions = evaluate(local)?;
                    merge(row, &solutions, vars.len(), cap, &mut rows)?;
                    solutions.pending = counts.get(&key).map_or(0, |n| n - 1);
                    if solutions.pending != 0 {
                        entry.insert(solutions);
                    }
                }
            }
        }
        Ok(rows)
    })();
    local.substitute_exists_domains = outer_mode;
    local.lateral = outer;
    Ok(Bindings::new(vars, result?, sorted_by))
}

/// Append the rows that merge `left` with each solution.
fn merge(
    left: &Row,
    right: &Solutions,
    width: usize,
    cap: usize,
    out: &mut Vec<Row>,
) -> Result<(), String> {
    for solutions in right.rows.chunks(1024) {
        if out.len() >= cap {
            break;
        }
        'next: for solution in solutions {
            let mut row = left.clone();
            row.resize(width, NO_ID);
            for &(from, to) in &right.columns {
                let (new, cell) = (solution[from], &mut row[to]);
                if *cell == NO_ID {
                    *cell = new;
                } else if new != NO_ID && new != *cell {
                    continue 'next;
                }
            }
            out.push(row);
        }
        budget::check_with_width(out.len(), width)?;
    }
    Ok(())
}

fn for_key<'v>(
    graph: &Graph,
    local: &mut LocalVocab,
    right: &GraphPattern,
    _service: bool,
    vars: impl Iterator<Item = &'v Variable> + Clone,
    key: &Row,
) -> Result<Bindings, String> {
    budget::check(0)?;
    // The terms are copies, which can be long strings that BIND has computed.
    let bytes: usize = key.iter().map(|&id| local.strings.long_bytes(id)).sum();
    local.strings.hold_bytes(bytes)?;
    for (v, &id) in vars.clone().zip(key) {
        if let Some(term) = term_of(graph, local, id) {
            local.correlation.insert(v.clone(), Arc::new(term));
        }
    }
    let result = within(local, |_| true, |local| {
        #[cfg(any(feature = "service", feature = "service-local"))]
        if _service {
            let right = remote::inject_services(right, &captured(local).collect::<Vec<_>>());
            return eval_graph_pattern(graph, local, &right);
        }
        eval_graph_pattern(graph, local, right)
    });
    for v in vars {
        local.correlation.remove(v);
    }
    local.strings.release(bytes);
    result
}

// ---- Evaluation inside a right side --------------------------------------------

/// Evaluate `p`, whose captured variables keep their columns. Each level of a deep query is
/// a call of this function, so the parts with many local variables are functions of their own.
#[inline(never)]
pub(super) fn eval_right(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
) -> Result<Bindings, String> {
    use GraphPattern as G;
    if !uses_capture(local, p) {
        let b = within(local, |_| false, |local| eval_graph_pattern_inner(graph, local, p, false))?;
        return Ok(restrict(graph, local, b));
    }
    let b = match p {
        G::Bgp { patterns } => bgp(graph, local, patterns)?,
        G::Path { subject, path: steps, object } => path(graph, local, subject, steps, object)?,
        _ => eval_graph_pattern_unsubstituted(graph, local, p, None)?,
    };
    budget::check_with_width(b.rows.len(), b.vars.len())?;
    Ok(match p {
        // Their columns come from operands that agree with the captures.
        G::Filter { .. } | G::Join { .. } | G::Union { .. } | G::LeftJoin { .. } | G::Minus { .. } => b,
        _ => restrict(graph, local, b),
    })
}

#[inline(never)]
fn path(
    graph: &Graph,
    local: &mut LocalVocab,
    subject: &TermPattern,
    path: &PropertyPathExpression,
    object: &TermPattern,
) -> Result<Bindings, String> {
    let mut b = eval_path(graph, local, subject, path, object)?;
    for end in [subject, object] {
        let TermPattern::Variable(v) = end else { continue };
        if let Some(term) = local.correlation.get(v).filter(|_| b.col(v).is_none()).cloned() {
            let id = stored(graph, local, &term);
            add_column(&mut b, v, id);
        }
    }
    Ok(b)
}

/// Drop rows that contradict a capture. One of an EXISTS around the LATERAL can be left to
/// compare in a part that uses no other, and the first rows of that part need not agree with it.
/// Such captures lose their column, if they do outside of the LATERAL.
#[inline(never)]
fn restrict(graph: &Graph, local: &LocalVocab, mut b: Bindings) -> Bindings {
    let checks: Vec<_> = b
        .vars
        .iter()
        .enumerate()
        .filter_map(|(c, v)| local.correlation.get(v).map(|term| (c, &**term, graph.id_of(term))))
        .collect();
    if checks.is_empty() {
        return b;
    }
    b.retain_rows(|row| {
        checks.iter().all(|&(c, term, id)| exists_domain::compatible_cell(local, row[c], term, id))
    });
    let Some(scope) = local.lateral.as_deref().filter(|scope| scope.domains) else {
        return b;
    };
    let keep = |v: &&Variable| !local.correlation.contains_key(*v) || scope.vars.contains(*v);
    if b.vars.iter().all(|v| keep(&v)) {
        return b;
    }
    let vars: Vec<_> = b.vars.iter().filter(keep).cloned().collect();
    project_bindings(b, &vars)
}

/// The ID of a captured term, which the graph need not contain.
fn stored(graph: &Graph, local: &mut LocalVocab, term: &Term) -> Id {
    graph.id_of(term).unwrap_or_else(|| local.intern(term.clone()))
}

fn add_column(b: &mut Bindings, v: &Variable, id: Id) {
    b.vars.push(v.clone());
    b.rows.iter_mut().for_each(|row| row.push(id));
}

/// A triple pattern with a captured variable is an index lookup, like one with a constant.
#[inline(never)]
fn bgp(
    graph: &Graph,
    local: &mut LocalVocab,
    patterns: &[TriplePattern],
) -> Result<Bindings, String> {
    if patterns.is_empty() {
        let captures: Vec<_> = captured(local).map(|(v, term)| (v.clone(), term.clone())).collect();
        let row = captures.iter().map(|(_, term)| stored(graph, local, term)).collect();
        return Ok(Bindings::unsorted(captures.into_iter().map(|(v, _)| v).collect(), vec![row]));
    }
    if view::default_is_empty() {
        return eval_bgp(graph, patterns);
    }
    let mentioned = |v: &Variable| {
        patterns.iter().any(|tp| {
            term_pattern_has_var(&tp.subject, v)
                || matches!(&tp.predicate, NamedNodePattern::Variable(p) if p == v)
                || term_pattern_has_var(&tp.object, v)
        })
    };
    let seeds: Vec<(&Variable, Id)> = local
        .correlation
        .iter()
        .filter(|(v, _)| mentioned(v))
        .map(|(v, term)| (v, graph.id_of(term).unwrap_or(NO_ID)))
        .collect();
    if seeds.iter().any(|&(_, id)| id == NO_ID) {
        return Ok(Bindings::unsorted(collect_vars(patterns), Vec::new()));
    }
    let (rewritten, constraints) = extract_quoted_constraints(patterns);
    let mut b = eval_bgp_binary_from::<false>(graph, &rewritten, &[], &seeds, None, None)?;
    if !constraints.is_empty() {
        b = join_quoted_constraints(graph, b, &constraints)?;
    }
    for (v, id) in seeds {
        if b.col(v).is_none() {
            add_column(&mut b, v, id);
        }
    }
    Ok(b)
}

/// The join of two patterns inside a right side. Start with the one that uses a capture,
/// because it has few solutions, and end with a SERVICE, which gets the bindings.
#[inline(never)]
pub(super) fn join(
    graph: &Graph,
    local: &mut LocalVocab,
    left: &GraphPattern,
    right: &GraphPattern,
) -> Result<Bindings, String> {
    let last = |p: &GraphPattern| (matches!(p, GraphPattern::Service { .. }), !uses_capture(local, p));
    let (first, second) = if last(left) > last(right) { (right, left) } else { (left, right) };
    let l = eval_graph_pattern(graph, local, first)?;
    #[cfg(feature = "service")]
    if let Some(r) = try_bound_join_service(graph, local, &l, second)? {
        return Ok(join_bindings(l, r));
    }
    let r = operand(graph, local, &l, second)?;
    Ok(join_bindings(l, r))
}

/// GROUP BY in a right side. Only the captures among the keys exist inside.
#[inline(never)]
pub(super) fn group(
    graph: &Graph,
    local: &mut LocalVocab,
    inner: &GraphPattern,
    keys: &[Variable],
    aggregates: &[(Variable, AggregateExpression)],
) -> Result<Bindings, String> {
    within(local, |v| keys.contains(v), |local| {
        let b = eval_graph_pattern(graph, local, inner)?;
        // An aggregate of a plain variable reads the column, where a cell can be unbound.
        // Like every expression, it has to read the captured value.
        let mut aggregates = aggregates.to_vec();
        for (_, aggregate) in &mut aggregates {
            if let AggregateExpression::FunctionCall { expr, .. } = aggregate {
                if matches!(expr, Expression::Variable(v) if local.correlation.contains_key(v)) {
                    *expr = Expression::Coalesce(vec![expr.clone()]);
                }
            }
        }
        group_aggregate(graph, local, b, keys, &aggregates)
    })
}

/// The solutions of `p` for an operator that only looks at those that are compatible with a
/// row of `other`. Without this, each key would read all of `p`.
pub(super) fn operand(
    graph: &Graph,
    local: &mut LocalVocab,
    _other: &Bindings,
    p: &GraphPattern,
) -> Result<Bindings, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if !uses_capture(local, p) {
        let b = within(local, |_| false, |local| {
            if local.substitute_exists_domains {
                return eval_graph_pattern(graph, local, p);
            }
            restrict::eval_restricted(graph, local, p, _other, None)
        })?;
        return Ok(restrict(graph, local, b));
    }
    eval_graph_pattern(graph, local, p)
}

/// FILTER in a right side. Whether a solution passes EXISTS is a LATERAL of its own, which
/// starts from the terms of that solution. The general rule would read all of the inner
/// pattern for each key.
#[cfg(not(target_arch = "wasm32"))]
#[inline(never)]
pub(super) fn filter(
    graph: &Graph,
    local: &mut LocalVocab,
    inner: &GraphPattern,
    expr: &Expression,
) -> Result<Bindings, String> {
    /// The patterns in which EXISTS and LATERAL substitute alike.
    struct Alike;
    impl Visitor for Alike {
        fn pattern(&mut self, p: &GraphPattern) -> bool {
            use GraphPattern as G;
            matches!(p, G::Path { .. } | G::Values { .. } | G::Join { .. } | G::Union { .. })
                || matches!(p, G::Filter { .. } | G::Extend { .. } | G::Graph { .. })
                || matches!(p, G::Bgp { patterns } if !patterns.is_empty())
        }
        fn expression(&mut self, e: &Expression) -> bool {
            Repeatable { service: false }.expression(e)
        }
    }
    let mut b = eval_graph_pattern(graph, local, inner)?;
    let conjuncts = split_and(expr);
    let test = |e| exists_join::as_exists(e).filter(|(p, _)| all_pattern(p, &mut Alike));
    if !conjuncts.iter().any(|e| test(e).is_some())
        || !all_expr(expr, &mut Repeatable { service: false })
        || budget::evaluation_capacity_active()
    {
        filter_solutions(graph, local, inner, &mut b, expr)?;
        return Ok(b);
    }
    for conjunct in conjuncts {
        let Some((pattern, wanted)) = test(conjunct) else {
            filter_solutions(graph, local, inner, &mut b, conjunct)?;
            continue;
        };
        // The number of each row travels in a column that no pattern can name.
        let mut vars = b.vars.clone();
        vars.push(Variable::new_unchecked(" row"));
        let numbered = b.rows.iter().zip(1..).map(|(row, n)| {
            let mut row = row.clone();
            row.push(n);
            row
        });
        let numbered = Bindings::unsorted(vars, numbered.collect());
        let first = GraphPattern::Slice { inner: Box::new(pattern.clone()), start: 0, length: Some(1) };
        let mut found = each(graph, local, numbered, &first, usize::MAX)?.rows.into_iter().peekable();
        let mut n: Id = 0;
        b.retain_rows(|row| {
            n += 1;
            found.next_if(|f| f[row.len()] == n).is_some() == wanted
        });
    }
    Ok(b)
}

// ---- SERVICE in a right side ---------------------------------------------------

/// An endpoint, or a handler in this process, gets a query. So the captured terms have to be
/// written into its text, by the same rules.
#[cfg(any(feature = "service", feature = "service-local"))]
mod remote {
    use super::*;
    use spargebra::algebra::Function;
    use GraphPattern as G;

    type Captures<'c> = [(&'c Variable, &'c Arc<Term>)];

    /// Hold the number of requests to the cap on requests of one query, before the first.
    #[cfg(feature = "service")]
    pub(super) fn check_requests(right: &GraphPattern, requests: usize) -> Result<(), String> {
        use sparq_engine_service::service::{remote_request_cap, SERVICE_REMOTE_CAP_MARKER};
        match remote_request_cap() {
            Some(cap) if requests > cap && has_service(right) => Err(format!(
                "{SERVICE_REMOTE_CAP_MARKER}: LATERAL would send {requests} requests (cap {cap})"
            )),
            _ => Ok(()),
        }
    }

    /// Replace each SERVICE that uses a capture by one with the captured terms.
    pub(super) fn inject_services(p: &GraphPattern, captures: &Captures) -> GraphPattern {
        map(p, captures, &mut |p, captures| {
            let G::Service { name, inner, silent } = p else { return None };
            let name = match name {
                NamedNodePattern::Variable(v) => match value(captures, v) {
                    None => name.clone(),
                    Some(Term::NamedNode(endpoint)) => endpoint.clone().into(),
                    // Only an IRI names an endpoint.
                    Some(_) => return Some(G::Values { variables: Vec::new(), bindings: Vec::new() }),
                },
                NamedNodePattern::NamedNode(_) => name.clone(),
            };
            Some(G::Service { name, inner: Box::new(inject(inner, captures)), silent: *silent })
        })
    }

    fn value<'c>(captures: &Captures<'c>, v: &Variable) -> Option<&'c Term> {
        captures.iter().find(|(c, _)| *c == v).map(|(_, term)| &***term)
    }

    /// Rebuild a pattern. `change` replaces a node, or leaves it to the walk with `None`.
    fn map<'c>(
        p: &GraphPattern,
        captures: &Captures<'c>,
        change: &mut dyn FnMut(&GraphPattern, &Captures<'c>) -> Option<GraphPattern>,
    ) -> GraphPattern {
        if let Some(changed) = change(p, captures) {
            return changed;
        }
        let mut b = |p: &GraphPattern, captures: &Captures<'c>| Box::new(map(p, captures, change));
        let visible = |vars: &[Variable]| -> Vec<_> {
            captures.iter().copied().filter(|(v, _)| vars.contains(v)).collect()
        };
        match p {
            G::Bgp { .. } | G::Path { .. } | G::Values { .. } => p.clone(),
            G::Join { left, right } => G::Join { left: b(left, captures), right: b(right, captures) },
            G::LeftJoin { left, right, expression } => G::LeftJoin {
                left: b(left, captures),
                right: b(right, captures),
                expression: expression.clone(),
            },
            G::Lateral { left, right } => G::Lateral { left: b(left, captures), right: b(right, captures) },
            G::Union { left, right } => G::Union { left: b(left, captures), right: b(right, captures) },
            G::Minus { left, right } => G::Minus { left: b(left, captures), right: b(right, captures) },
            G::Filter { expr, inner } => G::Filter { expr: expr.clone(), inner: b(inner, captures) },
            G::Graph { name, inner } => G::Graph { name: name.clone(), inner: b(inner, captures) },
            G::Extend { inner, variable, expression } => G::Extend {
                inner: b(inner, captures),
                variable: variable.clone(),
                expression: expression.clone(),
            },
            G::OrderBy { inner, expression } => {
                G::OrderBy { inner: b(inner, captures), expression: expression.clone() }
            }
            G::Project { inner, variables } => {
                G::Project { inner: b(inner, &visible(variables)), variables: variables.clone() }
            }
            G::Distinct { inner } => G::Distinct { inner: b(inner, captures) },
            G::Reduced { inner } => G::Reduced { inner: b(inner, captures) },
            G::Slice { inner, start, length } => {
                G::Slice { inner: b(inner, captures), start: *start, length: *length }
            }
            G::Group { inner, variables, aggregates } => G::Group {
                inner: b(inner, &visible(variables)),
                variables: variables.clone(),
                aggregates: aggregates.clone(),
            },
            G::Service { name, inner, silent } => {
                G::Service { name: name.clone(), inner: b(inner, captures), silent: *silent }
            }
        }
    }

    /// The pattern joined with the captured terms wherever it mentions a captured variable.
    fn inject(p: &GraphPattern, captures: &Captures) -> GraphPattern {
        if !captures.iter().any(|(v, _)| uses(p, v, true)) {
            return p.clone();
        }
        map(p, captures, &mut |p, captures| {
            let e = |e: &Expression| expression(e, captures);
            let i = |p: &GraphPattern| Box::new(inject(p, captures));
            Some(match p {
                G::Bgp { .. } | G::Path { .. } => {
                    with_values(p.clone(), captures, |v| uses(p, v, true))
                }
                G::Values { .. } => p.clone(),
                G::Graph { name, inner } => with_values(
                    G::Graph { name: name.clone(), inner: i(inner) },
                    captures,
                    |v| matches!(name, NamedNodePattern::Variable(n) if n == v),
                ),
                // The syntax does not allow VALUES for a variable of `left` in `right`. None is
                // needed if `left` always binds it. If it sometimes does, the endpoint refuses.
                G::Lateral { left, right } => {
                    let left = i(left);
                    let mut bound = FxHashSet::default();
                    certain_vars(&left, &mut bound);
                    let rest: Vec<_> =
                        captures.iter().copied().filter(|(v, _)| !bound.contains(*v)).collect();
                    G::Lateral { left, right: Box::new(inject(right, &rest)) }
                }
                G::Service { name, inner, silent } => {
                    let named = match name {
                        NamedNodePattern::Variable(v) => match value(captures, v) {
                            Some(Term::NamedNode(endpoint)) => endpoint.clone().into(),
                            _ => name.clone(),
                        },
                        NamedNodePattern::NamedNode(_) => name.clone(),
                    };
                    with_values(
                        G::Service { name: named, inner: i(inner), silent: *silent },
                        captures,
                        |v| matches!(name, NamedNodePattern::Variable(n) if n == v),
                    )
                }
                G::Filter { expr, inner } => G::Filter { expr: e(expr), inner: i(inner) },
                G::LeftJoin { left, right, expression } => G::LeftJoin {
                    left: i(left),
                    right: i(right),
                    expression: expression.as_ref().map(e),
                },
                G::Extend { inner, variable, expression } => G::Extend {
                    inner: i(inner),
                    variable: variable.clone(),
                    expression: e(expression),
                },
                G::OrderBy { inner, expression } => G::OrderBy {
                    inner: i(inner),
                    expression: expression
                        .iter()
                        .map(|o| match o {
                            OrderExpression::Asc(x) => OrderExpression::Asc(e(x)),
                            OrderExpression::Desc(x) => OrderExpression::Desc(e(x)),
                        })
                        .collect(),
                },
                G::Group { inner, variables, aggregates } => {
                    let captures: Vec<_> =
                        captures.iter().copied().filter(|(v, _)| variables.contains(v)).collect();
                    let aggregate = |a: &AggregateExpression| match a {
                        AggregateExpression::CountSolutions { .. } => a.clone(),
                        AggregateExpression::FunctionCall { name, expr, distinct } => {
                            AggregateExpression::FunctionCall {
                                name: name.clone(),
                                expr: expression(expr, &captures),
                                distinct: *distinct,
                            }
                        }
                    };
                    G::Group {
                        inner: Box::new(inject(inner, &captures)),
                        variables: variables.clone(),
                        aggregates: aggregates.iter().map(|(v, a)| (v.clone(), aggregate(a))).collect(),
                    }
                }
                _ => return None,
            })
        })
    }

    /// `p` joined with a VALUES block of the captures that `used` accepts. A blank node has
    /// no name outside of this graph, so nothing elsewhere matches it.
    fn with_values(p: GraphPattern, captures: &Captures, used: impl Fn(&Variable) -> bool) -> GraphPattern {
        let used = captures.iter().filter(|(v, _)| used(v));
        let (variables, terms): (Vec<_>, Vec<_>) =
            used.map(|(v, term)| ((*v).clone(), GroundTerm::try_from(Term::clone(term)).ok())).unzip();
        if variables.is_empty() {
            return p;
        }
        let bindings = if terms.iter().all(Option::is_some) { vec![terms] } else { Vec::new() };
        G::Join { left: Box::new(G::Values { variables, bindings }), right: Box::new(p) }
    }

    fn constant(term: &Term) -> Expression {
        match term {
            Term::NamedNode(n) => n.clone().into(),
            Term::Literal(l) => l.clone().into(),
            Term::BlankNode(_) => Expression::FunctionCall(Function::BNode, Vec::new()),
            Term::Triple(t) => Expression::FunctionCall(
                Function::Triple,
                vec![
                    constant(&t.subject.clone().into()),
                    t.predicate.clone().into(),
                    constant(&t.object),
                ],
            ),
        }
    }

    /// Do two expressions read the same captured blank node, or triple term with one? The
    /// endpoint can't tell, because [`constant`] writes a new blank node for each.
    fn same_blank(x: &Expression, y: &Expression, captures: &Captures) -> bool {
        let captured = |e: &Expression| match e {
            Expression::Variable(v) => value(captures, v),
            _ => None,
        };
        captured(x).is_some_and(|x| GroundTerm::try_from(x.clone()).is_err() && captured(y) == Some(x))
    }

    fn expression(e: &Expression, captures: &Captures) -> Expression {
        use Expression as E;
        if !captures.iter().any(|(v, _)| expr_has_var(e, v)) {
            return e.clone();
        }
        let b = |e: &Expression| Box::new(expression(e, captures));
        let all = |list: &[Expression]| list.iter().map(|e| expression(e, captures)).collect();
        match e {
            E::Variable(v) => value(captures, v).map_or_else(|| e.clone(), constant),
            E::Bound(v) if value(captures, v).is_some() => Literal::from(true).into(),
            E::NamedNode(_) | E::Literal(_) | E::Bound(_) => e.clone(),
            E::Or(x, y) => E::Or(b(x), b(y)),
            E::And(x, y) => E::And(b(x), b(y)),
            E::Equal(x, y) | E::SameTerm(x, y) if same_blank(x, y, captures) => Literal::from(true).into(),
            E::In(x, list) if list.iter().any(|y| same_blank(x, y, captures)) => Literal::from(true).into(),
            E::Equal(x, y) => E::Equal(b(x), b(y)),
            E::SameTerm(x, y) => E::SameTerm(b(x), b(y)),
            E::Greater(x, y) => E::Greater(b(x), b(y)),
            E::GreaterOrEqual(x, y) => E::GreaterOrEqual(b(x), b(y)),
            E::Less(x, y) => E::Less(b(x), b(y)),
            E::LessOrEqual(x, y) => E::LessOrEqual(b(x), b(y)),
            E::Add(x, y) => E::Add(b(x), b(y)),
            E::Subtract(x, y) => E::Subtract(b(x), b(y)),
            E::Multiply(x, y) => E::Multiply(b(x), b(y)),
            E::Divide(x, y) => E::Divide(b(x), b(y)),
            E::UnaryPlus(x) => E::UnaryPlus(b(x)),
            E::UnaryMinus(x) => E::UnaryMinus(b(x)),
            E::Not(x) => E::Not(b(x)),
            E::In(x, list) => E::In(b(x), all(list)),
            E::If(x, y, z) => E::If(b(x), b(y), b(z)),
            E::Coalesce(list) => E::Coalesce(all(list)),
            E::FunctionCall(f, args) => E::FunctionCall(f.clone(), all(args)),
            E::Exists(p) => E::Exists(Box::new(inject(p, captures))),
        }
    }
}
