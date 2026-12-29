//! Join variable-disjoint components on mandatory FILTER equalities. Only
//! top-level conjuncts may supply keys. Component-local filters run with their
//! component and all cross-component filters run on the joined rows.
//!
//! Equal operands must meet in a bucket even when their RDF terms differ.
//! Numeric keys include promotion to float when required. Temporal keys retain
//! the family, timezone presence and exact instant. The residual FILTER
//! rechecks every candidate, including hash collisions. Unkeyed operands fall
//! back to pairwise evaluation. Neither path changes the projected terms.
//!
//! Each component and join step is budgeted at its own width. A join charges
//! candidate pairs cumulatively across filter batches, including rejected pairs
//! and fallback comparisons. This can be stricter than the capped product,
//! which checks each seed block separately, so a query that exceeds a cap here
//! starts over with the product plan (`budget::keep_ordinary_plan`).
//!
//! For ASK or LIMIT a trial join can read just the leading blocks. If too few
//! rows survive, discard that result and join the full inputs from the start.
//! Literal seeding is separate. It restores each stored id before filtering.

use super::*;
use rustc_hash::FxBuildHasher;
use std::cell::Cell;
use std::hash::BuildHasher;
use std::rc::Rc;

thread_local! {
    /// Test-only kill switch: `true` forces both optimizations to decline, so
    /// a differential test can evaluate the SAME query through the verbatim path on
    /// the same build.
    static DISABLED: Cell<bool> = const { Cell::new(false) };
    /// Count of times the pass FIRED (committed to the value-join plan) on this
    /// thread — the anti-vacuity witness for tests: eligible shapes must increment
    /// it, decline shapes must not.
    static FIRED: Cell<u64> = const { Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    static SCANS: std::cell::RefCell<Option<Vec<IdPattern>>> = const { std::cell::RefCell::new(None) };
    #[cfg(feature = "id-filter-fastpath")]
    pub(super) static CLASSIFICATIONS: Cell<usize> = const { Cell::new(0) };
    static ASK_WITNESS: Cell<bool> = const { Cell::new(false) };
    static PROBE_BATCHES: Cell<usize> = const { Cell::new(0) };
    static PROBE_EDGES: Cell<usize> = const { Cell::new(0) };
    static PEAK_ROWS: Cell<usize> = const { Cell::new(0) };
    static PUSHED: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(super) fn observe_scan(pattern: IdPattern) {
    SCANS.with_borrow_mut(|scans| {
        if let Some(scans) = scans {
            scans.push(pattern);
        }
    });
}

#[cfg(test)]
pub(super) fn observe_intermediate(rows: usize) {
    PEAK_ROWS.set(PEAK_ROWS.get().max(rows));
}

#[cfg(test)]
fn set_disabled(v: bool) {
    DISABLED.with(|d| d.set(v));
}

pub(super) fn record_probe() {
    FIRED.with(|f| f.set(f.get() + 1));
}

#[cfg(test)]
fn fired() -> u64 {
    FIRED.with(|f| f.get())
}

/// All plans can change the row stream seen by a filter, budget or proof trace.
/// Each caller asks for the working-set policy once it has a plan.
pub(super) fn eligible(patterns: &[TriplePattern], filters: &[Expression]) -> bool {
    !DISABLED.with(Cell::get)
        && filter_reordering_allowed()
        && !patterns.iter().any(has_quoted_triple_term)
        && filters.iter().all(expr_total)
}

#[derive(Default)]
pub(crate) struct Component {
    pub(crate) patterns: Vec<TriplePattern>,
    pub(crate) filters: Vec<Expression>,
}

pub(crate) struct ComponentJoin {
    pub(crate) components: Vec<Component>,
    pub(crate) residual: Vec<Expression>,
    var_comp: FxHashMap<Variable, usize>,
    edges: Vec<(Variable, Variable)>,
}

/// Partition before looking for literal seeds. An equality inside a filter
/// spanning components stays residual, even if one conjunct is local.
pub(crate) fn component_join_plan(
    patterns: &[TriplePattern],
    filters: &[Expression],
) -> Option<ComponentJoin> {
    if patterns.len() < 2 || filters.is_empty() || !eligible(patterns, filters) {
        return None;
    }

    // Connected components of the pattern set (patterns sharing a variable join
    // anyway; only DISCONNECTED components cross-product today).
    let (comp_of_pattern, n_comps) = pattern_components(patterns, |_| false);
    if n_comps < 2 {
        return None;
    }
    let mut comp_vars: Vec<FxHashSet<Variable>> = vec![FxHashSet::default(); n_comps];
    let mut var_comp: FxHashMap<Variable, usize> = FxHashMap::default();
    for (i, tp) in patterns.iter().enumerate() {
        for v in collect_vars(std::slice::from_ref(tp)) {
            var_comp.insert(v.clone(), comp_of_pattern[i]);
            comp_vars[comp_of_pattern[i]].insert(v);
        }
    }

    // Join edges: top-level `?a = ?b` conjuncts whose variables are pattern
    // variables of two different components.
    let mut edges: Vec<(Variable, Variable)> = Vec::new();
    for f in filters {
        for c in top_conjuncts(f) {
            if let Some((a, b)) = as_var_eq(c) {
                match (var_comp.get(a), var_comp.get(b)) {
                    (Some(ca), Some(cb)) if ca != cb => edges.push((a.clone(), b.clone())),
                    _ => {}
                }
            }
        }
    }
    if edges.is_empty() || budget::keep_ordinary_plan() {
        return None;
    }

    // Split the filters: a filter whose variables all live in one component is
    // evaluated WITH that component (sargable pushdown included); everything else —
    // the join equalities, cross-component filters, variable-free filters and
    // filters over variables bound nowhere — stays residual. Totality (checked
    // above) makes this split order-invariant.
    let mut components: Vec<_> = (0..n_comps).map(|_| Component::default()).collect();
    for (tp, ci) in patterns.iter().zip(comp_of_pattern) {
        components[ci].patterns.push(tp.clone());
    }
    let mut residual: Vec<Expression> = Vec::new();
    for f in filters {
        let mut vs = FxHashSet::default();
        expr_vars(f, &mut vs);
        match (0..n_comps).find(|&i| !vs.is_empty() && vs.is_subset(&comp_vars[i])) {
            Some(ci) => components[ci].filters.push(f.clone()),
            None => residual.push(f.clone()),
        }
    }

    Some(ComponentJoin {
        components,
        residual,
        var_comp,
        edges,
    })
}

// A miss still pays for the ordinary join. Keep speculative index seeks
// to a small fraction of even the shortest range they might save.
pub(super) const ASK_PROBE_LIMIT: usize = 128;
pub(super) const MIN_PROBE_RANGE: usize = 64 * ASK_PROBE_LIMIT;

/// Follow a short chain of fixed predicates from a known term. Each step
/// binds the previous term as subject (0) or object (2). Charge every
/// visited edge, including dead ends, against one shared allowance. The
/// caller supplies a verified linear shape and rechecks its FILTER.
/// A miss is inconclusive and must resume ordinary evaluation.
pub(super) fn probe_chain(
    graph: &Graph,
    steps: &[(IdPattern, usize)],
    path: &mut Row,
    remaining: &mut usize,
    accept: &impl Fn(&Row) -> bool,
) -> bool {
    let Some((&(mut pattern, input), rest)) = steps.split_first() else {
        return accept(path);
    };
    if *remaining == 0 {
        return false;
    }
    pattern[input] = path.last().copied();
    let mut hit = false;
    let _ = graph.store().scan_batches(&pattern, None, |scan| {
        #[cfg(test)]
        PROBE_BATCHES.set(PROBE_BATCHES.get() + 1);
        for row in scan.rows.iter() {
            *remaining -= 1;
            #[cfg(test)]
            PROBE_EDGES.set(PROBE_EDGES.get() + 1);
            path.push(scan.to_spo(row)[2 - input]);
            if probe_chain(graph, rest, path, remaining, accept) {
                hit = true;
                return ControlFlow::Break(());
            }
            path.pop();
            if *remaining == 0 {
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    });
    hit
}

// Recheck candidates from both index probes and materialised endpoints.
// Equal IDs need not compare equal (NaN), and a miss cannot rule out
// distinct IDs with the same value.
fn checked_endpoint(
    graph: &Graph,
    local: &LocalVocab,
    a: &Variable,
    b: &Variable,
    id: Id,
    expr: &Expression,
) -> Result<Option<Bindings>, String> {
    let mut witness = Bindings::unsorted(
        vec![a.clone(), b.clone()],
        vec![smallvec::smallvec![id, id]],
    );
    apply_filter(graph, local, &mut witness, expr)?;
    Ok((!witness.rows.is_empty()).then_some(witness))
}

/// ASK over two anchored paths joined by one value equality.
pub(super) fn try_ask(
    graph: &Graph,
    local: &mut LocalVocab,
    root: &GraphPattern,
) -> Result<Option<bool>, String> {
    let GraphPattern::Project { inner, .. } = root else {
        return Ok(None);
    };
    let GraphPattern::Filter { expr, inner } = inner.as_ref() else {
        return Ok(None);
    };
    let GraphPattern::Bgp { patterns } = inner.as_ref() else {
        return Ok(None);
    };
    if patterns.len() != 6
        || trace::enabled()
        || view::default_is_empty()
        || !ordered_reads_allowed(graph)
        || patterns.iter().any(has_intra_triple_repeated_var)
    {
        return Ok(None);
    }
    let Some((a, b)) = as_var_eq(expr) else {
        return Ok(None);
    };
    let Some(plan) = component_join_plan(patterns, std::slice::from_ref(expr)) else {
        return Ok(None);
    };
    let anchored = |component: &Component| {
        let [anchor, link, end] = component.patterns.as_slice() else {
            return false;
        };
        let TermPattern::Variable(v) = &end.object else {
            return false;
        };
        (v == a || v == b)
            && matches!(
                anchor.object,
                TermPattern::NamedNode(_) | TermPattern::Literal(_)
            )
            && anchor.subject == link.subject
            && link.object == end.subject
            && component.patterns.iter().all(|p| {
                matches!(p.subject, TermPattern::Variable(_))
                    && matches!(p.predicate, NamedNodePattern::NamedNode(_))
            })
            && collect_vars(&component.patterns).len() == 3
    };
    if plan.components.len() != 2 || !plan.components.iter().all(anchored) {
        return Ok(None);
    }
    budget::check(0)?;
    // Look for a shared endpoint by walking the second path backwards.
    // Only speculate on raw indexes when all scans are large.
    if !graph.store().is_compressed() {
        let left = prepare_bgp(graph, &plan.components[0].patterns)?;
        let right = prepare_bgp(graph, &plan.components[1].patterns)?;
        if left.iter().chain(&right).all(|p| p.est >= MIN_PROBE_RANGE) {
            let steps = [
                (left[0].id_pat, 2),
                (left[1].id_pat, 0),
                (left[2].id_pat, 0),
                (right[2].id_pat, 2),
                (right[1].id_pat, 2),
                (right[0].id_pat, 0),
            ];
            let mut path = smallvec::smallvec![left[0].id_pat[2].unwrap()];
            let mut remaining = ASK_PROBE_LIMIT;
            if probe_chain(graph, &steps, &mut path, &mut remaining, &|_| true)
                && checked_endpoint(graph, local, a, b, path[3], expr)?.is_some()
            {
                record_probe();
                return Ok(Some(true));
            }
            budget::check(0)?;
        }
    }
    let bindings = execute_component_join(graph, local, plan, 1, true)?;
    Ok(Some(!bindings.rows.is_empty()))
}

/// Evaluate a complete group, including its residual filters, or decline.
pub(super) fn try_eq_component_join(
    graph: &Graph,
    local: &mut LocalVocab,
    patterns: &[TriplePattern],
    filters: &[Expression],
) -> Result<Option<Bindings>, String> {
    let Some(plan) = component_join_plan(patterns, filters) else {
        return Ok(None);
    };
    execute_component_join(graph, local, plan, usize::MAX, false).map(Some)
}

#[derive(Clone, Copy, Default)]
pub(crate) struct JoinTrace {
    pub(crate) leading: bool,
    pub(crate) stopped: bool,
}

// Keep the cap flags aligned with trace nodes, including after a failed query.
thread_local! {
    static JOIN_TRACE: std::cell::RefCell<Vec<JoinTrace>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn trace_enter(idx: usize) {
    JOIN_TRACE.with_borrow_mut(|joins| {
        joins.truncate(idx);
        joins.push(JoinTrace::default());
    });
}

pub(crate) fn join_trace(idx: usize) -> JoinTrace {
    JOIN_TRACE.with_borrow(|joins| joins[idx])
}

/// The same join under the contract of `try_capped`: the rows are a sub-multiset
/// of the full result, and fewer than `cap` of them are the complete result.
pub(super) fn try_capped_component_join(
    graph: &Graph,
    local: &mut LocalVocab,
    group: &GraphPattern,
    patterns: &[TriplePattern],
    filters: &[Expression],
    cap: usize,
) -> Result<Option<Bindings>, String> {
    let Some(plan) = component_join_plan(patterns, filters) else {
        return Ok(None);
    };
    eval_operator(graph, group, &[], || {
        let rows = if cap == 0 {
            Bindings::unsorted(collect_vars(patterns), vec![])
        } else {
            execute_component_join(graph, local, plan, cap, false)?
        };
        if trace::enabled() && rows.rows.len() >= cap {
            JOIN_TRACE.with_borrow_mut(|joins| joins.last_mut().unwrap().stopped = true);
        }
        Ok(rows)
    })
    .map(Some)
}

impl ComponentJoin {
    fn prepare(&self, graph: &Graph) -> Result<Vec<Vec<Prepared>>, String> {
        self.components
            .iter()
            .map(|c| prepare_bgp(graph, &c.patterns))
            .collect()
    }

    pub(crate) fn describe_cap(
        &self,
        graph: &Graph,
        cap: Option<usize>,
        label: &mut String,
    ) -> Result<(), String> {
        use std::fmt::Write;
        if let Some(cap) = cap {
            let prepared = self.prepare(graph)?;
            let unit = if cap == 1 { "row" } else { "rows" };
            let _ = write!(label, " (stops at {cap} {unit})");
            if !prepared.iter().flatten().any(|p| p.unsatisfiable)
                && self
                    .components
                    .iter()
                    .zip(&prepared)
                    .any(|(c, p)| uses_leading_block(c, p, cap))
            {
                label.push_str(" (joins leading blocks first)");
            }
        }
        Ok(())
    }
}

fn uses_leading_block(component: &Component, prepared: &[Prepared], cap: usize) -> bool {
    (1..=CAPPED_SEED_BLOCK).contains(&cap)
        && prepared[goo_seed(prepared)].est > CAPPED_SEED_BLOCK
        && bgp_uses_binary(&component.patterns)
}

/// Only the final join can stop at the cap. ASK can also use one checked pair of ids.
fn execute_component_join(
    graph: &Graph,
    local: &mut LocalVocab,
    plan: ComponentJoin,
    cap: usize,
    ask: bool,
) -> Result<Bindings, String> {
    record_probe();
    let components = &plan.components;
    let empty = || {
        let vars = components
            .iter()
            .flat_map(|c| collect_vars(&c.patterns))
            .collect();
        Ok(Bindings::unsorted(vars, vec![]))
    };
    let prepared = plan.prepare(graph)?;
    if prepared.iter().flatten().any(|p| p.unsatisfiable) {
        return empty();
    }

    // Smallest first, like the greedy plan, so an empty component spares the rest.
    let est = |i: usize| prepared[i][goo_seed(&prepared[i])].est;
    let mut order: Vec<usize> = (0..components.len()).collect();
    order.sort_by_key(|&i| est(i));
    let mut parts: Vec<Option<Rc<Bindings>>> = vec![None; components.len()];
    for sampling in [true, false] {
        for &i in &order {
            if parts[i].is_some()
                || (sampling && uses_leading_block(&components[i], &prepared[i], cap))
            {
                continue;
            }
            let Component { patterns, filters } = &components[i];
            let rows = eval_flat_conjunctive(graph, local, patterns, filters.clone(), None)?;
            budget::check_with_width(rows.rows.len(), rows.vars.len())?;
            if rows.rows.is_empty() {
                return empty();
            }
            parts[i] = Some(Rc::new(rows));
        }
        if parts.iter().all(Option::is_some) {
            break;
        }
        let mut blocks = Vec::with_capacity(parts.len());
        for (i, part) in parts.iter().enumerate() {
            blocks.push(match part {
                Some(rows) => rows.clone(),
                None => Rc::new(leading_block(graph, local, &components[i], &prepared[i])?),
            });
        }
        if blocks.iter().all(|b| !b.rows.is_empty()) {
            if trace::enabled() {
                JOIN_TRACE.with_borrow_mut(|joins| joins.last_mut().unwrap().leading = true);
            }
            let found = join_components(graph, local, &plan, blocks, cap, ask, true)?;
            if found.rows.len() >= cap {
                return Ok(found);
            }
        }
    }
    join_components(
        graph,
        local,
        &plan,
        parts.into_iter().flatten().collect(),
        cap,
        ask,
        false,
    )
}

/// The solutions of one component from the first block of its seed scan.
fn leading_block(
    graph: &Graph,
    local: &LocalVocab,
    component: &Component,
    prepared: &[Prepared],
) -> Result<Bindings, String> {
    let (mut scans, residual) = split_sargable(graph, &component.patterns, &component.filters);
    let mut patterns = component.patterns.clone();
    let i = goo_seed(prepared);
    let filter = scans[i];
    // Joined blocks can issue index probes for every seed row.
    let block = if patterns.len() == 1 {
        CAPPED_SEED_BLOCK
    } else {
        ASK_PROBE_LIMIT
    };
    let mut rows = scan_to_bindings(
        graph,
        &prepared[i].id_pat,
        &prepared[i].pos_vars,
        goo_seed_sort(prepared, i, filter.map(|(c, _)| c)),
        filter,
        Some(block),
        #[cfg(feature = "semijoin-bitmap")]
        None,
    );
    patterns.remove(i);
    scans.remove(i);
    if !patterns.is_empty() {
        rows = eval_flat_binary::<true>(graph, &patterns, &scans, &[], None, Some(rows))?
            .unwrap_or_else(|| Bindings::unsorted(collect_vars(&component.patterns), vec![]));
    }
    for f in &residual {
        apply_filter(graph, local, &mut rows, f)?;
    }
    budget::check_with_width(rows.rows.len(), rows.vars.len())?;
    Ok(rows)
}

/// Merges the relations along the equality edges, then multiplies any left over.
/// An edge inside one merged relation is only rechecked by the residual filters,
/// which run on the output of the last step. `cap` also applies to that step.
/// A `trial` that reaches a row or byte limit returns the rows found so far.
fn join_components(
    graph: &Graph,
    local: &LocalVocab,
    plan: &ComponentJoin,
    parts: Vec<Rc<Bindings>>,
    cap: usize,
    ask: bool,
    trial: bool,
) -> Result<Bindings, String> {
    let ComponentJoin {
        residual,
        var_comp,
        edges,
        ..
    } = plan;
    let mut relation_of: Vec<usize> = (0..parts.len()).collect();
    let mut relations: Vec<_> = parts.into_iter().map(Some).collect();
    let mut steps = relations.len() - 1;
    loop {
        // Smallest inputs first, so the order of the filters cannot decide
        // whether an intermediate result fits the budget.
        let size = |v| relations[relation_of[var_comp[v]]].as_ref().map_or(0, |r| r.rows.len());
        let edge = edges
            .iter()
            .filter(|(a, b)| relation_of[var_comp[a]] != relation_of[var_comp[b]])
            .min_by_key(|(a, b)| size(a).saturating_mul(size(b)));
        let (l, r) = match edge {
            Some((a, b)) => (relation_of[var_comp[a]], relation_of[var_comp[b]]),
            None => {
                let l = relation_of[0];
                (
                    l,
                    *relation_of
                        .iter()
                        .find(|&&r| r != l)
                        .expect("two relations"),
                )
            }
        };
        let mut left = relations[l].take().expect("live relation");
        let mut right = relations[r].take().expect("live relation");
        let mut on = edge.and_then(|(a, b)| Some((left.col(a)?, right.col(b)?)));
        if let (true, Some((a, b)), Some((lc, rc))) = (ask, edge, on) {
            // A matching ID is only a candidate (e.g. NaN). On a
            // miss reuse both relations in the ordinary value join.
            let sample: FxHashSet<_> = left
                .rows
                .iter()
                .take(ASK_PROBE_LIMIT)
                .map(|row| row[lc])
                .collect();
            budget::check(0)?;
            for row in right.rows.iter().take(ASK_PROBE_LIMIT) {
                let id = row[rc];
                if sample.contains(&id) {
                    if let Some(witness) = checked_endpoint(graph, local, a, b, id, &residual[0])? {
                        #[cfg(test)]
                        ASK_WITNESS.set(true);
                        return Ok(witness);
                    }
                    break;
                }
            }
        }
        // Index the smaller side. A capped join can then stop partway through the other.
        if left.rows.len() < right.rows.len() {
            std::mem::swap(&mut left, &mut right);
            on = on.map(|(lc, rc)| (rc, lc));
        }
        steps -= 1;
        let vars = left.vars.iter().chain(&right.vars).cloned().collect();
        let (filters, cap) = if steps == 0 {
            (&residual[..], cap)
        } else {
            (&[][..], usize::MAX)
        };
        let mut out = JoinOutput::new(graph, local, vars, filters, cap);
        out.trial = trial;
        match on {
            Some(on) => value_join(&left, &right, on, &mut out)?,
            None => product(&left, &right, &mut out)?,
        }
        let joined = out.finish()?;
        if steps == 0 {
            return Ok(joined);
        }
        relations[l] = Some(Rc::new(joined));
        for c in relation_of.iter_mut().filter(|c| **c == r) {
            *c = l;
        }
    }
}

/// TOTAL filter expressions: evaluation can neither return a hard `Err` nor observe
/// per-row evaluation order/count. Structurally: variables, constants, the logical /
/// comparison / equality / arithmetic operators, `IN`, `IF`, `COALESCE`, `BOUND` and
/// `sameTerm` — whose `eval_expr` arms only propagate errors from sub-expressions
/// (leaves never fail). `FunctionCall` is excluded wholesale (`RAND`/`UUID`/
/// `STRUUID`/`BNODE` are row-nondeterministic, custom functions may error), as is
/// `EXISTS` (re-enters pattern evaluation; also never reaches here — `is_conjunctive`
/// already rejects it).
fn expr_total(e: &Expression) -> bool {
    use Expression::*;
    match e {
        NamedNode(_) | Literal(_) | Variable(_) | Bound(_) => true,
        And(a, b) | Or(a, b) | Equal(a, b) | SameTerm(a, b) | Greater(a, b)
        | GreaterOrEqual(a, b) | Less(a, b) | LessOrEqual(a, b) | Add(a, b)
        | Subtract(a, b) | Multiply(a, b) | Divide(a, b) => expr_total(a) && expr_total(b),
        UnaryPlus(a) | UnaryMinus(a) | Not(a) => expr_total(a),
        In(a, list) => expr_total(a) && list.iter().all(expr_total),
        If(c, t, f) => expr_total(c) && expr_total(t) && expr_total(f),
        Coalesce(list) => list.iter().all(expr_total),
        FunctionCall(..) | Exists(_) => false,
    }
}

/// Flattens a top-level `&&` tree into its conjuncts (left-to-right); a non-`And`
/// expression is a single conjunct. A surviving FILTER row needs EVERY conjunct
/// TRUE (false and type-error both eliminate), which is what licenses treating one
/// equality conjunct as a join key.
fn top_conjuncts(e: &Expression) -> Vec<&Expression> {
    match e {
        Expression::And(a, b) => {
            let mut v = top_conjuncts(a);
            v.extend(top_conjuncts(b));
            v
        }
        other => vec![other],
    }
}

/// `Some((a, b))` iff `e` is exactly `?a = ?b` for two distinct variables.
pub(super) fn as_var_eq(e: &Expression) -> Option<(&Variable, &Variable)> {
    if let Expression::Equal(x, y) = e {
        if let (Expression::Variable(a), Expression::Variable(b)) = (x.as_ref(), y.as_ref()) {
            if a != b {
                return Some((a, b));
            }
        }
    }
    None
}

/// Collects every variable an expression reads (including `BOUND`). Only called on
/// [`expr_total`] shapes, so `EXISTS` / `FunctionCall` are unreachable — handled
/// conservatively anyway (their variables are collected, keeping the ⊆-component
/// check safe if the whitelist ever widens).
fn expr_vars(e: &Expression, out: &mut FxHashSet<Variable>) {
    use Expression::*;
    match e {
        Variable(v) | Bound(v) => {
            out.insert(v.clone());
        }
        NamedNode(_) | Literal(_) => {}
        And(a, b) | Or(a, b) | Equal(a, b) | SameTerm(a, b) | Greater(a, b)
        | GreaterOrEqual(a, b) | Less(a, b) | LessOrEqual(a, b) | Add(a, b)
        | Subtract(a, b) | Multiply(a, b) | Divide(a, b) => {
            expr_vars(a, out);
            expr_vars(b, out);
        }
        UnaryPlus(a) | UnaryMinus(a) | Not(a) => expr_vars(a, out),
        In(a, list) => {
            expr_vars(a, out);
            for x in list {
                expr_vars(x, out);
            }
        }
        If(c, t, f) => {
            expr_vars(c, out);
            expr_vars(t, out);
            expr_vars(f, out);
        }
        Coalesce(list) | FunctionCall(_, list) => {
            for x in list {
                expr_vars(x, out);
            }
        }
        Exists(p) => {
            let mut vs = FxHashSet::default();
            collect_pattern_vars(p, &mut vs);
            out.extend(vs);
        }
    }
}

/// Hash hits are candidates. The residual filters always decide equality.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum JKey {
    Hard,
    NaN,
    Term(Id),
    Num(u64),
    Float(u32),
    Temporal(u64),
    LangLit(u64),
    Triple(Id, Id),
    Bool(bool),
}

fn key_of(graph: &Graph, id: Id) -> JKey {
    if id == NO_ID || is_local(id) {
        return JKey::Hard;
    }
    if let Some(v) = graph.numeric_value(id) {
        if !dict::is_inline(id)
            && matches!(graph.dict().term_parts(id), dict::TermParts::Lit { datatype, .. } if datatype == xsd::FLOAT.as_str())
        {
            return float_key(v as f32);
        }
        return numeric_key(v);
    }
    match graph.dict().term_parts(id) {
        dict::TermParts::Iri { .. } | dict::TermParts::Blank(_) => JKey::Term(id),
        // Triple objects compare by value, subjects and predicates by identity.
        dict::TermParts::Triple([s, p, _]) => JKey::Triple(s, p),
        dict::TermParts::Lit {
            value,
            datatype,
            lang,
        } => {
            if lang.is_none() && is_nan_lexical(value, datatype) {
                return JKey::NaN;
            }
            if datatype == xsd::DATE.as_str()
                || datatype == xsd::DATE_TIME.as_str()
                || datatype == xsd::DATE_TIME_STAMP.as_str()
            {
                return graph.exact_temporal_value(id).map_or(JKey::Hard, |t| {
                    JKey::Temporal(
                        FxBuildHasher.hash_one((t.kind as u8, t.timeline.equality_key())),
                    )
                });
            }
            literal_key(
                id,
                value,
                datatype,
                lang.map(|tag| dict::split_lang_dir(tag).0),
            )
        }
    }
}

fn numeric_key(value: f64) -> JKey {
    JKey::Num(if value == 0.0 { 0 } else { value.to_bits() })
}

fn float_key(value: f32) -> JKey {
    JKey::Float(if value == 0.0 { 0 } else { value.to_bits() })
}

/// Only needed when the other operand is an xs:float. Promote exact values
/// directly from the lexical to avoid rounding twice at an f32 midpoint.
fn promoted_key(graph: &Graph, id: Id, bits: u64) -> Option<JKey> {
    let v = f64::from_bits(bits);
    let narrow = v as f32;
    if dict::is_inline(id) || f64::from(narrow) == v {
        return Some(float_key(narrow));
    }
    let dict::TermParts::Lit {
        value, datatype, ..
    } = graph.dict().term_parts(id)
    else {
        return None;
    };
    // A double compares with the widened float. No float widens to this value.
    if datatype == xsd::DOUBLE.as_str() {
        return None;
    }
    value.parse().ok().map(float_key)
}

fn literal_key(id: Id, value: &str, datatype: &str, lang: Option<&str>) -> JKey {
    if let Some(tag) = lang {
        return JKey::LangLit(FxBuildHasher.hash_one((tag.to_ascii_lowercase(), value)));
    }
    if datatype == xsd::BOOLEAN.as_str() {
        return match value {
            "true" | "1" => JKey::Bool(true),
            "false" | "0" => JKey::Bool(false),
            _ => JKey::Term(id),
        };
    }
    if datatype == xsd::STRING.as_str() {
        return JKey::Term(id);
    }
    if datatype == xsd::DECIMAL.as_str() {
        return sparq_core::numeric_literal_f64(value, datatype).map_or(JKey::Hard, numeric_key);
    }
    if datatype == xsd::FLOAT.as_str()
        || datatype == xsd::DOUBLE.as_str()
        || sparq_core::is_integer_datatype(datatype)
    {
        return JKey::Hard;
    }
    JKey::Term(id)
}

/// A literal can have a value key even if its own spelling is absent from the
/// graph. In particular, an absent decimal can match an inline integer.
fn constant_key(id: Id, lit: &Literal) -> JKey {
    let dt = lit.datatype();
    if dt == xsd::FLOAT || dt == xsd::DATE || dt == xsd::DATE_TIME || dt == xsd::DATE_TIME_STAMP {
        return JKey::Hard;
    }
    if let Some(v) = sparq_core::numeric_cache_value(lit.value(), dt.as_str()) {
        return numeric_key(v);
    }
    literal_key(id, lit.value(), dt.as_str(), lit.language())
}

fn as_literal_eq(expr: &Expression) -> Option<(&Variable, &Literal)> {
    use Expression::*;
    let Equal(a, b) = expr else { return None };
    match (a.as_ref(), b.as_ref()) {
        (Variable(v), Literal(l)) | (Literal(l), Variable(v)) => Some((v, l)),
        _ => None,
    }
}

/// A direct lookup is cheap enough to replay in EXPLAIN. Enumerating distinct
/// objects is execution work, so defer it until the group actually runs.
pub(crate) struct LiteralSeed<'a> {
    pub(crate) var: &'a Variable,
    ids: SmallVec<[Id; 8]>,
    runs: Option<(IdPattern, JKey)>,
}

impl LiteralSeed<'_> {
    pub(crate) fn direct_ids(&self) -> Option<&[Id]> {
        self.runs.is_none().then_some(&self.ids)
    }

    pub(crate) fn describe(&self, graph: &Graph, label: &mut String) {
        use std::fmt::Write;
        let var = self.var;
        if self.runs.is_some() {
            let _ = write!(
                label,
                " [fallback plan (literal seed {var} requires runtime enumeration)]"
            );
        } else {
            self.describe_probes(graph, label);
        }
    }

    pub(super) fn describe_probes(&self, graph: &Graph, label: &mut String) {
        use std::fmt::Write;
        let var = self.var;
        if self.ids.is_empty() && self.runs.is_some() {
            let _ = write!(
                label,
                " [literal seed {var} enumerated objects (no candidate probes)]"
            );
        } else if self.ids.is_empty() {
            let _ = write!(
                label,
                " [literal seed {var} has no candidates (no scans run)]"
            );
        } else {
            for &id in &self.ids {
                let term = graph.dict().term(id);
                let _ = write!(label, " [literal seed {var} = {term} (ID {id})]");
            }
        }
    }
}

pub(crate) fn literal_seed_plan<'a>(
    graph: &Graph,
    patterns: &[TriplePattern],
    pat_filters: &[Option<(usize, ScanCmp)>],
    residual: &'a [Expression],
) -> Result<Option<LiteralSeed<'a>>, String> {
    // With multiple joins, changing their order can introduce a many-to-many
    // intermediate even for one matching ID.
    if patterns.len() > 2 || residual.is_empty() || view::default_is_empty() {
        return Ok(None);
    }
    // Estimates precede range pruning. Even a direct lookup can displace
    // a much smaller filtered scan on the other side of a join.
    if pat_filters.iter().any(Option::is_some) {
        return Ok(None);
    }
    let Some((var, lit)) = residual
        .iter()
        .flat_map(top_conjuncts)
        .find_map(as_literal_eq)
    else {
        return Ok(None);
    };
    if !eligible(patterns, residual)
        || !patterns
            .iter()
            .any(|tp| matches!(&tp.object, TermPattern::Variable(v) if v == var))
    {
        return Ok(None);
    }
    let mut plan = LiteralSeed {
        var,
        ids: SmallVec::new(),
        runs: None,
    };
    let dt = lit.datatype();
    let id = graph
        .dict()
        .lookup_lit(lit.value(), dt.as_str(), lit.language());
    match constant_key(id, lit) {
        JKey::Hard | JKey::NaN | JKey::Temporal(_) | JKey::Float(_) | JKey::Triple(..) => {
            return Ok(None);
        }
        // Plain and explicit xsd:string share a dictionary representation.
        JKey::Term(_) => plan.ids.push(id),
        JKey::Bool(b) => {
            for value in if b { ["true", "1"] } else { ["false", "0"] } {
                plan.ids
                    .push(graph.dict().lookup_lit(value, dt.as_str(), None));
            }
        }
        key @ (JKey::Num(_) | JKey::LangLit(..)) => {
            // Never walk all object runs ahead of a range-pruned scan, or
            // enumerate a wide relation that could be reached via a bind join.
            let prepared = prepare_bgp(graph, patterns)?;
            let i = goo_seed(&prepared);
            let anchor = &prepared[i];
            if anchor.unsatisfiable || anchor.pos_vars[2].as_ref() != Some(var) {
                return Ok(None);
            }
            plan.runs = Some((anchor.id_pat, key));
        }
    }
    plan.ids.retain(|id| *id != NO_ID);
    if budget::ordinary_plan_required() {
        return Ok(None);
    }
    Ok(Some(plan))
}

