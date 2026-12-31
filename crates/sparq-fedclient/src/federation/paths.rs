//! Property paths whose triples lie at several sources.
//!
//! No source can follow such a path alone. So this reads the triples that the path can use, from
//! the known start outwards, and follows it here.

use super::algebra::{all_of, anchored, nullable, predicates, scope, step, Vars};
use super::blanks::{one_graph, Conflict};
use super::{origins, Keys, QueryError, Run, Work};
use crate::operators::has_blank;
use crate::Relation;
use oxrdf::{NamedNode, Term, Variable};
use spargebra::algebra::{Expression as E, GraphPattern as G, PropertyPathExpression as P};
use spargebra::term::{NamedNodePattern, TermPattern};
use std::collections::{BTreeSet, HashMap, HashSet};

/// The triples read so far, by one end: `(true, x)` has those with the object `x`.
#[derive(Default)]
pub(super) struct Edges {
    by_end: HashMap<(bool, Term), HashSet<(NamedNode, Term)>>,
    /// The ends whose triples for a predicate or exclusion are all here.
    asked: HashSet<(P, bool, Term)>,
}

/// One end of a path pattern.
enum End {
    Term(Term),
    Var(Variable),
}

impl Edges {
    /// The nodes one `step` away. SPARQL counts a node once, also if several predicates that an
    /// exclusion lets through lead to it.
    fn next(&self, step: &P, back: bool, from: &Term) -> HashSet<Term> {
        let edges = self.by_end.get(&(back, from.clone())).into_iter().flatten();
        let taken = edges.filter(|(p, _)| match step {
            P::NamedNode(n) => n == p,
            P::NegatedPropertySet(not) => !not.contains(p),
            _ => false,
        });
        taken.map(|(_, to)| to.clone()).collect()
    }

    fn add(&mut self, s: Term, p: NamedNode, o: Term) {
        let end = self.by_end.entry((false, s.clone())).or_default();
        end.insert((p.clone(), o.clone()));
        self.by_end.entry((true, o)).or_default().insert((p, s));
    }

    /// Add the solutions of `?s ?p ?o`, or of `?s <predicate> ?o`.
    fn add_all(&mut self, triples: &Relation, predicate: Option<&NamedNode>) {
        let column = |name: &str| triples.vars.iter().position(|v| v == name);
        let (s, p, o) = (column("s"), column("p"), column("o"));
        for row in &triples.rows {
            let cell = |i: Option<usize>| i.and_then(|i| row[i].clone());
            let p = match (predicate, cell(p)) {
                (Some(p), _) => p.clone(),
                (None, Some(Term::NamedNode(p))) => p,
                _ => continue,
            };
            if let (Some(s), Some(o)) = (cell(s), cell(o)) {
                self.add(s, p, o);
            }
        }
    }

    fn nodes(&self) -> HashSet<Term> {
        self.by_end.keys().map(|(_, node)| node.clone()).collect()
    }

    /// The ends of the path from `from`, as often as the path reaches them. Repeated parts
    /// (`*`, `+`, `?`) reach each end once.
    fn ends(&self, path: &P, back: bool, from: &Term) -> Vec<Term> {
        match path {
            P::NamedNode(_) | P::NegatedPropertySet(_) => {
                self.next(path, back, from).into_iter().collect()
            }
            P::Reverse(p) => self.ends(p, !back, from),
            P::Sequence(a, b) => {
                let (a, b) = if back { (b, a) } else { (a, b) };
                let middle = self.ends(a, back, from);
                middle.iter().flat_map(|m| self.ends(b, back, m)).collect()
            }
            P::Alternative(a, b) => {
                [self.ends(a, back, from), self.ends(b, back, from)].concat()
            }
            P::ZeroOrOne(p) => {
                let mut ends: HashSet<Term> = self.ends(p, back, from).into_iter().collect();
                ends.insert(from.clone());
                ends.into_iter().collect()
            }
            P::ZeroOrMore(p) | P::OneOrMore(p) => {
                let mut ends = HashSet::new();
                let mut todo = vec![from.clone()];
                if matches!(path, P::ZeroOrMore(_)) {
                    ends.insert(from.clone());
                }
                while let Some(node) = todo.pop() {
                    for next in self.ends(p, back, &node) {
                        if ends.insert(next.clone()) {
                            todo.push(next);
                        }
                    }
                }
                ends.into_iter().collect()
            }
        }
    }

