//! A path separates adjacent triple blocks in the algebra. Plan their inner
//! joins together, keeping scope boundaries such as BIND and UNION intact.

use super::*;
use path_walk::{Stop, Work};
use std::borrow::Cow;
use GraphPattern as G;

mod estimate;
use estimate::{Size, Unit};

// Leave room for the extra key collection and planning that a cold scan avoids.
const REQUIRED_SAVING: f64 = 2.0;
// A bad estimate should spend only a small part of the written plan before falling back.
const WORK_FRACTION: f64 = 0.25;
// A closure usually reaches beyond its first hop, within the two endpoint domains.
const CLOSURE_GROWTH: f64 = 8.0;
// Without predicate statistics, allow several incident triples per node.
const EDGES_PER_NODE: f64 = 4.0;
// Each step compares every open operand, and a nested join repeats the search.
// Groups beyond this many triple patterns and other operands keep their order.
const MAX_OPERANDS: usize = 64;

#[cfg(test)]
thread_local! {
    pub(super) static DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    // Small differential fixtures need to exercise plans below the cost crossover.
    pub(super) static FORCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static COMPLETED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static ABANDONED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A caller can supply algebra without a projection. Then the chosen hash
/// input determines even the order of the returned SELECT columns.
pub(crate) fn projected(pattern: &G) -> bool {
    match pattern {
        G::Project { .. } => true,
        G::Slice { inner, .. } | G::Reduced { inner } | G::Distinct { inner } => projected(inner),
        _ => false,
    }
}

/// A new order can affect calls in an enclosing FILTER or BIND as well as
/// inside the operands. Inspect the whole request once, including EXISTS.
pub(crate) fn enabled(pattern: &G) -> bool {
    #[cfg(test)]
    if DISABLED.get() {
        return false;
    }
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return false;
    }
    // Canonical answers keep the written order, as for other plan rewrites. It
    // decides which rows an unordered LIMIT returns.
    if budget::evaluation_capacity_active() || budget::canonical_answers() {
        return false;
    }
    struct Check {
        path: bool,
        sliced: bool,
    }
    impl crate::algebra_walk::Visitor for Check {
        fn pattern(&mut self, p: &G) -> bool {
            match p {
                G::Service { .. } | G::Lateral { .. } => false,
                // A tied cut can select a different solution. Even an unordered
                // inner slice can change the answer of a surrounding join.
                G::Slice { .. } => false,
                G::OrderBy { .. } if self.sliced => false,
                G::Path {
                    subject, object, ..
                } => {
                    self.path = true;
                    // Keep the ordinary error for paths requiring triple-term decomposition.
                    !matches!(subject, TermPattern::Triple(_))
                        && !matches!(object, TermPattern::Triple(_))
                }
                G::Bgp { patterns } => !patterns.iter().any(has_quoted_triple_term),
                _ => true,
            }
        }
        fn expression(&mut self, e: &Expression) -> bool {
            !matches!(e, Expression::FunctionCall(f, _) if !can_skip_call(f))
        }
        fn aggregate(&mut self, a: &AggregateExpression) -> bool {
            // SAMPLE, concatenation and numeric folds can observe solution order.
            matches!(
                a,
                AggregateExpression::CountSolutions { .. }
                    | AggregateExpression::FunctionCall {
                        name: AggregateFunction::Count,
                        ..
                    }
            )
        }
    }
    let (pattern, sliced) = match pattern {
        G::Slice { inner, .. } => (inner.as_ref(), true),
        p => (p, false),
    };
    let mut check = Check {
        path: false,
        sliced,
    };
    crate::algebra_walk::all_pattern(pattern, &mut check) && check.path
}

