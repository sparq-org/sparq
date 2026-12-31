//! Set-at-a-time EXISTS and NOT EXISTS.
//!
//! The general path evaluates the inner pattern once per solution. When the
//! pattern only sees an outer solution through its shared columns and through
//! conditions at its top level, one evaluation serves every solution: EXISTS
//! is a semijoin, with those conditions checked on each candidate pair.
//! `exists_sorted.rs` finds the pairs of a comparison if testing each takes long.
//! A BIND that reads only the outer solution becomes one more column of it. A
//! BIND at the top level that reads the inner one moves into the conditions.
//! `exists_group.rs` plans groups where the position of an outer variable
//! matters. Everything else keeps the substitution path in `compiled.rs`.

use super::exists_sorted::{exceeded, Stop};
use super::*;
use crate::algebra_walk::{all_expr, all_pattern, Visitor};
use std::borrow::Cow;

#[cfg(test)]
thread_local! {
    pub(super) static DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static BATCHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Batched tests that did not fall back to one evaluation per solution.
    pub(super) static DECIDED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Candidate pairs whose conditions this thread evaluated.
    pub(super) static PAIRS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Inner solutions in the hash table.
    pub(super) static HASHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Polls of the pair and column loops so far, and a flag to raise at a given one.
    pub(super) static POLLED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CANCEL_AT: std::cell::RefCell<Option<(usize, std::sync::Arc<std::sync::atomic::AtomicBool>)>> =
        const { std::cell::RefCell::new(None) };
    /// Rows offered to successful probes on this thread.
    pub(super) static PROBE_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Index lookups for a single triple pattern, on all threads that work for this one.
    pub(super) static LOOKUPS: std::sync::Arc<std::sync::atomic::AtomicUsize> = std::sync::Arc::default();
}

#[cfg(test)]
fn count_poll() {
    POLLED.set(POLLED.get() + 1);
    CANCEL_AT.with_borrow(|cancel| {
        if let Some((at, flag)) = cancel {
            flag.fetch_or(*at == POLLED.get(), std::sync::atomic::Ordering::Relaxed);
        }
    });
}

/// Strip negations from a conjunct that is only an EXISTS test.
fn as_exists(e: &Expression) -> Option<(&GraphPattern, bool)> {
    let mut e = e;
    let mut wanted = true;
    while let Expression::Not(inner) = e {
        wanted = !wanted;
        e = inner;
    }
    match e {
        Expression::Exists(p) => Some((p, wanted)),
        _ => None,
    }
}

/// Apply a conjunction containing EXISTS tests. Returns `false`, leaving the
/// solutions untouched, unless at least one test runs set-at-a-time.
pub(super) fn try_filter(
    graph: &Graph,
    local: &LocalVocab,
    b: &mut Bindings,
    expr: &Expression,
) -> Result<bool, String> {
    if b.rows.is_empty() || !exists_value::has_exists(expr) || !admits(local, b.rows.len(), expr) {
        return Ok(false);
    }
    let conjuncts = split_and(expr);
    if !conjuncts.iter().any(|e| match as_exists(e) {
        Some((p, _)) => batchable(b, p),
        None => exists_value::applies(b, e),
    }) {
        return Ok(false);
    }
    // The caller installed the column kinds for one consumer. The columns
    // stay the same between conjuncts, so hand them to each.
    #[cfg(feature = "id-filter-fastpath")]
    let kinds = IDFAST_NONLIT_COLS.with(|c| std::mem::take(&mut *c.borrow_mut()));
    for conjunct in conjuncts {
        if b.rows.is_empty() {
            break;
        }
        if let Some((pattern, wanted)) = as_exists(conjunct) {
            if let Some(found) = matches(graph, local, b, pattern)? {
                #[cfg(test)]
                DECIDED.set(DECIDED.get() + 1);
                let mut found = found.into_iter();
                b.retain_rows(|_| found.next() == Some(wanted));
                continue;
            }
        } else if let Some(passing) = exists_value::filter(graph, local, b, None, conjunct)? {
            let mut passing = passing.into_iter().peekable();
            let mut rows = 0..;
            b.retain_rows(|_| passing.next_if_eq(&rows.next().unwrap_or(u32::MAX)).is_some());
            continue;
        }
        #[cfg(feature = "id-filter-fastpath")]
        with_idfast_nonlit_cols(kinds.clone(), || {
            apply_filter_scalar(graph, local, b, conjunct)
        })?;
        #[cfg(not(feature = "id-filter-fastpath"))]
        apply_filter_scalar(graph, local, b, conjunct)?;
    }
    Ok(true)
}

/// Can the tests in `e` be evaluated for all `rows` solutions at once? The answer and
/// the errors have to stay the same.
pub(super) fn admits(local: &LocalVocab, rows: usize, e: &Expression) -> bool {
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return false;
    }
    #[cfg(test)]
    if DISABLED.get() {
        return false;
    }
    local.correlation.is_empty()
        && !local.substitute_exists_domains
        && !local.substitute_nested_exists
        // One evaluation charges its rows at once, and stops at other limits
        // than an evaluation per solution would.
        && !budget::working_set_limited()
        && !budget::evaluation_capacity_active()
        && !budget::canonical_answers()
        && local.strings.can_copy(rows)
        && all_expr(e, &mut Repeatable)
}

