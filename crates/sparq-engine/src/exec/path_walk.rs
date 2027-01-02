//! A variable bound by another operand restricts a path without becoming a
//! constant. In particular it cannot introduce a new node into the graph.
//! Only the expression tree recurses. Each closure has its own worklist.

use super::*;
use PropertyPathExpression as P;

#[cfg(test)]
thread_local! {
    pub(super) static TURNS: std::cell::RefCell<Vec<(bool, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Start with enough work for a few range lookups before trying the other end.
const FIRST_TURN: usize = 256;
// Poll even on a scan that rejects every edge or a succession of misses.
const POLL: usize = 256;

pub(super) enum Stop {
    Written,
    Turn,
    Error(String),
}

impl From<String> for Stop {
    fn from(error: String) -> Self {
        Self::Error(error)
    }
}

/// An abandoned direction still spent work against the group's allowance.
pub(super) struct Work {
    pub(super) left: usize,
    turn: usize,
    until_poll: usize,
    limited: bool,
}

impl Work {
    pub(super) fn new(left: usize) -> Self {
        Self {
            left,
            turn: usize::MAX,
            until_poll: 0,
            limited: budget::working_set_limited(),
        }
    }

    #[inline]
    pub(super) fn spend(&mut self, n: usize) -> Result<(), Stop> {
        if n >= self.until_poll {
            budget::check(0)?;
            self.until_poll = POLL;
        } else {
            self.until_poll -= n;
        }
        let paid = n.min(self.turn);
        self.left = self.left.checked_sub(paid).ok_or(Stop::Written)?;
        self.turn = self.turn.checked_sub(n).ok_or(Stop::Turn)?;
        Ok(())
    }

    // Even when one endpoint is implicit, the intermediate represents pairs.
    #[inline]
    fn pairs(&self, n: usize) -> Result<(), Stop> {
        if self.limited && !budget::fits(n, 2) {
            budget::check_with_width(n, 2)?;
        }
        Ok(())
    }

    /// A predicate-only ID is outside nodes(G). Stop at the first nonempty
    /// batch so that testing membership never decodes a whole range.
    fn node(&mut self, graph: &Graph, id: Id) -> Result<bool, Stop> {
        for dir in [Dir::Fwd, Dir::Rev] {
            self.spend(BIND_PROBE_COST)?;
            if graph
                .store()
                .scan_batches(&dir.pattern(id, None), None, |_| ControlFlow::Break(()))
                .is_break()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Resolve the predicates once for all keys and both directions.
enum Step {
    Edge(Option<Id>),
    Except(FxHashSet<Id>),
    Reverse(Box<Step>),
    Sequence(Box<Step>, Box<Step>),
    Alternative(Box<Step>, Box<Step>),
    Optional(Box<Step>),
    Closure(Box<Step>, bool),
}

/// Adjacent repetitions need one traversal. Any star or plus permits an
/// arbitrary number of steps, and any star or optional permits zero.
/// Endpoint admission still depends on the original expression.
pub(super) struct Repetition<'a> {
    pub(super) inner: &'a P,
    pub(super) closure: bool,
    pub(super) identity: bool,
    depth: usize,
}

pub(super) fn repetition(mut path: &P) -> Repetition<'_> {
    let mut closure = false;
    let mut identity = false;
    let mut depth = 0;
    while let P::OneOrMore(p) | P::ZeroOrMore(p) | P::ZeroOrOne(p) = path {
        closure |= !matches!(path, P::ZeroOrOne(_));
        identity |= !matches!(path, P::OneOrMore(_));
        depth += 1;
        path = p;
    }
    Repetition {
        inner: path,
        closure,
        identity,
        depth,
    }
}

impl Dir {
    fn reversed(self) -> Self {
        match self {
            Self::Fwd => Self::Rev,
            Self::Rev => Self::Fwd,
        }
    }

    fn pattern(self, key: Id, predicate: Option<Id>) -> IdPattern {
        match self {
            Self::Fwd => [Some(key), predicate, None],
            Self::Rev => [None, predicate, Some(key)],
        }
    }
}

impl Step {
    fn new(graph: &Graph, work: &mut Work, path: &P) -> Result<Self, Stop> {
        work.spend(1)?;
        let id = |p: &oxrdf::NamedNode| graph.id_of(&Term::NamedNode(p.clone()));
        let mut step = |p: &P| Self::new(graph, work, p).map(Box::new);
        Ok(match path {
            P::NamedNode(p) => Self::Edge(id(p)),
            P::NegatedPropertySet(ps) => {
                let mut excluded = FxHashSet::default();
                for p in ps {
                    work.spend(1)?;
                    excluded.extend(id(p));
                }
                Self::Except(excluded)
            }
            P::Reverse(p) => Self::Reverse(step(p)?),
            P::Sequence(a, b) => Self::Sequence(step(a)?, step(b)?),
            P::Alternative(a, b) => Self::Alternative(step(a)?, step(b)?),
            P::ZeroOrOne(_) | P::ZeroOrMore(_) | P::OneOrMore(_) => {
                let repeat = repetition(path);
                work.spend(repeat.depth - 1)?;
                let inner = Box::new(Self::new(graph, work, repeat.inner)?);
                if repeat.closure {
                    Self::Closure(inner, repeat.identity)
                } else {
                    Self::Optional(inner)
                }
            }
        })
    }

    /// Use actual range lengths here. A single hub may have more edges than
    /// all the keys at the opposite end together.
    fn first(&self, walk: &mut Walk<'_>, key: Id, dir: Dir) -> Result<usize, Stop> {
        walk.work.spend(1)?;
        let mut range = |pid| {
            walk.work.spend(BIND_PROBE_COST)?;
            Ok::<_, Stop>(walk.graph.store().estimate(&dir.pattern(key, pid)))
        };
        Ok(match self {
            Self::Edge(None) => 0,
            Self::Edge(pid) => range(*pid)?,
            Self::Except(_) => range(None)?,
            Self::Reverse(p) => p.first(walk, key, dir.reversed())?,
            Self::Sequence(a, b) => match dir {
                Dir::Fwd => a.first(walk, key, dir)?,
                Dir::Rev => b.first(walk, key, dir)?,
            },
            Self::Alternative(a, b) => a
                .first(walk, key, dir)?
                .saturating_add(b.first(walk, key, dir)?),
            Self::Optional(p) | Self::Closure(p, _) => p.first(walk, key, dir)?,
        })
    }
}

type Ends = SmallVec<[Id; 4]>;

#[derive(Clone, Copy)]
enum Target<'a> {
    Any,
    Same(Id),
    In(&'a FxHashSet<Id>),
}

impl Target<'_> {
    fn allows(self, id: Id) -> bool {
        match self {
            Self::Any => true,
            Self::Same(want) => id == want,
            Self::In(ids) => ids.contains(&id),
        }
    }

    fn complete(self, found: usize) -> bool {
        match self {
            Self::Any => false,
            Self::Same(_) => found == 1,
            Self::In(ids) => found == ids.len(),
        }
    }
}

/// Each position forwards only new nodes, even if later closure rounds
/// reach the same position from a different branch.
#[derive(Default)]
struct Frontier {
    seen: FxHashSet<Id>,
    fresh: Ends,
}

impl Frontier {
    fn add(&mut self, id: Id, work: &mut Work) -> Result<(), Stop> {
        work.spend(1)?;
        if self.seen.insert(id) {
            work.pairs(self.seen.len())?;
            self.fresh.push(id);
        }
        Ok(())
    }
}

/// The two operands of a sequence or alternative need independent history.
/// It belongs to a single set search, never to the shared compiled step.
#[derive(Default)]
struct Visits {
    reached: Frontier,
    starts: FxHashSet<Id>,
    children: Option<Box<[Visits; 2]>>,
}

struct Walk<'a> {
    graph: &'a Graph,
    work: &'a mut Work,
}

impl Walk<'_> {
    fn edges(
        &mut self,
        pattern: IdPattern,
        dir: Dir,
        excluded: Option<&FxHashSet<Id>>,
        target: Target,
    ) -> Result<Ends, Stop> {
        self.work.spend(BIND_PROBE_COST)?;
        let mut out = Ends::new();
        let mut seen = FxHashSet::default();
        let far = if dir == Dir::Fwd { 2 } else { 0 };
        let mut result = Ok(());
        let _ = self.graph.store().scan_batches(&pattern, None, |scan| {
            for chunk in scan.rows.chunks(POLL) {
                result = self.work.spend(chunk.len());
                if result.is_err() {
                    return ControlFlow::Break(());
                }
                #[cfg(test)]
                READS.set(READS.get() + chunk.len());
                for row in chunk {
                    let triple = scan.to_spo(row);
                    let other = triple[far];
                    // A negated set has one solution even if several predicates match.
                    if target.allows(other)
                        && excluded.is_none_or(|ps| !ps.contains(&triple[1]) && seen.insert(other))
                    {
                        result = self.work.pairs(out.len() + 1);
                        if result.is_err() {
                            return ControlFlow::Break(());
                        }
                        out.push(other);
                    }
                }
            }
            ControlFlow::Continue(())
        });
        result?;
        Ok(out)
    }

    /// Outside reachability, each route contributes its own result. A set
    /// operator starts a fresh search for this occurrence of the driving key.
    fn follow(&mut self, step: &Step, key: Id, dir: Dir, target: Target) -> Result<Ends, Stop> {
        self.work.spend(1)?;
        match step {
            Step::Edge(None) => Ok(Ends::new()),
            Step::Edge(pid) => self.edges(dir.pattern(key, *pid), dir, None, target),
            Step::Except(ps) => self.edges(dir.pattern(key, None), dir, Some(ps), target),
            Step::Reverse(p) => self.follow(p, key, dir.reversed(), target),
            Step::Alternative(a, b) => {
                let mut out = Ends::new();
                for p in [a, b] {
                    let more = self.follow(p, key, dir, target)?;
                    self.append(&mut out, more)?;
                }
                Ok(out)
            }
            Step::Sequence(a, b) => {
                let (near, far) = if dir == Dir::Fwd { (a, b) } else { (b, a) };
                let mut out = Ends::new();
                for mid in self.follow(near, key, dir, Target::Any)? {
                    let more = self.follow(far, mid, dir, target)?;
                    self.append(&mut out, more)?;
                }
                Ok(out)
            }
            Step::Optional(_) | Step::Closure(..) => {
                let mut out = Frontier::default();
                self.advance(step, &[key], dir, target, &mut Visits::default(), &mut out)?;
                Ok(out.fresh)
            }
        }
    }

    fn append(&mut self, out: &mut Ends, more: Ends) -> Result<(), Stop> {
        for id in more {
            self.work.spend(1)?;
            self.work.pairs(out.len() + 1)?;
            out.push(id);
        }
        Ok(())
    }

    /// All inputs belong to the same driving key. A midpoint seen in an
    /// earlier round has already contributed its entire suffix to that key.
    fn advance(
        &mut self,
        step: &Step,
        input: &[Id],
        dir: Dir,
        target: Target,
        visits: &mut Visits,
        out: &mut Frontier,
    ) -> Result<(), Stop> {
        if input.is_empty() {
            return Ok(());
        }
        self.work.spend(1)?;
        match step {
            Step::Edge(None) => {}
            Step::Edge(_) | Step::Except(_) => {
                for &key in input {
                    for id in self.follow(step, key, dir, target)? {
                        out.add(id, self.work)?;
                    }
                }
            }
            Step::Reverse(p) => self.advance(p, input, dir.reversed(), target, visits, out)?,
            Step::Alternative(a, b) => {
                let [left, right] = visits
                    .children
                    .get_or_insert_with(Default::default)
                    .as_mut();
                self.advance(a, input, dir, target, left, out)?;
                self.advance(b, input, dir, target, right, out)?;
            }
            Step::Sequence(a, b) => {
                let (near, far) = if dir == Dir::Fwd { (a, b) } else { (b, a) };
                let [left, right] = visits
                    .children
                    .get_or_insert_with(Default::default)
                    .as_mut();
                let mid = &mut visits.reached;
                self.advance(near, input, dir, Target::Any, left, mid)?;
                self.advance(far, &mid.fresh, dir, target, right, out)?;
                mid.fresh.clear();
            }
            Step::Optional(p) => {
                self.advance(p, input, dir, target, visits, out)?;
                for &key in input {
                    self.work.spend(1)?;
                    if target.allows(key) {
                        out.add(key, self.work)?;
                    }
                }
            }
            Step::Closure(p, reflexive) => {
                let mut frontier = Ends::new();
                let reached = &mut visits.reached;
                for &key in input {
                    self.work.spend(1)?;
                    if *reflexive {
                        reached.add(key, self.work)?;
                    } else if !reached.seen.contains(&key) && visits.starts.insert(key) {
                        // A plus expands each seed now, but must still emit it
                        // if a later nonempty route leads back to it.
                        self.work.pairs(visits.starts.len())?;
                        frontier.push(key);
                    }
                }
                let [inner, _] = visits
                    .children
                    .get_or_insert_with(Default::default)
                    .as_mut();
                loop {
                    for next in reached.fresh.drain(..) {
                        self.work.spend(1)?;
                        if target.allows(next) {
                            out.add(next, self.work)?;
                        }
                        if !visits.starts.contains(&next) {
                            frontier.push(next);
                        }
                    }
                    if frontier.is_empty() || target.complete(out.seen.len()) {
                        break;
                    }
                    // A node outside the requested targets can still lead
                    // to one of them on a subsequent hop.
                    self.advance(p, &frontier, dir, Target::Any, inner, reached)?;
                    frontier.clear();
                }
            }
        }
        Ok(())
    }

    fn first(&mut self, step: &Step, keys: &FxHashSet<Id>, dir: Dir) -> Result<usize, Stop> {
        let mut reads = 0usize;
        for &key in keys {
            reads = reads.saturating_add(step.first(self, key, dir)?);
        }
        Ok(reads)
    }
}

