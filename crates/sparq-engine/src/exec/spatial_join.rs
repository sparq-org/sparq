//! Join disconnected pattern components through an installed spatial index.
//!
//! Only a mandatory conjunct can exclude a pair. In FILTER, false and an
//! expression error both reject the row. A registered extension's Err becomes
//! that row error. An unregistered call instead aborts the query if reached,
//! so even a plan with no candidate pairs must decline in that case.
//!
//! As with constant windows, the provider must agree with the deterministic
//! geof functions it serves. Check every other conjunct for calls that could
//! abort or observe how often they run. Leave captured bindings, checked
//! operands and proof traces to the ordinary plan. Under these conditions
//! skipping a non-match and moving a local filter cannot change an answer or
//! hide a query error. The original residual filters still judge every pair.

use super::*;
use crate::{SpatialJoinQuery, SpatialJoinRelation, SpatialProvider};
use spargebra::algebra::Function;
use std::sync::Arc;

const PROBE_BATCH: usize = 64;
const HIT_BATCH: usize = 64 * 1024;
const INITIAL_FILTER_BATCH: usize = 1024;

#[derive(Clone, Copy)]
struct Edge<'a> {
    a: &'a Variable,
    b: &'a Variable,
    relation: SpatialJoinRelation<'a>,
}

fn edge(expr: &Expression) -> Option<Edge<'_>> {
    use Expression::{FunctionCall, NamedNode, Variable};
    let (a, b, relation, iri) = match expr {
        FunctionCall(Function::Custom(iri), args) => {
            let [Variable(a), Variable(b)] = args.as_slice() else {
                return None;
            };
            if !implies_common_point(iri.as_str().strip_prefix(GEOF_NS)?) {
                return None;
            }
            (a, b, SpatialJoinRelation::CommonPoint, iri.as_str())
        }
        _ => {
            let (args, radius, _) = distance_bound(expr)?;
            let [Variable(a), Variable(b), NamedNode(unit)] = args else {
                return None;
            };
            let relation = SpatialJoinRelation::DistanceWithin {
                radius,
                unit_iri: unit.as_str(),
            };
            (a, b, relation, GEOF_DISTANCE)
        }
    };
    functions::lookup(iri)?;
    Some(Edge { a, b, relation })
}

pub(crate) struct Plan<'a> {
    pub(crate) groups: Vec<Component>,
    pub(crate) residual: Vec<Expression>,
    edge: Edge<'a>,
    left: usize,
    right: usize,
    indexed: Arc<FxHashSet<Id>>,
    #[cfg(feature = "value-join")]
    value_keys: Vec<Expression>,
}

impl Plan<'_> {
    pub(crate) fn label(&self) -> &'static str {
        #[cfg(feature = "value-join")]
        if !self.value_keys.is_empty() {
            return "component value join";
        }
        "component spatial join (if provider accepts)"
    }
}

pub(crate) fn plan<'a>(
    graph: &Graph,
    index: &dyn SpatialProvider,
    patterns: &[TriplePattern],
    filters: &'a [Expression],
) -> Option<Plan<'a>> {
    if patterns.len() < 2
        || filters.is_empty()
        || !filter_reordering_allowed()
        || patterns.iter().any(has_quoted_triple_term)
    {
        return None;
    }
    let mut edges = Vec::new();
    for conjunct in filters.iter().flat_map(top_conjuncts) {
        if let Some(e) = edge(conjunct) {
            edges.push(e);
        } else if !can_skip_expression(conjunct) {
            return None;
        }
    }
    if edges.is_empty() {
        return None;
    }
    let indexed = index.indexed_ids(std::ptr::from_ref(graph.dict()) as usize)?;
    if indexed.is_empty() {
        return None;
    }
    let layout = component_layout(patterns)?;
    let (edge, left, right) = edges.into_iter().find_map(|e| {
        let l = *layout.var_comp.get(e.a)?;
        let r = *layout.var_comp.get(e.b)?;
        (l != r).then_some((e, l, r))
    })?;

    // The value join can plan the equality keys alone. Recheck the full
    // expressions afterwards, including any compound spatial filters.
    #[cfg(feature = "value-join")]
    let value_keys = {
        let mut keys: Vec<_> = eqjoin::component_equalities(&layout, filters)
            .map(|(f, _, _)| f.clone())
            .collect();
        if !keys.is_empty() && budget::keep_ordinary_plan() {
            keys.clear();
        }
        keys
    };
    #[cfg(feature = "value-join")]
    let mixed = !value_keys.is_empty();
    #[cfg(not(feature = "value-join"))]
    let mixed = false;
    let (groups, residual) = if mixed {
        (layout.split(patterns, &[]).0, filters.to_vec())
    } else {
        layout.split(patterns, filters)
    };
    Some(Plan {
        groups,
        residual,
        edge,
        left,
        right,
        indexed,
        #[cfg(feature = "value-join")]
        value_keys,
    })
}