/// Returns false once the group exceeds the number of operands `room` allows.
fn flatten<'a>(p: &'a G, out: &mut Vec<Cow<'a, G>>, room: &mut usize) -> bool {
    let size = match p {
        G::Join { left, right } => return flatten(left, out, room) && flatten(right, out, room),
        G::Bgp { patterns } => patterns.len().max(1),
        _ => 1,
    };
    let Some(rest) = room.checked_sub(size) else {
        return false;
    };
    *room = rest;
    match p {
        G::Bgp { patterns } if patterns.is_empty() => {}
        G::Bgp { patterns } if patterns.len() > 1 => {
            // Components joined only by the path must not form a product first.
            let (labels, count) = pattern_components(patterns, |_| false);
            if count == 1 {
                out.push(Cow::Borrowed(p));
            } else {
                let mut groups = vec![Vec::new(); count];
                for (pattern, label) in patterns.iter().zip(labels) {
                    groups[label].push(pattern.clone());
                }
                out.extend(
                    groups
                        .into_iter()
                        .map(|patterns| Cow::Owned(G::Bgp { patterns })),
                );
            }
        }
        _ => out.push(Cow::Borrowed(p)),
    }
    true
}

/// Whether the operands of a join include a path at this level.
pub(crate) fn joins_path(p: &G) -> bool {
    match p {
        G::Join { left, right } => joins_path(left) || joins_path(right),
        _ => matches!(p, G::Path { .. }),
    }
}

struct Step {
    next: usize,
    far: Option<usize>,
    walk: bool,
}

pub(crate) struct Plan<'a> {
    units: Vec<Unit<'a>>,
    steps: Vec<Step>,
    allowance: usize,
}

impl Plan<'_> {
    fn inputs(&self) -> impl Iterator<Item = (usize, bool)> + '_ {
        self.steps.iter().flat_map(|step| {
            step.far
                .into_iter()
                .map(|i| (i, false))
                .chain([(step.next, step.walk)])
        })
    }

    pub(crate) fn operands(&self) -> impl Iterator<Item = (&G, bool)> {
        self.inputs()
            .map(|(i, walk)| (self.units[i].pattern.as_ref(), walk))
    }

    pub(crate) fn label(&self) -> String {
        let order = self
            .inputs()
            .map(|(i, _)| (i + 1).to_string())
            .collect::<Vec<_>>();
        format!("Join (path group, input order {})", order.join(", "))
    }
}

/// A dry plan can predict a full evaluation. A capped left probe decides
/// which keys it can offer only after it has read its first block.
pub(crate) fn preview<'a>(graph: &Graph, p: &'a G, capped: bool) -> Option<Plan<'a>> {
    let G::Join { left, .. } = p else { return None };
    // A nested join offers a first block only if its leftmost operand does.
    let mut first = left.as_ref();
    while let G::Join { left, .. } = first {
        first = left;
    }
    if capped && !matches!(first, G::Path { .. } | G::Values { .. }) {
        return None;
    }
    plan(graph, p, None).ok().flatten()
}