/// Is there a plan that tests `p` for all solutions at once?
pub(super) fn batchable(b: &Bindings, p: &GraphPattern) -> bool {
    !correlated(b, p) || Plan::new(b, p).is_some() || exists_group::applies(b, p)
}

/// Accepts expressions whose value depends only on the solution, so evaluating
/// them a different number of times or in another order is not observable.
struct Repeatable;

impl Visitor for Repeatable {
    fn pattern(&mut self, p: &GraphPattern) -> bool {
        !matches!(p, GraphPattern::Service { .. })
    }
    fn expression(&mut self, e: &Expression) -> bool {
        match e {
            Expression::FunctionCall(f, _) => can_skip_call(f),
            _ => true,
        }
    }
}

/// A pattern split into a part that never reads the outer solution and the
/// conditions that do.
pub(super) struct Plan<'a> {
    pub(super) core: GraphPattern,
    pub(super) conditions: Vec<Cow<'a, Expression>>,
    /// Columns to add to the outer solutions, in order. Each may read the ones before it.
    pub(super) computed: Vec<(Variable, Expression)>,
    /// Does the pattern have a BIND? If one stays in the core, no condition reads its variable.
    pub(super) binds: bool,
}

impl<'a> Plan<'a> {
    fn new(outer: &Bindings, pattern: &'a GraphPattern) -> Option<Self> {
        let mut layers = Vec::new();
        let mut core = pattern;
        while let GraphPattern::Filter { inner, .. } | GraphPattern::Extend { inner, .. } = core {
            layers.push(core);
            core = inner;
        }
        let mut split = Split::new(outer, pattern)?;
        let mut core = split.independent(core, false)?;
        // Values to put in place of a variable in the layers further out.
        let mut inlined: Vec<(&Variable, Expression)> = Vec::new();
        let mut conditions = Vec::new();
        // From the inside, preserving the original evaluation order.
        while let Some(layer) = layers.pop() {
            match layer {
                GraphPattern::Filter { expr, .. } => {
                    let certain = certain(&core);
                    let mut reading = Vec::new();
                    let mut local = Vec::new();
                    for e in split_and(expr) {
                        if !can_skip_expression(e) {
                            return None;
                        }
                        let e = inline_all(e, &inlined)?;
                        if split.reads_outer(&certain, &e) {
                            reading.push(e);
                        } else {
                            local.push(e);
                        }
                    }
                    for e in local.into_iter().rev() {
                        core = GraphPattern::Filter { expr: e.into_owned(), inner: Box::new(core) };
                    }
                    conditions.push(reading);
                }
                GraphPattern::Extend { variable, expression, .. } => {
                    if !can_skip_expression(expression) {
                        return None;
                    }
                    let e = inline_all(expression, &inlined)?.into_owned();
                    let sides = split.sides(&core, &e)?;
                    if !sides.inner {
                        split.compute(variable, e)?;
                        continue;
                    }
                    // COALESCE keeps a comparison from evaluating the arithmetic
                    // in a different way than BIND does.
                    let value = match e {
                        Expression::Variable(_) => e,
                        e => Expression::Coalesce(vec![e]),
                    };
                    let fits = |layer: &&GraphPattern| match layer {
                        GraphPattern::Filter { expr: e, .. } | GraphPattern::Extend { expression: e, .. } => {
                            replaced(e, variable, &value).is_some()
                        }
                        _ => false,
                    };
                    if layers.iter().all(fits) {
                        inlined.push((variable, value));
                    } else if sides.outer {
                        return None;
                    } else {
                        split.kept.push(variable.clone());
                        core = GraphPattern::Extend {
                            inner: Box::new(core),
                            variable: variable.clone(),
                            expression: value,
                        };
                    }
                }
                _ => return None,
            }
        }
        // The conditions of the outer layers come first.
        let conditions: Vec<_> = conditions.into_iter().rev().flatten().collect();
        // A term computed in the core has no ID that `pair` can read.
        if split.kept.iter().any(|v| conditions.iter().any(|e| expr_has_var(e, v))) {
            return None;
        }
        Some(Self { core, conditions, computed: split.computed, binds: !split.binds.is_empty() })
    }

    fn computes(&self, v: &Variable) -> bool {
        self.computed.iter().any(|(c, _)| c == v)
    }
}

