//! Evaluate a pattern for one outer solution, whose variables stay variables inside.
//!
//! Two operators do this. The terms of the solution travel in [`LocalVocab::correlation`],
//! and a [`Scope`] says where they come from:
//!
//! - the right side of a `LATERAL` (SEP-0006): a pattern sees the variables that it mentions,
//!   and a projection hides the others (see the module `lateral`);
//! - `EXISTS` by [`ExistsSemantics::Draft20261222`]: every group inside starts with the outer
//!   solution. So a projection hides nothing from the groups in it, and both sides of `MINUS`
//!   always have variables in common.
//!
//! In both, each triple pattern, property path and `GRAPH ?g` is joined with the terms, and
//! starts from them. An expression reads them.
//!
//! [`ExistsSemantics::Draft20261222`]: crate::ExistsSemantics::Draft20261222

use super::*;
use crate::algebra_walk::{all_pattern, Visitor};
use std::sync::Arc;

/// The captures that keep their columns.
pub(super) struct Scope {
    pub(super) vars: Vec<Variable>,
    /// How many of the variables, from the first on, come from an `EXISTS`. `None` outside
    /// of one. `Some(0)` if the outer solution has none that the pattern mentions.
    pub(super) context: Option<usize>,
    /// Whether the part around the outermost LATERAL is evaluated with
    /// [`LocalVocab::substitute_exists_domains`]. Its captures lose their columns, as there.
    pub(super) domains: bool,
    /// Captures that a sub-SELECT replaces above its groups. They are not in
    /// [`LocalVocab::correlation`] there, and only the pattern in the groups sees them.
    pub(super) replaced: Vec<(Variable, Arc<Term>)>,
}

impl Scope {
    fn replacing(&self, replaced: Vec<(Variable, Arc<Term>)>) -> Self {
        Self { vars: self.vars.clone(), context: self.context, domains: self.domains, replaced }
    }
}

// ---- EXISTS --------------------------------------------------------------------

/// Can the two rules for EXISTS differ in `p`, for any graph and outer solution? For all
/// other patterns the evaluation by the older rule serves both.
pub(super) fn needed(local: &LocalVocab, p: &GraphPattern) -> bool {
    /// Accepts patterns that evaluate alike: each part of them is joined with the others.
    struct Joins;
    impl Visitor for Joins {
        fn pattern(&mut self, p: &GraphPattern) -> bool {
            use GraphPattern as G;
            !matches!(p, G::Minus { .. } | G::Project { .. } | G::LeftJoin { .. } | G::Lateral { .. })
        }
    }
    local.exists_semantics == crate::ExistsSemantics::Draft20261222 && !all_pattern(p, &mut Joins)
}

/// Does `inner` have a solution that is compatible with the terms in `local.correlation`?
pub(super) fn exists(
    graph: &Graph,
    local: &mut LocalVocab,
    inner: &GraphPattern,
) -> Result<bool, String> {
    local.substitute_nested_exists = false;
    // An outer solution without any variable changes nothing.
    if !local.correlation.is_empty() {
        let vars: Vec<_> =
            local.correlation.keys().filter(|v| pattern_has_var(inner, v)).cloned().collect();
        let context = Some(vars.len());
        local.scope = Some(Arc::new(Scope { vars, context, domains: false, replaced: Vec::new() }));
        local.substitute_exists_domains = true;
        if is_select(inner) && uses_capture(local, inner) {
            return Ok(!select(graph, local, inner, false)?.rows.is_empty());
        }
    }
    Ok(!eval_graph_pattern(graph, local, inner)?.rows.is_empty())
}

/// Does `p` contain a MINUS, also in an EXISTS? In the scope of an EXISTS it depends on the
/// outer solution, even if it mentions none of its variables.
fn has_minus(p: &GraphPattern) -> bool {
    struct Absent;
    impl Visitor for Absent {
        fn pattern(&mut self, p: &GraphPattern) -> bool {
            !matches!(p, GraphPattern::Minus { .. })
        }
    }
    !all_pattern(p, &mut Absent)
}

// ---- Which variables does a pattern use? ---------------------------------------

/// Can the value of `v` around `p` make a difference to `p`, or `p` bind `v`? A variable
/// that a projection or a grouping hides is another one with the same name. `empty` is the
/// answer for the empty pattern.
pub(super) fn uses(p: &GraphPattern, v: &Variable, empty: bool) -> bool {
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

/// Does `p` depend on the captures?
fn uses_capture(local: &LocalVocab, p: &GraphPattern) -> bool {
    let Some(scope) = local.scope.as_deref() else {
        return false;
    };
    scope.context.is_some() && has_minus(p)
        || !scope.replaced.is_empty()
        || scope.vars.iter().enumerate().any(|(i, v)| {
            local.correlation.contains_key(v)
                && if Some(i) < scope.context { pattern_has_var(p, v) } else { uses(p, v, true) }
        })
}

pub(super) fn captured<'l>(
    local: &'l LocalVocab,
) -> impl Iterator<Item = (&'l Variable, &'l Arc<Term>)> {
    let vars = local.scope.as_deref().map_or(&[][..], |scope| &scope.vars);
    vars.iter().filter_map(|v| local.correlation.get_key_value(v))
}