/// An unbound cell can join any node, so only a fully bound column supplies
/// keys. Deduplicate the probes, leaving the original rows for the join.
fn keys(
    graph: &Graph,
    work: &mut Work,
    end: &TermPattern,
    inputs: &[&Bindings],
    nullable: bool,
) -> Result<Option<FxHashSet<Id>>, Stop> {
    let Some(var) = tp_var(end) else {
        // Only the ordinary evaluator can introduce a local ID for an absent
        // constant. Keep its treatment of a sequence's fresh midpoint too.
        let id = graph
            .id_of(&term_pattern_to_term(end)?)
            .ok_or(Stop::Written)?;
        if nullable && !work.node(graph, id)? {
            return Err(Stop::Written);
        }
        return Ok(Some(FxHashSet::from_iter([id])));
    };
    let mut best: Option<FxHashSet<Id>> = None;
    for input in inputs {
        let Some(col) = input.col(&var) else { continue };
        let mut keys = FxHashSet::default();
        let mut bound = true;
        for row in &input.rows {
            work.spend(1)?;
            let id = row[col];
            if id == NO_ID {
                bound = false;
                break;
            }
            if !is_local(id) {
                keys.insert(id);
            }
        }
        if bound && best.as_ref().is_none_or(|old| keys.len() < old.len()) {
            best = Some(keys);
        }
    }
    if nullable {
        if let Some(keys) = &mut best {
            let mut nodes = FxHashSet::default();
            for &key in keys.iter() {
                if work.node(graph, key)? {
                    nodes.insert(key);
                }
            }
            *keys = nodes;
        }
    }
    Ok(best)
}

