//! Set-at-a-time EXISTS for groups with OPTIONAL, MINUS, nested tests or subqueries.
//!
//! EXISTS substitutes the outer solution into its group. In these groups it
//! matters where that happens, so [`exists_join`](super::exists_join) cannot
//! evaluate the group on its own and compare the results afterwards.
//!
//! Here each outer variable that the group mentions is a *key*. Every
//! intermediate result keeps the keys it depends on as columns. Its rows with
//! equal keys are then the rows that substituting those values gives, and one
//! evaluation serves all outer solutions. An operator that needs a key which
//! its input does not depend on first joins the input to the outer keys.
//!
//! Each step holds at most the rows that the substituted evaluations hold
//! together. If that is a lot, the group is evaluated per solution as before.

use super::exists_join::{certain, compares_literals_only, pair, reads_once, single_pass, Plan as Pass};
use super::*;
use std::sync::Arc;
use crate::algebra_walk::{all_pattern, Visitor};
use std::borrow::Cow;

#[cfg(test)]
thread_local! {
    /// Groups evaluated through a keyed plan, and plans given up for their size.
    pub(super) static KEYED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static TOO_LARGE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static LIMIT: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_ROWS) };
}

/// Most rows of a single join, unless its inputs are of that size already.
const MAX_ROWS: usize = 1 << 22;

/// More kinds of outer solutions than this are not worth separate plans.
const MAX_KINDS: usize = 8;

fn max_rows() -> usize {
    #[cfg(test)]
    return LIMIT.get();
    #[cfg(not(test))]
    MAX_ROWS
}