/// Put a value in place of `v`, or return `None` where that could differ from
/// reading a column of the same values. An error leaves such a column unbound,
/// which only BOUND can tell apart. Arithmetic, also on the other side of a
/// comparison, handles overflow differently for terms and for computed numbers.
fn inline(e: &Expression, v: &Variable, value: &Expression) -> Option<Expression> {
    use Expression as E;
    if !expr_has_var(e, v) {
        return Some(e.clone());
    }
    // Another variable holds the very same term.
    let computed = !matches!(value, E::Variable(_));
    let go = |e: &E| inline(e, v, value).map(Box::new);
    let all = |list: &[E]| list.iter().map(|e| inline(e, v, value)).collect::<Option<Vec<_>>>();
    if let E::Equal(a, b) | E::Greater(a, b) | E::GreaterOrEqual(a, b) | E::Less(a, b) | E::LessOrEqual(a, b) = e {
        if computed && (expr_has_arith(a) || expr_has_arith(b)) {
            return None;
        }
    }
    Some(match e {
        E::Variable(_) => value.clone(),
        E::Bound(_) | E::Exists(_) => return None,
        E::Add(..) | E::Subtract(..) | E::Multiply(..) | E::Divide(..) if computed => return None,
        E::Add(a, b) => E::Add(go(a)?, go(b)?),
        E::Subtract(a, b) => E::Subtract(go(a)?, go(b)?),
        E::Multiply(a, b) => E::Multiply(go(a)?, go(b)?),
        E::Divide(a, b) => E::Divide(go(a)?, go(b)?),
        E::Or(a, b) => E::Or(go(a)?, go(b)?),
        E::And(a, b) => E::And(go(a)?, go(b)?),
        E::Equal(a, b) => E::Equal(go(a)?, go(b)?),
        E::SameTerm(a, b) => E::SameTerm(go(a)?, go(b)?),
        E::Greater(a, b) => E::Greater(go(a)?, go(b)?),
        E::GreaterOrEqual(a, b) => E::GreaterOrEqual(go(a)?, go(b)?),
        E::Less(a, b) => E::Less(go(a)?, go(b)?),
        E::LessOrEqual(a, b) => E::LessOrEqual(go(a)?, go(b)?),
        E::UnaryPlus(a) => E::UnaryPlus(go(a)?),
        E::UnaryMinus(a) => E::UnaryMinus(go(a)?),
        E::Not(a) => E::Not(go(a)?),
        E::If(a, b, c) => E::If(go(a)?, go(b)?, go(c)?),
        E::In(a, list) => E::In(go(a)?, all(list)?),
        E::Coalesce(list) => E::Coalesce(all(list)?),
        E::FunctionCall(f, args) => E::FunctionCall(f.clone(), all(args)?),
        E::NamedNode(_) | E::Literal(_) => e.clone(),
    })
}

/// The most parts of an expression with values in place of its variables. Each BIND of a chain
/// can double the one before it.
const MAX_PARTS: usize = 10_000;

fn replaced(e: &Expression, v: &Variable, value: &Expression) -> Option<Expression> {
    struct Count<'a>(&'a Variable, usize, usize);
    impl Visitor for Count<'_> {
        fn expression(&mut self, e: &Expression) -> bool {
            self.1 += 1;
            self.2 += usize::from(matches!(e, Expression::Variable(v) if v == self.0));
            true
        }
    }
    let count = |e| {
        let mut count = Count(v, 0, 0);
        all_expr(e, &mut count);
        (count.1, count.2)
    };
    let (parts, mentions) = count(e);
    if mentions.saturating_mul(count(value).0).saturating_add(parts) > MAX_PARTS {
        return None;
    }
    inline(e, v, value)
}

fn inline_all<'a>(e: &'a Expression, values: &[(&Variable, Expression)]) -> Option<Cow<'a, Expression>> {
    let mut e = Cow::Borrowed(e);
    for (v, value) in values {
        if expr_has_var(&e, v) {
            e = Cow::Owned(replaced(&e, v, value)?);
        }
    }
    Some(e)
}

pub(super) fn certain(p: &GraphPattern) -> FxHashSet<Variable> {
    let mut vars = FxHashSet::default();
    certain_vars(p, &mut vars);
    vars
}

/// The variables that BIND introduces, with repetitions. Checking fails if one of
/// them is read where it is not in scope, since it can become a column of every solution.
#[derive(Default)]
struct Binds {
    variables: Vec<Variable>,
    checking: bool,
}

impl Visitor for Binds {
    fn pattern(&mut self, p: &GraphPattern) -> bool {
        use GraphPattern as G;
        match p {
            G::Extend { variable, .. } if !self.checking => self.variables.push(variable.clone()),
            G::Extend { inner, expression: e, .. } | G::Filter { inner, expr: e } if self.checking => {
                let scope = in_scope_vars(inner);
                return !matches!(p, G::Extend { variable, .. } if scope.contains(variable))
                    && self.variables.iter().all(|v| scope.contains(v) || !expr_has_var(e, v));
            }
            _ => {}
        }
        true
    }
}

/// The solutions that an expression needs to be evaluated.
struct Sides {
    outer: bool,
    inner: bool,
}