pub(super) fn try_join(
    graph: &Graph,
    local: &mut LocalVocab,
    patterns: &[TriplePattern],
    filters: &[Expression],
    index: &dyn SpatialProvider,
    capped: Option<(&GraphPattern, usize)>,
) -> Result<Option<Bindings>, String> {
    if !local.correlation.is_empty() || local.substitute_exists_domains {
        return Ok(None);
    }
    let Some(plan) = plan(graph, index, patterns, filters) else {
        return Ok(None);
    };
    if let Some((p, cap)) = capped {
        return eval_operator(graph, p, &[], || {
            if let Some(b) = execute(graph, local, patterns, index, plan, cap)? {
                return Ok(b);
            }
            let prepared = prepare_bgp(graph, patterns)?;
            eval_bgp_binary_capped(graph, local, patterns, filters, cap, prepared)
        })
        .map(Some);
    }
    execute(graph, local, patterns, index, plan, usize::MAX)
}

fn execute(
    graph: &Graph,
    local: &mut LocalVocab,
    patterns: &[TriplePattern],
    index: &dyn SpatialProvider,
    plan: Plan,
    cap: usize,
) -> Result<Option<Bindings>, String> {
    let empty = || Some(Bindings::unsorted(collect_vars(patterns), vec![]));
    if cap == 0 {
        return Ok(empty());
    }
    #[cfg(feature = "value-join")]
    if !plan.value_keys.is_empty() {
        let Some(mut b) = eqjoin::try_eq_component_join(graph, local, patterns, &plan.value_keys)?
        else {
            return Ok(None);
        };
        for filter in &plan.residual {
            apply_filter(graph, local, &mut b, filter)?;
        }
        b.rows.truncate(cap);
        trace::component_join("value");
        return Ok(Some(b));
    }

    // Evaluate small components first. An absent constant can spare every scan.
    let mut order = Vec::new();
    for (i, group) in plan.groups.iter().enumerate() {
        let prepared = prepare_bgp(graph, &group.patterns)?;
        if prepared.iter().any(|p| p.unsatisfiable) {
            return Ok(empty());
        }
        order.push((prepared[goo_seed(&prepared)].est, i));
    }
    order.sort_unstable();
    let mut parts: Vec<_> = plan.groups.iter().map(|_| None).collect();
    for (_, i) in order {
        let group = &plan.groups[i];
        let rows =
            eval_flat_conjunctive(graph, local, &group.patterns, group.filters.clone(), None)?;
        budget::check_with_width(rows.rows.len(), rows.vars.len())?;
        if rows.rows.is_empty() {
            return Ok(empty());
        }
        parts[i] = Some(rows);
    }
    let left = parts[plan.left].take().expect("left component");
    let right = parts[plan.right].take().expect("right component");
    let mut remaining = parts.into_iter().flatten().peekable();
    let pair_vars = left.vars.iter().chain(&right.vars).cloned().collect();
    let (pair_filters, later): (Vec<_>, Vec<_>) = plan
        .residual
        .into_iter()
        .partition(|f| filter_scope_ok(f, &pair_vars));
    let pair_cap = if remaining.peek().is_none() {
        cap
    } else {
        usize::MAX
    };
    let mut out = JoinOutput::new(graph, local, &left, &right, &pair_filters, pair_cap);
    if !probe(index, &plan.indexed, plan.edge, &left, &right, &mut out)? {
        return Ok(None);
    }
    let mut joined = out.finish()?;
    trace::component_join("spatial");
    while let Some(next) = remaining.next() {
        let (filters, cap) = if remaining.peek().is_none() {
            (&later[..], cap)
        } else {
            (&[][..], usize::MAX)
        };
        let mut out = JoinOutput::new(graph, local, &joined, &next, filters, cap);
        'product: for l in &joined.rows {
            for r in &next.rows {
                if out.push(l, r)? {
                    break 'product;
                }
            }
        }
        joined = out.finish()?;
    }
    Ok(Some(joined))
}