/// An operator over tables that carry their keys.
enum Node<'a> {
    /// A part whose keys are ordinary columns.
    Leaf(GraphPattern),
    /// The right side of a MINUS that compares whole solutions.
    Whole(&'a GraphPattern),
    /// Join the outer keys, to add the columns `add`.
    Keys {
        input: Box<Node<'a>>,
        add: Vec<Variable>,
    },
    /// The conditions, and the pattern that `input` evaluates.
    Filter {
        input: Box<Node<'a>>,
        conditions: Vec<&'a Expression>,
        pattern: &'a GraphPattern,
    },
    Join(Box<Node<'a>>, Box<Node<'a>>),
    LeftJoin(Box<Node<'a>>, Box<Node<'a>>, Option<&'a Expression>),
    Minus(Box<Node<'a>>, Box<Node<'a>>),
    Union(Box<Node<'a>>, Box<Node<'a>>),
    Project(Box<Node<'a>>, Vec<Variable>),
    Distinct(Box<Node<'a>>),
    Extend(Box<Node<'a>>, &'a Variable, &'a Expression),
    Group(
        Box<Node<'a>>,
        Vec<Variable>,
        &'a [(Variable, AggregateExpression)],
    ),
}

struct Planned<'a> {
    node: Node<'a>,
    /// The keys among the columns. They are bound in every row.
    keys: Vec<Variable>,
    /// The other columns, and those of them that are bound in every row.
    columns: FxHashSet<Variable>,
    certain: FxHashSet<Variable>,
}

impl<'a> Planned<'a> {
    /// Make every variable of `wanted` a key.
    fn with_keys(mut self, wanted: &[Variable]) -> Self {
        let add: Vec<Variable> = wanted
            .iter()
            .filter(|v| !self.keys.contains(v))
            .cloned()
            .collect();
        if !add.is_empty() {
            self.keys.extend(add.iter().cloned());
            self.node = Node::Keys {
                input: Box::new(self.node),
                add,
            };
        }
        self
    }

    /// Can the two be joined by hashing? Every shared column has to be bound.
    fn joinable(&self, other: &Self) -> bool {
        let mut shared = self.columns.intersection(&other.columns).peekable();
        (shared.peek().is_some() || self.keys.iter().any(|v| other.keys.contains(v)))
            && shared.all(|v| self.certain.contains(v) && other.certain.contains(v))
    }
}

/// One way for the group to have a solution.
struct Alternative<'a> {
    planned: Planned<'a>,
    /// Conditions that also read outer variables which are not keys.
    conditions: Vec<&'a Expression>,
}

enum Plan<'a> {
    /// The group has a solution whatever the keys are.
    Always,
    Any(Vec<Alternative<'a>>),
}

struct Planner {
    /// The outer variables that the group mentions, with example values.
    captures: FxHashMap<Variable, Arc<Term>>,
    /// Does substitution remove the keys from the domains that MINUS compares?
    substituted: bool,
    /// Do nested tests follow the same rule?
    nested: bool,
}

impl Planner {
    fn new(pattern: &GraphPattern, captures: FxHashMap<Variable, Arc<Term>>) -> Self {
        let nested = exists_domain::has_projection_or_optional(pattern);
        let substituted = nested || exists_domain::required(pattern, &captures);
        Self {
            captures,
            substituted,
            nested,
        }
    }

    fn plan<'a>(&self, pattern: &'a GraphPattern) -> Option<Plan<'a>> {
        let mut found = Vec::new();
        if !self.alternatives(pattern, Vec::new(), false, &mut found)? {
            return Some(Plan::Always);
        }
        Some(Plan::Any(found))
    }

    /// Collect the ways to satisfy `p` and `filters`, without the operators
    /// that cannot change whether there is a solution. Return `Some(false)`
    /// if there always is one.
    fn alternatives<'a>(
        &self,
        p: &'a GraphPattern,
        mut filters: Vec<&'a Expression>,
        select: bool,
        out: &mut Vec<Alternative<'a>>,
    ) -> Option<bool> {
        use GraphPattern as G;
        let read = |v: &Variable| filters.iter().any(|e| expr_has_var(e, v));
        match p {
            G::Filter { expr, inner } => {
                filters.extend(split_and(expr));
                return self.alternatives(inner, filters, select, out);
            }
            G::Union { left, right } => {
                return Some(
                    self.alternatives(left, filters.clone(), select, out)?
                        && self.alternatives(right, filters, select, out)?,
                );
            }
            G::Distinct { inner }
                if !exists_domain::independent_projected_set(p, &self.captures, false) =>
            {
                return self.alternatives(inner, filters, select, out);
            }
            G::Reduced { inner } | G::OrderBy { inner, .. } => {
                return self.alternatives(inner, filters, select, out);
            }
            G::Project { inner, .. } if filters.is_empty() => {
                return self.alternatives(inner, filters, true, out);
            }
            G::Slice {
                inner,
                start: 0,
                length,
            } if filters.is_empty() && *length != Some(0) => {
                return self.alternatives(inner, filters, select, out);
            }
            G::LeftJoin { left, right, .. } => {
                let certain = certain(left);
                let mut unread = true;
                right.on_in_scope_variable(|v| {
                    unread &= certain.contains(v) || self.captures.contains_key(v) || !read(v);
                });
                if unread {
                    return self.alternatives(left, filters, select, out);
                }
            }
            G::Extend {
                inner, variable, ..
            } if select && !self.captures.contains_key(variable) && !read(variable) => {
                return self.alternatives(inner, filters, select, out);
            }
            G::Group {
                inner,
                variables,
                aggregates,
            } if select
                && filters.is_empty()
                && !aggregates
                    .iter()
                    .any(|(v, _)| self.captures.contains_key(v)) =>
            {
                // Without GROUP BY there is one group, even of no solutions.
                if variables.is_empty() {
                    return Some(false);
                }
                return self.alternatives(inner, filters, false, out);
            }
            _ => {}
        }
        let mut planned = self.build(p, select)?;
        let (plain, tests): (Vec<_>, Vec<_>) =
            filters.into_iter().partition(|e| can_skip_expression(e));
        let (before, after) = plain
            .into_iter()
            .partition(|e| self.reads(e).iter().all(|v| planned.keys.contains(v)));
        planned = self.filter(planned, p, before)?;
        planned = self.filter(planned, p, tests)?;
        // A pair is tested until the first match, so do not join the keys only for this.
        let (local, conditions) = after
            .into_iter()
            .partition(|e| self.reads(e).iter().all(|v| planned.keys.contains(v)));
        planned = self.filter(planned, p, local)?;
        out.push(Alternative {
            planned,
            conditions,
        });
        Some(true)
    }

    fn mentions(&self, p: &GraphPattern) -> Vec<Variable> {
        self.captures
            .keys()
            .filter(|v| pattern_has_var(p, v))
            .cloned()
            .collect()
    }

    fn reads(&self, e: &Expression) -> Vec<Variable> {
        self.captures
            .keys()
            .filter(|v| expr_has_var(e, v))
            .cloned()
            .collect()
    }

    /// Does the pattern bind each key it mentions, before anything reads it?
    fn is_leaf(&self, p: &GraphPattern) -> bool {
        use GraphPattern as G;
        let shape = match p {
            G::Bgp { .. } | G::Values { .. } => true,
            // A substituted endpoint matches itself even if it is not in the graph.
            G::Path { path, .. } => {
                !self.substituted || !path_nullable(path) || self.mentions(p).is_empty()
            }
            G::Graph { inner, .. } => self.is_leaf(inner),
            G::Union { left, right } => {
                self.is_leaf(left) && self.is_leaf(right) && {
                    let right = self.mentions(right);
                    let left = self.mentions(left);
                    left.len() == right.len() && left.iter().all(|v| right.contains(v))
                }
            }
            G::Filter { expr, inner } => {
                self.is_leaf(inner) && can_skip_expression(expr) && {
                    let certain = certain(inner);
                    self.reads(expr).iter().all(|v| certain.contains(v))
                }
            }
            _ => false,
        };
        shape && {
            let certain = certain(p);
            self.mentions(p).iter().all(|v| certain.contains(v))
        }
    }

    fn leaf<'a>(&self, p: &GraphPattern, keys: Vec<Variable>) -> Planned<'a> {
        let free = |v: &Variable| !self.captures.contains_key(v);
        Planned {
            node: Node::Leaf(p.clone()),
            keys,
            columns: in_scope_vars(p).into_iter().filter(free).collect(),
            certain: certain(p).into_iter().filter(free).collect(),
        }
    }

    /// Plan a pattern. `select` admits the expressions of a SELECT clause.
    fn build<'a>(&self, p: &'a GraphPattern, select: bool) -> Option<Planned<'a>> {
        use GraphPattern as G;
        if self.is_leaf(p) {
            return Some(self.leaf(p, self.mentions(p)));
        }
        Some(match p {
            G::Filter { expr, inner } => {
                let input = self.build(inner, select)?;
                let (plain, tests) = split_and(expr)
                    .into_iter()
                    .partition(|e| can_skip_expression(e));
                let input = self.filter(input, inner, plain)?;
                self.filter(input, inner, tests)?
            }
            G::Join { left, right } => {
                let mut left = self.build(left, false)?;
                let right = self.build(right, false)?;
                // Two inputs with different keys would also pair rows of
                // different outer solutions.
                if !left.keys.iter().all(|v| right.keys.contains(v)) {
                    left = left.with_keys(&right.keys);
                }
                if !left.joinable(&right) {
                    return None;
                }
                for v in &right.keys {
                    if !left.keys.contains(v) {
                        left.keys.push(v.clone());
                    }
                }
                left.columns.extend(right.columns);
                left.certain.extend(right.certain);
                left.node = Node::Join(Box::new(left.node), Box::new(right.node));
                left
            }
            G::LeftJoin {
                left,
                right,
                expression,
            } => {
                let right = self.build(right, false)?;
                let mut left = self.build(left, false)?.with_keys(&right.keys);
                if let Some(e) = expression {
                    if !can_skip_expression(e) {
                        return None;
                    }
                    left = left.with_keys(&self.reads(e));
                }
                if !left.joinable(&right) {
                    return None;
                }
                left.columns.extend(right.columns);
                left.node = Node::LeftJoin(
                    Box::new(left.node),
                    Box::new(right.node),
                    expression.as_ref(),
                );
                left
            }
            G::Minus { left, right } if self.substituted => {
                // Keys are constants, so they do not count as shared variables.
                let l = self.operand(left)?;
                let r = self.operand(right)?;
                if l.columns.is_disjoint(&r.columns) {
                    return Some(l);
                }
                let mut l = l.with_keys(&r.keys);
                if !l.joinable(&r) {
                    return None;
                }
                l.node = Node::Minus(Box::new(l.node), Box::new(r.node));
                l
            }
            G::Minus { left, right } => {
                // The keys are ordinary columns, compared at the end. Only
                // an expression sees the outer values, so it must not
                // decide what is removed.
                struct Unread<'b>(&'b Planner);
                impl Visitor for Unread<'_> {
                    fn expression(&mut self, e: &Expression) -> bool {
                        self.0.reads(e).is_empty()
                    }
                }
                let mut l = self.build(left, false)?;
                if !all_pattern(right, &mut Unread(self)) {
                    return None;
                }
                let (scope, bound) = (in_scope_vars(left), certain(left));
                let removes = certain(right);
                let mut shared = in_scope_vars(right);
                if shared
                    .iter()
                    .any(|v| l.keys.contains(v) && !scope.contains(v))
                {
                    return None;
                }
                shared.retain(|v| scope.contains(v));
                if shared.is_empty() {
                    return Some(l);
                }
                if !shared
                    .iter()
                    .all(|v| bound.contains(v) && removes.contains(v))
                {
                    return None;
                }
                l.node = Node::Minus(Box::new(l.node), Box::new(Node::Whole(right)));
                l
            }
            G::Union { left, right } => {
                let mut left = self.build(left, false)?;
                let right = self.build(right, false)?;
                if left.keys.len() != right.keys.len()
                    || !left.keys.iter().all(|v| right.keys.contains(v))
                {
                    return None;
                }
                left.columns.extend(right.columns);
                left.certain.retain(|v| right.certain.contains(v));
                left.node = Node::Union(Box::new(left.node), Box::new(right.node));
                left
            }
            G::Project { inner, variables } => {
                let mut input = self.build(inner, true)?;
                input.columns.retain(|v| variables.contains(v));
                input.certain.retain(|v| variables.contains(v));
                let columns = input.columns.iter().chain(&input.keys).cloned().collect();
                input.node = Node::Project(Box::new(input.node), columns);
                input
            }
            G::Distinct { inner } => {
                if exists_domain::independent_projected_set(p, &self.captures, false) {
                    return self.relation(p, select);
                }
                let mut input = self.build(inner, false)?;
                input.node = Node::Distinct(Box::new(input.node));
                input
            }
            G::Reduced { inner } | G::OrderBy { inner, .. } => self.build(inner, select)?,
            G::Extend {
                inner,
                variable,
                expression,
            } if select => {
                if self.captures.contains_key(variable) || !can_skip_expression(expression) {
                    return None;
                }
                let mut input = self.build(inner, true)?.with_keys(&self.reads(expression));
                input.columns.insert(variable.clone());
                input.node = Node::Extend(Box::new(input.node), variable, expression);
                input
            }
            G::Group {
                inner,
                variables,
                aggregates,
            } if select => {
                let mut input = self.build(inner, false)?;
                for (output, aggregate) in aggregates {
                    if self.captures.contains_key(output) {
                        return None;
                    }
                    if let AggregateExpression::FunctionCall { name, expr, .. } = aggregate {
                        use AggregateFunction as F;
                        // The others can depend on the order of the solutions.
                        if !matches!(name, F::Count | F::Sum | F::Avg | F::Min | F::Max)
                            || !can_skip_expression(expr)
                        {
                            return None;
                        }
                        input = input.with_keys(&self.reads(expr));
                    }
                }
                let free = variables.iter().filter(|v| !self.captures.contains_key(*v));
                let by: Vec<Variable> = free.chain(&input.keys).cloned().collect();
                // Without GROUP BY an outer solution without a match still
                // has a group, which no row here stands for.
                if variables.is_empty() || by.is_empty() {
                    return None;
                }
                input.columns = by
                    .iter()
                    .chain(aggregates.iter().map(|(v, _)| v))
                    .cloned()
                    .collect();
                input.columns.retain(|v| !self.captures.contains_key(v));
                input.certain.retain(|v| by.contains(v));
                input.node = Node::Group(Box::new(input.node), by, aggregates);
                input
            }
            _ => return None,
        })
    }

    /// An operand of MINUS, whose own domain counts if it is a relation.
    fn operand<'a>(&self, p: &'a GraphPattern) -> Option<Planned<'a>> {
        if exists_domain::independent_projected_set(p, &self.captures, true) {
            return self.relation(p, false);
        }
        self.build(p, false)
    }

    /// A relation that binds its keys and keeps its other variables hidden is
    /// evaluated in its own scope, unless it is only a step of a projection.
    fn relation<'a>(&self, p: &'a GraphPattern, select: bool) -> Option<Planned<'a>> {
        if select && !all_pattern(p, &mut SameEitherWay) {
            return None;
        }
        let keys = in_scope_vars(p)
            .into_iter()
            .filter(|v| self.captures.contains_key(v))
            .collect();
        Some(self.leaf(p, keys))
    }

    fn filter<'a>(
        &self,
        mut input: Planned<'a>,
        pattern: &'a GraphPattern,
        conditions: Vec<&'a Expression>,
    ) -> Option<Planned<'a>> {
        if conditions.is_empty() {
            return Some(input);
        }
        for e in &conditions {
            // A nested test follows the rule of this group for MINUS and for
            // paths of length zero, which a separate evaluation would not know.
            if self.nested
                && !can_skip_expression(e)
                && !crate::algebra_walk::all_expr(e, &mut SameEitherWay)
            {
                return None;
            }
            input = input.with_keys(&self.reads(e));
        }
        // The scan can then use the condition.
        if let Node::Leaf(p) = &mut input.node {
            if conditions.iter().all(|e| can_skip_expression(e)) {
                for e in conditions {
                    let inner = Box::new(std::mem::replace(
                        p,
                        GraphPattern::Bgp {
                            patterns: Vec::new(),
                        },
                    ));
                    *p = GraphPattern::Filter {
                        expr: e.clone(),
                        inner,
                    };
                }
                return Some(input);
            }
        }
        input.node = Node::Filter {
            input: Box::new(input.node),
            conditions,
            pattern,
        };
        Some(input)
    }
}