/// Run `eval` without the captures that `visible` rejects. Without any left, the ordinary
/// rules and all their shortcuts apply. An EXISTS around it still counts for MINUS, unless
/// `all` of the captures go.
fn hiding<T>(
    local: &mut LocalVocab,
    all: bool,
    visible: impl Fn(usize, &Variable) -> bool,
    eval: impl FnOnce(&mut LocalVocab) -> T,
) -> T {
    let Some(scope) = local.scope.take() else {
        return eval(local);
    };
    let mut hidden = Vec::new();
    let mut captures = !all && scope.context.is_some();
    for (i, v) in scope.vars.iter().enumerate() {
        if !all && visible(i, v) {
            captures |= local.correlation.contains_key(v);
        } else {
            hidden.extend(local.correlation.remove_entry(v));
        }
    }
    if captures {
        local.scope = Some(scope.clone());
    }
    local.substitute_exists_domains = captures || scope.domains;
    let result = eval(local);
    local.substitute_exists_domains = true;
    local.scope = Some(scope);
    local.correlation.extend(hidden);
    result
}

/// Evaluate a part that does not depend on the captures.
pub(super) fn without<T>(local: &mut LocalVocab, eval: impl FnOnce(&mut LocalVocab) -> T) -> T {
    hiding(local, true, |_, _| false, eval)
}

/// Evaluate with all captures. Some variables of the scope can be unbound in this solution.
#[cfg(feature = "lateral")]
pub(super) fn with_bound<T>(local: &mut LocalVocab, eval: impl FnOnce(&mut LocalVocab) -> T) -> T {
    hiding(local, false, |_, _| true, eval)
}

/// Evaluate the pattern inside a projection to `vars`, or a grouping by them. Other variables
/// of a left solution have namesakes there, but those of an EXISTS are the same.
fn keeping<T>(
    local: &mut LocalVocab,
    vars: &[Variable],
    eval: impl FnOnce(&mut LocalVocab) -> T,
) -> T {
    let context = local.scope.as_deref().and_then(|scope| scope.context);
    hiding(local, false, |i, v| Some(i) < context || vars.contains(v), eval)
}

/// Fill the unbound cells of the variables of an EXISTS. A solution of a group inside has all
/// of them, which DISTINCT, grouping and MINUS notice.
fn fill(graph: &Graph, local: &mut LocalVocab, b: &mut Bindings) {
    let Some(context) = local.scope.as_deref().and_then(|scope| scope.context) else {
        return;
    };
    let captures: Vec<_> = captured(local)
        .take(context)
        .filter_map(|(v, term)| Some((b.col(v)?, term.clone())))
        .collect();
    for (column, term) in captures {
        let id = stored(graph, local, &term);
        for row in b.rows.iter_mut().filter(|row| row[column] == NO_ID) {
            row[column] = id;
        }
    }
}

/// Is `p` a sub-SELECT alone between braces? By the draft these braces are no group.
fn is_select(p: &GraphPattern) -> bool {
    use GraphPattern as G;
    matches!(p, G::Project { .. } | G::Distinct { .. } | G::Reduced { .. } | G::Slice { .. })
}

/// The variables that the sub-SELECT `p` computes from its groups.
fn computed(mut p: &GraphPattern) -> Vec<&Variable> {
    use GraphPattern as G;
    while let G::Distinct { inner } | G::Reduced { inner } | G::Slice { inner, .. } = p {
        p = inner;
    }
    if let G::Project { inner, .. } = p {
        p = inner;
    }
    let mut found = Vec::new();
    loop {
        p = match p {
            G::OrderBy { inner, .. } | G::Filter { inner, .. } => inner,
            G::Extend { inner, variable, .. } => {
                found.push(variable);
                inner
            }
            G::Group { aggregates, .. } => {
                found.extend(aggregates.iter().map(|(output, _)| output));
                return found;
            }
            _ => return Vec::new(),
        }
    }
}

/// A sub-SELECT inside a scope. A variable that it computes from its groups can have the name
/// of a captured one. If the sub-SELECT is `joined` with the captures, the values have to
/// agree, but only after its LIMIT.
#[inline(never)]
fn select(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    joined: bool,
) -> Result<Bindings, String> {
    let scope = local.scope.clone().filter(|scope| scope.context.is_some());
    // The syntax of LATERAL has no such variables.
    let computed = if scope.is_some() { computed(p) } else { Vec::new() };
    let replaced: Vec<_> =
        computed.into_iter().filter_map(|v| local.correlation.remove_entry(v)).collect();
    if replaced.is_empty() {
        return eval_graph_pattern_unsubstituted(graph, local, p, None);
    }
    local.scope = scope.as_deref().map(|scope| Arc::new(scope.replacing(replaced.clone())));
    let found = eval_graph_pattern_unsubstituted(graph, local, p, None);
    local.scope = scope;
    local.correlation.extend(replaced);
    let mut b = found?;
    if joined {
        b = restrict(graph, local, b);
        fill(graph, local, &mut b);
    }
    Ok(b)
}