    /// The triples read so far.
    pub fn triples(self) -> impl Iterator<Item = [Term; 3]> {
        let forwards = self.by_end.into_iter().filter(|((back, _), _)| !back);
        forwards.flat_map(|((_, s), edges)| {
            let triple = move |(p, o): (NamedNode, Term)| [s.clone(), p.into(), o];
            edges.into_iter().map(triple).collect::<Vec<_>>()
        })
    }
}

fn end(t: &TermPattern) -> Result<End, QueryError> {
    Ok(match t {
        TermPattern::NamedNode(n) => End::Term(n.clone().into()),
        TermPattern::Literal(l) => End::Term(l.clone().into()),
        TermPattern::Variable(v) => End::Var(v.clone()),
        TermPattern::BlankNode(_) | TermPattern::Triple(_) => {
            return Err(QueryError::Unsupported("a triple term in a path".into()))
        }
    })
}

/// The values of `end` if they are known, without the literals, which only end a path.
fn known(end: &End, keys: Option<&Keys>) -> Option<HashSet<Term>> {
    match end {
        End::Term(t) => Some(HashSet::from([t.clone()])),
        End::Var(v) => {
            let keys = keys?;
            let column = keys.rows.vars.iter().position(|k| k == v.as_str())?;
            let cells = keys.rows.rows.iter().filter_map(|row| row[column].clone());
            Some(cells.collect())
        }
    }
}

