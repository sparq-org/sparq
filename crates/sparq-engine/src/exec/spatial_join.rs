//! Join disconnected pattern components through an installed spatial index.
//!
//! Only a mandatory conjunct can exclude a pair. In FILTER, false and an
//! expression error both reject the row. A registered extension's Err becomes
//! that row error. An unregistered call instead aborts the query if reached,
//! so even a plan with no candidate pairs must decline in that case.
//!
//! As with constant windows, the provider must agree with the deterministic
//! geof functions it serves. Check every other conjunct for calls that could
//! abort or observe how often they run, including calls with size limits.
//! Leave captured bindings, checked operands and proof traces to the ordinary
//! plan. Default memory limits apply to terms the chosen plan computes.
//! A conjunction passes only when every operand is
//! true, so the same guards let each conjunct run as its inputs arrive.

use super::*;
use crate::{SpatialJoinQuery, SpatialJoinRelation, SpatialProvider};
use spargebra::algebra::Function;
use std::sync::Arc;

const PROBE_BATCH: usize = 64;
const GROUP: usize = 12;
const HIT_BATCH: usize = 64 * 1024;
const INITIAL_FILTER_BATCH: usize = 1024;
#[cfg(feature = "parallel")]
const MAX_FILTER_BATCH: usize = PAR_THRESHOLD.next_power_of_two();
#[cfg(not(feature = "parallel"))]
const MAX_FILTER_BATCH: usize = INITIAL_FILTER_BATCH;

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

// An empty batch checks the relation and dictionary before any scans.
// For distance, two non-point witnesses can also rule out the join before
// we build postings for a large layer.
fn accepts(
    graph: &Graph,
    index: &dyn SpatialProvider,
    edge: Edge,
    probes: &[Id],
    targets: &[Id],
) -> bool {
    let request = SpatialJoinQuery {
        dict: graph.dict(),
        relation: edge.relation,
        probes,
        targets,
    };
    index
        .join_candidates(&request, 0..0)
        .is_some_and(|v| v.is_empty())
}

