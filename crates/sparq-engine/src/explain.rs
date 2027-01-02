//! T22 query-plan introspection: `EXPLAIN` / `EXPLAIN ANALYZE`.
//!
//! [`explain`] is a **planning-only dry run**: it parses the query to algebra
//! (spargebra), renders the operator tree, and for every conjunctive (BGP)
//! subtree REPLAYS the executor's planning decisions — the greedy GOO join
//! ordering with its cardinality estimates (`exec::goo_seed` / `exec::goo_pick`
//! / `exec::record_pattern_ndv`, the *same* functions the executor calls), the
//! binary-vs-worst-case-optimal dispatch (`exec::bgp_uses_binary`), the sargable
//! filter pushdown split (`exec::split_sargable`) and per-pattern index-range
//! estimates. A direct literal lookup replays each bound scan. If finding
//! candidate IDs requires enumerating object runs, the dry run labels the
//! fallback plan and ANALYZE records the actual probes. Planning reads only
//! dictionary entries and index-range bounds.
//!
//! One honest caveat, stated in the output header: the executor picks the
//! *physical* join strategy (bind/merge/hash/cross) per step partly from the
//! ACTUAL intermediate row count at that point; the dry run predicts that choice
//! from the same cardinality estimates the ordering uses. The predicted scan
//! sort order replicates the store's permutation choice over the public
//! [`sparq_core::store::BUILT`] set (differentially tested below against the
//! store's real choice).
//!
//! [`explain_analyze`] EXECUTES the query (SELECT/ASK) with the thread-local
//! operator trace installed (`exec::trace`): every `eval_graph_pattern`
//! operator entry records its output row count and wall time, reported as a
//! tree after the plan. On `wasm32` wall times read 0 (no monotonic clock);
//! row counts remain exact.

use std::borrow::Cow;
use std::fmt::Write as _;

use oxrdf::Variable;
use rustc_hash::FxHashMap;
use sparq_core::store::{Pattern as IdPattern, Perm, BUILT};
use sparq_core::Graph;
use spargebra::algebra::{Expression, GraphPattern};
use spargebra::term::{NamedNodePattern, TriplePattern};
use spargebra::Query;

use crate::exec::{self, Prepared, ScanCmp};
use crate::QueryBudget;

/// Renders the query's algebra and the physical plan the engine would choose —
/// join order with cardinality estimates, per-step join strategy, pushed-down
/// filters — WITHOUT executing the query (a planning-only dry run; see the
/// module docs for the one runtime-dependent caveat).
pub fn explain(graph: &Graph, sparql: &str) -> Result<String, String> {
    let prepared = crate::PreparedQuery::parse(sparql)?;
    explain_query(graph, prepared.query())
}

pub(crate) fn explain_query(graph: &Graph, q: &Query) -> Result<String, String> {
    let active = crate::active_dataset(graph, q)?;
    let graph = active.as_deref().unwrap_or(graph);
    let _view_scope = crate::view_scope(&active);
    let _query_base = exec::set_query_base(q.base_iri().map(|b| b.as_str()));
    let (form, pattern) = query_form_pattern(q);
    let mut out = String::new();
    let _ = writeln!(out, "EXPLAIN ({form}) — planning-only dry run; nothing is executed.");
    let _ = writeln!(
        out,
        "Cardinalities are index-range estimates; join strategies marked (predicted) depend on actual row counts at run time."
    );
    let _ = writeln!(out, "Plan:");
    let ask = matches!(q, Query::Ask { .. });
    render_pattern(PlanGraphs::new(graph, &pattern, ask), &pattern, &mut out, 1, ask.then_some(1))?;
    Ok(out)
}

/// [`explain`] + actual execution (SELECT and ASK): appends a per-operator
/// execution trace — output rows and wall time per operator — plus totals.
pub fn explain_analyze(graph: &Graph, sparql: &str) -> Result<String, String> {
    explain_analyze_with_budget(graph, sparql, &QueryBudget::unlimited())
}

/// [`explain_analyze`] under a cooperative [`QueryBudget`] (deadline / max rows).
pub fn explain_analyze_with_budget(graph: &Graph, sparql: &str, budget: &QueryBudget) -> Result<String, String> {
    let prepared = crate::PreparedQuery::parse(sparql)?;
    let q = prepared.query_for_budget(budget);
    let active = crate::active_dataset(graph, q)?;
    let graph = active.as_deref().unwrap_or(graph);
    let _view_scope = crate::view_scope(&active);
    let _query_base = exec::set_query_base(q.base_iri().map(|b| b.as_str()));
    let (form, pattern) = query_form_pattern(q);
    if !matches!(q, Query::Select { .. } | Query::Ask { .. }) {
        return Err("EXPLAIN ANALYZE supports SELECT and ASK queries only (use EXPLAIN for CONSTRUCT/DESCRIBE)".into());
    }

    let semantics = prepared.resolve_ebv_semantics(budget.ebv_semantics)?;
    let render = || {
        // The plan of a LIMIT depends on whether ANALYZE runs it in full.
        let _tguard = exec::trace::install();
        let mut out = String::new();
        let _ = writeln!(out, "EXPLAIN ANALYZE ({form}) — plan below, then the per-operator execution trace.");
        let _ = writeln!(out, "Plan:");
        let ask = matches!(q, Query::Ask { .. });
        let cap = join_cap(&pattern, ask.then_some(1));
        render_pattern(PlanGraphs::new(graph, &pattern, ask), &pattern, &mut out, 1, cap)?;
        Ok::<_, String>(out)
    };
    // Replay budget-dependent declines without charging planning to execution.
    let repeatable = exec::budget::repeatable(budget, q);
    let mut plan = Some(exec::budget::with_query_budget(budget, semantics, repeatable, render)?);
    // Execute under the budget with the operator trace installed.
    exec::budget::with_query_budget(budget, semantics, repeatable, || {
        let mut out = match plan.take() {
            Some(plan) => plan,
            // That plan exceeded a cap. This attempt runs the ordinary one.
            None => exec::budget::with_budget(budget, render)?,
        };
        let _tguard = exec::trace::install();
        #[cfg(not(target_arch = "wasm32"))]
        let start = std::time::Instant::now();
        let total_rows = match &q {
            Query::Select { pattern, .. } => exec::eval_select(graph, pattern)?.rows.len(),
            Query::Ask { pattern, .. } => usize::from(exec::eval_ask(graph, pattern)?),
            _ => unreachable!(),
        };
        #[cfg(not(target_arch = "wasm32"))]
        let total_nanos = start.elapsed().as_nanos() as u64;
        #[cfg(target_arch = "wasm32")]
        let total_nanos = 0u64;
        let nodes = exec::trace::take();

        let _ = writeln!(out, "Execution trace (operator → output rows, wall time):");
        for (idx, n) in nodes.iter().enumerate() {
            let (label, _) = analyzed_label(n, idx);
            let _ = writeln!(out, "{}{}  rows={}  time={}", indent(n.depth + 1), label, n.rows, fmt_nanos(n.nanos));
        }
        let _ = writeln!(out, "Total: {} result row(s) in {}", total_rows, fmt_nanos(total_nanos));
        Ok(out)
    })
}