/// One posting per distinct indexed geometry, with multiplicity in its row list.
struct Side<'a> {
    all: &'a [Row],
    ids: Vec<Id>,
    rows: FxHashMap<Id, SmallVec<[&'a Row; 1]>>,
    unknown: Vec<&'a Row>,
}

impl<'a> Side<'a> {
    fn new(b: &'a Bindings, col: usize, indexed: &FxHashSet<Id>) -> Result<Self, String> {
        let mut side = Self {
            all: &b.rows,
            ids: Vec::new(),
            rows: FxHashMap::default(),
            unknown: Vec::new(),
        };
        for (i, row) in b.rows.iter().enumerate() {
            if i.is_multiple_of(4096) {
                budget::check(0)?;
            }
            let id = row[col];
            if indexed.contains(&id) {
                side.rows
                    .entry(id)
                    .or_insert_with(|| {
                        side.ids.push(id);
                        SmallVec::new()
                    })
                    .push(row);
            } else {
                side.unknown.push(row);
            }
        }
        Ok(side)
    }
}

/// A decline before the first batch leaves the ordinary plan available. A
/// later decline expands just that batch, without replaying earlier filters.
fn probe(
    index: &dyn SpatialProvider,
    indexed: &FxHashSet<Id>,
    edge: Edge,
    left: &Bindings,
    right: &Bindings,
    out: &mut JoinOutput,
) -> Result<bool, String> {
    let (Some(lc), Some(rc)) = (left.col(edge.a), right.col(edge.b)) else {
        return Ok(false);
    };
    let a = Side::new(left, lc, indexed)?;
    let b = Side::new(right, rc, indexed)?;
    let reverse = a.ids.len() > b.ids.len();
    let (small, large) = if reverse { (b, a) } else { (a, b) };
    if small.ids.is_empty() {
        return Ok(false);
    }
    let query = SpatialJoinQuery {
        dict: out.graph.dict(),
        relation: edge.relation,
        probes: &small.ids,
        targets: &large.ids,
    };
    // The R-tree can return every indexed ID, even outside the target layer.
    // Bound a dense reply to HIT_BATCH IDs or one probe, whichever is larger.
    // A LIMIT can finish on the first hit, so avoid probing ahead there.
    let batch_size = if out.cap == usize::MAX {
        (HIT_BATCH / indexed.len()).clamp(1, PROBE_BATCH)
    } else {
        1
    };
    let mut push = |l: &Row, r: &Row| {
        if reverse {
            out.push(r, l)
        } else {
            out.push(l, r)
        }
    };
    let mut seen = FxHashSet::default();
    for start in (0..query.probes.len()).step_by(batch_size) {
        budget::check(0)?;
        let batch = start..(start + batch_size).min(query.probes.len());
        let hits = index
            .join_candidates(&query, batch.clone())
            .filter(|v| v.len() == batch.len());
        budget::check(0)?;
        if start == 0 && hits.is_none() {
            return Ok(false);
        }
        let ids = &query.probes[batch];
        let mut i = 0;
        while i < ids.len() {
            // Dense probes often have identical hits. Visit each target once
            // for a small group so the exact filter can reuse both operands.
            let mut end = i + 1;
            if let Some(hits) = &hits {
                while end < ids.len() && end - i < 8 && hits[end] == hits[i] {
                    end += 1;
                }
            }
            let probes: SmallVec<[_; 8]> = ids[i..end].iter().map(|id| &small.rows[id]).collect();
            let mut expand = |r: &Row| {
                for rows in &probes {
                    for l in *rows {
                        if push(l, r)? {
                            return Ok(true);
                        }
                    }
                }
                Ok::<_, String>(false)
            };
            if let Some(hits) = &hits {
                seen.clear();
                for target in &hits[i] {
                    if let Some(rows) = large.rows.get(target).filter(|_| seen.insert(*target)) {
                        for r in rows {
                            if expand(r)? {
                                return Ok(true);
                            }
                        }
                    }
                }
                for r in &large.unknown {
                    if expand(r)? {
                        return Ok(true);
                    }
                }
            } else {
                for r in large.all {
                    if expand(r)? {
                        return Ok(true);
                    }
                }
            }
            i = end;
        }
    }
    // Unknown × unknown belongs only here, never in the indexed probe loop.
    for l in small.unknown {
        for r in large.all {
            if push(l, r)? {
                return Ok(true);
            }
        }
    }
    Ok(true)
}