/// Return exactly the path rows compatible with the supplied endpoint sets.
/// A later join still checks correlations between their columns.
pub(super) fn evaluate(
    graph: &Graph,
    work: &mut Work,
    subject: &TermPattern,
    path: &P,
    object: &TermPattern,
    inputs: &[&Bindings],
) -> Result<(Bindings, Dir), Stop> {
    let nullable = path_nullable(path);
    let s = tp_var(subject);
    let o = tp_var(object);
    let same = s.is_some() && s == o;
    let starts = keys(graph, work, subject, inputs, nullable)?;
    let ends = if same {
        None
    } else {
        keys(graph, work, object, inputs, nullable)?
    };
    let starts = starts.as_ref();
    let ends = if same { starts } else { ends.as_ref() };
    let vars: Vec<_> = s
        .iter()
        .chain(o.iter().filter(|_| !same))
        .cloned()
        .collect();
    let step = Step::new(graph, work, path)?;
    let mut walk = Walk { graph, work };
    let run = |walk: &mut Walk<'_>, dir, limit| {
        #[cfg(test)]
        TURNS.with_borrow_mut(|turns| turns.push((dir == Dir::Fwd, limit)));
        walk.work.turn = limit;
        let (from, to) = if dir == Dir::Fwd {
            (starts, ends)
        } else {
            (ends, starts)
        };
        let mut rows = Vec::new();
        for &key in from.expect("the driving end is bound") {
            let target = if same {
                Target::Same(key)
            } else {
                to.map_or(Target::Any, Target::In)
            };
            for other in walk.follow(&step, key, dir, target)? {
                walk.work.spend(1)?;
                walk.work.pairs(rows.len() + 1)?;
                let (a, b) = if dir == Dir::Fwd {
                    (key, other)
                } else {
                    (other, key)
                };
                let mut row = Row::new();
                if s.is_some() {
                    row.push(a);
                }
                if o.is_some() && !same {
                    row.push(b);
                }
                rows.push(row);
            }
        }
        walk.work.turn = usize::MAX;
        Ok((Bindings::unsorted(vars.clone(), rows), dir))
    };
    match (starts, ends) {
        (Some(left), Some(right)) => {
            let mut dirs = [Dir::Fwd, Dir::Rev];
            if walk.first(&step, right, Dir::Rev)? < walk.first(&step, left, Dir::Fwd)? {
                dirs.reverse();
            }
            let mut limit = FIRST_TURN;
            loop {
                for dir in dirs {
                    match run(&mut walk, dir, limit) {
                        Err(Stop::Turn) => {}
                        result => return result,
                    }
                }
                limit = limit.saturating_mul(2);
            }
        }
        (Some(_), None) if s.is_some() => run(&mut walk, Dir::Fwd, usize::MAX),
        (None, Some(_)) if o.is_some() => run(&mut walk, Dir::Rev, usize::MAX),
        _ => Err(Stop::Written),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chain of one hundred nodes.
    fn chain() -> Graph {
        let edges = (0..99).map(|i| format!("<urn:n{i}> <urn:p> <urn:n{}> .\n", i + 1));
        Graph::load_str(&edges.collect::<String>(), "ntriples").unwrap()
    }

    fn nodes(graph: &Graph, name: &str, range: std::ops::Range<usize>) -> Bindings {
        let node = |i| oxrdf::NamedNode::new_unchecked(format!("urn:n{i}")).into();
        let rows = range.map(|i| Row::from_slice(&[graph.id_of(&node(i)).unwrap()]));
        Bindings::unsorted(vec![Variable::new_unchecked(name)], rows.collect())
    }

    /// The number of solutions and the work done, or nothing if the ordinary plan has to do it.
    fn walk(graph: &Graph, text: &str, inputs: &[&Bindings]) -> Option<(usize, usize)> {
        let q = spargebra::SparqlParser::new()
            .parse_query(&format!("SELECT * {{ {text} }}"))
            .unwrap();
        let spargebra::Query::Select { pattern, .. } = q else {
            unreachable!()
        };
        let GraphPattern::Project { inner, .. } = pattern else {
            unreachable!()
        };
        let GraphPattern::Path {
            subject,
            path,
            object,
        } = *inner
        else {
            unreachable!("{text} is one path")
        };
        const PLENTY: usize = 1_000_000;
        let mut work = Work::new(PLENTY);
        match evaluate(graph, &mut work, &subject, &path, &object, inputs) {
            Ok((found, _)) => Some((found.rows.len(), PLENTY - work.left)),
            Err(Stop::Written) => None,
            Err(Stop::Turn) => panic!("{text}: a turn ends inside the walk"),
            Err(Stop::Error(e)) => panic!("{text}: {e}"),
        }
    }

    #[test]
    fn a_constant_end_needs_keys_at_the_other_one() {
        let graph = chain();
        let keys = nodes(&graph, "x", 90..100);
        for (text, found) in [
            ("<urn:n95> <urn:p>* ?x", 5),
            ("<urn:n95> <urn:p>+ ?x", 4),
            ("?x <urn:p>* <urn:n95>", 6),
            ("?x <urn:p>+ <urn:n95>", 5),
        ] {
            let rows = |inputs: &[&Bindings]| walk(&graph, text, inputs).map(|(rows, _)| rows);
            assert_eq!(rows(&[&keys]), Some(found), "{text}");
            assert_eq!(rows(&[]), None, "{text}");
        }
        // The ordinary plan knows what to do with a constant that is no node.
        for text in [
            "<urn:p> <urn:p>* ?x",
            "<urn:none> <urn:p>+ ?x",
            "?x <urn:p>* <urn:p>",
        ] {
            assert_eq!(walk(&graph, text, &[&keys]), None, "{text}");
        }
    }

    #[test]
    fn the_input_with_the_fewest_keys_drives_the_walk() {
        let graph = chain();
        let (few, many) = (nodes(&graph, "x", 0..1), nodes(&graph, "x", 0..90));
        let text = "?x <urn:p>+ ?y";
        let (rows, alone) = walk(&graph, text, &[&few]).unwrap();
        assert_eq!(rows, 99);
        // The other input is read once, whichever comes first.
        for inputs in [[&few, &many], [&many, &few]] {
            assert_eq!(walk(&graph, text, &inputs), Some((99, alone + 90)));
        }
    }
}