/// Check the implementation of each additional call, including nested arguments.
fn can_skip(index: &dyn SpatialProvider, call: &Function, args: &[Expression]) -> bool {
    match call {
        Function::Custom(iri) => {
            let iri = iri.as_str();
            // A registered function can return a term exceeding a byte budget.
            budget::max_bytes().is_none()
                && iri.starts_with(GEOF_NS)
                && functions::lookup(iri).is_some_and(|f| index.can_skip_geof(iri, &f))
        }
        // A box miss can discard a whole pair before BIND or FILTER runs.
        // Like eval_function_inner, exempt only a literal REGEX pattern
        // from the computed-pattern bound. REPLACE also limits its output.
        Function::Regex => {
            can_skip_call(call) && matches!(args.get(1), Some(Expression::Literal(_)))
        }
        Function::Replace
        | Function::Concat
        | Function::UCase
        | Function::LCase
        | Function::EncodeForUri => false,
        _ => can_skip_call(call),
    }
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
        } else if !can_skip_expression_if(conjunct, |f, args| can_skip(index, f, args)) {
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
    if !mixed && !accepts(graph, index, edge, &[], &[]) {
        return None;
    }
    let (groups, residual) = if mixed {
        (layout.split(patterns, &[]).0, filters.to_vec())
    } else if budget::working_set_limited() {
        // Moving a local conjunct can change which candidate first
        // satisfies LIMIT and how many rows the query must pay for.
        layout.split(patterns, filters)
    } else {
        let conjuncts: Vec<_> = filters.iter().flat_map(top_conjuncts).cloned().collect();
        layout.split(patterns, &conjuncts)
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
            eval_bgp_binary_capped(graph, local, patterns, filters, cap, prepared, None)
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
    let reorder = product_fits(parts.iter().flatten());
    let left = parts[plan.left].take().expect("left component");
    let right = parts[plan.right].take().expect("right component");
    let mut remaining: Vec<_> = parts.into_iter().rev().flatten().collect();
    let residual = if reorder && !remaining.is_empty() && budget::working_set_limited() {
        plan.residual
            .iter()
            .flat_map(top_conjuncts)
            .cloned()
            .collect()
    } else {
        plan.residual
    };
    let pair_vars = left.vars.iter().chain(&right.vars).cloned().collect();
    let (pair_filters, mut later): (Vec<_>, Vec<_>) = residual
        .into_iter()
        .partition(|f| filter_scope_ok(f, &pair_vars));
    let pair_cap = if remaining.is_empty() {
        cap
    } else {
        usize::MAX
    };
    let mut out = JoinOutput::new(
        graph,
        local,
        &left,
        &right,
        &pair_filters,
        pair_cap,
        reorder,
    );
    let mut joined = if probe(index, &plan.indexed, plan.edge, &left, &right, &mut out)? {
        trace::component_join("spatial");
        out.finish()?
    } else if reorder && !remaining.is_empty() && !later.is_empty() {
        // No pairs emitted. A small third component can eliminate rows
        // before the expensive product.
        later.extend(pair_filters);
        remaining.extend([left, right]);
        remaining.sort_by_key(|part| std::cmp::Reverse(part.rows.len()));
        remaining.pop().unwrap()
    } else {
        out.product(&left, &right)?;
        out.finish()?
    };
    while !remaining.is_empty() {
        let scope = |next: &Bindings| joined.vars.iter().chain(&next.vars).cloned().collect();
        // Prefer a connected component so we can filter the product immediately.
        let next = if !reorder || later.is_empty() {
            remaining.pop().unwrap()
        } else {
            let position = remaining
                .iter()
                .rposition(|part| {
                    let vars = scope(part);
                    later.iter().any(|f| filter_scope_ok(f, &vars))
                })
                .unwrap_or(remaining.len() - 1);
            remaining.remove(position)
        };
        let vars = scope(&next);
        let last = remaining.is_empty();
        let (filters, rest): (Vec<_>, Vec<_>) = later
            .into_iter()
            .partition(|f| last || (reorder && filter_scope_ok(f, &vars)));
        later = rest;
        let mut out = JoinOutput::new(
            graph,
            local,
            &joined,
            &next,
            &filters,
            if last { cap } else { usize::MAX },
            reorder,
        );
        out.product(&joined, &next)?;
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

/// Is it cheaper to check every pair than to group a large layer for the index?
///
/// An exact check mostly reads the layer's geometry and visits the probe's
/// vertices, and both follow the length of the literals. Look at the data
/// alone, never at a clock: the two plans return rows in different orders, so
/// a timed choice could change the order from one run to the next. A wrong
/// estimate costs time, never an answer.
fn checks_are_cheap(
    graph: &Graph,
    indexed: &FxHashSet<Id>,
    (small, sc): (&Bindings, usize),
    (large, lc): (&Bindings, usize),
) -> bool {
    // All in bytes of layer literal read: a check without its geometries, the
    // probe bytes that cost as much as one of them, and the grouping of one
    // layer row. The last leaves room for checks that run on several cores.
    const CHECK: usize = 85;
    const PROBE_BYTES: usize = 60;
    const GROUPING: usize = 256;
    const SAMPLE: usize = 64;
    // The index can't rule out any other value, so it saves no check there.
    let length = |id: Id| {
        let parts = indexed.contains(&id).then(|| graph.dict().term_parts(id));
        match parts {
            Some(sparq_core::dict::TermParts::Lit { value, .. }) => Some(value.len()),
            _ => None,
        }
    };
    let probes = small.rows.iter().filter_map(|row| length(row[sc]));
    let (probes, bytes) = probes.fold((0, 0), |(n, sum), len| (n + 1, sum + len));
    let step = large.rows.len().div_ceil(SAMPLE).max(1);
    let sample = large.rows.iter().step_by(step);
    let rows = sample.len();
    let saved: usize = sample
        .filter_map(|row| length(row[lc]))
        .map(|len| probes * (CHECK + len) + bytes / PROBE_BYTES)
        .sum();
    saved < GROUPING * rows
}

/// False means no rows were emitted. A later decline expands only that
/// batch, without replaying earlier filters.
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
    // Very few cheap checks cost less than building, sorting and validating
    // postings for a large layer. Do not forfeit pruning needed by a budget.
    let (a, b) = (left.rows.len(), right.rows.len());
    let few = a.min(b) <= PROBE_BATCH && a.max(b) >= 16_384 && out.reorder;
    if few {
        let (small, large) = if a <= b {
            ((left, lc), (right, rc))
        } else {
            ((right, rc), (left, lc))
        };
        if checks_are_cheap(out.graph, indexed, small, large) {
            return Ok(false);
        }
    }
    if matches!(edge.relation, SpatialJoinRelation::DistanceWithin { .. }) {
        if let (Some(l), Some(r)) = (left.rows.first(), right.rows.first()) {
            if indexed.contains(&l[lc])
                && indexed.contains(&r[rc])
                && !accepts(out.graph, index, edge, &[l[lc]], &[r[rc]])
            {
                return Ok(false);
            }
        }
    }
    let a = Side::new(left, lc, indexed)?;
    if a.ids.is_empty() {
        return Ok(false);
    }
    let b = Side::new(right, rc, indexed)?;
    let reverse = a.ids.len() > b.ids.len();
    let (small, mut large) = if reverse { (b, a) } else { (a, b) };
    if small.ids.is_empty() {
        return Ok(false);
    }
    large.ids.sort_unstable();
    let query = SpatialJoinQuery {
        dict: out.graph.dict(),
        relation: edge.relation,
        probes: &small.ids,
        targets: &large.ids,
    };
    // Bound a dense reply to HIT_BATCH IDs or one probe, whichever is larger.
    // The density check below holds two replies, every other step one.
    // A LIMIT can finish on the first hit, so avoid probing ahead there.
    let batch_size = if out.cap == usize::MAX {
        (HIT_BATCH / query.targets.len()).clamp(1, PROBE_BATCH)
    } else {
        1
    };
    let mut batches = (0..query.probes.len())
        .step_by(batch_size)
        .map(|start| start..(start + batch_size).min(query.probes.len()));
    let ask = |batch: std::ops::Range<usize>| {
        budget::check(0)?;
        let hits = index
            .join_candidates(&query, batch.clone())
            .filter(|v| v.len() == batch.len());
        budget::check(0)?;
        Ok::<_, String>((batch, hits))
    };
    let first = ask(batches.next().expect("small.ids is not empty"))?;
    let Some(hits) = &first.1 else {
        return Ok(false);
    };
    // With few probes left and no pruning so far, crossing the inputs saves
    // further tree walks. The exact filter still runs. One probe that covers
    // the whole layer says little about the next, so look at two if there are.
    let dense = |hits: &[Vec<Id>]| hits.iter().all(|row| row.len() == query.targets.len());
    let mut second = None;
    if few && out.cap == usize::MAX && dense(hits) {
        if hits.len() == 1 {
            second = batches.next().map(ask).transpose()?;
        }
        match &second {
            Some((_, hits)) if !hits.as_deref().is_some_and(dense) => {}
            _ => return Ok(false),
        }
    }
    let mut push = |l: &Row, r: &Row| {
        if reverse {
            out.push(r, l)
        } else {
            out.push(l, r)
        }
    };
    // A target can occur in several overlapping windows. Keep a bit per
    // probe so we visit it once per small group and the exact filter can
    // reuse both operands. Repeated provider hits set the same bit.
    let mut masks = FxHashMap::<Id, u16>::default();
    let asked = std::iter::once(first).chain(second).map(Ok);
    for reply in asked.chain(batches.map(ask)) {
        let (batch, hits) = reply?;
        let ids = &query.probes[batch];
        for (group, chunk) in ids.chunks(GROUP).enumerate() {
            let probes: SmallVec<[_; GROUP]> = chunk.iter().map(|id| &small.rows[id]).collect();
            let mut expand = |r: &Row, mut mask: u16| {
                while mask != 0 {
                    for l in probes[mask.trailing_zeros() as usize] {
                        if push(l, r)? {
                            return Ok(true);
                        }
                    }
                    mask &= mask - 1;
                }
                Ok::<_, String>(false)
            };
            let all = (1 << chunk.len()) - 1;
            if let Some(hits) = &hits {
                for (bit, row) in hits[group * GROUP..].iter().take(chunk.len()).enumerate() {
                    for &id in row {
                        *masks.entry(id).or_default() |= 1 << bit;
                    }
                }
                for (target, mask) in masks.drain() {
                    if let Some(rows) = large.rows.get(&target) {
                        for r in rows {
                            if expand(r, mask)? {
                                return Ok(true);
                            }
                        }
                    }
                }
                for r in &large.unknown {
                    if expand(r, all)? {
                        return Ok(true);
                    }
                }
            } else {
                for r in large.all {
                    if expand(r, all)? {
                        return Ok(true);
                    }
                }
            }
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

// Changing the order can change how many candidates precede a LIMIT
// match. Keep the charged order unless every intermediate product fits.
fn product_fits<'a>(parts: impl Iterator<Item = &'a Bindings>) -> bool {
    if !budget::working_set_limited() {
        return true;
    }
    let mut rows = 1usize;
    let mut width = 0;
    for part in parts {
        rows = rows.saturating_mul(part.rows.len());
        width += part.vars.len();
    }
    budget::fits(rows, width)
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
    reorder: bool,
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
        reorder: bool,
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
            reorder,
            filter_batch: if cap == usize::MAX {
                MAX_FILTER_BATCH
            } else {
                cap.min(INITIAL_FILTER_BATCH)
            },
        }
    }

    fn product(&mut self, left: &Bindings, right: &Bindings) -> Result<(), String> {
        // Reuse parsed operands across nearby pairs, as in probe().
        // Keep capped products in their original order.
        let group = if self.reorder && self.cap == usize::MAX {
            GROUP
        } else {
            1
        };
        for chunk in left.rows.chunks(group) {
            for r in &right.rows {
                for l in chunk {
                    if self.push(l, r)? {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }

    /// Return true once enough rows have passed every residual filter.
    fn push(&mut self, left: &Row, right: &Row) -> Result<bool, String> {
        let pairs = self.pairs.saturating_add(1);
        if self.limited && !budget::fits(pairs, self.pending.vars.len()) {
            // A pending match may already satisfy LIMIT within this budget.
            if self.cap != usize::MAX {
                self.flush()?;
                if self.kept.len() >= self.cap {
                    return Ok(true);
                }
            }
            budget::check_with_width(pairs, self.pending.vars.len())?;
        }
        self.pairs = pairs;
        let mut row = left.clone();
        row.extend_from_slice(right);
        self.pending.rows.push(row);
        if self.pending.rows.len() >= self.filter_batch {
            self.flush()?;
            // Start LIMIT and ASK with just the requested rows. After a
            // short run of misses skip the serial ramp to the worker size.
            self.filter_batch = if self.filter_batch < INITIAL_FILTER_BATCH {
                (2 * self.filter_batch).min(MAX_FILTER_BATCH)
            } else {
                MAX_FILTER_BATCH
            };
        }
        Ok(self.kept.len() >= self.cap)
    }

    fn flush(&mut self) -> Result<(), String> {
        budget::check_with_width(self.pairs, self.pending.vars.len())?;
        for f in self.filters {
            if self.pending.rows.is_empty() {
                break;
            }
            // The threshold applies to the join, even when a short
            // final block remains. Avoid dispatch for tiny tails.
            #[cfg(feature = "parallel")]
            let parallel_tail =
                self.pairs >= PAR_THRESHOLD && self.pending.rows.len() >= INITIAL_FILTER_BATCH;
            #[cfg(not(feature = "parallel"))]
            let parallel_tail = false;
            apply_filter_block(self.graph, self.local, &mut self.pending, f, parallel_tail)?;
        }
        self.pending.rows.truncate(self.cap - self.kept.len());
        if self.pending.rows.is_empty() {
            return Ok(());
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

/// A group's FILTERs apply after its BINDs, which hides the patterns from
/// [`plan`]. The conjuncts that read no BIND variable can run first. The
/// expressions left above then see fewer rows, so all of them must be skippable.
pub(crate) struct BelowBinds<'a> {
    pub(crate) patterns: Vec<TriplePattern>,
    pub(crate) filters: Vec<Expression>,
    /// Outermost first.
    pub(crate) binds: Vec<(&'a Variable, &'a Expression)>,
    pub(crate) rest: Vec<&'a Expression>,
}

pub(crate) fn below_binds<'a>(
    expr: &'a Expression,
    inner: &'a GraphPattern,
    index: &dyn SpatialProvider,
) -> Option<BelowBinds<'a>> {
    // Even a small BIND result can exhaust the vocabulary's retained-byte
    // allowance. The ordinary plan charges the bindings before filtering.
    if budget::max_bytes().is_some() {
        return None;
    }
    let mut binds = Vec::new();
    let mut base = inner;
    while let GraphPattern::Extend {
        inner,
        variable,
        expression,
    } = base
    {
        binds.push((variable, expression));
        base = inner;
    }
    if binds.is_empty() || !is_conjunctive(base) {
        return None;
    }
    let mut vars = FxHashSet::default();
    collect_pattern_vars(base, &mut vars);
    for (bound, _) in &binds {
        vars.remove(*bound);
    }
    let (first, rest): (Vec<_>, Vec<_>) = top_conjuncts(expr)
        .into_iter()
        .partition(|c| filter_scope_ok(c, &vars));
    let mut above = binds.iter().map(|(_, e)| *e).chain(rest.iter().copied());
    if first.is_empty()
        || !above.all(|e| can_skip_expression_if(e, |f, args| can_skip(index, f, args)))
    {
        return None;
    }
    let (mut patterns, mut filters) = (Vec::new(), Vec::new());
    flatten_conjunction(base, &mut patterns, &mut filters);
    filters.extend(first.into_iter().cloned());
    Some(BelowBinds {
        patterns,
        filters,
        binds,
        rest,
    })
}

pub(super) fn try_below_binds(
    graph: &Graph,
    local: &mut LocalVocab,
    inner: &GraphPattern,
    expr: &Expression,
    index: &dyn SpatialProvider,
) -> Result<Option<Bindings>, String> {
    let Some(below) = below_binds(expr, inner, index) else {
        return Ok(None);
    };
    let Some(mut b) = try_join(graph, local, &below.patterns, &below.filters, index, None)? else {
        return Ok(None);
    };
    for (variable, expression) in below.binds.into_iter().rev() {
        b = extend_bindings(graph, local, b, variable, expression)?;
    }
    for filter in below.rest {
        apply_filter(graph, local, &mut b, filter)?;
    }
    Ok(Some(b))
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
    if indexed.is_empty() || !accepts(graph, index, edge, &[], &[]) {
        return Ok(None);
    }
    let l = eval_graph_pattern(graph, local, left)?;
    let r = eval_graph_pattern(graph, local, right)?;
    let mut out = JoinOutput::new(
        graph,
        local,
        &l,
        &r,
        std::slice::from_ref(expr),
        usize::MAX,
        product_fits([&l, &r].into_iter()),
    );
    if probe(index, &indexed, edge, &l, &r, &mut out)? {
        trace::component_join("spatial");
    } else {
        out.product(&l, &r)?;
    }
    out.finish().map(Some)
}

#[cfg(test)]
mod tests {
    use super::super::wcoj_tests::BINDING_SCANS;
    use super::*;
    use crate::{FunctionRegistry, SpatialQuery};
    use std::sync::Mutex;

    struct Declining {
        ids: Arc<FxHashSet<Id>>,
        early: bool,
        calls: Mutex<Vec<(bool, usize)>>,
    }

    impl SpatialProvider for Declining {
        fn candidates(&self, _: &SpatialQuery) -> Option<Vec<Term>> {
            None
        }
        fn is_indexed(&self, _: &Term) -> bool {
            true
        }
        fn indexed_ids(&self, _: usize) -> Option<Arc<FxHashSet<Id>>> {
            Some(self.ids.clone())
        }
        fn join_candidates(
            &self,
            q: &SpatialJoinQuery<'_>,
            batch: std::ops::Range<usize>,
        ) -> Option<Vec<Vec<Id>>> {
            let empty = batch.is_empty();
            assert_eq!(empty, q.probes.is_empty() && q.targets.is_empty());
            self.calls
                .lock()
                .unwrap()
                .push((empty, BINDING_SCANS.get()));
            (empty && !self.early).then(Vec::new)
        }
    }

    #[test]
    fn declined_join_scans_each_component_once() {
        let g = Graph::load_str(
            "<urn:l> <urn:left> 1 . <urn:r> <urn:right> 2 . <urn:t> <urn:third> 3 .",
            "turtle",
        )
        .unwrap();
        let mut reg = FunctionRegistry::new();
        reg.register(format!("{GEOF_NS}sfIntersects"), |_| {
            Ok(Literal::from(true).into())
        });
        let q = format!("SELECT ?a ?b ?c WHERE {{ ?l <urn:left> ?a . ?r <urn:right> ?b . ?t <urn:third> ?c FILTER(<{GEOF_NS}sfIntersects>(?a,?b)) }}");
        for early in [true, false] {
            for suffix in ["", " LIMIT 1"] {
                let provider = Arc::new(Declining {
                    ids: Arc::new(
                        [1, 2]
                            .map(|n| g.dict().lookup(&Literal::from(n).into()))
                            .into_iter()
                            .collect(),
                    ),
                    early,
                    calls: Mutex::default(),
                });
                BINDING_SCANS.set(0);
                let actual = crate::with_spatial_index(provider.clone(), || {
                    crate::query_with_functions(&g, &format!("{q}{suffix}"), &reg)
                })
                .unwrap();
                assert_eq!(
                    actual.rows,
                    [vec![
                        Some(Literal::from(1).into()),
                        Some(Literal::from(2).into()),
                        Some(Literal::from(3).into())
                    ]]
                );
                let calls = provider.calls.lock().unwrap();
                assert_eq!(
                    *calls,
                    if early {
                        vec![(true, 0)]
                    } else {
                        vec![(true, 0), (false, 3)]
                    }
                );
                assert_eq!(BINDING_SCANS.take(), 3, "early={early} {suffix}");
            }
        }
    }
}