impl<W: Work> Run<'_, W> {
    /// The solutions of a path pattern, at least those that agree with `keys`.
    pub(super) fn path(&mut self, g: &G, keys: Option<&Keys>) -> Result<Relation, QueryError> {
        let G::Path {
            subject,
            path,
            object,
        } = g
        else {
            return Err(QueryError::Unsupported(g.to_string()));
        };
        let start = self.work.steps();
        let (s, o) = (end(subject)?, end(object)?);
        let bound = keys.map(Keys::columns).unwrap_or_default();
        let edges = self.edges(g, keys, &bound)?;
        let mut back = false;
        let starts = match (known(&s, keys), known(&o, keys)) {
            (Some(starts), _) => starts,
            (None, Some(starts)) => {
                back = true;
                starts
            }
            (None, None) => edges.nodes(),
        };
        let (from, to) = if back { (&o, &s) } else { (&s, &o) };
        // A path of length zero joins a node of the data with itself. Constants count as well.
        let mut strangers = HashSet::new();
        if let (End::Var(v), true) = (from, nullable(path)) {
            if keys.is_some_and(|k| !k.nodes.contains(v)) && !matches!(to, End::Term(_)) {
                let known = edges.nodes();
                let unknown = starts.iter().filter(|t| W::NOTES || !known.contains(t)).cloned();
                let (blank, named) = unknown.partition(has_blank);
                strangers = match self.not_nodes(named) {
                    // Perhaps this is not needed.
                    Err(QueryError::Unsupported(_)) if W::NOTES => HashSet::new(),
                    strangers => strangers?,
                };
                strangers.extend(self.blank_strangers(blank)?);
            }
        }
        let mut vars = Vec::new();
        for end in [from, to] {
            if let End::Var(v) = end {
                if !vars.contains(&v.as_str().to_owned()) {
                    vars.push(v.as_str().to_owned());
                }
            }
        }
        let looped = vars.len() == 1 && matches!((from, to), (End::Var(_), End::Var(_)));
        let mut rows = Vec::new();
        for start in starts.iter().filter(|t| !strangers.contains(t)) {
            for stop in edges.ends(path, back, start) {
                let fits = match to {
                    End::Term(t) => *t == stop,
                    End::Var(_) => !looped || *start == stop,
                };
                if !fits {
                    continue;
                }
                let mut row = Vec::new();
                if matches!(from, End::Var(_)) {
                    row.push(Some(start.clone()));
                }
                if matches!(to, End::Var(_)) && !looped {
                    row.push(Some(stop));
                }
                rows.push(row);
            }
        }
        let how = || format!("Follow the path {g}");
        Ok(self.work.made(start, &how, Relation { vars, rows }))
    }

    /// The triples that the path pattern `g` can use, at least from the ends in `keys`. If it
    /// can have length zero and none of the variables in `bound` ends it, those are all triples.
    pub(super) fn edges(
        &mut self,
        g: &G,
        keys: Option<&Keys>,
        bound: &Vars,
    ) -> Result<Edges, QueryError> {
        let G::Path {
            subject,
            path,
            object,
        } = g
        else {
            return Err(QueryError::Unsupported(g.to_string()));
        };
        let (s, o) = (end(subject)?, end(object)?);
        let starts = known(&s, keys)
            .map(|starts| (false, starts))
            .or_else(|| known(&o, keys).map(|starts| (true, starts)));
        let mut edges = Edges::default();
        if let Some((back, starts)) = starts {
            if starts.len() as f64 <= self.size(g)
                && self.reach(&mut edges, path, back, starts)?.is_some()
            {
                return Ok(edges);
            }
            edges = Edges::default();
        }
        let steps = predicates(path);
        let named: BTreeSet<&NamedNode> = steps
            .iter()
            .filter_map(|p| match p {
                NamedNodePattern::NamedNode(n) => Some(n),
                NamedNodePattern::Variable(_) => None,
            })
            .collect();
        let p = Variable::new_unchecked("p");
        let any = G::Bgp {
            patterns: vec![step(p.clone().into())],
        };
        let mut predicate = None;
        let triples = if !anchored(g, bound) {
            // Every node of the data starts and ends a path of length zero.
            self.needs_all()?;
            self.solve(&all_of(any), None)?
        } else if named.len() < steps.iter().collect::<HashSet<_>>().len() {
            let expr = exclusions(path, &p);
            let named = named.iter().map(|n| E::from((*n).clone())).collect();
            let expr = E::Or(
                Box::new(E::In(Box::new(p.clone().into()), named)),
                Box::new(expr),
            );
            let inner = Box::new(any);
            self.solve(&all_of(G::Filter { expr, inner }), None)?
        } else if let [n] = &named.iter().collect::<Vec<_>>()[..] {
            predicate = Some((**n).clone());
            let patterns = vec![step((**n).clone().into())];
            self.solve(&all_of(G::Bgp { patterns }), None)?
        } else {
            let rows = named.iter().map(|n| vec![Some(Term::from((*n).clone()))]);
            let rows = Relation {
                vars: vec![p.as_str().into()],
                rows: rows.collect(),
            };
            let keys = Keys {
                rows,
                nodes: Vars::new(),
            };
            self.solve(&all_of(any), Some(&keys))?
        };
        // A blank node with two names would be two nodes here.
        let ends = ["s", "o"].map(Variable::new_unchecked);
        one_graph(&origins(&triples), &ends).map_err(|Conflict| QueryError::BlankNode)?;
        edges.add_all(&triples, predicate.as_ref());
        Ok(edges)
    }

    /// The next step reads triples that match no pattern of the query. If there is a source for
    /// the triples with blank nodes, it must have all of them.
    pub(super) fn needs_all(&self) -> Result<(), QueryError> {
        match &self.sources.own {
            Some(own) if !own.all => Err(QueryError::BlankNode),
            _ => Ok(()),
        }
    }

    /// Read what `path` can use from `starts`, and return its ends. `None` if a blank node
    /// turns up that no source can be asked for again.
    fn reach(
        &mut self,
        edges: &mut Edges,
        path: &P,
        back: bool,
        starts: HashSet<Term>,
    ) -> Result<Option<HashSet<Term>>, QueryError> {
        Ok(match path {
            P::NamedNode(_) | P::NegatedPropertySet(_) => {
                if !self.ask_step(edges, path, back, &starts)? {
                    return Ok(None);
                }
                let ends = starts.iter().flat_map(|n| edges.next(path, back, n));
                Some(ends.collect())
            }
            P::Reverse(p) => self.reach(edges, p, !back, starts)?,
            P::Sequence(a, b) => {
                let (a, b) = if back { (b, a) } else { (a, b) };
                match self.reach(edges, a, back, starts)? {
                    Some(middle) => self.reach(edges, b, back, middle)?,
                    None => None,
                }
            }
            P::Alternative(a, b) => {
                let first = self.reach(edges, a, back, starts.clone())?;
                let second = self.reach(edges, b, back, starts)?;
                first.zip(second).map(|(a, b)| a.into_iter().chain(b).collect())
            }
            P::ZeroOrOne(p) => self
                .reach(edges, p, back, starts.clone())?
                .map(|ends| ends.into_iter().chain(starts).collect()),
            P::ZeroOrMore(p) | P::OneOrMore(p) => {
                let mut ends: HashSet<Term> = match path {
                    P::ZeroOrMore(_) => starts.clone(),
                    _ => HashSet::new(),
                };
                let mut done = HashSet::new();
                let mut todo = starts;
                while !todo.is_empty() {
                    done.extend(todo.iter().cloned());
                    let Some(next) = self.reach(edges, p, back, todo)? else {
                        return Ok(None);
                    };
                    todo = next.difference(&done).cloned().collect();
                    ends.extend(next);
                }
                Some(ends)
            }
        })
    }

    /// Read the triples one step `through` a predicate from `starts`. Returns whether their
    /// nodes can be compared with those of other answers.
    fn ask_step(
        &mut self,
        edges: &mut Edges,
        through: &P,
        back: bool,
        starts: &HashSet<Term>,
    ) -> Result<bool, QueryError> {
        let new = |t: &&Term| {
            let subject = matches!(t, Term::NamedNode(_) | Term::BlankNode(_)) || back;
            subject && !edges.asked.contains(&(through.clone(), back, (*t).clone()))
        };
        let new: Vec<Term> = starts.iter().filter(new).cloned().collect();
        if new.is_empty() {
            return Ok(true);
        }
        let p = Variable::new_unchecked("p");
        let g = match through {
            P::NamedNode(n) => G::Bgp {
                patterns: vec![step(n.clone().into())],
            },
            P::NegatedPropertySet(not) if not.is_empty() => G::Bgp {
                patterns: vec![step(p.clone().into())],
            },
            _ => G::Filter {
                expr: exclusions(through, &p),
                inner: Box::new(G::Bgp {
                    patterns: vec![step(p.clone().into())],
                }),
            },
        };
        let from = if back { "o" } else { "s" };
        let keys = Keys {
            rows: Relation {
                vars: vec![from.into()],
                rows: new.iter().map(|t| vec![Some(t.clone())]).collect(),
            },
            nodes: Vars::new(),
        };
        let triples = self.solve(&all_of(g), Some(&keys))?;
        let predicate = match through {
            P::NamedNode(n) => Some(n),
            _ => None,
        };
        edges.add_all(&triples, predicate);
        let mut terms = triples.rows.iter().flatten().flatten();
        if !terms.all(|t| self.sources.stable(t)) {
            return Ok(false);
        }
        edges.asked.extend(new.into_iter().map(|t| (through.clone(), back, t)));
        Ok(true)
    }

    /// The triples that the path pattern `g` of an EXISTS can use for the solutions in `keys`.
    /// The other triples of the EXISTS have the values of `bound`.
    pub(super) fn path_facts(
        &mut self,
        g: &G,
        keys: Option<&Keys>,
        bound: &Vars,
    ) -> Result<Vec<[Term; 3]>, QueryError> {
        if anchored(g, bound) {
            return Ok(self.edges(g, keys, bound)?.triples().collect());
        }
        let given = keys.map(Keys::columns).unwrap_or_default();
        let edges = self.edges(g, keys, &given)?;
        let mut missing = HashSet::new();
        if let (true, Some(keys)) = (anchored(g, &given), keys) {
            let ends = scope(g).into_iter().filter(|v| given.contains(v));
            let values = ends.flat_map(|v| known(&End::Var(v), Some(keys)).unwrap_or_default());
            let nodes = edges.nodes();
            missing.extend(values.filter(|t| !nodes.contains(t)));
        }
        if !missing.is_empty() {
            self.needs_all()?;
        }
        let mut facts: Vec<[Term; 3]> = edges.triples().collect();
        // A path of length zero needs the node itself, so read some triple that has it.
        for back in [false, true] {
            if missing.is_empty() {
                break;
            }
            let mut found = Edges::default();
            let any = P::NegatedPropertySet(vec![]);
            self.ask_step(&mut found, &any, back, &missing)?;
            let nodes = found.nodes();
            missing.retain(|t| !nodes.contains(t));
            facts.extend(found.triples());
        }
        Ok(facts)
    }

    /// Those of the blank nodes that are in no triple of the present graph.
    fn blank_strangers(&self, mut nodes: Vec<Term>) -> Result<Vec<Term>, QueryError> {
        // Without named graphs, each blank node is from some triple of the default graph.
        if nodes.is_empty() || !self.sources.patterns.values().any(|p| p.place.is_some()) {
            return Ok(vec![]);
        }
        self.needs_all()?;
        let graph = self.graph.clone().map(Term::from);
        let quads = self.sources.own.iter().flat_map(|own| &own.quads);
        let here = quads.filter(|(_, name)| *name == graph);
        let used: HashSet<&Term> = here.flat_map(|([s, _, o], _)| [s, o]).collect();
        nodes.retain(|node| !used.contains(node));
        Ok(nodes)
    }

    /// Those of `terms` that are in no triple as subject or object.
    fn not_nodes(&mut self, terms: Vec<Term>) -> Result<HashSet<Term>, QueryError> {
        let mut strangers: HashSet<Term> = terms.into_iter().collect();
        if strangers.is_empty() {
            return Ok(strangers);
        }
        let n = Variable::new_unchecked("n");
        let subject = step(Variable::new_unchecked("p").into());
        let mut object = subject.clone();
        object.object = n.clone().into();
        let mut subject = subject;
        subject.subject = n.clone().into();
        let bgp = |t| {
            Box::new(G::Bgp {
                patterns: vec![t],
            })
        };
        let used = G::Distinct {
            inner: Box::new(G::Project {
                inner: Box::new(G::Union {
                    left: bgp(subject),
                    right: bgp(object),
                }),
                variables: vec![n.clone()],
            }),
        };
        let keys = Keys {
            rows: Relation {
                vars: vec![n.as_str().into()],
                rows: strangers.iter().map(|t| vec![Some(t.clone())]).collect(),
            },
            nodes: Vars::new(),
        };
        for term in self.everywhere(&used, &keys)?.rows.into_iter().flatten().flatten() {
            strangers.remove(&term);
        }
        Ok(strangers)
    }
}

/// The filter on `?p` for the predicates that the exclusions of the path let through.
fn exclusions(path: &P, p: &Variable) -> E {
    fn collect(path: &P, out: &mut Vec<Vec<NamedNode>>) {
        match path {
            P::NamedNode(_) => {}
            P::NegatedPropertySet(not) => out.push(not.clone()),
            P::ZeroOrMore(p) | P::ZeroOrOne(p) | P::Reverse(p) | P::OneOrMore(p) => collect(p, out),
            P::Sequence(a, b) | P::Alternative(a, b) => {
                collect(a, out);
                collect(b, out);
            }
        }
    }
    let mut sets = Vec::new();
    collect(path, &mut sets);
    let outside = |not: Vec<NamedNode>| {
        let not = not.into_iter().map(E::from).collect();
        E::Not(Box::new(E::In(Box::new(p.clone().into()), not)))
    };
    let filters = sets.into_iter().map(outside);
    filters
        .reduce(|a, b| E::Or(Box::new(a), Box::new(b)))
        .unwrap_or_else(|| E::from(oxrdf::Literal::from(true)))
}