/// Each join charges its cumulative candidates at its output width, including
/// rejected rows. Only survivors and one filter block need to stay in memory.
struct JoinOutput<'a> {
    graph: &'a Graph,
    local: &'a LocalVocab<'a>,
    filters: &'a [Expression],
    cap: usize,
    pending: Bindings,
    kept: Vec<Row>,
    pairs: usize,
    limited: bool,
    filter_batch: usize,
}

impl<'a> JoinOutput<'a> {
    fn new(
        graph: &'a Graph,
        local: &'a LocalVocab<'a>,
        left: &Bindings,
        right: &Bindings,
        filters: &'a [Expression],
        cap: usize,
    ) -> Self {
        let vars = left.vars.iter().chain(&right.vars).cloned().collect();
        Self {
            graph,
            local,
            filters,
            cap,
            pending: Bindings::unsorted(vars, vec![]),
            kept: vec![],
            pairs: 0,
            limited: budget::working_set_limited(),
            filter_batch: INITIAL_FILTER_BATCH,
        }
    }

    /// Return true once enough rows have passed every residual filter.
    fn push(&mut self, left: &Row, right: &Row) -> Result<bool, String> {
        self.pairs = self.pairs.saturating_add(1);
        if self.limited && !budget::fits(self.pairs, self.pending.vars.len()) {
            budget::check_with_width(self.pairs, self.pending.vars.len())?;
        }
        let mut row = left.clone();
        row.extend_from_slice(right);
        self.pending.rows.push(row);
        if self.pending.rows.len() >= self.filter_batch.min(self.cap - self.kept.len()) {
            self.flush()?;
            // Let sustained work reach the parallel FILTER path. Keep short
            // blocks for LIMIT and working-set checks.
            #[cfg(feature = "parallel")]
            if self.cap == usize::MAX && !self.limited {
                self.filter_batch = (2 * self.filter_batch).min(PAR_THRESHOLD.next_power_of_two());
            }
        }
        Ok(self.kept.len() >= self.cap)
    }

    fn flush(&mut self) -> Result<(), String> {
        budget::check_with_width(self.pairs, self.pending.vars.len())?;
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
        Ok(())
    }

    fn finish(mut self) -> Result<Bindings, String> {
        self.flush()?;
        self.pending.rows = self.kept;
        Ok(self.pending)
    }
}

/// The property rewrite places its FILTER immediately above two independent
/// path resolutions. Keep their default-geometry and MINUS rules intact.
pub(super) fn try_paths(
    graph: &Graph,
    local: &mut LocalVocab,
    inner: &GraphPattern,
    expr: &Expression,
    index: &dyn SpatialProvider,
) -> Result<Option<Bindings>, String> {
    use GraphPattern::{Join, Minus, Path, Union};
    let Join { left, right } = inner else {
        return Ok(None);
    };
    let resolution = |p: &GraphPattern| {
        matches!(p, Union { left, right }
            if matches!(left.as_ref(), Path { .. })
                && matches!(right.as_ref(), Minus { left, right }
                    if matches!(left.as_ref(), Path { .. }) && matches!(right.as_ref(), Path { .. })))
    };
    if !local.correlation.is_empty()
        || local.substitute_exists_domains
        || !filter_reordering_allowed()
        || !resolution(left)
        || !resolution(right)
    {
        return Ok(None);
    }
    let Some(edge) = edge(expr) else {
        return Ok(None);
    };
    let lv = in_scope_vars(left);
    let rv = in_scope_vars(right);
    if !lv.contains(edge.a) || !rv.contains(edge.b) || lv.iter().any(|v| rv.contains(v)) {
        return Ok(None);
    }
    let Some(indexed) = index.indexed_ids(std::ptr::from_ref(graph.dict()) as usize) else {
        return Ok(None);
    };
    let l = eval_graph_pattern(graph, local, left)?;
    let r = eval_graph_pattern(graph, local, right)?;
    let mut out = JoinOutput::new(graph, local, &l, &r, std::slice::from_ref(expr), usize::MAX);
    if probe(index, &indexed, edge, &l, &r, &mut out)? {
        trace::component_join("spatial");
        return out.finish().map(Some);
    }
    let mut joined = join_bindings(l, r);
    budget::check_with_width(joined.rows.len(), joined.vars.len())?;
    filter_solutions(graph, local, inner, &mut joined, expr)?;
    Ok(Some(joined))
}