/// Takes the BINDs that only read the outer solution out of a pattern.
struct Split<'b> {
    outer: &'b Bindings,
    binds: Vec<Variable>,
    computed: Vec<(Variable, Expression)>,
    /// Variables of the BINDs that stay.
    kept: Vec<Variable>,
}

impl<'b> Split<'b> {
    fn new(outer: &'b Bindings, pattern: &GraphPattern) -> Option<Self> {
        let mut binds = Binds::default();
        all_pattern(pattern, &mut binds);
        if !binds.variables.is_empty() {
            binds.checking = true;
            if binds.variables.iter().any(|v| outer.col(v).is_some()) || !all_pattern(pattern, &mut binds) {
                return None;
            }
        }
        Some(Self { outer, binds: binds.variables, computed: Vec::new(), kept: Vec::new() })
    }

    /// Would substitution change the value of `e`? A variable that is bound in
    /// every inner solution equals the outer one in every compatible pair.
    fn reads_outer(&self, certain: &FxHashSet<Variable>, e: &Expression) -> bool {
        self.outer
            .vars
            .iter()
            .chain(self.computed.iter().map(|(v, _)| v))
            .any(|v| !certain.contains(v) && expr_has_var(e, v))
    }

    /// Where the value of `e` over `inner` can be computed. Declines if `e`
    /// reads an outer variable that only some inner solutions bind.
    fn sides(&self, inner: &GraphPattern, e: &Expression) -> Option<Sides> {
        struct Variables(Vec<Variable>);
        impl Visitor for Variables {
            fn expression(&mut self, e: &Expression) -> bool {
                if let Expression::Variable(v) | Expression::Bound(v) = e {
                    self.0.push(v.clone());
                }
                true
            }
        }
        let mut variables = Variables(Vec::new());
        all_expr(e, &mut variables);
        let scope = in_scope_vars(inner);
        let certain = certain(inner);
        let mut sides = Sides { outer: false, inner: false };
        for v in &variables.0 {
            let column = self.outer.col(v);
            let known = column.is_some() || self.computed.iter().any(|(c, _)| c == v);
            match (known, scope.contains(v)) {
                (true, false) => sides.outer = true,
                (true, true) if !certain.contains(v) => return None,
                // Either side has the value, except that an unbound outer cell takes the inner one.
                (true, true) => {
                    sides.inner |= column.is_none_or(|c| self.outer.rows.iter().any(|row| row[c] == NO_ID));
                }
                (false, true) => sides.inner = true,
                // Unbound in every solution.
                (false, false) => {}
            }
        }
        Some(sides)
    }

    /// Declines a variable of two BINDs, whose values would have to agree.
    fn compute(&mut self, v: &Variable, e: Expression) -> Option<()> {
        let unique = self.binds.iter().filter(|b| *b == v).count() == 1;
        unique.then(|| self.computed.push((v.clone(), e)))
    }

    /// The pattern without the BINDs that move to the outer solutions, if it can be
    /// evaluated once, with compatibility checked afterwards. Projection and OPTIONAL
    /// follow the substitution rule, and MINUS compares domains, so they stay on the
    /// general path. A column would also restrict the other branch of a UNION.
    fn independent(&mut self, p: &GraphPattern, in_union: bool) -> Option<GraphPattern> {
        use GraphPattern as G;
        let unit = |p: &G| matches!(p, G::Bgp { patterns } if patterns.is_empty());
        Some(match p {
            G::Bgp { .. } | G::Path { .. } | G::Values { .. } => p.clone(),
            G::Join { left, right } => {
                let left = self.independent(left, in_union)?;
                let right = self.independent(right, in_union)?;
                if !self.kept.is_empty() {
                    let scope = in_scope_vars(&left);
                    if in_scope_vars(&right).iter().any(|v| scope.contains(v) && self.kept.contains(v)) {
                        return None;
                    }
                }
                // A BIND can leave nothing behind.
                if unit(&left) {
                    right
                } else if unit(&right) {
                    left
                } else {
                    G::Join { left: Box::new(left), right: Box::new(right) }
                }
            }
            G::Union { left, right } => G::Union {
                left: Box::new(self.independent(left, true)?),
                right: Box::new(self.independent(right, true)?),
            },
            G::Graph { name, inner } => {
                G::Graph { name: name.clone(), inner: Box::new(self.independent(inner, in_union)?) }
            }
            G::Filter { expr, inner } => {
                let inner = self.independent(inner, in_union)?;
                if !can_skip_expression(expr) || self.reads_outer(&certain(&inner), expr) {
                    return None;
                }
                G::Filter { expr: expr.clone(), inner: Box::new(inner) }
            }
            G::Extend { inner, variable, expression } => {
                let inner = self.independent(inner, in_union)?;
                if !can_skip_expression(expression) {
                    return None;
                }
                let sides = self.sides(&inner, expression)?;
                if !sides.inner && !in_union {
                    self.compute(variable, expression.clone())?;
                    return Some(inner);
                }
                if sides.outer {
                    return None;
                }
                self.kept.push(variable.clone());
                G::Extend { inner: Box::new(inner), variable: variable.clone(), expression: expression.clone() }
            }
            _ => return None,
        })
    }
}