pub(crate) fn analyzed_label(node: &exec::trace::Node, _idx: usize) -> (Cow<'_, str>, bool) {
    #[cfg(feature = "value-join")]
    {
        let join = exec::join_trace(_idx);
        if join.leading || join.stopped {
            let mut label = node.label.clone();
            if join.leading {
                label.push_str(" (joined leading blocks first)");
            }
            if join.stopped {
                let _ = write!(label, " (stopped at cap {})", node.rows);
            }
            return (Cow::Owned(label), join.stopped);
        }
    }
    (Cow::Borrowed(&node.label), false)
}

pub(crate) fn query_form_pattern(q: &Query) -> (&'static str, Cow<'_, GraphPattern>) {
    match q {
        Query::Select { pattern, .. } => ("SELECT", Cow::Borrowed(pattern)),
        Query::Ask { pattern, .. } => ("ASK", exec::ask_plan(pattern)),
        Query::Construct { pattern, .. } => ("CONSTRUCT", Cow::Borrowed(pattern)),
        Query::Describe { pattern, .. } => ("DESCRIBE", Cow::Borrowed(pattern)),
    }
}

/// Nested GRAPH changes the active dictionary but keeps the query dataset.
/// A variable graph has no single dictionary or estimate until execution.
#[derive(Clone, Copy)]
pub(crate) struct PlanGraphs<'a> {
    dataset: &'a Graph,
    pub(crate) active: Option<&'a Graph>,
    #[cfg(not(target_arch = "wasm32"))]
    path_groups: bool,
}

impl<'a> PlanGraphs<'a> {
    pub(crate) fn new(dataset: &'a Graph, _pattern: &GraphPattern, _ask: bool) -> Self {
        Self {
            dataset,
            active: Some(dataset),
            #[cfg(not(target_arch = "wasm32"))]
            // Only ASK skips the projection check. CONSTRUCT and DESCRIBE
            // evaluate their WHERE clause through the SELECT entry point.
            path_groups: (_ask || exec::path_group::projected(_pattern))
                && exec::path_group::enabled(_pattern),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn path_plan<'p>(
        self, p: &'p GraphPattern, capped: bool,
    ) -> Option<exec::path_group::Plan<'p>> {
        if !self.path_groups {
            return None;
        }
        exec::path_group::preview(self.active?, p, capped)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn path_probe(self, p: &GraphPattern, capped: bool) -> Option<&'static str> {
        let GraphPattern::Join { left, right } = p else { return None };
        (capped && self.path_groups && self.active.is_some()
            && exec::path_group::can_plan()
            && exec::is_conjunctive(left)
            && matches!(right.as_ref(), GraphPattern::Path { .. }))
            .then_some("Join (capped left first, path may use its keys)")
    }

    /// The graph of `GRAPH ?g` supplies the estimates only at execution.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn path_deferred(self, p: &GraphPattern) -> Option<&'static str> {
        (self.path_groups
            && self.active.is_none()
            && matches!(p, GraphPattern::Join { .. })
            && exec::path_group::joins_path(p))
            .then_some("Join (graph-specific plan deferred until execution)")
    }

    pub(crate) fn with_graph<T>(
        self,
        name: &NamedNodePattern,
        render: impl FnOnce(PlanGraphs<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let _scope = exec::view::enter_graph();
        let dataset = self.dataset;
        let empty;
        let active = match name {
            NamedNodePattern::Variable(_) => None,
            NamedNodePattern::NamedNode(n) => {
                let target = oxrdf::Term::NamedNode(n.clone());
                Some(match exec::view::named_graph(dataset, &target)? {
                    Some(sub) => sub,
                    None => {
                        empty = Graph::new();
                        &empty
                    }
                })
            }
        };
        render(PlanGraphs { active, ..self })
    }
}

fn indent(depth: usize) -> String {
    "  ".repeat(depth)
}

fn fmt_nanos(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2}s", n as f64 / 1e9)
    } else if n >= 1_000_000 {
        format!("{:.2}ms", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.1}µs", n as f64 / 1e3)
    } else {
        format!("{n}ns")
    }
}

/// Estimates rendered as integers (they are products of integer range sizes and
/// selectivities — fractional precision is noise).
fn fmt_est(card: f64) -> String {
    format!("{:.0}", card.max(0.0).round())
}

// ---- Algebra tree rendering ----------------------------------------------------

fn join_cap(_inner: &GraphPattern, cap: Option<usize>) -> Option<usize> {
    #[cfg(feature = "value-join")]
    if cap.is_some() && exec::full_value_join(_inner) {
        return None;
    }
    cap
}