/// Accepts tests whose value does not depend on where substitution happens.
struct SameEitherWay;

impl Visitor for SameEitherWay {
    fn pattern(&mut self, p: &GraphPattern) -> bool {
        match p {
            GraphPattern::Minus { .. } => false,
            GraphPattern::Path { path, .. } => !path_nullable(path),
            _ => true,
        }
    }
}

/// Could a keyed plan answer the test for some outer solutions?
pub(super) fn applies(outer: &Bindings, pattern: &GraphPattern) -> bool {
    let example = |term: Term| -> FxHashMap<Variable, Arc<Term>> {
        let term = Arc::new(term);
        let mentioned = outer.vars.iter().filter(|v| pattern_has_var(pattern, v));
        mentioned.map(|v| (v.clone(), term.clone())).collect()
    };
    let iri = Term::NamedNode(oxrdf::NamedNode::new_unchecked("urn:x"));
    let blank = Term::BlankNode(BlankNode::new_unchecked("x"));
    [iri, blank]
        .into_iter()
        .any(|term| Planner::new(pattern, example(term)).plan(pattern).is_some())
}

/// Outer solutions that bind the same variables, reduced to their keys.
struct Kind {
    bound: u64,
    /// Keys that MINUS treats in another way, since they cannot be constants.
    unnamed: u64,
    keys: Bindings,
    index: FxHashMap<Key, u32>,
}