fn correlated(outer: &Bindings, pattern: &GraphPattern) -> bool {
    outer.vars.iter().any(|v| pattern_has_var(pattern, v))
}

/// The outer columns that `pattern` reads and the computed ones, with a
/// vocabulary for their terms. The rows keep their order.
fn with_columns<'d>(
    graph: &Graph,
    local: &LocalVocab<'d>,
    outer: &Bindings,
    pattern: &GraphPattern,
    computed: &[(Variable, Expression)],
) -> Result<(Bindings, LocalVocab<'d>), String> {
    let mut vocab = local.nested();
    let columns: Vec<usize> =
        (0..outer.vars.len()).filter(|&c| pattern_has_var(pattern, &outer.vars[c])).collect();
    let mut vars: Vec<Variable> = columns.iter().map(|&c| outer.vars[c].clone()).collect();
    let mut rows = Vec::with_capacity(outer.rows.len());
    let mut rest = outer.rows.as_slice();
    while !rest.is_empty() {
        #[cfg(test)]
        count_poll();
        budget::check(0)?;
        // Enough rows to share them out over threads, else few enough to stop soon.
        #[cfg(feature = "parallel")]
        let step = if rest.len() >= PAR_THRESHOLD { PAR_THRESHOLD } else { 1024 };
        #[cfg(not(feature = "parallel"))]
        let step = 1024;
        let (batch, later) = rest.split_at(step.min(rest.len()));
        rest = later;
        let mut cell = |id: Id| if is_local(id) { vocab.intern(local.term(id).clone()) } else { id };
        let batch = batch.iter().map(|row| columns.iter().map(|&c| cell(row[c])).collect()).collect();
        let mut batch = Bindings::unsorted(vars.clone(), batch);
        for (v, e) in computed {
            batch = extend_bindings(graph, &mut vocab, batch, v, e)?;
        }
        rows.extend(batch.rows);
    }
    vars.extend(computed.iter().map(|(v, _)| v.clone()));
    Ok((Bindings::unsorted(vars, rows), vocab))
}

/// One verdict per outer solution, or `None` to test them one at a time.
pub(super) fn matches(
    graph: &Graph,
    local: &LocalVocab,
    outer: &Bindings,
    pattern: &GraphPattern,
) -> Result<Option<Vec<bool>>, String> {
    if !correlated(outer, pattern) {
        // Nothing to substitute: every solution has the same verdict.
        let found = eval_exists(graph, local, outer, &outer.rows[0], pattern)?;
        return Ok(Some(vec![found; outer.rows.len()]));
    }
    let Some(plan) = Plan::new(outer, pattern) else {
        return exists_group::matches(graph, local, outer, pattern);
    };
    if compares_literals_only(graph, local, outer, &plan)
        && !reads_once(graph, outer.rows.len(), Some(&plan.core), &plan.conditions)?
    {
        return Ok(None);
    }
    if plan.computed.is_empty() {
        return single_pass(graph, local, outer, &plan);
    }
    let (outer, vocab) = with_columns(graph, local, outer, pattern, &plan.computed)?;
    single_pass(graph, &vocab, &outer, &plan)
}

/// Evaluate the core once, and look for a solution that is compatible with
/// each outer one and passes the conditions. `outer` has the computed columns.
pub(super) fn single_pass(
    graph: &Graph,
    local: &LocalVocab,
    outer: &Bindings,
    plan: &Plan,
) -> Result<Option<Vec<bool>>, String> {
    #[cfg(test)]
    BATCHED.set(BATCHED.get() + 1);
    if plan.conditions.is_empty() {
        if let GraphPattern::Bgp { patterns } = &plan.core {
            if let [tp] = patterns.as_slice() {
                if let Some(found) = probe(graph, local, outer, tp)? {
                    return Ok(Some(found));
                }
            }
        }
    }

    // Only the shared columns and those read by a condition matter.
    let mut needed: Vec<Variable> = Vec::new();
    plan.core.on_in_scope_variable(|v| {
        if !needed.contains(v)
            && (outer.col(v).is_some() || plan.conditions.iter().any(|e| expr_has_var(e, v)))
        {
            needed.push(v.clone());
        }
    });
    let mut inner_local = local.nested();
    let mut inner = restrict::eval_restricted(
        graph,
        &mut inner_local,
        &plan.core,
        outer,
        (!needed.is_empty()).then_some(&needed),
    )?;
    budget::check(inner.rows.len())?;
    if inner.rows.is_empty() {
        return Ok(Some(vec![false; outer.rows.len()]));
    }
    // Terms that nobody reads may be computed, or come from another graph.
    if plan.binds && inner.vars.len() > needed.len() {
        inner = project_bindings(inner, &needed);
    }
    pair(graph, local, outer, &inner, plan, false)
}