/// Inputs evaluated through `try_capped` bypass literal seeding. Follow the
/// cap through transparent modifiers and UNION, and only down the left side
/// of a join. Operators requiring all rows end the capped path.
pub(crate) fn capped_inputs(
    p: &GraphPattern,
    cap: Option<usize>,
) -> (Option<usize>, Option<usize>) {
    use GraphPattern::*;
    match p {
        Slice {
            inner,
            start,
            length,
        } => (
            join_cap(inner, length.and_then(|n| start.checked_add(n))),
            None,
        ),
        Project { .. } | Reduced { .. } | Extend { .. } | Join { .. } | LeftJoin { .. } => {
            (cap, None)
        }
        Union { .. } => (cap, cap),
        _ => (None, None),
    }
}

/// Renders an operator subtree. Conjunctive subtrees (BGP / Join-of-BGPs /
/// flattenable FILTERs — exactly the shapes `eval_graph_pattern` routes to the
/// BGP planner) are rendered as one planned BGP node; everything else mirrors
/// the evaluator's operator dispatch.
fn render_pattern(graphs: PlanGraphs<'_>, p: &GraphPattern, out: &mut String, d: usize, cap: Option<usize>) -> Result<(), String> {
    if exec::is_conjunctive(p) {
        let Some(graph) = graphs.active else {
            let _ = writeln!(out, "{}BGP (graph-specific scans deferred until execution) {p}", indent(d));
            return Ok(());
        };
        return render_conjunctive(graph, p, out, d, cap);
    }
    let (first, second) = capped_inputs(p, cap);
    let mut line = |s: String| {
        let _ = writeln!(out, "{}{}", indent(d), s);
    };
    match p {
        GraphPattern::Bgp { .. } => unreachable!("Bgp is conjunctive"),
        GraphPattern::Filter { expr, inner } => {
            #[cfg(feature = "spatial-join")]
            if let Some(graph) = graphs.active {
                if render_below_binds(graph, expr, inner, out, d)? {
                    return Ok(());
                }
            }
            let _ = writeln!(out, "{}Filter {expr}", indent(d));
            render_pattern(graphs, inner, out, d + 1, first)
        }
        GraphPattern::Join { left, right } => {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(plan) = graphs.path_plan(p, cap.is_some()) {
                line(format!("{} (predicted)", plan.label()));
                for (operand, bound) in plan.operands() {
                    if let (true, GraphPattern::Path { subject, path, object }) = (bound, operand) {
                        let _ = writeln!(out, "{}PropertyPath {subject} {path} {object} (bound)", indent(d + 1));
                    } else {
                        render_pattern(graphs, operand, out, d + 1, None)?;
                    }
                }
                return Ok(());
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let (Some(label), GraphPattern::Path { subject, path, object }) =
                (graphs.path_probe(p, cap.is_some()), right.as_ref())
            {
                line(label.into());
                render_pattern(graphs, left, out, d + 1, first)?;
                let _ = writeln!(out, "{}PropertyPath {subject} {path} {object}", indent(d + 1));
                return Ok(());
            }
            let label = "Join (hash/merge on shared variables; compatibility join if optional vars overlap)";
            #[cfg(not(target_arch = "wasm32"))]
            let label = graphs.path_deferred(p).unwrap_or(label);
            line(label.into());
            render_pattern(graphs, left, out, d + 1, first)?;
            render_pattern(graphs, right, out, d + 1, second)
        }
        GraphPattern::LeftJoin { left, right, expression } => {
            match expression {
                Some(e) => line(format!("LeftJoin / OPTIONAL (filter: {e})")),
                None => line("LeftJoin / OPTIONAL".into()),
            }
            render_pattern(graphs, left, out, d + 1, first)?;
            render_pattern(graphs, right, out, d + 1, second)
        }
        GraphPattern::Union { left, right } => {
            line("Union".into());
            render_pattern(graphs, left, out, d + 1, first)?;
            render_pattern(graphs, right, out, d + 1, second)
        }
        GraphPattern::Extend { inner, variable, expression } => {
            line(format!("Extend / BIND(?{} := {expression})", variable.as_str()));
            render_pattern(graphs, inner, out, d + 1, first)
        }
        GraphPattern::Minus { left, right } => {
            line("Minus".into());
            render_pattern(graphs, left, out, d + 1, first)?;
            render_pattern(graphs, right, out, d + 1, second)
        }
        GraphPattern::Values { variables, bindings } => {
            line(format!(
                "Values ({} row(s) over {})",
                bindings.len(),
                variables.iter().map(|v| format!("?{}", v.as_str())).collect::<Vec<_>>().join(", ")
            ));
            Ok(())
        }
        GraphPattern::Path { subject, path, object } => {
            line(format!("PropertyPath {subject} {path} {object} (materialised pair relation)"));
            Ok(())
        }
        GraphPattern::Graph { name, inner } => {
            line(format!("Graph {name}"));
            graphs.with_graph(name, |sub| render_pattern(sub, inner, out, d + 1, first))
        }
        GraphPattern::Project { inner, variables } => {
            line(format!(
                "Project {}",
                variables.iter().map(|v| format!("?{}", v.as_str())).collect::<Vec<_>>().join(", ")
            ));
            render_pattern(graphs, inner, out, d + 1, first)
        }
        GraphPattern::Distinct { inner } => {
            line("Distinct".into());
            render_pattern(graphs, inner, out, d + 1, first)
        }
        GraphPattern::Reduced { inner } => {
            line("Reduced".into());
            render_pattern(graphs, inner, out, d + 1, first)
        }
        GraphPattern::Slice { inner, start, length } => {
            line(format!(
                "Slice (offset {start}{})",
                length.map(|l| format!(", limit {l}")).unwrap_or_default()
            ));
            render_pattern(graphs, inner, out, d + 1, first)
        }
        GraphPattern::OrderBy { inner, expression } => {
            line(format!("OrderBy ({} key(s))", expression.len()));
            render_pattern(graphs, inner, out, d + 1, first)
        }
        GraphPattern::Group { inner, variables, aggregates } => {
            line(format!(
                "Group (by {}; {} aggregate(s))",
                if variables.is_empty() {
                    "<all>".to_string()
                } else {
                    variables.iter().map(|v| format!("?{}", v.as_str())).collect::<Vec<_>>().join(", ")
                },
                aggregates.len()
            ));
            render_pattern(graphs, inner, out, d + 1, first)
        }
        other => {
            line(format!("{other:?}"));
            Ok(())
        }
    }
}

#[cfg(feature = "spatial-join")]
fn render_spatial_join(
    graph: &Graph,
    patterns: &[TriplePattern],
    filters: &[Expression],
    out: &mut String,
    d: usize,
) -> Result<bool, String> {
    let Some(index) = exec::spatial::active() else {
        return Ok(false);
    };
    let Some(plan) = exec::spatial_join::plan(graph, index.as_ref(), patterns, filters) else {
        return Ok(false);
    };
    let _ = writeln!(out, "{}BGP [{}]", indent(d), plan.label());
    for group in plan.groups {
        render_flat(graph, &group.patterns, &group.filters, out, d + 1, false)?;
    }
    for f in plan.residual {
        let _ = writeln!(out, "{}post-join Filter {f}", indent(d + 1));
    }
    Ok(true)
}

/// The join runs below the group's BINDs, with the filters that don't read them.
#[cfg(feature = "spatial-join")]
fn render_below_binds(
    graph: &Graph,
    expr: &Expression,
    inner: &GraphPattern,
    out: &mut String,
    d: usize,
) -> Result<bool, String> {
    let Some(index) = exec::spatial::active() else {
        return Ok(false);
    };
    let Some(below) = exec::spatial_join::below_binds(expr, inner, index.as_ref()) else {
        return Ok(false);
    };
    let depth = d + usize::from(!below.rest.is_empty()) + below.binds.len();
    let mut join = String::new();
    if !render_spatial_join(graph, &below.patterns, &below.filters, &mut join, depth)? {
        return Ok(false);
    }
    let mut d = d;
    if !below.rest.is_empty() {
        let rest: Vec<_> = below.rest.iter().map(ToString::to_string).collect();
        let _ = writeln!(out, "{}Filter {}", indent(d), rest.join(" && "));
        d += 1;
    }
    for (variable, expression) in below.binds {
        let _ = writeln!(out, "{}Extend / BIND({variable} := {expression})", indent(d));
        d += 1;
    }
    out.push_str(&join);
    Ok(true)
}

/// Renders a conjunctive subtree as the planned BGP: filter-pushdown split, the
/// binary-vs-WCOJ dispatch, and (for binary plans) the replayed GOO join order
/// with estimates and per-step strategy.
fn render_conjunctive(graph: &Graph, p: &GraphPattern, out: &mut String, d: usize, cap: Option<usize>) -> Result<(), String> {
    let mut patterns: Vec<TriplePattern> = Vec::new();
    let mut filters = Vec::new();
    exec::flatten_conjunction(p, &mut patterns, &mut filters);

    #[cfg(feature = "spatial-join")]
    if render_spatial_join(graph, &patterns, &filters, out, d)? {
        return Ok(());
    }
    #[cfg(feature = "value-join")]
    if let Some(plan) = exec::component_join_plan(&patterns, &filters) {
        let _ = write!(out, "{}BGP [component value join]", indent(d));
        plan.describe_cap(graph, cap, out)?;
        out.push('\n');
        for component in plan.components {
            render_flat(graph, &component.patterns, &component.filters, out, d + 1, false)?;
        }
        for f in plan.residual {
            let _ = writeln!(out, "{}post-join Filter {f}", indent(d + 1));
        }
        return Ok(());
    }
    render_flat(graph, &patterns, &filters, out, d, cap.is_some())
}

fn render_flat(
    graph: &Graph,
    patterns: &[TriplePattern],
    filters: &[Expression],
    out: &mut String,
    d: usize,
    _capped: bool,
) -> Result<(), String> {
    if patterns.is_empty() {
        let _ = writeln!(out, "{}BGP (empty — unit solution)", indent(d));
        for f in filters {
            let _ = writeln!(out, "{}Filter {f}", indent(d));
        }
        return Ok(());
    }

    let prepared = exec::prepare_bgp(graph, patterns)?;
    if prepared.iter().any(|p| p.unsatisfiable) {
        let _ = writeln!(
            out,
            "{}BGP — unsatisfiable: a constant term does not occur in the graph → 0 rows (no scans run)",
            indent(d)
        );
        for (tp, pr) in patterns.iter().zip(&prepared) {
            let _ = writeln!(
                out,
                "{}pattern {tp} (est {} rows{})",
                indent(d + 1),
                pr.est,
                if pr.unsatisfiable { ", absent constant" } else { "" }
            );
        }
        return Ok(());
    }

    if !exec::bgp_uses_binary(patterns) {
        // Cyclic BGP → worst-case-optimal Leapfrog Triejoin; filters apply after.
        let _ = writeln!(
            out,
            "{}BGP [worst-case-optimal join: Leapfrog Triejoin] — cyclic BGP ({} patterns)",
            indent(d),
            patterns.len()
        );
        let prepared_wcoj: Vec<(IdPattern, [Option<Variable>; 3])> =
            prepared.iter().map(|p| (p.id_pat, p.pos_vars.clone())).collect();
        let order = exec::wcoj_global_order(|_| graph.store(), patterns, &prepared_wcoj);
        let _ = writeln!(
            out,
            "{}global variable order: {}",
            indent(d + 1),
            order.iter().map(|v| format!("?{}", v.as_str())).collect::<Vec<_>>().join(", ")
        );
        for (tp, pr) in patterns.iter().zip(&prepared) {
            let _ = writeln!(out, "{}trie {tp} (est {} rows)", indent(d + 1), pr.est);
        }
        for f in filters {
            let _ = writeln!(out, "{}post-join Filter {f}", indent(d + 1));
        }
        return Ok(());
    }

    // Binary plan: split the sargable filters, then replay the GOO loop.
    let (pat_filters, residual) = exec::split_sargable(graph, patterns, filters);
    let _ = writeln!(
        out,
        "{}BGP [binary join plan: greedy GOO ordering] ({} patterns)",
        indent(d),
        patterns.len()
    );

    let fallback = |out: &mut String| {
        render_binary_order(graph, patterns, &prepared, &pat_filters, out, d);
    };
    #[cfg(not(feature = "value-join"))]
    fallback(out);
    #[cfg(feature = "value-join")]
    {
        let plan = if _capped {
            None
        } else {
            exec::literal_seed_plan(graph, patterns, &pat_filters, &residual)?
        };
        let direct = plan.as_ref().and_then(|plan| {
            out.push_str(&indent(d + 1));
            plan.describe(graph, out);
            out.push('\n');
            plan.direct_ids().map(|ids| (plan.var, ids))
        });
        if let Some((var, ids)) = direct {
            for &id in ids {
                let term = graph.dict().term(id);
                let bound = exec::prepare_bgp_seeded(graph, patterns, &[(var, id)])?;
                let scans: Vec<_> = patterns
                    .iter()
                    .zip(&prepared)
                    .map(|(tp, pr)| bound_scan_label(tp, pr, var, &term))
                    .collect();
                render_binary_order(graph, &scans, &bound, &pat_filters, out, d + 1);
            }
        } else {
            fallback(out);
        }
    }
    for f in &residual {
        let _ = writeln!(out, "{}post-join Filter {f}", indent(d + 1));
    }
    Ok(())
}

/// Show every resolved position without substituting a literal in the algebra.
#[cfg(feature = "value-join")]
fn bound_scan_label(
    tp: &TriplePattern,
    pr: &Prepared,
    var: &Variable,
    term: &oxrdf::Term,
) -> String {
    let mut slots = [
        tp.subject.to_string(),
        tp.predicate.to_string(),
        tp.object.to_string(),
    ];
    for (slot, v) in slots.iter_mut().zip(&pr.pos_vars) {
        if v.as_ref() == Some(var) {
            *slot = term.to_string();
        }
    }
    slots.join(" ")
}

fn render_binary_order(
    graph: &Graph,
    patterns: &[impl std::fmt::Display],
    prepared: &[Prepared],
    pat_filters: &[Option<(usize, ScanCmp)>],
    out: &mut String,
    d: usize,
) {
    let pfilter = |i: usize| pat_filters[i];
    let mut cs_ctx = exec::CsCtx::new(prepared);
    let seed = exec::goo_seed(prepared);
    let seed_sort_col = exec::goo_seed_sort(prepared, seed, pfilter(seed).map(|(c, _)| c));
    let mut sorted_by = predicted_sort_var(&prepared[seed], seed_sort_col);
    let mut vars: Vec<Variable> = Vec::new();
    add_vars(&mut vars, &prepared[seed]);
    let mut cur_card = prepared[seed].est as f64;
    let mut var_ndv: FxHashMap<Variable, f64> = FxHashMap::default();
    let mut done = vec![false; prepared.len()];
    done[seed] = true;
    cs_ctx.note_done(seed);
    exec::record_pattern_ndv(graph, prepared, seed, cur_card, &mut var_ndv, &cs_ctx);

    let _ = writeln!(
        out,
        "{}1. scan {}{} (est {} rows{}) [seed: smallest estimate]",
        indent(d + 1),
        patterns[seed],
        filter_note(&prepared[seed], pfilter(seed)),
        prepared[seed].est,
        sorted_note(&sorted_by),
    );

    for step in 2..=prepared.len() {
        let est_rows_before = cur_card.max(0.0).round() as usize;
        let (i, new_card, connected) = exec::goo_pick(graph, prepared, &done, &var_ndv, cur_card, &cs_ctx);
        cur_card = new_card;
        done[i] = true;
        cs_ctx.note_done(i);
        // Fold the joined pattern's ndv estimates exactly as the executor does, so
        // the replayed pick sequence cannot drift from the executed one.
        exec::record_pattern_ndv(graph, prepared, i, cur_card, &mut var_ndv, &cs_ctx);
        let pr = &prepared[i];
        let filt = pfilter(i);

        // Predict the executor's per-step physical strategy (see module docs:
        // the bind-join cutover is decided from the ACTUAL row count at run
        // time; here the same inequality is evaluated on the estimate).
        let connecting: Vec<&Variable> = vars.iter().filter(|v| pr.var_pos(v).is_some()).collect();
        let strategy;
        let mut new_sorted: Option<Variable> = None;
        if connecting.len() == 1
            && exec::distinct_pattern_vars(&pr.pos_vars)
            && est_rows_before.saturating_mul(8) < pr.est
        {
            strategy = format!(
                "bind join (index nested-loop, predicted) on ?{} into {} (est {} rows)",
                connecting[0].as_str(),
                patterns[i],
                pr.est
            );
        } else {
            let merge_var = sorted_by.clone().filter(|sv| pr.var_pos(sv).is_some());
            let scan_sort = filt.map(|(c, _)| c).or_else(|| merge_var.as_ref().and_then(|jv| pr.var_pos(jv)));
            let rhs_sorted = predicted_sort_var(pr, scan_sort);
            if let Some(jv) = merge_var.filter(|jv| rhs_sorted.as_ref() == Some(jv)) {
                strategy = format!(
                    "merge join on ?{} with scan {}{} (est {} rows, sorted by ?{})",
                    jv.as_str(),
                    patterns[i],
                    filter_note(pr, filt),
                    pr.est,
                    jv.as_str()
                );
                new_sorted = Some(jv);
            } else if connected {
                strategy = format!(
                    "hash join on {} with scan {}{} (est {} rows)",
                    connecting.iter().map(|v| format!("?{}", v.as_str())).collect::<Vec<_>>().join(", "),
                    patterns[i],
                    filter_note(pr, filt),
                    pr.est
                );
            } else {
                strategy = format!(
                    "cross product with scan {}{} (est {} rows) [disconnected]",
                    patterns[i],
                    filter_note(pr, filt),
                    pr.est
                );
            }
        }
        sorted_by = new_sorted;
        add_vars(&mut vars, pr);
        let _ = writeln!(out, "{}{step}. {strategy} → est {} rows", indent(d + 1), fmt_est(cur_card));
    }
}

fn add_vars(vars: &mut Vec<Variable>, p: &Prepared) {
    for v in p.pos_vars.iter().flatten() {
        if !vars.contains(v) {
            vars.push(v.clone());
        }
    }
}

fn filter_note(p: &Prepared, filt: Option<(usize, ScanCmp)>) -> String {
    match filt {
        Some((pos, cmp)) => {
            let v = p.pos_vars[pos].as_ref().map(|v| v.as_str()).unwrap_or("?");
            format!(", filter ?{v} {} pushed into scan", cmp.render())
        }
        None => String::new(),
    }
}

fn sorted_note(sorted: &Option<Variable>) -> String {
    match sorted {
        Some(v) => format!(", sorted by ?{}", v.as_str()),
        None => String::new(),
    }
}

// ---- Predicted scan order ------------------------------------------------------

/// The variable a scan's output would be sorted by: replicates the store's
/// permutation choice (`PermSet::choose` / `choose_sorted`) over the public
/// [`BUILT`] permutation set — bound positions must form the permutation's
/// leading prefix; with a requested sort column, prefer the permutation whose
/// first unbound column is that column. Differentially tested below against the
/// store's actual choice.
fn predicted_sort_var(p: &Prepared, sort_col: Option<usize>) -> Option<Variable> {
    let perm = predicted_perm(&p.id_pat, sort_col);
    perm.order().into_iter().find(|&c| p.id_pat[c].is_none()).and_then(|c| p.pos_vars[c].clone())
}

fn predicted_perm(id_pat: &IdPattern, sort_col: Option<usize>) -> Perm {
    let bound = |i: usize| id_pat[i].is_some();
    let total_bound = (0..3).filter(|&i| bound(i)).count();
    let lead_of = |perm: Perm| {
        let order = perm.order();
        let mut lead = 0;
        while lead < 3 && bound(order[lead]) {
            lead += 1;
        }
        lead
    };
    if let Some(sc) = sort_col {
        for &perm in BUILT {
            let lead = lead_of(perm);
            if lead == total_bound && lead < 3 && perm.order()[lead] == sc {
                return perm;
            }
        }
    }
    for &perm in BUILT {
        if lead_of(perm) == total_bound {
            return perm;
        }
    }
    Perm::Spo
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &str = r#"
        @prefix ex: <http://ex/> .
        ex:alice ex:knows ex:bob ; ex:age 30 ; ex:name "Alice" .
        ex:bob   ex:knows ex:carol ; ex:age 25 ; ex:name "Bob" .
        ex:carol ex:age 35 ; ex:name "Carol" .
    "#;

    fn g() -> Graph {
        Graph::load_str(DATA, "turtle").unwrap()
    }

    #[test]
    fn explain_names_join_order_and_strategy() {
        // knows (2 rows) is the seed; age joins on ?b. POS sorts knows by
        // object; a merge join also needs PSO to sort age by subject.
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?a ?b ?age WHERE { ?a ex:knows ?b . ?b ex:age ?age }",
        )
        .unwrap();
        assert!(plan.contains("planning-only"), "{plan}");
        assert!(plan.contains("BGP [binary join plan: greedy GOO ordering] (2 patterns)"), "{plan}");
        // Join order: the smaller knows pattern seeds the plan...
        assert!(plan.contains("1. scan ?a <http://ex/knows> ?b (est 2 rows, sorted by ?b) [seed: smallest estimate]"), "{plan}");
        // ...then join on the shared variable with its estimate. Compact
        // indexes (including wasm) omit PSO, so the join must use hashing.
        if BUILT.contains(&Perm::Pso) {
            assert!(plan.contains("2. merge join on ?b with scan ?b <http://ex/age> ?age (est 3 rows, sorted by ?b)"), "{plan}");
        } else {
            assert!(plan.contains("2. hash join on ?b with scan ?b <http://ex/age> ?age (est 3 rows)"), "{plan}");
        }
    }

    #[test]
    fn explain_shows_filter_pushdown_and_modifiers() {
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?s WHERE { ?s ex:age ?a . ?s ex:knows ?k . FILTER(?a > 28) } ORDER BY ?s LIMIT 5",
        )
        .unwrap();
        assert!(plan.contains("filter ?a > 28 pushed into scan"), "{plan}");
        assert!(plan.contains("Slice (offset 0, limit 5)"), "{plan}");
        assert!(plan.contains("OrderBy (1 key(s))"), "{plan}");
        assert!(plan.contains("Project ?s"), "{plan}");
    }

    #[test]
    fn explain_cyclic_bgp_uses_wcoj() {
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT * WHERE { ?a ex:knows ?b . ?b ex:knows ?c . ?c ex:knows ?a }",
        )
        .unwrap();
        assert!(plan.contains("worst-case-optimal join: Leapfrog Triejoin"), "{plan}");
        assert!(plan.contains("global variable order:"), "{plan}");
    }

    #[test]
    fn explain_predicts_bind_join_on_selective_seed() {
        // 1 'special' triple vs 20 'age' triples: 1·8 < 20 → the executor's
        // index-nested-loop cutover is predicted.
        let mut ttl = String::from("@prefix ex: <http://ex/> .\nex:root ex:special ex:n1 .\n");
        for i in 1..=20 {
            ttl.push_str(&format!("ex:n{i} ex:age {i} .\n"));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let plan = explain(&g, "PREFIX ex: <http://ex/> SELECT * WHERE { ?r ex:special ?k . ?k ex:age ?v }").unwrap();
        assert!(plan.contains("bind join (index nested-loop, predicted) on ?k"), "{plan}");
    }

    #[test]
    fn explain_unsatisfiable_and_optional_and_union() {
        let plan = explain(&g(), "SELECT ?s WHERE { ?s <http://ex/nope> ?o }").unwrap();
        assert!(plan.contains("unsatisfiable"), "{plan}");

        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT * WHERE { ?s ex:age ?a OPTIONAL { ?s ex:knows ?k } }",
        )
        .unwrap();
        assert!(plan.contains("LeftJoin / OPTIONAL"), "{plan}");

        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?x WHERE { { ?x ex:age 30 } UNION { ?x ex:age 25 } }",
        )
        .unwrap();
        assert!(plan.contains("Union"), "{plan}");
    }

    #[test]
    fn explain_construct_and_malformed() {
        let plan = explain(&g(), "PREFIX ex: <http://ex/> CONSTRUCT { ?s ex:q ?o } WHERE { ?s ex:knows ?o }").unwrap();
        assert!(plan.contains("EXPLAIN (CONSTRUCT)"), "{plan}");
        assert!(explain(&g(), "SELECT WHERE {").is_err());
    }

    #[test]
    fn predicted_perm_matches_store_choice() {
        // The dry run's replicated permutation choice must agree with the
        // store's actual `scan_sorted` choice for every bound-mask × sort-col
        // combination (the differential guard against drift).
        let g = g();
        let some_id = g.id_of(&oxrdf::Term::NamedNode(oxrdf::NamedNode::new("http://ex/knows").unwrap())).unwrap();
        let masks: Vec<IdPattern> = vec![
            [None, None, None],
            [Some(some_id), None, None],
            [None, Some(some_id), None],
            [None, None, Some(some_id)],
            [Some(some_id), Some(some_id), None],
            [None, Some(some_id), Some(some_id)],
            [Some(some_id), None, Some(some_id)],
        ];
        for pat in &masks {
            for sort_col in [None, Some(0), Some(1), Some(2)] {
                let predicted = predicted_perm(pat, sort_col);
                let actual = match sort_col {
                    Some(c) => g.store().scan_sorted(pat, c).perm,
                    None => g.store().scan(pat).perm,
                };
                assert_eq!(predicted as usize, actual as usize, "pattern {pat:?} sort {sort_col:?}");
            }
        }
    }

    #[test]
    fn explain_analyze_reports_rows_and_times() {
        let r = explain_analyze(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?a ?b ?age WHERE { ?a ex:knows ?b . ?b ex:age ?age }",
        )
        .unwrap();
        assert!(r.contains("Execution trace"), "{r}");
        assert!(r.contains("BGP [binary GOO] (2 patterns, 0 filters)  rows=2"), "{r}");
        assert!(r.contains("Total: 2 result row(s)"), "{r}");
        // ASK runs too.
        let r = explain_analyze(&g(), "PREFIX ex: <http://ex/> ASK { ?s ex:age ?a }").unwrap();
        assert!(r.contains("Total: 1 result row(s)"), "{r}");
        // CONSTRUCT is explain-only.
        assert!(explain_analyze(&g(), "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }").is_err());
    }

    #[test]
    fn explain_analyze_traces_optional_operators() {
        let r = explain_analyze(
            &g(),
            "PREFIX ex: <http://ex/> SELECT * WHERE { ?s ex:age ?a OPTIONAL { ?s ex:knows ?k } }",
        )
        .unwrap();
        assert!(r.contains("LeftJoin (OPTIONAL)"), "{r}");
        assert!(r.contains("rows=3"), "{r}");
    }

    #[test]
    fn explain_does_not_execute() {
        // A cross-product query whose result would be huge: EXPLAIN must return
        // instantly with a plan (cross product named), proving nothing ran.
        let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
        for i in 0..2000 {
            ttl.push_str(&format!("ex:s{i} ex:p ex:o{i} .\nex:s{i} ex:q ex:r{i} .\n"));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let plan = explain(&g, "PREFIX ex: <http://ex/> SELECT * WHERE { ?a ex:p ?b . ?c ex:q ?d }").unwrap();
        assert!(plan.contains("cross product"), "{plan}");
    }

    // sq-qcnn.35 — direct unit tests for previously uncovered paths.

    /// `fmt_nanos` covers all four scale branches (ns / µs / ms / s).
    /// This function is private so it can only be tested from inside this module.
    #[test]
    fn fmt_nanos_all_scale_branches() {
        // nanoseconds branch: n < 1_000
        assert_eq!(fmt_nanos(0), "0ns");
        assert_eq!(fmt_nanos(999), "999ns");
        // microseconds branch: 1_000 <= n < 1_000_000
        assert_eq!(fmt_nanos(1_000), "1.0\u{00b5}s");
        assert_eq!(fmt_nanos(1_500), "1.5\u{00b5}s");
        // milliseconds branch: 1_000_000 <= n < 1_000_000_000
        assert_eq!(fmt_nanos(1_000_000), "1.00ms");
        assert_eq!(fmt_nanos(2_500_000), "2.50ms");
        // seconds branch: n >= 1_000_000_000
        assert_eq!(fmt_nanos(1_000_000_000), "1.00s");
        assert_eq!(fmt_nanos(2_500_000_000), "2.50s");
    }

    /// `render_pattern` branches not hit by the existing explain tests:
    /// Filter (non-conjunctive EXISTS), Join (non-conjunctive with Values),
    /// LeftJoin with Some(expression), Extend (non-conjunctive inner), Minus,
    /// Values (standalone), Path (property path), Graph, Distinct, Reduced,
    /// Group, and the `other` fallback (SERVICE).
    #[test]
    fn explain_render_pattern_uncovered_arms() {
        // Filter (non-conjunctive): FILTER EXISTS is not filter_scope_ok, so
        // is_conjunctive(Filter(Bgp, EXISTS)) = false → Filter arm fires.
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?s WHERE { ?s ex:age ?a FILTER EXISTS { ?s ex:knows ?o } }",
        )
        .unwrap();
        assert!(plan.contains("Filter"), "{plan}");

        // Join (non-conjunctive): Join(Bgp, Values) is not conjunctive because
        // is_conjunctive(Values) = false → Join arm fires.
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?s WHERE { ?s ex:age ?a . VALUES ?a { 30 35 } }",
        )
        .unwrap();
        assert!(plan.contains("Join"), "{plan}");

        // LeftJoin with Some(expression): OPTIONAL { ... FILTER(...) } creates
        // LeftJoin with an expression argument → Some(e) arm.
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT * WHERE { \
             ?s ex:age ?a OPTIONAL { ?s ex:knows ?k FILTER(?k != ex:carol) } }",
        )
        .unwrap();
        assert!(plan.contains("LeftJoin / OPTIONAL (filter:"), "{plan}");

        // Extend (non-conjunctive): BIND after OPTIONAL creates Extend(LeftJoin, ...) which
        // is_conjunctive(Extend) = is_conjunctive(inner) = is_conjunctive(LeftJoin) = false.
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?s ?copy WHERE { \
             ?s ex:age ?a OPTIONAL { ?s ex:knows ?k } BIND(?a AS ?copy) }",
        )
        .unwrap();
        assert!(plan.contains("Extend"), "{plan}");

        // Minus: MINUS { ... } is non-conjunctive → Minus arm.
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?s WHERE { ?s ex:age ?a MINUS { ?s ex:knows ?k } }",
        )
        .unwrap();
        assert!(plan.contains("Minus"), "{plan}");

        // Values (standalone): SELECT ?x WHERE { VALUES ?x { ... } } →
        // Project(Values{...}) → is_conjunctive(Values) = false → Values arm.
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?x WHERE { VALUES ?x { ex:alice ex:bob } }",
        )
        .unwrap();
        assert!(plan.contains("Values (2 row(s) over ?x)"), "{plan}");

        // PropertyPath: ?s ex:knows+ ?o → Path{..} which is non-conjunctive → Path arm.
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?s ?o WHERE { ?s ex:knows+ ?o }",
        )
        .unwrap();
        assert!(plan.contains("PropertyPath"), "{plan}");

        // Distinct: SELECT DISTINCT generates Distinct wrapper → Distinct arm.
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT DISTINCT ?a WHERE { ?s ex:age ?a }",
        )
        .unwrap();
        assert!(plan.contains("Distinct"), "{plan}");

        // Reduced: SELECT REDUCED generates Reduced wrapper → Reduced arm.
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT REDUCED ?a WHERE { ?s ex:age ?a }",
        )
        .unwrap();
        assert!(plan.contains("Reduced"), "{plan}");

        // Group: GROUP BY generates Group operator → Group arm.
        let plan = explain(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?s (COUNT(*) AS ?c) WHERE { ?s ?p ?o } GROUP BY ?s",
        )
        .unwrap();
        assert!(plan.contains("Group"), "{plan}");

        // `other` fallback: SERVICE clause is not explicitly matched → other arm prints debug.
        let plan = explain(
            &g(),
            "SELECT * WHERE { SERVICE <http://ex/endpoint> { ?s ?p ?o } }",
        )
        .unwrap();
        assert!(plan.contains("Service"), "{plan}");
    }

    /// `render_conjunctive` :: empty-patterns branch — `SELECT * WHERE {}` produces a
    /// `Bgp { patterns: [] }` which is conjunctive; `flatten_conjunction` yields an
    /// empty patterns vec, hitting the `if patterns.is_empty()` arm.
    #[test]
    fn explain_empty_bgp_unit_solution() {
        let plan = explain(&g(), "SELECT * WHERE {}").unwrap();
        assert!(plan.contains("BGP (empty \u{2014} unit solution)"), "{plan}");
    }

    /// `query_form_pattern` :: DESCRIBE arm (the Describe variant).
    #[test]
    fn explain_describe_form() {
        let plan = explain(&g(), "PREFIX ex: <http://ex/> DESCRIBE ex:alice").unwrap();
        assert!(plan.contains("EXPLAIN (DESCRIBE)"), "{plan}");
    }

    /// `Graph` arm in `render_pattern`: a GRAPH clause over a dataset with named graphs.
    #[test]
    fn explain_render_graph_clause() {
        let nq = "<http://ex/a> <http://ex/p> <http://ex/x> <http://ex/g1> .\n";
        let ds = Graph::load_dataset(nq, "nquads").unwrap();
        let plan = explain(&ds, "SELECT ?s WHERE { GRAPH ?g { ?s ?p ?o } }").unwrap();
        assert!(plan.contains("Graph"), "{plan}");
    }

    /// `explain_analyze_with_budget` direct call with a non-unlimited budget.
    /// `explain_analyze` calls it with `unlimited()`, so calling directly with
    /// a `max_rows` budget exercises the same path while confirming the budget
    /// argument flows through correctly.
    #[test]
    fn explain_analyze_with_budget_direct_call() {
        let budget = QueryBudget { max_rows: Some(100), ..QueryBudget::unlimited() };
        let r = explain_analyze_with_budget(
            &g(),
            "PREFIX ex: <http://ex/> SELECT ?s WHERE { ?s ex:age ?a }",
            &budget,
        )
        .unwrap();
        assert!(r.contains("Execution trace"), "{r}");
        assert!(r.contains("Total: 3 result row(s)"), "{r}");
        // Non-SELECT/ASK is rejected even with a budget.
        assert!(explain_analyze_with_budget(
            &g(),
            "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }",
            &QueryBudget::unlimited(),
        )
        .is_err());
    }
}