/// Seed one mandatory equality in the binary plan. All residual filters,
/// including the equality itself, still run in `eval_flat_conjunctive`.
pub(super) fn try_literal_seed(
    graph: &Graph,
    local: &LocalVocab,
    patterns: &[TriplePattern],
    pat_filters: &[Option<(usize, ScanCmp)>],
    residual: &[Expression],
) -> Result<Option<Bindings>, String> {
    if !local.correlation.is_empty() {
        return Ok(None);
    }
    let Some(mut plan) = literal_seed_plan(graph, patterns, pat_filters, residual)? else {
        return Ok(None);
    };
    if let Some((anchor, key)) = &plan.runs {
        let mut groups = GroupStream::new(graph, anchor, 2);
        while let Some((id, _)) = groups.next() {
            let candidate = key_of(graph, id);
            if candidate == *key || matches!(candidate, JKey::Hard | JKey::Float(_)) {
                // Bound repeated probes without truncating a value bucket.
                if plan.ids.len() == plan.ids.inline_size() {
                    return Ok(None);
                }
                plan.ids.push(id);
            }
        }
    }

    if budget::keep_ordinary_plan() {
        return Ok(None);
    }
    record_probe();
    let var = plan.var;
    let empty = || Bindings::unsorted(collect_vars(patterns), vec![]);
    let mut result: Option<Bindings> = None;
    for &id in &plan.ids {
        // Every candidate is a resolved ID. An absent pattern constant rules
        // out the whole group before any probe, including the other aliases.
        let Some(mut part) =
            eval_flat_binary::<false>(graph, patterns, pat_filters, &[(var, id)], None, None)?
        else {
            return Ok(Some(empty()));
        };
        if part.rows.is_empty() {
            continue;
        }
        // A seed removes the column from every scan. Restore the stored id,
        // preserving its lexical form and datatype for projection and recheck.
        part.vars.push(var.clone());
        for row in &mut part.rows {
            row.push(id);
        }
        result = Some(match result {
            None => part,
            Some(mut prev) if prev.vars == part.vars => {
                prev.sorted_by = None;
                prev.rows.append(&mut part.rows);
                prev
            }
            // Cardinality estimates can choose different layouts for each id.
            Some(prev) => union_bindings(prev, part),
        });
        if let Some(b) = &result {
            budget::check_with_width(b.rows.len(), b.vars.len())?;
        }
    }
    if trace::enabled() {
        trace::literal_seed(graph, &plan);
    }
    Ok(Some(result.unwrap_or_else(empty)))
}

/// Output of one join. Charges every candidate row to the budget at the width of
/// the output, before the filters can discard it.
struct JoinOutput<'a> {
    graph: &'a Graph,
    local: &'a LocalVocab<'a>,
    filters: &'a [Expression],
    cap: usize,
    /// Filter this many candidates at once. Only a capped join filters before the end.
    batch: usize,
    pending: Bindings,
    kept: Vec<Row>,
    /// Pairs taken from the table or the product, or compared by the evaluator.
    /// Each stands for a row of the product, and every output row is one of them,
    /// so charging them all bounds the work as well as the output.
    pairs: usize,
    limited: bool,
    /// Stop at a row or byte limit instead of failing.
    trial: bool,
    polls: usize,
}

impl<'a> JoinOutput<'a> {
    fn new(
        graph: &'a Graph,
        local: &'a LocalVocab<'a>,
        vars: Vec<Variable>,
        filters: &'a [Expression],
        cap: usize,
    ) -> Self {
        Self {
            graph,
            local,
            filters,
            cap,
            batch: if cap == usize::MAX {
                cap
            } else {
                cap.min(CAPPED_SEED_BLOCK)
            },
            pending: Bindings::unsorted(vars, vec![]),
            kept: vec![],
            pairs: 0,
            limited: budget::working_set_limited(),
            trial: false,
            polls: 0,
        }
    }

    fn charge(&self) -> Result<(), String> {
        budget::check_with_width(self.pairs, self.pending.vars.len())
    }

    #[inline]
    fn poll(&mut self) -> Result<(), String> {
        self.polls += 1;
        if self.polls.is_multiple_of(4096) {
            self.charge()?;
        }
        Ok(())
    }

    /// Finish a short batch before a further pair would exceed either limit.
    #[inline]
    fn next_pair(&mut self) -> Result<bool, String> {
        let next = self.pairs.saturating_add(1);
        if self.limited && !budget::fits(next, self.pending.vars.len()) {
            if self.trial
                || (self.cap != usize::MAX && !self.pending.rows.is_empty() && self.flush()?)
            {
                return Ok(false);
            }
            budget::check_with_width(next, self.pending.vars.len())?;
        }
        self.pairs = next;
        self.poll()?;
        Ok(true)
    }

    /// Adds a pair that is already counted. `true` once the cap is reached.
    #[inline]
    fn push(&mut self, left: &Row, right: &Row) -> Result<bool, String> {
        #[cfg(test)]
        PUSHED.set(PUSHED.get() + 1);
        let mut row = left.clone();
        row.extend_from_slice(right);
        self.pending.rows.push(row);
        if self.pending.rows.len() < self.batch {
            return Ok(false);
        }
        self.flush()
    }

    fn flush(&mut self) -> Result<bool, String> {
        self.charge()?;
        for f in self.filters {
            if self.pending.rows.is_empty() {
                break;
            }
            apply_filter(self.graph, self.local, &mut self.pending, f)?;
        }
        if self.kept.is_empty() {
            std::mem::swap(&mut self.kept, &mut self.pending.rows);
        } else {
            self.kept.append(&mut self.pending.rows);
        }
        self.batch = self.batch.saturating_mul(2).min(CAPPED_SEED_BLOCK_2);
        Ok(self.kept.len() >= self.cap)
    }

    fn finish(mut self) -> Result<Bindings, String> {
        self.flush()?;
        self.kept.truncate(self.cap);
        self.pending.rows = self.kept;
        Ok(self.pending)
    }
}

/// Build in reverse so each chain visits duplicates in input order.
struct JoinIndex {
    buckets: FxHashMap<JKey, (usize, usize)>,
    next: Vec<usize>,
}

impl JoinIndex {
    /// Memory per row. The product plan has no index, so this counts towards the byte cap.
    const ROW_BYTES: usize = size_of::<(JKey, (usize, usize))>() + size_of::<usize>();

    /// `held` counts the indexes alive with this one. A trial fails here as well,
    /// because the full join indexes at least as many rows.
    fn new(len: usize, held: usize) -> Result<Self, String> {
        budget::charge_scratch(len.saturating_mul(held * Self::ROW_BYTES));
        budget::check(0)?;
        Ok(Self {
            buckets: FxHashMap::with_capacity_and_hasher(len, FxBuildHasher),
            next: vec![usize::MAX; len],
        })
    }