/// An outer cell as an ID of the active graph. A computed term that the graph
/// does not contain matches no stored one.
fn stored(graph: &Graph, local: &LocalVocab, id: Id) -> Option<Id> {
    if is_local(id) {
        graph.id_of(local.term(id))
    } else {
        Some(id)
    }
}

/// A single triple pattern is an index lookup per solution, unless reading
/// the pattern once is cheaper.
pub(super) fn probe(
    graph: &Graph,
    local: &LocalVocab,
    outer: &Bindings,
    tp: &TriplePattern,
) -> Result<Option<Vec<bool>>, String> {
    if has_quoted_triple_term(tp) || has_intra_triple_repeated_var(tp) {
        return Ok(None);
    }
    let (id_pat, vars, unsatisfiable) = prepare_pattern(graph, tp)?;
    if unsatisfiable || view::default_is_empty() {
        return Ok(Some(vec![false; outer.rows.len()]));
    }
    if outer.rows.len() / 4 > graph.store().estimate(&id_pat) {
        return Ok(None);
    }
    let columns: [Option<usize>; 3] =
        std::array::from_fn(|pos| vars[pos].as_ref().and_then(|v| outer.col(v)));
    #[cfg(test)]
    let lookups = LOOKUPS.with(std::sync::Arc::clone);
    let test = |rows: &[Row]| -> Result<Vec<bool>, String> {
        let mut last: Option<(IdPattern, bool)> = None;
        rows.iter()
            .enumerate()
            .map(|(i, row)| {
                if i.is_multiple_of(1024) {
                    budget::check(0)?;
                }
                let mut bound = id_pat;
                for (slot, col) in bound.iter_mut().zip(columns) {
                    let Some(id) = col.map(|c| row[c]).filter(|&id| id != NO_ID) else {
                        continue;
                    };
                    match stored(graph, local, id) {
                        Some(id) => *slot = Some(id),
                        None => return Ok(false),
                    }
                }
                if let Some((_, found)) = last.filter(|(key, _)| *key == bound) {
                    return Ok(found);
                }
                #[cfg(test)]
                lookups.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let mut found = false;
                let _ = graph.store().scan_batches(&bound, None, |_batch| {
                    #[cfg(test)]
                    PROBE_ROWS.set(PROBE_ROWS.get() + _batch.rows.len());
                    found = true;
                    std::ops::ControlFlow::Break(())
                });
                last = Some((bound, found));
                Ok(found)
            })
            .collect()
    };
    #[cfg(feature = "parallel")]
    if outer.rows.len() >= PAR_THRESHOLD {
        use rayon::prelude::*;
        let state = WorkerState::capture();
        let chunks = outer
            .rows
            .par_chunks(PAR_THRESHOLD / 4)
            .map(|rows| {
                let _state = state.enter();
                test(rows)
            })
            .collect::<Result<Vec<_>, String>>();
        return Ok(Some(state.finish(chunks)?.concat()));
    }
    test(&outer.rows).map(Some)
}

/// Can `=` between this term and another only hold if both are the same term?
/// Literals and triple terms also compare by value.
fn is_name(graph: &Graph, local: &LocalVocab, id: Id) -> bool {
    use sparq_core::dict::{is_inline, TermParts};
    if id == NO_ID || is_inline(id) {
        return false;
    }
    if is_local(id) {
        return matches!(local.term(id), Term::NamedNode(_) | Term::BlankNode(_));
    }
    matches!(graph.dict().term_parts(id), TermParts::Iri { .. } | TermParts::Blank(_))
}

/// Is it cheaper to read the group once, and then find its values, than to read
/// the values again for each solution? The answer is a guess. `core` is `None` if
/// it is more than a pattern.
pub(super) fn reads_once(
    graph: &Graph,
    solutions: usize,
    core: Option<&GraphPattern>,
    conditions: &[Cow<Expression>],
) -> Result<bool, String> {
    // To find a value costs about as much as reading it a few times.
    const READS: usize = 4;
    let Some(core) = core.filter(|core| is_conjunctive(core)) else {
        return Ok(solutions >= 2 * READS);
    };
    let mut patterns = Vec::new();
    flatten_conjunction(core, &mut patterns, &mut Vec::new());
    if patterns.is_empty() {
        return Ok(true);
    }
    let prepared = prepare_bgp(graph, &patterns)?;
    let compared = |v: &Variable| conditions.iter().any(|e| expr_has_var(e, v));
    // A constant in place of the outer value lets an evaluation skip the join, but
    // not the values.
    let values = prepared.iter().filter(|p| p.pos_vars.iter().flatten().any(compared)).map(|p| p.est).max();
    let whole = prepared.iter().map(|p| p.est as f64).sum::<f64>() + estimate_block(graph, &prepared).0;
    Ok(solutions as f64 * values.unwrap_or(0) as f64 >= READS as f64 * whole)
}