/// SELECT inside a scope: `eval` evaluates the pattern that it projects.
#[inline(never)]
pub(super) fn project(
    graph: &Graph,
    local: &mut LocalVocab,
    vars: &[Variable],
    eval: impl FnOnce(&mut LocalVocab) -> Result<Option<Bindings>, String>,
) -> Result<Option<Bindings>, String> {
    let Some(b) = keeping(local, vars, eval)? else {
        return Ok(None);
    };
    let mut b = project_bindings(b, vars);
    fill(graph, local, &mut b);
    Ok(Some(b))
}

/// MINUS inside a scope.
#[inline(never)]
pub(super) fn minus(
    graph: &Graph,
    local: &mut LocalVocab,
    mut l: Bindings,
    right: &GraphPattern,
) -> Result<Bindings, String> {
    let Some(context) = local.scope.as_deref().and_then(|scope| scope.context) else {
        let r = operand(graph, local, &l, right)?;
        return Ok(minus_bindings(l, r));
    };
    // Both sides have the variables of the outer solution, except that a sub-SELECT alone
    // between the braces only has those that it returns. A column that no pattern can name
    // stands for them.
    let common = Variable::new_unchecked(" context");
    let r = if is_select(right) && uses_capture(local, right) {
        let r = select(graph, local, right, false)?;
        budget::check_with_width(r.rows.len(), r.vars.len())?;
        let mut r = restrict(graph, local, r);
        let columns: Vec<_> = captured(local).take(context).filter_map(|(v, _)| r.col(v)).collect();
        r.vars.push(common.clone());
        for row in &mut r.rows {
            let returned = columns.iter().any(|&c| row[c] != NO_ID);
            row.push(if returned { 1 } else { NO_ID });
        }
        r
    } else {
        let mut r = operand(graph, local, &l, right)?;
        add_column(&mut r, &common, if is_select(right) { NO_ID } else { 1 });
        r
    };
    let width = l.vars.len();
    add_column(&mut l, &common, 1);
    let mut b = minus_bindings(l, r);
    b.vars.truncate(width);
    b.rows.iter_mut().for_each(|row| row.truncate(width));
    Ok(b)
}

// ---- The other operators -------------------------------------------------------

/// Evaluate `p`, whose captured variables keep their columns. Each level of a deep query is
/// a call of this function, so the parts with many local variables are functions of their own.
#[inline(never)]
pub(super) fn eval(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
) -> Result<Bindings, String> {
    use GraphPattern as G;
    if !uses_capture(local, p) {
        let b = without(local, |local| eval_graph_pattern_inner(graph, local, p, false))?;
        return Ok(restrict(graph, local, b));
    }
    let b = match p {
        G::Bgp { patterns } => bgp(graph, local, patterns)?,
        G::Path { subject, path: steps, object } => path(graph, local, subject, steps, object)?,
        _ if is_select(p) => select(graph, local, p, true)?,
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
pub(super) fn restrict(graph: &Graph, local: &LocalVocab, mut b: Bindings) -> Bindings {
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
    let Some(scope) = local.scope.as_deref().filter(|scope| scope.domains) else {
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
pub(super) fn stored(graph: &Graph, local: &mut LocalVocab, term: &Term) -> Id {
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

/// The join of two patterns inside a scope. Start with the one that uses a capture,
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
        let r = restrict(graph, local, r);
        return Ok(join_bindings(l, r));
    }
    let r = operand(graph, local, &l, second)?;
    Ok(join_bindings(l, r))
}

/// GROUP BY inside a scope.
#[inline(never)]
pub(super) fn group(
    graph: &Graph,
    local: &mut LocalVocab,
    inner: &GraphPattern,
    keys: &[Variable],
    aggregates: &[(Variable, AggregateExpression)],
) -> Result<Bindings, String> {
    let scope = local.scope.clone();
    let replaced = scope.as_deref().map_or(&[][..], |scope| &scope.replaced);
    if let Some(scope) = scope.as_deref().filter(|_| !replaced.is_empty()) {
        local.correlation.extend(replaced.iter().cloned());
        local.scope = Some(Arc::new(scope.replacing(Vec::new())));
    }
    let grouped = keeping(local, keys, |local| {
        let mut b = eval_graph_pattern(graph, local, inner)?;
        fill(graph, local, &mut b);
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
    });
    for (v, _) in replaced {
        local.correlation.remove(v);
    }
    local.scope = scope;
    grouped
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
        let b = without(local, |local| {
            if local.substitute_exists_domains {
                return eval_graph_pattern(graph, local, p);
            }
            restrict::eval_restricted(graph, local, p, _other, None)
        })?;
        return Ok(restrict(graph, local, b));
    }
    eval_graph_pattern(graph, local, p)
}