    fn promoted(right: &Bindings, rc: usize, out: &mut JoinOutput) -> Result<Self, String> {
        let mut index = Self::new(right.rows.len(), 2)?;
        for (ri, row) in right.rows.iter().enumerate().rev() {
            out.poll()?;
            let JKey::Num(bits) = key_of(out.graph, row[rc]) else {
                continue;
            };
            if let Some(k) = promoted_key(out.graph, row[rc], bits) {
                index.insert(k, ri);
            }
        }
        Ok(index)
    }

    fn insert(&mut self, key: JKey, row: usize) {
        let (first, len) = self.buckets.entry(key).or_insert((usize::MAX, 0));
        self.next[row] = *first;
        *first = row;
        *len += 1;
    }

    fn get(&self, key: JKey) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.buckets.get(&key).map(|&(i, _)| i), |&i| {
            (self.next[i] != usize::MAX).then_some(self.next[i])
        })
    }

    /// When average bucket size suggests a full join may not fit, check
    /// actual bucket hits before allocating rows. Only counted pairs can fail.
    fn check_fanout(&self, left: &Bindings, lc: usize, out: &mut JoinOutput) -> Result<(), String> {
        let width = out.pending.vars.len();
        let product = left.rows.len().saturating_mul(self.next.len());
        if self.buckets.is_empty() || budget::fits(product / self.buckets.len(), width) {
            return Ok(());
        }
        let mut pairs = 0usize;
        for row in &left.rows {
            out.poll()?;
            if let Some(&(_, n)) = self.buckets.get(&key_of(out.graph, row[lc])) {
                pairs = pairs.saturating_add(n);
                if !budget::fits(pairs, width) {
                    return budget::check_with_width(pairs, width);
                }
            }
        }
        Ok(())
    }
}