/// Is an equality with a literal the only link to the outer solutions? Then it
/// becomes a constant of the group if there are few of them, see [`reads_once`].
pub(super) fn compares_literals_only(graph: &Graph, local: &LocalVocab, outer: &Bindings, plan: &Plan) -> bool {
    if correlated(outer, &plan.core) || plan.computed.iter().any(|(v, _)| pattern_has_var(&plan.core, v)) {
        return false;
    }
    let mut found = false;
    for condition in &plan.conditions {
        match condition.as_ref() {
            Expression::SameTerm(..) => return false,
            Expression::Equal(a, b) => {
                let (Expression::Variable(a), Expression::Variable(b)) = (a.as_ref(), b.as_ref()) else {
                    continue;
                };
                if plan.computes(a) || plan.computes(b) {
                    continue;
                }
                let ((Some(col), None) | (None, Some(col))) = (outer.col(a), outer.col(b)) else {
                    continue;
                };
                if outer.rows.iter().any(|row| row[col] == NO_ID || is_name(graph, local, row[col])) {
                    return false;
                }
                found = true;
            }
            _ => {}
        }
    }
    found
}

/// The outer and inner columns that a condition requires to hold the same
/// term, or `Err` if it compares an outer variable by value.
fn equality(
    graph: &Graph,
    local: &LocalVocab,
    outer: &Bindings,
    inner: &Bindings,
    condition: &Expression,
) -> Result<Option<(usize, usize)>, ()> {
    let (Expression::Equal(a, b) | Expression::SameTerm(a, b)) = condition else {
        return Ok(None);
    };
    let (Expression::Variable(a), Expression::Variable(b)) = (a.as_ref(), b.as_ref()) else {
        return Ok(None);
    };
    // A variable of both sides takes its value from the inner solution.
    let columns = |a, b| match inner.col(a) {
        None => Some((outer.col(a)?, inner.col(b)?)),
        Some(_) => None,
    };
    let Some((left, right)) = columns(a, b).or_else(|| columns(b, a)) else {
        return Ok(None);
    };
    let names = |rows: &[Row], col: usize| rows.iter().all(|row| is_name(graph, local, row[col]));
    if matches!(condition, Expression::SameTerm(..)) || names(&inner.rows, right) || names(&outer.rows, left) {
        Ok(Some((left, right)))
    } else {
        Err(())
    }
}