/// One verdict per outer solution, or `None` to test them one at a time.
pub(super) fn matches(
    graph: &Graph,
    local: &LocalVocab,
    outer: &Bindings,
    pattern: &GraphPattern,
) -> Result<Option<Vec<bool>>, String> {
    let columns: Vec<usize> = (0..outer.vars.len())
        .filter(|&c| pattern_has_var(pattern, &outer.vars[c]))
        .collect();
    if columns.len() > 64 {
        return Ok(None);
    }
    let by_name = !all_pattern(pattern, &mut SameEitherWay);
    let mut kinds: Vec<Kind> = Vec::new();
    let mut place: Vec<(u32, u32)> = Vec::with_capacity(outer.rows.len());
    for (i, row) in outer.rows.iter().enumerate() {
        if i.is_multiple_of(1024) {
            budget::check(0)?;
        }
        let (mut bound, mut unnamed) = (0u64, 0u64);
        for (bit, &c) in columns.iter().enumerate() {
            bound |= u64::from(row[c] != NO_ID) << bit;
            unnamed |= u64::from(by_name && is_unnamed(graph, local, row[c])) << bit;
        }
        let known = kinds
            .iter()
            .position(|k| k.bound == bound && k.unnamed == unnamed);
        let kind = known.unwrap_or_else(|| {
            let vars = columns
                .iter()
                .filter(|&&c| row[c] != NO_ID)
                .map(|&c| outer.vars[c].clone())
                .collect();
            kinds.push(Kind {
                bound,
                unnamed,
                keys: Bindings::unsorted(vars, Vec::new()),
                index: FxHashMap::default(),
            });
            kinds.len() - 1
        });
        if kind >= MAX_KINDS {
            return Ok(None);
        }
        let Kind { keys, index, .. } = &mut kinds[kind];
        let key: Key = columns
            .iter()
            .map(|&c| row[c])
            .filter(|&id| id != NO_ID)
            .collect();
        let at = match index.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => *e.get(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let Ok(at) = u32::try_from(keys.rows.len()) else {
                    return Ok(None);
                };
                keys.rows.push(e.key().iter().copied().collect());
                *e.insert(at)
            }
        };
        place.push((kind as u32, at));
    }
    let mut plans = Vec::with_capacity(kinds.len());
    for Kind { keys, .. } in &kinds {
        let terms = keys.rows[0].iter().map(|&id| term_of(graph, local, id));
        let captures = keys
            .vars
            .iter()
            .cloned()
            .zip(terms.map(|t| Arc::new(t.expect("bound"))))
            .collect();
        match Planner::new(pattern, captures).plan(pattern) {
            Some(plan) => plans.push(plan),
            None => return Ok(None),
        }
    }
    let mut verdicts = Vec::with_capacity(kinds.len());
    for (Kind { keys, .. }, plan) in kinds.iter().zip(plans) {
        let verdict = match plan {
            Plan::Always => Some(vec![true; keys.rows.len()]),
            // There is nothing to substitute.
            Plan::Any(_) if keys.vars.is_empty() => {
                let i = place
                    .iter()
                    .position(|&(kind, _)| std::ptr::eq(keys, &kinds[kind as usize].keys));
                Some(vec![eval_exists(
                    graph,
                    local,
                    outer,
                    &outer.rows[i.unwrap_or(0)],
                    pattern,
                )?])
            }
            Plan::Any(alternatives) => any(graph, local, keys, alternatives)?,
        };
        match verdict {
            Some(verdict) => verdicts.push(verdict),
            None => return Ok(None),
        }
    }
    Ok(Some(
        place
            .into_iter()
            .map(|(kind, at)| verdicts[kind as usize][at as usize])
            .collect(),
    ))
}