/// A small independent operand may already bind the other end. Read it on
/// its own, and join it only after the path has connected the two sides.
fn far_end(units: &[Unit<'_>], left: &Size, next: &Unit<'_>, open: &[usize]) -> Option<usize> {
    if !next.path() || !left.shares(&next.size) {
        return None;
    }
    let free = next
        .size
        .keys
        .keys()
        .find(|v| !left.keys.contains_key(*v))?;
    open.iter()
        .copied()
        .filter(|&i| {
            let u = &units[i];
            !u.path()
                && u.size.keys.contains_key(free)
                && !left.shares(&u.size)
                && u.reads < next.reads
                && u.size.rows <= left.rows.max(1.0)
        })
        .min_by(|&i, &j| units[i].size.rows.total_cmp(&units[j].size.rows))
}

fn order(
    units: &[Unit<'_>],
    outer: Option<&Bindings>,
    greedy: bool,
) -> Result<(Vec<Step>, f64), String> {
    let mut open: Vec<_> = (0..units.len()).collect();
    let mut known = Size {
        rows: 1.0,
        ..Size::default()
    };
    if greedy {
        if let Some(input) = outer {
            known = Size::outer(input);
        }
    }
    let mut cost = 0.0;
    let mut steps = Vec::new();
    while !open.is_empty() {
        budget::check(0)?;
        let index = if greedy {
            (0..open.len())
                .min_by(|&a, &b| {
                    let a = &units[open[a]].size;
                    let b = &units[open[b]].size;
                    known
                        .shares(b)
                        .cmp(&known.shares(a))
                        .then_with(|| known.output(a).total_cmp(&known.output(b)))
                })
                .expect("an operand remains")
        } else {
            0
        };
        let next = open.remove(index);
        let unit = &units[next];
        let far = if greedy {
            far_end(units, &known, unit, &open)
        } else {
            None
        };
        if let Some(i) = far {
            open.retain(|&k| k != i);
            cost += units[i].reads;
        }
        let mut reads = unit.reads;
        if greedy || (next == 1 && unit.already_seeded(&units[0])) {
            reads = unit.cost(&known);
            if let Some(i) = far {
                reads = reads.min(unit.cost(&units[i].size));
            }
        }
        let walk = unit.path() && greedy && known.shares(&unit.size);
        cost += reads;
        known.join(&unit.size);
        // The first input is already included in reads. Only joins create
        // additional intermediates, and both plans emit the same final bag.
        if !steps.is_empty() && (!open.is_empty() || far.is_some()) {
            cost += known.rows;
        }
        if let Some(i) = far {
            known.join(&units[i].size);
            if !open.is_empty() {
                cost += known.rows;
            }
        }
        steps.push(Step { next, far, walk });
    }
    Ok((steps, cost))
}

fn allowance(proposed: f64, written: f64) -> Option<usize> {
    #[cfg(test)]
    if FORCE.get() {
        return Some(usize::MAX);
    }
    (proposed * REQUIRED_SAVING < written).then_some((written * WORK_FRACTION) as usize)
}

/// The restart rule protects against a larger fast intermediate. A smaller
/// one must not hide a failure of the relation the ordinary plan materializes.
fn ordinary_fits(units: &[Unit<'_>], restricted: bool) -> bool {
    let mut product = 1usize;
    let mut width = 0usize;
    for unit in units {
        let Some(bound) = unit.bound else {
            return false;
        };
        if !budget::fits(bound, unit.size.keys.len()) {
            return false;
        }
        product = product.saturating_mul(bound.max(1));
        width += unit.size.keys.len();
    }
    // Only a standalone group checks its complete final join. The outer
    // keys of an EXISTS test can remove solutions even at that boundary.
    (units.len() <= 2 && !restricted) || budget::fits(product, width)
}

pub(crate) fn can_plan() -> bool {
    !view::default_is_empty() && !budget::ordinary_plan_required()
}

fn plan<'a>(graph: &Graph, p: &'a G, outer: Option<&Bindings>) -> Result<Option<Plan<'a>>, String> {
    if !can_plan() {
        return Ok(None);
    }
    let (mut operands, mut room) = (Vec::new(), MAX_OPERANDS);
    if !flatten(p, &mut operands, &mut room)
        || !operands
            .iter()
            .any(|p| matches!(p.as_ref(), G::Path { .. }))
    {
        return Ok(None);
    }
    let units = operands
        .into_iter()
        .map(|p| {
            budget::check(0)?;
            Unit::new(graph, p)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (steps, proposed) = order(&units, outer, true)?;
    let (_, written) = order(&units, None, false)?;
    let Some(allowance) = allowance(proposed, written) else {
        return Ok(None);
    };
    if budget::working_set_limited() && !ordinary_fits(&units, outer.is_some()) {
        return Ok(None);
    }
    Ok(Some(Plan {
        units,
        steps,
        allowance,
    }))
}

/// Check the exact size before building a potentially large intermediate.
/// With unbound shared columns a simple frequency table is insufficient.
fn join_fits(left: &Bindings, right: &Bindings, work: &mut Work) -> Result<(), Stop> {
    if left.rows.len().saturating_mul(right.rows.len()) <= work.left {
        return Ok(());
    }
    let (small, large) = if left.rows.len() <= right.rows.len() {
        (left, right)
    } else {
        (right, left)
    };
    let (_, shared, _) = join_layout(small, large);
    if shared.is_empty() {
        return Err(Stop::Written);
    }
    let mut counts = FxHashMap::<Row, usize>::default();
    for row in &small.rows {
        work.spend(1)?;
        let key: Row = shared.iter().map(|&(a, _)| row[a]).collect();
        if key.contains(&NO_ID) {
            return Err(Stop::Written);
        }
        *counts.entry(key).or_default() += 1;
    }
    let mut rows = 0usize;
    for row in &large.rows {
        work.spend(1)?;
        let key: Row = shared.iter().map(|&(_, b)| row[b]).collect();
        rows = rows.saturating_add(counts.get(&key).copied().unwrap_or(0));
        if rows > work.left || key.contains(&NO_ID) {
            return Err(Stop::Written);
        }
    }
    Ok(())
}

fn join(left: Bindings, right: Bindings, work: &mut Work, last: bool) -> Result<Bindings, Stop> {
    // Every complete plan must emit the final bag.
    if !last {
        join_fits(&left, &right, work)?;
    }
    let joined = join_bindings(left, right);
    budget::check_with_width(joined.rows.len(), joined.vars.len())?;
    if !last {
        work.spend(joined.rows.len())?;
    }
    Ok(joined)
}

fn operand(
    graph: &Graph,
    local: &mut LocalVocab,
    unit: &Unit<'_>,
    input: Option<&Bindings>,
    work: &mut Work,
) -> Result<Bindings, Stop> {
    let b = match (unit.pattern.as_ref(), input) {
        (G::Bgp { .. }, Some(keys)) => {
            restrict::eval_restricted(graph, local, &unit.pattern, keys, None)?
        }
        _ => eval_graph_pattern(graph, local, &unit.pattern)?,
    };
    work.spend(b.rows.len())?;
    Ok(b)
}

fn execute(
    graph: &Graph,
    local: &mut LocalVocab,
    plan: &Plan<'_>,
    outer: Option<&Bindings>,
) -> Result<Bindings, Stop> {
    let mut work = Work::new(plan.allowance);
    let mut found = None;
    for (i, step) in plan.steps.iter().enumerate() {
        let unit = &plan.units[step.next];
        let last = i + 1 == plan.steps.len();
        let far = step
            .far
            .map(|j| operand(graph, local, &plan.units[j], outer, &mut work))
            .transpose()?;
        let right = if let (
            true,
            G::Path {
                subject,
                path,
                object,
            },
        ) = (step.walk, unit.pattern.as_ref())
        {
            let inputs: SmallVec<[&Bindings; 3]> = found.iter().chain(&far).chain(outer).collect();
            let trace = trace::enabled().then(|| {
                (
                    trace::enter(format!("PropertyPath {subject} {path} {object} (bound)")),
                    std::time::Instant::now(),
                )
            });
            let result = path_walk::evaluate(graph, &mut work, subject, path, object, &inputs);
            if let Some((index, start)) = trace {
                if let Ok((_, dir)) = &result {
                    let from = if *dir == Dir::Fwd { subject } else { object };
                    let source = if outer.is_some() && found.is_none() {
                        " after outer keys"
                    } else {
                        ""
                    };
                    trace::rename(
                        index,
                        format!("PropertyPath {subject} {path} {object} (from {from}{source})"),
                    );
                }
                trace::exit(
                    index,
                    result.as_ref().map_or(0, |(b, _)| b.rows.len()),
                    start.elapsed().as_nanos() as u64,
                );
            }
            result?.0
        } else {
            operand(graph, local, unit, found.as_ref().or(outer), &mut work)?
        };
        let mut joined = match found.take() {
            Some(left) => join(left, right, &mut work, last && far.is_none())?,
            None => right,
        };
        if let Some(far) = far {
            joined = join(joined, far, &mut work, last)?;
        }
        found = Some(joined);
    }
    Ok(found.expect("a path group has at least one operand"))
}

/// An external input supplies restriction keys only. The caller retains the
/// original rows, including duplicates and any other shared columns.
pub(super) fn try_group(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &G,
    outer: Option<&Bindings>,
) -> Result<Option<Bindings>, String> {
    if !local.path_groups || local.substitute_exists_domains {
        return Ok(None);
    }
    let Some(plan) = plan(graph, p, outer)? else {
        return Ok(None);
    };
    if budget::keep_ordinary_plan() {
        return Ok(None);
    }
    let mark = local.savepoint();
    let bytes = budget::byte_savepoint();
    let trace = trace::enabled().then(trace::checkpoint);
    match execute(graph, local, &plan, outer) {
        Ok(b) => {
            if let Some(mark) = trace.filter(|_| matches!(p, G::Join { .. })) {
                if let Some(parent) = mark.checked_sub(1) {
                    trace::rename(parent, plan.label());
                }
            }
            #[cfg(test)]
            COMPLETED.set(COMPLETED.get() + 1);
            Ok(Some(b))
        }
        Err(Stop::Error(error)) => Err(error),
        Err(Stop::Turn) => unreachable!("a turn is local to a walk"),
        Err(Stop::Written) => {
            #[cfg(test)]
            ABANDONED.set(ABANDONED.get() + 1);
            if let Some(mark) = trace {
                trace::rewind(mark);
            }
            local.rollback_to(mark);
            budget::restore_bytes(bytes);
            // A single path has no inner prefix to retry. Its caller records
            // the ordinary path operator if the walk did not finish.
            if matches!(p, G::Path { .. }) {
                return Ok(None);
            }
            // A second attempt at an inner prefix could spend the same work again.
            local.path_groups = false;
            let result = eval_graph_pattern_unsubstituted(graph, local, p, None);
            local.path_groups = true;
            result.map(Some)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_collapse_adjacent_repetitions_and_grow_once_per_chain() {
        use PropertyPathExpression as P;
        // A permutation has one match per key and room for a closure to grow
        // before the endpoint domains would cap an inflated estimate.
        let mut data = String::new();
        for i in 0..128 {
            data.push_str(&format!("<urn:n{i}> <urn:p> <urn:n{i}> .\n"));
        }
        let graph = Graph::load_str(&data, "ntriples").unwrap();
        let cost = |path| {
            let operand = G::Path {
                subject: TermPattern::Variable(Variable::new("s").unwrap()),
                object: TermPattern::Variable(Variable::new("o").unwrap()),
                path,
            };
            let unit = Unit::new(&graph, Cow::Borrowed(&operand)).unwrap();
            (unit.size.rows, unit.reads, unit.bound)
        };
        let edge = || Box::new(P::NamedNode(oxrdf::NamedNode::new_unchecked("urn:p")));
        let plus = cost(P::OneOrMore(edge()));
        let star = cost(P::ZeroOrMore(edge()));
        let optional = cost(P::ZeroOrOne(edge()));
        assert!(plus.0 > 128.0);
        for (outer, inner, expected) in [
            (P::OneOrMore as fn(_) -> _, P::OneOrMore as fn(_) -> _, plus),
            (P::OneOrMore, P::ZeroOrOne, star),
            (P::ZeroOrOne, P::OneOrMore, star),
            (P::ZeroOrOne, P::ZeroOrOne, optional),
            (P::ZeroOrMore, P::OneOrMore, star),
            (P::ZeroOrOne, P::ZeroOrMore, star),
        ] {
            assert_eq!(cost(outer(Box::new(inner(edge())))), expected);
        }
        let inverse = P::Reverse(Box::new(P::OneOrMore(edge())));
        let (rows, reads, _) = cost(P::OneOrMore(Box::new(inverse)));
        assert_eq!((rows, reads), (plus.0, plus.1 + 128.0));
        let sequence = P::Sequence(Box::new(P::OneOrMore(edge())), edge());
        let branch = P::Alternative(Box::new(P::OneOrMore(Box::new(sequence))), edge());
        let (rows, reads, _) = cost(P::OneOrMore(Box::new(branch)));
        assert_eq!(rows, 2.0 * plus.0);
        // Three predicate scans, two inner closures and the sequence each
        // contribute one permutation before the outer closure.
        assert_eq!(reads, rows + 6.0 * 128.0);
    }

    #[test]
    fn planning_covers_a_bounded_group_and_observes_the_deadline() {
        let graph = Graph::load_str("<urn:a> <urn:p> <urn:b> .", "ntriples").unwrap();
        // Both separate patterns and the patterns of one block use up the room.
        let group = |paths: usize, triples: usize| {
            let text = format!(
                "SELECT * {{ {} {} }}",
                "?a <urn:p>* ?b . ".repeat(paths),
                "?a <urn:p> ?b . ".repeat(triples)
            );
            let q = spargebra::SparqlParser::new().parse_query(&text).unwrap();
            let spargebra::Query::Select { pattern, .. } = q else {
                unreachable!()
            };
            let G::Project { inner, .. } = pattern else {
                unreachable!()
            };
            *inner
        };
        FORCE.set(true);
        for (paths, triples, planned) in [
            (MAX_OPERANDS, 0, true),
            (MAX_OPERANDS + 1, 0, false),
            (1, MAX_OPERANDS - 1, true),
            (1, MAX_OPERANDS, false),
        ] {
            let group = group(paths, triples);
            let plan = plan(&graph, &group, None).unwrap();
            assert_eq!(plan.is_some(), planned, "{paths} paths, {triples} triples");
        }
        FORCE.set(false);

        let pair = group(2, 0);
        let mut operands = Vec::new();
        assert!(flatten(&pair, &mut operands, &mut MAX_OPERANDS.clone()));
        let units: Vec<_> = operands
            .into_iter()
            .map(|p| Unit::new(&graph, p).unwrap())
            .collect();
        let late = crate::QueryBudget {
            deadline: Some(std::time::Instant::now()),
            ..Default::default()
        };
        assert!(budget::with_budget(&late, || order(&units, None, true)).is_err());
        assert!(budget::with_budget(&late, || order(&units, None, false)).is_err());
        assert!(budget::with_budget(&late, || plan(&graph, &pair, None)).is_err());
    }

    #[test]
    fn the_cost_gate_is_strict_and_the_budget_is_shared() {
        assert_eq!(allowance(50.0, 100.0), None);
        assert_eq!(allowance(51.0, 100.0), None);
        let mut work = Work::new(allowance(49.0, 100.0).unwrap());
        assert!(work.spend(12).is_ok());
        assert!(work.spend(13).is_ok());
        assert!(matches!(work.spend(1), Err(Stop::Written)));
    }

    #[test]
    fn measure_large_intermediate_joins_before_building_them() {
        let input = |name: &str, ids: &[Id]| {
            Bindings::unsorted(
                vec![Variable::new(name).unwrap()],
                ids.iter().map(|&id| Row::from_slice(&[id])).collect(),
            )
        };
        let one_each = input("x", &[1, 2, 3, 4, 5, 6, 7, 8]);
        let copies = input("x", &[1; 8]);
        let unbound = input("x", &[NO_ID; 8]);
        let independent = input("y", &[1; 8]);
        let fits = |a, b| join_fits(a, b, &mut Work::new(25)).is_ok();
        // Counting the keys costs sixteen visits, leaving room for nine matches.
        assert!(fits(&one_each, &copies));
        assert!(fits(&copies, &one_each));
        assert!(!fits(&copies, &copies));
        assert!(!fits(&unbound, &one_each));
        assert!(!fits(&one_each, &unbound));
        assert!(!fits(&independent, &one_each));
        let mut work = Work::new(25);
        let joined = join(one_each, copies, &mut work, false).ok().unwrap();
        assert_eq!(joined.rows.len(), 8);
        assert_eq!(work.left, 1);
    }
}