/// Join variable-disjoint relations on `left[lc] = right[rc]`.
/// The residual FILTER rechecks every emitted pair.
fn value_join(
    left: &Bindings,
    right: &Bindings,
    (lc, rc): (usize, usize),
    out: &mut JoinOutput,
) -> Result<(), String> {
    if left.rows.is_empty() || right.rows.is_empty() {
        return Ok(());
    }
    let (graph, local) = (out.graph, out.local);
    let mut table = JoinIndex::new(right.rows.len(), 1)?;
    let mut hard = Vec::new();
    let mut has_floats = false;
    let mut has_numbers = false;
    for (ri, row) in right.rows.iter().enumerate().rev() {
        out.poll()?;
        match key_of(graph, row[rc]) {
            JKey::Hard => hard.push(ri),
            JKey::NaN => continue,
            key => {
                has_floats |= matches!(key, JKey::Float(_));
                has_numbers |= matches!(key, JKey::Num(_));
                table.insert(key, ri);
            }
        }
    }

    if out.limited && !out.trial && out.cap == usize::MAX {
        table.check_fanout(left, lc, out)?;
    }
    hard.reverse();
    let scratch = Bindings::unsorted(
        vec![left.vars[lc].clone(), right.vars[rc].clone()],
        Vec::new(),
    );
    let [ea, eb] = [0, 1].map(|i| Expression::Variable(scratch.vars[i].clone()));
    let pair_true = |ida: Id, idb: Id| -> Result<bool, String> {
        let value = equal_expr(graph, local, &scratch, &[ida, idb], &ea, &eb)?;
        Ok(effective_boolean(&value, local.ebv_semantics))
    };
    let mut promoted = None;
    for lrow in &left.rows {
        out.poll()?;
        let key = key_of(graph, lrow[lc]);
        if key == JKey::NaN {
            continue;
        }
        // Mixed float pairs use a separate lookup, disjoint from same-tier hits.
        let extra = match key {
            JKey::Num(bits) if has_floats => {
                promoted_key(graph, lrow[lc], bits).map(|k| table.get(k))
            }
            JKey::Float(_) if has_numbers => {
                if promoted.is_none() {
                    promoted = Some(JoinIndex::promoted(right, rc, out)?);
                }
                promoted.as_ref().map(|index| index.get(key))
            }
            _ => None,
        };
        for ri in table.get(key).chain(extra.into_iter().flatten()) {
            if !out.next_pair()? || out.push(lrow, &right.rows[ri])? {
                return Ok(());
            }
        }
        // A hard left row checks all right rows. Other rows check only hard ones.
        let all = key == JKey::Hard;
        let n = if all { right.rows.len() } else { hard.len() };
        for ri in (0..n).map(|i| if all { i } else { hard[i] }) {
            let rrow = &right.rows[ri];
            if !out.next_pair()? || (pair_true(lrow[lc], rrow[rc])? && out.push(lrow, rrow)?) {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// The cross product, as in `cross_product` but charged and capped.
fn product(left: &Bindings, right: &Bindings, out: &mut JoinOutput) -> Result<(), String> {
    if out.cap == usize::MAX {
        let rows = left.rows.len().saturating_mul(right.rows.len());
        out.pending.rows.reserve(budget::cap_alloc(rows));
    }
    for lrow in &left.rows {
        for rrow in &right.rows {
            if !out.next_pair()? || out.push(lrow, rrow)? {
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{query, query_with_budget, QueryBudget};

    const PFX: &str = concat!(
        "PREFIX ex: <http://ex/> ",
        "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ",
    );

    fn load(nt: &str) -> Graph {
        Graph::load_str(nt, "ntriples").unwrap()
    }

    /// Order-independent result bag: each row as sorted `var=term` cells, rows sorted.
    fn bag(g: &Graph, q: &str) -> Vec<Vec<String>> {
        result_bag(query(g, q).unwrap())
    }

    fn result_bag(r: crate::QueryResult) -> Vec<Vec<String>> {
        let mut bag: Vec<Vec<String>> = r
            .rows
            .iter()
            .map(|row| {
                let mut cells: Vec<String> = r
                    .vars
                    .iter()
                    .zip(row.iter())
                    .map(|(v, cell)| match cell {
                        Some(t) => format!("{}={}", v, t),
                        None => format!("{}=UNBOUND", v),
                    })
                    .collect();
                cells.sort();
                cells
            })
            .collect();
        bag.sort();
        bag
    }

    fn general_bag(g: &Graph, q: &str) -> Vec<Vec<String>> {
        let before = fired();
        set_disabled(true);
        let off = bag(g, q);
        set_disabled(false);
        assert_eq!(fired(), before, "disabled value-join ran: {q}");
        off
    }

    /// The load-bearing differential: the SAME query through the value-join path
    /// (asserting it actually FIRED) and through the verbatim path (kill switch),
    /// which must produce the SAME bag. Returns the bag.
    fn assert_on_off_equal(g: &Graph, q: &str) -> Vec<Vec<String>> {
        let before = fired();
        let on = bag(g, q);
        let after = fired();
        assert!(after > before, "value-join must fire for this shape: {}", q);
        let off = general_bag(g, q);
        assert_eq!(on, off, "value-join result differs from the verbatim path: {}", q);
        on
    }

    /// Asserts the pass does NOT fire (decline witness) and returns the bag.
    fn assert_declines(g: &Graph, q: &str) -> Vec<Vec<String>> {
        let before = fired();
        let out = bag(g, q);
        assert_eq!(fired(), before, "value-join must DECLINE for this shape: {}", q);
        out
    }

    fn iri_id(g: &Graph, iri: &str) -> Id {
        let node = oxrdf::NamedNode::new(iri).unwrap();
        g.id_of(&Term::NamedNode(node)).unwrap()
    }

    fn with_scans<T>(run: impl FnOnce() -> T) -> (T, Vec<IdPattern>) {
        SCANS.set(Some(Vec::new()));
        let result = run();
        (result, SCANS.take().unwrap())
    }

    #[test]
    fn literal_seed_restricts_the_physical_object_scan() {
        let g = Graph::load_str(
            &format!(r#"{PFX} ex:a ex:p "x", true . ex:b ex:p "y", "1"^^xsd:boolean, false ."#),
            "turtle",
        )
        .unwrap();
        let p = iri_id(&g, "http://ex/p");
        let id = |s, dt| {
            g.id_of(&Term::Literal(Literal::new_typed_literal(s, dt)))
                .unwrap()
        };
        for (constant, ids) in [
            (r#""x""#, vec![id("x", xsd::STRING)]),
            (
                "true",
                vec![id("true", xsd::BOOLEAN), id("1", xsd::BOOLEAN)],
            ),
        ] {
            let q = format!("{PFX} SELECT ?s ?v WHERE {{ ?s ex:p ?v FILTER(?v = {constant}) }}");
            let (rows, scans) = with_scans(|| assert_on_off_equal(&g, &q));
            assert_eq!(rows.len(), ids.len());
            let mut expected: Vec<_> = ids
                .into_iter()
                .map(|id| [None, Some(p), Some(id)])
                .collect();
            // The last scan is the disabled run of the same query.
            expected.push([None, Some(p), None]);
            assert_eq!(scans, expected, "{q}");
            let dry = crate::explain(&g, &q).unwrap();
            assert_eq!(dry.matches("1. scan").count(), rows.len(), "{dry}");
            #[cfg(feature = "explain-json")]
            {
                let plan = crate::explain_plan(&g, &q).unwrap();
                let bgp = &plan.children[0];
                assert_eq!(bgp.estimated, Some(rows.len() as f64));
                let actual = crate::explain_plan_analyze(&g, &q).unwrap();
                assert_eq!(actual.operator, bgp.operator);
                assert_eq!(actual.estimated, bgp.estimated);
                assert_eq!(actual.actual, Some(rows.len()));
            }
        }
    }

    #[test]
    fn literal_seed_keeps_the_selective_end_of_a_skewed_chain_first() {
        const N: usize = 64;
        let mut ttl = String::from(
            "PREFIX : <urn:> :extra1 :at :hub . :extra2 :at :hub . :d0 :good true .\n",
        );
        for i in 0..N {
            ttl.push_str(&format!(
                ":s{i} :flag \"x\" ; :at :hub . :u{i} :flag \"y\" ; :good true .\n"
            ));
        }
        for i in 0..2 * N {
            ttl.push_str(&format!(":hub :to :d{i} .\n"));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let q = r#"PREFIX : <urn:> SELECT ?s WHERE {
            ?s :flag ?v . ?s :at ?h . ?h :to ?y . ?y :good true . FILTER(?v = "x")
        }"#;
        let run = || {
            PEAK_ROWS.set(0);
            let rows = bag(&g, q);
            (rows, PEAK_ROWS.get())
        };
        // Exercise the greedy planner even in a build with DP enabled.
        #[cfg(feature = "dp-planner")]
        let run = || crate::without_dp_planner(run);
        let (rows, peak) = run();
        set_disabled(true);
        let (unseeded, baseline_peak) = run();
        set_disabled(false);
        let mut expected: Vec<_> = (0..N).map(|i| vec![format!("?s=<urn:s{i}>")]).collect();
        expected.sort();
        assert_eq!(rows, expected);
        assert_eq!(rows, unseeded);
        assert_eq!(baseline_peak, N + 2);
        assert_eq!(peak, baseline_peak);
    }

    #[test]
    fn literal_seed_declines_enumeration_over_a_pushed_range() {
        let ttl: String = (0..40)
            .map(|i| format!("<urn:s{i}> <urn:p> {i} ; <urn:q> true .\n"))
            .collect();
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let q = "SELECT ?s WHERE { { ?s <urn:p> ?v FILTER(?v >= 39) } FILTER(?v = 39) }";
        SCAN_COMPARISONS.set(0);
        assert_eq!(assert_declines(&g, q), vec![vec!["?s=<urn:s39>"]]);
        assert_eq!(SCAN_COMPARISONS.get(), 1);
        // Both comparisons after the pushed range must still eliminate rows.
        let tail = "SELECT ?s WHERE {
            { { ?s <urn:p> ?v FILTER(?v >= 35) } FILTER(?v = 39) } FILTER(?v < 39)
        }";
        assert!(assert_declines(&g, tail).is_empty());
        let plan = crate::explain(&g, q).unwrap();
        assert!(plan.contains("filter ?v >= 39 pushed into scan"), "{plan}");
        assert!(!plan.contains("literal seed"), "{plan}");
        // The same filtered anchor wins even with an unfiltered sibling.
        let joined = q.replace("} FILTER(?v =", "} ?s <urn:q> ?n . FILTER(?v =");
        assert_eq!(assert_declines(&g, &joined), vec![vec!["?s=<urn:s39>"]]);
    }

    #[test]
    fn literal_seed_keeps_a_pushed_range_on_the_other_pattern_first() {
        let mut ttl = String::from("PREFIX : <urn:>\n");
        for i in 0..1000 {
            let status = if i % 2 == 0 { "closed" } else { "active" };
            ttl.push_str(&format!(":s{i} :rank {i} ; :status \"{status}\" .\n"));
            if i % 2 == 1 {
                ttl.push_str(&format!(":extra{i} :status \"closed\" .\n"));
            }
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let q = r#"PREFIX : <urn:> SELECT ?s WHERE {
            { ?s :rank ?r FILTER(?r >= 999) }
            ?s :status ?v . FILTER(?v = "active")
        }"#;
        let run = || with_scans(|| bag(&g, q));
        #[cfg(feature = "dp-planner")]
        let run = || crate::without_dp_planner(run);
        PEAK_ROWS.set(0);
        let (rows, scans) = run();
        assert_eq!(rows, vec![vec!["?s=<urn:s999>"]]);
        assert_eq!(scans[0], [None, Some(iri_id(&g, "urn:rank")), None]);
        // With exactly one join, its input is the first scan's output.
        assert_eq!(PEAK_ROWS.get(), 1);
        let dry = crate::explain(&g, q).unwrap();
        assert!(dry.contains("1. scan ?s <urn:rank> ?r"), "{dry}");
        assert!(!dry.contains("literal seed"), "{dry}");
    }

    #[test]
    fn literal_seed_explain_uses_the_visible_named_graph() {
        let g = Graph::load_dataset(
            r#"PREFIX : <urn:> :default :status "closed" .
                :g { :a :status "active" . }
                :other { :b :status "closed" . }"#,
            "trig",
        )
        .unwrap();
        let name = Term::NamedNode(oxrdf::NamedNode::new("urn:g").unwrap());
        let q = r#"PREFIX : <urn:> SELECT ?s WHERE {
            GRAPH :g { ?s :status ?v FILTER(?v = "active") }
        }"#;
        let check = |query: &str| {
            let (dry, scans) = with_scans(|| crate::explain(&g, query).unwrap());
            assert!(scans.is_empty());
            let (analyzed, scans) = with_scans(|| crate::explain_analyze(&g, query).unwrap());
            // FROM NAMED rebuilds the dictionary. Compare the dry ID with the
            // probe in that active graph, even when it differs from the store.
            let [[None, Some(_), Some(active)]] = scans[..] else {
                panic!("expected one bound status probe, got {scans:?}");
            };
            let label = format!(r#"literal seed ?v = "active" (ID {active})"#);
            assert!(dry.contains(&label), "{dry}");
            assert!(dry.contains(r#"1. scan ?s <urn:status> "active""#), "{dry}");
            assert_eq!(analyzed.matches(&label).count(), 2, "{analyzed}");
            assert_eq!(bag(&g, query), vec![vec!["?s=<urn:a>"]]);
            #[cfg(feature = "explain-json")]
            {
                let dry = crate::explain_plan(&g, query).unwrap();
                let actual = crate::explain_plan_analyze(&g, query).unwrap();
                let bgp = |mut node: &crate::PlanNode| {
                    while !node.children.is_empty() {
                        node = &node.children[0];
                    }
                    assert!(node.operator.contains(&label), "{node:?}");
                    assert_eq!(node.estimated, Some(1.0));
                };
                bgp(&dry);
                bgp(&actual);
                assert_eq!(actual.actual, Some(1));
            }
        };
        check(q);
        check(&q.replace("WHERE", "FROM NAMED :g WHERE"));
        check(
            r#"PREFIX : <urn:> SELECT ?s WHERE {
            GRAPH :other { GRAPH :g { ?s :status ?v FILTER(?v = "active") } }
        }"#,
        );
        let view = crate::DatasetView {
            base: &g,
            named: [name].into_iter().collect::<FxHashSet<_>>().into(),
            default: crate::DefaultGraphMode::Empty,
        };
        crate::with_view(&view, || check(q));
        let hidden = q.replace("WHERE", "FROM NAMED :other WHERE");
        let check_absent = |query: &str| {
            let (text, scans) = with_scans(|| crate::explain_analyze(&g, query).unwrap());
            assert!(scans.is_empty());
            assert!(!text.contains(r#"literal seed ?v = "active""#), "{text}");
            assert!(text.contains("Total: 0 result"), "{text}");
            #[cfg(feature = "explain-json")]
            assert_eq!(
                crate::explain_plan(&g, query).unwrap().children[0].children[0].estimated,
                Some(0.0)
            );
        };
        check_absent(&hidden);
        let hidden_view = crate::DatasetView {
            named: Default::default(),
            ..view
        };
        crate::with_view(&hidden_view, || check_absent(q));
    }

    #[test]
    fn literal_seed_explain_defers_variable_graph_ids() {
        let g = Graph::load_dataset(
            r#"PREFIX : <urn:> :default :status "active" .
                :g { :a :status "active" . } :other { :b :status "closed" . }"#,
            "trig",
        )
        .unwrap();
        let q = r#"SELECT ?s WHERE { GRAPH ?g { ?s <urn:status> ?v FILTER(?v = "active") } }"#;
        let dry = crate::explain(&g, q).unwrap();
        assert!(!dry.contains("literal seed"), "{dry}");
        assert!(dry.contains("deferred"), "{dry}");
        let (analyzed, scans) = with_scans(|| crate::explain_analyze(&g, q).unwrap());
        assert_eq!(scans.len(), 1);
        assert!(scans[0][2].is_some());
        assert_eq!(analyzed.matches(r#"literal seed ?v = "active""#).count(), 1);
        assert_eq!(bag(&g, q), vec![vec!["?s=<urn:a>"]]);
        #[cfg(feature = "explain-json")]
        {
            let dry = crate::explain_plan(&g, q).unwrap();
            let bgp = &dry.children[0].children[0];
            assert_eq!(bgp.estimated, None);
            assert!(!bgp.operator.contains("literal seed"));
            let actual = crate::explain_plan_analyze(&g, q).unwrap();
            assert_eq!(actual.actual, Some(1));
            assert_eq!(actual.children.len(), 2);
        }
    }

    #[test]
    fn literal_seed_explain_respects_component_filter_scope() {
        let g = Graph::load_str(
            r#"PREFIX : <urn:> :a :status "active" ; :user "a" . :b :status "closed" ."#,
            "turtle",
        )
        .unwrap();
        let active = g
            .id_of(&Term::Literal(Literal::new_simple_literal("active")))
            .unwrap();
        for (body, object) in [
            (
                r#"?s :status ?v . ?k :user ?w FILTER(?v = ?w && ?v = "active")"#,
                None,
            ),
            (
                r#"{ ?s :status ?v FILTER(?v = "active") } ?k :user ?w FILTER(?v = ?w)"#,
                Some(active),
            ),
        ] {
            let q = format!("PREFIX : <urn:> SELECT ?s WHERE {{ {body} }}");
            let dry = crate::explain(&g, &q).unwrap();
            let (analyzed, scans) = with_scans(|| crate::explain_analyze(&g, &q).unwrap());
            assert_eq!(
                scans,
                [
                    [None, Some(iri_id(&g, "urn:user")), None],
                    [None, Some(iri_id(&g, "urn:status")), object],
                ]
            );
            assert!(assert_on_off_equal(&g, &q).is_empty());
            let label = r#"literal seed ?v = "active""#;
            assert!(dry.contains("component value join"), "{dry}");
            assert_eq!(dry.contains(label), object.is_some(), "{dry}");
            assert_eq!(
                analyzed.matches(label).count(),
                2 * usize::from(object.is_some()),
                "{analyzed}"
            );
            #[cfg(feature = "explain-json")]
            {
                let dry = crate::explain_plan(&g, &q).unwrap();
                let actual = crate::explain_plan_analyze(&g, &q).unwrap();
                for node in [&dry.children[0], &actual] {
                    assert!(node.operator.contains("component value join"), "{node:?}");
                    assert_eq!(node.operator.contains(label), object.is_some(), "{node:?}");
                    assert_eq!(
                        node.estimated,
                        Some(if object.is_some() { 1.0 } else { 2.0 })
                    );
                }
                assert_eq!(actual.actual, Some(0));
            }
        }
    }

    #[test]
    fn literal_seed_analyze_omits_probes_skipped_during_preparation() {
        let g = Graph::load_str(r#"<urn:s> <urn:p> "a" ."#, "turtle").unwrap();
        let a = g
            .id_of(&Term::Literal(Literal::new_simple_literal("a")))
            .unwrap();
        let label = format!(r#"literal seed ?v = "a" (ID {a})"#);
        // Both return zero rows. The absent predicate stops preparation, while
        // urn:s resolves in the dictionary but has no triples as a predicate.
        for (body, expected) in [
            ("?s <urn:p> ?v . ?s <urn:missing> ?o", vec![]),
            (
                "?s <urn:s> ?v",
                vec![[None, Some(iri_id(&g, "urn:s")), Some(a)]],
            ),
        ] {
            let q = format!(r#"SELECT ?s WHERE {{ {body} . FILTER(?v = "a") }}"#);
            assert!(assert_on_off_equal(&g, &q).is_empty());
            let check = |trace: &str, scans: Vec<IdPattern>| {
                assert_eq!(scans, expected, "{q}");
                if expected.is_empty() {
                    assert!(!trace.contains("literal seed"), "{trace}");
                } else {
                    assert!(trace.contains(&label), "{trace}");
                }
            };
            let (text, scans) = with_scans(|| crate::explain_analyze(&g, &q).unwrap());
            let (_, trace) = text.split_once("Execution trace").unwrap();
            assert!(trace.contains("Total: 0 result"), "{trace}");
            check(trace, scans);
            #[cfg(feature = "explain-json")]
            {
                let (plan, scans) = with_scans(|| crate::explain_plan_analyze(&g, &q).unwrap());
                assert_eq!(plan.actual, Some(0));
                check(&plan.operator, scans);
            }
        }
    }

    #[test]
    fn literal_seed_explain_distinguishes_enumeration_from_a_dictionary_miss() {
        let g = Graph::load_str(r#"<urn:s> <urn:label> "x"@en, "y"@en ."#, "turtle").unwrap();
        for (tag, enumerated) in [("@en", true), ("", false)] {
            let q =
                format!(r#"SELECT ?s WHERE {{ ?s <urn:label> ?v FILTER(?v = "missing"{tag}) }}"#);
            let text = crate::explain_analyze(&g, &q).unwrap();
            let (_, trace) = text.split_once("Execution trace").unwrap();
            let check = |s: &str| {
                assert_eq!(s.contains("no scans run"), !enumerated, "{s}");
                assert_eq!(s.contains("no candidate probes"), enumerated, "{s}");
            };
            check(trace);
            #[cfg(feature = "explain-json")]
            {
                let actual = crate::explain_plan_analyze(&g, &q).unwrap();
                check(&actual.operator);
                assert_eq!(actual.actual, Some(0));
            }
        }
    }

    #[test]
    fn literal_seed_explain_replays_the_bound_scan_and_respects_budgets() {
        let g = Graph::load_str(
            r#"PREFIX : <urn:> :a :p "x" ; :q 1 . :b :p "y" ; :q 2 . :c :p "z" ."#,
            "turtle",
        )
        .unwrap();
        let q = r#"PREFIX : <urn:> SELECT ?s WHERE { ?s :p ?v . ?s :q ?n FILTER(?v = "x") }"#;
        let p = iri_id(&g, "urn:p");
        let x = g
            .id_of(&Term::Literal(Literal::new_simple_literal("x")))
            .unwrap();
        let (dry, scans) = with_scans(|| crate::explain(&g, q).unwrap());
        assert!(scans.is_empty());
        let (analyze, scans) = with_scans(|| crate::explain_analyze(&g, q).unwrap());
        assert_eq!(scans[0], [None, Some(p), Some(x)]);
        for plan in [&dry, &analyze] {
            assert!(
                plan.contains(r#"1. scan ?s <urn:p> "x" (est 1 rows"#),
                "{plan}"
            );
            assert!(!plan.contains("1. scan ?s <urn:q>"), "{plan}");
        }
        // ASK and LIMIT use the capped join chain, which keeps the original scan.
        let ask = q.replace("SELECT ?s", "ASK");
        for capped in [format!("{q} LIMIT 1"), format!("{ask} ORDER BY ?s"), ask] {
            let (plan, scans) = with_scans(|| crate::explain_analyze(&g, &capped).unwrap());
            assert_eq!(scans[0], [None, Some(iri_id(&g, "urn:q")), None]);
            assert!(plan.contains("1. scan ?s <urn:q> ?n"), "{plan}");
            assert!(!plan.contains("literal seed"), "{plan}");
            assert!(!crate::explain(&g, &capped)
                .unwrap()
                .contains("literal seed"));
            #[cfg(feature = "explain-json")]
            assert!(!crate::explain_plan(&g, &capped)
                .unwrap()
                .to_json()
                .contains("literal seed"));
        }
        let missing = q.replace(r#""x""#, r#""absent""#);
        let (empty, scans) = with_scans(|| crate::explain_analyze(&g, &missing).unwrap());
        assert!(empty.contains("no candidates (no scans run)"), "{empty}");
        assert!(!empty.contains("1. scan"), "{empty}");
        assert!(scans.is_empty());
        let budget = QueryBudget {
            max_rows: Some(10),
            ..Default::default()
        };
        let run = || crate::explain_analyze_with_budget(&g, q, &budget).unwrap();
        let limited = crate::with_ordinary_plans(run);
        assert!(limited.contains("1. scan ?s <urn:q> ?n"), "{limited}");
        assert!(!limited.contains("literal seed"), "{limited}");
        let limited = run();
        assert!(!limited.contains("1. scan ?s <urn:q>"), "{limited}");
        assert!(limited.contains("literal seed"), "{limited}");
    }

    #[test]
    fn literal_seed_explain_defers_enumeration_and_traces_actual_ids() {
        let g = Graph::load_str(r#"<urn:s> <urn:p> "x"@en, "y"@fr ."#, "turtle").unwrap();
        let q = r#"SELECT ?s WHERE { ?s <urn:p> ?v FILTER(?v = "x"@EN) }"#;
        let dry = crate::explain(&g, q).unwrap();
        assert!(dry.contains("fallback plan"), "{dry}");
        #[cfg(feature = "explain-json")]
        {
            let plan = crate::explain_plan(&g, q).unwrap();
            assert!(plan.children[0].operator.contains("fallback plan"));
        }
        assert!(dry.contains("1. scan ?s <urn:p> ?v (est 2 rows"), "{dry}");
        let (analyze, scans) = with_scans(|| crate::explain_analyze(&g, q).unwrap());
        let lit = Literal::new_language_tagged_literal("x", "en").unwrap();
        let id = g.id_of(&Term::Literal(lit)).unwrap();
        assert_eq!(scans.len(), 1);
        assert_eq!(scans[0][2], Some(id));
        let (_, trace) = analyze.split_once("Execution trace").unwrap();
        assert!(
            trace.contains(&format!("literal seed ?v = \"x\"@en (ID {id})")),
            "{trace}"
        );
    }

    #[test]
    fn literal_seed_preserves_aliases_and_rechecks_collisions() {
        let g = Graph::load_str(
            r#"@prefix ex: <http://ex/> .
               @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
               ex:s ex:p "01"^^xsd:integer, 1.0, 1.00000000000000001,
                           "0.1"^^xsd:float, "1"^^xsd:boolean, "x"@en, "x" .
               ex:s ex:q "01"^^xsd:integer, 1.0, 1.00000000000000001,
                           "0.1"^^xsd:float, "1"^^xsd:boolean, "x"@en, "x" ."#,
            "turtle",
        )
        .unwrap();
        // None of the first four constants occurs verbatim. A shared variable
        // joins by term identity even when several ids pass the value filter.
        for (constant, expected) in [
            ("1.00", 2),
            ("1.000000000000000010", 1),
            ("0.1", 1),
            ("true", 1),
            (r#""x"@EN"#, 1),
            (r#""x"^^xsd:string"#, 1),
            (r#""missing""#, 0),
        ] {
            let q = format!(
                "{PFX} SELECT ?v WHERE {{ ?s ex:p ?v . ?s ex:q ?v . FILTER(BOUND(?s) && {constant} = ?v) }}"
            );
            let rows = assert_on_off_equal(&g, &q);
            assert_eq!(rows.len(), expected, "{q}: {rows:?}");
        }
    }

    #[test]
    fn literal_seed_merges_different_join_orders_by_variable() {
        // The smaller side flips between the two ids. Seeding ?v splits
        // the patterns, so each product can have a different column order.
        let g = Graph::load_str(
            &format!(
                r#"{PFX}
                   ex:a ex:p true .
                   ex:b ex:p "1"^^xsd:boolean .
                   ex:c ex:p "1"^^xsd:boolean .
                   ex:d ex:q true .
                   ex:e ex:q true .
                   ex:f ex:q "1"^^xsd:boolean ."#
            ),
            "turtle",
        )
        .unwrap();
        let q =
            format!("{PFX} SELECT ?s ?t ?v WHERE {{ ?s ex:p ?v . ?t ex:q ?v FILTER(true = ?v) }}");
        assert_eq!(assert_on_off_equal(&g, &q).len(), 4);
    }

    #[test]
    fn literal_seed_randomized_bags() {
        let terms = [
            r#""a""#,
            r#""b""#,
            r#""a"@en"#,
            r#""a"@fr"#,
            r#""a"^^ex:dt"#,
            "true",
            r#""1"^^xsd:boolean"#,
            "false",
            "0",
            r#""-0"^^xsd:double"#,
            "1",
            "1.0",
            "1.00000000000000001",
            r#"" 1"^^xsd:integer"#,
            r#""NaN"^^xsd:double"#,
            "ex:a",
        ];
        let mut state = 2796_u64;
        let mut draw = |n| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 32) as usize % n
        };
        for trial in 0..20 {
            let mut ttl = format!("{PFX}\n");
            for i in 0..48 {
                let term = terms[draw(terms.len())];
                let subject = draw(12);
                ttl.push_str(&format!("ex:s{subject} ex:p {term} ; ex:q ex:o{i} .\n"));
            }
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            let g = if trial % 2 == 0 {
                g.into_compressed()
            } else {
                g
            };
            for constant in [
                r#""a""#,
                r#""a"@EN"#,
                r#""a"^^ex:dt"#,
                "true",
                "0.0",
                "1.00",
            ] {
                let eq = if draw(2) == 0 {
                    format!("?v = {constant}")
                } else {
                    format!("{constant} = ?v")
                };
                // Projecting out ?o leaves duplicate solutions in the joined case.
                let join = if draw(2) == 0 { "" } else { "?s ex:q ?o ." };
                let q = format!(
                    "{PFX} SELECT ?s ?v WHERE {{ ?s ex:p ?v . {join} FILTER({eq} && ?s != ex:s3) }}"
                );
                assert_on_off_equal(&g, &q);
            }
        }
    }

    #[test]
    fn literal_seed_requires_a_mandatory_safe_equality() {
        let g = load("<http://ex/s> <http://ex/p> \"x\" .\n<http://ex/t> <http://ex/p> \"y\" .\n");
        let select = |e: &str| format!("{PFX} SELECT ?v WHERE {{ ?s ex:p ?v . FILTER({e}) }}");
        let q = select(r#"?v = "x""#);
        assert_eq!(assert_on_off_equal(&g, &q).len(), 1);
        for (expr, n) in [
            (r#"?v = "x" || ?v = "y""#, 2),
            (r#"! (?v = "x")"#, 1),
            (r#"?v = "x" && STRLEN(?v) > 0"#, 1),
            (r#"?v = "1.0"^^xsd:float"#, 0),
            (r#"?v = "NaN"^^xsd:double"#, 0),
            (r#"sameTerm(?v, "x")"#, 1),
        ] {
            assert_eq!(assert_declines(&g, &select(expr)).len(), n, "{expr}");
        }
        let before = fired();
        let budget = QueryBudget {
            max_rows: Some(10),
            ..Default::default()
        };
        let run = || query_with_budget(&g, &q, &budget).unwrap().rows.len();
        assert_eq!(crate::with_ordinary_plans(run), 1);
        assert_eq!(fired(), before);
        assert_eq!(run(), 1);
        assert_eq!(fired(), before + 1);
    }

    #[test]
    fn literal_seed_checks_the_full_bucket_or_declines() {
        // Distinct lexical forms of one value. Truncating a large bucket
        // would silently drop valid bindings.
        let mut ttl = format!("{PFX}\n");
        for places in 1..=9 {
            ttl.push_str(&format!("ex:s ex:p 1.{} .\n", "0".repeat(places)));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let q = format!("{PFX} SELECT ?v WHERE {{ ex:s ex:p ?v FILTER(?v = 1 && BOUND(?v)) }}");
        assert_eq!(assert_declines(&g, &q).len(), 9);
        let restricted = q.replace("ex:s ex:p ?v", "ex:s ex:p ?v . ex:s ex:q ?v");
        ttl.push_str("ex:s ex:q 1.000 .\n");
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        assert_eq!(assert_on_off_equal(&g, &restricted).len(), 1);
    }

    #[test]
    fn literal_seed_matches_language_equality_on_updated_graphs() {
        let mut g = load("<http://ex/s> <http://ex/p> \"hi\"@en .\n");
        let q = format!(r#"{PFX} SELECT ?v WHERE {{ ?s ex:p ?v FILTER(?v = "hi"@EN) }}"#);
        assert_eq!(assert_on_off_equal(&g, &q).len(), 1);
        crate::update_in_place(
            &mut g,
            &format!(r#"{PFX} INSERT DATA {{ ex:s ex:p "hi"@en--ltr, "hi"@en--rtl, "hi"@fr }}"#),
        )
        .unwrap();
        let rows = assert_on_off_equal(&g, &q);
        assert_eq!(rows.len(), 3);
        let oracle = q.replace(r#"?v = "hi"@EN"#, r#"!(?v != "hi"@EN)"#);
        assert_eq!(rows, assert_declines(&g, &oracle));
        // Variable joins share the same language key.
        let join =
            format!("{PFX} SELECT ?v ?w WHERE {{ ?s ex:p ?v . ?t ex:p ?w FILTER(?v = ?w) }}");
        assert_eq!(assert_on_off_equal(&g, &join).len(), 10);
    }

    // ---- q05a-shaped acceptance: two stars glued only by FILTER(?n1 = ?n2) ----
    #[test]
    fn q05a_shape_matches_verbatim_and_independent_oracle() {
        let g = load(concat!(
            "<http://ex/art1> <http://ex/type> <http://ex/Article> .\n",
            "<http://ex/art1> <http://ex/creator> <http://ex/p1> .\n",
            "<http://ex/art2> <http://ex/type> <http://ex/Article> .\n",
            "<http://ex/art2> <http://ex/creator> <http://ex/p2> .\n",
            "<http://ex/p1> <http://ex/name> \"alice\" .\n",
            "<http://ex/p2> <http://ex/name> \"bob\" .\n",
            "<http://ex/inp1> <http://ex/itype> <http://ex/Inproc> .\n",
            "<http://ex/inp1> <http://ex/icreator> <http://ex/q1> .\n",
            "<http://ex/inp2> <http://ex/itype> <http://ex/Inproc> .\n",
            "<http://ex/inp2> <http://ex/icreator> <http://ex/q2> .\n",
            "<http://ex/q1> <http://ex/name> \"alice\" .\n",
            "<http://ex/q2> <http://ex/name> \"carol\" .\n",
        ));
        let q = format!(
            "{PFX} SELECT DISTINCT ?person ?name WHERE {{ \
               ?article ex:type ex:Article . ?article ex:creator ?person . \
               ?person ex:name ?name . \
               ?inproc ex:itype ex:Inproc . ?inproc ex:icreator ?person2 . \
               ?person2 ex:name ?name2 . \
               FILTER(?name = ?name2) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // Independent oracle: `!(?a != ?b)` has the same three-valued keep-set as
        // `?a = ?b` (error stays error, both eliminate) but is NOT a top-level
        // equality conjunct, so it takes the verbatim path.
        let oracle = assert_declines(&g, &q.replace("FILTER(?name = ?name2)", "FILTER(!(?name != ?name2))"));
        assert_eq!(on, oracle);
        // Exactly one intersecting author.
        assert_eq!(on.len(), 1);
        assert!(on[0].iter().any(|c| c.contains("alice")), "row: {:?}", on[0]);
    }

    // ---- SPARQL `=` is value equality with promotion: "01"^^integer = "1.0"^^decimal ----
    #[test]
    fn numeric_promotion_across_datatypes() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"01\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/a> <http://ex/p> \"7\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b> <http://ex/q> \"1.0\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n",
            "<http://ex/b> <http://ex/q> \"1.0E0\"^^<http://www.w3.org/2001/XMLSchema#double> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // "01" pairs with BOTH "1.0"^^decimal and "1.0E0"^^double; "7" with neither.
        assert_eq!(on.len(), 2, "bag: {:?}", on);
        assert!(on.iter().all(|row| row.iter().any(|c| c.contains("01"))), "bag: {:?}", on);
    }

    // ---- incompatible types are a TYPE ERROR (row eliminated), IRI vs literal is false ----
    #[test]
    fn type_error_and_cross_kind_pairs_eliminated() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/a> <http://ex/p> \"x\"^^<http://ex/dtA> .\n",
            "<http://ex/a> <http://ex/p> <http://ex/iri1> .\n",
            "<http://ex/b> <http://ex/q> \"a\" .\n",
            "<http://ex/b> <http://ex/q> \"y\"^^<http://ex/dtB> .\n",
            "<http://ex/b> <http://ex/q> \"x\"^^<http://ex/dtA> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // Only the identical unknown-datatype term pairs (term identity decides);
        // integer-vs-string and dtA-vs-dtB are type errors, IRI-vs-literal is false.
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().all(|c| c.contains("\"x\"") || c.starts_with("?x=") || c.starts_with("?y=")), "bag: {:?}", on);
    }

    // ---- the sq-lr2ii class: high-precision decimals sharing an f64 stay UNEQUAL ----
    #[test]
    fn high_precision_decimal_not_collapsed_through_f64() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"1.00000000000000001\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n",
            "<http://ex/a> <http://ex/p> \"9007199254740993\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b> <http://ex/q> \"1.00000000000000002\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n",
            "<http://ex/b> <http://ex/q> \"9007199254740992\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b> <http://ex/q> \"1.000000000000000010\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // The hash key collapses all three decimals to one f64 bucket and the two
        // big integers to another — the verbatim FILTER recheck (cmp_decimal_str)
        // must keep ONLY the exact-value pair 1.00000000000000001 = 1.000000000000000010.
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("1.000000000000000010")), "bag: {:?}", on);
    }

    // Raw padded typed lexicals miss both the cache and numeric parser.
    // The Hard fallback must not invent equality to a distinct plain literal.
    #[test]
    fn whitespace_padded_numeric_does_not_pair_with_plain_value() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \" 1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b> <http://ex/q> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b> <http://ex/q> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert!(on.is_empty(), "bag: {:?}", on);
    }

    // ---- plain literal and explicit ^^xsd:string are the same value ----
    #[test]
    fn plain_literal_equals_xsd_string() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"x\" .\n",
            "<http://ex/b> <http://ex/q> \"x\"^^<http://www.w3.org/2001/XMLSchema#string> .\n",
            "<http://ex/b> <http://ex/q> \"y\" .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert_eq!(on.len(), 1, "bag: {:?}", on);
    }

    // ---- language tags: equal (case-insensitive) tag + value; never a plain string ----
    #[test]
    fn language_tagged_literals() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"x\"@en .\n",
            "<http://ex/a> <http://ex/p> \"z\"@en-GB .\n",
            "<http://ex/b> <http://ex/q> \"x\"@en .\n",
            "<http://ex/b> <http://ex/q> \"x\"@fr .\n",
            "<http://ex/b> <http://ex/q> \"x\" .\n",
            "<http://ex/b> <http://ex/q> \"z\"@EN-GB .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // "x"@en = "x"@en, and "z"@en-GB = "z"@EN-GB (tags compare case-insensitively);
        // @en vs @fr, and lang vs plain, are known-different.
        assert_eq!(on.len(), 2, "bag: {:?}", on);
    }

    // ---- temporal equality ----
    #[test]
    fn temporal_values_pair_exactly() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"2020-01-01T12:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n",
            "<http://ex/a> <http://ex/p> \"2020-01-01T09:00:00\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n",
            "<http://ex/b> <http://ex/q> \"2020-01-01T13:00:00+01:00\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n",
            "<http://ex/b> <http://ex/q> \"2020-01-01\"^^<http://www.w3.org/2001/XMLSchema#date> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // 12:00Z = 13:00+01:00 (same instant, different lexicals/ids); the tz-less
        // operand is indeterminate against both (type error), date is cross-family.
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("13:00:00+01:00")), "bag: {:?}", on);
    }

    // ---- xsd:boolean compares by VALUE: "1" = "true" ----
    #[test]
    fn boolean_value_equality() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
            "<http://ex/b> <http://ex/q> \"1\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
            "<http://ex/b> <http://ex/q> \"false\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("\"1\"")), "bag: {:?}", on);
    }

    // ---- IRIs join by identity through the id key ----
    #[test]
    fn iri_identity_join() {
        let g = load(concat!(
            "<http://ex/a1> <http://ex/p> <http://ex/t1> .\n",
            "<http://ex/a2> <http://ex/p> <http://ex/t2> .\n",
            "<http://ex/b1> <http://ex/q> <http://ex/t1> .\n",
            "<http://ex/b2> <http://ex/q> <http://ex/t3> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?s ?t WHERE {{ ?s ex:p ?x . ?t ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("a1")) && on[0].iter().any(|c| c.contains("b1")), "bag: {:?}", on);
    }

    // ---- a conjunction of equalities: one is the key, the rest recheck residually ----
    #[test]
    fn conjoined_equalities_between_two_components() {
        let g = load(concat!(
            "<http://ex/a1> <http://ex/p> \"k\" .\n<http://ex/a1> <http://ex/r> \"v1\" .\n",
            "<http://ex/a2> <http://ex/p> \"k\" .\n<http://ex/a2> <http://ex/r> \"v2\" .\n",
            "<http://ex/b1> <http://ex/q> \"k\" .\n<http://ex/b1> <http://ex/s> \"v1\" .\n",
            "<http://ex/b2> <http://ex/q> \"k\" .\n<http://ex/b2> <http://ex/s> \"vX\" .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?a ?b WHERE {{ ?a ex:p ?k1 . ?a ex:r ?v1 . ?b ex:q ?k2 . ?b ex:s ?v2 . \
             FILTER(?k1 = ?k2 && ?v1 = ?v2) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("a1")) && on[0].iter().any(|c| c.contains("b1")), "bag: {:?}", on);
    }

    // ---- three components: two chained by equalities, one cross-products ----
    #[test]
    fn three_components_chain_plus_cartesian() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"m\" .\n",
            "<http://ex/b> <http://ex/q> \"m\" .\n",
            "<http://ex/b> <http://ex/q> \"n\" .\n",
            "<http://ex/c> <http://ex/r> \"u1\" .\n",
            "<http://ex/c> <http://ex/r> \"u2\" .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y ?z WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . \
             <http://ex/c> ex:r ?z . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // One matching (x, y) pair × two unconnected ?z rows.
        assert_eq!(on.len(), 2, "bag: {:?}", on);
    }

    // ---- component-local filters still apply (and sargable pushdown still runs) ----
    #[test]
    fn component_local_filter_pushdown() {
        let g = load(concat!(
            "<http://ex/a1> <http://ex/p> \"k\" .\n<http://ex/a1> <http://ex/n> \"5\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/a2> <http://ex/p> \"k\" .\n<http://ex/a2> <http://ex/n> \"50\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b1> <http://ex/q> \"k\" .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?a ?b WHERE {{ ?a ex:p ?k1 . ?a ex:n ?n . ?b ex:q ?k2 . \
             FILTER(?n > 10) FILTER(?k1 = ?k2) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("a2")), "bag: {:?}", on);
    }

    // ---- DECLINE witnesses: each shape must run the verbatim path ----
    #[test]
    fn declines_same_component_equality() {
        let g = load("<http://ex/s> <http://ex/p> \"v\" .\n<http://ex/s> <http://ex/q> \"v\" .\n");
        let q = format!(
            "{PFX} SELECT ?a ?b WHERE {{ ?s ex:p ?a . ?s ex:q ?b . FILTER(?a = ?b) }}"
        );
        let out = assert_declines(&g, &q);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn declines_equality_under_disjunction() {
        let g = load("<http://ex/a> <http://ex/p> \"v\" .\n<http://ex/b> <http://ex/q> \"v\" .\n");
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . \
             FILTER(?x = ?y || false) }}"
        );
        let out = assert_declines(&g, &q);
        assert_eq!(out.len(), 1, "the disjunction still keeps the row: {:?}", out);
    }

    #[test]
    fn declines_group_with_function_call_filter() {
        let g = load("<http://ex/a> <http://ex/p> \"v\" .\n<http://ex/b> <http://ex/q> \"v\" .\n");
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . \
             FILTER(?x = ?y) FILTER(STRLEN(?x) > 0) }}"
        );
        let out = assert_declines(&g, &q);
        assert_eq!(out.len(), 1, "bag: {:?}", out);
    }

    /// `n` subjects with `:p` and `n` others with `:q`, valued by `left` and `right`.
    fn two_sides(
        n: usize,
        left: impl Fn(usize) -> String,
        right: impl Fn(usize) -> String,
    ) -> Graph {
        let mut ttl = PFX.to_owned();
        for i in 0..n {
            ttl.push_str(&format!(
                "ex:l{i} ex:p {} . ex:r{i} ex:q {} .\n",
                left(i),
                right(i)
            ));
        }
        Graph::load_str(&ttl, "turtle").unwrap()
    }

    const TWO_SIDES: &str = "?a ex:p ?x . ?b ex:q ?y FILTER(?x = ?y)";

    fn rows_budget(rows: usize) -> QueryBudget {
        QueryBudget {
            max_rows: Some(rows),
            ..Default::default()
        }
    }

    fn bytes_budget(rows: usize, width: usize) -> QueryBudget {
        QueryBudget {
            max_bytes: Some(rows * width * budget::BYTES_PER_ID),
            ..Default::default()
        }
    }

    /// What one indexed row costs, in ids. It exceeds the width of these joins.
    const INDEX_IDS: usize = JoinIndex::ROW_BYTES / budget::BYTES_PER_ID;

    #[test]
    fn runs_under_a_working_set_budget_that_the_product_exceeds() {
        for g in [
            two_sides(100, |i| i.to_string(), |i| format!("{i}.0")),
            // One large bucket has only one matching probe.
            two_sides(100, |i| i.to_string(), |_| "1".into()),
        ] {
            let q = format!("{PFX} SELECT * WHERE {{ {TWO_SIDES} }}");
            for budget in [rows_budget(100), bytes_budget(100, INDEX_IDS)] {
                let before = fired();
                assert_eq!(query_with_budget(&g, &q, &budget).unwrap().rows.len(), 100);
                assert!(fired() > before);
                set_disabled(true);
                let product = query_with_budget(&g, &q, &budget);
                set_disabled(false);
                assert!(product.is_err(), "the product must exceed {budget:?}");
            }
        }
    }

    #[test]
    fn budgets_stop_a_join_that_blows_up() {
        // Every pair matches, or needs the evaluator and never matches.
        let same = |_| "1".to_owned();
        let time = |year: usize| move |_| format!("\"{year}-13-01\"^^xsd:date");
        for g in [
            two_sides(200, same, same),
            two_sides(200, time(2001), time(2002)),
        ] {
            for body in [
                TWO_SIDES,
                "?a ex:p ?x . ?b ex:q ?y FILTER(?x = ?y && ?a = ?b)",
            ] {
                let q = format!("{PFX} SELECT * WHERE {{ {body} }}");
                for (budget, cause) in [
                    (rows_budget(39_999), "max-rows"),
                    (bytes_budget(39_999, 4), "max-bytes"),
                    (rows_budget(199), "max-rows"),
                ] {
                    let before = fired();
                    PUSHED.set(0);
                    let err = query_with_budget(&g, &q, &budget).unwrap_err();
                    assert!(err.contains(cause), "{err}");
                    assert!(fired() > before);
                    assert_eq!(PUSHED.get(), 0, "refused before building rows");
                }
                assert!(query_with_budget(&g, &q, &rows_budget(40_000)).is_ok());
            }
        }
    }

    /// A cap filters in batches. The pairs that the filters discard must still count.
    #[test]
    fn budgets_stop_a_capped_join_that_discards_its_pairs() {
        let same = |_| "1".to_owned();
        let date = |_| "\"2001-13-01\"^^xsd:date".to_owned();
        let no_pair = "?a ex:p ?x . ?b ex:q ?y FILTER(?x = ?y && ?a = ?b)";
        // 200 joined rows times the 200 rows of a third component.
        let no_triple = "?a ex:p ?x . ?b ex:q ?y . ?c ex:q ?z \
             FILTER(?x = ?y) FILTER(?a = ?c || ?a = ?b)";
        for (g, body) in [
            (two_sides(200, same, same), no_pair),
            (two_sides(200, date, date), no_pair),
            (two_sides(200, |i| i.to_string(), |i| i.to_string()), no_triple),
        ] {
            for q in [
                format!("ASK {{ {body} }}"),
                format!("SELECT * WHERE {{ {body} }} LIMIT 1"),
                format!("SELECT * WHERE {{ {{ {body} }} UNION {{ ?a ex:none ?z }} }} LIMIT 1"),
                format!("SELECT * WHERE {{ {body} }}"),
            ] {
                let q = format!("{PFX} {q}");
                let before = fired();
                let err = query_with_budget(&g, &q, &rows_budget(39_999)).unwrap_err();
                assert!(err.contains("max-rows"), "{err}: {q}");
                // Each pair counts once, also when the evaluator accepts it.
                let r = query_with_budget(&g, &q, &rows_budget(40_000)).unwrap();
                assert!(r.rows.is_empty(), "{q}");
                assert!(fired() > before, "{q}");
            }
        }
    }

    /// The product compares ids under `id-filter-fastpath`, see
    /// `filtered_triple_terms_use_dictionary_identity`.
    #[cfg(not(feature = "id-filter-fastpath"))]
    #[test]
    fn triple_terms_join_by_the_value_inside_them() {
        let g = Graph::load_str(
            &format!(
                "{PFX} ex:a ex:p <<( ex:x ex:r 1 )>> . ex:b ex:q <<( ex:x ex:r 1.0 )>> , <<( ex:x ex:r 2 )>> ."
            ),
            "turtle",
        )
        .unwrap();
        let rows = assert_on_off_equal(&g, &format!("{PFX} SELECT ?a ?b WHERE {{ {TWO_SIDES} }}"));
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn language_tags_join_in_any_case() {
        // The parsers fold tags, but a graph can be built from a dictionary.
        let mut dict = dict::Dict::new();
        let [a, b, p, q] = ["a", "b", "p", "q"].map(|n| dict.intern_iri(&format!("http://ex/{n}")));
        let tag = oxrdf::vocab::rdf::LANG_STRING.as_str();
        let [upper, lower] = ["EN", "en"].map(|l| dict.intern_lit("x", tag, Some(l)));
        assert_ne!(upper, lower);
        let g = Graph::from_parts(dict, vec![[a, p, upper], [b, q, lower]]);
        let rows = assert_on_off_equal(&g, &format!("{PFX} SELECT ?a ?b WHERE {{ {TWO_SIDES} }}"));
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn a_wide_component_is_charged_before_it_joins() {
        // One pair matches, so only the inputs reach the limit.
        let g = two_sides(300, |i| i.to_string(), |i| (1000 * i).to_string());
        let q = format!("{PFX} SELECT * WHERE {{ {TWO_SIDES} }}");
        let run = |rows| query_with_budget(&g, &q, &rows_budget(rows));
        assert_eq!(run(300).unwrap().rows.len(), 1);
        assert!(run(299).is_err());
    }

    #[test]
    fn an_empty_component_spares_the_budget_of_the_others() {
        // The first two patterns have 900 solutions.
        let g = two_sides(300, |i| i.to_string(), |i| (i % 100).to_string());
        for empty in ["ex:l0 ex:p ?c . ?c ex:q ?z", "?c ex:none ?x"] {
            let q = format!("{PFX} SELECT * WHERE {{ ?a ex:q ?y . ?b ex:q ?y . {empty} . ex:l0 ex:p ?w FILTER(?y = ?w) }}");
            let before = fired();
            let r = query_with_budget(&g, &q, &rows_budget(300));
            assert!(r.unwrap().rows.is_empty(), "{q}");
            assert!(fired() > before);
            let others = q.replace(empty, "");
            assert!(query_with_budget(&g, &others, &rows_budget(300)).is_err());
        }
    }

    #[test]
    fn the_join_polls_its_limits_between_comparisons_and_candidates() {
        let time = |year: usize| move |_| format!("\"{year}-13-01\"^^xsd:date");
        let same = |_| "1".to_owned();
        let q = format!("{PFX} SELECT * WHERE {{ {TWO_SIDES} }}");
        // Too few input rows for a poll of their own. The flag is raised by a poll
        // within the pair loop, which a check after the join would not do.
        for g in [
            two_sides(500, time(2001), time(2002)),
            two_sides(500, same, same),
        ] {
            let polled = 501..250_000;
            let r = bind_join_run_grouping::cancel_at(polled, 0, |b| query_with_budget(&g, &q, b));
            assert_eq!(r.unwrap_err(), "query budget exceeded (cancelled)");
        }
    }

    #[test]
    fn a_cap_stops_the_join_before_it_exceeds_a_budget() {
        // Ten values shared by all pairs. The full join has 25 million rows. The
        // first block of the larger case cannot match because of its values.
        for skip in [0, 2000] {
            let g = two_sides(
                5000,
                |i| {
                    if i < skip {
                        format!("ex:n{i}")
                    } else {
                        (i % 10).to_string()
                    }
                },
                |i| (i % 10).to_string(),
            );
            for q in [
                format!("ASK {{ {TWO_SIDES} }}"),
                format!("ASK {{ {{ {TWO_SIDES} }} UNION {{ ?a ex:none ?z }} }}"),
                format!("SELECT * WHERE {{ {TWO_SIDES} FILTER(?a != ?b) }} LIMIT 7"),
                format!(
                    "SELECT * WHERE {{ {{ {TWO_SIDES} }} OPTIONAL {{ ?a ex:none ?z }} }} LIMIT 7"
                ),
                format!("SELECT * WHERE {{ {TWO_SIDES} }} OFFSET 1500 LIMIT 7"),
            ] {
                let want = if q.contains("LIMIT") { 7 } else { 1 };
                let q = format!("{PFX} {q}");
                let before = fired();
                let r = query_with_budget(&g, &q, &rows_budget(20_000));
                assert_eq!(
                    r.unwrap_or_else(|e| panic!("{e}: {q}")).rows.len(),
                    want,
                    "{q}"
                );
                assert!(fired() > before, "{q}");
            }
        }
    }

    #[test]
    fn a_growing_batch_leaves_room_for_the_pairs_already_seen() {
        // The filter rejects the first 1000 pairs and accepts the next 1000. A
        // second batch of twice the size would exceed the limit.
        let g = two_sides(100, |_| "1".to_owned(), |_| "1".to_owned());
        let first: Vec<_> = (0..10).map(|i| format!("ex:l{i}")).collect();
        let first = first.join(", ");
        let q = format!(
            "{PFX} SELECT * WHERE {{ {TWO_SIDES} FILTER(?a NOT IN ({first}) || ?a = ?b) }} LIMIT 1000"
        );
        let r = query_with_budget(&g, &q, &rows_budget(2500));
        assert_eq!(r.unwrap().rows.len(), 1000);
    }

    #[test]
    fn a_cap_reads_only_the_leading_block_when_it_matches() {
        let g = two_sides(5000, |i| i.to_string(), |i| i.to_string());
        let q = format!("{PFX} SELECT ?a WHERE {{ {TWO_SIDES} }} LIMIT 3");
        // The full components alone would exceed this budget.
        assert_eq!(
            query_with_budget(&g, &q, &rows_budget(1200))
                .unwrap()
                .rows
                .len(),
            3
        );
        assert!(query_with_budget(&g, &q.replace(" LIMIT 3", ""), &rows_budget(1200)).is_err());
    }

    #[test]
    fn leading_blocks_that_reach_a_budget_leave_the_answer_to_the_full_join() {
        // The match lies past the first block of ?b. The full join reaches it with
        // its first ?a, but the two blocks have more pairs than the budget.
        let g = two_sides(5000, |_| "1".into(), |_| "1".into());
        let filter = "FILTER(?b = ex:r4000 || ?a = ?b)";
        let q = format!("{PFX} ASK {{ {TWO_SIDES} {filter} }}");
        let r = query_with_budget(&g, &q, &rows_budget(20_000)).unwrap();
        assert_eq!(r.rows.len(), 1);
        let q = format!("{PFX} ASK {{ {TWO_SIDES} FILTER(?a = ?b) }}");
        assert!(query_with_budget(&g, &q, &rows_budget(20_000)).is_err());
    }

    #[test]
    fn the_order_of_the_filters_does_not_decide_whether_a_join_fits() {
        let mut ttl = format!("{PFX} ex:c ex:r \"2\" .\n");
        for i in 0..300 {
            ttl.push_str(&format!("ex:l{i} ex:p \"1\" . ex:r{i} ex:q \"1\" .\n"));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for filters in [
            "FILTER(?x = ?y) FILTER(?y = ?z)",
            "FILTER(?y = ?z) FILTER(?x = ?y)",
        ] {
            let q = format!("{PFX} SELECT * {{ ?a ex:p ?x . ?b ex:q ?y . ?c ex:r ?z {filters} }}");
            let r = query_with_budget(&g, &q, &rows_budget(10_000)).unwrap();
            assert!(r.rows.is_empty());
        }
    }

    #[test]
    fn analyze_mentions_leading_blocks_only_when_they_were_joined() {
        // The first block of ?a holds no subject with ex:s.
        let mut ttl = PFX.to_owned();
        for i in 0..5000 {
            ttl.push_str(&format!("ex:l{i} ex:p \"v{i}\" . ex:r{i} ex:q \"v{i}\" .\n"));
        }
        for i in 0..12_000 {
            ttl.push_str(&format!("ex:l{} ex:s \"w{i}\" .\n", 3000 + i % 2000));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for (extra, joined) in [("", true), ("?a ex:s ?w", false)] {
            let q = format!("{PFX} SELECT * {{ {TWO_SIDES} {extra} }} LIMIT 1");
            let plan = crate::explain_analyze_with_budget(&g, &q, &rows_budget(1_000_000)).unwrap();
            assert_eq!(plan.contains("joined leading blocks first"), joined, "{plan}");
        }
    }

    #[test]
    fn analyze_with_only_a_deadline_or_cancel_flag_respects_the_limit() {
        let g = two_sides(40, |_| "1".into(), |_| "1".into());
        let q = format!("{PFX} SELECT * WHERE {{ {TWO_SIDES} }} LIMIT 7");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        for budget in [
            QueryBudget {
                deadline: Some(deadline),
                ..Default::default()
            },
            QueryBudget::default().with_cancel(Default::default()),
        ] {
            let plan = crate::explain_analyze_with_budget(&g, &q, &budget).unwrap();
            assert!(plan.contains("rows=7 "), "{plan}");
            assert!(plan.contains("stopped at cap 7"), "{plan}");
        }
    }

    #[cfg(feature = "explain-json")]
    #[test]
    fn analyze_of_limit_zero_traces_an_empty_join() {
        let g = two_sides(3, |i| i.to_string(), |i| i.to_string());
        let q = format!("{PFX} SELECT * WHERE {{ {TWO_SIDES} }} LIMIT 0");
        for budget in [rows_budget(0), bytes_budget(0, 4)] {
            let plan = crate::explain_plan_analyze_with_budget(&g, &q, &budget).unwrap();
            assert_eq!(plan.actual, Some(0));
            assert!(plan.operator.contains("component value join"));
            assert!(plan.operator.contains("stopped at cap 0"));
            assert_eq!(plan.q_error, None);
        }
    }

    #[test]
    fn explain_reports_the_effective_join_cap() {
        let values = |i: usize| i.to_string();
        let small = two_sides(3, values, values);
        let large = two_sides(1500, values, values);
        let q = format!("{PFX} SELECT * WHERE {{ {TWO_SIDES} }}");
        for (g, request, cap, leading) in [
            (&small, format!("{q} LIMIT 2"), 2, false),
            (&large, format!("{q} LIMIT 5000"), 5000, false),
            (&large, format!("{q} OFFSET 5000 LIMIT 1"), 5001, false),
            (&large, format!("{q} OFFSET 1023 LIMIT 1"), 1024, true),
            (&large, format!("{q} OFFSET 1024 LIMIT 1"), 1025, false),
            (&large, format!("{PFX} ASK {{ {TWO_SIDES} }}"), 1, true),
        ] {
            let check = |plan: &str| {
                assert!(plan.contains("component value join"), "{plan}");
                assert_eq!(plan.contains("leading blocks first"), leading, "{plan}");
                assert!(plan.contains(&format!("stops at {cap} row")), "{plan}");
                assert!(!plan.contains("small LIMIT"), "{plan}");
            };
            check(&crate::explain(g, &request).unwrap());
            #[cfg(feature = "explain-json")]
            check(&crate::explain_plan(g, &request).unwrap().to_json());
        }
        let union = format!("{PFX} SELECT ?a WHERE {{ {{ {TWO_SIDES} }} UNION {{ ?a ex:q ?x }} }}");
        for plan in [
            crate::explain(&large, &q).unwrap(),
            crate::explain(&large, &union).unwrap(),
            crate::explain_analyze(&large, &format!("{q} LIMIT 7")).unwrap(),
            crate::explain_analyze(&large, &format!("{PFX} ASK {{ {TWO_SIDES} }}")).unwrap(),
        ] {
            assert!(!plan.contains("leading blocks first"), "{plan}");
            assert!(!plan.contains("stops at"), "{plan}");
            assert!(plan.contains("component value join"), "{plan}");
        }
        let limited = format!("{union} LIMIT 7");
        assert!(crate::explain(&large, &limited)
            .unwrap()
            .contains("leading blocks first"));
        let plan = crate::explain_analyze(&large, &limited).unwrap();
        assert!(plan.contains("leading blocks first"), "{plan}");
        assert!(plan.contains("stopped at cap 7"), "{plan}");
        #[cfg(feature = "explain-json")]
        {
            let plan = crate::explain_plan_analyze(&large, &limited).unwrap();
            assert!(plan.operator.contains("leading blocks first"), "{plan:?}");
        }
    }

    #[cfg(feature = "explain-json")]
    #[test]
    fn partial_joins_do_not_contribute_to_q_error() {
        let g = two_sides(40, |_| "1".into(), |_| "1".into());
        for (body, budget) in [
            (TWO_SIDES.to_owned(), rows_budget(2000)),
            (
                format!("{{ {TWO_SIDES} }} UNION {{ ?a ex:none ?z }}"),
                QueryBudget::default(),
            ),
        ] {
            let q = format!("{PFX} SELECT * WHERE {{ {body} }} LIMIT 7");
            let plan = crate::explain_plan_analyze_with_budget(&g, &q, &budget).unwrap();
            assert_eq!(plan.actual, Some(7));
            assert_eq!(plan.estimated, Some(1600.0));
            assert_eq!(plan.max_q_error(), None, "{plan:?}");
            assert!(plan.operator.contains("stopped at cap 7"), "{plan:?}");
            let text = crate::explain_analyze_with_budget(&g, &q, &budget).unwrap();
            assert!(text.contains("stopped at cap 7"), "{text}");
        }

        // One rejection in the first batch makes the next batch overshoot.
        let q = format!("{PFX} SELECT * WHERE {{ {TWO_SIDES} FILTER(?a != ex:l0 || ?b != ex:r0) }} OFFSET 2 LIMIT 5");
        let plan = crate::explain_plan_analyze_with_budget(&g, &q, &rows_budget(2000)).unwrap();
        assert_eq!(plan.actual, Some(7));
        assert!(plan.operator.contains("stopped at cap 7"), "{plan:?}");
        assert_eq!(plan.max_q_error(), None);

        let q = format!("{PFX} SELECT * WHERE {{ {TWO_SIDES} }} LIMIT 2000");
        let plan = crate::explain_plan_analyze_with_budget(&g, &q, &rows_budget(2000)).unwrap();
        assert_eq!(plan.actual, Some(1600));
        assert_eq!(plan.q_error, Some(1.0));
        assert!(!plan.operator.contains("stopped at cap"));
    }

    #[test]
    fn a_capped_batch_shrinks_to_the_remaining_pair_budget() {
        let g = two_sides(40, |_| "1".into(), |_| "1".into());
        let q =
            format!("{PFX} ASK {{ {TWO_SIDES} FILTER((?a = ex:l34 && ?b = ex:r39) || ?a = ?b) }}");
        assert!(crate::ask_with_budget(&g, &q, &bytes_budget(1400, 4)).unwrap());
        for (rows, bytes, cause) in [
            (1500, 1600, None),
            (1600, 1500, None),
            (1400, 1400, None),
            (1399, 1600, Some("max-rows")),
            (1600, 1399, Some("max-bytes")),
        ] {
            let budget = QueryBudget {
                max_rows: Some(rows),
                ..bytes_budget(bytes, 4)
            };
            let result = crate::ask_with_budget(&g, &q, &budget);
            if let Some(cause) = cause {
                assert!(result.unwrap_err().contains(cause));
            } else {
                assert!(result.unwrap(), "{rows}, {bytes}");
            }
        }
    }

    #[test]
    fn exact_temporal_joins_fit_one_pair_per_value() {
        let digits = "0123456789".repeat(50);
        let mut aliases = vec![
            ("2000-01-01Z", "2000-01-01+00:00", "date"),
            ("2000-01-01", "2000-01-01", "date"),
            ("2000-01-01+14:00", "1999-12-31-10:00", "date"),
            ("2000-01-01T00:00:00Z", "1999-12-31T24:00:00Z", "dateTime"),
            ("2000-01-01T00:00:00", "1999-12-31T24:00:00.000", "dateTime"),
            (
                "-0002-06-01T02:00:00Z",
                "-0002-05-31T22:00:00-04:00",
                "dateTime",
            ),
        ]
        .into_iter()
        .map(|(l, r, dt)| (format!("\"{l}\"^^xsd:{dt}"), format!("\"{r}\"^^xsd:{dt}")))
        .collect::<Vec<_>>();
        for i in 1..10 {
            aliases.push((
                format!("\"2000-01-01T00:00:00.{digits}{i}Z\"^^xsd:dateTime"),
                format!("\"2000-01-01T05:30:00.{digits}{i}000+05:30\"^^xsd:dateTimeStamp"),
            ));
        }
        let n = aliases.len();
        let g = two_sides(
            n,
            |i| aliases[i].0.clone(),
            |i| aliases[n - 1 - i].1.clone(),
        );
        let q = format!("{PFX} SELECT * WHERE {{ {TWO_SIDES} }}");
        let full = general_bag(&g, &q);
        assert_eq!(full.len(), n);
        for budget in [rows_budget(n), bytes_budget(n, INDEX_IDS)] {
            assert_eq!(
                result_bag(query_with_budget(&g, &q, &budget).unwrap()),
                full
            );
            for cap in [1, n, n + 1] {
                assert_limit(&g, &q, &budget, cap, &full);
            }
        }
    }

    #[test]
    fn keyed_misses_fit_the_input_budget() {
        let time = |year| move |i| format!("\"{year}-01-01T00:00:{i:02}Z\"^^xsd:dateTime");
        let float = |frac| move |i| format!("\"{i}.{frac}\"^^xsd:float");
        let double = |_| "0.1e0".to_owned();
        let single = |_| "\"0.1\"^^xsd:float".to_owned();
        let nan = |_| "\"NaN\"^^xsd:float".to_owned();
        for g in [
            two_sides(50, time(2001), time(2002)),
            two_sides(50, float(5), float(25)),
            two_sides(50, double, single),
            two_sides(50, single, double),
            two_sides(50, nan, nan),
        ] {
            let q = format!("{PFX} SELECT * WHERE {{ {TWO_SIDES} }}");
            let full = general_bag(&g, &q);
            assert!(full.is_empty());
            for budget in [rows_budget(50), bytes_budget(50, 2 * INDEX_IDS)] {
                assert_limit(&g, &q, &budget, 1, &full);
                assert!(query_with_budget(&g, &q, &budget).unwrap().rows.is_empty());
            }
        }
    }

    #[test]
    fn analyze_of_a_limit_fits_the_budget_of_its_query() {
        let g = two_sides(3000, |i| (i % 10).to_string(), |i| (i % 10).to_string());
        let q = format!("{PFX} SELECT * WHERE {{ {TWO_SIDES} }} LIMIT 7");
        let budget = rows_budget(20_000);
        assert_eq!(query_with_budget(&g, &q, &budget).unwrap().rows.len(), 7);
        let plan = crate::explain_analyze_with_budget(&g, &q, &budget).unwrap();
        assert!(plan.contains("Total: 7 result row(s)"), "{plan}");
        // Without such a limit the trace has the counts of the full join.
        let plan = crate::explain_analyze(&g, &q).unwrap();
        assert!(plan.contains("rows=900000 "), "{plan}");
    }

    /// A LIMIT returns a sub-multiset of the full result, and all of it if it can.
    fn assert_limit(g: &Graph, q: &str, budget: &QueryBudget, cap: usize, full: &[Vec<String>]) {
        let some = result_bag(query_with_budget(g, &format!("{q} LIMIT {cap}"), budget).unwrap());
        assert_eq!(some.len(), cap.min(full.len()), "{q} LIMIT {cap}");
        let mut rest = full.iter();
        assert!(some.iter().all(|r| rest.any(|f| f == r)), "{q} LIMIT {cap}");
    }

    #[test]
    fn leading_blocks_keep_their_joins_and_filters() {
        let mut ttl = PFX.to_owned();
        for i in 0..2500 {
            ttl.push_str(&format!(
                "ex:l{i} a ex:L ; ex:p ex:v{i} . ex:v{i} ex:n {0} . ex:r{i} a ex:R ; ex:q ex:w{1} . ex:w{1} ex:m {1}.0 .\n",
                i * 7 % 2500,
                i / 2,
            ));
        }
        let left = "?a a ex:L ; ex:p ?v . ?v ex:n ?x";
        let right = "?b a ex:R ; ex:q ?w . ?w ex:m ?y";
        for compressed in [false, true] {
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            let g = if compressed { g.into_compressed() } else { g };
            for filter in [
                "?x = ?y",
                "?x = ?y && ?a != ?b) FILTER(?x > 900) FILTER(?a != ex:l3",
                "?x = ?y) FILTER(?x > ?y",
            ] {
                let q = format!("{PFX} SELECT * WHERE {{ {left} . {right} FILTER({filter}) }}");
                let full = bag(&g, &q);
                assert_eq!(
                    full.len(),
                    if filter.contains("> ?y") {
                        0
                    } else if filter.contains("900") {
                        698
                    } else {
                        2500
                    }
                );
                for cap in [1, 40, 1024, 1500, 2501] {
                    assert_limit(&g, &q, &QueryBudget::default(), cap, &full);
                }
            }
        }
    }

    /// Every class of term that `=` treats differently, against the evaluator over
    /// the plain product, with and without a cap and a budget.
    #[test]
    fn randomized_joins_match_the_product_under_caps_and_budgets() {
        let terms = [
            "0",
            "1",
            "01",
            "1.0",
            "-0.0",
            "1e0",
            "\"1\"^^xsd:float",
            "0.1",
            "\"0.1\"^^xsd:float",
            "0.1e0",
            "9007199254740993",
            "9007199254740992",
            "9007199254740992.0",
            "1.00000000000000001",
            "\"1\"^^xsd:byte",
            "\" 1\"^^xsd:integer",
            "\"x\"^^xsd:integer",
            "\"NaN\"^^xsd:double",
            "\"NaN\"^^xsd:float",
            "\"INF\"^^xsd:double",
            "\"INF\"^^xsd:float",
            "true",
            "\"1\"^^xsd:boolean",
            "\"maybe\"^^xsd:boolean",
            "\"a\"",
            "\"a\"^^xsd:string",
            "\"a\"@en",
            "\"a\"@EN",
            "\"a\"@fr",
            "\"a\"@en--ltr",
            "\"1\"",
            "\"1\"^^ex:dt",
            "\"2020-01-01T00:00:00Z\"^^xsd:dateTime",
            "\"2020-01-01T00:00:00\"^^xsd:dateTime",
            "\"2020-01-01T01:00:00+01:00\"^^xsd:dateTime",
            "\"2020-01-01T00:00:00Z\"^^xsd:dateTimeStamp",
            "\"2020-13-01T00:00:00Z\"^^xsd:dateTime",
            "\"2020-01-01\"^^xsd:date",
            "\"2020-01-01Z\"^^xsd:date",
            "\"2020-01-01T14:00:01\"^^xsd:dateTime",
            "\"P1Y\"^^xsd:duration",
            "\"P12M\"^^xsd:duration",
            "\"00:00:00Z\"^^xsd:time",
            "\"2020Z\"^^xsd:gYear",
            "4611686293305294849",
            "4611686293305294849.0",
            "4611686293305294848.000000001",
            "\"4611686293305294849\"^^xsd:float",
            "\"4611686568183201792\"^^xsd:double",
            "\"-0.0\"^^xsd:float",
            "\"-INF\"^^xsd:double",
            "\"-INF\"^^xsd:float",
            "\"-0002-06-01T00:00:00.1000Z\"^^xsd:dateTime",
            "\"-0002-05-31T20:00:00.1-04:00\"^^xsd:dateTime",
            "\"1999-12-31T24:00:00.000Z\"^^xsd:dateTime",
            "\"2000-01-01T00:00:00+00:00\"^^xsd:dateTimeStamp",
            "\"2000-01-01T00:00:00\"^^xsd:dateTimeStamp",
            "\"2000-01-01T00:00:00.000000000000000000000000001\"^^xsd:dateTime",
            "\"2000-01-01T00:00:00.000000000000000000000000001000\"^^xsd:dateTime",
            "\"2000-01-01T00:00:00.000000000000000000000000002\"^^xsd:dateTime",
            "\"2000-01-01+14:00\"^^xsd:date",
            "\"1999-12-31-10:00\"^^xsd:date",
            "\"-0002-06-01\"^^xsd:date",
            "\"2001-02-29\"^^xsd:date",
            "\"9223372036854775807-01-01T00:00:00Z\"^^xsd:dateTime",
            "9223372036854775808",
            "9223372036854775808.0",
            "340282366920938463463374607431768211456",
            "340282366920938463463374607431768211456.0",
            "0.1000000000000000000000000000000000000000001",
            "ex:a",
            "ex:b",
            "_:c",
        ];
        let mut state = 2798_u64;
        let mut draw = |n: usize| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 32) as usize % n
        };
        // The first graph has every pair of terms.
        for trial in 0..5 {
            let mut ttl = PFX.to_owned();
            for i in 0..if trial == 0 { terms.len() } else { 18 } {
                let [p, q, r] = if trial == 0 {
                    [i; 3]
                } else {
                    [0; 3].map(|_| draw(terms.len()))
                }
                .map(|t| terms[t]);
                let s = draw(20);
                ttl.push_str(&format!(
                    "ex:l{s} ex:p {p} ; ex:t ex:o{} . ex:r{s} ex:q {q} .\n",
                    i % 4
                ));
                if i % 6 == 0 {
                    ttl.push_str(&format!("ex:m{s} ex:r {r} .\n"));
                }
            }
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            let g = if trial % 3 == 0 {
                g.into_compressed()
            } else {
                g
            };
            for body in [
                TWO_SIDES.to_owned(),
                "?a ex:p ?x ; ex:t ?t . ?b ex:q ?y FILTER(?y = ?x && ?a != ex:l3)".to_owned(),
                "?a ex:p ?x . ?b ex:q ?y . ?c ex:r ?z FILTER(?x = ?y) FILTER(?z = ?y)".to_owned(),
                "?a ex:p ?x . ?b ex:q ?y . ?c ex:r ?z FILTER(?x = ?y) FILTER(?x = ?z && ?z = ?y || ?a = ex:l1)".to_owned(),
                format!("{{ {TWO_SIDES} }} UNION {{ ?a ex:r ?x }}"),
                format!("{{ {TWO_SIDES} }} OPTIONAL {{ ?a ex:t ?t }}"),
                format!("{{ {TWO_SIDES} }} BIND(?x AS ?z)"),
                format!("{{ {TWO_SIDES} }} {{ ?a ex:t ?t }}"),
                format!("{{ {TWO_SIDES} }} MINUS {{ ?a ex:t ex:o1 }}"),
                format!("{{ SELECT DISTINCT ?x ?y {{ {TWO_SIDES} }} }}"),
                format!("{{ SELECT ?x (COUNT(*) AS ?n) {{ {TWO_SIDES} }} GROUP BY ?x }}"),
                format!("{{ SELECT ?a ?b {{ {TWO_SIDES} }} ORDER BY ?a }}"),
                "?a ex:p ?v FILTER EXISTS { ?c ex:p ?x . ?b ex:q ?y FILTER(?x = ?y && ?x = ?v) }".to_owned(),
                "?a ex:p ?x FILTER EXISTS { { ?c ex:p ?x . ?b ex:q ?y FILTER(?x = ?y) } UNION { ?a ex:none ?b } }".to_owned(),
            ] {
                let q = format!("{PFX} SELECT * WHERE {{ {body} }}");
                let full = general_bag(&g, &q);
                let budget = rows_budget(200_000);
                let before = fired();
                for budget in [&QueryBudget::default(), &budget] {
                    assert_eq!(result_bag(query_with_budget(&g, &q, budget).unwrap()), full, "{q}\n{ttl}");
                    let ask = q.replace("SELECT * WHERE", "ASK");
                    assert_eq!(crate::ask_with_budget(&g, &ask, budget).unwrap(), !full.is_empty(), "{ask}\n{ttl}");
                    for cap in [0, 1, 3, full.len(), full.len() + 1] {
                        assert_limit(&g, &q, budget, cap, &full);
                    }
                }
                assert!(fired() > before || body.contains("EXISTS"), "{q}");
            }
        }
    }

    #[test]
    fn fires_under_a_deadline_only_budget() {
        let g = load("<http://ex/a> <http://ex/p> \"v\" .\n<http://ex/b> <http://ex/q> \"v\" .\n");
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3600);
        let before = fired();
        let r = query_with_budget(&g, &q, &QueryBudget { deadline: Some(deadline), ..Default::default() }).unwrap();
        assert!(fired() > before, "a deadline alone must keep the value join");
        assert_eq!(r.rows.len(), 1);
    }

    // Record both full scans and the index lookups done by a bind join.
    fn access_plan<T>(run: impl FnOnce() -> T) -> (T, Vec<IdPattern>, usize) {
        bind_join_run_grouping::take_observed();
        let (result, scans) = with_scans(run);
        (result, scans, bind_join_run_grouping::take_observed().1)
    }

    #[cfg(feature = "algebra-rewrite")]
    #[test]
    fn filtered_plan_keeps_the_missing_join_key() {
        let mut data = format!("{PFX} ex:me ex:interest ex:rare . ex:found ex:topic ex:rare .");
        for i in 0..64 {
            data.push_str(&format!(" ex:d{i} ex:topic ex:popular ."));
        }
        let g = Graph::load_str(&data, "turtle").unwrap();
        for (key, rows) in [("ex:popular", 0), ("ex:rare", 1)] {
            let text = format!(
                "{PFX} SELECT ?s WHERE {{
                ex:me ex:interest ?k . ?s ex:topic ?k FILTER(?k = {key}) }}"
            );
            let raw = spargebra::SparqlParser::new().parse_query(&text).unwrap();
            let prepared = crate::PreparedQuery::from(raw);
            let run = |budget| {
                crate::query_prepared_with_budget(&g, &prepared, &budget)
                    .unwrap()
                    .rows
            };
            let ordinary = access_plan(|| {
                run(QueryBudget {
                    strict_numeric_capacity: true,
                    ..Default::default()
                })
            });
            assert_eq!(ordinary.0.len(), rows);
            assert_eq!((ordinary.1.len(), ordinary.2), (1, 1));
            assert_eq!(
                access_plan(|| run(QueryBudget::default())),
                ordinary,
                "{key}"
            );
        }
    }

    #[test]
    fn filtered_plan_stops_at_an_empty_repeated_variable_prefix() {
        let mut data = format!(
            "{PFX} ex:me a ex:Work . ex:other ex:interest ex:k .
            ex:x ex:topic ex:k . ex:y ex:category ex:k ."
        );
        for i in 0..64 {
            data.push_str(&format!(" ex:d{i} ex:related ex:d{i} ."));
        }
        let g = Graph::load_str(&data, "turtle").unwrap();
        let q = format!(
            "{PFX} ASK {{ ex:me ex:interest ?k . ?k ex:related ?k .
            {{ ?x ex:topic ?k . ?x a ex:Work FILTER(?x != ?k) }} UNION
            {{ ?y ex:category ?k . ?y a ex:Work FILTER(?y != ?k) }} }}"
        );
        let ordinary = access_plan(|| general_bag(&g, &q));
        assert!(ordinary.0.is_empty());
        assert_eq!((ordinary.1.len(), ordinary.2), (1, 0));
        assert_eq!(access_plan(|| bag(&g, &q)), ordinary);
    }

    #[cfg(all(feature = "algebra-rewrite", feature = "id-filter-fastpath"))]
    #[test]
    fn filtered_plan_avoids_classifying_a_predicate_for_a_subject_lookup() {
        let g = Graph::load_str(
            &format!("{PFX} ex:p0 ex:worksFor ex:org . ex:p1 ex:worksFor ex:org ."),
            "turtle",
        )
        .unwrap();
        let text = format!("{PFX} SELECT ?o WHERE {{ ex:p0 ?p ?o FILTER(?p = ex:worksFor) }}");
        let raw = spargebra::SparqlParser::new().parse_query(&text).unwrap();
        let prepared = crate::PreparedQuery::from(raw);
        let run = |budget| {
            crate::query_prepared_with_budget(&g, &prepared, &budget)
                .unwrap()
                .rows
        };
        let ordinary = access_plan(|| {
            run(QueryBudget {
                strict_numeric_capacity: true,
                ..Default::default()
            })
        });
        assert_eq!(ordinary.0.len(), 1);
        assert_eq!(ordinary.1.len(), 1);
        CLASSIFICATIONS.set(0);
        assert_eq!(access_plan(|| run(QueryBudget::default())), ordinary);
        assert_eq!(CLASSIFICATIONS.take(), 0);
    }

    #[cfg(feature = "id-filter-fastpath")]
    #[test]
    fn filtered_plan_skips_classification_without_a_residual_filter() {
        let g = Graph::load_str(
            &format!("{PFX} ex:p0 ex:worksFor ex:org . ex:p1 ex:worksFor ex:org ."),
            "turtle",
        )
        .unwrap();
        for query in [
            "SELECT ?o WHERE { ex:p0 ex:worksFor ?o }",
            "ASK { ex:p0 ex:worksFor ?o . ex:p1 ex:worksFor ?o }",
            "ASK { ex:p0 ex:worksFor ?o . { ?x ex:worksFor ?o FILTER(?x != ex:p0) }
                  UNION { ?y ex:worksFor ?o FILTER(?y != ex:p0) } }",
        ] {
            CLASSIFICATIONS.set(0);
            let rows = bag(&g, &format!("{PFX} {query}"));
            assert_eq!(rows.len(), 1);
            assert_eq!(CLASSIFICATIONS.take(), 0, "{query}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pending_probe_chain_stops_on_a_hit_or_spent_allowance() {
        let mut data = String::new();
        for i in 0..500 {
            data.push_str(&format!("<urn:s> <urn:p> <urn:o{i}> .\n"));
        }
        let g = Graph::load_str(&data, "ntriples").unwrap();
        for (pending, fresh, _) in pending_cases(
            &g,
            "<urn:s> <urn:p> <urn:new> .",
            "<urn:s> <urn:p> <urn:o50> .",
        ) {
            let [s, p, _] = g.iter_ids().next().unwrap();
            let pat = [Some(s), Some(p), None];
            let expected = fresh.store().scan(&pat);
            for limit in [1, 100] {
                let mut path = smallvec::smallvec![s];
                let mut left = limit;
                PROBE_BATCHES.take();
                let target = expected.rows[99][2];
                let hit = probe_chain(&pending, &[(pat, 0)], &mut path, &mut left, &|path| {
                    path[1] == target
                });
                assert_eq!(hit, limit == 100);
                assert_eq!(left, 0);
                assert_eq!(path.len(), if hit { 2 } else { 1 });
                assert!(PROBE_BATCHES.take() > 0);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pending_ask_witnesses_probe_large_ranges_and_resume_after_misses() {
        // Serial TriG gives the two actual paths the first IDs. Padding
        // exceeds the threshold without introducing another witness.
        let mut data = format!(
            "{PFX} ex:d a ex:D ; ex:link ex:s ; ex:by ex:key, ex:s .
             ex:e a ex:E ; ex:other ex:t . ex:s ex:value ex:n . ex:t ex:value ex:n .
             ex:key a ex:Person ; ex:id 1 ."
        );
        for i in 0..8200 {
            data.push_str(&format!(
                " ex:d{i} a ex:D . ex:e{i} a ex:E .
                  ex:x{i} ex:value {i} ; ex:link ex:y{i} ; ex:other ex:y{i} ; ex:by ex:y{i} ."
            ));
        }
        let base = Graph::load_str(&data, "trig").unwrap();
        let paths = format!(
            "{PFX} ASK {{ ?d a ex:D ; ex:link ?s . ?e a ex:E ; ex:other ?t .
             ?s ex:value ?a . ?t ex:value ?b FILTER(?a = ?b) }}"
        );
        #[cfg(all(feature = "dp-planner", not(feature = "yannakakis")))]
        let arms = format!(
            "{PFX} ASK {{ ?k a ex:Person ; ex:id 1 .
             {{ ?d ex:by ?k, ?a . ?a ex:value ?n FILTER(?a != ?k) }} UNION
             {{ ?e ex:other ?k, ?b . ?b ex:value ?m FILTER(?b != ?k) }} }}"
        );
        for (pending, fresh, _) in pending_cases(
            &base,
            "<http://ex/s> <http://ex/value> <http://ex/m> .",
            "<http://ex/s> <http://ex/value> <http://ex/n> .",
        ) {
            #[allow(clippy::single_element_loop)] // without dp-planner
            for q in [
                &paths,
                #[cfg(all(feature = "dp-planner", not(feature = "yannakakis")))]
                &arms,
            ] {
                let expected = !general_bag(&fresh, q).is_empty();
                PROBE_EDGES.take();
                PROBE_BATCHES.take();
                let (answer, scans) = with_scans(|| crate::ask(&pending, q).unwrap());
                assert_eq!(answer, expected, "{q}");
                assert!(PROBE_BATCHES.take() > 0, "{q}");
                assert!((1..=128).contains(&PROBE_EDGES.take()));
                assert_eq!(scans.iter().all(|p| p[2].is_some()), expected, "{q}");
            }
        }
    }

    #[test]
    fn indexed_ask_skips_modest_disjoint_paths() {
        let mut data = PFX.to_owned();
        for i in 0..1200 {
            data.push_str(&format!(
                " ex:d{i} a ex:D ; ex:link ex:s{i} . ex:e{i} a ex:E ; ex:other ex:t{i} .
                  ex:s{i} ex:value ex:a{i} . ex:t{i} ex:value ex:b{i} ."
            ));
        }
        let g = Graph::load_str(&data, "turtle").unwrap();
        let q = format!(
            "{PFX} ASK {{ ?d a ex:D ; ex:link ?s . ?e a ex:E ; ex:other ?t .
             ?s ex:value ?a . ?t ex:value ?b FILTER(?a = ?b) }}"
        );
        assert!(bag(&g, &q.replace("ASK", "SELECT * WHERE")).is_empty());
        PROBE_EDGES.take();
        assert!(!crate::ask(&g, &q).unwrap());
        assert_eq!(PROBE_EDGES.take(), 0);
    }

    #[cfg(all(feature = "dp-planner", not(feature = "yannakakis")))]
    #[test]
    fn indexed_ask_bounds_misses_across_union_arms() {
        let q = format!(
            "{PFX} ASK {{ ?s a ex:Person ; ex:id 1 .
              {{ ?d ex:by ?s, ?a . ?a ex:name ?n FILTER(?s != ?a) }}
              UNION {{ ?d ex:ed ?s, ?a . ?a ex:name ?n FILTER(?s != ?a) }} }}"
        );
        for (n, late_hit, edges) in [(1200, false, 0), (8500, false, 128), (8500, true, 128)] {
            let mut data = format!("{PFX} ex:s a ex:Person ; ex:id 1 ; ex:name 0 .");
            for i in 0..300 {
                data.push_str(&format!(
                    " ex:d{i} ex:by ex:s, ex:a{i} ; ex:ed ex:s, ex:b{i} ."
                ));
            }
            for i in 0..n {
                data.push_str(&format!(" ex:u{i} ex:name {i} ."));
                if i >= 600 {
                    data.push_str(&format!(" ex:x{i} ex:by ex:u{i} ; ex:ed ex:u{i} ."));
                }
            }
            if late_hit {
                data.push_str(" ex:b299 ex:name 1 .");
            }
            let g = Graph::load_str(&data, "trig").unwrap();
            let expected = general_bag(&g, &q);
            assert_eq!(!expected.is_empty(), late_hit);
            PROBE_EDGES.take();
            assert_eq!(bag(&g, &q), expected);
            assert_eq!(PROBE_EDGES.take(), edges);
        }
    }

    #[test]
    fn indexed_ask_checks_both_anchors_and_value_equality() {
        let check = |g: &Graph, answer: bool, early: bool, case: &str| {
            for cmp in ["?a = ?b", "?b = ?a"] {
                let q = format!(
                    "{PFX} ASK {{ ?d a ex:D ; ex:link ?s . ?e a ex:E ; ex:other ?t .
                    ?s ex:value ?a . ?t ex:value ?b FILTER({cmp}) }}"
                );
                let full = q.replace("ASK", "SELECT * WHERE");
                assert_eq!(!bag(g, &full).is_empty(), answer);
                let (actual, scans) = with_scans(|| crate::ask(g, &q).unwrap());
                assert_eq!(actual, answer, "{case}");
                assert_eq!(scans.is_empty(), early, "{case}");
            }
        };
        let mut padding = String::new();
        for i in 0..8500 {
            padding.push_str(&format!(
                " ex:d{i} a ex:D ; ex:link ex:s . ex:e{i} a ex:E . ex:x{i} ex:value {i} ; ex:other ex:y{i} ."
            ));
        }
        for (left, right, anchor, answer, early) in [
            ("ex:n", "ex:n", "ex:E", true, true),
            ("1", "1.0", "ex:E", true, false),
            ("ex:n", "ex:n", "ex:Other", false, false),
            ("ex:n", "ex:m", "ex:E", false, false),
            (
                r#""NaN"^^xsd:double"#,
                r#""NaN"^^xsd:double"#,
                "ex:E",
                false,
                false,
            ),
        ] {
            let g = Graph::load_str(
                &format!(
                    "{PFX} ex:d a ex:D ; ex:link ex:s . ex:e a {anchor} ; ex:other ex:t .
                     ex:s ex:value {left} . ex:t ex:value {right} . {padding}"
                ),
                "turtle",
            )
            .unwrap();
            check(&g, answer, early, &format!("{left} {right} {anchor}"));
        }

        let nan = r#""NaN"^^xsd:double"#;
        for (left, right, anchor, subjects, hit, answer, early) in [
            ("ex:n", "ex:n", "ex:E", 8191, 0, true, false),
            ("ex:n", "ex:n", "ex:E", 8192, 0, true, true),
            ("ex:n", "ex:n", "ex:E", 8192, 129, true, false),
            ("1", "1.0", "ex:E", 8193, 0, true, false),
            ("ex:n", "ex:n", "ex:Other", 8193, 0, false, false),
            ("ex:n", "ex:m", "ex:E", 8193, 0, false, false),
            (nan, nan, "ex:E", 8193, 0, false, false),
        ] {
            // Serial TriG orders the subjects by first appearance. Only d{hit}
            // has a link among the D subjects, even after the probe runs out.
            let mut data = PFX.to_owned();
            for i in 0..subjects {
                data.push_str(&format!(
                    " ex:d{i} a ex:D . ex:e{i} a ex:E .
                      ex:x{i} ex:value {i} ; ex:link ex:y{i} ; ex:other ex:y{i} ."
                ));
            }
            data.push_str(&format!(
                " ex:d{hit} ex:link ex:s . ex:e a {anchor} ; ex:other ex:t .
                  ex:s ex:value {left} . ex:t ex:value {right} ."
            ));
            let g = Graph::load_str(&data, "trig").unwrap();
            check(
                &g,
                answer,
                early,
                &format!("{left} {right} {anchor} {subjects} {hit}"),
            );
        }
    }

    #[cfg(all(feature = "dp-planner", not(feature = "yannakakis")))]
    #[test]
    fn indexed_ask_bounds_work_across_union_arms() {
        let q = format!(
            "{PFX} ASK {{ ?s a ex:T ; ex:id 0 .
             {{ ?d ex:p ?s, ?a . ?a ex:name ?n FILTER(?a != ?s) }} UNION
             {{ ?e ex:q ?s, ?b . ?b ex:name ?m FILTER(?b != ?s) }} }}"
        );
        // Serial TriG puts the only named sibling after a known number
        // of misses. With no hit in the first arm, the second has one immediately.
        for (names, siblings, hit, early) in [
            (8191, 8192, Some(0), false),
            (8192, 8191, Some(0), false),
            (8192, 8192, Some(0), true),
            (8192, 8192, Some(129), false),
            (8192, 8192, None, false),
        ] {
            let mut data =
                format!("{PFX} ex:s a ex:T ; ex:id 0 . ex:d ex:p ex:s . ex:e ex:q ex:s .");
            for i in 0..siblings - 1 {
                data.push_str(&format!(" ex:d ex:p ex:x{i} . ex:f{i} ex:q ex:z ."));
            }
            match hit {
                Some(i) => data.push_str(&format!(" ex:x{i} ex:name 0 .")),
                None => data.push_str(" ex:e ex:q ex:hit . ex:hit ex:name 0 ."),
            }
            for i in 1..names {
                data.push_str(&format!(" ex:v{i} ex:name {i} ."));
            }
            let g = Graph::load_str(&data, "trig").unwrap();
            let (answer, scans) = with_scans(|| crate::ask(&g, &q).unwrap());
            assert!(answer);
            assert_eq!(general_bag(&g, &q).len(), 1);
            assert_eq!(
                scans.iter().all(|p| p[2].is_some()),
                early,
                "{names} {siblings} {hit:?}"
            );
        }
    }

    #[cfg(all(feature = "dp-planner", not(feature = "yannakakis")))]
    #[test]
    fn filtered_union_seeds_only_a_single_iri_and_preserves_the_bag() {
        let arm = "?d ex:p ?s, ?a . ?a ex:name ?n FILTER(?a != ?s && ?s != ?n)";
        // A planner refusal still uses ordinary SIP. A blank subject
        // must leave the key as a variable on both sides of the join.
        for (key, budget, rewritten, stats) in [
            ("ex:k", 4096, false, (true, 2, 1)),
            ("ex:k", 1, true, (true, 2, 1)),
            ("_:k", 4096, false, (false, 0, 0)),
        ] {
            let g = Graph::load_str(
                &format!(
                    "{PFX} {key} a ex:T ; ex:id 0 ; ex:name ex:self .
                     ex:d ex:p {key}, ex:a . ex:a ex:name {key}, ex:other ."
                ),
                "turtle",
            )
            .unwrap();
            for (form, rows) in [
                ("SELECT * WHERE", 2),
                ("SELECT DISTINCT ?s WHERE", 1),
                ("ASK", 1),
            ] {
                let q = format!(
                    "{PFX} {form} {{ ?s a ex:T ; ex:id 0 . {{ {arm} }} UNION {{ {arm} }} }}"
                );
                crate::with_dp_planner_budget(budget, || {
                    let previous = sip::set_enabled(false);
                    let expected = general_bag(&g, &q);
                    sip::set_enabled(previous);
                    assert_eq!(expected.len(), rows, "{key} {q}");
                    sip::reset_stats();
                    UNION_REWRITTEN.take();
                    let before = fired();
                    assert_eq!(bag(&g, &q), expected, "{key} {q}");
                    assert_eq!(UNION_REWRITTEN.take(), rewritten, "{key} {budget} {q}");
                    assert_eq!(fired() > before, stats.0 && !rewritten);
                    assert_eq!(sip::stats(), stats);
                });
            }
        }
    }

    #[cfg(all(feature = "dp-planner", not(feature = "yannakakis")))]
    #[test]
    fn indexed_ask_only_accepts_complete_union_solutions() {
        let mut data = format!(
            "{PFX} ex:a a ex:Person ; ex:id 1 ; ex:name 1 . ex:b ex:name ex:d .
             ex:d ex:p ex:a, ex:b, ex:c . ex:e ex:q ex:a, ex:c ."
        );
        for i in 0..8500 {
            data.push_str(&format!(
                " ex:x{i} ex:p ex:y{i} ; ex:q ex:y{i} ; ex:name {i} ."
            ));
        }
        let g = Graph::load_str(&data, "turtle").unwrap();
        let hit = "?d ex:p ?s, ?a . ?a ex:name ?n FILTER(?s != ?a)";
        let miss = "?d ex:q ?s, ?a . ?a ex:name ?n FILTER(?s != ?a)";
        let rejected = "?d ex:p ?s, ?a . ?a ex:name ?n FILTER(?s != ?a && ?d != ?n)";
        let long = "?d ex:p ?s, ?a . ?e ex:p ?a, ?b . ?b ex:name ?n FILTER(?s != ?a)";
        // The third pattern joins the prefix only through a later edge.
        // This arm still needs ordinary planning.
        let reordered = "?d ex:p ?s, ?a . ?b ex:name ?n . ?e ex:p ?a, ?b FILTER(?s != ?a)";
        for (l, r, answer, early, plans) in [
            (long, hit, true, true, 0),
            (hit, miss, true, true, 0),
            (miss, hit, true, true, 0),
            (reordered, hit, true, true, 1),
            (reordered, miss, true, false, 2),
            (miss, rejected, false, false, 2),
            (miss, long, true, false, 2),
        ] {
            let q = format!("{PFX} ASK {{ ?s a ex:Person ; ex:id 1 . {{ {l} }} UNION {{ {r} }} }}");
            let expected = general_bag(&g, &q);
            assert_eq!(!expected.is_empty(), answer);
            filter_probe::ARM_PLANS.take();
            let (actual, scans) = with_scans(|| bag(&g, &q));
            assert_eq!(actual, expected, "{q}");
            assert_eq!(filter_probe::ARM_PLANS.take(), plans, "{q}");
            assert_eq!(scans.iter().all(|p| p[2].is_some()), early, "{q} {scans:?}");
            let select = q.replace("ASK", "SELECT * WHERE");
            assert_eq!(bag(&g, &select), general_bag(&g, &select));
            assert_eq!(filter_probe::ARM_PLANS.take(), 2, "{select}");
        }

        // A repeated edge can hide a disconnected component even when
        // there are as many free variables as patterns after substitution.
        let detached = "?d ex:p ?s, ?a . ?a ex:name ?n . ?x ex:p ?y . ?x ex:q ?y FILTER(?s != ?a)";
        for (other, budget) in [(detached, 4096), (long, 1)] {
            let q = format!(
                "{PFX} ASK {{ ?s a ex:Person ; ex:id 1 . {{ {hit} }} UNION {{ {other} }} }}"
            );
            crate::with_dp_planner_budget(budget, || {
                let expected = general_bag(&g, &q);
                PROBE_EDGES.take();
                assert_eq!(assert_declines(&g, &q), expected);
                assert_eq!(PROBE_EDGES.take(), 0, "{q}");
            });
        }
    }

    #[test]
    fn filtered_plan_compares_bound_equality_endpoints_without_rescanning() {
        for (a, b, answer, early) in [
            ("ex:n", "ex:n", true, true),
            ("1", "1.0", true, false),
            ("1", "2", false, false),
            (r#""NaN"^^xsd:double"#, r#""NaN"^^xsd:double"#, false, false),
        ] {
            let g = Graph::load_str(
                &format!(
                    "{PFX} ex:d a ex:D ; ex:link ex:s . ex:e a ex:E ; ex:link ex:t .
                           ex:s ex:value {a} . ex:t ex:value {b} ."
                ),
                "turtle",
            )
            .unwrap();
            for cmp in ["?a = ?b", "?b = ?a"] {
                let q = format!(
                    "{PFX} ASK {{
                    ?d a ex:D ; ex:link ?s . ?e a ex:E ; ex:link ?t .
                    ?s ex:value ?a . ?t ex:value ?b FILTER({cmp}) }}"
                );
                // LIMIT uses the ordinary component value join. Disabling
                // value joins altogether would compare against a product.
                let reference = q.replace("ASK", "SELECT * WHERE") + " LIMIT 1";
                let ordinary = access_plan(|| !bag(&g, &reference).is_empty());
                assert_eq!(ordinary.0, answer, "{a} {b}");
                ASK_WITNESS.set(false);
                assert_eq!(access_plan(|| crate::ask(&g, &q).unwrap()), ordinary, "{q}");
                assert_eq!(ASK_WITNESS.take(), early, "{q} {a} {b}");
            }
        }
    }

    #[test]
    fn filtered_plan_reuses_grouped_lookups_after_expansion() {
        let mut data = format!("{PFX} ex:team ex:id 1 ; ex:lead ex:m0 .");
        for i in 0..32 {
            data.push_str(&format!(
                " ex:team ex:member ex:m{i} . ex:m{i} ex:in ex:team ."
            ));
        }
        for i in 0..1024 {
            data.push_str(&format!(" ex:t{i} ex:member ex:u{i} ; ex:lead ex:u{i} ."));
        }
        let g = Graph::load_str(&data, "turtle").unwrap();
        for members in ["?team ex:member ?m", "?m ?role ?team"] {
            for form in ["SELECT ?other", "ASK"] {
                let q = format!(
                    "{PFX} {form} WHERE {{ ?team ex:id 1 . {members} .
                    ?other ex:lead ?m FILTER(?team != ?other) }}"
                );
                let ordinary = access_plan(|| general_bag(&g, &q));
                assert!(ordinary.0.is_empty());
                assert_eq!(access_plan(|| assert_declines(&g, &q)), ordinary, "{q}");
            }
        }
    }

    #[test]
    fn filtered_plan_matches_ordinary_union_scans_and_bags() {
        let mut data = format!(
            r#"{PFX}
            ex:a a ex:Person ; ex:tag "start" ; ex:name "A" .
            ex:b ex:name "B", "Bee" . ex:c ex:name "C" .
            ex:d ex:member ex:a, ex:b, ex:c . ex:e ex:member ex:b, ex:c .
            ex:other ex:member ex:a, ex:b .
            ex:u ex:member ex:a, <<( ex:x ex:r 1 )>> .
            ex:v ex:member <<( ex:x ex:r 1 )>>, <<( ex:x ex:r 1.0 )>> ; ex:name "V" ."#
        );
        // Reuse member keys so the DP tree has a multi-leaf right subtree.
        for i in 0..128 {
            data.push_str(&format!(
                " ex:t{i} ex:member ex:m{j}, ex:n{j} . ex:n{j} ex:name \"other\" .",
                j = i % 32
            ));
        }
        let g = Graph::load_str(&data, "turtle").unwrap();
        let short = "?d ex:member ?s, ?a . ?a ex:name ?n FILTER(?a != ?s)";
        let long = "?d ex:member ?s, ?a . ?e ex:member ?a, ?b . ?b ex:name ?n
                    FILTER(?a != ?s && ?d != ?e && ?b != ?a && ?b != ?s)";
        let objects = "?d ex:member ?s, ?a . ?e ex:member ?a, ?b . ?e ex:name ?n
                       FILTER(?a != ?s && ?a != ?b)";
        let nested = "?d ex:member ?s, ?a . ?a ex:name ?n
                      FILTER(?a != ?s && (?d != ?s && ?d != ?a))";
        let repeated = "?d ex:member ?s, ?d . ?d ex:name ?n FILTER(?d != ?s)";
        // The document inequality permits ?a = ?s, so both copies of "A" must survive.
        let unrelated = "?d ex:member ?s, ?a . ?a ex:name ?n FILTER(?d != ?a)";
        for (prefix, left, right, eligible) in [
            ("?s a ex:Person ; ex:tag \"start\"", short, long, true),
            ("?s a ex:Person ; ex:tag \"start\"", long, short, true),
            (
                "?s a ex:Person ; ex:tag \"start\"",
                short,
                objects,
                !cfg!(feature = "id-filter-fastpath"),
            ),
            ("?s a ex:Person ; ex:tag \"start\"", short, nested, false),
            ("?s a ex:Person ; ex:tag \"start\"", nested, long, false),
            ("?s a ex:Person ; ex:tag \"start\"", short, repeated, false),
            ("?s a ex:Person ; ex:tag \"start\"", short, unrelated, false),
            ("?s a ex:Person", short, long, false),
        ] {
            for form in ["SELECT ?n", "SELECT DISTINCT ?n", "ASK"] {
                let q =
                    format!("{PFX} {form} WHERE {{ {prefix} . {{ {left} }} UNION {{ {right} }} }}");
                let ordinary = access_plan(|| general_bag(&g, &q));
                assert!(!ordinary.0.is_empty(), "{q}");
                let before = fired();
                let actual = access_plan(|| bag(&g, &q));
                let enabled = cfg!(all(feature = "dp-planner", not(feature = "yannakakis")));
                // Compare every range in order, including duplicate patterns.
                assert_eq!(actual, ordinary, "{q}");
                assert_eq!(fired() > before, eligible && enabled, "{q}");
            }
        }
    }

    #[test]
    fn filtered_plan_groups_repeated_keys_on_compressed_indexes() {
        let mut ttl = PFX.to_owned();
        for i in 0..64 {
            ttl.push_str(&format!(" ex:s{i} ex:parent ex:k{} .", i % 4));
            ttl.push_str(&format!(" ex:k{} ex:p{i} ex:group .", i % 4));
        }
        for i in 0..1024 {
            ttl.push_str(&format!(" ex:k{i} ex:name \"{i}\" ."));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap().into_compressed();
        for seed in ["?s ex:parent ?k", "?k ?p ex:group"] {
            for (form, rows) in [
                ("SELECT DISTINCT ?k", 3),
                ("SELECT ?k ?name", 48),
                ("ASK", 1),
            ] {
                let q = format!(
                    "{PFX} {form} WHERE {{ {seed} . ?k ex:name ?name FILTER(?k != ex:k0) }}"
                );
                let ordinary = access_plan(|| general_bag(&g, &q));
                assert_eq!(ordinary.0.len(), rows);
                assert_eq!(access_plan(|| assert_declines(&g, &q)), ordinary, "{q}");
            }
        }
    }

    #[test]
    fn filtered_plan_leaves_mixed_keys_in_the_original_prefix() {
        for (owner, hit) in [
            ("ex:a", true),
            ("_:b", true),
            ("\"c\"", true),
            ("ex:d", false),
        ] {
            let g = Graph::load_str(
                &format!(
                    "{PFX} ex:start ex:owner _:b, ex:a, \"c\" ; a ex:A, ex:B .
                    ex:other ex:owner {owner} ; a ex:A ."
                ),
                "turtle",
            )
            .unwrap();
            let q = format!(
                "{PFX} ASK {{ ex:start ex:owner ?key .
                {{ ?s ex:owner ?key ; a ex:A FILTER(?s != ex:start) }} UNION
                {{ ?s ex:owner ?key ; a ex:B FILTER(?s != ex:start) }} }}"
            );
            let ordinary = access_plan(|| general_bag(&g, &q));
            assert_eq!(!ordinary.0.is_empty(), hit);
            assert_eq!(access_plan(|| assert_declines(&g, &q)), ordinary, "{owner}");
        }
    }

    #[test]
    fn mixed_ask_decline_keeps_a_leading_iri_bound() {
        let mut docs = String::new();
        // Each bound range drives an ordered bind join, so neither arm
        // uses a filtered probe. Only the topic arm can have a witness.
        for i in 0..64 {
            docs.push_str(&format!(
                " ex:d{i} ex:topic ex:t{t} ; ex:tag ex:t{t} . ex:me ex:wrote ex:d{i} .",
                t = i / 2
            ));
        }
        let topic = "?d ex:topic ?t . ?a ex:wrote ?d FILTER(?a != ex:me)";
        let tag = "?d ex:tag ?t . ?a ex:wrote ?d FILTER(?a != ex:me)";
        for (keys, witness) in [
            ("ex:t0, 10", "ex:t0"),
            ("ex:t0, 10", "10"),
            ("ex:t0, 10", "ex:t1"),
            ("_:b, ex:t0", "ex:t0"),
        ] {
            let data = format!(
                "{PFX} ex:me ex:category {keys} . {docs} ex:other ex:wrote ex:x . ex:x ex:topic {witness} ."
            );
            let g = Graph::load_str(&data, "turtle").unwrap();
            for (l, r) in [(topic, tag), (tag, topic)] {
                let q = format!("{PFX} ASK {{ ex:me ex:category ?t . {{ {l} }} UNION {{ {r} }} }}");
                let (expected, ordinary) = with_scans(|| general_bag(&g, &q));
                assert_eq!(expected.is_empty(), witness == "ex:t1");
                let (actual, scans) = with_scans(|| assert_declines(&g, &q));
                assert_eq!(actual, expected, "{q} {keys} {witness}");
                assert_eq!(scans, ordinary, "{q}");
                let key = iri_id(&g, "http://ex/t0");
                let bound = scans.iter().filter(|p| p[2] == Some(key)).count();
                if keys == "_:b, ex:t0" {
                    // Deferring the blank node must not promote a later IRI.
                    assert_eq!(bound, 0);
                } else if witness == "ex:t0" {
                    assert_eq!(bound, 2);
                }
            }
        }
    }

    #[test]
    fn mixed_ask_decline_keeps_the_shared_key_for_ordinary_joins() {
        const N: usize = 64;
        let mut ttl = format!(
            "{PFX} ex:start ex:interest ex:rare, \"misc\", ex:popular, 10 ;
                ex:likes ex:popular, 10 . ex:other a ex:Expert ."
        );
        for i in 0..N {
            ttl.push_str(&format!(
                " ex:x{i} ex:topic ex:popular . ex:s{i} ex:topic ex:t{i} . ex:e{i} a ex:Expert ."
            ));
        }
        let topic = "?x ex:topic ?k . ?y ex:topic ?k . ?y a ex:Expert FILTER(?x != ?y)";
        let category = "?y ex:category ?k ; a ex:Expert FILTER(?y != ex:start)";
        // With no category predicate both arms decline. A category miss
        // alone cannot rule out the IRI whose topic arm declined.
        for (suffix, extra, hit) in [
            ("", "", false),
            ("", " ex:x0 ex:category ex:popular .", false),
            ("", " ex:x0 a ex:Expert . ex:s0 ex:category ex:rare .", true),
            ("", " ex:other ex:category \"misc\" .", true),
            // The joined prefix starts with the popular IRI. Binding it
            // separately would disconnect the two topic scans.
            ("; ex:likes ?k", "", false),
            ("; ex:likes ?k", " ex:other ex:category 10 .", true),
        ] {
            let g = Graph::load_str(&format!("{ttl}{extra}"), "turtle").unwrap();
            let check = |(left, right)| {
                let q = format!(
                    "{PFX} ASK {{ ex:start ex:interest ?k {suffix} .
                    {{ {left} }} UNION {{ {right} }} }}"
                );
                let ordinary = access_plan(|| general_bag(&g, &q));
                let expected = &ordinary.0;
                assert_eq!(!expected.is_empty(), hit, "{extra}");
                PEAK_ROWS.set(0);
                let actual = access_plan(|| assert_declines(&g, &q));
                assert_eq!(actual, ordinary, "{q}");
                let peak = PEAK_ROWS.get();
                assert!((1..=2 * N).contains(&peak), "{q} {extra}: peak {peak}");
            };
            #[cfg(feature = "dp-planner")]
            let check = |arms| crate::without_dp_planner(|| check(arms));
            check((topic, category));
            check((category, topic));
        }
    }

    #[cfg(feature = "id-filter-fastpath")]
    #[test]
    fn filtered_triple_terms_compare_by_value() {
        for (object, equal) in [
            ("1", Some(true)),
            ("1.0", Some(true)),
            ("2", Some(false)),
            // Comparing a number with a string is an error for both operators.
            (r#""one""#, None),
        ] {
            let g = Graph::load_str(
                &format!("{PFX} ex:s ex:p <<( ex:x ex:r 1 )>> ; ex:q <<( ex:x ex:r {object} )>> ."),
                "turtle",
            )
            .unwrap();
            for (op, expected) in [("!=", equal == Some(false)), ("=", equal == Some(true))] {
                let body = format!("{{ ?s ex:p ?a ; ex:q ?b FILTER(?a {op} ?b) }}");
                let q = format!("{PFX} SELECT ?s WHERE {body}");
                let rows = assert_declines(&g, &q);
                let want = if expected {
                    vec![vec!["?s=<http://ex/s>"]]
                } else {
                    vec![]
                };
                assert_eq!(rows, want, "{object}: {q}");
                assert_eq!(bag(&g, &format!("{q} LIMIT 1")), rows);
                assert_eq!(
                    crate::ask(&g, &format!("{PFX} ASK {body}")).unwrap(),
                    expected
                );
            }
        }
    }

    #[test]
    fn ask_and_limit_use_the_value_join() {
        let matching = load(concat!(
            "<http://ex/a1> <http://ex/creator> <http://ex/p1> .\n",
            "<http://ex/i1> <http://ex/editor> <http://ex/p2> .\n",
            "<http://ex/p1> <http://ex/name> \"Ann\" .\n",
            "<http://ex/p2> <http://ex/name> \"Ann\" .\n",
        ));
        let disjoint = load(concat!(
            "<http://ex/a1> <http://ex/creator> <http://ex/p1> .\n",
            "<http://ex/i1> <http://ex/editor> <http://ex/p2> .\n",
            "<http://ex/p1> <http://ex/name> \"Ann\" .\n",
            "<http://ex/p2> <http://ex/name> \"Bob\" .\n",
        ));
        let body = "?a ex:creator ?p1 . ?i ex:editor ?p2 . ?p1 ex:name ?n1 . ?p2 ex:name ?n2 FILTER(?n1 = ?n2)";
        for g in [&matching, &disjoint] {
            assert_on_off_equal(g, &format!("{PFX} ASK {{ {body} }}"));
            assert_on_off_equal(g, &format!("{PFX} SELECT ?n1 WHERE {{ {body} }} LIMIT 1"));
        }
        assert_eq!(query(&matching, &format!("{PFX} ASK {{ {body} }}")).unwrap().rows.len(), 1);
        assert!(query(&disjoint, &format!("{PFX} ASK {{ {body} }}")).unwrap().rows.is_empty());
    }

    // ---- direct unit coverage of the helpers ----
    #[test]
    fn key_of_classifies_term_classes() {
        let g = load(concat!(
            "<http://ex/s> <http://ex/p> \"01\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/s> <http://ex/p> \"1.0\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n",
            "<http://ex/s> <http://ex/p> \"-0.0\"^^<http://www.w3.org/2001/XMLSchema#double> .\n",
            "<http://ex/s> <http://ex/p> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/s> <http://ex/p> \"str\" .\n",
            "<http://ex/s> <http://ex/p> \"tag\"@EN .\n",
            "<http://ex/s> <http://ex/p> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
            "<http://ex/s> <http://ex/p> \"1\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
            "<http://ex/s> <http://ex/p> \"2020-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n",
            "<http://ex/s> <http://ex/p> \" 7\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/s> <http://ex/p> \"u\"^^<http://ex/unknownDt> .\n",
        ));
        let id_of = |needle: &str| -> Id {
            (1..=g.dict().len() as Id)
                .find(|&i| format!("{}", g.dict().term(i)).contains(needle))
                .unwrap_or_else(|| panic!("term containing {} not interned", needle))
        };
        // Same numeric VALUE, three datatypes/lexicals -> one key (the "01"/"1.0" pair).
        assert_eq!(key_of(&g, id_of("\"01\"")), key_of(&g, id_of("\"1.0\"")));
        // -0.0 folds into +0.0. Small integers like "0" are INLINE ids (never in the
        // dictionary): `numeric_value` decodes them directly, and the keys agree.
        assert_eq!(key_of(&g, id_of("-0.0")), key_of(&g, dict::INLINE_BASE));
        // Strings key by value, language-tagged by (lowercased tag, value).
        let string = id_of("\"str\"");
        assert_eq!(key_of(&g, string), JKey::Term(string));
        assert_eq!(
            key_of(&g, id_of("\"tag\"")),
            literal_key(NO_ID, "tag", "", Some("en"))
        );
        // Well-formed booleans key by value: "true" and "1" agree.
        assert_eq!(key_of(&g, id_of("\"true\"")), JKey::Bool(true));
        assert_eq!(key_of(&g, id_of("\"1\"^^<http://www.w3.org/2001/XMLSchema#boolean>")), JKey::Bool(true));
        assert!(matches!(
            key_of(&g, id_of("2020-01-01T00:00:00Z")),
            JKey::Temporal(_)
        ));
        // Raw padding is invalid. The exact fallback differs from the
        // ordinary numeric key; term identity remains available through Hard.
        assert_eq!(key_of(&g, id_of("\" 7\"")), JKey::Hard);
        assert_eq!(key_of(&g, dict::INLINE_BASE + 7), JKey::Num(7.0f64.to_bits()));
        assert_ne!(key_of(&g, id_of("\" 7\"")), key_of(&g, dict::INLINE_BASE + 7));
        // Unknown datatype: identity key. IRIs: identity key.
        let uid = id_of("unknownDt");
        assert_eq!(key_of(&g, uid), JKey::Term(uid));
        let iri = id_of("http://ex/p");
        assert_eq!(key_of(&g, iri), JKey::Term(iri));
        // Unbound / local-vocab ids are Hard.
        assert_eq!(key_of(&g, NO_ID), JKey::Hard);
        assert_eq!(key_of(&g, LOCAL_BASE), JKey::Hard);
    }

    #[test]
    fn expr_total_whitelist() {
        let v = |n: &str| Expression::Variable(Variable::new(n).unwrap());
        let eq = Expression::Equal(Box::new(v("a")), Box::new(v("b")));
        assert!(expr_total(&eq));
        assert!(expr_total(&Expression::And(
            Box::new(eq.clone()),
            Box::new(Expression::Bound(Variable::new("c").unwrap()))
        )));
        // Any function call is out (row-nondeterminism / evaluation errors).
        assert!(!expr_total(&Expression::FunctionCall(spargebra::algebra::Function::Str, vec![v("a")])));
        assert!(!expr_total(&Expression::Not(Box::new(Expression::FunctionCall(
            spargebra::algebra::Function::Rand,
            vec![]
        )))));
    }

    #[test]
    fn pattern_components_split_and_merge() {
        let parse = |q: &str| -> Vec<TriplePattern> {
            let query = spargebra::SparqlParser::new().parse_query(q).unwrap();
            let spargebra::Query::Select { pattern, .. } = query else { unreachable!() };
            let mut pats = Vec::new();
            let mut filters = Vec::new();
            flatten_conjunction(&pattern_inner(&pattern), &mut pats, &mut filters);
            pats
        };
        fn pattern_inner(p: &GraphPattern) -> GraphPattern {
            match p {
                GraphPattern::Project { inner, .. } => pattern_inner(inner),
                other => other.clone(),
            }
        }
        // Chain: a-b, b-c share variables -> one component.
        let pats = parse("SELECT * WHERE { ?a <http://ex/p> ?b . ?b <http://ex/q> ?c }");
        let (labels, k) = pattern_components(&pats, |_| false);
        assert_eq!((labels, k), (vec![0, 0], 1));
        // Disjoint pairs -> two components.
        let pats = parse("SELECT * WHERE { ?a <http://ex/p> ?b . ?c <http://ex/q> ?d }");
        let (labels, k) = pattern_components(&pats, |_| false);
        assert_eq!((labels, k), (vec![0, 1], 2));
    }

    #[test]
    fn top_conjuncts_and_var_eq_extraction() {
        let v = |n: &str| Expression::Variable(Variable::new(n).unwrap());
        let eq = |a: &str, b: &str| Expression::Equal(Box::new(v(a)), Box::new(v(b)));
        let e = Expression::And(
            Box::new(Expression::And(Box::new(eq("a", "b")), Box::new(v("c")))),
            Box::new(eq("d", "e")),
        );
        let cs = top_conjuncts(&e);
        assert_eq!(cs.len(), 3);
        assert!(as_var_eq(cs[0]).is_some());
        assert!(as_var_eq(cs[1]).is_none());
        assert!(as_var_eq(cs[2]).is_some());
        // Self-equality and non-variable operands are not join edges.
        assert!(as_var_eq(&eq("a", "a")).is_none());
        let lit = Expression::Equal(Box::new(v("a")), Box::new(Expression::Literal(oxrdf::Literal::new_simple_literal("x"))));
        assert!(as_var_eq(&lit).is_none());
    }

    #[test]
    fn expr_vars_collects_bound_and_nested() {
        let v = |n: &str| Expression::Variable(Variable::new(n).unwrap());
        let e = Expression::And(
            Box::new(Expression::Bound(Variable::new("a").unwrap())),
            Box::new(Expression::In(Box::new(v("b")), vec![v("c")])),
        );
        let mut vs = FxHashSet::default();
        expr_vars(&e, &mut vs);
        let mut names: Vec<&str> = vs.iter().map(|x| x.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["a", "b", "c"]);
    }
}