/// Is this a blank node or a triple term?
fn is_unnamed(graph: &Graph, local: &LocalVocab, id: Id) -> bool {
    use sparq_core::dict::{is_inline, TermParts};
    if id == NO_ID || is_inline(id) {
        return false;
    }
    if is_local(id) {
        return !matches!(local.term(id), Term::NamedNode(_) | Term::Literal(_));
    }
    !matches!(
        graph.dict().term_parts(id),
        TermParts::Iri { .. } | TermParts::Lit { .. }
    )
}

/// Test the alternatives in turn, each for the keys without a match so far.
fn any(
    graph: &Graph,
    local: &LocalVocab,
    keys: &Bindings,
    alternatives: Vec<Alternative>,
) -> Result<Option<Vec<bool>>, String> {
    let mut found = vec![false; keys.rows.len()];
    for Alternative {
        planned,
        conditions,
    } in alternatives
    {
        let open: Vec<usize> = (0..found.len()).filter(|&i| !found[i]).collect();
        if open.is_empty() {
            break;
        }
        let keys = Bindings::unsorted(
            keys.vars.clone(),
            open.iter().map(|&i| keys.rows[i].clone()).collect(),
        );
        let mut pass = Pass {
            core: GraphPattern::Bgp {
                patterns: Vec::new(),
            },
            conditions: conditions.into_iter().map(Cow::Borrowed).collect(),
            computed: Vec::new(),
            binds: false,
        };
        let correlated = !planned.keys.is_empty();
        let core = match &planned.node {
            Node::Leaf(p) => Some(p),
            _ => None,
        };
        if !correlated
            && compares_literals_only(graph, local, &keys, &pass)
            && !reads_once(graph, keys.rows.len(), core, &pass.conditions)?
        {
            return Ok(None);
        }
        let hits = match planned.node {
            Node::Leaf(p) => {
                pass.core = p;
                single_pass(graph, local, &keys, &pass)?
            }
            node => {
                #[cfg(test)]
                KEYED.set(KEYED.get() + 1);
                keyed(graph, local, &keys, &node, correlated, &pass)?
            }
        };
        let Some(hits) = hits else {
            return Ok(None);
        };
        for (i, hit) in open.into_iter().zip(hits) {
            found[i] = hit;
        }
    }
    Ok(Some(found))
}

