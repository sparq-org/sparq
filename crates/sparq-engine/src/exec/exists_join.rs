//! Set-at-a-time EXISTS and NOT EXISTS.
//!
//! The general path evaluates the inner pattern once per solution. When the
//! pattern only sees an outer solution through its shared columns and through
//! conditions at its top level, one evaluation serves every solution: EXISTS
//! is a semijoin, with those conditions checked on each candidate pair.
//! `exists_group.rs` plans groups where the position of an outer variable
//! matters. Everything else keeps the substitution path in `compiled.rs`.

use super::*;
use crate::algebra_walk::{all_expr, Visitor};

#[cfg(test)]
thread_local! {
    pub(super) static DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static BATCHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Candidate pairs whose conditions this thread evaluated.
    pub(super) static PAIRS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Inner solutions in the hash table.
    pub(super) static HASHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Polls of the pair loop so far, and a flag to raise at a given one.
    pub(super) static POLLED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CANCEL_AT: std::cell::RefCell<Option<(usize, std::sync::Arc<std::sync::atomic::AtomicBool>)>> =
        const { std::cell::RefCell::new(None) };
    /// Rows offered to successful probes on this thread.
    pub(super) static PROBE_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Index lookups for a single triple pattern, on all threads that work for this one.
    pub(super) static LOOKUPS: std::sync::Arc<std::sync::atomic::AtomicUsize> = std::sync::Arc::default();
}

/// Strip negations from a conjunct that is only an EXISTS test.
pub(super) fn as_exists(e: &Expression) -> Option<(&GraphPattern, bool)> {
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
    let conjuncts = match expr {
        Expression::Exists(_) | Expression::Not(_) | Expression::And(..) => split_and(expr),
        _ => return Ok(false),
    };
    if !conjuncts.iter().any(|e| as_exists(e).is_some())
        || b.rows.len() < 2
        || !local.correlation.is_empty()
        || local.substitute_exists_domains
        || local.substitute_nested_exists
        // One evaluation charges its rows at once, and stops at other limits
        // than an evaluation per solution would.
        || budget::working_set_limited()
        || budget::evaluation_capacity_active()
        || budget::canonical_answers()
        || !local.strings.can_copy(b.rows.len())
        || !all_expr(expr, &mut Repeatable)
    {
        return Ok(false);
    }
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return Ok(false);
    }
    #[cfg(test)]
    if DISABLED.get() {
        return Ok(false);
    }
    if !conjuncts
        .iter()
        .filter_map(|e| as_exists(e))
        .any(|(p, _)| {
            !correlated(b, p)
                || !context::needed(local, p)
                    && (Plan::new(b, p).is_some() || exists_group::applies(b, p))
        })
    {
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
                let mut found = found.into_iter();
                b.retain_rows(|_| found.next() == Some(wanted));
                continue;
            }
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
struct Plan<'a> {
    core: GraphPattern,
    conditions: Vec<&'a Expression>,
}

impl<'a> Plan<'a> {
    fn new(outer: &Bindings, pattern: &'a GraphPattern) -> Option<Self> {
        let mut core = pattern;
        let mut conditions = Vec::new();
        let mut local = Vec::new();
        while let GraphPattern::Filter { expr, inner } = core {
            let certain = certain(inner);
            for e in split_and(expr) {
                if !can_skip_expression(e) {
                    return None;
                }
                if reads_outer(outer, &certain, e) {
                    conditions.push(e);
                } else {
                    local.push(e);
                }
            }
            core = inner;
        }
        if !independent(outer, core) {
            return None;
        }
        // Rebuild from the inside, preserving the original evaluation order.
        let mut core = core.clone();
        for e in local.into_iter().rev() {
            core = GraphPattern::Filter { expr: e.clone(), inner: Box::new(core) };
        }
        Some(Self { core, conditions })
    }
}

fn certain(p: &GraphPattern) -> FxHashSet<Variable> {
    let mut vars = FxHashSet::default();
    certain_vars(p, &mut vars);
    vars
}

/// Would substitution change the value of `e`? A variable that is bound in
/// every inner solution equals the outer one in every compatible pair.
fn reads_outer(outer: &Bindings, certain: &FxHashSet<Variable>, e: &Expression) -> bool {
    outer
        .vars
        .iter()
        .any(|v| !certain.contains(v) && expr_has_var(e, v))
}

/// Can the pattern be evaluated once, with compatibility checked afterwards?
/// Projection and OPTIONAL follow the substitution rule, and MINUS compares
/// domains, so they stay on the general path.
fn independent(outer: &Bindings, p: &GraphPattern) -> bool {
    use GraphPattern as G;
    match p {
        G::Bgp { .. } | G::Path { .. } | G::Values { .. } => true,
        G::Join { left, right } | G::Union { left, right } => {
            independent(outer, left) && independent(outer, right)
        }
        G::Graph { inner, .. } => independent(outer, inner),
        G::Filter { expr, inner } => {
            can_skip_expression(expr)
                && !reads_outer(outer, &certain(inner), expr)
                && independent(outer, inner)
        }
        _ => false,
    }
}

fn correlated(outer: &Bindings, pattern: &GraphPattern) -> bool {
    outer.vars.iter().any(|v| pattern_has_var(pattern, v))
}