/// Does some inner solution agree with each outer one and pass the conditions?
/// `local` holds the computed terms of the outer solutions, and those of the
/// inner ones too if they have the `same_vocabulary`.
pub(super) fn pair(
    graph: &Graph,
    local: &LocalVocab,
    outer: &Bindings,
    inner: &Bindings,
    plan: &Plan,
    same_vocabulary: bool,
) -> Result<Option<Vec<bool>>, String> {
    let conditions = &plan.conditions;
    // A term computed inside the group has an ID of the group's own
    // vocabulary, which must not be read or compared here.
    if !same_vocabulary && inner.rows.iter().any(|row| row.iter().any(|&id| is_local(id))) {
        return Ok(None);
    }
    let (vars, shared, extra) = join_layout(outer, inner);
    let (mut outer_cols, mut inner_cols): (Vec<usize>, Vec<usize>) = shared.iter().copied().unzip();
    // An equality narrows the candidates like a shared column, except that
    // it fails if the outer cell is unbound.
    let mut by_value = false;
    for condition in conditions {
        match equality(graph, local, outer, inner, condition) {
            Ok(Some((left, right))) => {
                outer_cols.push(left);
                inner_cols.push(right);
            }
            Ok(None) => {}
            Err(()) => by_value |= !plan.computed.iter().any(|(v, _)| expr_has_var(condition, v)),
        }
    }
    let layout = Bindings::unsorted(vars, Vec::new());
    let own = &layout.vars[outer.vars.len()..];
    let lookup = exists_sorted::Lookup::new(conditions.iter().map(|e| &**e), own, &layout, local);
    // Substitution turns an equality into a constant of the inner pattern,
    // which is faster than testing every pair without an order. A BIND inside
    // the group is not substituted.
    if by_value && outer_cols.is_empty() && lookup.is_none() {
        return Ok(None);
    }
    // An unbound inner cell is compatible with every key.
    if any_unbound(&inner.rows, &inner_cols) {
        return Ok(None);
    }
    let cost = budget::rows_for_expressions(conditions.iter().map(|e| &**e));
    let conditions: Vec<CompiledExpr> = conditions
        .iter()
        .map(|e| compile_expr(e, &layout, local))
        .collect();
    let inner_id = |&c: &usize, row: &Row| match row[c] {
        id if same_vocabulary || !is_local(id) => Some(id),
        id => stored(graph, local, id),
    };
    let outer_key = |row: &Row| -> Option<Key> { outer_cols.iter().map(|c| inner_id(c, row)).collect() };
    let mut groups: FxHashMap<Key, SmallVec<[u32; 4]>> = FxHashMap::default();
    // A few outer solutions need only a small part of a large inner result.
    let few = outer.rows.len() < inner.rows.len();
    if few {
        groups.extend(outer.rows.iter().filter_map(outer_key).map(|key| (key, SmallVec::new())));
    }
    for (i, row) in inner.rows.iter().enumerate() {
        let key: Key = inner_cols.iter().map(|&c| row[c]).collect();
        let group = if few {
            let Some(group) = groups.get_mut(&key) else {
                continue;
            };
            group
        } else {
            groups.entry(key).or_default()
        };
        // Without a condition the first match settles the test.
        if !conditions.is_empty() || group.is_empty() {
            let Ok(i) = u32::try_from(i) else {
                return Ok(None);
            };
            group.push(i);
            #[cfg(test)]
            HASHED.set(HASHED.get() + 1);
        }
    }

    let orders: FxHashMap<&Key, exists_sorted::Order> = match &lookup {
        Some(_) => groups
            .iter()
            .filter(|(_, group)| exists_sorted::Order::worthwhile(group.len()))
            .map(|(key, _)| (key, exists_sorted::Order::default()))
            .collect(),
        None => FxHashMap::default(),
    };

    const PAIRS_PER_CHECK: usize = 1024;
    let limits = budget::snapshot();
    let test = |rows: &[Row]| -> Result<Vec<bool>, Stop> {
        // The first pair looks at the limits.
        let pairs = std::cell::Cell::new(PAIRS_PER_CHECK);
        let poll = || -> Result<(), Stop> {
            #[cfg(test)]
            count_poll();
            if pairs.get() < PAIRS_PER_CHECK {
                pairs.set(pairs.get() + cost);
                return Ok(());
            }
            pairs.set(cost);
            match limits.why(0) {
                Some(why) => Err(exceeded(why)),
                None => Ok(()),
            }
        };
        let mut reader = exists_sorted::Reader::new(graph, local, &layout, &extra, &poll);
        let mut merged = Row::new();
        let mut passes = |left: &Row, right: &Row| -> Result<bool, Stop> {
            if conditions.is_empty() {
                return Ok(true);
            }
            poll()?;
            #[cfg(test)]
            PAIRS.set(PAIRS.get() + 1);
            merged.clear();
            merged.extend_from_slice(left);
            for &(l, r) in &shared {
                if merged[l] == NO_ID {
                    merged[l] = right[r];
                }
            }
            merged.extend(extra.iter().map(|&c| right[c]));
            for e in &conditions {
                let value = eval_compiled(graph, local, &layout, &merged, e).map_err(|e| (None, e))?;
                if !effective_boolean(&value, local.ebv_semantics) {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        let mut found = Vec::with_capacity(rows.len());
        for (i, row) in rows.iter().enumerate() {
            if i.is_multiple_of(1024) {
                if let Some(why) = limits.why(0) {
                    return Err(exceeded(why));
                }
            }
            let mut hit = false;
            match outer_key(row) {
                None => {}
                Some(key) if key[shared.len()..].contains(&NO_ID) => {}
                Some(key) if key.contains(&NO_ID) => {
                    // An unbound outer cell was never substituted.
                    for candidate in &inner.rows {
                        poll()?;
                        let compatible = key
                            .iter()
                            .zip(&inner_cols)
                            .all(|(&id, &c)| id == NO_ID || id == candidate[c]);
                        if compatible && passes(row, candidate)? {
                            hit = true;
                            break;
                        }
                    }
                }
                Some(key) => {
                    let group = groups.get(&key).map(SmallVec::as_slice).unwrap_or_default();
                    if let Some((lookup, order)) = lookup.as_ref().zip(orders.get(&key)) {
                        let group = exists_sorted::Group { rows: &inner.rows, members: group };
                        hit = order.find(lookup, &mut reader, group, row, &limits, &mut passes)?;
                    } else {
                        for &i in group {
                            if passes(row, &inner.rows[i as usize])? {
                                hit = true;
                                break;
                            }
                        }
                    }
                }
            }
            found.push(hit);
        }
        Ok(found)
    };
    let own = |(_cause, message): Stop| {
        #[cfg(feature = "parallel")]
        if let Some(cause) = _cause {
            budget::record_worker_failure(cause);
        }
        #[cfg(not(feature = "parallel"))]
        budget::exhausted(0);
        message
    };
    #[cfg(feature = "parallel")]
    let found = if outer.rows.len() >= PAR_THRESHOLD {
        use rayon::prelude::*;
        let state = WorkerState::capture();
        let found = outer
            .rows
            .par_chunks(1024)
            .map(|rows| {
                let _state = state.enter();
                test(rows)
            })
            .collect::<Result<Vec<_>, Stop>>()
            .map(|chunks| chunks.concat())
            .map_err(own);
        state.finish(found)?
    } else {
        test(&outer.rows).map_err(own)?
    };
    #[cfg(not(feature = "parallel"))]
    let found = test(&outer.rows).map_err(own)?;
    Ok(Some(found))
}