fn keyed(
    graph: &Graph,
    local: &LocalVocab,
    keys: &Bindings,
    node: &Node,
    correlated: bool,
    pass: &Pass,
) -> Result<Option<Vec<bool>>, String> {
    // The group computes terms of its own, so give both the same vocabulary.
    let mut vocab = local.nested();
    let mut own = Bindings::unsorted(keys.vars.clone(), keys.rows.clone());
    for id in own.rows.iter_mut().flat_map(|row| row.iter_mut()) {
        if is_local(*id) {
            let term = local.term(*id);
            *id = graph
                .id_of(term)
                .unwrap_or_else(|| vocab.intern(term.clone()));
        }
    }
    let Some(table) = (Evaluation { graph, keys: &own }).run(&mut vocab, node, &own)? else {
        #[cfg(test)]
        TOO_LARGE.set(TOO_LARGE.get() + 1);
        return Ok(None);
    };
    if !pass.conditions.is_empty() {
        return pair(graph, &vocab, &own, &table, pass, true);
    }
    if table.rows.is_empty() || !correlated {
        return Ok(Some(vec![!table.rows.is_empty(); own.rows.len()]));
    }
    let shared = shared_columns(&own, &table);
    let present = counts(&table, shared.iter().map(|&(_, c)| c))?;
    Ok(Some(
        own.rows
            .iter()
            .map(|row| present.contains_key(&key(row, shared.iter().map(|&(c, _)| c))))
            .collect(),
    ))
}