/// One verdict per outer solution, or `None` to test them one at a time.
fn matches(
    graph: &Graph,
    local: &LocalVocab,
    outer: &Bindings,
    pattern: &GraphPattern,
) -> Result<Option<Vec<bool>>, String> {
    if !correlated(outer, pattern) {
        // Nothing to substitute: every solution has the same verdict.
        if !context::needed(local, pattern) {
            let found = eval_exists(graph, local, outer, &outer.rows[0], pattern)?;
            return Ok(Some(vec![found; outer.rows.len()]));
        }
        // Here MINUS also asks whether the solution has any variable at all.
        let mut verdicts = [None; 2];
        let verdict = |row: &Row| {
            let known = &mut verdicts[usize::from(row.iter().any(|&id| id != NO_ID))];
            if known.is_none() {
                *known = Some(eval_exists(graph, local, outer, row, pattern)?);
            }
            Ok(known.unwrap_or_default())
        };
        return outer.rows.iter().map(verdict).collect::<Result<_, String>>().map(Some);
    }
    // Both plans follow the older rule.
    if context::needed(local, pattern) {
        return Ok(None);
    }
    let Some(Plan { core, conditions }) = Plan::new(outer, pattern) else {
        return exists_group::matches(graph, local, outer, pattern);
    };
    if compares_literals_only(graph, local, outer, correlated(outer, &core), &conditions) {
        return Ok(None);
    }
    single_pass(graph, local, outer, &core, &conditions)
}

/// Evaluate a pattern that binds every outer variable it mentions once, and
/// look for a solution that is compatible with each outer one and passes the
/// conditions.
pub(super) fn single_pass(
    graph: &Graph,
    local: &LocalVocab,
    outer: &Bindings,
    core: &GraphPattern,
    conditions: &[&Expression],
) -> Result<Option<Vec<bool>>, String> {
    #[cfg(test)]
    BATCHED.set(BATCHED.get() + 1);
    if conditions.is_empty() {
        if let GraphPattern::Bgp { patterns } = core {
            if let [tp] = patterns.as_slice() {
                if let Some(found) = probe(graph, local, outer, tp)? {
                    return Ok(Some(found));
                }
            }
        }
    }

    // Only the shared columns and those read by a condition matter.
    let mut needed: Vec<Variable> = Vec::new();
    core.on_in_scope_variable(|v| {
        if !needed.contains(v)
            && (outer.col(v).is_some() || conditions.iter().any(|e| expr_has_var(e, v)))
        {
            needed.push(v.clone());
        }
    });
    let mut inner_local = local.nested();
    let inner = restrict::eval_restricted(
        graph,
        &mut inner_local,
        core,
        outer,
        (!needed.is_empty()).then_some(&needed),
    )?;
    budget::check(inner.rows.len())?;
    if inner.rows.is_empty() {
        return Ok(Some(vec![false; outer.rows.len()]));
    }
    pair(graph, local, outer, &inner, conditions, false)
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

/// Is an equality with a literal the only link to the outer solutions? Then
/// [`pair`] would decline, so do not evaluate the inner pattern for it.
pub(super) fn compares_literals_only(
    graph: &Graph,
    local: &LocalVocab,
    outer: &Bindings,
    correlated: bool,
    conditions: &[&Expression],
) -> bool {
    if correlated {
        return false;
    }
    let mut found = false;
    for condition in conditions {
        match condition {
            Expression::SameTerm(..) => return false,
            Expression::Equal(a, b) => {
                let (Expression::Variable(a), Expression::Variable(b)) = (a.as_ref(), b.as_ref()) else {
                    continue;
                };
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
    conditions: &[&Expression],
    same_vocabulary: bool,
) -> Result<Option<Vec<bool>>, String> {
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
            Err(()) => by_value = true,
        }
    }
    // Substitution turns an equality into a constant of the inner pattern,
    // which is faster than testing every pair.
    if by_value && outer_cols.is_empty() {
        return Ok(None);
    }
    // An unbound inner cell is compatible with every key.
    if any_unbound(&inner.rows, &inner_cols) {
        return Ok(None);
    }
    let layout = Bindings::unsorted(vars, Vec::new());
    let cost = budget::rows_for_expressions(conditions.iter().copied());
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

    // The cause goes back to the thread that owns the limits.
    type Stop = (Option<crate::BudgetExceeded>, String);
    const PAIRS_PER_CHECK: usize = 1024;
    let limits = budget::snapshot();
    let test = |rows: &[Row]| -> Result<Vec<bool>, Stop> {
        // The first pair looks at the limits.
        let pairs = std::cell::Cell::new(PAIRS_PER_CHECK);
        let poll = || -> Result<(), Stop> {
            #[cfg(test)]
            {
                POLLED.set(POLLED.get() + 1);
                CANCEL_AT.with_borrow(|cancel| {
                    if let Some((at, flag)) = cancel {
                        flag.fetch_or(*at == POLLED.get(), std::sync::atomic::Ordering::Relaxed);
                    }
                });
            }
            if pairs.get() < PAIRS_PER_CHECK {
                pairs.set(pairs.get() + cost);
                return Ok(());
            }
            pairs.set(cost);
            match limits.why(0) {
                Some(why) => Err((Some(why), format!("query budget exceeded ({why})"))),
                None => Ok(()),
            }
        };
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
                    return Err((Some(why), format!("query budget exceeded ({why})")));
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
                    for &i in groups.get(&key).into_iter().flatten() {
                        if passes(row, &inner.rows[i as usize])? {
                            hit = true;
                            break;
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