fn shared_columns(left: &Bindings, right: &Bindings) -> Vec<(usize, usize)> {
    let columns = left.vars.iter().enumerate();
    columns
        .filter_map(|(l, v)| right.col(v).map(|r| (l, r)))
        .collect()
}

fn key(row: &Row, columns: impl Iterator<Item = usize>) -> Key {
    columns.map(|c| row[c]).collect()
}

/// The keys in the table, and how many rows have each.
fn counts(
    table: &Bindings,
    columns: impl Iterator<Item = usize> + Clone,
) -> Result<FxHashMap<Key, usize>, String> {
    let mut counts = FxHashMap::default();
    for rows in table.rows.chunks(1024) {
        budget::check(0)?;
        for row in rows {
            *counts.entry(key(row, columns.clone())).or_default() += 1;
        }
    }
    Ok(counts)
}

/// Drop the rows that no row of `outer` is compatible with.
fn reduce(table: &mut Bindings, outer: &Bindings) -> Result<(), String> {
    let mut shared = shared_columns(outer, table);
    shared.retain(|&(l, r)| !any_unbound(&outer.rows, &[l]) && !any_unbound(&table.rows, &[r]));
    if shared.is_empty() || table.rows.is_empty() {
        return Ok(());
    }
    let present = counts(outer, shared.iter().map(|&(c, _)| c))?;
    table.retain_rows(|row| present.contains_key(&key(row, shared.iter().map(|&(_, c)| c))));
    budget::check(table.rows.len())
}

/// Would the join of the two have too many rows to hold?
pub(super) fn too_large(left: &Bindings, right: &Bindings) -> Result<bool, String> {
    let limit = max_rows().max(left.rows.len()).max(right.rows.len());
    if left.rows.len().saturating_mul(right.rows.len()) <= limit {
        return Ok(false);
    }
    let shared = shared_columns(left, right);
    if shared.is_empty() {
        return Ok(true);
    }
    let counts = counts(right, shared.iter().map(|&(_, c)| c))?;
    let mut total = 0usize;
    for rows in left.rows.chunks(1024) {
        budget::check(0)?;
        for row in rows {
            total += counts
                .get(&key(row, shared.iter().map(|&(c, _)| c)))
                .copied()
                .unwrap_or(0);
        }
        if total > limit {
            return Ok(true);
        }
    }
    Ok(false)
}

struct Evaluation<'g> {
    graph: &'g Graph,
    keys: &'g Bindings,
}

impl Evaluation<'_> {
    /// The rows of `node`, except those that no row of `outer` is compatible
    /// with. `None` if some step would be too large.
    fn run(
        &self,
        local: &mut LocalVocab,
        node: &Node,
        outer: &Bindings,
    ) -> Result<Option<Bindings>, String> {
        let graph = self.graph;
        macro_rules! run {
            ($node:expr, $outer:expr) => {
                match self.run(local, $node, $outer)? {
                    Some(b) => b,
                    None => return Ok(None),
                }
            };
        }
        let b = match node {
            Node::Leaf(p) => {
                let mut b = restrict::eval_restricted(graph, local, p, outer, None)?;
                reduce(&mut b, outer)?;
                if !std::ptr::eq(outer, self.keys) {
                    reduce(&mut b, self.keys)?;
                }
                b
            }
            Node::Whole(p) => eval_graph_pattern(graph, local, p)?,
            Node::Keys { input, add } => {
                let b = run!(input, outer);
                let mut vars: Vec<Variable> = self.keys.vars.clone();
                vars.retain(|v| add.contains(v) || b.col(v).is_some());
                let mut keys = project_bindings(
                    Bindings::unsorted(self.keys.vars.clone(), self.keys.rows.clone()),
                    &vars,
                );
                distinct_bindings(&mut keys);
                if too_large(&b, &keys)? {
                    return Ok(None);
                }
                join_bindings(b, keys)
            }
            Node::Filter {
                input,
                conditions,
                pattern,
            } => {
                let mut b = run!(input, outer);
                for e in conditions {
                    if !b.rows.is_empty() {
                        filter_solutions(graph, local, pattern, &mut b, e)?;
                    }
                }
                b
            }
            Node::Join(left, right) => {
                let l = run!(left, outer);
                let r = run!(right, &l);
                if too_large(&l, &r)? {
                    return Ok(None);
                }
                join_bindings(l, r)
            }
            Node::LeftJoin(left, right, condition) => {
                let l = run!(left, outer);
                let r = run!(right, &l);
                if too_large(&l, &r)? {
                    return Ok(None);
                }
                left_outer_join(graph, local, l, r, *condition)?
            }
            Node::Minus(left, right) => {
                let l = run!(left, outer);
                let r = run!(right, &l);
                minus_bindings(l, r)
            }
            Node::Union(left, right) => {
                let l = run!(left, outer);
                let r = run!(right, outer);
                union_bindings(l, r)
            }
            // The columns of `outer` can have the names of hidden variables.
            Node::Project(input, columns) => project_bindings(run!(input, self.keys), columns),
            Node::Distinct(input) => {
                let mut b = run!(input, outer);
                distinct_bindings(&mut b);
                b
            }
            Node::Extend(input, variable, e) => {
                let b = run!(input, outer);
                extend_bindings(graph, local, b, variable, e)?
            }
            Node::Group(input, by, aggregates) => {
                let b = run!(input, outer);
                group_aggregate(graph, local, b, by, aggregates)?
            }
        };
        budget::check_with_width(b.rows.len(), b.vars.len())?;
        Ok(Some(b))
    }
}
